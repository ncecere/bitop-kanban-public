//! Reading boards from files: a Trello export, or a board exported from this application.

use serde_json::Value;

use crate::{
    model::{LaneKind, PALETTE, Parked, Priority, TaskKind},
    store::{ImportProject, ImportTask, ImportTemplate, ImportView},
};

/// Reads an export file into a board to create. `name` replaces the board's name when
/// it is not empty.
pub fn parse(text: &str, name: &str) -> Result<ImportProject, String> {
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| "That file is not JSON. Choose a Trello export or a board exported from Bitop Kanban.".to_owned())?;

    let mut board = if value.get("format").and_then(Value::as_str) == Some("bitop-kanban-board") {
        own(&value)?
    } else if value.get("lists").is_some_and(Value::is_array) && value.get("cards").is_some_and(Value::is_array) {
        trello(&value)?
    } else {
        return Err("That file is neither a Trello export nor a board exported from Bitop Kanban.".to_owned());
    };

    if !name.trim().is_empty() {
        board.name = name.trim().to_owned();
    }
    if board.name.trim().is_empty() {
        board.name = "Imported board".to_owned();
    }
    if board.lanes.is_empty() {
        return Err("The file has no lists to turn into lanes.".to_owned());
    }
    Ok(board)
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value.get(name).and_then(Value::as_str).unwrap_or("")
}

fn list<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value.get(name).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A board exported from this application.
fn own(value: &Value) -> Result<ImportProject, String> {
    let lanes: Vec<(String, LaneKind)> = list(value, "lanes")
        .iter()
        .map(|lane| {
            let kind = LaneKind::parse(text(lane, "status")).unwrap_or(LaneKind::Todo);
            (text(lane, "name").to_owned(), kind)
        })
        .collect();
    let limits: Vec<Option<i64>> = list(value, "lanes").iter().map(|lane| lane.get("limit").and_then(Value::as_i64)).collect();
    let labels: Vec<(String, String)> = list(value, "labels")
        .iter()
        .map(|label| (text(label, "name").to_owned(), text(label, "color").to_owned()))
        .collect();
    // Labels are named in the file. Here they are places in `labels`.
    let named = |value: &Value| -> Vec<usize> {
        list(value, "labels")
            .iter()
            .filter_map(|wanted| labels.iter().position(|(name, _)| Some(name.as_str()) == wanted.as_str()))
            .collect()
    };
    let strings = |value: &Value, name: &str| -> Vec<String> {
        list(value, name).iter().filter_map(Value::as_str).map(str::to_owned).collect()
    };
    let views = list(value, "views")
        .iter()
        .map(|view| ImportView {
            name: text(view, "name").to_owned(),
            labels: named(view),
            assignees: strings(view, "assignees"),
            priorities: strings(view, "priorities").iter().filter_map(|word| Priority::parse(word)).collect(),
            kinds: strings(view, "types").iter().filter_map(|word| TaskKind::parse(word)).collect(),
            due: text(view, "due").to_owned(),
            blocked: view.get("blocked").and_then(Value::as_bool) == Some(true),
            parked: view.get("parked").and_then(Value::as_bool),
            for_each_person: view.get("for_each_person").and_then(Value::as_bool),
        })
        .collect();
    let templates = list(value, "templates")
        .iter()
        .map(|template| ImportTemplate {
            name: text(template, "name").to_owned(),
            title: text(template, "title").to_owned(),
            notes: text(template, "notes").to_owned(),
            kind: TaskKind::parse(text(template, "type")),
            priority: Priority::parse(text(template, "priority")),
            labels: named(template),
        })
        .collect();

    let tasks = list(value, "tasks")
        .iter()
        .filter_map(|task| {
            let lane_name = text(task, "lane");
            let lane = lanes.iter().position(|(name, _)| name == lane_name)?;
            let comments = list(task, "history")
                .iter()
                .filter(|change| text(change, "field") == "comment")
                .map(|change| {
                    (
                        text(change, "by").to_owned(),
                        text(change, "to").to_owned(),
                        change.get("at").and_then(Value::as_i64).unwrap_or(0),
                    )
                })
                .collect();
            Some(ImportTask {
                // "WEB-12" was number 12.
                number: text(task, "id").rsplit('-').next().and_then(|number| number.parse().ok()),
                title: text(task, "title").to_owned(),
                notes: text(task, "notes").to_owned(),
                lane,
                labels: list(task, "labels")
                    .iter()
                    .filter_map(|wanted| labels.iter().position(|(name, _)| Some(name.as_str()) == wanted.as_str()))
                    .collect(),
                due: task.get("due").and_then(Value::as_str).map(str::to_owned),
                priority: Priority::parse(text(task, "priority")),
                kind: TaskKind::parse(text(task, "type")),
                assignee: task.get("assignee").and_then(Value::as_str).map(str::to_owned),
                people: list(task, "people")
                    .iter()
                    .filter(|part| !text(part, "person").is_empty())
                    .map(|part| (text(part, "person").to_owned(), part.get("done_at").and_then(Value::as_i64)))
                    .collect(),
                archived: task.get("archived_at").is_some_and(|at| !at.is_null()),
                parked: task.get("parked").filter(|parked| parked.is_object()).map(|parked| Parked {
                    at: parked.get("at").and_then(Value::as_i64).unwrap_or_else(crate::store::now),
                    until: parked.get("until").and_then(Value::as_str).map(str::to_owned),
                    note: text(parked, "waiting_for").to_owned(),
                }),
                comments,
                links: list(task, "links")
                    .iter()
                    .filter_map(|link| {
                        // "WEB-12" was number 12.
                        let number = text(link, "to").rsplit('-').next()?.parse().ok()?;
                        Some((text(link, "relation").to_owned(), number))
                    })
                    .collect(),
            })
        })
        .collect();

    let key = Some(text(value, "key").to_owned()).filter(|key| !key.is_empty());
    let icon = text(value, "icon").to_owned();
    let theme = value.get("theme").and_then(|theme| serde_json::from_value(theme.clone()).ok()).unwrap_or_default();
    Ok(ImportProject { name: text(value, "name").to_owned(), key, icon, theme, lanes, limits, labels, tasks, views, templates })
}

/// Guesses what a Trello list is for from its name.
fn lane_kind(name: &str, index: usize, count: usize) -> LaneKind {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["done", "complete", "shipped", "released", "closed", "finished", "live"]) {
        LaneKind::Done
    } else if has(&["backlog", "icebox", "ideas", "inbox", "someday", "later"]) {
        LaneKind::Backlog
    } else if has(&["doing", "progress", "review", "testing", "qa", "blocked", "working", "wip"]) {
        LaneKind::Doing
    } else if index == 0 || has(&["to do", "todo", "to-do", "next", "ready", "planned", "sprint", "up next"]) {
        LaneKind::Todo
    } else if index + 1 == count && count > 2 {
        LaneKind::Done
    } else {
        LaneKind::Doing
    }
}

/// Trello names its label colors. These are the closest colors in our palette.
fn label_color(name: &str) -> &'static str {
    let name = name.split('_').next().unwrap_or("");
    let wanted = match name {
        "red" => "Red",
        "orange" => "Orange",
        "yellow" => "Amber",
        "green" | "lime" => "Green",
        "sky" => "Cyan",
        "blue" => "Blue",
        "purple" => "Purple",
        "pink" => "Pink",
        _ => "Gray",
    };
    PALETTE.iter().find(|(known, _)| *known == wanted).map_or(PALETTE[11].1, |(_, color)| *color)
}

fn position(value: &Value) -> f64 {
    value.get("pos").and_then(Value::as_f64).unwrap_or(0.0)
}

fn unix(timestamp: &str) -> i64 {
    timestamp.parse::<jiff::Timestamp>().map_or(0, |at| at.as_second())
}

/// A board exported from Trello (Menu, Share, Export as JSON).
fn trello(value: &Value) -> Result<ImportProject, String> {
    let mut lists: Vec<&Value> = list(value, "lists").iter().collect();
    lists.sort_by(|a, b| position(a).total_cmp(&position(b)));
    // Archived lists come along only when they still hold cards.
    let cards = list(value, "cards");
    lists.retain(|list| {
        let closed = list.get("closed").and_then(Value::as_bool).unwrap_or(false);
        !closed || cards.iter().any(|card| text(card, "idList") == text(list, "id"))
    });
    let open_count = lists.len();
    let lanes: Vec<(String, LaneKind)> = lists
        .iter()
        .enumerate()
        .map(|(index, list)| {
            let name = text(list, "name");
            (name.chars().take(40).collect(), lane_kind(name, index, open_count))
        })
        .collect();

    let trello_labels: Vec<&Value> = list(value, "labels")
        .iter()
        .filter(|label| {
            // Trello keeps every color as an unnamed label. Bring only the ones in use.
            !text(label, "name").is_empty()
                || cards.iter().any(|card| list(card, "idLabels").iter().any(|id| id.as_str() == Some(text(label, "id"))))
        })
        .collect();
    let mut labels: Vec<(String, String)> = Vec::new();
    let mut label_index: Vec<(String, usize)> = Vec::new();
    for label in trello_labels {
        let color = text(label, "color");
        let name = match text(label, "name") {
            "" if color.is_empty() => "Label".to_owned(),
            "" => {
                let mut name = color.replace('_', " ");
                if let Some(first) = name.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                name
            }
            name => name.chars().take(40).collect(),
        };
        // Two labels with one name become one.
        let index = match labels.iter().position(|(known, _)| known.eq_ignore_ascii_case(&name)) {
            Some(index) => index,
            None => {
                labels.push((name, label_color(color).to_owned()));
                labels.len() - 1
            }
        };
        label_index.push((text(label, "id").to_owned(), index));
    }

    let members = list(value, "members");
    let checklists = list(value, "checklists");
    let actions = list(value, "actions");

    let mut sorted: Vec<&Value> = cards.iter().collect();
    sorted.sort_by(|a, b| position(a).total_cmp(&position(b)));

    let mut tasks = Vec::new();
    for (lane, list_value) in lists.iter().enumerate() {
        let list_closed = list_value.get("closed").and_then(Value::as_bool).unwrap_or(false);
        for card in sorted.iter().filter(|card| text(card, "idList") == text(list_value, "id")) {
            let id = text(card, "id");
            let mut notes = text(card, "desc").trim_end().to_owned();
            for checklist in checklists.iter().filter(|checklist| text(checklist, "idCard") == id) {
                if !notes.is_empty() {
                    notes.push_str("\n\n");
                }
                notes.push_str(&format!("### {}\n", text(checklist, "name")));
                let mut items: Vec<&Value> = list(checklist, "checkItems").iter().collect();
                items.sort_by(|a, b| position(a).total_cmp(&position(b)));
                for item in items {
                    let mark = if text(item, "state") == "complete" { "x" } else { " " };
                    notes.push_str(&format!("\n- [{mark}] {}", text(item, "name")));
                }
            }
            let assigned: Vec<&str> = list(card, "idMembers")
                .iter()
                .filter_map(|member_id| {
                    members
                        .iter()
                        .find(|member| member.get("id") == Some(member_id))
                        .map(|member| text(member, "fullName"))
                })
                .filter(|name| !name.is_empty())
                .collect();
            if !assigned.is_empty() {
                if !notes.is_empty() {
                    notes.push_str("\n\n");
                }
                notes.push_str(&format!("Assigned in Trello to {}.", assigned.join(", ")));
            }

            let mut comments: Vec<(String, String, i64)> = actions
                .iter()
                .filter(|action| {
                    text(action, "type") == "commentCard"
                        && action.pointer("/data/card/id").and_then(Value::as_str) == Some(id)
                })
                .map(|action| {
                    (
                        action
                            .pointer("/memberCreator/fullName")
                            .and_then(Value::as_str)
                            .unwrap_or("Someone")
                            .to_owned(),
                        action.pointer("/data/text").and_then(Value::as_str).unwrap_or("").to_owned(),
                        unix(text(action, "date")),
                    )
                })
                .collect();
            comments.sort_by_key(|(_, _, at)| *at);

            tasks.push(ImportTask {
                number: None,
                title: text(card, "name").to_owned(),
                notes,
                lane,
                labels: list(card, "idLabels")
                    .iter()
                    .filter_map(|wanted| {
                        label_index.iter().find(|(id, _)| Some(id.as_str()) == wanted.as_str()).map(|(_, index)| *index)
                    })
                    .collect(),
                due: card.get("due").and_then(Value::as_str).and_then(|due| due.get(0..10)).map(str::to_owned),
                priority: None,
                kind: None,
                assignee: None,
                people: Vec::new(),
                archived: list_closed || card.get("closed").and_then(Value::as_bool).unwrap_or(false),
                parked: None,
                comments,
                links: Vec::new(),
            });
        }
    }

    Ok(ImportProject { name: text(value, "name").to_owned(), key: None, lanes, labels, tasks, ..ImportProject::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRELLO: &str = r#"{
        "name": "Navigator",
        "lists": [
            {"id": "l2", "name": "Doing", "closed": false, "pos": 2},
            {"id": "l1", "name": "To Do", "closed": false, "pos": 1},
            {"id": "l3", "name": "Done", "closed": false, "pos": 3},
            {"id": "l4", "name": "Old", "closed": true, "pos": 4}
        ],
        "labels": [
            {"id": "b1", "name": "Bug", "color": "red"},
            {"id": "b2", "name": "", "color": "green"},
            {"id": "b3", "name": "", "color": "blue"}
        ],
        "members": [{"id": "m1", "fullName": "Ada Lovelace"}],
        "checklists": [
            {"idCard": "c1", "name": "Steps", "checkItems": [
                {"name": "Second", "state": "incomplete", "pos": 2},
                {"name": "First", "state": "complete", "pos": 1}
            ]}
        ],
        "cards": [
            {"id": "c2", "name": "Later card", "desc": "", "idList": "l1", "pos": 20, "closed": false, "idLabels": ["b2"], "idMembers": []},
            {"id": "c1", "name": "First card", "desc": "Hello", "idList": "l1", "pos": 10, "closed": false,
             "due": "2026-03-04T12:00:00.000Z", "idLabels": ["b1"], "idMembers": ["m1"]},
            {"id": "c3", "name": "Gone", "desc": "", "idList": "l3", "pos": 1, "closed": true, "idLabels": [], "idMembers": []}
        ],
        "actions": [
            {"type": "commentCard", "date": "2026-01-02T03:04:05.000Z", "data": {"text": "Looks good", "card": {"id": "c1"}},
             "memberCreator": {"fullName": "Ada Lovelace"}},
            {"type": "updateCard", "date": "2026-01-02T03:04:05.000Z", "data": {"card": {"id": "c1"}}}
        ]
    }"#;

    #[test]
    fn reads_a_trello_export() {
        let board = parse(TRELLO, "").unwrap();
        assert_eq!(board.name, "Navigator");
        let lanes: Vec<_> = board.lanes.iter().map(|(name, kind)| (name.as_str(), *kind)).collect();
        assert_eq!(
            lanes,
            [("To Do", LaneKind::Todo), ("Doing", LaneKind::Doing), ("Done", LaneKind::Done)]
        );
        // The unused blue label stays behind.
        let labels: Vec<_> = board.labels.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(labels, ["Bug", "Green"]);

        let titles: Vec<_> = board.tasks.iter().map(|task| task.title.as_str()).collect();
        assert_eq!(titles, ["First card", "Later card", "Gone"]);
        let first = &board.tasks[0];
        assert_eq!(first.due.as_deref(), Some("2026-03-04"));
        assert_eq!(first.labels, [0]);
        assert!(first.notes.contains("- [x] First\n- [ ] Second"));
        assert!(first.notes.contains("Assigned in Trello to Ada Lovelace."));
        assert_eq!(first.comments.len(), 1);
        assert_eq!(first.comments[0].1, "Looks good");
        assert!(board.tasks[2].archived);
    }

    #[test]
    fn rejects_other_files() {
        assert!(parse("not json", "").is_err());
        assert!(parse("{\"hello\": 1}", "").is_err());
    }
}
