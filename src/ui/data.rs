//! What one render of the workspace needs, loaded in one go.

use crate::{
    format,
    model::{Change, Label, Lane, LaneKind, Priority, Project, Reason, Task, TaskKind, Team, Template, User, View},
    store::{Activity, ActivityFilter, BoardStats, Mention, Relation, Store, StoreError, StoreResult, now},
};

/// Which screen the workspace shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Board,
    List,
    Archive,
    /// Work assigned to the signed-in member, across every board.
    Home,
    /// Every board the signed-in member can open, team by team.
    Overview,
    /// A page beside the boards, such as settings, drawn inside the same frame.
    Page,
    /// The board that was open has been deleted.
    Gone,
    /// What changed lately on one board.
    Activity,
    /// What changed lately on every board the member can open.
    Feed,
    /// The open work of the member's teams on every board, and what of it needs a look.
    Team,
}

impl Screen {
    pub fn parse(value: &str) -> Self {
        match value {
            "list" => Self::List,
            "archive" => Self::Archive,
            "home" => Self::Home,
            "overview" => Self::Overview,
            "page" => Self::Page,
            "gone" => Self::Gone,
            "activity" => Self::Activity,
            "feed" => Self::Feed,
            "team" => Self::Team,
            _ => Self::Board,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::List => "list",
            Self::Archive => "archive",
            Self::Home => "home",
            Self::Overview => "overview",
            Self::Page => "page",
            Self::Gone => "gone",
            Self::Activity => "activity",
            Self::Feed => "feed",
            Self::Team => "team",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Board => "Board",
            Self::List => "List",
            Self::Archive => "Archive",
            Self::Home => "My work",
            Self::Overview => "All boards",
            Self::Page => "",
            Self::Gone => "Board deleted",
            Self::Activity | Self::Feed => "Activity",
            Self::Team => "Team work",
        }
    }
}

/// The parts of the URL that choose what a page shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// The open work item, like `WEB-12`, or empty.
    pub task: String,
    /// Show only work items with one of these labels. Empty shows all.
    pub labels: Vec<i64>,
    /// Show only work items assigned to one of these members. [`UNASSIGNED`] stands for
    /// nobody. Empty shows all.
    pub people: Vec<i64>,
    /// Show only these priorities, as their words with commas between: `urgent,high`.
    /// Empty shows all.
    pub priority: String,
    /// Show only these types of work item, as their words with commas between. Empty
    /// shows all.
    pub kind: String,
    /// Show only work that is `overdue`, due this `week`, or has no due date (`none`).
    pub due: String,
    /// Show only work that an unfinished work item blocks.
    pub blocked: bool,
    /// None includes both states.
    pub parked: Option<bool>,
    pub for_each_person: Option<bool>,
    /// Show Done items however old they are.
    pub older: bool,
    /// On the overview: which status to list across all boards. Empty lists overdue work.
    pub show: String,
    /// How the list is ordered: `priority`, `due`, `assignee`, or `updated`. Empty keeps
    /// it lane by lane, in board order.
    pub sort: String,
}

/// The id that stands for "nobody" among [`Selection::people`].
pub const UNASSIGNED: i64 = -1;

/// Reads a list of ids as it appears in an address: `3,7`.
pub fn ids(text: &str) -> Vec<i64> {
    let mut ids: Vec<i64> = text.split(',').filter_map(|id| id.trim().parse().ok()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn toggled(ids: &[i64], id: i64) -> Vec<i64> {
    let mut ids = ids.to_vec();
    match ids.iter().position(|other| *other == id) {
        Some(index) => {
            ids.remove(index);
        }
        None => ids.push(id),
    }
    ids.sort_unstable();
    ids
}

/// The same word to clear a filter that is on, or the word to turn it on.
fn flipped(current: &str, word: &str) -> String {
    if current == word { String::new() } else { word.to_owned() }
}

/// The words of a filter that takes several: `urgent,high`.
pub fn words(list: &str) -> impl Iterator<Item = &str> {
    list.split(',').map(str::trim).filter(|word| !word.is_empty())
}

/// Adds a word to such a list, or takes it out when it is in.
fn toggled_word(list: &str, word: &str) -> String {
    let mut all: Vec<&str> = words(list).collect();
    match all.iter().position(|other| *other == word) {
        Some(index) => {
            all.remove(index);
        }
        None => all.push(word),
    }
    all.join(",")
}

impl Selection {
    pub fn with_task(&self, task: &str) -> Self {
        Self { task: task.to_owned(), ..self.clone() }
    }

    /// Adds a label to the filter, or takes it out when it is in.
    pub fn toggle_label(&self, label: i64) -> Self {
        Self { labels: toggled(&self.labels, label), ..self.clone() }
    }

    /// Adds a member to the filter, or takes them out when they are in.
    pub fn toggle_person(&self, person: i64) -> Self {
        Self { people: toggled(&self.people, person), ..self.clone() }
    }

    pub fn toggle_priority(&self, word: &str) -> Self {
        Self { priority: toggled_word(&self.priority, word), ..self.clone() }
    }

    pub fn toggle_kind(&self, word: &str) -> Self {
        Self { kind: toggled_word(&self.kind, word), ..self.clone() }
    }

    pub fn toggle_due(&self, word: &str) -> Self {
        Self { due: flipped(&self.due, word), ..self.clone() }
    }

    pub fn toggle_blocked(&self) -> Self {
        Self { blocked: !self.blocked, ..self.clone() }
    }

    pub fn toggle_parked(&self, value: bool) -> Self {
        Self { parked: (self.parked != Some(value)).then_some(value), ..self.clone() }
    }

    pub fn toggle_each(&self, value: bool) -> Self {
        Self { for_each_person: (self.for_each_person != Some(value)).then_some(value), ..self.clone() }
    }

    pub fn with_older(&self, older: bool) -> Self {
        Self { older, ..self.clone() }
    }

    pub fn with_sort(&self, sort: &str) -> Self {
        Self { sort: sort.to_owned(), ..self.clone() }
    }

    /// How many filters narrow the board.
    pub fn filters(&self) -> usize {
        self.labels.len()
            + self.people.len()
            + words(&self.priority).count()
            + words(&self.kind).count()
            + usize::from(!self.due.is_empty())
            + usize::from(self.blocked)
            + usize::from(self.parked.is_some())
            + usize::from(self.for_each_person.is_some())
    }

    /// The same page with every filter off.
    pub fn unfiltered(&self) -> Self {
        Self { task: self.task.clone(), older: self.older, sort: self.sort.clone(), ..Self::default() }
    }

    /// Whether a work item passes the filters.
    pub fn admits(&self, task: &Task) -> bool {
        let join = |ids: &[i64]| ids.is_empty();
        (join(&self.labels) || self.labels.iter().any(|label| task.label_ids.contains(label)))
            // Work that is each person's own counts as theirs while their part is open.
            && (join(&self.people)
                || self.people.iter().any(|person| if *person == UNASSIGNED { task.unowned() } else { task.is_for(*person) }))
            && self.parked.is_none_or(|parked| task.parked.is_some() == parked)
            && self.for_each_person.is_none_or(|each| task.shared() == each)
            && (self.priority.is_empty() || words(&self.priority).any(|word| word == task.priority.as_str()))
            && (self.kind.is_empty() || words(&self.kind).any(|word| word == task.kind.as_str()))
            && match (self.due.as_str(), task.due.as_deref()) {
                ("", _) => true,
                ("none", due) => due.is_none(),
                ("overdue", Some(due)) => {
                    task.completed_at.is_none() && format::urgency(due) == format::Urgency::Overdue
                }
                ("week", Some(due)) => format::due_this_week(due),
                _ => false,
            }
    }

    /// The filters alone, as they stand in an address, without what else an address
    /// carries (the open work item, the order of the list). This is what a view keeps.
    pub fn filter_query(&self) -> String {
        let only = Self {
            labels: self.labels.clone(),
            people: self.people.clone(),
            priority: self.priority.clone(),
            kind: self.kind.clone(),
            due: self.due.clone(),
            blocked: self.blocked,
            parked: self.parked,
            for_each_person: self.for_each_person,
            ..Self::default()
        };
        only.query().trim_start_matches('?').to_owned()
    }

    /// Reads filters back from what [`Selection::filter_query`] wrote. Anything else in
    /// the text is left out.
    pub fn from_query(query: &str) -> Self {
        let mut selection = Self::default();
        for pair in query.trim_start_matches('?').split('&') {
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            match name {
                "label" => selection.labels = ids(value),
                "assignee" => selection.people = ids(value),
                "priority" => {
                    selection.priority =
                        words(value).filter(|word| Priority::parse(word).is_some()).collect::<Vec<_>>().join(",");
                }
                "kind" => {
                    selection.kind =
                        words(value).filter(|word| TaskKind::parse(word).is_some()).collect::<Vec<_>>().join(",");
                }
                "due" if matches!(value, "overdue" | "week" | "none") => selection.due = value.to_owned(),
                "blocked" => selection.blocked = value == "true",
                "parked" => selection.parked = value.parse().ok(),
                "for_each_person" => selection.for_each_person = value.parse().ok(),
                _ => {}
            }
        }
        selection
    }

    fn query(&self) -> String {
        let list = |ids: &[i64]| ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let mut pairs = Vec::new();
        if !self.task.is_empty() {
            pairs.push(format!("task={}", self.task));
        }
        if !self.labels.is_empty() {
            pairs.push(format!("label={}", list(&self.labels)));
        }
        if !self.people.is_empty() {
            pairs.push(format!("assignee={}", list(&self.people)));
        }
        if !self.priority.is_empty() {
            pairs.push(format!("priority={}", self.priority));
        }
        if !self.kind.is_empty() {
            pairs.push(format!("kind={}", self.kind));
        }
        if !self.due.is_empty() {
            pairs.push(format!("due={}", self.due));
        }
        if self.blocked {
            pairs.push("blocked=true".to_owned());
        }
        if let Some(parked) = self.parked {
            pairs.push(format!("parked={parked}"));
        }
        if let Some(each) = self.for_each_person {
            pairs.push(format!("for_each_person={each}"));
        }
        if self.older {
            pairs.push("older=true".to_owned());
        }
        if !self.sort.is_empty() {
            pairs.push(format!("sort={}", self.sort));
        }
        if pairs.is_empty() { String::new() } else { format!("?{}", pairs.join("&")) }
    }
}

/// The address of a screen of a board, keeping the given selection.
pub fn space_url(project: &Project, screen: Screen, selection: &Selection) -> String {
    let path = match screen {
        Screen::List => format!("{}/list", project.url()),
        Screen::Archive => format!("{}/archive", project.url()),
        Screen::Activity => format!("{}/activity", project.url()),
        _ => project.url(),
    };
    format!("{path}{}", selection.query())
}

/// The address that opens a work item on its board.
pub fn task_url(project: &Project, task: &Task) -> String {
    format!("{}?task={}", project.url(), task.key())
}

/// One board with everything on it.
pub struct Space {
    pub project: Project,
    pub lanes: Vec<Lane>,
    pub labels: Vec<Label>,
    /// The work items of the current screen: archived ones on the archive, else the rest.
    pub tasks: Vec<Task>,
    /// How many Done items are hidden because they were completed long ago.
    pub hidden_done: usize,
    /// The people on the board's team, who can be assigned work.
    pub members: Vec<User>,
    /// The work items here that something unfinished blocks.
    pub blocked: Vec<i64>,
    /// Filters saved under a name for the team.
    pub views: Vec<View>,
    /// Work items to start new ones from.
    pub templates: Vec<Template>,
    /// How many work items each lane holds before any filter, for its limit.
    pub totals: Vec<(i64, usize)>,
}

impl Space {
    /// How many work items a lane holds, whatever the filters show of them.
    pub fn held(&self, lane_id: i64) -> usize {
        self.totals.iter().find(|(lane, _)| *lane == lane_id).map_or(0, |(_, count)| *count)
    }

    pub fn lane(&self, id: i64) -> Option<&Lane> {
        self.lanes.iter().find(|lane| lane.id == id)
    }
}

/// The open work item with its history.
pub struct Open {
    pub task: Task,
    pub history: Vec<Change>,
    /// Whether the signed-in member follows it.
    pub following: bool,
    /// The work items it is linked to, on boards the member can open.
    pub links: Vec<Linked>,
    /// How it stands to linked work items on boards the member cannot open.
    pub hidden_links: Vec<Relation>,
    /// People who left the team and still have a part of this board's work that they did.
    pub gone: Vec<User>,
    pub move_warnings: std::collections::HashMap<i64, String>,
}

/// A work item another one is linked to.
pub struct Linked {
    pub relation: Relation,
    pub task: Task,
    /// Where it opens.
    pub href: String,
    /// The name of its board when that is another board.
    pub board: Option<String>,
    pub lane: Option<Lane>,
}

/// A followed work item with what others lately did to it, newest first.
pub struct Followed {
    pub project_id: i64,
    pub key: String,
    pub title: String,
    /// The latest few changes.
    pub changes: Vec<Change>,
    /// How many older ones there are besides.
    pub more: usize,
}

/// Why the address names a work item that the page cannot open.
pub struct Missing {
    pub text: String,
    /// Where the work item is now, when it moved to another board.
    pub href: Option<String>,
}

/// A work item on the My work screen, with what its row shows about its space.
pub struct Assigned {
    pub task: Task,
    pub project: Project,
    pub lane: Option<Lane>,
    pub labels: Vec<Label>,
}

/// An open work item on the Team work screen, with why it needs a look, if it does.
pub struct Work {
    pub item: Assigned,
    /// The kind of lane it is in.
    pub kind: LaneKind,
    pub reasons: Vec<Reason>,
    /// Whole days since anything changed on it.
    pub quiet_days: i64,
    /// Whole days unfinished work has blocked it, when it is blocked.
    pub blocked_days: Option<i64>,
    /// The key of the work that has blocked it longest, when the member may know it.
    pub blocked_by: Option<String>,
}

/// The address of the Team work screen: one team or all, one part of the screen, and how
/// the open work is grouped.
pub fn work_url(team: &str, show: &str, group: &str, selection: &Selection) -> String {
    let mut pairs = Vec::new();
    if !team.is_empty() {
        pairs.push(format!("team={team}"));
    }
    if !show.is_empty() {
        pairs.push(format!("show={show}"));
    }
    if !group.is_empty() {
        pairs.push(format!("sort={group}"));
    }
    let filters = selection.filter_query();
    if !filters.is_empty() {
        pairs.push(filters);
    }
    if pairs.is_empty() { "/work".to_owned() } else { format!("/work?{}", pairs.join("&")) }
}

pub struct Data {
    pub me: User,
    /// Every account, to put names and colors to assignees.
    pub users: Vec<User>,
    /// The teams the signed-in member is on.
    pub teams: Vec<Team>,
    /// The boards of those teams, team by team.
    pub projects: Vec<Project>,
    /// Work item counts per board, loaded for the overview.
    pub stats: Vec<(i64, BoardStats)>,
    pub screen: Screen,
    pub selection: Selection,
    pub space: Option<Space>,
    pub open: Option<Open>,
    pub assigned: Vec<Assigned>,
    /// Work listed on the overview from every board: overdue work, or one status.
    pub listed: Vec<Assigned>,
    /// The teams the signed-in member is an admin of.
    pub admin_teams: Vec<i64>,
    /// Recent comments that name the member or are on their work, for My work.
    pub mentions: Vec<Mention>,
    /// What changed lately, for the activity screens.
    pub activity: Vec<Activity>,
    /// The slug of the team the overview or the activity page is narrowed to, or empty
    /// for all teams.
    pub listed_team: String,
    /// The people whose changes the activity page can be narrowed to.
    pub people: Vec<User>,
    /// The member the activity page is narrowed to.
    pub by: Option<i64>,
    /// What other people lately changed on work the member follows, for My work.
    pub followed: Vec<Followed>,
    /// Set when the address asks for a work item that is not there to open.
    pub missing: Option<Missing>,
    /// The open work of the Team work screen, soonest due first.
    pub work: Vec<Work>,
    /// How many open work items of each team need a look, for the sidebar and the overview.
    pub flagged: Vec<(i64, usize)>,
    /// The open work, on any board the member can open, that unfinished work blocks.
    pub held: Vec<i64>,
}

impl Data {
    pub fn is_admin(&self, team_id: i64) -> bool {
        self.admin_teams.contains(&team_id)
    }

    pub fn user(&self, id: Option<i64>) -> Option<&User> {
        id.and_then(|id| self.users.iter().find(|user| user.id == id))
    }

    pub fn boards_of(&self, team_id: i64) -> impl Iterator<Item = &Project> {
        self.projects.iter().filter(move |project| project.team_id == team_id)
    }

    /// How many open work items of a team need a look.
    pub fn flagged_of(&self, team_id: i64) -> usize {
        self.flagged.iter().find(|(id, _)| *id == team_id).map_or(0, |(_, count)| *count)
    }

    /// How many boards the picked team has, or all the member's teams when none is picked.
    pub fn listed_boards(&self) -> usize {
        self.projects
            .iter()
            .filter(|project| {
                self.teams
                    .iter()
                    .any(|team| team.id == project.team_id && (self.listed_team.is_empty() || team.slug == self.listed_team))
            })
            .count()
    }

    pub fn stats_of(&self, project_id: i64) -> BoardStats {
        self.stats
            .iter()
            .find(|(id, _)| *id == project_id)
            .map_or_else(BoardStats::default, |(_, stats)| *stats)
    }
}

/// How far back My work looks for changes to followed work.
const FOLLOWED_WINDOW_SECS: i64 = 14 * 24 * 60 * 60;

/// Done items completed more than this long ago leave the board unless asked for.
const DONE_WINDOW_SECS: i64 = 30 * 24 * 60 * 60;

/// Loads what a screen shows. `team` and `board` are the names in a board's address.
/// A board on a team the member is not on is reported as not found.
pub fn load(
    store: &Store,
    me: &User,
    screen: Screen,
    team: &str,
    board: &str,
    selection: &Selection,
) -> StoreResult<Data> {
    let users = store.users()?;
    let teams = store.teams_for(me.id)?;
    let projects = store.projects_for(me.id)?;
    let me = users.iter().find(|user| user.id == me.id).cloned().unwrap_or_else(|| me.clone());

    let mut space = None;
    let mut open = None;
    let mut assigned = Vec::new();
    let mut stats = Vec::new();

    let mut listed = Vec::new();
    let mut mentions = Vec::new();
    let mut activity = Vec::new();
    let mut listed_team = String::new();
    let mut people: Vec<User> = Vec::new();
    let mut by = None;
    let mut followed = Vec::new();
    let mut missing = None;
    let admin_teams = store.admin_team_ids(me.id)?;
    let with_board = |tasks: Vec<Task>| -> StoreResult<Vec<Assigned>> {
        // Each board's lanes and labels are read once, however many of its work items come.
        let mut boards: Vec<(i64, Vec<Lane>, Vec<Label>)> = Vec::new();
        let mut items = Vec::new();
        for task in tasks {
            let Some(project) = projects.iter().find(|project| project.id == task.project_id) else {
                continue;
            };
            let at = match boards.iter().position(|(id, _, _)| *id == project.id) {
                Some(at) => at,
                None => {
                    boards.push((project.id, store.lanes(project.id)?, store.labels(project.id)?));
                    boards.len() - 1
                }
            };
            let lane = boards[at].1.iter().find(|lane| lane.id == task.lane_id).cloned();
            let labels = boards[at].2.clone();
            items.push(Assigned { task, project: project.clone(), lane, labels });
        }
        Ok(items)
    };

    // What needs a look, team by team. Every screen says how much there is.
    let today = format::today().to_string();
    let moment = now();
    let unfinished = store.open_work(me.id, None)?;
    let mut flagged: Vec<(i64, usize)> = teams.iter().map(|team| (team.id, 0)).collect();
    for item in unfinished.iter().filter(|item| !item.reasons(&today, moment).is_empty()) {
        let team_id = projects.iter().find(|project| project.id == item.task.project_id).map(|project| project.team_id);
        if let Some(entry) = flagged.iter_mut().find(|(id, _)| Some(*id) == team_id) {
            entry.1 += 1;
        }
    }
    let held: Vec<i64> = unfinished.iter().filter(|item| item.blocked_since.is_some()).map(|item| item.task.id).collect();
    let mut work = Vec::new();

    match screen {
        Screen::Overview => {
            stats = store.board_stats(me.id)?;
            let only = teams.iter().find(|other| other.slug == team);
            listed_team = only.map_or_else(String::new, |team| team.slug.clone());
            let team_id = only.map(|team| team.id);
            let limit = if selection.older { i64::MAX } else { 200 };
            listed = with_board(match LaneKind::parse(&selection.show) {
                Some(kind) => store.work_of_kind(me.id, kind, team_id, limit)?,
                None => store.overdue(me.id, team_id, None, limit)?,
            })?;
        }
        Screen::Page | Screen::Gone => {}
        Screen::Team => {
            let only = teams.iter().find(|other| other.slug == team);
            listed_team = only.map_or_else(String::new, |team| team.slug.clone());
            for team in teams.iter().filter(|team| only.is_none_or(|only| only.id == team.id)) {
                for member in store.team_members(team.id)? {
                    if !people.iter().any(|known| known.id == member.user.id) {
                        people.push(member.user);
                    }
                }
            }
            people.sort_by_key(|user| user.name.to_lowercase());
            // Keep the facts keyed by task so grouping large teams stays linear.
            let mut facts = std::collections::HashMap::with_capacity(unfinished.len());
            let tasks = unfinished.into_iter().map(|item| {
                let reasons = item.reasons(&today, moment);
                let quiet = item.quiet_days(moment);
                let blocked = item.blocked_days(moment);
                facts.insert(item.task.id, (item.lane, reasons, quiet, blocked, item.blocked_by));
                item.task
            }).collect();
            for item in with_board(tasks)? {
                if only.is_some_and(|only| only.id != item.project.team_id) {
                    continue;
                }
                if let Some((kind, reasons, quiet_days, blocked_days, blocked_by)) = facts.remove(&item.task.id) {
                    work.push(Work { item, kind, reasons, quiet_days, blocked_days, blocked_by });
                }
            }
        }
        Screen::Feed => {
            let only = teams.iter().find(|other| other.slug == team);
            listed_team = only.map_or_else(String::new, |team| team.slug.clone());
            for team in teams.iter().filter(|team| only.is_none_or(|only| only.id == team.id)) {
                for member in store.team_members(team.id)? {
                    if !people.iter().any(|known| known.id == member.user.id) {
                        people.push(member.user);
                    }
                }
            }
            people.sort_by_key(|user| user.name.to_lowercase());
            by = selection.people.first().copied().filter(|id| people.iter().any(|user| user.id == *id));
            let filter = ActivityFilter { team_id: only.map(|team| team.id), by, ..ActivityFilter::default() };
            activity = store.activity(me.id, &filter, 200)?;
        }
        Screen::Home => {
            assigned = with_board(store.assigned_to(me.id)?)?;
            mentions = store.mentions(me.id, 12)?;
            let filter = ActivityFilter {
                followed_by: Some(me.id),
                since: Some(now() - FOLLOWED_WINDOW_SECS),
                ..ActivityFilter::default()
            };
            for item in store.activity(me.id, &filter, 300)? {
                // What the member did, or an agent with their token, is no news to them.
                if item.change.user_id == Some(me.id) {
                    continue;
                }
                let at = match followed.iter().position(|known: &Followed| known.key == item.key) {
                    Some(at) => at,
                    None => {
                        followed.push(Followed {
                            project_id: item.project_id,
                            key: item.key,
                            title: item.title,
                            changes: Vec::new(),
                            more: 0,
                        });
                        followed.len() - 1
                    }
                };
                if followed[at].changes.len() < 3 {
                    followed[at].changes.push(item.change);
                } else {
                    followed[at].more += 1;
                }
            }
            followed.truncate(10);
        }
        Screen::Board | Screen::List | Screen::Archive | Screen::Activity => {
            let project = projects
                .iter()
                .find(|project| project.team_slug == team && project.slug == board)
                .cloned()
                .ok_or(StoreError::NotFound("Board"))?;
            let lanes = store.lanes(project.id)?;
            let labels = store.labels(project.id)?;
            let members = store.team_members(project.team_id)?.into_iter().map(|member| member.user).collect();
            let mut tasks = store.tasks(project.id, screen == Screen::Archive)?;
            if screen == Screen::Activity {
                let filter = ActivityFilter { project_id: Some(project.id), ..ActivityFilter::default() };
                activity = store.activity(me.id, &filter, 200)?;
            }

            if !selection.task.is_empty()
                && let Ok(task) = store.task_by_key(&selection.task)
                && task.project_id == project.id
            {
                let history = store.history_for(me.id, task.id)?;
                let following = store.is_following(me.id, task.id)?;
                let mut links = Vec::new();
                let mut hidden_links = Vec::new();
                for link in store.links(task.id)? {
                    let Some(home) = projects.iter().find(|other| other.id == link.task.project_id) else {
                        hidden_links.push(link.relation);
                        continue;
                    };
                    links.push(Linked {
                        relation: link.relation,
                        href: task_url(home, &link.task),
                        board: (home.id != project.id).then(|| home.name.clone()),
                        lane: store.lane(link.task.lane_id).ok(),
                        task: link.task,
                    });
                }
                let gone = if task.shared() { store.people_gone(task.project_id)? } else { Vec::new() };
                let move_warnings = store.move_warnings(me.id, &task)?;
                open = Some(Open { task, history, following, links, hidden_links, gone, move_warnings });
            } else if !selection.task.is_empty() {
                let key = selection.task.trim().to_uppercase();
                let elsewhere = store.task_by_key(&selection.task).ok().and_then(|task| {
                    let home = projects.iter().find(|other| other.id == task.project_id)?;
                    Some((home.name.clone(), task_url(home, &task)))
                });
                missing = Some(match (elsewhere, store.removal(&key)?) {
                    (Some((board, href)), _) => {
                        Missing { text: format!("{key} is on the board {board} now."), href: Some(href) }
                    }
                    (None, Some((home, who, at))) if home == project.id => {
                        let day = match format::day_label(at) {
                            day if day == "Today" || day == "Yesterday" => day.to_lowercase(),
                            day => format!("on {day}"),
                        };
                        Missing {
                            text: format!(
                                "{key} was deleted for good{} {day}. Activity still has the line.",
                                who.map_or_else(String::new, |name| format!(" by {name}")),
                            ),
                            href: None,
                        }
                    }
                    _ => Missing {
                        text: format!("There is no work item {key} on a board you can open. It may have been deleted."),
                        href: None,
                    },
                });
            }

            let open_key = open.as_ref().map(|open: &Open| open.task.id);
            let blocked = store.blocked_ids(project.id)?;
            // Finished work is not held up by anything any more.
            let held = |task: &Task| {
                blocked.contains(&task.id)
                    && lanes.iter().any(|lane| lane.id == task.lane_id && lane.kind != LaneKind::Done)
            };
            let totals: Vec<(i64, usize)> = lanes
                .iter()
                .map(|lane| (lane.id, tasks.iter().filter(|task| task.lane_id == lane.id).count()))
                .collect();
            tasks.retain(|task| {
                (selection.admits(task) && (!selection.blocked || held(task))) || Some(task.id) == open_key
            });
            let mut hidden_done = 0;
            if screen != Screen::Archive && !selection.older {
                let cutoff = now() - DONE_WINDOW_SECS;
                let open_id = open.as_ref().map(|open: &Open| open.task.id);
                tasks.retain(|task| {
                    let old = task.completed_at.is_some_and(|at| at < cutoff) && Some(task.id) != open_id;
                    hidden_done += usize::from(old);
                    !old
                });
            }
            let views = store.views(project.id)?;
            let templates = store.templates(project.id)?;
            space = Some(Space { project, lanes, labels, tasks, hidden_done, members, blocked, views, templates, totals });
        }
    }

    Ok(Data {
        me,
        users,
        teams,
        projects,
        stats,
        screen,
        selection: selection.clone(),
        space,
        open,
        assigned,
        listed,
        admin_teams,
        mentions,
        activity,
        listed_team,
        people,
        by,
        followed,
        missing,
        work,
        flagged,
        held,
    })
}
