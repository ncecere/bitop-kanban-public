use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, context, try_context},
    router::{
        Body, Method, StatusCode,
        content::Form,
        error::{SeeOther, redirect, rewrite, see_other},
        href, page, query_params, route,
    },
    icon::{icon, iconify::iconify_icon},
    view::{View, class, view},
};

use crate::{
    auth::{LoginThrottle, Web, authenticate, current_user, remember_appearance, sign_in, store},
    oidc::SignIn,
};

#[query_params]
struct LoginQuery {
    /// A team's invite code, for someone joining with an account they already have.
    invite: Option<String>,
    /// Set after a password was set through a reset link.
    reset: Option<String>,
    /// Why signing in through the identity provider did not work.
    sso: Option<String>,
}

/// Carried through a rewrite so the page can show what went wrong.
struct Failed {
    email: String,
    invite: String,
    message: &'static str,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    if store(cx).user_count().web()? == 0 {
        return Err(redirect("/join").into());
    }
    if current_user(cx).await?.is_some() {
        return Err(redirect("/").into());
    }
    let failed = try_context::<Failed>(cx);
    let invite = match failed {
        Some(failed) => failed.invite.clone(),
        None => query_params::<LoginQuery>(cx)
            .ok()
            .and_then(|query| query.invite.clone())
            .unwrap_or_default(),
    };

    let reset_done = query_params::<LoginQuery>(cx).ok().is_some_and(|query| query.reset.is_some());
    let sign_in = context::<SignIn>(cx);
    let provider = sign_in.provider_name();
    let sso_failed = query_params::<LoginQuery>(cx).ok().and_then(|query| query.sso.as_deref()).map(|code| match code {
        "unreachable" => "The identity provider could not be reached. Try again in a moment, or tell whoever runs this server.",
        "denied" => "Signing in was cancelled or refused at the identity provider.",
        "stale" => "That sign-in took too long or was started in another window. Start again.",
        "noemail" => "The identity provider did not share your email address, which an account here needs. Tell whoever runs it.",
        "unverified" => "There is already an account with your email address, and the identity provider has not confirmed that the address is yours. Confirm it there, then sign in again.",
        "off" => "This account has been turned off. Ask an admin of your team.",
        _ => "The identity provider's answer could not be checked. Start again, and tell whoever runs this server if it keeps happening.",
    });
    let start = if invite.is_empty() { "/oidc/start".to_owned() } else { format!("/oidc/start?invite={invite}") };
    let stale = !invite.is_empty() && store(cx).team_by_invite(&invite).web()?.is_none();
    let invite = if stale { String::new() } else { invite };

    Ok(view! {
        if failed.is_some() {
            (StatusCode::UNPROCESSABLE_ENTITY)
        }
        <main class="auth">
            <form class="auth-card" method="post" action=(href!(submit))>
                <h1>"Sign in"</h1>
                if let Some(failed) = failed {
                    <p class="form-error" role="alert">(failed.message)</p>
                }
                if let Some(message) = sso_failed {
                    <p class="form-error" role="alert">(message)</p>
                }
                if stale {
                    <p class="form-error" role="alert">
                        "That invite link has been replaced and no longer works. Ask your team for the current one. If you already have an account you can still sign in."
                    </p>
                }
                if reset_done {
                    <p class="form-ok" role="status">"Your new password is set. Sign in with it."</p>
                }
                if let Some(provider) = provider {
                    <a class="btn btn-primary sso-btn" href=(&start)>
                        icon(data: iconify_icon!("lucide:key-round"))
                        "Sign in with " (provider)
                    </a>
                }
                if sign_in.passwords {
                    if provider.is_some() {
                        <p class="auth-or"><span>"or with a password"</span></p>
                    }
                    <input type="hidden" name="invite" value=(&invite)>
                    <label>
                        "Email"
                        <input
                            type="email"
                            name="email"
                            autocomplete="username"
                            required=""
                            autofocus=(provider.is_none().then_some(""))
                            value=(failed.map(|failed| failed.email.as_str()))
                        >
                    </label>
                    <label>
                        "Password"
                        <input type="password" name="password" autocomplete="current-password" required="">
                    </label>
                    <button class=(class!("btn", "btn-primary" if provider.is_none())) type="submit">"Sign in"</button>
                }
                if let Some(provider) = provider {
                    <p class="auth-hint">
                        "New here? Sign in with " (provider) ". Your groups there or a teammate's invite link put you on a team."
                    </p>
                } else {
                    <p class="auth-hint">"New here? Ask a teammate for their team's invite link."</p>
                }
                if sign_in.passwords {
                    <p class="auth-hint">"Forgot your password? Ask an admin of your team for a link to set a new one. They find it on the team's page."</p>
                }
            </form>
        </main>
    })
}

#[derive(Deserialize)]
struct Credentials {
    email: String,
    password: String,
    #[serde(default)]
    invite: String,
}

#[route(POST "./submit")]
async fn submit(cx: &Cx, Form(credentials): Form<Credentials>) -> Result<SeeOther> {
    let Credentials { email, password, invite } = credentials;
    if !context::<SignIn>(cx).passwords {
        return Ok(see_other("/login"));
    }
    let throttle = context::<LoginThrottle>(cx);

    let message = if !throttle.allows(&email) {
        "Too many attempts. Wait a few minutes and try again."
    } else if let Some(user) = authenticate(cx, &email, &password)? {
        throttle.clear(&email);
        sign_in(cx, &user).await?;
        remember_appearance(cx, store(cx).appearance(user.id).web()?);
        if let Some(team) = store(cx).team_by_invite(&invite).web()? {
            store(cx).add_member(team.id, user.id).web()?;
        }
        return Ok(see_other("/"));
    } else {
        throttle.record_failure(&email);
        "That email and password do not match an account."
    };

    // Rewrite the POST to the page to keep the email and the error in the request.
    Err(rewrite(href!(page).resolve(cx), Body::empty())
        .method(Method::GET)
        .with(Failed { email, invite, message })
        .into())
}
