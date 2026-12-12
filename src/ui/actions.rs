//! What the browser can ask the server to do.
//!
//! Each procedure checks the session and the member's access itself, because a procedure
//! has its own endpoint that anyone can call. Every write goes through the store, which
//! records history and tells open pages to render again, so a procedure returns nothing
//! to draw.

use topcoat::{Result, context::Cx, runtime::procedure};

use crate::{
    auth::{require_user_api, store},
    model::{LaneKind, Priority, TaskKind, Theme, normalize_color, MAX_THEME_COLORS},
    store::{Actor, NewTask, Relation, StoreError, StoreResult, TaskPatch},
    ui::data::Selection,
};

/// Reports whether a write went through. A rejected value or a missing row is `false`,
/// which the page shows by simply not changing; anything else is a server error.
fn done<T>(result: StoreResult<T>) -> Result<bool> {
    match result {
        Ok(_) => Ok(true),
        Err(StoreError::Invalid(_) | StoreError::NotFound(_)) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// The signed-in member as the one making a change on a board, or `None` when the board
/// belongs to a team they are not on.
async fn on_board(cx: &Cx, project_id: i64) -> Result<Option<Actor>> {
    let user = require_user_api(cx).await?;
    let allowed = matches!(store(cx).can_access(user.id, project_id), Ok(true));
    Ok(allowed.then(|| Actor::user(user.id)))
}

async fn on_task(cx: &Cx, task_id: i64) -> Result<Option<Actor>> {
    match store(cx).task(task_id) {
        Ok(task) => on_board(cx, task.project_id).await,
        Err(_) => require_user_api(cx).await.map(|_| None),
    }
}

async fn on_lane(cx: &Cx, lane_id: i64) -> Result<Option<Actor>> {
    match store(cx).lane(lane_id) {
        Ok(lane) => on_board(cx, lane.project_id).await,
        Err(_) => require_user_api(cx).await.map(|_| None),
    }
}

async fn on_label(cx: &Cx, label_id: i64) -> Result<Option<Actor>> {
    match store(cx).label(label_id) {
        Ok(label) => on_board(cx, label.project_id).await,
        Err(_) => require_user_api(cx).await.map(|_| None),
    }
}

// ----- Work items ---------------------------------------------------------------------

/// Adds a work item at the bottom of a lane.
#[procedure]
pub async fn add_task(cx: &Cx, lane_id: i64, title: String) -> Result<bool> {
    let Some(actor) = on_lane(cx, lane_id).await? else {
        return Ok(false);
    };
    if title.trim().is_empty() {
        return Ok(false);
    }
    let store = store(cx);
    let Ok(lane) = store.lane(lane_id) else {
        return Ok(false);
    };
    let new = NewTask { title, lane_id: Some(lane_id), ..NewTask::default() };
    done(store.create_task(actor, lane.project_id, new))
}

/// Changes one field of a work item. `value` is the field's text form: a lane or member
/// id, a priority or type word, a `YYYY-MM-DD` date, or empty to clear.
#[procedure]
pub async fn set_task(cx: &Cx, id: i64, field: String, value: String) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    let mut patch = TaskPatch::default();
    match field.as_str() {
        "title" => patch.title = Some(value),
        "notes" => patch.notes = Some(value),
        "lane" => match value.parse() {
            Ok(lane_id) => patch.lane_id = Some(lane_id),
            Err(_) => return Ok(false),
        },
        "priority" => match Priority::parse(&value) {
            Some(priority) => patch.priority = Some(priority),
            None => return Ok(false),
        },
        "kind" => match TaskKind::parse(&value) {
            Some(kind) => patch.kind = Some(kind),
            None => return Ok(false),
        },
        "due" => patch.due = Some((!value.trim().is_empty()).then_some(value)),
        "parked_until" => patch.parked_until = Some((!value.trim().is_empty()).then_some(value)),
        "parked_note" => patch.parked_note = Some(value),
        // "each" gives the work to each person on the team, as the team is now.
        "assignee" if value == "each" => {
            let store = store(cx);
            let Ok(task) = store.task(id) else {
                return Ok(false);
            };
            let Ok(project) = store.project(task.project_id) else {
                return Ok(false);
            };
            let members = store.team_members(project.team_id)?;
            patch.people = Some(members.into_iter().map(|member| member.user.id).collect());
        }
        // An empty list of people makes it ordinary work again.
        "people" if value.is_empty() => patch.people = Some(Vec::new()),
        "assignee" => {
            patch.assignee_id = Some(match value.as_str() {
                "" | "0" => None,
                id => match id.parse() {
                    Ok(id) => Some(id),
                    Err(_) => return Ok(false),
                },
            });
        }
        _ => return Ok(false),
    }
    done(store(cx).update_task(actor, id, patch))
}

/// Adds a label to a work item, or takes it off.
#[procedure]
pub async fn set_task_label(cx: &Cx, id: i64, label_id: i64, on: bool) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    let store = store(cx);
    let Ok(task) = store.task(id) else {
        return Ok(false);
    };
    let mut label_ids = task.label_ids;
    label_ids.retain(|label| *label != label_id);
    if on {
        label_ids.push(label_id);
    }
    let patch = TaskPatch { label_ids: Some(label_ids), ..TaskPatch::default() };
    done(store.update_task(actor, id, patch))
}

/// Puts a person on the list of those a work item is for, or takes them off it.
async fn put_person(cx: &Cx, id: i64, user_id: i64, on: bool) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    let store = store(cx);
    let Ok(task) = store.task(id) else {
        return Ok(false);
    };
    let mut people: Vec<i64> = task.parts.iter().map(|part| part.user_id).filter(|person| *person != user_id).collect();
    if on {
        people.push(user_id);
    }
    let patch = TaskPatch { people: Some(people), ..TaskPatch::default() };
    done(store.update_task(actor, id, patch))
}

/// Takes a person off the list of those a work item is for.
#[procedure]
pub async fn set_task_person(cx: &Cx, id: i64, user_id: i64, on: bool) -> Result<bool> {
    put_person(cx, id, user_id, on).await
}

/// Puts the person a menu named, by id, on the list of those a work item is for.
#[procedure]
pub async fn add_task_person(cx: &Cx, id: i64, person: String) -> Result<bool> {
    match person.parse() {
        Ok(user_id) => put_person(cx, id, user_id, true).await,
        Err(_) => Ok(false),
    }
}

/// Marks a person's part of a work item as done, or as still to do. The store lets
/// people mark their own part, and a team's admins anyone's.
#[procedure]
pub async fn set_task_part(cx: &Cx, id: i64, user_id: i64, part_done: bool) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    done(store(cx).set_part(actor, id, user_id, part_done))
}

/// Parks a work item, to look at it again in two weeks, or takes it out of parking.
#[procedure]
pub async fn set_task_parked(cx: &Cx, id: i64, parked: bool) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    let today = crate::format::today();
    let until = today.checked_add(jiff::ToSpan::days(14)).unwrap_or(today).to_string();
    let patch = TaskPatch {
        parked: Some(parked),
        parked_until: parked.then_some(Some(until)),
        ..TaskPatch::default()
    };
    done(store(cx).update_task(actor, id, patch))
}

/// Archives a work item, or puts it back on the board.
#[procedure]
pub async fn set_task_archived(cx: &Cx, id: i64, archived: bool) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    let patch = TaskPatch { archived: Some(archived), ..TaskPatch::default() };
    done(store(cx).update_task(actor, id, patch))
}

/// Deletes an archived work item for good.
#[procedure]
pub async fn remove_task(cx: &Cx, id: i64) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    done(store(cx).delete_task(actor, id))
}

#[procedure]
pub async fn add_comment(cx: &Cx, id: i64, text: String) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    done(store(cx).add_comment(actor, id, &text))
}

/// Changes the text of a comment the member wrote.
#[procedure]
pub async fn edit_comment(cx: &Cx, comment_id: i64, text: String) -> Result<bool> {
    let user = require_user_api(cx).await?;
    done(store(cx).edit_comment(Actor::user(user.id), comment_id, &text))
}

/// Deletes a comment. Its author can, and so can an admin of the team.
#[procedure]
pub async fn remove_comment(cx: &Cx, comment_id: i64) -> Result<bool> {
    let user = require_user_api(cx).await?;
    done(store(cx).delete_comment(Actor::user(user.id), comment_id))
}

/// Puts a label on a work item by name, creating the label when the board has none by
/// that name.
#[procedure]
pub async fn add_task_label(cx: &Cx, id: i64, name: String) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    let store = store(cx);
    let Ok(task) = store.task(id) else {
        return Ok(false);
    };
    let Ok(label) = store.ensure_label(task.project_id, &name) else {
        return Ok(false);
    };
    let mut label_ids = task.label_ids;
    if !label_ids.contains(&label.id) {
        label_ids.push(label.id);
    }
    let patch = TaskPatch { label_ids: Some(label_ids), ..TaskPatch::default() };
    done(store.update_task(actor, id, patch))
}

/// Makes the member follow a work item, or stop.
#[procedure]
pub async fn set_following(cx: &Cx, id: i64, on: bool) -> Result<bool> {
    let user = require_user_api(cx).await?;
    if on_task(cx, id).await?.is_none() {
        return Ok(false);
    }
    done(store(cx).set_following(user.id, id, on))
}

/// Links a work item to the one with the given key: it `blocks` it, is `blocked_by` it,
/// or `relates_to` it. The other one can be on any board the member can open.
#[procedure]
pub async fn add_link(cx: &Cx, id: i64, relation: String, key: String) -> Result<String> {
    // The answer is empty when the link was made, and otherwise names what was wrong:
    // `empty` (no key given), `unknown` (no such work item on a board this member can open, which is also what a
    // work item on another team's board looks like), `self`, `linked`, or `refused`.
    let Some(actor) = on_task(cx, id).await? else {
        return Ok("refused".to_owned());
    };
    let store = store(cx);
    let Some(relation) = Relation::parse(&relation) else {
        return Ok("refused".to_owned());
    };
    if key.trim().is_empty() {
        return Ok("empty".to_owned());
    }
    let Ok(other) = store.task_by_key(&key) else {
        return Ok("unknown".to_owned());
    };
    if on_board(cx, other.project_id).await?.is_none() {
        return Ok("unknown".to_owned());
    }
    if other.id == id {
        return Ok("self".to_owned());
    }
    match store.link_tasks(actor, id, other.id, relation) {
        Ok(()) => Ok(String::new()),
        Err(StoreError::Invalid(_)) => Ok("linked".to_owned()),
        Err(StoreError::NotFound(_)) => Ok("unknown".to_owned()),
        Err(error) => Err(error.into()),
    }
}

/// Removes the link between two work items.
#[procedure]
pub async fn remove_link(cx: &Cx, id: i64, other_id: i64) -> Result<bool> {
    let Some(actor) = on_task(cx, id).await? else {
        return Ok(false);
    };
    if on_task(cx, other_id).await?.is_none() {
        return Ok(false);
    }
    done(store(cx).unlink_tasks(actor, id, other_id))
}

// ----- Boards -------------------------------------------------------------------------

/// Renames a board or changes its icon.
#[procedure]
pub async fn set_space(cx: &Cx, project_id: i64, field: String, value: String) -> Result<bool> {
    if on_board(cx, project_id).await?.is_none() {
        return Ok(false);
    }
    let store = store(cx);
    match field.as_str() {
        "name" => done(store.update_project(project_id, Some(&value), None, None)),
        "icon" => done(store.update_project(project_id, None, Some(&value), None)),
        _ => Ok(false),
    }
}

/// Adds a color to a board's theme, or removes it when it is already there. A theme
/// keeps at least one color and at most three.
#[procedure]
pub async fn toggle_theme_color(cx: &Cx, project_id: i64, color: String) -> Result<bool> {
    if on_board(cx, project_id).await?.is_none() {
        return Ok(false);
    }
    let store = store(cx);
    let (Ok(project), Some(color)) = (store.project(project_id), normalize_color(&color)) else {
        return Ok(false);
    };
    let mut theme = project.theme;
    if let Some(index) = theme.colors.iter().position(|existing| *existing == color) {
        if theme.colors.len() == 1 {
            return Ok(false);
        }
        theme.colors.remove(index);
    } else {
        if theme.colors.len() == MAX_THEME_COLORS {
            theme.colors.remove(0);
        }
        theme.colors.push(color);
    }
    done(store.update_project(project_id, None, None, Some(&theme)))
}

/// Changes the `intensity` or `grain` of a board's theme.
#[procedure]
pub async fn set_theme(cx: &Cx, project_id: i64, field: String, value: String) -> Result<bool> {
    if on_board(cx, project_id).await?.is_none() {
        return Ok(false);
    }
    let store = store(cx);
    let Ok(project) = store.project(project_id) else {
        return Ok(false);
    };
    let level = value.parse::<u8>().unwrap_or(0).min(100);
    let theme = match field.as_str() {
        "intensity" => Theme { intensity: level, ..project.theme },
        "grain" => Theme { grain: level, ..project.theme },
        _ => return Ok(false),
    };
    done(store.update_project(project_id, None, None, Some(&theme)))
}

// ----- Lanes --------------------------------------------------------------------------

#[procedure]
pub async fn add_lane(cx: &Cx, project_id: i64, name: String) -> Result<bool> {
    let Some(actor) = on_board(cx, project_id).await? else {
        return Ok(false);
    };
    done(store(cx).create_lane(actor, project_id, &name, LaneKind::Doing))
}

/// Renames a lane (`name`) or changes what its work items count as (`kind`).
#[procedure]
pub async fn set_lane(cx: &Cx, id: i64, field: String, value: String) -> Result<bool> {
    let Some(actor) = on_lane(cx, id).await? else {
        return Ok(false);
    };
    let store = store(cx);
    match field.as_str() {
        "name" => done(store.update_lane(actor, id, Some(&value), None)),
        "kind" => match LaneKind::parse(&value) {
            Some(kind) => done(store.update_lane(actor, id, None, Some(kind))),
            None => Ok(false),
        },
        // Empty takes the limit off.
        "limit" => match value.trim() {
            "" => done(store.set_lane_limit(id, None)),
            // A number field also takes forms like 1e2, which the browser reads as 100.
            number => match number.parse::<f64>() {
                Ok(limit) if limit.fract() == 0.0 && limit.abs() < 1e9 => {
                    done(store.set_lane_limit(id, Some(limit as i64)))
                }
                _ => Ok(false),
            },
        },
        _ => Ok(false),
    }
}

// ----- Views and templates ------------------------------------------------------------

/// Saves the filters of a board under a name, for everyone on its team.
#[procedure]
pub async fn save_view(cx: &Cx, project_id: i64, name: String, query: String) -> Result<bool> {
    if on_board(cx, project_id).await?.is_none() {
        return Ok(false);
    }
    // Only filters are kept, whatever else the text carries.
    let query = Selection::from_query(&query).filter_query();
    done(store(cx).save_view(project_id, &name, &query))
}

#[procedure]
pub async fn remove_view(cx: &Cx, id: i64) -> Result<bool> {
    let store = store(cx);
    let Ok(view) = store.view(id) else {
        require_user_api(cx).await?;
        return Ok(false);
    };
    if on_board(cx, view.project_id).await?.is_none() {
        return Ok(false);
    }
    done(store.delete_view(id))
}

/// Keeps a work item as a template of its board. Answers with the template's name, or
/// with nothing when it could not be kept.
#[procedure]
pub async fn save_template(cx: &Cx, task_id: i64) -> Result<String> {
    if on_task(cx, task_id).await?.is_none() {
        return Ok(String::new());
    }
    match store(cx).save_template(task_id, None) {
        Ok(template) => Ok(template.name),
        Err(StoreError::Invalid(_) | StoreError::NotFound(_)) => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

#[procedure]
pub async fn remove_template(cx: &Cx, id: i64) -> Result<bool> {
    let store = store(cx);
    let Ok(template) = store.template(id) else {
        require_user_api(cx).await?;
        return Ok(false);
    };
    if on_board(cx, template.project_id).await?.is_none() {
        return Ok(false);
    }
    done(store.delete_template(id))
}

/// Adds a work item to a lane from a template of the lane's board.
#[procedure]
pub async fn add_from_template(cx: &Cx, template_id: i64, lane_id: i64) -> Result<bool> {
    let Some(actor) = on_lane(cx, lane_id).await? else {
        return Ok(false);
    };
    let store = store(cx);
    let (Ok(template), Ok(lane)) = (store.template(template_id), store.lane(lane_id)) else {
        return Ok(false);
    };
    if template.project_id != lane.project_id {
        return Ok(false);
    }
    done(store.create_from_template(actor, template_id, Some(lane_id)))
}

/// Moves a lane one place left (`-1`) or right (`1`).
#[procedure]
pub async fn shift_lane(cx: &Cx, id: i64, direction: i64) -> Result<bool> {
    if on_lane(cx, id).await?.is_none() {
        return Ok(false);
    }
    done(store(cx).shift_lane(id, direction))
}

/// Deletes a lane. Its work items move to the first remaining lane.
#[procedure]
pub async fn remove_lane(cx: &Cx, id: i64) -> Result<bool> {
    let Some(actor) = on_lane(cx, id).await? else {
        return Ok(false);
    };
    done(store(cx).delete_lane(actor, id))
}

// ----- Labels -------------------------------------------------------------------------

#[procedure]
pub async fn add_label(cx: &Cx, project_id: i64, name: String, color: String) -> Result<bool> {
    if on_board(cx, project_id).await?.is_none() {
        return Ok(false);
    }
    done(store(cx).create_label(project_id, &name, &color))
}

/// Renames a label (`name`) or recolors it (`color`).
#[procedure]
pub async fn set_label(cx: &Cx, id: i64, field: String, value: String) -> Result<bool> {
    if on_label(cx, id).await?.is_none() {
        return Ok(false);
    }
    let store = store(cx);
    match field.as_str() {
        "name" => done(store.update_label(id, Some(&value), None)),
        "color" => done(store.update_label(id, None, Some(&value))),
        _ => Ok(false),
    }
}

#[procedure]
pub async fn remove_label(cx: &Cx, id: i64) -> Result<bool> {
    if on_label(cx, id).await?.is_none() {
        return Ok(false);
    }
    done(store(cx).delete_label(id))
}
