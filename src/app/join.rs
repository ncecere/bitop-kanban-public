//! Creating an account. The first one sets the server up with its first team; later
//! ones come in through a team's invite link.

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, context, try_context},
    icon::{icon, iconify::iconify_icon},
    router::{
        Body, Method, StatusCode,
        content::Form,
        error::{SeeOther, redirect, rewrite, see_other},
        href, page, query_params, route,
    },
    view::{View, ViewExt, view},
};

use crate::{
    auth::{MIN_PASSWORD_LEN, Web, current_user, hash_password, sign_in, store},
    model::Theme,
    oidc::SignIn,
    store::StoreError,
};

#[query_params]
struct JoinQuery {
    invite: Option<String>,
}

struct Failed {
    name: String,
    email: String,
    invite: String,
    message: String,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let store = store(cx);
    let first = store.user_count().web()? == 0;
    let failed = try_context::<Failed>(cx);
    let invite = match failed {
        Some(failed) => failed.invite.clone(),
        None => query_params::<JoinQuery>(cx)
            .ok()
            .and_then(|query| query.invite.clone())
            .unwrap_or_default(),
    };
    let team = store.team_by_invite(&invite).web()?;

    // Someone who is signed in is asked first: opening a link should not change anything.
    if let Some(user) = current_user(cx).await? {
        let member = match &team {
            Some(team) => store.is_member(team.id, user.id).web()?,
            None => false,
        };
        if let (Some(team), true) = (&team, member) {
            return Err(redirect(team.url()).into());
        }
        return Ok(view! {
            <main class="auth">
                if let Some(team) = &team {
                    <form class="auth-card" method="post" action=(href!(accept))>
                        <h1>"Join " (&team.name) "?"</h1>
                        <p class="auth-hint">
                            "You are signed in as " (&user.name) " (" (&user.email) "). Joining lets you open and change all of this team's boards."
                        </p>
                        <input type="hidden" name="invite" value=(&invite)>
                        <button class="btn btn-primary" type="submit">"Join " (&team.name)</button>
                        <a class="auth-hint" href="/">"Not now"</a>
                    </form>
                } else {
                    <div class="auth-card error-card">
                        <h1>"This invite link no longer works"</h1>
                        <p class="auth-hint">"It was replaced or mistyped. Ask someone on the team for the current link."</p>
                        <a class="btn btn-primary" href="/">"All boards"</a>
                    </div>
                }
            </main>
        }
        .boxed());
    }
    let sign_in = context::<SignIn>(cx);
    let provider = sign_in.provider_name();
    let start = if invite.is_empty() { "/oidc/start".to_owned() } else { format!("/oidc/start?invite={invite}") };
    if !first && team.is_none() && failed.is_none() {
        // A link that was replaced still says why it no longer works.
        let to = if invite.is_empty() { "/login".to_owned() } else { format!("/login?invite={invite}") };
        return Err(redirect(to).into());
    }

    Ok(view! {
        if failed.is_some() {
            (StatusCode::UNPROCESSABLE_ENTITY)
        }
        <main class="auth">
            <form class="auth-card" method="post" action=(href!(submit))>
                if first {
                    <h1>"Set up Bitop Kanban"</h1>
                    if sign_in.passwords {
                        <p class="auth-hint">"Create the first account and your team. You can invite people and add more teams afterwards."</p>
                    }
                } else if let Some(team) = &team {
                    <h1>"Join " (&team.name)</h1>
                    <p class="auth-hint">
                        if sign_in.passwords { "Create your account to work on this team's boards." } else { "Sign in to work on this team's boards." }
                    </p>
                } else {
                    <h1>"Join"</h1>
                }
                if let Some(failed) = failed {
                    <p class="form-error" role="alert">(&failed.message)</p>
                }
                if let Some(provider) = provider {
                    <a class="btn btn-primary sso-btn" href=(&start)>
                        icon(data: iconify_icon!("lucide:key-round"))
                        if first { "Set up with " } else { "Continue with " }
                        (provider)
                    </a>
                    if first && !sign_in.passwords {
                        <p class="auth-hint">"Whoever signs in first sets this installation up and names its first team."</p>
                    }
                }
                if sign_in.passwords {
                if provider.is_some() {
                    <p class="auth-or"><span>"or with a password"</span></p>
                }
                <input type="hidden" name="invite" value=(&invite)>
                <label>
                    "Your name"
                    <input
                        type="text"
                        name="name"
                        autocomplete="name"
                        required=""
                        autofocus=""
                        value=(failed.map(|failed| failed.name.as_str()))
                    >
                </label>
                <label>
                    "Email"
                    <input
                        type="email"
                        name="email"
                        autocomplete="username"
                        required=""
                        value=(failed.map(|failed| failed.email.as_str()))
                    >
                </label>
                <label>
                    "Password"
                    <input
                        type="password"
                        name="password"
                        autocomplete="new-password"
                        required=""
                        minlength=(MIN_PASSWORD_LEN)
                    >
                    <small>"At least " (MIN_PASSWORD_LEN) " characters."</small>
                </label>
                if first {
                    <label>
                        "Team name"
                        <input type="text" name="team" placeholder="For example: AIPE" maxlength="60">
                        <small>"The team starts with one board of the same name. Add a board per service afterwards."</small>
                    </label>
                }
                <button class=(if provider.is_some() { "btn" } else { "btn btn-primary" }) type="submit">
                    if first {
                        "Create account and team"
                    } else {
                        "Create account"
                    }
                </button>
                }
                if !first && sign_in.passwords {
                    <a class="auth-hint" href=(format!("/login?invite={invite}"))>"I already have an account"</a>
                }
            </form>
        </main>
    }
    .boxed())
}

#[derive(Deserialize)]
struct Invite {
    invite: String,
}

/// A signed-in person said yes to joining a team.
#[route(POST "./accept")]
async fn accept(cx: &Cx, Form(input): Form<Invite>) -> Result<SeeOther> {
    let store = store(cx);
    let Some(user) = current_user(cx).await? else {
        return Ok(see_other(format!("/login?invite={}", input.invite)));
    };
    match store.team_by_invite(&input.invite).web()? {
        Some(team) => {
            store.add_member(team.id, user.id).web()?;
            Ok(see_other(team.url()))
        }
        None => Ok(see_other(format!("/join?invite={}", input.invite))),
    }
}

#[derive(Deserialize)]
struct Account {
    name: String,
    email: String,
    password: String,
    #[serde(default)]
    invite: String,
    #[serde(default)]
    team: String,
}

#[route(POST "./submit")]
async fn submit(cx: &Cx, Form(account): Form<Account>) -> Result<SeeOther> {
    let store = store(cx);
    let first = store.user_count().web()? == 0;
    if !context::<SignIn>(cx).passwords {
        return Ok(see_other("/join"));
    }

    let fail = |account: Account, message: String| {
        Err(rewrite(href!(page).resolve(cx), Body::empty())
            .method(Method::GET)
            .with(Failed {
                name: account.name,
                email: account.email,
                invite: account.invite,
                message,
            })
            .into())
    };

    let team = store.team_by_invite(&account.invite).web()?;
    if !first && team.is_none() {
        return fail(account, "This invite link is no longer valid. Ask for a new one.".to_owned());
    }
    if account.password.chars().count() < MIN_PASSWORD_LEN {
        return fail(account, format!("Use a password of at least {MIN_PASSWORD_LEN} characters."));
    }

    let hash = hash_password(&account.password)?;
    let user = match store.create_user(&account.name, &account.email, &hash) {
        Ok(user) => user,
        Err(StoreError::Invalid(message)) if message.contains("already exists") && !first => {
            return fail(account, format!("{message} If it is yours, choose \"I already have an account\" below and sign in."));
        }
        Err(StoreError::Invalid(message)) => return fail(account, message),
        Err(error) => return Err(error.into()),
    };
    sign_in(cx, &user).await?;

    match team {
        Some(team) => store.add_member(team.id, user.id).web()?,
        None => {
            let name = if account.team.trim().is_empty() { "My Team" } else { account.team.trim() };
            let team = store.create_team(name, user.id).web()?;
            let key = store.free_key(name).web()?;
            store
                .create_project(team.id, name, &key, "kanban", &Theme::default())
                .web()?;
        }
    }
    Ok(see_other("/"))
}
