//! Creating a board on one of your teams.

use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, try_context},
    router::{
        Body, BodyLimit, Method, StatusCode,
        content::{Form, multipart::Multipart},
        error::{SeeOther, redirect, rewrite, see_other},
        href, page, query_params, route,
    },
    icon::{icon, iconify::iconify_icon},
    view::{View, view},
};

use crate::{
    auth::{Web, require_user, store},
    import,
    model::{BOARD_ICONS, PALETTE, Theme},
    store::{Actor, StoreError},
    ui::{
        parts::board_icon,
        workspace::{chrome, page_data},
    },
};

#[query_params]
struct NewQuery {
    team: Option<String>,
}

struct Failed {
    team: i64,
    name: String,
    key: String,
    message: String,
    /// Whether the import form failed, rather than the form for an empty board.
    import: bool,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let me = require_user(cx).await?;
    let teams = store(cx).teams_for(me.id).web()?;
    if teams.is_empty() {
        return Err(redirect("/teams/new").into());
    }
    let failed = try_context::<Failed>(cx);
    let wanted = query_params::<NewQuery>(cx).ok().and_then(|query| query.team.clone());
    let chosen = match failed {
        Some(failed) => failed.team,
        None => teams
            .iter()
            .find(|team| Some(&team.slug) == wanted.as_ref())
            .unwrap_or(&teams[0])
            .id,
    };

    let data = page_data(cx).await?;

    Ok(view! {
        if failed.is_some() {
            (StatusCode::UNPROCESSABLE_ENTITY)
        }
        chrome(
            data: &data,
            heading: "New board",
            <div class="settings page">
                <header class="page-head">
                    <span class="team-mark" aria-hidden="true">icon(data: iconify_icon!("lucide:square-kanban"))</span>
                    <div class="page-title">
                        <h2>"Create a board"</h2>
                        <p class="muted">"Give each service or stream of work its own board. Everyone on the team can open it."</p>
                    </div>
                    <a class="btn quiet" href="/">"Cancel"</a>
                </header>

                <form class="sec" id="create" method="post" action=(href!(submit))>
                    <div class="sec-about">
                        <h2>"A new board"</h2>
                        <p>
                            "Starts empty, with the lanes Backlog, To Do, In Progress and Done. The prefix numbers its work items, like NC-12."
                        </p>
                    </div>
                    <div class="sec-main">
                        if let Some(failed) = failed.filter(|failed| !failed.import) {
                            <p class="form-error" role="alert">(&failed.message)</p>
                        }
                        <label class="field">
                            "Team"
                            <select name="team">
                                for team in &teams {
                                    <option value=(team.id) selected=(team.id == chosen)>(&team.name)</option>
                                }
                            </select>
                        </label>
                        <div class="field-row">
                            <label class="field">
                                "Name"
                                <input
                                    type="text"
                                    name="name"
                                    required=""
                                    autofocus=(failed.is_none_or(|failed| !failed.import).then_some(""))
                                    maxlength="60"
                                    placeholder="For example: Navigator Chat"
                                    value=(failed.filter(|failed| !failed.import).map(|failed| failed.name.as_str()))
                                >
                            </label>
                            <label class="field field-short">
                                "Prefix"
                                <input
                                    type="text"
                                    name="key"
                                    maxlength="6"
                                    placeholder="From the name"
                                    aria-describedby="key-hint"
                                    value=(failed.filter(|failed| !failed.import).map(|failed| failed.key.as_str()))
                                >
                            </label>
                        </div>
                        <p class="muted sec-hint" id="key-hint">
                            "A prefix is two to six letters. Leave it empty to pick one from the name. One already in use gets a number added."
                        </p>
                        <fieldset class="icon-grid">
                            <legend>"Icon"</legend>
                            for (index, name) in BOARD_ICONS.iter().enumerate() {
                                <label class="icon-choice" title=(*name)>
                                    <input type="radio" name="icon" value=(*name) checked=(index == 0) aria-label=(format!("{name} icon"))>
                                    board_icon(name: name)
                                </label>
                            }
                        </fieldset>
                        <div class="sec-acts">
                            <button class="btn btn-primary" type="submit">"Create board"</button>
                        </div>
                    </div>
                </form>

                <form class="sec" id="import" method="post" action=(href!(import_board)) enctype="multipart/form-data">
                    <div class="sec-about">
                        <h2>"Or bring a board with you"</h2>
                        <p>
                            "Choose a Trello export (in Trello: board menu, Print, export, and share, then Export as JSON) or a board exported from Bitop Kanban. Lists become lanes, and cards keep their descriptions, checklists, labels, due dates, and comments."
                        </p>
                    </div>
                    <div class="sec-main">
                        if let Some(failed) = failed.filter(|failed| failed.import) {
                            <p class="form-error" role="alert">(&failed.message)</p>
                        }
                        <label class="field">
                            "Export file"
                            <input type="file" name="file" required="" accept=".json,application/json">
                        </label>
                        <div class="field-row">
                            <label class="field">
                                "Name"
                                <input type="text" name="name" maxlength="60" placeholder="Leave empty to keep the name in the file">
                            </label>
                            <label class="field">
                                "Team"
                                <select name="team">
                                    for team in &teams {
                                        <option value=(team.id) selected=(team.id == chosen)>(&team.name)</option>
                                    }
                                </select>
                            </label>
                        </div>
                        <div class="sec-acts">
                            <button class="btn" type="submit">"Import board"</button>
                        </div>
                    </div>
                </form>
            </div>
        )
    })
}

#[derive(Deserialize)]
struct NewBoard {
    team: i64,
    name: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    icon: String,
}

#[route(POST "./submit")]
async fn submit(cx: &Cx, Form(new): Form<NewBoard>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    if !store.is_member(new.team, me.id).web()? {
        return Err(topcoat::router::error::forbidden().into());
    }

    // A chosen prefix must be free. A suggested one gets a number when it is taken.
    let key = if new.key.trim().is_empty() {
        store.free_key(&new.name).web()?
    } else {
        new.key.trim().to_ascii_uppercase()
    };
    // Give each new board a different color to start with.
    let count = store.projects_for(me.id).web()?.len();
    let theme = Theme {
        colors: vec![PALETTE[(count * 5 + 7) % PALETTE.len()].1.to_owned()],
        ..Theme::default()
    };

    match store.create_project(new.team, &new.name, &key, &new.icon, &theme) {
        Ok(project) => Ok(see_other(project.url())),
        Err(StoreError::Invalid(message)) => Err(rewrite(href!(page).resolve(cx), Body::empty())
            .method(Method::GET)
            .with(Failed { team: new.team, name: new.name, key: new.key, message, import: false })
            .into()),
        Err(error) => Err(error.into()),
    }
}

/// Creates a board from an uploaded export file.
#[route(POST "./import", with(BodyLimit::max(32 * 1024 * 1024)))]
async fn import_board(cx: &Cx, mut upload: Multipart) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);

    let mut team = 0;
    let mut name = String::new();
    let mut file = String::new();
    while let Some(field) = upload.next_field().await? {
        match field.name() {
            Some("team") => team = field.text().await?.trim().parse().unwrap_or(0),
            Some("name") => name = field.text().await?,
            Some("file") => file = String::from_utf8_lossy(&field.bytes().await?).into_owned(),
            _ => {}
        }
    }
    if !store.is_member(team, me.id).web()? {
        return Err(topcoat::router::error::forbidden().into());
    }

    let created = import::parse(&file, &name)
        .and_then(|board| match store.import_project(Actor::user(me.id), team, &board) {
            Ok(project) => Ok(project),
            Err(StoreError::Invalid(message)) => Err(message),
            Err(error) => Err(format!("The import failed: {error}")),
        });
    match created {
        Ok(project) => Ok(see_other(project.url())),
        Err(message) => Err(rewrite(href!(page).resolve(cx), Body::empty())
            .method(Method::GET)
            .with(Failed { team, name, key: String::new(), message, import: true })
            .into()),
    }
}
