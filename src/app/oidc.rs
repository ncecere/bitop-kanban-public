//! The two addresses of signing in through an identity provider: one sends the browser
//! there, the other takes it back.

use topcoat::{
    Result,
    context::{Cx, context},
    cookie::{Cookie, Cookies, SameSite, cookies},
    router::{
        error::{SeeOther, see_other},
        query_params, route,
    },
};

use crate::{
    app::t::origin,
    auth::{Web, is_https, remember_appearance, sign_in, store},
    oidc::{Pending, Problem, SignIn},
    store::StoreError,
};

/// Holds what is needed to check the provider's answer. It lives ten minutes and is
/// sent only to these two addresses.
const PENDING_COOKIE: &str = "bitop_oidc";

fn failed(problem: Problem, invite: &str) -> SeeOther {
    let invite = if invite.is_empty() { String::new() } else { format!("&invite={invite}") };
    see_other(format!("/login?sso={}{invite}", problem.code()))
}

/// Keeps only what an invite code can be made of, so nothing else rides along in an address.
fn clean_invite(invite: Option<&str>) -> String {
    invite.unwrap_or_default().chars().filter(char::is_ascii_alphanumeric).take(64).collect()
}

#[query_params]
struct Start {
    invite: Option<String>,
}

#[route(GET "/oidc/start")]
async fn start(cx: &Cx) -> Result<SeeOther> {
    let invite = clean_invite(query_params::<Start>(cx).ok().and_then(|query| query.invite.as_deref()));
    let Some(oidc) = &context::<SignIn>(cx).oidc else {
        return Ok(see_other("/login"));
    };
    let redirect = oidc.redirect_address(&origin(cx));
    let (address, pending) = match oidc.start(&redirect, &invite).await {
        Ok(started) => started,
        Err(problem) => return Ok(failed(problem, &invite)),
    };
    let cookie = Cookie::build((PENDING_COOKIE, serde_json::to_string(&pending)?))
        .path("/oidc")
        .http_only(true)
        // Lax, so the cookie comes along when the provider sends the browser back.
        .same_site(SameSite::Lax)
        .secure(is_https(cx))
        .max_age(topcoat::cookie::time::Duration::minutes(10))
        .build();
    cookies(cx).add(cookie);
    Ok(see_other(address))
}

#[query_params]
struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

#[route(GET "/oidc/callback")]
async fn callback(cx: &Cx) -> Result<SeeOther> {
    let answer = query_params::<Callback>(cx).ok();
    let pending: Option<Pending> =
        cookies(cx).get(PENDING_COOKIE).and_then(|cookie| serde_json::from_str(cookie.value()).ok());
    cookies(cx).remove(Cookie::build((PENDING_COOKIE, "")).path("/oidc").build());

    let Some(oidc) = &context::<SignIn>(cx).oidc else {
        return Ok(see_other("/login"));
    };
    let Some(pending) = pending else {
        return Ok(failed(Problem::Stale, ""));
    };
    let invite = pending.invite.clone();
    let (code, state) = match answer {
        Some(answer) if answer.error.is_some() => return Ok(failed(Problem::Denied, &invite)),
        Some(answer) => (answer.code.clone().unwrap_or_default(), answer.state.clone().unwrap_or_default()),
        None => return Ok(failed(Problem::Stale, &invite)),
    };
    // The answer must belong to the sign-in this browser started.
    if code.is_empty() || state != pending.state {
        return Ok(failed(Problem::Stale, &invite));
    }
    let identity = match oidc.finish(&pending, &code).await {
        Ok(identity) => identity,
        Err(problem) => return Ok(failed(problem, &invite)),
    };

    let store = store(cx);
    let first = store.user_count().web()? == 0;
    let found = store.user_for_identity(
        &identity.issuer,
        &identity.subject,
        &identity.email,
        identity.email_verified,
        &identity.name,
    );
    let user = match found {
        Ok((user, _)) => user,
        Err(StoreError::Invalid(message)) => {
            let reason = if message.contains("turned off") { "off" } else { "unverified" };
            return Ok(see_other(format!("/login?sso={reason}")));
        }
        Err(error) => return Err(error).web(),
    };
    sign_in(cx, &user).await?;
    remember_appearance(cx, store.appearance(user.id).web()?);

    // Teams follow the person's groups at the provider, when it shares them.
    if let Some(groups) = &identity.groups {
        store.sync_sso_teams(user.id, groups).web()?;
    }
    if let Some(team) = store.team_by_invite(&invite).web()? {
        store.add_member(team.id, user.id).web()?;
        return Ok(see_other(team.url()));
    }
    // Whoever sets the installation up needs a team before anything else.
    if first && store.teams_for(user.id).web()?.is_empty() {
        return Ok(see_other("/teams/new"));
    }
    Ok(see_other("/"))
}
