//! The whole signed-in screen: sidebar, frame, task panel, and search.
//!
//! It is one live shard. The server renders it again whenever the store reports a change
//! that concerns it, so everyone looking at a space sees the same board.

use tokio::sync::broadcast::error::RecvError;
use topcoat::{
    Result,
    context::Cx,
    icon::{icon, iconify::iconify_icon},
    router::{error::not_found, query_params},
    runtime::{Event, connected, shard, signal},
    view::{Child, View, ViewExt, class, component, emit, live, view},
};

use super::{
    actions::{remove_view, save_view},
    board, data,
    data::{Data, Screen, Selection, Space, UNASSIGNED, ids, space_url, task_url, words},
    panel::panel,
    parts::{avatar, board_icon, kind_icon},
    sidebar::{board_popover, sidebar, theme_popover},
    work,
};
use crate::{
    auth::{Web, require_user, store},
    model::{Priority, TaskKind, Theme, User},
    store::StoreError,
};

#[topcoat::runtime::record]
#[query_params]
#[derive(Clone, Default)]
pub struct SpaceQuery {
    task: Option<String>,
    label: Option<String>,
    assignee: Option<String>,
    priority: Option<String>,
    kind: Option<String>,
    due: Option<String>,
    blocked: Option<bool>,
    parked: Option<bool>,
    for_each_person: Option<bool>,
    older: Option<bool>,
    show: Option<String>,
    sort: Option<String>,
    /// On the overview: the team whose work to list.
    team: Option<String>,
}

/// Renders a screen of the board at `/t/{team}/{board}`, reading the selection from the
/// query.
pub async fn space_screen(cx: &Cx, screen: Screen, team: &str, board: &str) -> Result<impl View> {
    let me = require_user(cx).await?;
    // Answer a board that is missing, or on a team the member is not on, with a 404
    // before any markup goes out.
    let store = store(cx);
    let Ok(project) = store.project_by_slug(team, board) else {
        // A team that was renamed still answers at its old address.
        let rest = match screen {
            Screen::List => format!("/{board}/list"),
            Screen::Archive => format!("/{board}/archive"),
            _ => format!("/{board}"),
        };
        return Err(crate::app::t::moved(cx, team, &rest).unwrap_or_else(|| not_found().into()));
    };
    if !store.can_access(me.id, project.id).web()? {
        return Err(not_found().into());
    }
    let query = query_params::<SpaceQuery>(cx).cloned().unwrap_or_default();
    if let Some(task) = query.task.as_deref().filter(|key| !key.is_empty())
        && let Ok(found) = store.task_by_key(task)
        && found.project_id != project.id
        && store.can_access(me.id, found.project_id).web()?
    {
        let home = store.project(found.project_id).web()?;
        return Err(topcoat::router::error::redirect(task_url(&home, &found)).into());
    }
    Ok(view! {
        workspace(view: screen.as_str().to_owned(), team: team.to_owned(), board: board.to_owned(), query: query)
    })
}

/// The overview, Team work, My work or activity across boards.
pub async fn plain_screen(cx: &Cx, screen: Screen) -> Result<impl View> {
    require_user(cx).await?;
    let query = query_params::<SpaceQuery>(cx).cloned().unwrap_or_default();
    Ok(view! {
        workspace(
            view: screen.as_str().to_owned(),
            team: query.team.clone().unwrap_or_default(),
            board: String::new(),
            query: query,
        )
    })
}

/// What the frame around a page beside the boards needs: the member's teams and boards
/// for the sidebar.
pub async fn page_data(cx: &Cx) -> Result<Data> {
    let me = require_user(cx).await?;
    data::load(store(cx), me, Screen::Page, "", "", &Selection::default()).web()
}

impl SpaceQuery {
    /// Keep the same filter rules on the initial page and subsequent live renders.
    fn selection(self, screen: Screen) -> Selection {
        let board = matches!(screen, Screen::Board | Screen::List | Screen::Archive | Screen::Activity);
        let filters = board || screen == Screen::Team;
        let text = |value: Option<String>| value.filter(|_| filters).unwrap_or_default();
        let due = text(self.due);
        let sort = text(self.sort);
        Selection {
            task: self.task.filter(|_| board).unwrap_or_default(),
            labels: ids(self.label.filter(|_| board).as_deref().unwrap_or_default()),
            people: ids(self.assignee.as_deref().unwrap_or_default()),
            priority: words(&text(self.priority)).filter(|word| Priority::parse(word).is_some()).collect::<Vec<_>>().join(","),
            kind: words(&text(self.kind)).filter(|word| TaskKind::parse(word).is_some()).collect::<Vec<_>>().join(","),
            due: if matches!(due.as_str(), "overdue" | "week" | "none") { due } else { String::new() },
            blocked: filters && self.blocked.unwrap_or(false),
            parked: self.parked.filter(|_| board),
            for_each_person: self.for_each_person.filter(|_| board),
            older: (board || screen == Screen::Overview) && self.older.unwrap_or(false),
            show: self.show.filter(|_| !board).unwrap_or_default(),
            sort: if matches!(sort.as_str(), "priority" | "due" | "assignee" | "updated" | "board") { sort } else { String::new() },
        }
    }
}

#[shard]
async fn workspace(cx: &Cx, view: String, team: String, board: String, query: SpaceQuery) -> Result<impl View> {
    let me = require_user(cx).await?.clone();
    let screen = Screen::parse(&view);
    let selection = query.selection(screen);

    Ok(live! {
        let store = store(cx);
        let mut notices = store.subscribe();
        loop {
            let data = match data::load(store, &me, screen, &team, &board, &selection) {
                Ok(data) => data,
                // The board was deleted, or the member taken off its team, while the page
                // was open. Say so instead of leaving a board that no longer answers.
                Err(StoreError::NotFound(_)) if connected(cx) => {
                    data::load(store, &me, Screen::Gone, "", "", &Selection::default()).web()?
                }
                Err(error) => return Err(error).web(),
            };
            let watched = data.space.as_ref().map(|space| space.project.id);
            let token = emit! {
                shell(data: &data)
            }?;
            if !connected(cx) {
                break Ok(token);
            }
            loop {
                match notices.recv().await {
                    Ok(notice) if watched.is_none_or(|id| notice.concerns(id)) => break,
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => return Ok(token),
                }
            }
        }
    })
}

/// The CSS variables that tint a board.
fn theme_style(theme: &Theme) -> String {
    let first = theme.colors.first().map_or("#6366F1", String::as_str);
    let second = theme.colors.get(1).map_or(first, String::as_str);
    let third = theme.colors.get(2).map_or(second, String::as_str);
    // Keep white button labels legible even when a board uses a very light tint.
    let action = super::parts::for_white_text(first);
    format!(
        "--c1: {first}; --c2: {second}; --c3: {third}; --action: {action}; --tint-level: {}; --grain-level: {}",
        theme.intensity, theme.grain
    )
}

/// The live screens: a board and its views, the overview, My work.
#[component]
async fn shell(cx: &Cx, data: &Data) -> Result<impl View> {
    Ok(view! {
        chrome(
            data: data,
            heading: "",
            match (&data.space, data.screen) {
                (_, Screen::Home) => board::home(data: data),
                (_, Screen::Overview) => board::overview(data: data),
                (_, Screen::Team) => work::team_work(data: data),
                (Some(space), Screen::Board) => board::board(data: data, space: space),
                (Some(space), Screen::List) => board::list(data: data, space: space),
                (Some(space), Screen::Archive) => board::archive(data: data, space: space),
                (Some(_), Screen::Activity) | (_, Screen::Feed) => board::activity(data: data),
                _ => <div class="empty">
                    icon(data: iconify_icon!("lucide:circle-slash"), size: 28)
                    <p>"This board is no longer here."</p>
                    <p class="muted">"It was deleted, or you are no longer on its team."</p>
                    <a class="btn btn-primary" href="/">"All boards"</a>
                </div>,
            }
        )
    }
    .boxed())
}

/// The frame every signed-in page sits in: the sidebar, the top bar, search, and the
/// open work item. `heading` titles a page that is not a board.
#[component]
pub async fn chrome(cx: &Cx, data: &Data, heading: &str, #[default] child: Child<'_>) -> Result<impl View> {
    let collapsed = signal(cx, || false);
    let searching = signal(cx, || false);
    let query = signal(cx, String::new);

    let theme = data.space.as_ref().map_or_else(Theme::default, |space| space.project.theme.clone());
    let style = theme_style(&theme);
    Ok(view! {
        <div
            class="app"
            id="app"
            style=(style)
            data-screen=(data.screen.as_str())
            :data-collapsed=$(collapsed.get())
        >
            <div class="backdrop" aria-hidden="true"></div>
            sidebar(data: data, collapsed: collapsed.clone(), searching: searching.clone())

            <main class="frame">
                <header class="topbar">
                    <button
                        class="icon-btn sidebar-show"
                        aria-controls="sidebar"
                        type="button"
                        title="Show sidebar ( [ )"
                        @click=$(|_e| collapsed.toggle())
                    >
                        icon(data: iconify_icon!("lucide:panel-left"), label: "Show sidebar")
                    </button>
                    if heading.is_empty() {
                        topbar(data: data)
                    } else {
                        <h1 class="page-name">(heading)</h1>
                    }
                </header>
                if let Some(missing) = &data.missing {
                    <p class="notice" role="status">
                        icon(data: iconify_icon!("lucide:info"))
                        <span>(&missing.text)</span>
                        if let Some(href) = &missing.href {
                            <a class="btn" href=(href) data-topcoat-link="intent">"Open it there"</a>
                        }
                        if let Some(space) = &data.space {
                            <a
                                class="icon-btn"
                                href=(space_url(&space.project, data.screen, &data.selection.with_task("")))
                                data-topcoat-link="intent"
                                title="Dismiss"
                            >
                                icon(data: iconify_icon!("lucide:x"), label: "Dismiss")
                            </a>
                        }
                    </p>
                }
                <div class="content">(child)</div>
            </main>

            if let (Some(space), Some(open)) = (&data.space, &data.open) {
                panel(data: data, space: space, open: open)
            }

            <div class="search" :data-open=$(searching.get())>
                <button
                    class="search-scrim"
                    type="button"
                    id="search-close"
                    aria-label="Close search"
                    @click=$(|_e| searching.set(false))
                ></button>
                <div class="search-box" role="dialog" aria-modal="true" aria-label="Search work items">
                    <div class="search-field">
                        icon(data: iconify_icon!("lucide:search"))
                        <input
                            type="search"
                            id="search-input"
                            aria-controls="search-results"
                            aria-label="Search work items"
                            placeholder="Search titles, descriptions, comments, or a key"
                            autocomplete="off"
                            :value=$(query.get())
                            @input=$(|e: Event| query.set(e.target.value))
                        >
                        <kbd>"Esc"</kbd>
                    </div>
                    <div class="search-results" id="search-results">
                        search_results(query: $(query.get()))
                    </div>
                </div>
            </div>
        </div>
    }
    .boxed())
}

/// "1 board", "3 boards".
pub fn count(number: usize, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

/// A filter that is on, shown in the top bar. Clicking it turns the filter off.
#[component]
pub async fn filter_chip(cx: &Cx, href: String, text: &str, dot: Option<&str>, person: Option<&User>) -> Result<impl View> {
    Ok(view! {
        <a class="chip filter" href=(href) data-topcoat-link="intent" title="Clear this filter">
            if let Some(color) = dot {
                <span class="dot" style=(format!("--dot: {color}"))></span>
            }
            if let Some(user) = person {
                avatar(user: Some(user))
            }
            (text)
            icon(data: iconify_icon!("lucide:x"), label: "Clear")
        </a>
    })
}

/// One choice in the filter menu.
#[component]
pub async fn filter_choice(
    cx: &Cx,
    href: String,
    text: &str,
    on: bool,
    #[default] dot: Option<&str>,
    #[default] person: Option<&User>,
    // The type of work the choice stands for, shown by its icon.
    #[default] kind: Option<TaskKind>,
) -> Result<impl View> {
    Ok(view! {
        <a class=(class!("menu-item", "on" if on)) href=(href) data-topcoat-link="intent" aria-current=(on.then_some("true"))>
            if let Some(kind) = kind {
                kind_icon(kind: kind)
            }
            if let Some(color) = dot {
                <span class="dot" style=(format!("--dot: {color}"))></span>
            }
            if let Some(user) = person {
                avatar(user: Some(user))
            }
            <span>(text)</span>
            if on {
                icon(data: iconify_icon!("lucide:check"), label: "On")
            }
        </a>
    })
}

/// The menu that narrows a board by priority, type, due date, assignee, and label. The
/// sidebar offers labels and people too, where there is room for it.
#[component]
async fn filter_popover(cx: &Cx, data: &Data, space: &Space) -> Result<impl View> {
    let project = &space.project;
    let selection = &data.selection;
    let to = |selection: Selection| space_url(project, data.screen, &selection.with_task(""));
    let project_id = project.id;
    // The filters that are on, as a view would keep them, and this screen without any.
    let current = selection.filter_query();
    let filters_now = current.clone();
    let filters_again = current.clone();
    let here = space_url(project, data.screen, &Selection::default());
    let view_name = signal(cx, String::new);
    // Whether the last name for a view was turned down.
    let view_refused = signal(cx, || false);

    Ok(view! {
        <div class="popover filter-pop" id="filter-pop" popover="auto">
            // Balance the fixed groups against the variable number of members and labels.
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
            <div class="pop-title">"Due"</div>
            for (word, text) in [("overdue", "Overdue"), ("week", "Due this week"), ("none", "No due date")] {
                filter_choice(href: to(selection.toggle_due(word)), text: text, on: selection.due == word)
            }
            </div>
            <div class="filter-col">
            <div class="pop-title">"Work"</div>
            filter_choice(href: to(selection.toggle_blocked()), text: "Blocked", on: selection.blocked)
            for (value, text) in [(true, "Parked"), (false, "Not parked")] {
                filter_choice(href: to(selection.toggle_parked(value)), text: text, on: selection.parked == Some(value))
            }
            for (value, text) in [(true, "For each person"), (false, "Not shared")] {
                filter_choice(href: to(selection.toggle_each(value)), text: text, on: selection.for_each_person == Some(value))
            }
            <div class="pop-title">"Assignee"</div>
            filter_choice(
                href: to(selection.toggle_person(data.me.id)),
                text: "Assigned to me",
                on: selection.people.contains(&data.me.id),
                person: Some(&data.me),
            )
            for user in space.members.iter().filter(|user| user.id != data.me.id) {
                filter_choice(
                    href: to(selection.toggle_person(user.id)),
                    text: &user.name,
                    on: selection.people.contains(&user.id),
                    person: Some(user),
                )
            }
            filter_choice(
                href: to(selection.toggle_person(UNASSIGNED)),
                text: "Unassigned",
                on: selection.people.contains(&UNASSIGNED),
            )
            if !space.labels.is_empty() {
                <div class="pop-title">"Label"</div>
                for label in &space.labels {
                    filter_choice(
                        href: to(selection.toggle_label(label.id)),
                        text: &label.name,
                        on: selection.labels.contains(&label.id),
                        dot: Some(label.color.as_str()),
                    )
                }
            }
            </div>
            </div>
            // Filters kept under a name, for everyone on the team.
            <div class="views">
                <div class="pop-title">"Saved views"</div>
                for view in &space.views {
                    let view_id = view.id;
                    <div class="pick-row">
                        <a
                            class=(class!("menu-item", "on" if view.query == current))
                            href=(format!("{here}?{}", view.query))
                            data-topcoat-link="intent"
                            aria-current=((view.query == current).then_some("true"))
                        >
                            <span class="pick-name">(&view.name)</span>
                            if view.query == current {
                                icon(data: iconify_icon!("lucide:check"), label: "On")
                            }
                        </a>
                        <button
                            class="icon-btn"
                            type="button"
                            title="Delete view"
                            data-step="Delete view"
                            data-confirm=(format!("Delete the view \"{}\"? It goes for everyone on the team. No work item changes.", view.name))
                            @click=$(async |_e| {
                                remove_view(view_id).await;
                            })
                        >
                            icon(data: iconify_icon!("lucide:x"), label: "Delete view")
                        </button>
                    </div>
                }
                if selection.filters() > 0 {
                    <div class="view-save">
                        <input
                            type="text"
                            maxlength="40"
                            placeholder="Name these filters"
                            aria-label="Name for a view of these filters"
                            :value=$(view_name.get())
                            @input=$(|e: Event| {
                                view_name.set(e.target.value);
                                view_refused.set(false);
                            })
                            @keydown=$(async |e: Event| {
                                if e.key == "Enter" {
                                    let saved = save_view(project_id, view_name.get(), filters_now.clone()).await;
                                    if saved {
                                        view_name.set("".to_owned());
                                    } else {
                                        view_refused.set(true);
                                    }
                                }
                            })
                        >
                        <button
                            class="btn"
                            type="button"
                            @click=$(async |_e| {
                                let saved = save_view(project_id, view_name.get(), filters_again.clone()).await;
                                if saved {
                                    view_name.set("".to_owned());
                                } else {
                                    view_refused.set(true);
                                }
                            })
                        >
                            "Save view"
                        </button>
                    </div>
                    <p class="form-error" role="alert" :hidden=$(!view_refused.get())>
                        "A view needs a name with a letter or number, and a board keeps at most 30."
                    </p>
                } else if space.views.is_empty() {
                    <p class="pop-hint">"Turn on filters, then save them here under a name for the team."</p>
                }
            </div>
            <p class="pop-hint">"Pick several of a kind to see any of them."</p>
        </div>
    }
    .boxed())
}

/// What the frame's top bar says about the current screen and its filters.
#[component]
async fn topbar(cx: &Cx, data: &Data) -> Result<impl View> {
    Ok(view! {
        if let Some(space) = &data.space {
                let project = &space.project;
                let selection = &data.selection;
                let team = data.teams.iter().find(|team| team.id == project.team_id);
                let to = |selection: Selection| space_url(project, data.screen, &selection);
                let filters = selection.filters();
                <h1>
                    if let Some(team) = team {
                        <a class="muted crumb" href=(team.url()) title="Team, members, and invite link">(&team.name)</a>
                        <span class="muted">"/"</span>
                    }
                    board_icon(name: &project.icon)
                    <span class="board-name" title=(&project.name)>(&project.name)</span>
                    <span class="muted">"/ " (data.screen.title())</span>
                </h1>
                <button class="icon-btn" type="button" popovertarget="theme-pop" title="Theme">
                    icon(data: iconify_icon!("lucide:palette"), label: "Theme")
                </button>
                <button class="icon-btn" type="button" popovertarget="space-pop" title="Board settings">
                    icon(data: iconify_icon!("lucide:ellipsis"), label: "Board settings")
                </button>
                if !matches!(data.screen, Screen::Archive | Screen::Activity) {
                    <button class=(class!("btn filter-btn", "on" if filters > 0)) type="button" popovertarget="filter-pop" title="Filter work items">
                        icon(data: iconify_icon!("lucide:list-filter"))
                        "Filter"
                        if filters > 0 {
                            <span class="count">(filters)</span>
                        }
                    </button>
                    filter_popover(data: data, space: space)
                }
                theme_popover(project: project)
                board_popover(project: project, admin: data.is_admin(project.team_id))
                <div class="filters">
                    for label in space.labels.iter().filter(|label| selection.labels.contains(&label.id)) {
                        filter_chip(href: to(selection.toggle_label(label.id)), text: &label.name, dot: Some(label.color.as_str()), person: None)
                    }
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
                    if let Some(parked) = selection.parked {
                        filter_chip(href: to(selection.toggle_parked(parked)), text: if parked { "Parked" } else { "Not parked" }, dot: None, person: None)
                    }
                    if let Some(each) = selection.for_each_person {
                        filter_chip(href: to(selection.toggle_each(each)), text: if each { "For each person" } else { "Not shared" }, dot: None, person: None)
                    }
                    if selection.blocked {
                        filter_chip(href: to(selection.toggle_blocked()), text: "Blocked", dot: None, person: None)
                    }
                    if selection.older {
                        filter_chip(href: to(selection.with_older(false)), text: "Showing older done items", dot: None, person: None)
                    }
                    if filters > 1 {
                        <a class="chip filter clear" href=(to(selection.unfiltered())) data-topcoat-link="intent">"Clear all"</a>
                    }
                </div>
                <span class="grow"></span>
                <span class="count">(count(space.tasks.len(), "work item", "work items"))</span>
        } else if data.screen == Screen::Overview {
                <h1>"All boards"</h1>
                <span class="grow"></span>
                if !data.teams.is_empty() {
                    <span class="count">
                        (count(data.projects.len(), "board", "boards")) " in " (count(data.teams.len(), "team", "teams"))
                    </span>
                }
        } else if data.screen == Screen::Home {
                <h1>"My work"</h1>
                <span class="grow"></span>
                <span class="count">(data.assigned.len()) " assigned to you"</span>
        } else if data.screen == Screen::Team {
                <h1>"Team work"</h1>
                <span class="grow"></span>
                <span class="count">
                    (match data.listed_boards() {
                        0 => "No boards yet".to_owned(),
                        boards => format!(
                            "{} on {}",
                            count(data.work.len(), "open work item", "open work items"),
                            count(boards, "board", "boards")
                        ),
                    })
                </span>
        } else {
                <h1>(data.screen.title())</h1>
        }
    }
    .boxed())
}

/// Matches for the search box, across the boards the member can open.
#[shard]
async fn search_results(cx: &Cx, query: String) -> Result<impl View> {
    let me = require_user(cx).await?;
    let query = query.trim().to_owned();
    let store = store(cx);
    let found = if query.is_empty() {
        Vec::new()
    } else {
        store.search(me.id, &query, None, true, 20).web()?
    };
    let projects = if found.is_empty() { Vec::new() } else { store.projects_for(me.id).web()? };

    Ok(view! {
        <span class="sr-only" role="status" aria-live="polite" aria-atomic="true">
            if !query.is_empty() {
                (count(found.len(), "result", "results")) " for " (&query)
            }
        </span>
        if query.is_empty() {
            <p class="muted search-hint" data-idle="">"Type to search. Arrow keys and Enter open a result, or click one."</p>
        } else if found.is_empty() {
            <p class="muted search-hint">"Nothing matches “" (&query) "”."</p>
        }
        <ul class="search-hits" aria-label="Matching work items">
        for task in &found {
            if let Some(project) = projects.iter().find(|project| project.id == task.project_id) {
                <li><a class="search-result" data-query=(&query) href=(task_url(project, task)) data-topcoat-link="intent">
                    kind_icon(kind: task.kind)
                    <span class="row-id">(task.key())</span>
                    <span class="row-title">(&task.title)</span>
                    if task.archived_at.is_some() {
                        <span class="chip">"Archived"</span>
                    }
                    <span class="muted">(&project.name)</span>
                </a></li>
            }
        }
        </ul>
    })
}
