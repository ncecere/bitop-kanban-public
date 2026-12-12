//! What fills the main frame: the board, the list, the archive, and My work.

use topcoat::{
    Result,
    context::Cx,
    icon::{icon, iconify::iconify_icon},
    runtime::{Event, signal},
    view::{View, ViewExt, class, component, view},
};

use super::{
    actions::{
        add_from_template, add_lane, add_task, remove_lane, remove_task, remove_template, set_lane,
        set_task_archived, shift_lane,
    },
    data::{Assigned, Data, Screen, Space, space_url, task_url},
    parts::{avatar, board_icon, holder, kind_icon, lane_icon, task_meta, time, version},
};
use crate::{
    format,
    model::{Label, Lane, LaneKind, Priority, Project, Task, TaskKind, User},
    store::{Activity, BoardStats, Mention},
};

/// The lanes side by side, each with its cards.
#[component]
pub async fn board(cx: &Cx, data: &Data, space: &Space) -> Result<impl View> {
    let project_id = space.project.id;
    let lane_count = space.lanes.len();
    let new_lane = signal(cx, String::new);
    // Whether the last name was turned down: it was empty, or another lane has it.
    let refused = signal(cx, || false);

    Ok(view! {
        // On a phone one lane fills the screen, and these say which lanes there are.
        <nav class="lane-tabs" aria-label="Lanes">
            for lane in &space.lanes {
                let held = space.held(lane.id);
                <button class="lane-tab" type="button" data-lane-tab=(lane.id)>
                    (&lane.name)
                    if let Some(limit) = lane.limit {
                        <span class=(class!("count", "over" if held as i64 > limit))>(held) " / " (limit)</span>
                    } else {
                        <span class="count">(space.tasks.iter().filter(|task| task.lane_id == lane.id).count())</span>
                    }
                </button>
            }
        </nav>
        <div class="board" id="board">
            #[key(lane.id)]
            for (index, lane) in space.lanes.iter().enumerate() {
                let cards: Vec<&Task> = space.tasks.iter().filter(|task| task.lane_id == lane.id).collect();
                lane_column(
                    data: data,
                    space: space,
                    lane: lane,
                    cards: cards,
                    first: index == 0,
                    last: index + 1 == lane_count,
                )
            }
            <div class="lane-add">
                <button class="icon-btn" type="button" popovertarget="lane-new" title="Add a lane">
                    icon(data: iconify_icon!("lucide:plus"), label: "Add a lane")
                </button>
                <div class="popover" id="lane-new" popover="auto">
                    <label class="field">
                        "New lane"
                        <input
                            type="text"
                            maxlength="40"
                            placeholder="For example: In Review"
                            data-autofocus=""
                            :value=$(new_lane.get())
                            @input=$(|e: Event| {
                                new_lane.set(e.target.value);
                                refused.set(false);
                            })
                            @keydown=$(async |e: Event| {
                                if e.key == "Enter" {
                                    let added = add_lane(project_id, new_lane.get()).await;
                                    if added {
                                        new_lane.set("".to_owned());
                                    } else {
                                        refused.set(true);
                                    }
                                }
                            })
                        >
                    </label>
                    <p class="form-error" role="alert" :hidden=$(!refused.get())>
                        "A lane needs a name that no other lane on this board has."
                    </p>
                    <button
                        class="btn btn-primary"
                        type="button"
                        @click=$(async |_e| {
                            let added = add_lane(project_id, new_lane.get()).await;
                            if added {
                                new_lane.set("".to_owned());
                            } else {
                                refused.set(true);
                            }
                        })
                    >
                        "Add lane"
                    </button>
                </div>
            </div>
        </div>
    }
    .boxed())
}

#[component]
async fn lane_column(
    cx: &Cx,
    data: &Data,
    space: &Space,
    lane: &Lane,
    cards: Vec<&Task>,
    first: bool,
    last: bool,
) -> Result<impl View> {
    let draft = signal(cx, String::new);
    // Whether a new name for the lane was turned down, because another lane has it.
    let taken = signal(cx, || false);
    // Whether a new limit was turned down, because it is not a number from 1 to 999.
    let bad_limit = signal(cx, || false);
    let lane_refused = signal(cx, || false);
    let lane_id = lane.id;
    let menu = format!("lane-pop-{}", lane.id);
    let template_menu = format!("lane-templates-{}", lane.id);
    let done = lane.kind == LaneKind::Done;
    // A lane with a limit counts everything it holds, whatever the filters show of it.
    let held = space.held(lane.id);
    let over = lane.limit.is_some_and(|limit| held as i64 > limit);
    let count_title = match lane.limit {
        Some(limit) if over => format!("Over its limit: {held} work items, and it should hold at most {limit}"),
        Some(limit) => format!("{held} work items of at most {limit}"),
        None => String::new(),
    };
    // Where this lane's work items go when the lane is deleted.
    let heir = crate::store::heir(&space.lanes, lane.id).map_or("another lane", |lane| lane.name.as_str());
    // Deletion also moves cards hidden by filters, old Done cards, and archived items.
    let delete = format!(
        "Delete the lane \"{}\"? All work in it moves to \"{heir}\", including hidden and archived items.",
        lane.name,
    );

    Ok(view! {
        <section class="lane" id=(format!("lane-{}", lane.id)) data-lane=(lane.id) data-kind=(lane.kind.as_str()) aria-label=(&lane.name)>
            <header class="lane-head">
                lane_icon(kind: lane.kind)
                <h2>(&lane.name)</h2>
                if let Some(limit) = lane.limit {
                    <span class=(class!("count", "limit", "over" if over)) title=(&count_title)>(held) " / " (limit)</span>
                } else {
                    <span class="count">(cards.len())</span>
                }
                <span class="grow"></span>
                <button class="icon-btn" type="button" data-focus=(format!("quick-{}", lane.id)) title="Add a work item">
                    icon(data: iconify_icon!("lucide:plus"), label: "Add a work item")
                </button>
                <button class="icon-btn" type="button" popovertarget=(&menu) title="Lane options">
                    icon(data: iconify_icon!("lucide:ellipsis"), label: "Lane options")
                </button>
                <div class="popover" id=(&menu) popover="auto">
                    <label class="field">
                        "Lane name"
                        <input
                            type="text"
                            maxlength="40"
                            data-required="A lane needs a name."
                            id=(format!("lane-name-{}-{}", lane.id, version(&lane.name)))
                            value=(&lane.name)
                            @change=$(async |e: Event| {
                                let renamed = set_lane(lane_id, "name".to_owned(), e.target.value).await;
                                taken.set(!renamed);
                            })
                        >
                    </label>
                    <p class="form-error" role="alert" :hidden=$(!taken.get())>
                        "Another lane on this board has that name. The lane keeps its old name."
                    </p>
                    <label class="field">
                        "Work items here are"
                        <select
                            id=(format!("lane-kind-{}-{}", lane.id, lane.kind.as_str()))
                            @change=$(async |e: Event| {
                                let changed = set_lane(lane_id, "kind".to_owned(), e.target.value).await;
                                lane_refused.set(!changed);
                            })
                        >
                            for kind in LaneKind::ALL {
                                <option value=(kind.as_str()) selected=(kind == lane.kind)>(kind.label())</option>
                            }
                        </select>
                    </label>
                    <p class="form-error" role="alert" :hidden=$(!lane_refused.get())>
                        "Move shared work first. Keep unfinished parts in open lanes and completed items in Done."
                    </p>
                    <label class="field">
                        "Limit"
                        <input
                            type="text"
                            inputmode="numeric"
                            maxlength="6"
                            autocomplete="off"
                            placeholder="No limit"
                            id=(format!("lane-limit-{}-{}", lane.id, lane.limit.unwrap_or(0)))
                            value=(lane.limit.map(|limit| limit.to_string()).unwrap_or_default())
                            @change=$(async |e: Event| {
                                let set = set_lane(lane_id, "limit".to_owned(), e.target.value).await;
                                bad_limit.set(!set);
                            })
                        >
                    </label>
                    <p class="pop-hint">"The most work items this lane should hold. The lane shows when it holds more."</p>
                    <p class="form-error" role="alert" :hidden=$(!bad_limit.get())>
                        "A limit is a number from 1 to 999. Leave it empty for no limit."
                    </p>
                    <button
                        class="menu-item"
                        type="button"
                        disabled=(first)
                        @click=$(async |_e| {
                            shift_lane(lane_id, -1i64).await;
                        })
                    >
                        icon(data: iconify_icon!("lucide:arrow-left"))
                        "Move left"
                    </button>
                    <button
                        class="menu-item"
                        type="button"
                        disabled=(last)
                        @click=$(async |_e| {
                            shift_lane(lane_id, 1i64).await;
                        })
                    >
                        icon(data: iconify_icon!("lucide:arrow-right"))
                        "Move right"
                    </button>
                    <button
                        class="menu-item danger"
                        type="button"
                        disabled=(first && last)
                        data-confirm=(delete)
                        @click=$(async |_e| {
                            let removed = remove_lane(lane_id).await;
                            lane_refused.set(!removed);
                        })
                    >
                        icon(data: iconify_icon!("lucide:trash-2"))
                        "Delete lane"
                    </button>
                </div>
            </header>

            <div class="cards" data-cards=(lane.id)>
                for task in &cards {
                    card(data: data, space: space, task: task, done: done)
                }
                if cards.is_empty() {
                    <p class="lane-empty">
                        <span class="lane-empty-drop">"Drop work items here"</span>
                        <span class="lane-empty-touch">"Nothing here yet"</span>
                    </p>
                }
            </div>

            <div class="quick-add">
                icon(data: iconify_icon!("lucide:plus"))
                <input
                    type="text"
                    id=(format!("quick-{}", lane.id))
                    maxlength="200"
                    placeholder="New work item"
                    aria-label=(format!("New work item in {}", lane.name))
                    :value=$(draft.get())
                    @input=$(|e: Event| draft.set(e.target.value))
                    @keydown=$(async |e: Event| {
                        if e.key == "Enter" {
                            add_task(lane_id, draft.get()).await;
                            draft.set("".to_owned());
                        }
                    })
                >
                if !space.templates.is_empty() {
                    <button class="icon-btn template-btn" type="button" popovertarget=(&template_menu) title="New from a template">
                        icon(data: iconify_icon!("lucide:copy-plus"), label: "New from a template")
                    </button>
                    <div class="popover template-pop" id=(&template_menu) popover="auto">
                        <div class="pop-title">"New from a template"</div>
                        for template in &space.templates {
                            let template_id = template.id;
                            <div class="pick-row">
                                <button
                                    class="menu-item"
                                    type="button"
                                    popovertarget=(&template_menu)
                                    popovertargetaction="hide"
                                    @click=$(async |_e| {
                                        add_from_template(template_id, lane_id).await;
                                    })
                                >
                                    kind_icon(kind: template.kind)
                                    <span class="pick-name">(&template.name)</span>
                                </button>
                                <button
                                    class="icon-btn"
                                    type="button"
                                    title="Delete template"
                                    data-step="Delete template"
                                    data-confirm=(format!("Delete the template \"{}\"? Work items made from it stay as they are.", template.name))
                                    @click=$(async |_e| {
                                        remove_template(template_id).await;
                                    })
                                >
                                    icon(data: iconify_icon!("lucide:x"), label: "Delete template")
                                </button>
                            </div>
                        }
                        <p class="pop-hint">"An open work item's \"Save as template\" button adds one."</p>
                    </div>
                }
            </div>

            if done && space.hidden_done > 0 {
                <a
                    class="lane-note"
                    href=(space_url(&space.project, data.screen, &data.selection.with_older(true)))
                    data-topcoat-link="intent"
                >
                    (space.hidden_done) " older hidden · show all"
                </a>
            }
        </section>
    }
    .boxed())
}

/// A work item on the board. The whole card is a link that opens the task panel.
#[component]
async fn card(cx: &Cx, data: &Data, space: &Space, task: &Task, done: bool) -> Result<impl View> {
    let key = task.key();
    let selected = data.selection.task == key;

    Ok(view! {
        <a
            class=(class!("card", "selected" if selected, "done" if done))
            id=(format!("task-{}", task.id))
            href=(space_url(&space.project, data.screen, &data.selection.with_task(&key)))
            data-topcoat-link="intent"
            data-task=(task.id)
            aria-keyshortcuts="Alt+Shift+ArrowLeft Alt+Shift+ArrowRight Alt+Shift+ArrowUp Alt+Shift+ArrowDown"
            data-pending=(task.has_open_parts().then_some("1"))
            data-finished-parts=(task.shared_complete().then_some("1"))
            draggable="false"
        >
            <span class="card-id">
                kind_icon(kind: task.kind)
                (&key)
                <span class="grow"></span>
                if task.assignee_id.is_some() || task.shared() {
                    holder(task: task, assignee: data.user(task.assignee_id))
                }
            </span>
            <span class="card-title">(&task.title)</span>
            <span class="card-meta">
                task_meta(task: task, labels: &space.labels, done: done, blocked: space.blocked.contains(&task.id))
            </span>
        </a>
    }
    .boxed())
}

/// One line per work item, for the list, the archive, and My work.
#[component]
pub async fn row(
    cx: &Cx,
    task: &Task,
    href: String,
    labels: &[Label],
    assignee: Option<&User>,
    // Whether to show who it is assigned to. My work leaves that out.
    person: bool,
    done: bool,
    selected: bool,
    #[default] pending: Option<String>,
    #[default] blocked: bool,
) -> Result<impl View> {
    Ok(view! {
        <a
            class=(class!("row", "selected" if selected, "done" if done))
            href=(href)
            data-topcoat-link="intent"
        >
            // The key and the title stay together and ask for the room the whole title
            // needs, so the details go to a second line before the title is cut.
            <span class="row-main">
                <span class="row-id">
                    kind_icon(kind: task.kind)
                    (task.key())
                </span>
                <span class="row-title">
                    (&task.title)
                    if let Some(names) = pending {
                        <span class="row-pending">"Waiting on " (names)</span>
                    }
                </span>
            </span>
            // The details and who has it stay together when the row goes to two lines.
            <span class="row-end">
                <span class="row-meta">task_meta(task: task, labels: labels, done: done, blocked: blocked)</span>
                if person {
                    holder(task: task, assignee: assignee)
                }
            </span>
        </a>
    }
    .boxed())
}

/// A row of the list with the box that picks it for a change to several at once.
#[component]
async fn list_row(cx: &Cx, data: &Data, space: &Space, task: &Task, lane: Option<&Lane>) -> Result<impl View> {
    let key = task.key();
    let done = task.completed_at.is_some();
    let labels: Vec<String> = task.label_ids.iter().map(i64::to_string).collect();
    Ok(view! {
        // What the row holds now, so that a change to several rows can be undone.
        <div
            class="list-row"
            data-lane=(task.lane_id)
            data-position=(task.position)
            data-assignee=(task.assignee_id.unwrap_or(0))
            data-shared=(task.shared().then_some("1"))
            data-pending=(task.has_open_parts().then_some("1"))
            data-finished-parts=(task.shared_complete().then_some("1"))
            data-priority=(task.priority.as_str())
            data-kind=(task.kind.as_str())
            data-due=(task.due.as_deref().unwrap_or(""))
            data-labels=(labels.join(","))
        >
            <input type="checkbox" class="pick" value=(task.id) aria-label=(format!("Select {key}"))>
            row(
                task: task,
                href: space_url(&space.project, Screen::List, &data.selection.with_task(&key)),
                labels: &space.labels,
                assignee: data.user(task.assignee_id),
                person: true,
                done: done,
                selected: data.selection.task == key,
                blocked: space.blocked.contains(&task.id),
            )
            if let Some(lane) = lane {
                <span class="home-lane">
                    lane_icon(kind: lane.kind)
                    (&lane.name)
                </span>
            }
        </div>
    }
    .boxed())
}

/// Every lane as a group of rows, or all rows in one order. Rows can be ticked and
/// changed together.
#[component]
pub async fn list(cx: &Cx, data: &Data, space: &Space) -> Result<impl View> {
    let sort = data.selection.sort.as_str();
    let to = |word: &str| space_url(&space.project, Screen::List, &data.selection.with_sort(word).with_task(""));
    let rank = |task: &Task| Priority::ALL.iter().position(|priority| *priority == task.priority).unwrap_or(0);
    let name = |task: &Task| data.user(task.assignee_id).map(|user| user.name.to_lowercase());
    let mut sorted: Vec<&Task> = space.tasks.iter().collect();
    match sort {
        "priority" => sorted.sort_by_key(|task| (std::cmp::Reverse(rank(task)), task.due.is_none(), task.due.clone())),
        "due" => sorted.sort_by_key(|task| (task.due.is_none(), task.due.clone(), std::cmp::Reverse(rank(task)))),
        "assignee" => sorted.sort_by_key(|task| (name(task).is_none(), name(task), std::cmp::Reverse(rank(task)))),
        "updated" => sorted.sort_by_key(|task| std::cmp::Reverse(task.updated_at)),
        _ => {}
    }
    let heading = match sort {
        "priority" => "By priority, most urgent first",
        "due" => "By due date, soonest first",
        "assignee" => "By assignee",
        _ => "Most recently changed first",
    };

    Ok(view! {
        <div class="list">
            <div class="list-tools">
                <span class="muted">"Sort"</span>
                <div class="segs" role="group" aria-label="Sort the list">
                    for (word, text) in [("", "Lane"), ("priority", "Priority"), ("due", "Due date"), ("assignee", "Assignee"), ("updated", "Updated")] {
                        <a
                            class=(class!("seg", "on" if sort == word))
                            href=(to(word))
                            data-topcoat-link="intent"
                            aria-current=((sort == word).then_some("true"))
                        >
                            (text)
                        </a>
                    }
                </div>
                <span class="grow"></span>
                <button class="btn" type="button" data-bulk="all" title="Tick every row, to change them together">"Select all"</button>
            </div>
            <div class="bulk-bar" role="toolbar" aria-label="Change the selected work items">
                <strong class="bulk-count">"Selected"</strong>
                <select data-bulk="lane" aria-label="Move the selected work items to a lane">
                    <option value="">"Move to..."</option>
                    for lane in &space.lanes {
                        <option value=(lane.id) data-kind=(lane.kind.as_str())>(&lane.name)</option>
                    }
                </select>
                <select data-bulk="assignee" aria-label="Assign the selected work items">
                    <option value="">"Assign to..."</option>
                    <option value="0">"Nobody"</option>
                    for user in &space.members {
                        <option value=(user.id)>(&user.name)</option>
                    }
                </select>
                <select data-bulk="priority" aria-label="Set the priority of the selected work items">
                    <option value="">"Priority..."</option>
                    for priority in Priority::ALL.iter().rev() {
                        <option value=(priority.as_str())>(priority.label())</option>
                    }
                </select>
                <select data-bulk="kind" aria-label="Set the type of the selected work items">
                    <option value="">"Type..."</option>
                    for kind in TaskKind::ALL {
                        <option value=(kind.as_str())>(kind.label())</option>
                    }
                </select>
                if !space.labels.is_empty() {
                    <select data-bulk="label" aria-label="Add a label to the selected work items, or take one off">
                        <option value="">"Labels..."</option>
                        <optgroup label="Add">
                            for label in &space.labels {
                                <option value=(format!("+{}", label.id))>(&label.name)</option>
                            }
                        </optgroup>
                        <optgroup label="Take off">
                            for label in &space.labels {
                                <option value=(format!("-{}", label.id))>(&label.name)</option>
                            }
                        </optgroup>
                    </select>
                }
                <label class="bulk-due">
                    "Due"
                    <input type="date" min="2000-01-01" max="2100-12-31" data-bulk="due" aria-label="Set the due date of the selected work items">
                </label>
                <button class="btn" type="button" data-bulk="no-due" title="Take the due date off the selected work items">"No due date"</button>
                <button class="btn" type="button" data-bulk="archive">"Archive"</button>
                <span class="grow"></span>
                <button class="btn" type="button" data-bulk="clear">"Clear"</button>
            </div>
            if space.tasks.is_empty() {
                <div class="empty">
                    icon(data: iconify_icon!("lucide:list"), size: 28)
                    <p>"No work items match."</p>
                </div>
            }
            if sort.is_empty() {
                for lane in &space.lanes {
                    let tasks: Vec<&Task> = space.tasks.iter().filter(|task| task.lane_id == lane.id).collect();
                    <section class="list-group">
                        <h2>
                            lane_icon(kind: lane.kind)
                            (&lane.name)
                            <span class="count">(tasks.len())</span>
                        </h2>
                        for task in tasks {
                            list_row(data: data, space: space, task: task, lane: None)
                        }
                    </section>
                }
            } else if !space.tasks.is_empty() {
                <section class="list-group">
                    <h2>
                        (heading)
                        <span class="count">(sorted.len())</span>
                    </h2>
                    for task in sorted {
                        list_row(data: data, space: space, task: task, lane: space.lanes.iter().find(|lane| lane.id == task.lane_id))
                    }
                </section>
            }
            if space.hidden_done > 0 {
                <a
                    class="lane-note"
                    href=(space_url(&space.project, Screen::List, &data.selection.with_older(true)))
                    data-topcoat-link="intent"
                >
                    (space.hidden_done) " older done items hidden · show all"
                </a>
            }
        </div>
    }
    .boxed())
}

/// What changed lately, newest first, day by day: on one board, or on every board.
#[component]
pub async fn activity(cx: &Cx, data: &Data) -> Result<impl View> {
    let everywhere = data.space.is_none();
    let mut days: Vec<(String, Vec<&Activity>)> = Vec::new();
    for item in &data.activity {
        let day = format::day_label(item.change.at);
        match days.last_mut() {
            Some((last, items)) if *last == day => items.push(item),
            _ => days.push((day, vec![item])),
        }
    }
    // The page for every board can be narrowed to one team and to one person.
    let only = data.listed_team.as_str();
    let narrowed = !only.is_empty() || data.by.is_some();
    let address = |team: &str, by: Option<i64>| {
        let mut pairs = Vec::new();
        if !team.is_empty() {
            pairs.push(format!("team={team}"));
        }
        if let Some(by) = by {
            pairs.push(format!("assignee={by}"));
        }
        if pairs.is_empty() { "/activity".to_owned() } else { format!("/activity?{}", pairs.join("&")) }
    };
    Ok(view! {
        <div class="list activity">
            if everywhere && (data.teams.len() > 1 || data.people.len() > 1) {
                <div class="list-tools">
                    if data.teams.len() > 1 {
                        <div class="segs" role="group" aria-label="Show the changes of one team">
                            <a class=(class!("seg", "on" if only.is_empty())) href=(address("", data.by)) data-topcoat-link="intent">"All teams"</a>
                            for team in &data.teams {
                                <a
                                    class=(class!("seg", "on" if only == team.slug))
                                    href=(address(&team.slug, data.by))
                                    data-topcoat-link="intent"
                                >
                                    (&team.name)
                                </a>
                            }
                        </div>
                    }
                    if data.teams.len() > 1 {
                        <span class="grow"></span>
                    }
                    <select class="go" data-go="" aria-label="Show the changes one person made">
                        <option value=(address(only, None)) selected=(data.by.is_none())>"Everyone"</option>
                        for user in &data.people {
                            <option value=(address(only, Some(user.id))) selected=(data.by == Some(user.id))>(&user.name)</option>
                        }
                    </select>
                </div>
            }
            if data.activity.is_empty() {
                <div class="empty">
                    icon(data: iconify_icon!("lucide:activity"), size: 28)
                    if narrowed {
                        <p>"Nothing matches."</p>
                        <p class="muted">"No changes by this person or on this team yet."</p>
                    } else {
                        <p>"Nothing has happened here yet."</p>
                        <p class="muted">"Changes to work items show up here as they are made."</p>
                    }
                </div>
            }
            for (day, items) in &days {
                <section class="list-group">
                    <h2>
                        (day)
                        <span class="count">(items.len())</span>
                    </h2>
                    for item in items {
                        if let Some(project) = data.projects.iter().find(|project| project.id == item.project_id) {
                            if item.gone {
                                // A work item that was deleted for good has no page to open.
                                <div class="mention-row gone">
                                    activity_line(data: data, item: item, project: project, everywhere: everywhere)
                                </div>
                            } else {
                                <a class="mention-row" href=(format!("{}?task={}", project.url(), item.key)) data-topcoat-link="intent">
                                    activity_line(data: data, item: item, project: project, everywhere: everywhere)
                                </a>
                            }
                        }
                    }
                </section>
            }
            if data.activity.len() >= 200 {
                <p class="muted lane-note">"Showing the latest 200 changes. Each work item keeps its full history."</p>
            }
        </div>
    }
    .boxed())
}

#[component]
async fn activity_line(cx: &Cx, data: &Data, item: &Activity, project: &Project, everywhere: bool) -> Result<impl View> {
    let change = &item.change;
    let author = data.user(change.user_id);
    let comment = change.field == "comment";
    let name = author
        .map(|user| user.name.as_str())
        .or(change.from.as_deref().filter(|_| comment))
        .unwrap_or("Someone");
    let mut excerpt = crate::markdown::plain(change.to.as_deref().unwrap_or(""));
    if excerpt.chars().count() > 160 {
        excerpt = excerpt.chars().take(160).collect::<String>() + "...";
    }
    Ok(view! {
        avatar(user: author)
        <span class="mention-body">
            <span class="mention-head">
                <strong>(name)</strong>
                if change.agent {
                    " "
                    <span class="chip agent" title="Made by an AI agent using this member's token">
                        icon(data: iconify_icon!("lucide:bot"))
                        "agent"
                    </span>
                }
                " "
                (super::panel::describe_as(change, &item.key))
                <span class="muted">" · " time(unix: change.at)</span>
            </span>
            <span class="mention-what">
                <span class="row-id">(&item.key)</span>
                <span class="mention-title">(&item.title)</span>
                if everywhere {
                    <span class="muted">(&project.name)</span>
                }
            </span>
            if comment && !excerpt.is_empty() {
                <span class="mention-text">(excerpt)</span>
            }
        </span>
    })
}

/// Archived work items, newest first, each with a way back or out.
#[component]
pub async fn archive(cx: &Cx, data: &Data, space: &Space) -> Result<impl View> {
    Ok(view! {
        <div class="list">
            if space.tasks.is_empty() {
                <div class="empty">
                    icon(data: iconify_icon!("lucide:archive"), size: 28)
                    <p>"Nothing is archived."</p>
                    <p class="muted">"Archiving takes a work item off the board and keeps its history."</p>
                </div>
            }
            for task in &space.tasks {
                let id = task.id;
                <div class="archive-row">
                    row(task: task, href: space_url(&space.project, Screen::Archive, &data.selection.with_task(&task.key())), labels: &space.labels, assignee: data.user(task.assignee_id), person: true, done: true, selected: data.selection.task == task.key())
                    // When it was archived and the two ways on stay together, also where
                    // the row is too narrow for them beside the title.
                    <span class="archive-acts">
                        if let Some(at) = task.archived_at {
                            <span class="muted archived-at">"Archived " time(unix: at)</span>
                        }
                        <button
                            class="btn"
                            type="button"
                            @click=$(async |_e| {
                                set_task_archived(id, false).await;
                            })
                        >
                            "Restore"
                        </button>
                        <button
                            class="btn danger"
                            type="button"
                            data-step="Delete for good"
                            data-confirm=(format!("Delete {} for good, with its history? This cannot be undone.", task.key()))
                            @click=$(async |_e| {
                                remove_task(id).await;
                            })
                        >
                            "Delete for good"
                        </button>
                    </span>
                </div>
            }
        </div>
    }
    .boxed())
}

/// Work assigned to the signed-in member in every space, most pressing first.
#[component]
pub async fn home(cx: &Cx, data: &Data) -> Result<impl View> {
    let overdue: Vec<&Assigned> = data
        .assigned
        .iter()
        .filter(|item| item.task.due.as_deref().is_some_and(|due| format::urgency(due) == format::Urgency::Overdue))
        .collect();
    let this_week: Vec<&Assigned> = data
        .assigned
        .iter()
        .filter(|item| item.task.due.as_deref().is_some_and(format::due_this_week))
        .collect();
    let rest: Vec<&Assigned> = data
        .assigned
        .iter()
        .filter(|item| {
            !item.task.due.as_deref().is_some_and(|due| {
                format::urgency(due) == format::Urgency::Overdue || format::due_this_week(due)
            })
        })
        .collect();

    Ok(view! {
        <div class="list">
            if data.assigned.is_empty() {
                <div class="empty">
                    icon(data: iconify_icon!("lucide:circle-check-big"), size: 28)
                    <p>"Nothing is assigned to you."</p>
                    <p class="muted">"Open a work item and pick yourself as the assignee to see it here. Follow one to see what others change on it."</p>
                </div>
            }
            if !data.mentions.is_empty() {
                <section class="list-group mentions">
                    <h2>
                        "Mentions and comments on your work"
                        <span class="count">(data.mentions.len())</span>
                        <span class="muted">"last 30 days"</span>
                    </h2>
                    for mention in &data.mentions {
                        if let Some(project) = data.projects.iter().find(|project| project.id == mention.task.project_id) {
                            mention_row(data: data, mention: mention, href: task_url(project, &mention.task))
                        }
                    }
                </section>
            }
            if !data.followed.is_empty() {
                <section class="list-group followed">
                    <h2>
                        "On work you follow"
                        <span class="count">(data.followed.len())</span>
                        <span class="muted">"last 14 days"</span>
                    </h2>
                    for item in &data.followed {
                        if let Some(project) = data.projects.iter().find(|project| project.id == item.project_id) {
                            <a class="follow-card" href=(format!("{}?task={}", project.url(), item.key)) data-topcoat-link="intent">
                                <span class="mention-what">
                                    <span class="row-id">(&item.key)</span>
                                    <span class="mention-title">(&item.title)</span>
                                    <span class="muted">(&project.name)</span>
                                </span>
                                for change in &item.changes {
                                    let author = data.user(change.user_id);
                                    <span class="follow-line">
                                        avatar(user: author)
                                        <span>
                                            <strong>(author.map_or("Someone", |user| user.name.as_str()))</strong>
                                            if change.agent {
                                                " "
                                                <span class="chip agent" title="Made by an AI agent using this member's token">
                        icon(data: iconify_icon!("lucide:bot"))
                        "agent"
                    </span>
                                            }
                                            " "
                                            (super::panel::describe_as(change, "it"))
                                            <span class="muted">" · " time(unix: change.at)</span>
                                        </span>
                                    </span>
                                }
                                if item.more > 0 {
                                    <span class="muted follow-more">
                                        "and " (super::workspace::count(item.more, "earlier change", "earlier changes"))
                                    </span>
                                }
                            </a>
                        }
                    }
                </section>
            }
            for (title, items) in [("Overdue", overdue), ("Due this week", this_week), ("Everything else", rest)] {
                if !items.is_empty() {
                    <section class="list-group">
                        <h2>
                            (title)
                            <span class="count">(items.len())</span>
                        </h2>
                        for item in items {
                            <div class="home-row">
                                <a class="home-space" href=(item.project.url()) data-topcoat-link="intent" title=(format!("Open the board {}", item.project.name))>
                                    board_icon(name: &item.project.icon)
                                    <span>(&item.project.name)</span>
                                </a>
                                row(task: &item.task, href: task_url(&item.project, &item.task), labels: &item.labels, assignee: None, person: false, done: false, selected: false, blocked: data.held.contains(&item.task.id))
                                if let Some(lane) = &item.lane {
                                    <span class="home-lane">
                                        lane_icon(kind: lane.kind)
                                        (&lane.name)
                                    </span>
                                }
                            </div>
                        }
                    </section>
                }
            }
        </div>
    }
    .boxed())
}

/// A comment someone left for the member: who, on what, and how it starts.
#[component]
async fn mention_row(cx: &Cx, data: &Data, mention: &Mention, href: String) -> Result<impl View> {
    let change = &mention.change;
    let author = data.user(change.user_id);
    let name = author.map(|user| user.name.as_str()).or(change.from.as_deref()).unwrap_or("Someone");
    let text = change.to.as_deref().unwrap_or("");
    let mut excerpt = crate::markdown::plain(text);
    if excerpt.chars().count() > 180 {
        excerpt = excerpt.chars().take(180).collect::<String>() + "...";
    }
    Ok(view! {
        <a class="mention-row" href=(href) data-topcoat-link="intent">
            avatar(user: author)
            <span class="mention-body">
                <span class="mention-head">
                    <strong>(name)</strong>
                    if change.agent {
                        <span class="chip agent" title="Made by an AI agent using this member's token">
                        icon(data: iconify_icon!("lucide:bot"))
                        "agent"
                    </span>
                    }
                    if mention.named { " mentioned you on " } else { " commented on " }
                    <span class="row-id">(mention.task.key())</span>
                    " "
                    <span class="mention-title">(&mention.task.title)</span>
                    <span class="muted">" · " time(unix: change.at)</span>
                </span>
                <span class="mention-text">(excerpt)</span>
            </span>
        </a>
    })
}

/// One number of the summary at the top of the overview. It is a link that lists the
/// work behind the number.
#[component]
async fn tile(cx: &Cx, label: &'static str, value: i64, tone: &'static str, on: bool, team: &str) -> Result<impl View> {
    let scope = if team.is_empty() { String::new() } else { format!("&team={team}") };
    Ok(view! {
        <a
            class=(class!("tile", tone, "zero" if value == 0, "on" if on))
            href=(format!("/?show={tone}{scope}"))
            data-topcoat-link="intent"
            title=(format!("List what is {}", label.to_lowercase()))
            aria-current=(on.then_some("true"))
        >
            <b>(value)</b>
            <span>(label)</span>
        </a>
    })
}

/// How a board's work splits across the four kinds of lane, as one bar.
#[component]
pub async fn stat_bar(cx: &Cx, stats: BoardStats) -> Result<impl View> {
    let total = stats.backlog + stats.todo + stats.doing + stats.done;
    let parts = [
        ("backlog", stats.backlog),
        ("todo", stats.todo),
        ("doing", stats.doing),
        ("done", stats.done),
    ];
    Ok(view! {
        <span class="stat-bar" aria-hidden="true">
            if total > 0 {
                for (kind, count) in parts {
                    if count > 0 {
                        <i class=(kind) style=(format!("flex-grow: {count}"))></i>
                    }
                }
            }
        </span>
    })
}

/// Every board the member can open, team by team, with how its work stands.
#[component]
pub async fn overview(cx: &Cx, data: &Data) -> Result<impl View> {
    // One team can be picked. Then the numbers, the list, and the boards are that team's.
    let only = data.listed_team.as_str();
    let picked = data.teams.iter().find(|team| team.slug == only);
    let mut all = BoardStats::default();
    for (project_id, stats) in &data.stats {
        let counts = picked.is_none_or(|team| data.boards_of(team.id).any(|project| project.id == *project_id));
        if counts {
            all.backlog += stats.backlog;
            all.todo += stats.todo;
            all.doing += stats.doing;
            all.done += stats.done;
            all.overdue += stats.overdue;
        }
    }

    // The work behind one of the numbers, grouped by who has it. People come in name
    // order, and work nobody has comes last.
    let show = LaneKind::parse(&data.selection.show);
    let heading = show.map_or("Overdue", LaneKind::label);
    let total = match show {
        Some(LaneKind::Doing) => all.doing,
        Some(LaneKind::Todo) => all.todo,
        Some(LaneKind::Done) => all.done,
        Some(LaneKind::Backlog) => all.backlog,
        None => all.overdue,
    };
    let word = show.map_or("overdue", |kind| kind.as_str());
    let quiet = data.selection.show.is_empty() && data.listed.is_empty();
    // Work that is each person's own is under everyone whose part is still open, and
    // under a heading of its own once everyone has done theirs.
    let mut groups: Vec<(Option<&User>, Vec<&Assigned>)> = Vec::new();
    let mut settled: Vec<&Assigned> = Vec::new();
    for item in &data.listed {
        let people: Vec<Option<&User>> = if item.task.shared() {
            item.task.parts.iter().filter(|part| part.done_at.is_none()).filter_map(|part| data.user(Some(part.user_id))).map(Some).collect()
        } else {
            vec![data.user(item.task.assignee_id)]
        };
        if people.is_empty() {
            settled.push(item);
        }
        for person in people {
            match groups.iter_mut().find(|(known, _)| known.map(|user| user.id) == person.map(|user| user.id)) {
                Some((_, items)) => items.push(item),
                None => groups.push((person, vec![item])),
            }
        }
    }
    groups.sort_by_key(|(person, _)| (person.is_none(), person.map(|user| user.name.to_lowercase())));
    // Each heading with its work: a person, nobody, or everyone having done their part.
    let mut sections: Vec<(Option<&User>, &str, Vec<&Assigned>)> =
        groups.into_iter().map(|(person, items)| (person, person.map_or("Unassigned", |user| user.name.as_str()), items)).collect();
    if !settled.is_empty() {
        sections.push((None, "Everyone has done their part", settled));
    }

    Ok(view! {
        <div class="overview">
            if data.teams.is_empty() {
                <div class="empty">
                    icon(data: iconify_icon!("lucide:users"), size: 28)
                    <p>"You are not on a team yet."</p>
                    <p class="muted">"Create a team, or ask a teammate for their team's invite link."</p>
                    <a class="btn btn-primary" href="/teams/new">"New team"</a>
                </div>
            } else {
                if data.teams.len() > 1 {
                    <div class="list-tools team-pick">
                        <div class="segs" role="group" aria-label="Show one team">
                            <a class=(class!("seg", "on" if only.is_empty())) href=(format!("/?show={word}")) data-topcoat-link="intent">"All teams"</a>
                            for team in &data.teams {
                                <a
                                    class=(class!("seg", "on" if only == team.slug))
                                    href=(format!("/?show={word}&team={}", team.slug))
                                    data-topcoat-link="intent"
                                >
                                    (&team.name)
                                </a>
                            }
                        </div>
                    </div>
                }
                <section class="tiles" aria-label=(picked.map_or_else(|| "Across all your boards".to_owned(), |team| format!("Across the boards of {}", team.name)))>
                    tile(label: "In progress", value: all.doing, tone: "doing", on: show == Some(LaneKind::Doing), team: only)
                    tile(label: "To do", value: all.todo, tone: "todo", on: show == Some(LaneKind::Todo), team: only)
                    tile(label: "Backlog", value: all.backlog, tone: "backlog", on: show == Some(LaneKind::Backlog), team: only)
                    tile(label: "Done", value: all.done, tone: "done", on: show == Some(LaneKind::Done), team: only)
                    tile(label: "Overdue", value: all.overdue, tone: "overdue", on: show.is_none() && all.overdue > 0, team: only)
                </section>
                // Nothing overdue is nothing to show: the page opens on the boards.
                if !quiet {
                <details class="attention" id="work" open="">
                    <summary>
                        <strong>(heading)</strong>
                        <span class="count">(total)</span>
                        <span class="muted">"by person"</span>
                        icon(data: iconify_icon!("lucide:chevron-down"))
                    </summary>
                    if total > (data.listed.len() as i64) {
                        <p class="summary-limit">
                            "Showing " (data.listed.len()) " of " (total) ". "
                            <a href=(format!("/?show={word}&team={only}&older=true")) data-topcoat-link="intent">"Show all"</a>
                        </p>
                    }
                    if data.listed.is_empty() {
                        <p class="muted attention-empty">
                            if show.is_none() { "Nothing is overdue." } else { "Nothing here right now." }
                        </p>
                    }
                    for (person, name, items) in &sections {
                        <div class="person-group">
                            <h3>
                                if person.is_none() && *name != "Unassigned" {
                                    <span class="avatar avatar-many">icon(data: iconify_icon!("lucide:users"))</span>
                                } else {
                                    avatar(user: *person)
                                }
                                (*name)
                                <span class="count">(items.len())</span>
                            </h3>
                            for item in items.iter() {
                                <div class="home-row">
                                    <a class="home-space" href=(item.project.url()) data-topcoat-link="intent" title=(format!("Open the board {}", item.project.name))>
                                        board_icon(name: &item.project.icon)
                                        <span>(&item.project.name)</span>
                                    </a>
                                    row(task: &item.task, href: task_url(&item.project, &item.task), labels: &item.labels, assignee: None, person: false, done: show == Some(LaneKind::Done), selected: false, blocked: data.held.contains(&item.task.id))
                                </div>
                            }
                        </div>
                    }
                </details>
                }
            }
            for team in data.teams.iter().filter(|team| picked.is_none_or(|picked| picked.id == team.id)) {
                let sum = data.boards_of(team.id).map(|project| data.stats_of(project.id)).fold(
                    BoardStats::default(),
                    |sum, stats| BoardStats {
                        backlog: sum.backlog + stats.backlog,
                        todo: sum.todo + stats.todo,
                        doing: sum.doing + stats.doing,
                        done: sum.done + stats.done,
                        overdue: sum.overdue + stats.overdue,
                    },
                );
                let boards = data.boards_of(team.id).count();
                <section class="team-block">
                    <header>
                        <h2><a href=(team.url())>(&team.name)</a></h2>
                        <span class="count">
                            (boards) if boards == 1 { " board" } else { " boards" }
                            " · " (sum.backlog + sum.todo + sum.doing) " open"
                            if sum.overdue > 0 {
                                " · " (sum.overdue) " overdue"
                            }
                        </span>
                        if data.flagged_of(team.id) > 0 {
                            <a
                                class="chip attention-link"
                                href=(format!("/work?team={}", team.slug))
                                data-topcoat-link="intent"
                                title="Open work that is overdue, has nobody on it, has gone quiet, has been blocked for long, is pressing with no date, or has been parked too long"
                            >
                                (data.flagged_of(team.id))
                                if data.flagged_of(team.id) == 1 { " needs attention" } else { " need attention" }
                            </a>
                        }
                        <span class="team-acts">
                            <a class="btn" href=(team.url())>
                                icon(data: iconify_icon!("lucide:users"))
                                if data.is_admin(team.id) { "Manage team" } else { "Members" }
                            </a>
                            <a class="btn" href=(format!("/new?team={}", team.slug))>
                                icon(data: iconify_icon!("lucide:plus"))
                                "New board"
                            </a>
                        </span>
                    </header>
                    <div class="board-grid">
                        for project in data.boards_of(team.id) {
                            let stats = data.stats_of(project.id);
                            let open = stats.backlog + stats.todo + stats.doing;
                            let color = project.theme.colors.first().map_or("#6366F1", String::as_str);
                            <a
                                class="board-card"
                                href=(project.url())
                                data-topcoat-link="intent"
                                style=(format!("--board: {color}"))
                            >
                                <span class="board-card-head">
                                    board_icon(name: &project.icon)
                                    <strong>(&project.name)</strong>
                                    <span class="count">(&project.key)</span>
                                </span>
                                stat_bar(stats: stats)
                                <span class="board-card-stats">
                                    <span><b>(stats.doing)</b>" in progress"</span>
                                    <span><b>(stats.todo)</b>" to do"</span>
                                    <span><b>(stats.backlog)</b>" backlog"</span>
                                    <span><b>(stats.done)</b>" done"</span>
                                </span>
                                <span class="board-card-foot">
                                    if stats.overdue > 0 {
                                        <span class="chip due due-overdue">
                                            icon(data: iconify_icon!("lucide:calendar"))
                                            (stats.overdue) " overdue"
                                        </span>
                                    } else if open == 0 {
                                        <span class="muted">"Nothing open"</span>
                                    } else {
                                        <span class="muted">(open) " open"</span>
                                    }
                                </span>
                            </a>
                        }
                        if boards == 0 {
                            <a class="board-card board-card-new" href=(format!("/new?team={}", team.slug))>
                                icon(data: iconify_icon!("lucide:plus"))
                                "Create this team's first board"
                            </a>
                        }
                    </div>
                </section>
            }
        </div>
    }
    .boxed())
}
