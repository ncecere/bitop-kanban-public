//! One board: `/t/{team}/{board}`, with its list, archive, and activity below it.

mod activity;
mod archive;
mod list;

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::{Form, Json},
        error::{SeeOther, bad_request, forbidden, not_found, see_other},
        module_param, page, query_params,
        response::{IntoResponse, Response},
        route,
    },
    view::View,
};

use crate::{
    auth::{Web, require_user, require_user_api, store},
    model::{LaneKind, Priority, TaskKind},
    store::{Actor, StoreError, TaskPatch},
    ui::{data::Screen, workspace::space_screen},
};

module_param!(pub board);

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    space_screen(cx, Screen::Board, super::team(cx), board(cx)).await
}

/// Deletes the board with everything on it. Only the team's admins can.
#[route(POST "./delete")]
async fn delete(cx: &Cx) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    let project = store.project_by_slug(super::team(cx), board(cx)).web()?;
    if !store.can_access(me.id, project.id).web()? {
        return Err(not_found().into());
    }
    if !store.is_team_admin(project.team_id, me.id).web()? {
        return Err(forbidden().into());
    }
    store.delete_project(project.id).web()?;
    Ok(see_other("/"))
}

/// The board as a JSON file, to keep as a backup or to import elsewhere.
#[route(GET "./export")]
async fn export(cx: &Cx) -> Result<Response> {
    let me = require_user(cx).await?;
    let store = store(cx);
    let project = store.project_by_slug(super::team(cx), board(cx)).web()?;
    if !store.can_access(me.id, project.id).web()? {
        return Err(not_found().into());
    }
    let file = format!("attachment; filename=\"{}-{}.json\"", project.team_slug, project.slug);
    ([("content-disposition", file)], Json(store.export_board(project.id).web()?)).into_response(cx)
}

#[derive(Deserialize)]
struct Move {
    task: i64,
    lane: i64,
    /// The work item to land in front of. Without it the item goes to the end.
    before: Option<i64>,
}

/// Where a dragged card was dropped.
#[route(POST "/api/move")]
async fn move_task(cx: &Cx, Json(input): Json<Move>) -> Result<&'static str> {
    let user = require_user_api(cx).await?;
    let store = store(cx);
    let task = store.task(input.task).web()?;
    if !store.can_access(user.id, task.project_id).web()? {
        return Err(forbidden().into());
    }
    store
        .move_task(Actor::user(user.id), input.task, input.lane, input.before)
        .web()?;
    Ok("ok")
}

#[derive(Deserialize)]
struct Check {
    task: i64,
    /// Which checklist item of the description, counted from the top.
    index: usize,
}

/// A checklist box in a description was clicked.
#[route(POST "/api/check")]
async fn check(cx: &Cx, Json(input): Json<Check>) -> Result<&'static str> {
    let user = require_user_api(cx).await?;
    let store = store(cx);
    let task = store.task(input.task).web()?;
    if !store.can_access(user.id, task.project_id).web()? {
        return Err(forbidden().into());
    }
    store.toggle_check(Actor::user(user.id), input.task, input.index).web()?;
    Ok("ok")
}

#[derive(Deserialize)]
struct MoveBoard {
    task: i64,
    board: i64,
}

/// A work item goes to another board the member can open.
#[route(POST "/api/move-board")]
async fn move_board(cx: &Cx, Form(input): Form<MoveBoard>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let store = store(cx);
    let task = store.task(input.task).web()?;
    if !store.can_access(user.id, task.project_id).web()? || !store.can_access(user.id, input.board).web()? {
        return Err(not_found().into());
    }
    let project = store.project(input.board).web()?;
    let task = if task.project_id == project.id {
        task
    } else {
        store.move_to_board(Actor::user(user.id), task.id, project.id, None).web()?
    };
    Ok(see_other(crate::ui::data::task_url(&project, &task)))
}

#[query_params]
struct LinkQuery {
    /// The work item a link is being added to.
    task: i64,
    /// What has been typed into the field: part of a key or of a title.
    q: Option<String>,
}

/// The work items the Links field of an open work item offers, as the member types.
#[route(GET "/api/link-options")]
async fn link_options(cx: &Cx) -> Result<Json<serde_json::Value>> {
    let user = require_user_api(cx).await?;
    let store = store(cx);
    let query = query_params::<LinkQuery>(cx).map_err(|_| bad_request("Which work item?"))?;
    let task = store.task(query.task).web()?;
    if !store.can_access(user.id, task.project_id).web()? {
        return Err(not_found().into());
    }
    let found = store.link_options(user.id, task.id, query.q.as_deref().unwrap_or(""), 8).web()?;
    let boards = store.projects_for(user.id).web()?;
    let options: Vec<serde_json::Value> = found
        .iter()
        .map(|other| {
            serde_json::json!({
                "key": other.key(),
                "title": other.title,
                "done": other.completed_at.is_some(),
                // Named when it is on another board than the open work item.
                "board": boards.iter().find(|board| board.id == other.project_id && board.id != task.project_id).map(|board| &board.name),
            })
        })
        .collect();
    Ok(Json(serde_json::Value::Array(options)))
}

#[derive(Deserialize)]
struct Bulk {
    tasks: Vec<i64>,
    /// Move them to this lane.
    lane: Option<i64>,
    /// With `lane`: the exact place in it, to put a work item back where it was.
    position: Option<f64>,
    /// Assign them to this member; 0 unassigns.
    assignee: Option<i64>,
    /// A priority word, like `high`.
    priority: Option<String>,
    /// A type word, like `bug`.
    kind: Option<String>,
    /// A date as `YYYY-MM-DD`; empty takes the due date off.
    due: Option<String>,
    /// Put this label on them.
    add_label: Option<i64>,
    /// Take this label off them.
    remove_label: Option<i64>,
    /// Archive them, or with `false` put them back on the board.
    archive: Option<bool>,
}

/// Several work items picked in the list change together.
#[route(POST "/api/bulk")]
async fn bulk(cx: &Cx, Json(input): Json<Bulk>) -> Result<String> {
    let user = require_user_api(cx).await?;
    let store = store(cx);
    let actor = Actor::user(user.id);
    let priority = match input.priority.as_deref() {
        Some(word) => Some(Priority::parse(word).ok_or_else(|| bad_request("That is not a priority."))?),
        None => None,
    };
    let kind = match input.kind.as_deref() {
        Some(word) => Some(TaskKind::parse(word).ok_or_else(|| bad_request("That is not a type of work item."))?),
        None => None,
    };
    // Check every work item first, so that a change is made to all of them or to none.
    if input.tasks.len() > 500 {
        return Err(bad_request("Select at most 500 items at a time.").into());
    }
    let lane = input.lane.map(|id| store.lane(id)).transpose().web()?;
    let mut tasks = Vec::new();
    for id in &input.tasks {
        let task = store.task(*id).web()?;
        if !store.can_access(user.id, task.project_id).web()? {
            return Err(forbidden().into());
        }
        if let Some(lane) = &lane {
            if lane.project_id != task.project_id {
                return Err(bad_request("Choose a lane on the same board.").into());
            }
            if lane.kind == LaneKind::Done && task.has_open_parts() {
                return Err(bad_request(crate::store::OPEN_PARTS).into());
            }
            if lane.kind != LaneKind::Done && task.shared_complete() {
                return Err(bad_request(crate::store::FINISHED_PARTS).into());
            }
        }
        tasks.push(task);
    }
    let mut changed = 0;
    for task in tasks {
        let label_ids = (input.add_label.is_some() || input.remove_label.is_some()).then(|| {
            let mut labels = task.label_ids.clone();
            labels.retain(|label| Some(*label) != input.remove_label);
            if let Some(label) = input.add_label.filter(|label| !labels.contains(label)) {
                labels.push(label);
            }
            labels
        });
        if let (Some(lane), Some(position)) = (input.lane, input.position) {
            match store.place_task(actor, task.id, lane, position) {
                Ok(_) => changed += 1,
                Err(StoreError::Invalid(message)) => return Err(bad_request(message).into()),
                Err(error) => return Err(error).web(),
            }
            continue;
        }
        let patch = TaskPatch {
            lane_id: input.lane,
            // Work that is each person's own keeps its list of people.
            assignee_id: input.assignee.filter(|_| !task.shared()).map(|assignee| (assignee != 0).then_some(assignee)),
            priority,
            kind,
            due: input.due.as_ref().map(|due| Some(due.trim().to_owned()).filter(|due| !due.is_empty())),
            label_ids,
            archived: input.archive,
            ..TaskPatch::default()
        };
        match store.update_task(actor, task.id, patch) {
            Ok(_) => changed += 1,
            Err(StoreError::Invalid(message)) => return Err(bad_request(message).into()),
            Err(error) => return Err(error).web(),
        }
    }
    Ok(changed.to_string())
}
