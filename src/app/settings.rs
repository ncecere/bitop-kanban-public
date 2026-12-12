//! Your account and the tokens AI agents sign in with.

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, context},
    icon::{icon, iconify::iconify_icon},
    router::{
        content::Form,
        error::{SeeOther, see_other},
        href, page, query_params, route,
    },
    session,
    view::{View, class, view},
};

use crate::{
    app::t::origin,
    auth::{MIN_PASSWORD_LEN, Web, hash_password, remember_appearance, require_user, store, verify_password},
    model::Appearance,
    oidc::SignIn,
    ui::{
        parts::{avatar, time},
        workspace::{chrome, page_data},
    },
};

/// A token that was just created. Its secret is shown this once.
struct Created {
    secret: String,
}

#[query_params]
struct SettingsQuery {
    password: Option<String>,
    /// What came of changing the name: `saved` or `refused`.
    name: Option<String>,
    /// The ticket for a token that was just created, to show its secret this once.
    token: Option<String>,
}

/// What came of changing the password.
struct PasswordResult {
    changed: bool,
    message: String,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let me = require_user(cx).await?;
    let store = store(cx);
    let tokens = store.api_tokens(me.id).web()?;
    let appearance = store.appearance(me.id).web()?;
    let sign_in = context::<SignIn>(cx);
    // An account made through the identity provider has no password to change.
    let has_password = sign_in.passwords && store.has_password(me.id).web()?;
    let through = sign_in.provider_name().filter(|_| store.has_identity(me.id).unwrap_or(false));
    let mcp_url = format!("{}/mcp", origin(cx));
    let created = query_params::<SettingsQuery>(cx)
        .ok()
        .and_then(|query| query.token.clone())
        .and_then(|ticket| store.take_once(me.id, &ticket))
        .map(|secret| Created { secret });
    let name_result = query_params::<SettingsQuery>(cx).ok().and_then(|query| query.name.clone());
    let name_refused = name_result.as_deref() == Some("refused");
    let name_saved = name_result.as_deref() == Some("saved");
    let password = query_params::<SettingsQuery>(cx)
        .ok()
        .and_then(|query| query.password.as_deref())
        .and_then(|outcome| match outcome {
            "changed" => Some(PasswordResult { changed: true, message: "Your password is changed.".to_owned() }),
            "wrong" => Some(PasswordResult { changed: false, message: "The current password is not right.".to_owned() }),
            "same" => Some(PasswordResult {
                changed: false,
                message: "That is the password you have now. Choose a different one.".to_owned(),
            }),
            "short" => Some(PasswordResult {
                changed: false,
                message: format!("The new password needs at least {MIN_PASSWORD_LEN} characters."),
            }),
            _ => None,
        });

    let data = page_data(cx).await?;

    Ok(view! {
        chrome(
            data: &data,
            heading: "Settings",
            <div class="settings page">
                <header class="page-head">
                    avatar(user: Some(me))
                    <div class="page-title">
                        <h2>(&me.name)</h2>
                        if me.role == crate::model::Role::Owner {
                            <p class="muted">"Workspace owner"</p>
                        }
                        <p class="muted">
                            "Signed in as " (&me.email)
                            if let Some(provider) = through {
                                ", through " (provider)
                            }
                        </p>
                    </div>
                    <form method="post" action="/logout">
                        <button class="btn" type="submit">
                            icon(data: iconify_icon!("lucide:log-out"))
                            "Sign out"
                        </button>
                    </form>
                </header>

                <section class="sec">
                    <div class="sec-about">
                        <h2>"Profile"</h2>
                        <p>"Your name is how teammates see you on work items, in comments and in history."</p>
                    </div>
                    <div class="sec-main">
                        <form class="inline-form" method="post" action=(href!(rename))>
                            <label>
                                "Name"
                                <input type="text" name="name" required="" pattern=".*\\S.*" title="A name needs at least one letter or number." maxlength="60" value=(&me.name)>
                            </label>
                            <button class="btn" type="submit">"Save"</button>
                        </form>
                        if name_saved {
                            <p class="form-ok" role="status">"Your name is saved."</p>
                        }
                        if name_refused {
                            <p class="form-error" role="alert">
                                "A name needs at least one letter or number, so yours is still " (&me.name) "."
                            </p>
                        }
                    </div>
                </section>

                <section class="sec" id="appearance">
                    <div class="sec-about">
                        <h2>"Appearance"</h2>
                        <p>
                            match appearance {
                                Appearance::System => "Follows this device: light when it is light, dark when it is dark.",
                                Appearance::Light => "Always light, on every board.",
                                Appearance::Dark => "Always dark, on every board.",
                            }
                            " This is your own setting. Each board keeps its colors."
                        </p>
                    </div>
                    <div class="sec-main">
                        <form class="appearance" method="post" action=(href!(set_appearance)) role="group" aria-label="Light or dark">
                            for choice in Appearance::ALL {
                                <button
                                    class=(class!("look", "on" if choice == appearance))
                                    type="submit"
                                    name="appearance"
                                    value=(choice.as_str())
                                    aria-pressed=(if choice == appearance { "true" } else { "false" })
                                >
                                    // A small drawing of the window in that look.
                                    <span class=(class!("look-art", "look-dark" if choice == Appearance::Dark)) aria-hidden="true">
                                        <i></i><i></i><i></i>
                                        if choice == Appearance::System {
                                            <span class="look-art look-dark look-half"><i></i><i></i><i></i></span>
                                        }
                                    </span>
                                    <span class="look-name">
                                        match choice {
                                            Appearance::System => icon(data: iconify_icon!("lucide:monitor")),
                                            Appearance::Light => icon(data: iconify_icon!("lucide:sun")),
                                            Appearance::Dark => icon(data: iconify_icon!("lucide:moon")),
                                        }
                                        (choice.label())
                                    </span>
                                </button>
                            }
                        </form>
                    </div>
                </section>

                if has_password {
                    <section class="sec" id="password">
                        <div class="sec-about">
                            <h2>"Password"</h2>
                            <p>"At least " (MIN_PASSWORD_LEN) " characters. Changing it signs you out on your other devices."</p>
                        </div>
                        <div class="sec-main">
                            if let Some(result) = &password {
                                <p class=(if result.changed { "form-ok" } else { "form-error" }) role="status">(&result.message)</p>
                            }
                            <form class="stack-form" method="post" action=(href!(change_password))>
                                <label>
                                    "Current password"
                                    <input type="password" name="current" required="" autocomplete="current-password">
                                </label>
                                <label>
                                    "New password"
                                    <input type="password" name="new" required="" minlength=(MIN_PASSWORD_LEN) autocomplete="new-password">
                                </label>
                                <div>
                                    <button class="btn" type="submit">"Change password"</button>
                                </div>
                            </form>
                        </div>
                    </section>
                }

                <section class="sec" id="agents">
                    <div class="sec-about">
                        <h2>"AI agents"</h2>
                        <p>
                            "Agents such as Claude read and change the boards of your teams through the MCP server. An agent signs in with one of your tokens, and its changes show in history under your name with an agent mark."
                        </p>
                    </div>
                    <div class="sec-main">
                        <label class="field" for="mcp-url">"MCP server"</label>
                        <div class="copy-row">
                            <input type="text" readonly="" id="mcp-url" value=(&mcp_url) data-select="">
                            <button class="btn" type="button" data-copy="mcp-url">"Copy"</button>
                        </div>
                        if let Some(created) = &created {
                            <div class="token-new" role="status">
                                <strong>"Copy this token now. It is not shown again."</strong>
                                <div class="copy-row">
                                    <input type="text" readonly="" id="new-token" value=(&created.secret) data-select="">
                                    <button class="btn" type="button" data-copy="new-token">"Copy"</button>
                                </div>
                                <p class="muted">"To connect Claude Code, run:"</p>
                                <div class="copy-row">
                                    <pre id="new-token-command"><code>
                                        "claude mcp add --transport http bitop-kanban " (&mcp_url)
                                        " --header \"Authorization: Bearer " (&created.secret) "\""
                                    </code></pre>
                                    <button class="btn" type="button" data-copy="new-token-command">"Copy"</button>
                                </div>
                            </div>
                        }
                        <h3 class="sec-sub">
                            "Tokens"
                            if !tokens.is_empty() {
                                <span class="count">(tokens.len())</span>
                            }
                        </h3>
                        if tokens.is_empty() && created.is_none() {
                            <p class="muted">"No tokens yet. Create one for each agent, so you can revoke them one at a time."</p>
                        }
                        <ul class="tokens rows">
                            for token in &tokens {
                                <li>
                                    icon(data: iconify_icon!("lucide:key-round"))
                                    <span class="who">
                                        <strong>(&token.name)</strong>
                                        <span class="muted">
                                            "created " time(unix: token.created_at)
                                            if let Some(at) = token.last_used_at {
                                                " · last used " time(unix: at)
                                            } else {
                                                " · never used"
                                            }
                                        </span>
                                    </span>
                                    <code>(&token.prefix) "…"</code>
                                    <form method="post" action=(href!(delete_token))>
                                        <input type="hidden" name="id" value=(token.id)>
                                        <button
                                            class="btn quiet danger"
                                            type="submit"
                                            data-confirm=(format!("Revoke the token \"{}\"? Agents using it lose access.", token.name))
                                        >
                                            "Revoke"
                                        </button>
                                    </form>
                                </li>
                            }
                        </ul>
                        <form class="inline-form" method="post" action=(href!(create_token))>
                            <label>
                                "New token"
                                <input type="text" name="name" required="" maxlength="40" placeholder="For example: Claude on my laptop">
                            </label>
                            <button class="btn btn-primary" type="submit">"Create token"</button>
                        </form>
                    </div>
                </section>
            </div>
        )
    })
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

#[route(POST "./rename")]
async fn rename(cx: &Cx, Form(input): Form<Name>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    // A name the store rejects, such as an empty one, leaves the old name in place, and
    // the page says so.
    let back = href!(page).resolve(cx);
    Ok(match store(cx).rename_user(me.id, &input.name) {
        Ok(_) => see_other(format!("{back}?name=saved")),
        Err(_) => see_other(format!("{back}?name=refused")),
    })
}

#[derive(Deserialize)]
struct Look {
    appearance: String,
}

#[route(POST "./appearance")]
async fn set_appearance(cx: &Cx, Form(input): Form<Look>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    if let Some(appearance) = Appearance::parse(&input.appearance) {
        store(cx).set_appearance(me.id, appearance).web()?;
        remember_appearance(cx, appearance);
    }
    Ok(see_other(format!("{}#appearance", href!(page).resolve(cx))))
}

#[route(POST "./token")]
async fn create_token(cx: &Cx, Form(input): Form<Name>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    let secret = store.create_api_token(me.id, &input.name).web()?;
    // The page that follows shows the secret once. Its address carries a ticket, not the
    // secret, and loading it again does not create another token.
    let ticket = store.show_once(me.id, secret);
    Ok(see_other(format!("{}?token={ticket}#agents", href!(page).resolve(cx))))
}

#[derive(Deserialize)]
struct TokenId {
    id: i64,
}

#[route(POST "./token-delete")]
async fn delete_token(cx: &Cx, Form(input): Form<TokenId>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    store(cx).delete_api_token(me.id, input.id).web()?;
    Ok(see_other(href!(page).resolve(cx)))
}

#[derive(Deserialize)]
struct NewPassword {
    current: String,
    new: String,
}

#[route(POST "./password")]
async fn change_password(cx: &Cx, Form(input): Form<NewPassword>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    if !context::<SignIn>(cx).passwords {
        return Ok(see_other(href!(page).resolve(cx)));
    }
    let outcome = if !verify_password(&store.password_hash(me.id).web()?, &input.current) {
        "wrong"
    } else if input.new.chars().count() < MIN_PASSWORD_LEN {
        "short"
    } else if input.new == input.current {
        "same"
    } else {
        store.set_password(me.id, &hash_password(&input.new)?).web()?;
        // Whoever else is signed in with the old password is signed out.
        if let Some(token_hash) = session::token_hash(cx).await? {
            store.delete_other_sessions(me.id, &token_hash.to_vec()).web()?;
        }
        "changed"
    };
    // Back to the page with a plain address, so reloading it does not send the form again.
    Ok(see_other(format!("/settings?password={outcome}#password")))
}
