//! Creating a team.

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, try_context},
    router::{
        Body, Method, StatusCode,
        content::Form,
        error::{SeeOther, rewrite, see_other},
        href, page, route,
    },
    icon::{icon, iconify::iconify_icon},
    view::{View, view},
};

use crate::{
    auth::{require_user, store},
    store::StoreError,
    ui::workspace::{chrome, page_data},
};

struct Failed {
    name: String,
    message: String,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    require_user(cx).await?;
    let failed = try_context::<Failed>(cx);

    let data = page_data(cx).await?;

    Ok(view! {
        if failed.is_some() {
            (StatusCode::UNPROCESSABLE_ENTITY)
        }
        chrome(
            data: &data,
            heading: "New team",
            <div class="settings page">
                <header class="page-head">
                    <span class="team-mark" aria-hidden="true">icon(data: iconify_icon!("lucide:users"))</span>
                    <div class="page-title">
                        <h2>"Create a team"</h2>
                        <p class="muted">"A team is a group of people and the boards they share."</p>
                    </div>
                    <a class="btn quiet" href="/">"Cancel"</a>
                </header>

                <form class="sec" id="create" method="post" action=(href!(submit))>
                    <div class="sec-about">
                        <h2>"A new team"</h2>
                        <p>
                            "Everyone on a team can open all of its boards. You become its admin, and invite the others with a link once it exists."
                        </p>
                    </div>
                    <div class="sec-main">
                        if let Some(failed) = failed {
                            <p class="form-error" role="alert">(&failed.message)</p>
                        }
                        <label class="field">
                            "Team name"
                            <input
                                type="text"
                                name="name"
                                required=""
                                autofocus=""
                                maxlength="60"
                                placeholder="For example: AIPE"
                                value=(failed.map(|failed| failed.name.as_str()))
                            >
                        </label>
                        <div class="sec-acts">
                            <button class="btn btn-primary" type="submit">"Create team"</button>
                        </div>
                    </div>
                </form>
            </div>
        )
    })
}

#[derive(Deserialize)]
struct NewTeam {
    name: String,
}

#[route(POST "./submit")]
async fn submit(cx: &Cx, Form(new): Form<NewTeam>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    match store(cx).create_team(&new.name, me.id) {
        // Straight on to the team's first board.
        Ok(team) => Ok(see_other(format!("/new?team={}", team.slug))),
        Err(StoreError::Invalid(message)) => Err(rewrite(href!(page).resolve(cx), Body::empty())
            .method(Method::GET)
            .with(Failed { name: new.name, message })
            .into()),
        Err(error) => Err(error.into()),
    }
}
