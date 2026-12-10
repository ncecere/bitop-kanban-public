//! Signing in through an identity provider that speaks OpenID Connect.
//!
//! Any provider with a discovery document works: Keycloak, Entra ID, Okta, Google,
//! Authentik, Dex, and the like. It is set up with environment variables:
//!
//! - `OIDC_ISSUER`: the provider's issuer address, exactly as its discovery document
//!   states it. Setting this turns single sign-on on.
//! - `OIDC_CLIENT_ID` and `OIDC_CLIENT_SECRET`: this application as registered there. The
//!   secret can be left out for a public client; PKCE is always used.
//! - `OIDC_NAME`: what the button calls the provider, like `Okta`. Default: `single sign-on`.
//! - `OIDC_SCOPES`: scopes to ask for besides `openid`. Default: `email profile`. Add
//!   `groups` when the provider wants it for the groups claim.
//! - `OIDC_GROUPS_CLAIM`: the claim that lists a person's groups. Default: `groups`. A
//!   dotted path reaches into objects, like `realm_access.roles`.
//! - `OIDC_CLIENT_AUTH`: `post` sends the client secret in the form body instead of the
//!   `Authorization` header.
//! - `PUBLIC_URL`: this application's address as people's browsers see it, like
//!   `https://kanban.example.com`. The provider must allow `<PUBLIC_URL>/oidc/callback` as
//!   a redirect address. Without it the address of the request is used.
//! - `PASSWORD_LOGIN`: `off` leaves the provider as the only way in.

use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use openidconnect::{
    AuthType, AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, OAuth2TokenResponse,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
    core::{CoreAuthenticationFlow, CoreClient, CoreJwsSigningAlgorithm, CoreProviderMetadata},
    reqwest,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

/// How long the provider's discovery document and keys are kept before they are read again.
const METADATA_TTL: Duration = Duration::from_secs(3600);

/// How people sign in on this installation.
pub struct SignIn {
    /// The identity provider, when one is set up.
    pub oidc: Option<Oidc>,
    /// Whether an email and a password also work.
    pub passwords: bool,
}

impl SignIn {
    pub fn from_env() -> Self {
        let oidc = Oidc::from_env();
        let off = std::env::var("PASSWORD_LOGIN").is_ok_and(|value| matches!(value.trim(), "off" | "0" | "false" | "no"));
        if off && oidc.is_none() {
            eprintln!("PASSWORD_LOGIN=off is ignored: without OIDC_ISSUER nobody could sign in.");
        }
        Self { passwords: !(off && oidc.is_some()), oidc }
    }

    /// The name of the identity provider, for buttons and hints.
    pub fn provider_name(&self) -> Option<&str> {
        self.oidc.as_ref().map(|oidc| oidc.name.as_str())
    }
}

pub struct Oidc {
    issuer: String,
    client_id: String,
    client_secret: Option<String>,
    pub name: String,
    scopes: Vec<String>,
    groups_claim: String,
    secret_in_body: bool,
    public_url: Option<String>,
    http: reqwest::Client,
    metadata: Mutex<Option<(Instant, CoreProviderMetadata)>>,
}

/// What is kept in the browser between leaving for the provider and coming back.
#[derive(Serialize, Deserialize)]
pub struct Pending {
    pub state: String,
    pub nonce: String,
    pub verifier: String,
    /// The address the provider sends the browser back to.
    pub redirect: String,
    /// A team's invite code the person came in with.
    #[serde(default)]
    pub invite: String,
}

/// Who the provider says has signed in.
#[derive(Debug)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub email: String,
    /// `None` when the provider does not say.
    pub email_verified: Option<bool>,
    pub name: String,
    /// `None` when the provider sent no groups claim at all, which is not the same as
    /// being in no group.
    pub groups: Option<Vec<String>>,
}

/// Why signing in did not work, as the sign-in page words it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The provider could not be reached or is set up wrongly.
    Unreachable,
    /// The person said no at the provider, or the provider refused.
    Denied,
    /// The answer did not belong to a sign-in this browser started, or came too late.
    Stale,
    /// The provider's answer did not check out.
    Invalid,
    /// The provider shared no email address.
    NoEmail,
}

impl Problem {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Denied => "denied",
            Self::Stale => "stale",
            Self::Invalid => "invalid",
            Self::NoEmail => "noemail",
        }
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
}

impl Oidc {
    fn from_env() -> Option<Self> {
        let issuer = env("OIDC_ISSUER")?;
        let Some(client_id) = env("OIDC_CLIENT_ID") else {
            eprintln!("OIDC_ISSUER is set without OIDC_CLIENT_ID, so single sign-on is off.");
            return None;
        };
        let http = reqwest::ClientBuilder::new()
            // Following redirects would let a provider's answer lead the server anywhere.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .ok()?;
        Some(Self {
            issuer,
            client_id,
            client_secret: env("OIDC_CLIENT_SECRET"),
            name: env("OIDC_NAME").unwrap_or_else(|| "single sign-on".to_owned()),
            scopes: env("OIDC_SCOPES")
                .unwrap_or_else(|| "email profile".to_owned())
                .split([' ', ','])
                .filter(|scope| !scope.is_empty() && *scope != "openid")
                .map(str::to_owned)
                .collect(),
            groups_claim: env("OIDC_GROUPS_CLAIM").unwrap_or_else(|| "groups".to_owned()),
            secret_in_body: env("OIDC_CLIENT_AUTH").is_some_and(|how| how == "post"),
            public_url: env("PUBLIC_URL").map(|url| url.trim_end_matches('/').to_owned()),
            http,
            metadata: Mutex::new(None),
        })
    }

    /// Where the provider sends the browser back to. `origin` is the address of the
    /// request, used when `PUBLIC_URL` is not set.
    pub fn redirect_address(&self, origin: &str) -> String {
        format!("{}/oidc/callback", self.public_url.as_deref().unwrap_or(origin))
    }

    /// The provider's discovery document and keys, read again after a while or when
    /// `fresh` is asked for, as after a signature that did not verify.
    async fn metadata(&self, fresh: bool) -> Result<CoreProviderMetadata, Problem> {
        let mut kept = self.metadata.lock().await;
        if let Some((read, metadata)) = kept.as_ref()
            && !fresh
            && read.elapsed() < METADATA_TTL
        {
            return Ok(metadata.clone());
        }
        let issuer = IssuerUrl::new(self.issuer.clone()).map_err(|error| {
            eprintln!("OIDC_ISSUER is not a valid address: {error}");
            Problem::Unreachable
        })?;
        match CoreProviderMetadata::discover_async(issuer, &self.http).await {
            Ok(metadata) => {
                *kept = Some((Instant::now(), metadata.clone()));
                Ok(metadata)
            }
            Err(error) => {
                eprintln!("Could not read the identity provider's discovery document at {}: {error:?}", self.issuer);
                Err(Problem::Unreachable)
            }
        }
    }

    fn secret(&self) -> Option<ClientSecret> {
        self.client_secret.clone().map(ClientSecret::new)
    }

    /// The provider's address to send the browser to, and what to remember meanwhile.
    pub async fn start(&self, redirect: &str, invite: &str) -> Result<(String, Pending), Problem> {
        let metadata = self.metadata(false).await?;
        let redirect_url = RedirectUrl::new(redirect.to_owned()).map_err(|_| Problem::Unreachable)?;
        let client = CoreClient::from_provider_metadata(metadata, ClientId::new(self.client_id.clone()), self.secret())
            .set_redirect_uri(redirect_url);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut request = client
            .authorize_url(CoreAuthenticationFlow::AuthorizationCode, CsrfToken::new_random, Nonce::new_random)
            .set_pkce_challenge(challenge);
        for scope in &self.scopes {
            request = request.add_scope(Scope::new(scope.clone()));
        }
        let (url, state, nonce) = request.url();
        Ok((
            url.to_string(),
            Pending {
                state: state.secret().clone(),
                nonce: nonce.secret().clone(),
                verifier: verifier.secret().clone(),
                redirect: redirect.to_owned(),
                invite: invite.to_owned(),
            },
        ))
    }

    /// Trades the code the provider sent back for the person's identity, and checks it.
    pub async fn finish(&self, pending: &Pending, code: &str) -> Result<Identity, Problem> {
        self.finish_with(pending, code).await.map_err(|(problem, _)| problem)
    }

    async fn finish_with(&self, pending: &Pending, code: &str) -> Result<Identity, (Problem, bool)> {
        let metadata = self.metadata(false).await.map_err(|problem| (problem, false))?;
        let userinfo_endpoint = metadata.userinfo_endpoint().map(|url| url.url().clone());
        let allowed: Vec<CoreJwsSigningAlgorithm> = metadata
            .id_token_signing_alg_values_supported()
            .iter()
            // Only signatures made with the provider's own keys count, not ones anyone
            // holding the client secret could make.
            .filter(|alg| {
                !matches!(
                    alg,
                    CoreJwsSigningAlgorithm::HmacSha256
                        | CoreJwsSigningAlgorithm::HmacSha384
                        | CoreJwsSigningAlgorithm::HmacSha512
                        | CoreJwsSigningAlgorithm::None
                )
            })
            .cloned()
            .collect();
        let redirect_url = RedirectUrl::new(pending.redirect.clone()).map_err(|_| (Problem::Stale, false))?;
        let mut client =
            CoreClient::from_provider_metadata(metadata, ClientId::new(self.client_id.clone()), self.secret())
                .set_redirect_uri(redirect_url);
        if self.secret_in_body {
            client = client.set_auth_type(AuthType::RequestBody);
        }

        // The code can be traded once, so a failure here is not tried again.
        let tokens = client
            .exchange_code(AuthorizationCode::new(code.to_owned()))
            .map_err(|error| {
                eprintln!("The identity provider has no token endpoint: {error}");
                (Problem::Unreachable, false)
            })?
            .set_pkce_verifier(PkceCodeVerifier::new(pending.verifier.clone()))
            .request_async(&self.http)
            .await
            .map_err(|error| {
                eprintln!("The identity provider refused the sign-in code: {error:?}");
                (Problem::Invalid, false)
            })?;
        let Some(id_token) = tokens.id_token() else {
            eprintln!("The identity provider returned no ID token.");
            return Err((Problem::Invalid, false));
        };
        let verifier = client.id_token_verifier().set_allowed_algs(allowed);
        let claims = match id_token.claims(&verifier, &Nonce::new(pending.nonce.clone())) {
            Ok(claims) => claims,
            Err(error) => {
                eprintln!("The identity provider's ID token did not verify: {error}");
                // The provider may have changed its signing keys since they were read. This
                // code is spent, so read them afresh for the next try.
                let _ = self.metadata(true).await;
                return Err((Problem::Invalid, false));
            }
        };
        let subject = claims.subject().as_str().to_owned();
        let issuer = claims.issuer().as_str().to_owned();

        // The token is verified, so its other claims can be read as they are.
        let mut all = id_token
            .to_string()
            .split('.')
            .nth(1)
            .and_then(|payload| URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .unwrap_or(Value::Null);

        // What the token leaves out, the provider's user info may have.
        let wanted = ["email", &self.groups_claim];
        if let Some(endpoint) = userinfo_endpoint
            && wanted.iter().any(|claim| lookup(&all, claim).is_none())
        {
            let answer = self.http.get(endpoint).bearer_auth(tokens.access_token().secret()).send().await;
            if let Ok(answer) = answer
                && answer.status().is_success()
                && let Ok(body) = answer.bytes().await
                && let Ok(info) = serde_json::from_slice::<Value>(&body)
                // User info counts only when it is about the same person.
                && info.get("sub").and_then(Value::as_str) == Some(subject.as_str())
                && let (Some(all), Some(info)) = (all.as_object_mut(), info.as_object())
            {
                for (claim, value) in info {
                    all.entry(claim.clone()).or_insert_with(|| value.clone());
                }
            }
        }

        let text = |claim: &str| lookup(&all, claim).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        // Some providers put the address in the user name.
        let email = text("email")
            .or_else(|| text("preferred_username").filter(|name| name.contains('@')))
            .or_else(|| text("upn").filter(|name| name.contains('@')))
            .ok_or((Problem::NoEmail, false))?
            .to_owned();
        let email_verified = match lookup(&all, "email_verified") {
            Some(Value::Bool(verified)) => Some(*verified),
            Some(Value::String(verified)) => Some(verified == "true"),
            _ => None,
        };
        let name = text("name")
            .map(str::to_owned)
            .or_else(|| match (text("given_name"), text("family_name")) {
                (Some(given), Some(family)) => Some(format!("{given} {family}")),
                (Some(one), None) | (None, Some(one)) => Some(one.to_owned()),
                (None, None) => None,
            })
            .or_else(|| text("preferred_username").map(str::to_owned))
            .unwrap_or_default();
        let groups = lookup(&all, &self.groups_claim).and_then(|groups| match groups {
            Value::Array(groups) => Some(groups.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
            Value::String(one) => Some(vec![one.clone()]),
            _ => None,
        });
        Ok(Identity { issuer, subject, email, email_verified, name, groups })
    }
}

/// A claim by its name, or by a dotted path into nested objects. A name with dots in it,
/// as some providers use, is tried whole first.
fn lookup<'a>(claims: &'a Value, path: &str) -> Option<&'a Value> {
    if let Some(found) = claims.get(path) {
        return Some(found).filter(|found| !found.is_null());
    }
    let mut at = claims;
    for step in path.split('.') {
        at = at.get(step)?;
    }
    Some(at).filter(|found| !found.is_null())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::lookup;

    #[test]
    fn claims_are_found_by_name_or_path() {
        let claims = json!({
            "groups": ["aipe"],
            "realm_access": { "roles": ["admin"] },
            "https://example.com/groups": ["x"],
            "empty": null
        });
        assert_eq!(lookup(&claims, "groups"), Some(&json!(["aipe"])));
        assert_eq!(lookup(&claims, "realm_access.roles"), Some(&json!(["admin"])));
        assert_eq!(lookup(&claims, "https://example.com/groups"), Some(&json!(["x"])));
        assert_eq!(lookup(&claims, "empty"), None);
        assert_eq!(lookup(&claims, "missing.deeper"), None);
    }
}
