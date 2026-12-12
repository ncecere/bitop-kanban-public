//! The sidebar: search, the teams with their boards, and the current board's labels and
//! people.

use topcoat::{
    Result,
    context::Cx,
    icon::{icon, iconify::iconify_icon},
    runtime::{Event, Signal, signal},
    view::{View, ViewExt, class, component, view},
};

use super::{
    actions::{
        add_label, remove_label, set_label, set_space, set_theme, toggle_theme_color,
    },
    data::{Data, Screen, Selection, Space, UNASSIGNED, space_url},
    parts::{avatar, board_icon, version},
};
use crate::model::{BOARD_ICONS, PALETTE, Project};

#[component]
pub async fn sidebar(cx: &Cx, data: &Data, collapsed: Signal<bool>, searching: Signal<bool>) -> Result<impl View> {
    let home = data.screen == Screen::Home;
    let feed = data.screen == Screen::Feed;
    let overview = data.screen == Screen::Overview;
    let team_work = data.screen == Screen::Team;
    // How much open work needs a look, on all the member's teams together.
    let flagged: usize = data.flagged.iter().map(|(_, count)| *count).sum();
    let current = data.space.as_ref().map(|space| space.project.id);
    let plain = Selection::default();

    Ok(view! {
        <aside class="sidebar" id="sidebar" aria-label="Sidebar">
            <div class="sidebar-top">
                <a class="brand" href="/" data-topcoat-link="intent">"Bitop Kanban"</a>
                <button
                    class="icon-btn"
                    type="button"
                    id="sidebar-toggle"
                    aria-controls="sidebar"
                    title="Hide sidebar ( [ )"
                    @click=$(|_e| collapsed.toggle())
                >
                    icon(data: iconify_icon!("lucide:panel-left"), label: "Hide sidebar")
                </button>
            </div>

            <button class="search-btn" type="button" id="search-open" @click=$(|_e| searching.set(true))>
                icon(data: iconify_icon!("lucide:search"))
                <span>"Search"</span>
                <kbd>"Ctrl K"</kbd>
            </button>

            <nav class="nav">
                <a
                    class=(class!("nav-item", "active" if overview))
                    href="/"
                    data-topcoat-link="intent"
                    aria-current=(overview.then_some("page"))
                >
                    icon(data: iconify_icon!("lucide:layout-grid"))
                    <span>"All boards"</span>
                </a>
                <a
                    class=(class!("nav-item", "active" if team_work))
                    href="/work"
                    data-topcoat-link="intent"
                    aria-current=(team_work.then_some("page"))
                    title=(if flagged > 0 { format!("Team work: {flagged} need attention") } else { "Team work".to_owned() })
                >
                    icon(data: iconify_icon!("lucide:list-checks"))
                    <span>"Team work"</span>
                    if flagged > 0 {
                        <span class="count flag">(flagged)</span>
                    }
                </a>
                <a
                    class=(class!("nav-item", "active" if home))
                    href="/home"
                    data-topcoat-link="intent"
                    aria-current=(home.then_some("page"))
                >
                    icon(data: iconify_icon!("lucide:circle-user-round"))
                    <span>"My work"</span>
                </a>
                <a
                    class=(class!("nav-item", "active" if feed))
                    href="/activity"
                    data-topcoat-link="intent"
                    aria-current=(feed.then_some("page"))
                >
                    icon(data: iconify_icon!("lucide:activity"))
                    <span>"Activity"</span>
                </a>
            </nav>

            <div class="side-scroll">
                for team in &data.teams {
                    <section class="side-section">
                        <h3>
                            <a href=(team.url()) title="Team members and settings">(&team.name)</a>
                            <a class="icon-btn" href=(format!("/new?team={}", team.slug)) title="New board">
                                icon(data: iconify_icon!("lucide:plus"), label: "New board")
                            </a>
                        </h3>
                        for project in data.boards_of(team.id) {
                            let here = current == Some(project.id);
                            let index = data.projects.iter().position(|other| other.id == project.id).map_or(0, |at| at + 1);
                            // Boards are numbered in the order shown, for Alt+1 to Alt+9.
                            <a
                                class=(class!("nav-item board-link", "active" if here))
                                href=(project.url())
                                data-topcoat-link="intent"
                                data-board=(index)
                                data-current=(here)
                                title=(if index <= 9 { format!("{} (Alt+{index})", project.name) } else { project.name.clone() })
                                aria-current=(here.then_some("page"))
                            >
                                board_icon(name: &project.icon)
                                <span>(&project.name)</span>
                            </a>
                            if here {
                                <nav class="nav sub-nav">
                                    for (screen, glyph) in [
                                        (Screen::Board, iconify_icon!("lucide:layers")),
                                        (Screen::List, iconify_icon!("lucide:list")),
                                        (Screen::Archive, iconify_icon!("lucide:archive")),
                                        (Screen::Activity, iconify_icon!("lucide:activity")),
                                    ] {
                                        let shown = data.screen == screen;
                                        <a
                                            class=(class!("nav-item", "active" if shown))
                                            href=(space_url(project, screen, &plain))
                                            data-topcoat-link="intent"
                                            aria-current=(shown.then_some("page"))
                                        >
                                            icon(data: glyph)
                                            <span>(screen.title())</span>
                                        </a>
                                    }
                                </nav>
                            }
                        }
                        if data.boards_of(team.id).next().is_none() {
                            <p class="side-empty">"No boards yet."</p>
                        }
                    </section>
                }
                if data.teams.is_empty() {
                    <p class="side-empty">"You are not on a team yet."</p>
                }
                <a class="nav-item new-team" href="/teams/new">
                    icon(data: iconify_icon!("lucide:plus"))
                    <span>"New team"</span>
                </a>

                if let Some(space) = &data.space {
                    board_sections(data: data, space: space)
                }
            </div>
            // Shown by the page's script while the list above has more to scroll to.
            <button class="more-below" type="button" tabindex="-1" title="Scroll the sidebar down">
                icon(data: iconify_icon!("lucide:chevron-down"))
                "More below"
            </button>

            <footer class="sidebar-foot">
                <a class="nav-item" href="/settings" title="Your account and API tokens">
                    avatar(user: Some(&data.me))
                    <span>(&data.me.name)</span>
                    icon(data: iconify_icon!("lucide:settings"), label: "Settings")
                </a>
                <button class="icon-btn" type="button" id="keys-open" popovertarget="keys-pop" title="Keyboard shortcuts (?)">
                    icon(data: iconify_icon!("lucide:keyboard"), label: "Keyboard shortcuts")
                </button>
                <div class="popover keys-pop" id="keys-pop" popover="auto">
                    <div class="pop-title">"Keyboard shortcuts"</div>
                    <dl class="keys">
                        for (keys, what) in [
                            ("Ctrl K  or  /", "Search every board"),
                            ("C", "New work item in To Do"),
                            ("Alt Shift ← →", "Move focused card between lanes"),
                            ("Alt Shift ↑ ↓", "Reorder focused card in its lane"),
                            ("Alt 1 ... 9", "Switch board"),
                            ("[", "Hide or show the sidebar"),
                            ("Esc", "Close the open work item or menu"),
                            ("Enter", "Send a comment"),
                            ("Shift Enter", "New line in a comment"),
                            ("Ctrl Enter", "Save the description"),
                            ("?", "Show this list"),
                        ] {
                            <dt><kbd>(keys)</kbd></dt>
                            <dd>(what)</dd>
                        }
                    </dl>
                </div>
            </footer>
        </aside>
    }
    .boxed())
}

/// The current board's labels and people. Picking one filters the board.
#[component]
async fn board_sections(cx: &Cx, data: &Data, space: &Space) -> Result<impl View> {
    let project = &space.project;
    let selection = &data.selection;

    Ok(view! {
        <section class="side-section">
            <h3>
                "Labels"
                <button class="icon-btn" type="button" popovertarget="label-new" title="New label">
                    icon(data: iconify_icon!("lucide:plus"), label: "New label")
                </button>
            </h3>
            new_label_popover(project_id: project.id, existing: space.labels.len())
            if space.labels.is_empty() {
                <p class="side-empty">"Group work with labels like MVP or Bug."</p>
            }
            for label in &space.labels {
                let active = selection.labels.contains(&label.id);
                let label_id = label.id;
                let pop = format!("label-pop-{}", label.id);
                <div class=(class!("nav-row", "active" if active))>
                    <a
                        class="nav-item"
                        href=(space_url(project, data.screen, &selection.toggle_label(label.id).with_task("")))
                        data-topcoat-link="intent"
                        title=(if active { "Stop filtering by this label" } else { "Show work with this label" })
                    >
                        <span class="dot" style=(format!("--dot: {}", label.color))></span>
                        <span>(&label.name)</span>
                    </a>
                    <button class="icon-btn row-more" type="button" popovertarget=(&pop) title="Edit label">
                        icon(data: iconify_icon!("lucide:ellipsis"), label: "Edit label")
                    </button>
                    <div class="popover" id=(&pop) popover="auto">
                        <label class="field">
                            "Name"
                            <input
                                type="text"
                                maxlength="40"
                                data-required="A label needs a name."
                                id=(format!("label-name-{}-{}", label.id, version(&label.name)))
                                value=(&label.name)
                                @change=$(async |e: Event| {
                                    set_label(label_id, "name".to_owned(), e.target.value).await;
                                })
                            >
                        </label>
                        <div class="swatches">
                            for (name, color) in PALETTE {
                                let color = color.to_owned();
                                <button
                                    type="button"
                                    class=(class!("swatch", "on" if label.color == color))
                                    style=(format!("--dot: {color}"))
                                    title=(name)
                                    @click=$(async |_e| {
                                        set_label(label_id, "color".to_owned(), color).await;
                                    })
                                ></button>
                            }
                        </div>
                        <button
                            class="menu-item danger"
                            type="button"
                            data-confirm=(format!("Delete the label \"{}\"? Work items keep everything else.", label.name))
                            @click=$(async |_e| {
                                remove_label(label_id).await;
                            })
                        >
                            icon(data: iconify_icon!("lucide:trash-2"))
                            "Delete label"
                        </button>
                    </div>
                </div>
            }
        </section>

        <section class="side-section">
            <h3>"People"</h3>
            for user in &space.members {
                let active = selection.people.contains(&user.id);
                <div class=(class!("nav-row", "active" if active))>
                    <a
                        class="nav-item"
                        href=(space_url(project, data.screen, &selection.toggle_person(user.id).with_task("")))
                        data-topcoat-link="intent"
                        title=(if active { "Stop filtering by this person" } else { "Show their work" })
                    >
                        avatar(user: Some(user))
                        <span>(&user.name)</span>
                        if user.id == data.me.id {
                            <span class="you">"you"</span>
                        }
                    </a>
                </div>
            }
            <div class=(class!("nav-row", "active" if selection.people.contains(&UNASSIGNED)))>
                <a
                    class="nav-item"
                    href=(space_url(project, data.screen, &selection.toggle_person(UNASSIGNED).with_task("")))
                    data-topcoat-link="intent"
                    title="Show work nobody is assigned to"
                >
                    avatar(user: None)
                    <span>"Unassigned"</span>
                </a>
            </div>
        </section>
    }
    .boxed())
}

#[component]
async fn new_label_popover(cx: &Cx, project_id: i64, existing: usize) -> Result<impl View> {
    let name = signal(cx, String::new);
    let color = signal(cx, || PALETTE[existing % PALETTE.len()].1.to_owned());
    // Whether the last name was turned down: it was empty, or another label has it.
    let refused = signal(cx, || false);

    Ok(view! {
        <div class="popover" id="label-new" popover="auto">
            <label class="field">
                "New label"
                <input
                    type="text"
                    maxlength="40"
                    placeholder="Label name"
                    data-autofocus=""
                    :value=$(name.get())
                    @input=$(|e: Event| {
                        name.set(e.target.value);
                        refused.set(false);
                    })
                    @keydown=$(async |e: Event| {
                        if e.key == "Enter" {
                            let added = add_label(project_id, name.get(), color.get()).await;
                            if added {
                                name.set("".to_owned());
                            } else {
                                refused.set(true);
                            }
                        }
                    })
                >
            </label>
            <p class="form-error" role="alert" :hidden=$(!refused.get())>
                "A label needs a name that no other label on this board has."
            </p>
            <div class="swatches">
                for (title, swatch) in PALETTE {
                    let swatch = swatch.to_owned();
                    let pick = swatch.clone();
                    <button
                        type="button"
                        class="swatch"
                        :data-on=$(color.get() == swatch)
                        style=(format!("--dot: {pick}"))
                        title=(title)
                        @click=$(|_e| color.set(pick))
                    ></button>
                }
            </div>
            <button
                class="btn btn-primary"
                type="button"
                @click=$(async |_e| {
                    let added = add_label(project_id, name.get(), color.get()).await;
                    if added {
                        name.set("".to_owned());
                    } else {
                        refused.set(true);
                    }
                })
            >
                "Add label"
            </button>
        </div>
    })
}

/// Colors, tone, intensity, and grain for the board's tint.
#[component]
pub async fn theme_popover(cx: &Cx, project: &Project) -> Result<impl View> {
    let project_id = project.id;
    let theme = &project.theme;

    Ok(view! {
        <div class="popover theme-pop" id="theme-pop" popover="auto">
            <div class="pop-title">"Board colors"</div>
            <p class="pop-hint">
                "Pick up to three colors. More than one makes a gradient. Light or dark is your own choice, for every board, in "
                <a href="/settings#appearance">"Settings"</a>
                "."
            </p>
            <div class="swatches large">
                for (name, color) in PALETTE {
                    let color = color.to_owned();
                    <button
                        type="button"
                        class=(class!("swatch", "on" if theme.colors.contains(&color)))
                        style=(format!("--dot: {color}"))
                        title=(name)
                        @click=$(async |_e| {
                            toggle_theme_color(project_id, color).await;
                        })
                    ></button>
                }
                <label class="swatch swatch-custom" title="Custom color">
                    icon(data: iconify_icon!("lucide:pipette"), label: "Custom color")
                    <input
                        type="color"
                        value=(theme.colors.first().map_or("#6366F1", String::as_str))
                        @change=$(async |e: Event| {
                            toggle_theme_color(project_id, e.target.value).await;
                        })
                    >
                </label>
            </div>
            <label class="field slider">
                <span>"Intensity"</span>
                <input
                    type="range"
                    min="0"
                    max="100"
                    id=(format!("theme-intensity-{}", theme.intensity))
                    value=(theme.intensity)
                    data-live-var="--tint-level"
                    @change=$(async |e: Event| {
                        set_theme(project_id, "intensity".to_owned(), e.target.value).await;
                    })
                >
            </label>
            <label class="field slider">
                <span>"Grain"</span>
                <input
                    type="range"
                    min="0"
                    max="100"
                    id=(format!("theme-grain-{}", theme.grain))
                    value=(theme.grain)
                    data-live-var="--grain-level"
                    @change=$(async |e: Event| {
                        set_theme(project_id, "grain".to_owned(), e.target.value).await;
                    })
                >
            </label>
        </div>
    }
    .boxed())
}

/// Rename, change the icon, or delete the board.
#[component]
pub async fn board_popover(cx: &Cx, project: &Project, admin: bool) -> Result<impl View> {
    let project_id = project.id;
    // Whether the last new name was turned down: another board of the team has it, or it
    // has no letter or number in it.
    let taken = signal(cx, || false);

    Ok(view! {
        <div class="popover" id="space-pop" popover="auto">
            <label class="field">
                "Board name"
                <input
                    type="text"
                    maxlength="60"
                    data-required="A board needs a name."
                    id=(format!("space-name-{}-{}", project.id, version(&project.name)))
                    value=(&project.name)
                    @input=$(|_e| taken.set(false))
                    @change=$(async |e: Event| {
                        let renamed = set_space(project_id, "name".to_owned(), e.target.value).await;
                        if renamed {
                            taken.set(false);
                        } else {
                            taken.set(true);
                        }
                    })
                >
            </label>
            <p class="form-error" role="alert" :hidden=$(!taken.get())>
                "That name cannot be used. A board's name needs at least one letter or number, and no other board of this team may have it. This one is still called "
                (&project.name) "."
            </p>
            <div class="field">
                "Icon"
                <div class="icon-grid">
                    for name in BOARD_ICONS {
                        let choice = name.to_owned();
                        <button
                            type="button"
                            class=(class!("icon-choice", "on" if project.icon == name))
                            title=(name)
                            @click=$(async |_e| {
                                set_space(project_id, "icon".to_owned(), choice).await;
                            })
                        >
                            board_icon(name: name)
                        </button>
                    }
                </div>
            </div>
            <p class="pop-hint">"Work items here are numbered " (&project.key) "-1, " (&project.key) "-2, and so on."</p>
            <a class="menu-item" href=(format!("/t/{}", project.team_slug))>
                icon(data: iconify_icon!("lucide:users"))
                "Team and members"
            </a>
            <a class="menu-item" href=(format!("{}/export", project.url())) download="">
                icon(data: iconify_icon!("lucide:download"))
                "Export as JSON"
            </a>
            if admin {
                <form method="post" action=(format!("{}/delete", project.url()))>
                    <button
                        class="menu-item danger"
                        type="submit"
                        data-confirm=(format!(
                            "Delete the board \"{}\" with all its work items and history? This cannot be undone.",
                            project.name
                        ))
                    >
                        icon(data: iconify_icon!("lucide:trash-2"))
                        "Delete board"
                    </button>
                </form>
            } else {
                <p class="pop-hint">"Only a team admin can delete this board."</p>
            }
        </div>
    }
    .boxed())
}
