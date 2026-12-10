//! Accounts and sessions.
//!
//! Topcoat keeps the session token in a cookie. The database stores the token's hash,
//! the user, and the expiry time.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, UNIX_EPOCH},
};

use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use topcoat::{
    Result,
    context::{Cx, context, memoize},
    cookie::{Cookie, Cookies, SameSite, cookies},
    router::{
        error::{RouterErrorExt, bad_request, internal_server_error, not_found},
        request::headers,
    },
    session::{self, Token, TokenStore, TokenStoreFuture},
};

use crate::{
    model::{Appearance, User},
    store::{Store, StoreError, StoreResult, now},
};

/// The shortest password an account can have.
pub const MIN_PASSWORD_LEN: usize = 8;

/// The store shared by every request.
pub fn store(cx: &Cx) -> &Store {
    context::<Store>(cx)
}

/// Turns storage errors into the matching HTTP responses.
pub trait Web<T> {
    fn web(self) -> Result<T>;
}

impl<T> Web<T> for StoreResult<T> {
    fn web(self) -> Result<T> {
        self.map_err(|error| match error {
            StoreError::NotFound(_) => not_found().into(),
            StoreError::Invalid(message) => bad_request(message).into(),
            StoreError::Db(error) => internal_server_error(error).into(),
        })
    }
}

pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|error| topcoat::Error::msg(error.to_string()))?;
    Ok(hash.to_string())
}

pub fn verify_password(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| {
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

/// Checks an email and password, returning the account when they match.
pub fn authenticate(cx: &Cx, email: &str, password: &str) -> Result<Option<User>> {
    let found = store(cx).credentials(email).web()?;
    let Some((user, hash)) = found else {
        // Spend the same time as a real check, so timing does not reveal accounts.
        let _ = hash_password(password);
        return Ok(None);
    };
    if user.disabled || !verify_password(&hash, password) {
        return Ok(None);
    }
    Ok(Some(user))
}

pub async fn sign_in(cx: &Cx, user: &User) -> Result<()> {
    let session = session::start(cx).await?;
    let expires_at = session
        .expires_at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    store(cx)
        .create_session(&session.token_hash.to_vec(), user.id, expires_at)
        .web()
}

pub async fn sign_out(cx: &Cx) -> Result<()> {
    if let Some(token_hash) = session::stop(cx).await? {
        store(cx).delete_session(&token_hash.to_vec()).web()?;
    }
    Ok(())
}

/// The signed-in user, or `None` when the session is missing or expired. The result is
/// cached for the request.
#[memoize(as_ref)]
pub async fn current_user(cx: &Cx) -> Result<Option<User>> {
    let Some(token_hash) = session::token_hash(cx).await? else {
        return Ok(None);
    };
    store(cx).session_user(&token_hash.to_vec()).web()
}

/// Requires a valid session and redirects to sign-in when there is none. Call this from
/// every protected page and shard.
pub async fn require_user(cx: &Cx) -> Result<&User> {
    let user = current_user(cx).await?;
    Ok(user.as_ref().ok_or_redirect("/login")?)
}

/// Requires a valid session and answers 401 when there is none. Call this from
/// procedures and JSON routes, where a redirect would be of no use.
pub async fn require_user_api(cx: &Cx) -> Result<&User> {
    let user = current_user(cx).await?;
    Ok(user.as_ref().ok_or_unauthorized()?)
}

/// Whether the browser reached the server over HTTPS, directly or through a proxy.
pub fn is_https(cx: &Cx) -> bool {
    let forwarded = headers(cx)
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|proto| proto.eq_ignore_ascii_case("https"));
    forwarded || std::env::var("BITOP_SECURE_COOKIES").is_ok_and(|value| value == "1")
}

const APPEARANCE_COOKIE: &str = "bitop_appearance";

/// Whether to draw this page light, dark, or as the device is set: the choice of whoever
/// is signed in, and before that the choice last made in this browser.
pub async fn appearance(cx: &Cx) -> Result<Appearance> {
    if let Some(user) = current_user(cx).await? {
        return store(cx).appearance(user.id).web();
    }
    Ok(cookies(cx)
        .get(APPEARANCE_COOKIE)
        .and_then(|cookie| Appearance::parse(cookie.value_trimmed()))
        .unwrap_or_default())
}

/// Keeps a person's choice in this browser too, so the pages shown before they sign in
/// next time match it.
pub fn remember_appearance(cx: &Cx, appearance: Appearance) {
    let cookie = Cookie::build((APPEARANCE_COOKIE, appearance.as_str()))
        .path("/")
        .same_site(SameSite::Lax)
        .secure(is_https(cx))
        .max_age(topcoat::cookie::time::Duration::days(400))
        .build();
    cookies(cx).add(cookie);
}

/// Carries the session token in an `HttpOnly`, `SameSite=Lax` cookie.
///
/// Topcoat's default store always marks the cookie `Secure`, which browsers drop on a
/// plain-HTTP address such as a server on the office network. This store adds `Secure`
/// only when the request came over HTTPS, so both setups work.
pub struct SessionCookie;

const SESSION_COOKIE: &str = "bitop_session";

impl TokenStore for SessionCookie {
    fn read<'a>(&'a self, cx: &'a Cx) -> TokenStoreFuture<'a, Option<Token>> {
        Box::pin(async move {
            let Some(cookie) = cookies(cx).get(SESSION_COOKIE) else {
                return Ok(None);
            };
            Ok(Token::decode(cookie.value_trimmed()).ok())
        })
    }

    fn write<'a>(&'a self, cx: &'a Cx, token: Token, max_age: Duration) -> TokenStoreFuture<'a, ()> {
        Box::pin(async move {
            let cookie = Cookie::build((SESSION_COOKIE, token.encode()))
                .path("/")
                .http_only(true)
                .same_site(SameSite::Lax)
                .secure(is_https(cx))
                .max_age(topcoat::cookie::time::Duration::try_from(max_age)?)
                .build();
            cookies(cx).add(cookie);
            Ok(())
        })
    }

    fn delete<'a>(&'a self, cx: &'a Cx) -> TokenStoreFuture<'a, ()> {
        Box::pin(async move {
            cookies(cx).remove(Cookie::build((SESSION_COOKIE, "")).path("/").build());
            Ok(())
        })
    }
}

/// Slows down password guessing: a handful of failed sign-ins per email address, then a
/// wait.
#[derive(Default)]
pub struct LoginThrottle {
    failures: Mutex<HashMap<String, (u32, i64)>>,
}

impl LoginThrottle {
    const MAX_FAILURES: u32 = 8;
    const WINDOW_SECS: i64 = 10 * 60;

    /// Whether another attempt for this email is allowed right now.
    pub fn allows(&self, email: &str) -> bool {
        let failures = self.failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match failures.get(&email.trim().to_lowercase()) {
            Some((count, since)) => {
                *count < Self::MAX_FAILURES || now() - since > Self::WINDOW_SECS
            }
            None => true,
        }
    }

    pub fn record_failure(&self, email: &str) {
        let mut failures = self.failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let at = now();
        failures.retain(|_, (_, since)| at - *since <= Self::WINDOW_SECS);
        let entry = failures.entry(email.trim().to_lowercase()).or_insert((0, at));
        entry.0 += 1;
    }

    pub fn clear(&self, email: &str) {
        self.failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&email.trim().to_lowercase());
    }
}
