//! Small pieces used all over the interface.

use topcoat::{
    Result,
    context::Cx,
    icon::{icon, iconify::iconify_icon},
    view::{View, ViewExt, class, component, view},
};

use crate::{
    format::{self, Urgency},
    model::{Label, LaneKind, Priority, Task, TaskKind, User},
};

/// Darken a custom color just enough for white text at 4.5:1 contrast.
pub fn for_white_text(hex: &str) -> String {
    let rgb = hex.strip_prefix('#').and_then(|s| u32::from_str_radix(s, 16).ok()).unwrap_or(0x6366f1);
    let mut channels = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8];
    loop {
        let [r, g, b] = channels.map(|value| {
            let c = f64::from(value) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        if 0.2126 * r + 0.7152 * g + 0.0722 * b <= 1.05 / 4.5 - 0.05 {
            let [r, g, b] = channels;
            return format!("#{r:02x}{g:02x}{b:02x}");
        }
        channels = channels.map(|value| (f64::from(value) * 0.95) as u8);
    }
}

/// A board's icon, by its stored name.
#[component]
pub async fn board_icon(cx: &Cx, name: &str) -> Result<impl View> {
    Ok(view! {
        <span class="board-icon" aria-hidden="true">
            match name {
                "rocket" => icon(data: iconify_icon!("lucide:rocket")),
                "globe" => icon(data: iconify_icon!("lucide:globe")),
                "smartphone" => icon(data: iconify_icon!("lucide:smartphone")),
                "server" => icon(data: iconify_icon!("lucide:server")),
                "database" => icon(data: iconify_icon!("lucide:database")),
                "wrench" => icon(data: iconify_icon!("lucide:wrench")),
                "code" => icon(data: iconify_icon!("lucide:code")),
                "bot" => icon(data: iconify_icon!("lucide:bot")),
                "message" => icon(data: iconify_icon!("lucide:message-square")),
                "compass" => icon(data: iconify_icon!("lucide:compass")),
                "package" => icon(data: iconify_icon!("lucide:package")),
                "shield" => icon(data: iconify_icon!("lucide:shield")),
                "flask" => icon(data: iconify_icon!("lucide:flask-conical")),
                "chart" => icon(data: iconify_icon!("lucide:chart-line")),
                "megaphone" => icon(data: iconify_icon!("lucide:megaphone")),
                "palette" => icon(data: iconify_icon!("lucide:palette")),
                "lightbulb" => icon(data: iconify_icon!("lucide:lightbulb")),
                "target" => icon(data: iconify_icon!("lucide:target")),
                "zap" => icon(data: iconify_icon!("lucide:zap")),
                "book" => icon(data: iconify_icon!("lucide:book-open")),
                "puzzle" => icon(data: iconify_icon!("lucide:puzzle")),
                "users" => icon(data: iconify_icon!("lucide:users")),
                "star" => icon(data: iconify_icon!("lucide:star")),
                _ => icon(data: iconify_icon!("lucide:square-kanban")),
            }
        </span>
    })
}

/// A member's initials on their color, or an empty ring when nobody is assigned.
#[component]
pub async fn avatar(cx: &Cx, user: Option<&User>) -> Result<impl View> {
    Ok(view! {
        match user {
            Some(user) => <span
                class="avatar"
                style=(format!("--avatar: {}", for_white_text(&user.color)))
                title=(&user.name)
            >
                (user.initials())
            </span>,
            None => <span class="avatar avatar-none" title="Unassigned"></span>,
        }
    })
}

/// Who has a work item, where one person's avatar would be: the assignee, or a mark for
/// work that each of several people does for themselves.
#[component]
pub async fn holder(cx: &Cx, task: &Task, assignee: Option<&User>) -> Result<impl View> {
    Ok(view! {
        if task.shared() {
            <span class="avatar avatar-many" title=(format!("For each of {} people", task.parts.len()))>
                icon(data: iconify_icon!("lucide:users"))
            </span>
        } else {
            avatar(user: assignee)
        }
    })
}

/// Three signal bars for low to high, an exclamation mark for urgent, nothing for none.
#[component]
pub async fn priority_icon(cx: &Cx, priority: Priority) -> Result<impl View> {
    Ok(view! {
        if priority == Priority::Urgent {
            <span class="chip prio prio-urgent" title="Urgent">"!"</span>
        } else if priority != Priority::None {
            <span class=(class!("chip prio", format!("prio-{}", priority.as_str()))) title=(priority.label())>
                <span class="bars" aria-hidden="true">
                    for bar in 1..=3u8 {
                        <i class=(class!("on" if bar <= priority.bars()))></i>
                    }
                </span>
            </span>
        }
    })
}

/// The status mark in front of a lane name.
#[component]
pub async fn lane_icon(cx: &Cx, kind: LaneKind) -> Result<impl View> {
    Ok(view! {
        <span class=(class!("lane-icon", format!("kind-{}", kind.as_str()))) aria-hidden="true">
            match kind {
                LaneKind::Backlog => icon(data: iconify_icon!("lucide:circle-dashed")),
                LaneKind::Todo => icon(data: iconify_icon!("lucide:circle")),
                LaneKind::Doing => icon(data: iconify_icon!("lucide:circle-dot")),
                LaneKind::Done => icon(data: iconify_icon!("lucide:circle-check-big")),
            }
        </span>
    })
}

#[component]
pub async fn kind_icon(cx: &Cx, kind: TaskKind) -> Result<impl View> {
    Ok(view! {
        <span class=(class!("kind-icon", format!("type-{}", kind.as_str()))) title=(kind.label())>
            match kind {
                TaskKind::Task => icon(data: iconify_icon!("lucide:square-check")),
                TaskKind::Bug => icon(data: iconify_icon!("lucide:bug")),
                TaskKind::Feature => icon(data: iconify_icon!("lucide:sparkles")),
                TaskKind::Improvement => icon(data: iconify_icon!("lucide:trending-up")),
                TaskKind::Request => icon(data: iconify_icon!("lucide:inbox")),
                TaskKind::Incident => icon(data: iconify_icon!("lucide:triangle-alert")),
                TaskKind::Decision => icon(data: iconify_icon!("lucide:scale")),
                TaskKind::Purchase => icon(data: iconify_icon!("lucide:shopping-cart")),
                TaskKind::Document => icon(data: iconify_icon!("lucide:file-text")),
                TaskKind::Event => icon(data: iconify_icon!("lucide:ticket")),
            }
        </span>
    })
}

#[component]
pub async fn label_chip(cx: &Cx, label: &Label) -> Result<impl View> {
    Ok(view! {
        <span class="chip label-chip">
            <span class="dot" style=(format!("--dot: {}", label.color))></span>
            (&label.name)
        </span>
    })
}

#[component]
pub async fn due_chip(cx: &Cx, due: &str, done: bool) -> Result<impl View> {
    let urgency = if done { Urgency::Later } else { format::urgency(due) };
    Ok(view! {
        <span
            class=(class!(
                "chip due",
                "due-overdue" if urgency == Urgency::Overdue,
                "due-soon" if urgency == Urgency::Soon,
            ))
            title=(format!("Due {due}"))
        >
            icon(data: iconify_icon!("lucide:calendar"))
            (format::due_label(due))
        </span>
    })
}

/// The chips under a card or row title: priority, labels, due date, comments.
#[component]
pub async fn task_meta(
    cx: &Cx,
    task: &Task,
    labels: &[Label],
    done: bool,
    // Whether something unfinished blocks it.
    #[default] blocked: bool,
) -> Result<impl View> {
    let checks = crate::store::checklist(&task.notes);
    Ok(view! {
        priority_icon(priority: task.priority)
        if blocked && !done {
            <span class="chip blocked" title="Blocked by work that is not done. Open it to see which.">
                icon(data: iconify_icon!("lucide:octagon-minus"))
                "Blocked"
            </span>
        }
        if let Some(parked) = &task.parked {
            // Once its day has come the chip says so, where a tooltip cannot be reached.
            // Archived work is nobody's to look at until it is restored.
            if task.archived_at.is_none() && parked.over(&format::today().to_string(), crate::store::now()) {
                <span class="chip parked over" title=(format::parked_over_label(parked, crate::store::now()))>
                    icon(data: iconify_icon!("lucide:circle-pause"))
                    "Parked, look again"
                </span>
            } else {
                <span class="chip parked" title=(format::parked_label(parked))>
                    icon(data: iconify_icon!("lucide:circle-pause"))
                    "Parked"
                </span>
            }
        }
        for label in labels.iter().filter(|label| task.label_ids.contains(&label.id)) {
            label_chip(label: label)
        }
        if let Some(due) = &task.due {
            due_chip(due: due, done: done)
        }
        if task.shared() {
            <span
                class=(class!("chip parts", "all" if task.parts_done() == task.parts.len()))
                title=(format!("Each person does this for themselves: {} of {} have done their part", task.parts_done(), task.parts.len()))
            >
                icon(data: iconify_icon!("lucide:users"))
                (task.parts_done()) "/" (task.parts.len())
            </span>
        }
        if checks.1 > 0 {
            <span class=(class!("chip checks", "all" if checks.0 == checks.1)) title="Checklist items done">
                icon(data: iconify_icon!("lucide:list-checks"))
                (checks.0) "/" (checks.1)
            </span>
        }
        if task.comment_count > 0 {
            <span class="chip comments" title="Comments">
                icon(data: iconify_icon!("lucide:message-square"))
                (task.comment_count)
            </span>
        }
    }
    .boxed())
}

/// A moment, shown relative to now once the browser script has run.
#[component]
pub async fn time(cx: &Cx, unix: i64) -> Result<impl View> {
    Ok(view! {
        <time datetime=(format::iso(unix)) data-relative="">(format::datetime_label(unix))</time>
    })
}

/// A stable fingerprint of some text. Form controls carry it in their `id`, so a
/// control is replaced with a fresh one when its value changes on the server, and kept,
/// along with what the user is typing, when anything else on the page changes.
pub fn version(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:x}", hasher.finish() & 0xff_ffff)
}
