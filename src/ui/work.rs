//! Team work: the open work of the member's teams on every board in one place. It opens
//! on what needs a look, so that nothing is forgotten on a board few people visit.

use topcoat::{
    Result,
    context::Cx,
    icon::{icon, iconify::iconify_icon},
    view::{View, ViewExt, class, component, view},
};

use super::{
    board::row,
    data::{Data, Selection, UNASSIGNED, Work, task_url, words, work_url},
    parts::{avatar, board_icon, lane_icon},
    workspace::{count, filter_chip, filter_choice},
};
use crate::{
    format,
    model::{LaneKind, Priority, Project, Reason, TaskKind, User},
};

/// What a group of open work is headed by.
enum Head<'a> {
    Status(LaneKind),
    Board(&'a Project),
    Person(Option<&'a User>),
    /// Work that each person does for themselves, where everyone has.
    Settled,
}

/// Why a work item is under a reason, in a few words beside its row.
fn why(work: &Work, reason: Reason) -> String {
    let days = |days: i64| if days == 1 { "1 day".to_owned() } else { format!("{days} days") };
    match reason {
        Reason::Overdue => {
            let late = work.item.task.due.as_deref().and_then(format::days_late).unwrap_or(0);
            // Parked work shows here all the same, and says that it is parked.
            match work.item.task.parked.as_ref().filter(|_| !work.reasons.contains(&Reason::Parked)) {
                Some(parked) => format!("{} late, parked {}", days(late), format::parked_until(parked)),
                None => format!("{} late", days(late)),
            }
        }
        Reason::Unowned => match &work.item.lane {
            Some(lane) => format!("{}, nobody on it", lane.name),
            None => "Nobody on it".to_owned(),
        },
        Reason::Quiet => format!("No change for {}", days(work.quiet_days)),
        Reason::Blocked => match &work.blocked_by {
            Some(key) => format!("Blocked by {key} for {}", days(work.blocked_days.unwrap_or(0))),
            None => format!("Blocked for {}", days(work.blocked_days.unwrap_or(0))),
        },
        Reason::Undated => format!("{}, no due date", work.item.task.priority.label()),
        Reason::Parked => {
            let Some(parked) = &work.item.task.parked else {
                return "Parked".to_owned();
            };
            let when = match &parked.until {
                Some(_) => format!("Parked {}", format::parked_until(parked)),
                None => format!("Parked for {}", days(parked.days(crate::store::now()))),
            };
            if parked.note.is_empty() { when } else { format!("{when}: {}", parked.note) }
        }
    }
}

/// What parked work waits for and until when, beside its row.
fn waiting(work: &Work) -> String {
    let Some(parked) = &work.item.task.parked else {
        return String::new();
    };
    let when = match &parked.until {
        Some(until) => format!("Until {}", format::day_in_words(until)),
        None => "No day".to_owned(),
    };
    if parked.note.is_empty() { when } else { format!("{when}: {}", parked.note) }
}

/// One open work item with its board, and why it is listed or where it stands.
#[component]
async fn work_row(
    cx: &Cx,
    data: &Data,
    work: &Work,
    // The reason whose group the row is in.
    #[default] reason: Option<Reason>,
    // Whether to name the board and the person. A group that is one board's or one
    // person's leaves that out.
    board: bool,
    person: bool,
    // Whether to name the lane. A group that is one status names it only where the
    // lane has a name of its own.
    #[default] status: bool,
    // Whether the row is in the list of parked work, which says what it waits for.
    #[default] parked: bool,
) -> Result<impl View> {
    let item = &work.item;
    let why = match reason {
        Some(reason) => Some(why(work, reason)),
        None if parked => Some(waiting(work)),
        None => None,
    };
    // Make the names useful on touch screens and without a mouse.
    let mut owing: Vec<&str> = item
        .task
        .parts
        .iter()
        .filter(|part| part.done_at.is_none())
        .filter_map(|part| data.user(Some(part.user_id)).map(|user| user.name.as_str()))
        .collect();
    owing.sort_by_key(|name| name.to_lowercase());
    let pending = (person && !owing.is_empty()).then(|| {
        if owing.len() > 3 {
            format!("{} and {} more", owing[..2].join(", "), owing.len() - 2)
        } else {
            owing.join(", ")
        }
    });
    let (why, why_tip) = match why {
        Some(why) if reason == Some(Reason::Overdue) && !owing.is_empty() => {
            let short = format!("{why}, {} of {} still to do", owing.len(), item.task.parts.len());
            let tip = format!("{short}: {}", owing.join(", "));
            (Some(short), Some(tip))
        }
        Some(why) => (Some(why.clone()), Some(why)),
        None => (None, None),
    };
    let lane = item.lane.as_ref().filter(|lane| !status || !lane.name.eq_ignore_ascii_case(work.kind.label()));
    Ok(view! {
        <div class=(class!("home-row work-row", "bare" if !board))>
            if board {
                <a
                    class="home-space"
                    href=(item.project.url())
                    data-topcoat-link="intent"
                    title=(format!("Open the board {}", item.project.name))
                >
                    board_icon(name: &item.project.icon)
                    <span>(&item.project.name)</span>
                </a>
            }
            row(
                task: &item.task,
                href: task_url(&item.project, &item.task),
                labels: &item.labels,
                assignee: data.user(item.task.assignee_id),
                person: person,
                pending: pending,
                done: false,
                selected: false,
                blocked: work.blocked_days.is_some(),
            )
            if let Some(why) = &why {
                <span class="why" title=(why_tip)>(why)</span>
            } else {
                <span class=(class!("home-lane", "none" if lane.is_none()))>
                    if let Some(lane) = lane {
                        lane_icon(kind: lane.kind)
                        (&lane.name)
                    }
                </span>
            }
        </div>
    }
    .boxed())
}

/// The menu that narrows the open work by priority, type, due date, and person.
#[component]
async fn work_filters(cx: &Cx, data: &Data) -> Result<impl View> {
    let selection = &data.selection;
    let team = data.listed_team.as_str();
    let group = selection.sort.as_str();
    let to = |selection: Selection| work_url(team, "open", group, &selection);
    Ok(view! {
        <div class="popover filter-pop" id="filter-pop" popover="auto">
            <div class="filter-cols">
                <div class="filter-col">
                    <div class="pop-title">"Priority"</div>
                    for priority in Priority::ALL.iter().rev() {
                        filter_choice(
                            href: to(selection.toggle_priority(priority.as_str())),
                            text: priority.label(),
                            on: words(&selection.priority).any(|word| word == priority.as_str()),
                        )
                    }
                    <div class="pop-title">"Type"</div>
                    for kind in TaskKind::ALL {
                        filter_choice(
                            href: to(selection.toggle_kind(kind.as_str())),
                            kind: Some(kind),
                            text: kind.label(),
                            on: words(&selection.kind).any(|word| word == kind.as_str()),
                        )
                    }
                </div>
                <div class="filter-col">
                    <div class="pop-title">"Due"</div>
                    for (word, text) in [("overdue", "Overdue"), ("week", "Due this week"), ("none", "No due date")] {
                        filter_choice(href: to(selection.toggle_due(word)), text: text, on: selection.due == word)
                    }
                    <div class="pop-title">"Links"</div>
                    filter_choice(href: to(selection.toggle_blocked()), text: "Blocked", on: selection.blocked)
                    <div class="pop-title">"Assignee"</div>
                    filter_choice(
                        href: to(selection.toggle_person(UNASSIGNED)),
                        text: "Unassigned",
                        on: selection.people.contains(&UNASSIGNED),
                    )
                    for user in &data.people {
                        filter_choice(
                            href: to(selection.toggle_person(user.id)),
                            text: &user.name,
                            on: selection.people.contains(&user.id),
                            person: Some(user),
                        )
                    }
                </div>
            </div>
            <p class="pop-hint">"Pick several of a kind to see any of them."</p>
        </div>
    }
    .boxed())
}

/// The Team work screen.
#[component]
pub async fn team_work(cx: &Cx, data: &Data) -> Result<impl View> {
    let team = data.listed_team.as_str();
    let selection = &data.selection;
    let all = selection.show == "open";
    let group = match selection.sort.as_str() {
        "board" => "board",
        "assignee" => "assignee",
        _ => "",
    };
    let plain = Selection::default();
    let several_teams = data.teams.len() > 1;
    // A work item is on one team's board, so the teams' counts add up.
    let flagged_everywhere: usize = data.teams.iter().map(|team| data.flagged_of(team.id)).sum();
    let boards = data.listed_boards();

    // What needs a look, reason by reason. A work item with two reasons is under both.
    let flagged = data.work.iter().filter(|work| !work.reasons.is_empty()).count();
    let reasons: Vec<(Reason, Vec<&Work>)> = Reason::ALL
        .into_iter()
        .map(|reason| {
            let mut items: Vec<&Work> = data.work.iter().filter(|work| work.reasons.contains(&reason)).collect();
            // The longest wait comes first. Overdue work is in that order already.
            match reason {
                Reason::Quiet => items.sort_by_key(|work| std::cmp::Reverse(work.quiet_days)),
                Reason::Blocked => items.sort_by_key(|work| std::cmp::Reverse(work.blocked_days)),
                _ => {}
            }
            (reason, items)
        })
        .filter(|(_, items)| !items.is_empty())
        .collect();

    // Parked work that is not due a look yet. It is listed apart and does not count.
    // Overdue work shows above even when it is parked, so it is not listed again here.
    let mut parked: Vec<&Work> =
        data.work.iter().filter(|work| work.item.task.parked.is_some() && work.reasons.is_empty()).collect();
    // The soonest day to look again comes first, and work with no day last.
    parked.sort_by_key(|work| {
        let until = work.item.task.parked.as_ref().and_then(|parked| parked.until.clone());
        (until.is_none(), until)
    });

    // All open work, with the filters, in groups.
    let shown: Vec<&Work> = data
        .work
        .iter()
        .filter(|work| selection.admits(&work.item.task) && (!selection.blocked || work.blocked_days.is_some()))
        .collect();
    let mut groups: Vec<(Head<'_>, Vec<&Work>)> = Vec::new();
    match group {
        "board" => {
            for project in &data.projects {
                let items: Vec<&Work> = shown.iter().copied().filter(|work| work.item.project.id == project.id).collect();
                if !items.is_empty() {
                    groups.push((Head::Board(project), items));
                }
            }
        }
        "assignee" => {
            // Work nobody has comes first: it is the work most easily forgotten.
            let nobody: Vec<&Work> = shown.iter().copied().filter(|work| work.item.task.unowned()).collect();
            if !nobody.is_empty() {
                groups.push((Head::Person(None), nobody));
            }
            let mut people: Vec<&User> = data.users.iter().collect();
            people.sort_by_key(|user| user.name.to_lowercase());
            for user in people {
                // With a filter on people, only they have a group: work for each person
                // would otherwise bring in everyone else who has it to do.
                if !selection.people.is_empty() && !selection.people.contains(&user.id) {
                    continue;
                }
                // Work that is each person's own is under everyone whose part is still open.
                let items: Vec<&Work> = shown.iter().copied().filter(|work| work.item.task.is_for(user.id)).collect();
                if !items.is_empty() {
                    groups.push((Head::Person(Some(user)), items));
                }
            }
            // Shared work that nobody has left to do, and is not finished yet.
            let settled: Vec<&Work> = shown
                .iter()
                .copied()
                .filter(|work| work.item.task.shared() && work.item.task.parts_done() == work.item.task.parts.len())
                .collect();
            if !settled.is_empty() {
                groups.push((Head::Settled, settled));
            }
        }
        _ => {
            for kind in [LaneKind::Doing, LaneKind::Todo, LaneKind::Backlog] {
                let items: Vec<&Work> = shown.iter().copied().filter(|work| work.kind == kind).collect();
                if !items.is_empty() {
                    groups.push((Head::Status(kind), items));
                }
            }
        }
    }
    let filters = selection.filters();
    let to = |selection: Selection| work_url(team, "open", group, &selection);

    Ok(view! {
        <div class="list work">
            if data.teams.is_empty() {
                <div class="empty">
                    icon(data: iconify_icon!("lucide:users"), size: 28)
                    <p>"You are not on a team yet."</p>
                    <p class="muted">"Create a team, or ask a teammate for their team's invite link."</p>
                    <a class="btn btn-primary" href="/teams/new">"New team"</a>
                </div>
            } else {
                if several_teams {
                    <div class="list-tools team-pick">
                        <div class="segs" role="group" aria-label="Show one team">
                            <a
                                class=(class!("seg", "on" if team.is_empty()))
                                href=(work_url("", &selection.show, group, &plain))
                                data-topcoat-link="intent"
                            >
                                "All teams"
                                <span class=(class!("count", "flag" if flagged_everywhere > 0))>(flagged_everywhere)</span>
                            </a>
                            for other in &data.teams {
                                <a
                                    class=(class!("seg", "on" if team == other.slug))
                                    href=(work_url(&other.slug, &selection.show, group, &plain))
                                    data-topcoat-link="intent"
                                >
                                    (&other.name)
                                    <span class=(class!("count", "flag" if data.flagged_of(other.id) > 0))>
                                        (data.flagged_of(other.id))
                                    </span>
                                </a>
                            }
                        </div>
                    </div>
                }
                <div class="list-tools work-tools">
                    <div class="segs" role="group" aria-label="What to show">
                        <a
                            class=(class!("seg", "on" if !all))
                            href=(work_url(team, "", group, selection))
                            data-topcoat-link="intent"
                            aria-current=((!all).then_some("page"))
                        >
                            "Needs attention"
                            <span class=(class!("count", "flag" if flagged > 0))>(flagged)</span>
                        </a>
                        <a
                            class=(class!("seg", "on" if all))
                            href=(work_url(team, "open", group, selection))
                            data-topcoat-link="intent"
                            aria-current=(all.then_some("page"))
                        >
                            "All open work"
                            <span class="count">(data.work.len())</span>
                        </a>
                    </div>
                    if all && boards > 0 && (!data.work.is_empty() || filters > 0) {
                        // The grouping and the filter go to the next line together.
                        <span class="open-tools">
                        <span class="group-by">
                            <span class="muted tools-label">"Group by"</span>
                            <div class="segs" role="group" aria-label="Group the work">
                                for (word, text) in [("", "Status"), ("board", "Board"), ("assignee", "Person")] {
                                    <a
                                        class=(class!("seg", "on" if group == word))
                                        href=(work_url(team, "open", word, selection))
                                        data-topcoat-link="intent"
                                    >
                                        (text)
                                    </a>
                                }
                            </div>
                        </span>
                        <button
                            class=(class!("btn filter-btn", "on" if filters > 0))
                            type="button"
                            popovertarget="filter-pop"
                            title="Filter the open work"
                        >
                            icon(data: iconify_icon!("lucide:list-filter"))
                            "Filter"
                            if filters > 0 {
                                <span class="count">(filters)</span>
                            }
                        </button>
                        work_filters(data: data)
                        </span>
                    }
                </div>

                if boards == 0 {
                    <div class="empty">
                        icon(data: iconify_icon!("lucide:square-kanban"), size: 28)
                        <p>"No boards here yet."</p>
                        if data.teams.is_empty() {
                            <a class="btn btn-primary" href="/teams/new">"New team"</a>
                        } else {
                            <a class="btn btn-primary" href=(format!("/new?team={team}"))>"New board"</a>
                        }
                    </div>
                } else if !all {
                    if reasons.is_empty() {
                        <div class="empty">
                            icon(data: iconify_icon!("lucide:circle-check-big"), size: 28)
                            <p>"Nothing needs attention."</p>
                            <p class="muted">
                                "Work shows here when it is overdue, has nobody on it, has gone quiet, has been blocked for long, is pressing with no date, or has been parked too long."
                            </p>
                        </div>
                    } else {
                        <nav class="reasons" aria-label="Why work needs attention">
                            for (reason, items) in &reasons {
                                <a class=(class!("reason", reason.as_str())) href=(format!("#{}", reason.as_str()))>
                                    <b>(items.len())</b>
                                    <span>(reason.label())</span>
                                </a>
                            }
                            if !parked.is_empty() {
                                <a class="reason aside" href="#waiting" title="Parked work is not counted as needing attention, unless it is overdue">
                                    <b>(parked.len())</b>
                                    <span>"Parked"</span>
                                </a>
                            }
                        </nav>
                    }
                    for (reason, items) in &reasons {
                        <section class="list-group reason-group" id=(reason.as_str())>
                            <h2>
                                (reason.label())
                                <span class="count">(items.len())</span>
                                <span class="muted rule">(reason.rule())</span>
                            </h2>
                            for work in items {
                                work_row(data: data, work: work, reason: Some(*reason), board: true, person: true)
                            }
                        </section>
                    }
                    if !parked.is_empty() {
                        <section class="list-group reason-group parked-group" id="waiting">
                            <h2>
                                "Parked"
                                <span class="count">(parked.len())</span>
                                <span class="muted rule">
                                    "Work that waits on something outside the team. It is off the list above until its day to look again, unless it becomes overdue."
                                </span>
                            </h2>
                            for work in &parked {
                                work_row(data: data, work: work, board: true, person: true, parked: true)
                            }
                        </section>
                    }
                } else {
                    if filters > 0 {
                        <div class="filters work-filters">
                            for user in data.users.iter().filter(|user| selection.people.contains(&user.id)) {
                                filter_chip(href: to(selection.toggle_person(user.id)), text: &user.name, dot: None, person: Some(user))
                            }
                            if selection.people.contains(&UNASSIGNED) {
                                filter_chip(href: to(selection.toggle_person(UNASSIGNED)), text: "Unassigned", dot: None, person: None)
                            }
                            for priority in words(&selection.priority).filter_map(Priority::parse) {
                                filter_chip(href: to(selection.toggle_priority(priority.as_str())), text: priority.label(), dot: None, person: None)
                            }
                            for kind in words(&selection.kind).filter_map(TaskKind::parse) {
                                filter_chip(href: to(selection.toggle_kind(kind.as_str())), text: kind.label(), dot: None, person: None)
                            }
                            if !selection.due.is_empty() {
                                filter_chip(
                                    href: to(selection.toggle_due(&selection.due)),
                                    text: match selection.due.as_str() {
                                        "overdue" => "Overdue",
                                        "week" => "Due this week",
                                        _ => "No due date",
                                    },
                                    dot: None,
                                    person: None,
                                )
                            }
                            if selection.blocked {
                                filter_chip(href: to(selection.toggle_blocked()), text: "Blocked", dot: None, person: None)
                            }
                            if filters > 1 {
                                <a class="chip filter clear" href=(to(plain.clone())) data-topcoat-link="intent">"Clear all"</a>
                            }
                            <span class="muted">(count(shown.len(), "work item", "work items"))</span>
                        </div>
                    }
                    if groups.is_empty() {
                        <div class="empty">
                            icon(data: iconify_icon!("lucide:circle-check-big"), size: 28)
                            if filters > 0 {
                                <p>"No open work matches these filters."</p>
                            } else {
                                <p>"No open work here."</p>
                            }
                        </div>
                    }
                    for (head, items) in &groups {
                        <section class="list-group">
                            <h2>
                                match head {
                                    Head::Status(kind) => <span class="group-head">
                                        lane_icon(kind: *kind)
                                        (kind.label())
                                    </span>,
                                    Head::Board(project) => <a class="group-head" href=(project.url()) data-topcoat-link="intent">
                                        board_icon(name: &project.icon)
                                        (&project.name)
                                    </a>,
                                    Head::Person(person) => <span class="group-head">
                                        avatar(user: *person)
                                        (person.map_or("Unassigned", |user| user.name.as_str()))
                                    </span>,
                                    Head::Settled => <span class="group-head">
                                        icon(data: iconify_icon!("lucide:users"))
                                        "Everyone has done their part"
                                    </span>,
                                }
                                <span class="count">(items.len())</span>
                            </h2>
                            for work in items {
                                work_row(
                                    data: data,
                                    work: work,
                                    board: !matches!(head, Head::Board(_)),
                                    person: !matches!(head, Head::Person(_)),
                                    status: matches!(head, Head::Status(_)),
                                )
                            }
                        </section>
                    }
                }
            }
        </div>
    }
    .boxed())
}
