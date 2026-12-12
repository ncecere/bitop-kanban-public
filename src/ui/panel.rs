//! The dialog that opens over the page for one work item: its details and its history.

use topcoat::{
    Result,
    context::Cx,
    icon::{icon, iconify::iconify_icon},
    runtime::{Event, signal},
    view::{View, ViewExt, class, component, view},
};

use super::{
    actions::{
        add_comment, add_link, add_task_label, add_task_person, edit_comment, remove_comment, remove_link, save_template,
        set_following, set_task, set_task_archived, set_task_label, set_task_parked, set_task_part, set_task_person,
    },
    data::{Data, Open, Space, space_url},
    parts::{avatar, label_chip, lane_icon, time, version},
};
use crate::{
    markdown,
    model::{Change, User, Priority, TaskKind},
    store::Relation,
};

#[component]
pub async fn panel(cx: &Cx, data: &Data, space: &Space, open: &Open) -> Result<impl View> {
    let task = &open.task;
    let id = task.id;
    let key = task.key();
    let archived = task.archived_at.is_some();
    let today = crate::format::today().to_string();
    let overdue = task.due.as_deref().is_some_and(|due| due < today.as_str());
    let close = space_url(&space.project, data.screen, &data.selection.with_task(""));

    // What the panel remembers belongs to the open work item, so another item starts fresh.
    let (tab, editing, notes, comment, base, new_label, link_kind, link_key, link_problem, templated, dirty) = {
        let own = cx.keyed(id);
        (
            signal(&own, || "details".to_owned()),
            signal(&own, || false),
            signal(&own, String::new),
            signal(&own, String::new),
            // Which version of the description the editor started from.
            signal(&own, String::new),
            signal(&own, String::new),
            // The link being added: how this work item stands to the other, and its key.
            signal(&own, || "relates_to".to_owned()),
            signal(&own, String::new),
            // What was wrong with the last link that was tried, or nothing.
            signal(&own, String::new),
            // What came of keeping this as a template: `saved`, `refused`, or nothing yet.
            signal(&own, String::new),
            // Whether the description's editor holds text that was typed and not saved.
            signal(&own, || false),
        )
    };
    let following = open.following;
    let follow_next = !following;

    // Work that is each person's own: who it is for, those still to do theirs first.
    let me = data.me.id;
    let mut people: Vec<(&crate::model::Part, &crate::model::User)> =
        task.parts.iter().filter_map(|part| Some((part, data.user(Some(part.user_id)).or_else(|| open.gone.iter().find(|user| user.id == part.user_id))?))).collect();
    people.sort_by_key(|(part, user)| (part.done_at.is_some(), user.name.to_lowercase()));
    let parts_done = task.parts_done();
    let mine = task.parts.iter().find(|part| part.user_id == me);
    let others: Vec<&crate::model::User> =
        space.members.iter().filter(|member| !task.parts.iter().any(|part| part.user_id == member.id)).collect();

    let current_notes = task.notes.clone();
    let notes_version = version(&task.notes);
    let started_from = notes_version.clone();
    let admin = data.is_admin(space.project.team_id);
    // The names the @ picker offers.
    let members_json = serde_json::to_string(&space.members.iter().map(|user| user.name.as_str()).collect::<Vec<_>>())
        .unwrap_or_default();
    let comments: Vec<&Change> = open.history.iter().filter(|change| change.field == "comment").collect();
    let lane = space.lane(task.lane_id);
    let has_done = space.lanes.iter().any(|lane| lane.kind == crate::model::LaneKind::Done);
    let can_reopen = space.lanes.iter().any(|lane| lane.kind != crate::model::LaneKind::Done);

    Ok(view! {
        <div class="modal" id="task-modal">
            <a class="modal-scrim" href=(&close) data-topcoat-link="intent" tabindex="-1" aria-label="Close"></a>
            <aside
                class="panel"
                id="panel"
                role="dialog"
                aria-modal="true"
                tabindex="-1"
                aria-label=(format!("Work item {key}"))
                data-task=(id)
                data-members=(members_json)
            >
                <header class="panel-head">
                    if let Some(lane) = lane {
                        lane_icon(kind: lane.kind)
                    }
                    <span class="panel-key">(&key)</span>
                    if archived {
                        <span class="chip">"Archived"</span>
                    }
                    <span class="grow"></span>
                    <button
                        class=(class!("btn follow-btn", "on" if following))
                        type="button"
                        aria-pressed=(if following { "true" } else { "false" })
                        title=(if following {
                            "You follow this. Changes others make show under My work. Click to stop."
                        } else {
                            "Follow this to see changes others make under My work."
                        })
                        @click=$(async |_e| {
                            set_following(id, follow_next).await;
                        })
                    >
                        if following {
                            icon(data: iconify_icon!("lucide:bell-ring"))
                            "Following"
                        } else {
                            icon(data: iconify_icon!("lucide:bell"))
                            "Follow"
                        }
                    </button>
                    if archived {
                        <button
                            class="btn"
                            type="button"
                            @click=$(async |_e| {
                                set_task_archived(id, false).await;
                            })
                        >
                            "Restore"
                        </button>
                    } else {
                        <button
                            class="icon-btn"
                            type="button"
                            id="save-template"
                            title="Save as template: new work items can start from this one"
                            @click=$(async |_e| {
                                let name = save_template(id).await;
                                templated.set(if name.is_empty() { "refused".to_owned() } else { "saved".to_owned() });
                            })
                        >
                            icon(data: iconify_icon!("lucide:copy-plus"), label: "Save as template")
                        </button>
                        <button
                            class="icon-btn"
                            type="button"
                            title="Archive"
                            data-archives=(id)
                            data-key=(&key)
                            @click=$(async |_e| {
                                set_task_archived(id, true).await;
                            })
                        >
                            icon(data: iconify_icon!("lucide:archive"), label: "Archive")
                        </button>
                    }
                    <a class="icon-btn" id="panel-close" href=(&close) data-topcoat-link="intent" title="Close (Esc)" aria-label="Close">
                        icon(data: iconify_icon!("lucide:x"), label: "Close")
                    </a>
                </header>
                <p class="panel-note" role="status" :hidden=$(templated.get() != "saved")>
                    "Saved as a template, with its description, type, priority and labels. "
                    "The template button beside \"New work item\" under a lane starts a work item from it."
                </p>
                <p class="panel-note form-error" role="alert" :hidden=$(templated.get() != "refused")>
                    "This could not be saved as a template. A template needs a title with a letter or number, and a board keeps at most 30."
                </p>

                <textarea
                    class="panel-title"
                    rows="1"
                    maxlength="200"
                    data-required="A work item needs a title."
                    aria-label="Title"
                    id=(format!("task-title-{}-{}", id, version(&task.title)))
                    @change=$(async |e: Event| {
                        set_task(id, "title".to_owned(), e.target.value).await;
                    })
                >(&task.title)</textarea>

                <div class="panel-cols">
                    // What the work item is: always in view beside the writing.
                    <div class="panel-side">
                        <dl class="props">
                            <dt>"Status"</dt>
                            <dd>
                                <select
                                    aria-label="Status"
                                    id=(format!("task-lane-{}-{}", id, task.lane_id))
                                    @change=$(async |e: Event| {
                                        set_task(id, "lane".to_owned(), e.target.value).await;
                                    })
                                >
                                    for lane in &space.lanes {
                                        let waiting = task.has_open_parts() && lane.kind == crate::model::LaneKind::Done;
                                        let finished = task.shared_complete() && lane.kind != crate::model::LaneKind::Done;
                                        <option value=(lane.id) selected=(lane.id == task.lane_id) disabled=(waiting || finished)>
                                            (&lane.name) if waiting { " (parts remaining)" } else if finished { " (all parts done)" }
                                        </option>
                                    }
                                </select>
                            </dd>

                            if data.projects.len() > 1 && !archived {
                                <dt>"Board"</dt>
                                <dd>
                                    <form method="post" action="/api/move-board">
                                        <input type="hidden" name="task" value=(id)>
                                        <select
                                            name="board"
                                            aria-label="Board"
                                            id=(format!("task-board-{}-{}", id, task.project_id))
                                            data-step="Move"
                                            data-submit=(format!(
                                                "Move {} to the board [board]? It gets a new key there. Its old key still finds it.",
                                                key
                                            ))
                                        >
                                            for team in &data.teams {
                                                <optgroup label=(&team.name)>
                                                    for project in data.boards_of(team.id) {
                                                        <option value=(project.id) data-warning=(open.move_warnings.get(&project.id)) selected=(project.id == task.project_id)>(&project.name)</option>
                                                    }
                                                </optgroup>
                                            }
                                        </select>
                                    </form>
                                </dd>
                            }

                            <dt class=(class!("park-dt" if task.shared()))>"Assignee"</dt>
                            if task.shared() {
                                <dd class="each">
                                    <span class="each-state" title="Each person on the list does this for themselves">
                                        icon(data: iconify_icon!("lucide:users"))
                                        "Each person"
                                        <span class="count">(parts_done) " of " (task.parts.len())</span>
                                    </span>
                                    if !archived {
                                        <button
                                            class="btn each-off"
                                            type="button"
                                            id=(format!("each-off-{id}"))
                                            data-step="Use one assignee"
                                            data-confirm="Give this to one person again? The list of people, and who has done their part, is dropped. History keeps it."
                                            @click=$(async |_e| {
                                                set_task(id, "people".to_owned(), "".to_owned()).await;
                                            })
                                        >
                                            "One assignee"
                                        </button>
                                    }
                                </dd>
                            } else {
                                <dd>
                                    <select
                                        aria-label="Assignee"
                                        id=(format!("task-assignee-{}-{}", id, task.assignee_id.unwrap_or(0)))
                                        @change=$(async |e: Event| {
                                            set_task(id, "assignee".to_owned(), e.target.value).await;
                                        })
                                    >
                                        <option value="0" selected=(task.assignee_id.is_none())>"Nobody"</option>
                                        // Someone who left the team stays listed while a work item is still theirs.
                                        for user in data.users.iter().filter(|user| {
                                            space.members.iter().any(|member| member.id == user.id) || task.assignee_id == Some(user.id)
                                        }) {
                                            <option value=(user.id) selected=(task.assignee_id == Some(user.id))>(&user.name)</option>
                                        }
                                        if !archived {
                                            <option value="each" disabled=(!can_reopen)>"Each person on the team"</option>
                                        }
                                    </select>
                                </dd>
                            }

                            <dt>"Priority"</dt>
                            <dd>
                                <select
                                    aria-label="Priority"
                                    id=(format!("task-priority-{}-{}", id, task.priority.as_str()))
                                    @change=$(async |e: Event| {
                                        set_task(id, "priority".to_owned(), e.target.value).await;
                                    })
                                >
                                    for priority in Priority::ALL {
                                        <option value=(priority.as_str()) selected=(priority == task.priority)>(priority.label())</option>
                                    }
                                </select>
                            </dd>

                            <dt>"Type"</dt>
                            <dd>
                                <select
                                    aria-label="Type"
                                    id=(format!("task-kind-{}-{}", id, task.kind.as_str()))
                                    @change=$(async |e: Event| {
                                        set_task(id, "kind".to_owned(), e.target.value).await;
                                    })
                                >
                                    for kind in TaskKind::ALL {
                                        <option value=(kind.as_str()) selected=(kind == task.kind)>(kind.label())</option>
                                    }
                                </select>
                            </dd>

                            <dt>"Due"</dt>
                            <dd>
                                <input
                                    type="date"
                                    min="2000-01-01"
                                    max="2100-12-31"
                                    aria-label="Due date"
                                    id=(format!("task-due-{}-{}", id, task.due.as_deref().unwrap_or("none")))
                                    value=(task.due.as_deref())
                                    @change=$(async |e: Event| {
                                        set_task(id, "due".to_owned(), e.target.value).await;
                                    })
                                >
                            </dd>

                            if task.completed_at.is_none() && !archived {
                                <dt class=(class!("park-dt" if task.parked.is_some()))>"Parked"</dt>
                                <dd class="park">
                                    if let Some(parked) = &task.parked {
                                        <input
                                            type="date"
                                            min=(&today)
                                            max="2100-12-31"
                                            aria-label="Look again on"
                                            title="The day to look at it again. Until then it is off the needs-attention list, unless it is overdue."
                                            id=(format!("task-park-until-{}-{}", id, parked.until.as_deref().unwrap_or("none")))
                                            value=(parked.until.as_deref())
                                            @change=$(async |e: Event| {
                                                set_task(id, "parked_until".to_owned(), e.target.value).await;
                                            })
                                        >
                                        <input
                                            type="text"
                                            maxlength="200"
                                            placeholder="Waiting for what?"
                                            aria-label="What it waits for"
                                            id=(format!("task-park-note-{}-{}", id, version(&parked.note)))
                                            value=(&parked.note)
                                            @change=$(async |e: Event| {
                                                set_task(id, "parked_note".to_owned(), e.target.value).await;
                                            })
                                        >
                                        <button
                                            class="btn park-btn"
                                            type="button"
                                            title="Take it out of parking"
                                            @click=$(async |_e| {
                                                set_task_parked(id, false).await;
                                            })
                                        >
                                            icon(data: iconify_icon!("lucide:circle-play"))
                                            "Unpark"
                                        </button>
                                        if parked.over(&today, crate::store::now()) {
                                            <span class="park-over">"Time to look again. Unpark it, or pick a later day."</span>
                                        } else {
                                            if overdue {
                                                <span class="park-note">"It is overdue, so it still shows under Needs attention."</span>
                                            }
                                            if parked.until.is_none() {
                                                <span class="park-note">"With no day, it comes back as parked too long after 30 days."</span>
                                            }
                                        }
                                    } else {
                                        <button
                                            class="btn park-btn"
                                            type="button"
                                            title="Set it aside while it waits on something outside the team. It leaves the needs-attention list until the day you pick."
                                            @click=$(async |_e| {
                                                set_task_parked(id, true).await;
                                            })
                                        >
                                            icon(data: iconify_icon!("lucide:circle-pause"))
                                            "Park"
                                        </button>
                                    }
                                </dd>
                            }

                            if let Some(parked) = task.parked.as_ref().filter(|_| archived) {
                                <dt class="park-dt">"Parked"</dt>
                                <dd class="park-read">
                                    (crate::format::parked_state(parked))
                                    ". It comes back parked when restored."
                                </dd>
                            }

                            <dt>"Labels"</dt>
                            <dd class="label-picker">
                                for label in space.labels.iter().filter(|label| task.label_ids.contains(&label.id)) {
                                    label_chip(label: label)
                                }
                                <button class="icon-btn" type="button" popovertarget="task-labels" title="Choose labels">
                                    icon(data: iconify_icon!("lucide:tag"), label: "Choose labels")
                                </button>
                                <div class="popover" id="task-labels" popover="auto">

                                    for label in &space.labels {
                                        let label_id = label.id;
                                        let on = task.label_ids.contains(&label.id);
                                        let next = !on;
                                        <button
                                            class=(class!("menu-item", "checked" if on))
                                            type="button"
                                            role="menuitemcheckbox"
                                            aria-checked=(if on { "true" } else { "false" })
                                            @click=$(async |_e| {
                                                set_task_label(id, label_id, next).await;
                                            })
                                        >
                                            <span class="dot" style=(format!("--dot: {}", label.color))></span>
                                            <span>(&label.name)</span>
                                            if on {
                                                icon(data: iconify_icon!("lucide:check"))
                                            }
                                        </button>
                                    }
                                    <input
                                        class="label-new"
                                        type="text"
                                        maxlength="40"
                                        placeholder="New label, then press Enter"
                                        aria-label="New label"
                                        :value=$(new_label.get())
                                        @input=$(|e: Event| new_label.set(e.target.value))
                                        @keydown=$(async |e: Event| {
                                            if e.key == "Enter" {
                                                add_task_label(id, new_label.get()).await;
                                                new_label.set("".to_owned());
                                            }
                                        })
                                    >
                                </div>
                            </dd>
                        </dl>
                        <p class="muted panel-dates">
                            "Created " time(unix: task.created_at)
                            <br>
                            "Updated " time(unix: task.updated_at)
                        </p>
                    </div>

                    <div class="panel-main">
                        <div class="tabs" role="tablist">
                            <button
                                type="button"
                                role="tab"
                                id="tab-details"
                                aria-controls="panel-details"
                                :tabindex=$(if tab.get() == "details" { "0".to_owned() } else { "-1".to_owned() })
                                :data-on=$(tab.get() == "details")
                                :aria-selected=$(if tab.get() == "details" { "true".to_owned() } else { "false".to_owned() })
                                @click=$(|_e| tab.set("details".to_owned()))
                            >
                                "Details"
                            </button>
                            <button
                                type="button"
                                role="tab"
                                id="tab-history"
                                aria-controls="panel-history"
                                :tabindex=$(if tab.get() == "history" { "0".to_owned() } else { "-1".to_owned() })
                                :data-on=$(tab.get() == "history")
                                :aria-selected=$(if tab.get() == "history" { "true".to_owned() } else { "false".to_owned() })
                                @click=$(|_e| tab.set("history".to_owned()))
                            >
                                "History"
                                <span class="count">(open.history.len())</span>
                            </button>
                        </div>

                        <div class="panel-body" role="tabpanel" id="panel-details" aria-labelledby="tab-details" :hidden=$(tab.get() != "details")>
                            <section class="notes">
                                <h3>
                                    "Description"
                                    <button
                                        class="icon-btn"
                                        type="button"
                                        id="notes-edit-btn"
                                        title="Edit description"
                                        data-focus="notes-input"
                                        :hidden=$(editing.get())
                                        @click=$(|_e| {
                                            // A draft that was left with Esc is still there.
                                            if !dirty.get() {
                                                notes.set(current_notes);
                                                base.set(started_from);
                                            }
                                            editing.set(true);
                                        })
                                    >
                                        icon(data: iconify_icon!("lucide:pencil"), label: "Edit description")
                                    </button>
                                    // Shown while a draft waits and the editor is closed.
                                    <span :hidden=$(editing.get())>
                                        <span class="draft-note" :hidden=$(!dirty.get())>
                                            "Unsaved draft kept. The pencil opens it."
                                        </span>
                                    </span>
                                </h3>
                                <div class="markdown checkable" data-task=(id) :hidden=$(editing.get())>
                                    if task.notes.trim().is_empty() {
                                        <button class="notes-empty muted" type="button" tabindex="-1" data-press="notes-edit-btn">
                                            "No description yet. Markdown works here."
                                        </button>
                                    } else {
                                        (markdown::render_checkable(&task.notes))
                                    }
                                </div>
                                <div class="notes-edit" :hidden=$(!editing.get())>
                                    <p class="form-error" role="alert" :hidden=$(base.get() == notes_version)>
                                        "Someone changed this description while you were editing. Saving now replaces their version. To keep both, copy your text, cancel, and edit again."
                                    </p>
                                    <textarea
                                        id="notes-input"
                                        rows="12"
                                        aria-label="Description, in Markdown"
                                        placeholder="Write in Markdown: # headings, - lists, - [ ] checklists, `code`"
                                        :value=$(notes.get())
                                        @input=$(|e: Event| {
                                            notes.set(e.target.value);
                                            dirty.set(true);
                                        })
                                    ></textarea>
                                    <div class="actions">
                                        <button
                                            class="btn btn-primary"
                                            type="button"
                                            id="notes-save"
                                            @click=$(async |_e| {
                                                set_task(id, "notes".to_owned(), notes.get()).await;
                                                dirty.set(false);
                                                editing.set(false);
                                            })
                                        >
                                            "Save"
                                        </button>
                                        <button
                                            class="btn"
                                            type="button"
                                            id="notes-cancel"
                                            title="Close the editor and drop what was typed"
                                            @click=$(|_e| {
                                                dirty.set(false);
                                                editing.set(false);
                                            })
                                        >
                                            "Cancel"
                                        </button>
                                        // Esc leaves the editor and keeps what was typed.
                                        <button type="button" id="notes-leave" hidden="" tabindex="-1" @click=$(|_e| editing.set(false))></button>
                                        <span class="muted">"Ctrl+Enter saves"</span>
                                    </div>
                                </div>
                            </section>

                            if task.shared() {
                                <section class="people" id="people">
                                    <h3>
                                        "Each person"
                                        <span class="count">(parts_done) " of " (task.parts.len()) " done"</span>
                                    </h3>
                                    <p class="muted people-what">
                                        if !has_done {
                                            "Everyone marks their own part. Add a Done lane to finish this item automatically."
                                        } else if !can_reopen {
                                            "Add an open lane before adding people or undoing a part."
                                        } else if lane.is_some_and(|lane| lane.kind == crate::model::LaneKind::Done) {
                                            "Adding a person or undoing a part puts this item back in an open lane."
                                        } else {
                                            "Each person marks their own part. The last check moves this item to Done."
                                        }
                                    </p>
                                    <div
                                        class="people-bar"
                                        role="progressbar"
                                        aria-label="Parts done"
                                        aria-valuemin="0"
                                        aria-valuemax=(task.parts.len())
                                        aria-valuenow=(parts_done)
                                    >
                                        <i style=(format!("width: {}%", parts_done * 100 / task.parts.len().max(1)))></i>
                                    </div>
                                    if let Some(mine) = mine.filter(|_| !archived) {
                                        if let Some(at) = mine.done_at {
                                            <p class="people-mine done">
                                                icon(data: iconify_icon!("lucide:circle-check-big"))
                                                <span>"You did your part " time(unix: at) "."</span>
                                                <button
                                                    class="btn"
                                                    type="button"
                                                    id="my-part-undo"
                                                    disabled=(!can_reopen)
                                                    @click=$(async |_e| {
                                                        set_task_part(id, me, false).await;
                                                    })
                                                >
                                                    "Undo"
                                                </button>
                                            </p>
                                        } else {
                                            <p class="people-mine">
                                                <button
                                                    class="btn btn-primary"
                                                    type="button"
                                                    id="my-part-done"
                                                    @click=$(async |_e| {
                                                        set_task_part(id, me, true).await;
                                                    })
                                                >
                                                    icon(data: iconify_icon!("lucide:check"))
                                                    "Mark my part done"
                                                </button>
                                            </p>
                                        }
                                    }
                                    <ul class="people-list">
                                        #[key(part.user_id)]
                                        for (part, user) in &people {
                                            let person = user.id;
                                            let part_done = part.done_at.is_some();
                                            let next = !part_done;
                                            let left = open.gone.iter().any(|gone| gone.id == person);
                                            // Dropping someone who has done their part loses that from the list.
                                            let ask = part_done.then(|| format!(
                                                "Take {} off the list? Their completed part will only appear in history.",
                                                user.name
                                            ));
                                            <li class=(class!("done" if part_done))>
                                                avatar(user: Some(*user))
                                                <span class="people-name">
                                                    (&user.name)
                                                    if person == me { <span class="muted">" (you)"</span> }
                                                    if left { <span class="muted">" (left the team)"</span> }
                                                </span>
                                                <span class="people-state">
                                                    if let Some(at) = part.done_at {
                                                        icon(data: iconify_icon!("lucide:check"))
                                                        "Done " time(unix: at)
                                                    } else {
                                                        "Not done"
                                                    }
                                                </span>
                                                if admin && person != me && !archived && !left {
                                                    <button
                                                        class="btn people-mark"
                                                        disabled=(part_done && !can_reopen)
                                                        type="button"
                                                        title=(if part_done { format!("Mark {}'s part as not done", user.name) } else { format!("Mark {}'s part done, as an admin of the team", user.name) })
                                                        @click=$(async |_e| {
                                                            set_task_part(id, person, next).await;
                                                        })
                                                    >
                                                        if part_done { "Undo" } else { "Mark done" }
                                                    </button>
                                                }
                                                if !archived {
                                                    <button
                                                        class="icon-btn"
                                                        type="button"
                                                        id=(format!("person-off-{id}-{person}"))
                                                        title=(format!("Take {} off the list", user.name))
                                                        data-step="Take off"
                                                        data-confirm=(ask)
                                                        @click=$(async |_e| {
                                                            set_task_person(id, person, false).await;
                                                        })
                                                    >
                                                        icon(data: iconify_icon!("lucide:x"), label: format!("Take {} off the list", user.name))
                                                    </button>
                                                }
                                            </li>
                                        }
                                    </ul>
                                    if !archived && !others.is_empty() {
                                        <select
                                            class="people-add"
                                            disabled=(!can_reopen)
                                            aria-label="Add a person"
                                            id=(format!("people-add-{}-{}", id, task.parts.len()))
                                            @change=$(async |e: Event| {
                                                add_task_person(id, e.target.value).await;
                                            })
                                        >
                                            <option value="">"Add a person"</option>
                                            for user in &others {
                                                <option value=(user.id)>(&user.name)</option>
                                            }
                                        </select>
                                    }
                                </section>
                            }

                            <section class="links">
                                <h3>
                                    "Links"
                                    if !open.links.is_empty() || !open.hidden_links.is_empty() {
                                        <span class="count">(open.links.len() + open.hidden_links.len())</span>
                                    }
                                </h3>
                                <div class="link-list">
                                #[key(link.task.id)]
                                for link in &open.links {
                                    let other_id = link.task.id;
                                    let other_done = link.lane.as_ref().is_some_and(|lane| lane.kind == crate::model::LaneKind::Done);
                                    <div class=(class!("link-row", "done" if other_done))>
                                        <span class=(class!("link-kind", "blocker" if link.relation == Relation::BlockedBy && !other_done))>
                                            (link.relation.label())
                                        </span>
                                        <a class="link-to" href=(&link.href) data-topcoat-link="intent">
                                            if let Some(lane) = &link.lane {
                                                lane_icon(kind: lane.kind)
                                            }
                                            <span class="row-id">(link.task.key())</span>
                                            <span class="link-title">(&link.task.title)</span>
                                            if let Some(board) = &link.board {
                                                <span class="muted">(board)</span>
                                            }
                                            if link.task.archived_at.is_some() {
                                                <span class="chip">"Archived"</span>
                                            }
                                        </a>
                                        <button
                                            class="icon-btn"
                                            type="button"
                                            title=(format!("Remove the link to {}", link.task.key()))
                                            @click=$(async |_e| {
                                                remove_link(id, other_id).await;
                                            })
                                        >
                                            icon(data: iconify_icon!("lucide:x"), label: format!("Remove the link to {}", link.task.key()))
                                        </button>
                                    </div>
                                }
                                for relation in &open.hidden_links {
                                    <div class="link-row">
                                        <span class=(class!("link-kind", "blocker" if *relation == Relation::BlockedBy))>
                                            (relation.label())
                                        </span>
                                        <span class="link-to hidden-link" title="Someone on both teams made this link.">
                                            icon(data: iconify_icon!("lucide:lock"))
                                            <span class="link-title">"A work item on another team's board"</span>
                                        </span>
                                    </div>
                                }
                                </div>
                                <div class="link-new">
                                    <select
                                        aria-label="How this work item stands to the other"
                                        @change=$(|e: Event| link_kind.set(e.target.value))
                                    >
                                        for relation in [Relation::RelatesTo, Relation::Blocks, Relation::BlockedBy] {
                                            <option value=(relation.as_str())>(relation.label())</option>
                                        }
                                    </select>
                                    <input
                                        type="text"
                                        class="link-key"
                                        maxlength="80"
                                        placeholder=(format!("Title or key, e.g. {}-{}", space.project.key, if task.number == 1 { 2 } else { 1 }))
                                        aria-label="The other work item: pick one, or type part of its title or its key"
                                        role="combobox"
                                        aria-expanded="false"
                                        aria-autocomplete="list"
                                        autocomplete="off"
                                        :value=$(link_key.get())
                                        @input=$(|e: Event| {
                                            link_key.set(e.target.value);
                                            link_problem.set("".to_owned());
                                        })
                                        @keydown=$(async |e: Event| {
                                            if e.key == "Enter" {
                                                let problem = add_link(id, link_kind.get(), link_key.get()).await;
                                                if problem == "" {
                                                    link_key.set("".to_owned());
                                                }
                                                link_problem.set(problem);
                                            }
                                        })
                                    >
                                    <button
                                        class="btn"
                                        type="button"
                                        @click=$(async |_e| {
                                            let problem = add_link(id, link_kind.get(), link_key.get()).await;
                                            if problem == "" {
                                                link_key.set("".to_owned());
                                            }
                                            link_problem.set(problem);
                                        })
                                    >
                                        "Link"
                                    </button>
                                </div>
                                <p class="form-error" role="alert" :hidden=$(link_problem.get() != "unknown")>
                                    "No work item has that key on a board you can open. A key looks like "
                                    (&space.project.key) "-1."
                                </p>
                                <p class="form-error" role="alert" :hidden=$(link_problem.get() != "empty")>
                                    "Type the other work item's key first, like " (&space.project.key) "-1."
                                </p>
                                <p class="form-error" role="alert" :hidden=$(link_problem.get() != "self")>
                                    "That is this work item's own key. Give the key of another one."
                                </p>
                                <p class="form-error" role="alert" :hidden=$(link_problem.get() != "linked")>
                                    "These two are linked already. Remove that link first to change it."
                                </p>
                                <p class="form-error" role="alert" :hidden=$(link_problem.get() != "refused")>
                                    "That did not work. Reload the page and try again."
                                </p>
                            </section>

                            <section class="comments">
                                <h3>"Comments"</h3>
                                // The comments have a parent of their own, so one arriving does not
                                // redraw the field below them while someone types in it.
                                <div class="comment-list">
                                    #[key(change.id)]
                                    for change in &comments {
                                        entry(change: change, me: data.me.id, admin: admin, editable: true, people: &space.members)
                                    }
                                </div>
                                <div class="comment-new">
                                    avatar(user: Some(&data.me))
                                    <textarea
                                        class="comment-input"
                                        rows="1"
                                        maxlength="5000"
                                        data-mentions=""
                                        placeholder="Comment. @ mentions a teammate."
                                        aria-label="New comment"
                                        :value=$(comment.get())
                                        @input=$(|e: Event| comment.set(e.target.value))
                                        @keydown=$(async |e: Event| {
                                            if e.key == "Enter" {
                                                if !e.shift_key {
                                                    add_comment(id, comment.get()).await;
                                                    comment.set("".to_owned());
                                                }
                                            }
                                        })
                                    ></textarea>
                                    <button
                                        class="btn"
                                        type="button"
                                        title="Send (Enter)"
                                        @click=$(async |_e| {
                                            add_comment(id, comment.get()).await;
                                            comment.set("".to_owned());
                                        })
                                    >
                                        "Send"
                                    </button>
                                </div>
                                <p class="muted comment-hint">"Enter sends. Shift+Enter starts a new line. Markdown works."</p>
                            </section>
                        </div>

                        <div class="panel-body" role="tabpanel" id="panel-history" aria-labelledby="tab-history" :hidden=$(tab.get() != "history")>
                            <ol class="history">
                                #[key(change.id)]
                                for change in &open.history {
                                    <li>entry(change: change, me: data.me.id, admin: admin, editable: false, people: &space.members)</li>
                                }
                            </ol>
                        </div>
                    </div>
                </div>
            </aside>
        </div>
    }
    .boxed())
}

/// One line of history: who, what, and when.
#[component]
async fn entry(
    cx: &Cx,
    change: &Change,
    me: i64,
    admin: bool,
    editable: bool,
    people: &[User],
) -> Result<impl View> {
    let people: Vec<&str> = people.iter().map(|user| user.name.as_str()).collect();
    let comment = change.field == "comment";
    // A comment that came with an import keeps its author's name where a change keeps
    // the old value.
    let imported = change.from.as_deref().filter(|_| comment && change.user_name.is_none());
    let name = change.user_name.as_deref().or(imported).unwrap_or("Someone");
    let color = super::parts::for_white_text(change.user_color.as_deref().unwrap_or("#94A3B8"));
    let mut words = name.split_whitespace();
    let first = words.next().and_then(|word| word.chars().next());
    let last = words.next_back().and_then(|word| word.chars().next());
    let initial: String = first.into_iter().chain(last).flat_map(char::to_uppercase).collect();

    // A comment can be changed by whoever wrote it, and deleted by them or a team admin.
    let change_id = change.id;
    let mine = comment && editable && change.user_id == Some(me);
    let deletable = comment && editable && (mine || admin);
    let text = change.to.clone().unwrap_or_default();
    let (editing, draft) = (signal(cx, || false), signal(cx, String::new));

    Ok(view! {
        <div class=(class!("entry", "entry-comment" if comment))>
            <span class="avatar" style=(format!("--avatar: {color}")) title=(name)>(initial)</span>
            <div class="entry-body">
                <p class=(class!("entry-head", "acts" if deletable))>
                    <strong>(name)</strong>
                    if change.agent {
                        <span class="chip agent" title="Made by an AI agent using this member's token">
                            icon(data: iconify_icon!("lucide:bot"))
                            "agent"
                        </span>
                    }
                    " "
                    (describe(change))
                    " · "
                    <span class="muted">time(unix: change.at)</span>
                    if change.edited {
                        <span class="muted">" · edited"</span>
                    }
                    if deletable {
                        <span class="entry-acts">
                            if mine {
                                <button
                                    class="icon-btn entry-act"
                                    type="button"
                                    title="Edit comment"
                                    data-focus=(format!("comment-edit-{change_id}"))
                                    :hidden=$(editing.get())
                                    @click=$(|_e| {
                                        draft.set(text);
                                        editing.set(true);
                                    })
                                >
                                    icon(data: iconify_icon!("lucide:pencil"), label: "Edit comment")
                                </button>
                            }
                            if deletable {
                                <button
                                    class="icon-btn entry-act"
                                    type="button"
                                    title="Delete comment"
                                    data-confirm="Delete this comment? History will say that a comment was deleted."
                                    @click=$(async |_e| {
                                        remove_comment(change_id).await;
                                    })
                                >
                                    icon(data: iconify_icon!("lucide:trash-2"), label: "Delete comment")
                                </button>
                            }
                        </span>
                    }
                </p>
                if comment && let Some(text) = &change.to {
                    <div class="markdown comment-text" :hidden=$(editing.get())>(markdown::render_comment(text, &people))</div>
                }
                if mine {
                    <div class="comment-edit" :hidden=$(!editing.get())>
                        <textarea
                            id=(format!("comment-edit-{change_id}"))
                            rows="3"
                            maxlength="5000"
                            data-mentions=""
                            aria-label="Edit comment"
                            title="Enter saves, Shift+Enter starts a new line, Esc cancels"
                            :value=$(draft.get())
                            @input=$(|e: Event| draft.set(e.target.value))
                            @keydown=$(async |e: Event| {
                                if e.key == "Enter" {
                                    if !e.shift_key {
                                        edit_comment(change_id, draft.get()).await;
                                        editing.set(false);
                                    }
                                }
                                if e.key == "Escape" {
                                    editing.set(false);
                                }
                            })
                        ></textarea>
                        <div class="actions">
                            <button
                                class="btn btn-primary"
                                type="button"
                                @click=$(async |_e| {
                                    edit_comment(change_id, draft.get()).await;
                                    editing.set(false);
                                })
                            >
                                "Save"
                            </button>
                            <button class="btn" type="button" @click=$(|_e| editing.set(false))>"Cancel"</button>
                        </div>
                    </div>
                }
            </div>
        </div>
    }
    .boxed())
}

/// What a change did, as the rest of a sentence that starts with who did it. In a work
/// item's own history the work item is "this".
pub fn describe(change: &Change) -> String {
    describe_as(change, "this")
}

/// The same with the work item called by `it`, for pages that list changes to many.
pub fn describe_as(change: &Change, it: &str) -> String {
    let from = change.from.as_deref().filter(|value| !value.is_empty());
    let to = change.to.as_deref().filter(|value| !value.is_empty());
    let moved = |what: &str| match (from, to) {
        (Some(from), Some(to)) => format!("changed the {what} from {from} to {to}"),
        (None, Some(to)) => format!("set the {what} to {to}"),
        (Some(from), None) => format!("removed the {what} ({from})"),
        (None, None) => format!("changed the {what}"),
    };
    match change.field.as_str() {
        "created" if to == Some("import") => format!("imported {it}"),
        "created" => match to {
            Some(lane) => format!("created {it} in {lane}"),
            None => format!("created {it}"),
        },
        "title" => match (from, to) {
            (Some(from), Some(to)) => format!("renamed {it} from “{from}” to “{to}”"),
            _ => format!("renamed {it}"),
        },
        "notes" => "edited the description".to_owned(),
        "lane" => match (from, to) {
            (Some(from), Some(to)) => format!("moved {it} from {from} to {to}"),
            (_, Some(to)) => format!("moved {it} to {to}"),
            _ => format!("moved {it}"),
        },
        "priority" => moved("priority"),
        "kind" => moved("type"),
        "due" => {
            let day = |value: Option<&str>| value.map(crate::format::due_label);
            match (day(from), day(to)) {
                (Some(from), Some(to)) => format!("changed the due date from {from} to {to}"),
                (None, Some(to)) => format!("set the due date to {to}"),
                (Some(from), None) => format!("removed the due date ({from})"),
                (None, None) => "changed the due date".to_owned(),
            }
        }
        "assignee" => match (from, to) {
            (_, Some(to)) => format!("assigned {it} to {to}"),
            (Some(from), None) => format!("unassigned {from}"),
            (None, None) => "changed the assignee".to_owned(),
        },
        "people" => match (from, to) {
            (None, Some(to)) => format!("put {to} on the people {it} is for"),
            (Some(from), None) => format!("took {from} off the people {it} is for"),
            (Some(from), Some(to)) => format!("changed the people {it} is for: put {to} on, took {from} off"),
            (None, None) => format!("changed the people {it} is for"),
        },
        // Whose part it is, in `to` once it is done and in `from` when that is taken back.
        "part" => {
            let own = |name: &str| change.user_name.as_deref() == Some(name);
            match (from, to) {
                (_, Some(name)) if own(name) => "marked their part done".to_owned(),
                (_, Some(name)) => format!("marked {name}'s part done"),
                (Some(name), None) if own(name) => "marked their part as not done".to_owned(),
                (Some(name), None) => format!("marked {name}'s part as not done"),
                (None, None) => "marked a part".to_owned(),
            }
        }
        "labels" => moved("labels"),
        "parked" => {
            // The store keeps the parking as "until 2026-12-20: what it waits for".
            let said = |words: &str| {
                let (when, note) = words.split_once(": ").unwrap_or((words, ""));
                let when = match when.strip_prefix("until ") {
                    Some(day) => format!("until {}", crate::format::date_label(day)),
                    // Older history says "with no date".
                    None => "with no day".to_owned(),
                };
                if note.is_empty() { when } else { format!("{when}, waiting for {note}") }
            };
            match (from, to) {
                (None, Some(to)) => format!("parked {it} {}", said(to)),
                (Some(_), Some(to)) => format!("changed the parking of {it}: {}", said(to)),
                (_, None) => format!("unparked {it}"),
            }
        }
        "archived" => format!("archived {it}"),
        "deleted" => format!("deleted {it} for good"),
        "restored" => format!("restored {it} from the archive"),
        "board" => match (from, to) {
            (Some(from), Some(to)) => format!("moved {it} from another board: {from} became {to}"),
            _ => format!("moved {it} from another board"),
        },
        "comment" => "commented".to_owned(),
        "comment-deleted" => match from {
            Some(author) if change.user_name.as_deref() == Some(author) => "deleted their own comment".to_owned(),
            Some(author) => format!("deleted a comment by {author}"),
            None => "deleted a comment".to_owned(),
        },
        // The store keeps a link as the rest of the sentence: "blocks WEB-2".
        "link" => match to {
            Some(link) => format!("noted that {it} {link}"),
            None => format!("linked {it} to another work item"),
        },
        "unlink" => match from {
            Some(other) => format!("removed the link to {other}"),
            None => "removed a link".to_owned(),
        },
        other => format!("changed {other}"),
    }
}
