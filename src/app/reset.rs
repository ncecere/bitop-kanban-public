//! Setting a new password through a link an admin made.

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, context, try_context},
    router::{
        Body, Method, StatusCode,
        content::Form,
        error::{SeeOther, not_found, rewrite, see_other},
        href, page, query_params, route,
    },
    view::{View, view},
};

use crate::{
    auth::{MIN_PASSWORD_LEN, Web, hash_password, store},
    oidc::SignIn,
    store::StoreError,
};

#[query_params]
struct ResetQuery {
    code: Option<String>,
}

struct Failed {
    code: String,
    message: String,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    // Where the identity provider is the only way in, there are no passwords to set.
    if !context::<SignIn>(cx).passwords {
        return Err(not_found().into());
    }
    let failed = try_context::<Failed>(cx);
    let code = match failed {
        Some(failed) => failed.code.clone(),
        None => query_params::<ResetQuery>(cx).ok().and_then(|query| query.code.clone()).unwrap_or_default(),
    };
    let user = store(cx).password_reset_user(&code).web()?;

    Ok(view! {
        if failed.is_some() {
            (StatusCode::UNPROCESSABLE_ENTITY)
        }
        <main class="auth">
            if let Some(user) = &user {
                <form class="auth-card" method="post" action=(href!(submit))>
                    <h1>"Set a new password"</h1>
                    <p class="auth-hint">"For " (&user.name) " (" (&user.email) "). This link works once."</p>
                    if let Some(failed) = failed {
                        <p class="form-error" role="alert">(&failed.message)</p>
                    }
                    <input type="hidden" name="code" value=(&code)>
                    <label>
                        "New password"
                        <input
                            type="password"
                            name="password"
                            required=""
                            autofocus=""
                            minlength=(MIN_PASSWORD_LEN)
                            autocomplete="new-password"
                        >
                        <small>"At least " (MIN_PASSWORD_LEN) " characters."</small>
                    </label>
                    <button class="btn btn-primary" type="submit">"Set password"</button>
                </form>
            } else {
                <div class="auth-card">
                    <h1>"This link no longer works"</h1>
                    <p class="auth-hint">
                        "A link to set a new password works once and for one day. Ask an admin of your team for a new one."
                    </p>
                    <a class="btn" href="/login">"Sign in"</a>
                </div>
            }
        </main>
    })
}

#[derive(Deserialize)]
struct NewPassword {
    code: String,
    password: String,
}

#[route(POST "./submit")]
async fn submit(cx: &Cx, Form(input): Form<NewPassword>) -> Result<SeeOther> {
    if !context::<SignIn>(cx).passwords {
        return Err(not_found().into());
    }
    let fail = |code: String, message: String| {
        Err(rewrite(href!(page).resolve(cx), Body::empty())
            .method(Method::GET)
            .with(Failed { code, message })
            .into())
    };
    if input.password.chars().count() < MIN_PASSWORD_LEN {
        return fail(input.code, format!("Use a password of at least {MIN_PASSWORD_LEN} characters."));
    }
    match store(cx).use_password_reset(&input.code, &hash_password(&input.password)?) {
        Ok(_) => Ok(see_other("/login?reset=done")),
        Err(StoreError::Invalid(message)) => fail(input.code, message),
        Err(error) => Err(error.into()),
    }
}
