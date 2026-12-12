//! Everything the application reads and writes, and every rule about it.
//!
//! The web pages, the JSON API, and the MCP server all go through [`Store`], so a work
//! item behaves the same no matter who changes it. Each change to a work item is written
//! to its history, and every write notifies open pages so they render again.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rand::Rng;

use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use crate::{
    db,
    sql::{self, Connection, OptionalExtension, Row, params},
    model::{
        ApiToken, Appearance, BLOCKED_DAYS, BOARD_ICONS, Change, Label, Lane, LaneKind, MAX_THEME_COLORS, Member,
        PALETTE, Parked, Part, Priority, Project, QUIET_DOING_DAYS, QUIET_TODO_DAYS, Reason, Role, Task, TaskKind, Team, Template,
        Theme, User, View, normalize_color, slugify,
    },
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0} not found")]
    NotFound(&'static str),
    /// The request cannot be carried out. The message is safe to show.
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Db(#[from] sql::Error),
}

pub type StoreResult<T> = Result<T, StoreError>;

fn invalid<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(StoreError::Invalid(message.into()))
}

/// Tells open pages that something changed.
#[derive(Clone, Copy, Debug)]
pub struct Notice {
    /// The space whose work items changed, or `None` when every page should refresh, for
    /// example after a space is renamed or a member joins.
    pub project_id: Option<i64>,
}

impl Notice {
    /// Whether a page showing `project_id` should render again.
    pub fn concerns(self, project_id: i64) -> bool {
        self.project_id.is_none_or(|id| id == project_id)
    }
}

/// Who is making a change, for the history.
#[derive(Clone, Copy, Debug)]
pub struct Actor {
    pub user_id: i64,
    /// Whether an agent acts for the user, through the MCP server.
    pub agent: bool,
}

impl Actor {
    pub fn user(user_id: i64) -> Self {
        Self { user_id, agent: false }
    }

    pub fn agent(user_id: i64) -> Self {
        Self { user_id, agent: true }
    }
}

/// The fields of a new work item. Only the title is required.
#[derive(Clone, Debug, Default)]
pub struct NewTask {
    pub title: String,
    pub notes: String,
    /// Defaults to the first To do lane, or the first lane.
    pub lane_id: Option<i64>,
    pub priority: Option<Priority>,
    pub kind: Option<TaskKind>,
    pub due: Option<String>,
    pub assignee_id: Option<i64>,
    /// The people who each do this work for themselves. Not together with an assignee.
    pub people: Vec<i64>,
    pub label_ids: Vec<i64>,
    /// Put it at the top of the lane instead of the bottom.
    pub top: bool,
}

/// A partial update. `None` leaves a field as it is.
#[derive(Clone, Debug, Default)]
pub struct TaskPatch {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub lane_id: Option<i64>,
    pub priority: Option<Priority>,
    pub kind: Option<TaskKind>,
    pub due: Option<Option<String>>,
    pub assignee_id: Option<Option<i64>>,
    /// The people who each do this work for themselves. Those who stay keep what they
    /// have done. An empty list makes it ordinary work again.
    pub people: Option<Vec<i64>>,
    pub label_ids: Option<Vec<i64>>,
    pub archived: Option<bool>,
    /// `true` parks the work, `false` takes it out of parking.
    pub parked: Option<bool>,
    /// The day to look at parked work again, or `None` for no day.
    pub parked_until: Option<Option<String>>,
    /// What parked work waits for.
    pub parked_note: Option<String>,
}

/// A whole space to create in one go, used by imports.
#[derive(Clone, Debug, Default)]
pub struct ImportProject {
    pub icon: String,
    pub theme: Theme,
    pub name: String,
    /// The key the board had where it was exported. It is kept when no board here uses it.
    pub key: Option<String>,
    pub lanes: Vec<(String, LaneKind)>,
    /// How many work items each lane should hold at most, in the order of `lanes`. A
    /// lane the list does not reach has no limit.
    pub limits: Vec<Option<i64>>,
    pub labels: Vec<(String, String)>,
    pub tasks: Vec<ImportTask>,
    pub views: Vec<ImportView>,
    pub templates: Vec<ImportTemplate>,
}

/// A saved view of an imported board.
#[derive(Clone, Debug, Default)]
pub struct ImportView {
    pub name: String,
    /// Indexes into [`ImportProject::labels`].
    pub labels: Vec<usize>,
    /// Emails of the people whose work the view shows. `unassigned` stands for nobody.
    pub assignees: Vec<String>,
    pub priorities: Vec<Priority>,
    pub kinds: Vec<TaskKind>,
    /// `overdue`, `week`, `none`, or empty for any date.
    pub due: String,
    pub blocked: bool,
    pub parked: Option<bool>,
    pub for_each_person: Option<bool>,
}

/// A template of an imported board.
#[derive(Clone, Debug, Default)]
pub struct ImportTemplate {
    pub name: String,
    pub title: String,
    pub notes: String,
    pub kind: Option<TaskKind>,
    pub priority: Option<Priority>,
    /// Indexes into [`ImportProject::labels`].
    pub labels: Vec<usize>,
}

/// What a view's filter on people holds for work that is nobody's.
const UNASSIGNED: i64 = -1;

#[derive(Clone, Debug, Default)]
pub struct ImportTask {
    /// The number the work item had where it was exported, like 12 for `WEB-12`.
    pub number: Option<i64>,
    pub title: String,
    pub notes: String,
    /// Index into [`ImportProject::lanes`].
    pub lane: usize,
    /// Indexes into [`ImportProject::labels`].
    pub labels: Vec<usize>,
    pub due: Option<String>,
    pub priority: Option<Priority>,
    pub kind: Option<TaskKind>,
    /// The assignee's email. It is kept when that person is on the team.
    pub assignee: Option<String>,
    /// The people who each do this work for themselves, by email, with when each one
    /// finished their part. Those on the team are kept.
    pub people: Vec<(String, Option<i64>)>,
    pub archived: bool,
    /// Set when the work was parked where it was exported.
    pub parked: Option<Parked>,
    /// Comments as `(author, text, unix time)`.
    pub comments: Vec<(String, String, i64)>,
    /// Links from this work item to others of the same import, as the kind (`blocks` or
    /// `relates`) and the other one's exported number.
    pub links: Vec<(String, i64)>,
}

pub struct Store {
    conn: Mutex<Connection>,
    notices: broadcast::Sender<Notice>,
    /// Secrets waiting to be shown once: who may see each, the secret, and since when.
    once: Mutex<HashMap<String, (i64, String, Instant)>>,
}

/// How long a secret waits to be shown before it is dropped unseen.
const ONCE_WAIT: Duration = Duration::from_secs(120);

const USER_COLUMNS: &str = "id, name, email, role, color, disabled_at";

const PROJECT_SELECT: &str = "
    SELECT p.id, p.key, p.name, p.icon, p.theme, p.team_id, m.slug, p.slug
    FROM projects p JOIN teams m ON m.id = p.team_id";

/// Limits a query over `projects p` to the boards of teams the user is on.
const ON_MY_TEAMS: &str = "p.team_id IN (SELECT team_id FROM team_members WHERE user_id = ?1)";

/// A change's field as readers get it. The second work item's line of a link is stored
/// under a name of its own and reads like the first one's.
const FIELD: &str = "CASE c.field WHEN 'linked' THEN 'link' WHEN 'unlinked' THEN 'unlink' ELSE c.field END";

/// A comment that came in with an imported board is older than its work item here. It
/// stays on the work item with its own date, and is not something that happened on the
/// board, so the feed of what happened leaves it out.
const HAPPENED_HERE: &str = "c.created_at >= t.created_at";

/// Who is reading a change, which decides the linked work items they may be told of.
#[derive(Clone, Copy)]
enum Reader {
    Member(i64),
    /// Anyone on this team, as when a board is exported.
    Team(i64),
}

/// What stands in for the key of a linked work item the reader may not see.
pub const ELSEWHERE: &str = "a work item on another team's board";

/// The team whose board a key is on, or was on before the work item moved or was deleted.
fn team_of_key(conn: &Connection, key: &str) -> StoreResult<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT p.team_id FROM tasks t JOIN projects p ON p.id = t.project_id
             WHERE p.key || '-' || t.number = UPPER(?1)
             UNION ALL
             SELECT p.team_id FROM task_keys k JOIN tasks t ON t.id = k.task_id
             JOIN projects p ON p.id = t.project_id WHERE UPPER(k.key) = UPPER(?1)
             UNION ALL
             SELECT p.team_id FROM removals r JOIN projects p ON p.id = r.project_id
             WHERE UPPER(r.key) = UPPER(?1)
             LIMIT 1",
            [key],
            |row| row.get(0),
        )
        .optional()?)
}

/// Takes out of a change what its reader may not see: the key of a linked work item on
/// a board of a team they are not on. A link is recorded on both work items, and one of
/// them can be on a board the reader cannot open.
fn veil(conn: &Connection, reader: Reader, change: &mut Change) -> StoreResult<()> {
    let key = match change.field.as_str() {
        "link" => change.to.as_deref().and_then(|text| text.rsplit(' ').next()),
        "unlink" => change.from.as_deref(),
        _ => return Ok(()),
    };
    let Some(key) = key.map(str::to_owned) else {
        return Ok(());
    };
    let seen = match (team_of_key(conn, &key)?, reader) {
        (None, _) => false,
        (Some(team), Reader::Team(own)) => team == own,
        (Some(team), Reader::Member(user)) => conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM team_members WHERE team_id = ?1 AND user_id = ?2)",
            [team, user],
            |row| row.get(0),
        )?,
    };
    if !seen {
        if change.field == "link" {
            change.to = change.to.take().map(|text| match text.strip_suffix(key.as_str()) {
                Some(phrase) => format!("{phrase}{ELSEWHERE}"),
                None => ELSEWHERE.to_owned(),
            });
        } else {
            change.from = Some(ELSEWHERE.to_owned());
        }
    }
    Ok(())
}

/// How many work items a board has in each kind of lane, for the overview.
#[derive(Clone, Copy, Debug, Default)]
pub struct BoardStats {
    pub backlog: i64,
    pub todo: i64,
    pub doing: i64,
    pub done: i64,
    /// Unfinished work items whose due date has passed.
    pub overdue: i64,
}

/// An unfinished work item with what decides whether it needs a look.
#[derive(Clone, Debug)]
pub struct OpenWork {
    pub task: Task,
    /// The kind of lane it is in: backlog, to do, or in progress.
    pub lane: LaneKind,
    /// Since when unfinished work has blocked it.
    pub blocked_since: Option<i64>,
    /// The key of the unfinished work that has blocked it longest, when that is on a
    /// board the asker can open.
    pub blocked_by: Option<String>,
}

const DAY_SECS: i64 = 24 * 60 * 60;

impl OpenWork {
    /// Whole days since anything changed on it.
    pub fn quiet_days(&self, now: i64) -> i64 {
        (now - self.task.updated_at).max(0) / DAY_SECS
    }

    /// Whole days it has been blocked, when it is.
    pub fn blocked_days(&self, now: i64) -> Option<i64> {
        self.blocked_since.map(|since| (now - since).max(0) / DAY_SECS)
    }

    /// Why it needs a look, if it does. `today` is a `YYYY-MM-DD` date.
    pub fn reasons(&self, today: &str, now: i64) -> Vec<Reason> {
        let task = &self.task;
        let parked = task.parked.as_ref().map(|parked| parked.over(today, now));
        let active = matches!(self.lane, LaneKind::Todo | LaneKind::Doing);
        let mut reasons = Vec::new();
        if task.due.as_deref().is_some_and(|due| due < today) {
            reasons.push(Reason::Overdue);
        }
        // Parked work is off the list until it is time to look again, except that a date
        // that has passed always shows.
        if parked == Some(false) {
            return reasons;
        }
        if active && task.unowned() {
            reasons.push(Reason::Unowned);
        }
        let quiet = self.quiet_days(now);
        if (self.lane == LaneKind::Doing && quiet >= QUIET_DOING_DAYS)
            || (self.lane == LaneKind::Todo && quiet >= QUIET_TODO_DAYS)
        {
            reasons.push(Reason::Quiet);
        }
        if self.blocked_days(now).is_some_and(|days| days >= BLOCKED_DAYS) {
            reasons.push(Reason::Blocked);
        }
        if active && task.due.is_none() && matches!(task.priority, Priority::High | Priority::Urgent) {
            reasons.push(Reason::Undated);
        }
        if parked == Some(true) {
            reasons.push(Reason::Parked);
        }
        reasons
    }
}

const TASK_SELECT: &str = "
    SELECT t.id, t.project_id, p.key, t.number, t.title, t.notes, t.lane_id, t.position,
           t.priority, t.kind, t.due, t.assignee_id, t.created_at, t.updated_at,
           t.completed_at, t.archived_at,
           (SELECT group_concat(label_id) FROM task_labels WHERE task_id = t.id),
           (SELECT count(*) FROM task_changes WHERE task_id = t.id AND field = 'comment'),
           t.parked_at, t.parked_until, t.parked_note,
           (SELECT group_concat(tp.user_id || ':' || coalesce(tp.done_at, 0)) FROM task_parts tp WHERE tp.task_id = t.id)
    FROM tasks t JOIN projects p ON p.id = t.project_id";

/// Title and notes edits by the same person within this many seconds share one history
/// entry, so typing does not flood the history.
const MERGE_WINDOW_SECS: i64 = 60;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

fn user_row(row: &Row<'_>) -> sql::Result<User> {
    let role: String = row.get(3)?;
    let disabled_at: Option<i64> = row.get(5)?;
    Ok(User {
        id: row.get(0)?,
        name: row.get(1)?,
        email: row.get(2)?,
        role: if role == "owner" { Role::Owner } else { Role::Member },
        color: row.get(4)?,
        disabled: disabled_at.is_some(),
    })
}

fn project_row(row: &Row<'_>) -> sql::Result<Project> {
    let theme: String = row.get(4)?;
    Ok(Project {
        id: row.get(0)?,
        key: row.get(1)?,
        name: row.get(2)?,
        icon: row.get(3)?,
        theme: serde_json::from_str(&theme).unwrap_or_default(),
        team_id: row.get(5)?,
        team_slug: row.get(6)?,
        slug: row.get(7)?,
    })
}

fn lane_row(row: &Row<'_>) -> sql::Result<Lane> {
    let kind: String = row.get(3)?;
    Ok(Lane {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        kind: LaneKind::parse(&kind).unwrap_or(LaneKind::Todo),
        limit: row.get(4)?,
    })
}

fn view_row(row: &Row<'_>) -> sql::Result<View> {
    Ok(View { id: row.get(0)?, project_id: row.get(1)?, name: row.get(2)?, query: row.get(3)? })
}

fn template_row(row: &Row<'_>) -> sql::Result<Template> {
    let kind: String = row.get(5)?;
    let priority: String = row.get(6)?;
    let labels: String = row.get(7)?;
    Ok(Template {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        title: row.get(3)?,
        notes: row.get(4)?,
        kind: TaskKind::parse(&kind).unwrap_or(TaskKind::Task),
        priority: Priority::parse(&priority).unwrap_or(Priority::None),
        label_ids: labels.split(',').filter_map(|id| id.parse().ok()).collect(),
    })
}

const VIEW_COLUMNS: &str = "id, project_id, name, query";
const TEMPLATE_COLUMNS: &str = "id, project_id, name, title, notes, kind, priority, labels";

/// The most views and the most templates a board keeps.
const MAX_SAVED: usize = 30;

fn label_row(row: &Row<'_>) -> sql::Result<Label> {
    Ok(Label {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        color: row.get(3)?,
    })
}

fn task_row(row: &Row<'_>) -> sql::Result<Task> {
    let priority: String = row.get(8)?;
    let kind: String = row.get(9)?;
    let label_ids: Option<String> = row.get(16)?;
    let parked_at: Option<i64> = row.get(18)?;
    let parked = match parked_at {
        Some(at) => Some(Parked { at, until: row.get(19)?, note: row.get(20)? }),
        None => None,
    };
    // Each part is `user:when`, with 0 for a part that is still to do.
    let parts: Option<String> = row.get(21)?;
    let mut parts: Vec<Part> = parts
        .unwrap_or_default()
        .split(',')
        .filter_map(|part| {
            let (user, done) = part.split_once(':')?;
            let done: i64 = done.parse().ok()?;
            Some(Part { user_id: user.parse().ok()?, done_at: (done > 0).then_some(done) })
        })
        .collect();
    parts.sort_by_key(|part| part.user_id);
    Ok(Task {
        id: row.get(0)?,
        project_id: row.get(1)?,
        project_key: row.get(2)?,
        number: row.get(3)?,
        title: row.get(4)?,
        notes: row.get(5)?,
        lane_id: row.get(6)?,
        position: row.get(7)?,
        priority: Priority::parse(&priority).unwrap_or(Priority::None),
        kind: TaskKind::parse(&kind).unwrap_or(TaskKind::Task),
        due: row.get(10)?,
        assignee_id: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        completed_at: row.get(14)?,
        archived_at: row.get(15)?,
        label_ids: label_ids
            .map(|ids| ids.split(',').filter_map(|id| id.parse().ok()).collect())
            .unwrap_or_default(),
        comment_count: row.get(17)?,
        parked,
        parts,
    })
}

/// Remove hidden overrides that can make displayed words disagree with search
/// and history. Preserve meaningful joiners in emoji and non-Latin scripts.
fn readable_text(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut out = String::with_capacity(text.len());
    let joins = |c: char| !c.is_ascii() && !c.is_whitespace() && !matches!(c, '\u{200b}'..='\u{200f}');
    while let Some(c) = chars.next() {
        match c {
            '\u{200b}' | '\u{2060}' | '\u{feff}' | '\u{202a}'..='\u{202e}' => continue,
            '\u{200c}' | '\u{200d}' if !out.ends_with(joins) || !chars.peek().is_some_and(|c| joins(*c)) => continue,
            _ => out.push(c),
        }
    }
    out
}

/// Ignore invisible formatting at the edges, keeping joiners and variation
/// selectors inside names, emoji and comments. A trailing emoji selector matters.
fn trim_visible(text: &str) -> &str {
    let invisible = |c: char| {
        c.is_whitespace() || c.is_control() || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180b}'..='\u{180f}' |
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' |
            '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}'
        )
    };
    text.trim_start_matches(invisible)
        .trim_end_matches(|c| invisible(c) && !matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}'))
}

/// Trims a required single-line text field and checks its length.
fn clean(value: &str, what: &str, max: usize) -> StoreResult<String> {
    let value = trim_visible(&readable_text(value)).split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() {
        return invalid(format!("{what} cannot be empty."));
    }
    if value.chars().count() > max {
        return invalid(format!("{what} is longer than {max} characters."));
    }
    Ok(value)
}

/// The same for the name of a person, a team, or a board, which also needs something to
/// be called by: a name of punctuation alone makes an address and initials of nothing.
fn clean_name(value: &str, what: &str, max: usize) -> StoreResult<String> {
    let value = clean(value, what, max)?;
    if !value.chars().any(char::is_alphanumeric) {
        return invalid(format!("{what} needs at least one letter or number."));
    }
    Ok(value)
}

/// Checks a `YYYY-MM-DD` date.
fn clean_date(value: &str) -> StoreResult<String> {
    let value = value.trim();
    match value.parse::<jiff::civil::Date>() {
        // A year far from now is a slip of the hand, not a plan.
        Ok(date) if !(2000..=2100).contains(&date.year()) => {
            invalid(format!("'{value}' is too far away. A date is between 2000-01-01 and 2100-12-31."))
        }
        Ok(date) => Ok(date.to_string()),
        Err(_) => invalid(format!("'{value}' is not a YYYY-MM-DD date.")),
    }
}

fn clean_key(key: &str) -> StoreResult<String> {
    let key = key.trim().to_ascii_uppercase();
    let valid = (2..=6).contains(&key.len())
        && key.starts_with(|c: char| c.is_ascii_uppercase())
        && key.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    if valid {
        Ok(key)
    } else {
        invalid("A key is 2 to 6 letters or digits and starts with a letter, like WEB.")
    }
}

/// Proposes a key for a space name: initials for several words, else the first letters.
pub fn suggest_key(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| word.starts_with(|c: char| c.is_ascii_alphabetic()))
        .collect();
    let key: String = if words.len() >= 2 {
        words.iter().filter_map(|word| word.chars().next()).take(4).collect()
    } else {
        words.first().copied().unwrap_or("").chars().take(3).collect()
    };
    let key = key.to_ascii_uppercase();
    if key.len() >= 2 { key } else { "KAN".to_owned() }
}

fn clean_theme(theme: &Theme) -> StoreResult<Theme> {
    if theme.colors.is_empty() || theme.colors.len() > MAX_THEME_COLORS {
        return invalid(format!("A theme has one to {MAX_THEME_COLORS} colors."));
    }
    let colors = theme
        .colors
        .iter()
        .map(|color| {
            normalize_color(color)
                .ok_or_else(|| StoreError::Invalid(format!("'{color}' is not a #RRGGBB color.")))
        })
        .collect::<StoreResult<Vec<_>>>()?;
    Ok(Theme {
        colors,
        intensity: theme.intensity.min(100),
        grain: theme.grain.min(100),
    })
}

fn hash_secret(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn random_hex(bytes: usize) -> String {
    let mut rng = rand::rng();
    (0..bytes).map(|_| format!("{:02x}", rng.random::<u8>())).collect()
}

/// Writes one history entry. Title and notes edits merge into a recent entry by the
/// same person instead of adding one.
fn record(
    conn: &Connection,
    task_id: i64,
    actor: Actor,
    field: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> sql::Result<()> {
    let at = now();
    if matches!(field, "title" | "notes") {
        let last: Option<(i64, String, Option<i64>, bool, i64)> = conn
            .query_row(
                "SELECT id, field, user_id, agent, created_at FROM task_changes
                 WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
                [task_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()?;
        if let Some((id, last_field, user_id, agent, created_at)) = last
            && last_field == field
            && user_id == Some(actor.user_id)
            && agent == actor.agent
            && at - created_at <= MERGE_WINDOW_SECS
        {
            conn.execute(
                "UPDATE task_changes SET to_value = ?2, created_at = ?3 WHERE id = ?1",
                params![id, to, at],
            )?;
            return Ok(());
        }
    }
    conn.execute(
        "INSERT INTO task_changes (task_id, user_id, agent, field, from_value, to_value, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![task_id, actor.user_id, actor.agent, field, from, to, at],
    )?;
    Ok(())
}

fn get_task(conn: &Connection, id: i64) -> StoreResult<Task> {
    conn.query_row(&format!("{TASK_SELECT} WHERE t.id = ?1"), [id], task_row)
        .optional()?
        .ok_or(StoreError::NotFound("Work item"))
}

/// The checklist items of a description, top to bottom: whether each is ticked, and its
/// text. Items inside a code block do not count.
pub fn checklist_items(notes: &str) -> Vec<(bool, String)> {
    let mut items = Vec::new();
    let mut fenced = false;
    for line in notes.split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        }
        let item = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
            .or_else(|| {
                let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
                (digits > 0)
                    .then(|| &trimmed[digits..])
                    .and_then(|rest| rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")))
            })
            .map(str::trim_start);
        let Some(rest) = item.filter(|_| !fenced) else { continue };
        match rest.get(..3) {
            Some("[ ]") => items.push((false, rest[3..].trim().to_owned())),
            Some("[x]" | "[X]") => items.push((true, rest[3..].trim().to_owned())),
            _ => {}
        }
    }
    items
}

/// The same description with every checklist box empty, as a template keeps it.
pub fn unticked(notes: &str) -> String {
    let mut fenced = false;
    notes
        .split('\n')
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                fenced = !fenced;
            }
            let rest = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("+ "))
                .or_else(|| {
                    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
                    (digits > 0)
                        .then(|| &trimmed[digits..])
                        .and_then(|rest| rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")))
                })
                .map(str::trim_start);
            match rest {
                Some(rest) if !fenced && matches!(rest.get(..3), Some("[x]" | "[X]")) => {
                    let at = line.len() - rest.len();
                    format!("{}[ ]{}", &line[..at], &line[at + 3..])
                }
                _ => line.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// How many checklist items a description has ticked, and how many it has.
pub fn checklist(notes: &str) -> (usize, usize) {
    let items = checklist_items(notes);
    (items.iter().filter(|(done, _)| *done).count(), items.len())
}

/// The lane that takes over a deleted lane's work items: the nearest lane that means the
/// same, so the work keeps its status, and else the lane next to it.
pub fn heir(lanes: &[Lane], id: i64) -> Option<&Lane> {
    let at = lanes.iter().position(|lane| lane.id == id)?;
    let kind = lanes[at].kind;
    let near = |same: bool| {
        lanes
            .iter()
            .enumerate()
            .filter(|(index, lane)| *index != at && (!same || lane.kind == kind))
            // The closest one, and of two as close the one to the left.
            .min_by_key(|(index, _)| (index.abs_diff(at), *index > at))
            .map(|(_, lane)| lane)
    };
    near(true).or_else(|| near(false))
}

/// One change to a work item, with what it was made to, for the activity feed.
pub struct Activity {
    pub project_id: i64,
    /// The work item's key, like `WEB-12`.
    pub key: String,
    pub title: String,
    /// The work item was deleted for good, and this line is what is left of it.
    pub gone: bool,
    pub change: Change,
}

/// How one work item stands to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Blocks,
    BlockedBy,
    RelatesTo,
}

impl Relation {
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().replace([' ', '-'], "_").as_str() {
            "blocks" => Some(Self::Blocks),
            "blocked_by" | "is_blocked_by" => Some(Self::BlockedBy),
            "relates_to" | "relates" | "related_to" => Some(Self::RelatesTo),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocks => "blocks",
            Self::BlockedBy => "blocked_by",
            Self::RelatesTo => "relates_to",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Blocks => "Blocks",
            Self::BlockedBy => "Blocked by",
            Self::RelatesTo => "Relates to",
        }
    }

    /// As it reads in a sentence: "this blocks WEB-2".
    fn phrase(self) -> &'static str {
        match self {
            Self::Blocks => "blocks",
            Self::BlockedBy => "is blocked by",
            Self::RelatesTo => "relates to",
        }
    }

    /// The same link seen from the other work item.
    fn reversed(self) -> Self {
        match self {
            Self::Blocks => Self::BlockedBy,
            Self::BlockedBy => Self::Blocks,
            Self::RelatesTo => Self::RelatesTo,
        }
    }
}

/// A link from one work item to another, as seen from the first.
pub struct Link {
    pub relation: Relation,
    pub task: Task,
}

/// Which changes an activity page asks for. Nothing set asks for all of them.
#[derive(Clone, Copy, Debug, Default)]
pub struct ActivityFilter {
    pub project_id: Option<i64>,
    pub team_id: Option<i64>,
    /// Only changes this member made.
    pub by: Option<i64>,
    /// Only changes at or after this moment.
    pub since: Option<i64>,
    /// Only changes older than the one with this id, to continue a page.
    pub before: Option<i64>,
    /// Only changes to work items this member follows.
    pub followed_by: Option<i64>,
}

/// A comment a member should see: it names them, or it is on their work.
pub struct Mention {
    pub task: Task,
    pub change: Change,
    /// Whether the comment names the member with `@`.
    pub named: bool,
}

/// Whether a text names a person with `@`: their full name, first name, or email.
pub fn names(text: &str, name: &str, email: &str) -> bool {
    let text = text.to_lowercase();
    let name = name.trim().to_lowercase();
    let email = email.trim().to_lowercase();
    let first = name.split_whitespace().next().unwrap_or("").to_owned();
    let local = email.split('@').next().unwrap_or("").to_owned();
    [name, email, first, local].iter().filter(|word| !word.is_empty()).any(|word| {
        let wanted = format!("@{word}");
        text.match_indices(&wanted).any(|(at, _)| {
            // "@Sam" does not name Samantha.
            !text[at + wanted.len()..].chars().next().is_some_and(char::is_alphanumeric)
        })
    })
}

/// Whether a user is on the team of a board.
fn on_board(conn: &Connection, project_id: i64, user_id: i64) -> StoreResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM team_members m JOIN projects p ON p.team_id = m.team_id
                        WHERE p.id = ?1 AND m.user_id = ?2)",
        [project_id, user_id],
        |row| row.get(0),
    )?)
}

/// The work item a comment is on, and who wrote it.
fn comment_of(conn: &Connection, change_id: i64) -> StoreResult<(i64, Option<i64>)> {
    conn.query_row(
        "SELECT task_id, user_id FROM task_changes WHERE id = ?1 AND field = 'comment'",
        [change_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()?
    .ok_or(StoreError::NotFound("Comment"))
}

fn get_lane(conn: &Connection, id: i64) -> StoreResult<Lane> {
    conn.query_row(
        "SELECT id, project_id, name, kind, wip_limit FROM lanes WHERE id = ?1",
        [id],
        lane_row,
    )
    .optional()?
    .ok_or(StoreError::NotFound("Lane"))
}

fn get_lanes(conn: &Connection, project_id: i64) -> sql::Result<Vec<Lane>> {
    conn.prepare(
        "SELECT id, project_id, name, kind, wip_limit FROM lanes WHERE project_id = ?1
         ORDER BY position, id",
    )?
    .query_map([project_id], lane_row)?
    .collect()
}

fn get_labels(conn: &Connection, project_id: i64) -> sql::Result<Vec<Label>> {
    conn.prepare(
        "SELECT id, project_id, name, color FROM labels WHERE project_id = ?1
         ORDER BY LOWER(name), id",
    )?
    .query_map([project_id], label_row)?
    .collect()
}

fn user_name(conn: &Connection, id: Option<i64>) -> sql::Result<Option<String>> {
    let Some(id) = id else { return Ok(None) };
    conn.query_row("SELECT name FROM users WHERE id = ?1", [id], |row| row.get(0))
        .optional()
}

/// The names of the given labels, sorted, as shown in the history.
fn label_names(labels: &[Label], ids: &[i64]) -> String {
    let mut names: Vec<&str> = labels
        .iter()
        .filter(|label| ids.contains(&label.id))
        .map(|label| label.name.as_str())
        .collect();
    names.sort_unstable();
    names.join(", ")
}

/// The position for a work item joining a lane at its bottom, or its top.
fn edge_position(conn: &Connection, lane_id: i64, top: bool) -> sql::Result<f64> {
    let sql = if top {
        "SELECT COALESCE(MIN(position), 1.0) - 1.0 FROM tasks WHERE lane_id = ?1"
    } else {
        "SELECT COALESCE(MAX(position), 0.0) + 1.0 FROM tasks WHERE lane_id = ?1"
    };
    conn.query_row(sql, [lane_id], |row| row.get(0))
}

pub const OPEN_PARTS: &str = "Everyone must finish their part before this work can move to Done.";

pub const FINISHED_PARTS: &str = "Everyone has finished. Undo a part or add a person to reopen this work.";

fn reopen_shared(conn: &Connection, actor: Actor, task: &Task) -> StoreResult<()> {
    if get_lane(conn, task.lane_id)?.kind != LaneKind::Done {
        return Ok(());
    }
    let lanes = get_lanes(conn, task.project_id)?;
    let target = lanes.iter().find(|lane| lane.kind == LaneKind::Todo)
        .or_else(|| lanes.iter().find(|lane| lane.kind != LaneKind::Done));
    let Some(target) = target else {
        return invalid("Add an open lane to this board before reopening shared work.");
    };
    set_lane(conn, actor, task, target, edge_position(conn, target.id, true)?)
}

/// Moves a work item to a lane and keeps `completed_at` in step with the lane's kind.
fn set_lane(
    conn: &Connection,
    actor: Actor,
    task: &Task,
    lane: &Lane,
    position: f64,
) -> StoreResult<()> {
    if lane.project_id != task.project_id {
        return invalid("That lane belongs to another board.");
    }
    if lane.kind == LaneKind::Done && task.has_open_parts() {
        return invalid(OPEN_PARTS);
    }
    if lane.kind != LaneKind::Done && task.shared_complete() {
        return invalid(FINISHED_PARTS);
    }
    let at = now();
    if lane.id == task.lane_id {
        conn.execute(
            "UPDATE tasks SET position = ?2 WHERE id = ?1",
            params![task.id, position],
        )?;
        return Ok(());
    }
    let from = get_lane(conn, task.lane_id)?;
    let completed_at = match (from.kind == LaneKind::Done, lane.kind == LaneKind::Done) {
        (_, false) => None,
        (true, true) => task.completed_at.or(Some(at)),
        (false, true) => Some(at),
    };
    conn.execute(
        "UPDATE tasks SET lane_id = ?2, position = ?3, completed_at = ?4, updated_at = ?5
         WHERE id = ?1",
        params![task.id, lane.id, position, completed_at, at],
    )?;
    record(conn, task.id, actor, "lane", Some(&from.name), Some(&lane.name))?;
    // Finished work waits for nothing.
    if lane.kind == LaneKind::Done
        && let Some(parked) = &task.parked
    {
        conn.execute(UNPARK, [task.id])?;
        record(conn, task.id, actor, "parked", Some(&parked.words()), None)?;
    }
    Ok(())
}

/// Membership changes and their effects on shared work belong to the same transaction.
/// Keep completed parts. Removing the last pending part can finish a shared task.
fn leave_team(conn: &Connection, actor: Actor, team_id: i64, user_id: i64) -> StoreResult<()> {
    conn.execute("DELETE FROM team_members WHERE team_id = ?1 AND user_id = ?2", [team_id, user_id])?;
    let affected: Vec<i64> = conn
        .prepare(
            "SELECT tp.task_id FROM task_parts tp JOIN tasks t ON t.id = tp.task_id
             JOIN projects p ON p.id = t.project_id
             WHERE p.team_id = ?1 AND tp.user_id = ?2 AND tp.done_at IS NULL",
        )?
        .query_map([team_id, user_id], |row| row.get(0))?
        .collect::<sql::Result<_>>()?;
    let name = user_name(conn, Some(user_id))?;
    for id in affected {
        conn.execute("DELETE FROM task_parts WHERE task_id = ?1 AND user_id = ?2", [id, user_id])?;
        conn.execute("UPDATE tasks SET updated_at = ?2 WHERE id = ?1", [id, now()])?;
        record(conn, id, actor, "people", name.as_deref(), None)?;
        finish_when_all_done(conn, actor, id)?;
    }
    Ok(())
}

/// What is said when work is given both to one person and to each of several.
const ONE_OR_EACH: &str = "Work is either one person's ('assignee') or each person's ('people'), not both.";

/// The names of some users, in name order, as history keeps them.
fn user_names(conn: &Connection, ids: &[i64]) -> sql::Result<String> {
    let mut names = Vec::new();
    for id in ids {
        if let Some(name) = user_name(conn, Some(*id))? {
            names.push(name);
        }
    }
    names.sort_by_key(|name| name.to_lowercase());
    Ok(names.join(", "))
}

/// Moves work that each person does for themselves to the board's first Done lane once
/// everyone has done their part. Work that is finished, archived, or not shared out
/// stays where it is.
fn finish_when_all_done(conn: &Connection, actor: Actor, id: i64) -> StoreResult<()> {
    let task = get_task(conn, id)?;
    if !task.shared() || task.has_open_parts() || task.archived_at.is_some() {
        return Ok(());
    }
    let lanes = get_lanes(conn, task.project_id)?;
    if lanes.iter().any(|lane| lane.id == task.lane_id && lane.kind == LaneKind::Done) {
        return Ok(());
    }
    if let Some(done) = lanes.iter().find(|lane| lane.kind == LaneKind::Done) {
        let position = edge_position(conn, done.id, true)?;
        set_lane(conn, actor, &task, done, position)?;
    }
    Ok(())
}

/// Shared work can be completed while a custom board has no Done lane.
/// Catch up in the same transaction that makes a Done lane available.
fn finish_waiting_parts(conn: &Connection, actor: Actor, project: i64) -> StoreResult<()> {
    let ids = conn.prepare(
        "SELECT t.id FROM tasks t
         WHERE t.project_id = ?1 AND t.completed_at IS NULL AND t.archived_at IS NULL
           AND EXISTS (SELECT 1 FROM task_parts tp WHERE tp.task_id = t.id)
           AND NOT EXISTS (SELECT 1 FROM task_parts tp WHERE tp.task_id = t.id AND tp.done_at IS NULL)",
    )?.query_map([project], |row| row.get::<_, i64>(0))?.collect::<sql::Result<Vec<_>>>()?;
    for id in ids {
        finish_when_all_done(conn, actor, id)?;
    }
    Ok(())
}

const UNPARK: &str = "UPDATE tasks SET parked_at = NULL, parked_until = NULL, parked_note = '' WHERE id = ?1";

impl Store {
    /// Opens the database file, creating it when missing.
    pub fn open(path: &Path) -> StoreResult<Self> {
        Ok(Self::new(db::open(path)?))
    }

    /// Connects to a Postgres server, creating the tables when missing.
    pub fn open_postgres(url: &str) -> StoreResult<Self> {
        Ok(Self::new(db::open_postgres(url, None)?))
    }

    /// Keeps a secret (a new token, a reset link) for the page that comes after the form
    /// that made it, and gives back the ticket that page asks for it with. The secret is
    /// handed out once, to this member only, so it is in no address, and loading the page
    /// again neither shows it again nor repeats what made it.
    pub fn show_once(&self, user_id: i64, secret: String) -> String {
        let ticket = random_hex(12);
        let mut once = self.once.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        once.retain(|_, (_, _, since)| since.elapsed() < ONCE_WAIT);
        once.insert(ticket.clone(), (user_id, secret, Instant::now()));
        ticket
    }

    /// The secret behind a ticket, the one time it is asked for by the member it is for.
    pub fn take_once(&self, user_id: i64, ticket: &str) -> Option<String> {
        let mut once = self.once.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match once.get(ticket) {
            Some((for_user, _, since)) if *for_user == user_id && since.elapsed() < ONCE_WAIT => {
                once.remove(ticket).map(|(_, secret, _)| secret)
            }
            _ => None,
        }
    }

    /// Copies a SQLite database file into this (empty, Postgres) database.
    pub fn copy_from_sqlite(&self, file: &Path) -> StoreResult<Vec<(&'static str, usize)>> {
        let mut conn = self.db();
        if !conn.is_postgres() {
            return invalid("Set DATABASE_URL to the Postgres database to copy into.");
        }
        Ok(db::copy_to_postgres(file, &mut conn)?)
    }

    /// An empty database for a test: in memory, or, when `TEST_DATABASE_URL` names a
    /// Postgres server, in a schema of its own there, so the same tests cover both.
    #[cfg(test)]
    pub fn in_memory() -> Self {
        match std::env::var("TEST_DATABASE_URL") {
            Ok(url) if !url.is_empty() => {
                let schema = format!("test_{}", random_hex(8));
                Self::new(db::open_postgres(&url, Some(&schema)).unwrap())
            }
            _ => Self::new(db::open_in_memory().unwrap()),
        }
    }

    fn new(conn: Connection) -> Self {
        Self {
            conn: Mutex::new(conn),
            notices: broadcast::channel(64).0,
            once: Mutex::new(HashMap::new()),
        }
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Subscribes to change notices. Subscribe before reading, so a change made between
    /// the read and the wait is not missed.
    pub fn subscribe(&self) -> broadcast::Receiver<Notice> {
        self.notices.subscribe()
    }

    fn notify(&self, project_id: Option<i64>) {
        // Sending fails when no page is listening, which is fine.
        let _ = self.notices.send(Notice { project_id });
    }

    // ----- Users ---------------------------------------------------------------------

    pub fn user_count(&self) -> StoreResult<i64> {
        Ok(self.db().query_row("SELECT count(*) FROM users", [], |row| row.get(0))?)
    }

    /// Everyone with an account, including removed members, whose names still appear
    /// in history.
    pub fn users(&self) -> StoreResult<Vec<User>> {
        let conn = self.db();
        let users = conn
            .prepare(&format!("SELECT {USER_COLUMNS} FROM users ORDER BY LOWER(name)"))?
            .query_map([], user_row)?
            .collect::<sql::Result<_>>()?;
        Ok(users)
    }

    /// The stored password hash for an email address, with the account it belongs to.
    pub fn credentials(&self, email: &str) -> StoreResult<Option<(User, String)>> {
        let conn = self.db();
        let found = conn
            .query_row(
                &format!("SELECT {USER_COLUMNS}, password_hash FROM users WHERE LOWER(email) = LOWER(?1)"),
                [email.trim()],
                |row| Ok((user_row(row)?, row.get::<_, String>(6)?)),
            )
            .optional()?;
        Ok(found)
    }

    /// Creates an account. The first account becomes the owner.
    pub fn create_user(&self, name: &str, email: &str, password_hash: &str) -> StoreResult<User> {
        let name = clean_name(name, "Your name", 60)?;
        let email = email.trim().to_lowercase();
        if email.len() > 200 || !email.contains('@') || email.contains(char::is_whitespace) {
            return invalid("Enter a valid email address.");
        }
        let mut conn = self.db();
        let tx = conn.transaction()?;
        let taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM users WHERE LOWER(email) = LOWER(?1))",
            [&email],
            |row| row.get(0),
        )?;
        if taken {
            return invalid("An account with this email already exists.");
        }
        let count: i64 = tx.query_row("SELECT count(*) FROM users", [], |row| row.get(0))?;
        let role = if count == 0 { Role::Owner } else { Role::Member };
        let color = PALETTE[(count as usize * 5 + 7) % PALETTE.len()].1;
        tx.execute(
            "INSERT INTO users (email, name, password_hash, role, color, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![email, name, password_hash, role.as_str(), color, now()],
        )?;
        let id = tx.last_insert_rowid();
        let user = tx.query_row(
            &format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1"),
            [id],
            user_row,
        )?;
        tx.commit()?;
        drop(conn);
        self.notify(None);
        Ok(user)
    }

    /// People who are no longer on a board's team and still have a part of its work:
    /// the parts they did stay when they leave.
    pub fn people_gone(&self, project_id: i64) -> StoreResult<Vec<User>> {
        let columns = USER_COLUMNS.split(',').map(|column| format!("u.{}", column.trim())).collect::<Vec<_>>().join(", ");
        Ok(self
            .db()
            .prepare(&format!(
                "SELECT {columns} FROM users u
                 WHERE u.id IN (SELECT tp.user_id FROM task_parts tp JOIN tasks t ON t.id = tp.task_id WHERE t.project_id = ?1)
                   AND u.id NOT IN (SELECT m.user_id FROM team_members m JOIN projects p ON p.team_id = m.team_id WHERE p.id = ?1)
                 ORDER BY u.id"
            ))?
            .query_map([project_id], user_row)?
            .collect::<sql::Result<_>>()?)
    }

    pub fn user(&self, id: i64) -> StoreResult<User> {
        self.db()
            .query_row(&format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1"), [id], user_row)
            .optional()?
            .ok_or(StoreError::NotFound("Account"))
    }

    // ----- Signing in through an identity provider -----------------------------------

    /// The account of someone the identity provider vouches for. The first time, they are
    /// matched to the account with their email address, or get a new account. An account
    /// made this way has no password. Returns the account and whether it is new.
    pub fn user_for_identity(
        &self,
        issuer: &str,
        subject: &str,
        email: &str,
        email_verified: Option<bool>,
        name: &str,
    ) -> StoreResult<(User, bool)> {
        let known: Option<i64> = self
            .db()
            .query_row(
                "SELECT user_id FROM identities WHERE issuer = ?1 AND subject = ?2",
                [issuer, subject],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = known {
            let user = self.user(id)?;
            if user.disabled {
                return invalid("This account has been turned off. Ask an admin of your team.");
            }
            return Ok((user, false));
        }
        let (user, new) = match self.credentials(email)? {
            Some((user, _)) => {
                // Only an address the provider has confirmed may claim an account that
                // already exists; otherwise anyone could take one over by typing its email.
                if email_verified == Some(false) {
                    return invalid(
                        "There is already an account with your email address, and your identity provider has not confirmed that the address is yours. Confirm it there, then sign in again.",
                    );
                }
                if user.disabled {
                    return invalid("This account has been turned off. Ask an admin of your team.");
                }
                (user, false)
            }
            None => {
                let name = if name.chars().any(char::is_alphanumeric) { name } else { email.split('@').next().unwrap_or(email) };
                let name: String = name.trim().chars().take(60).collect();
                (self.create_user(&name, email, "")?, true)
            }
        };
        self.db().execute(
            "INSERT OR IGNORE INTO identities (issuer, subject, user_id, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![issuer, subject, user.id, now()],
        )?;
        Ok((user, new))
    }

    /// Whether an account can sign in with a password. One made through the identity
    /// provider cannot until a password is set for it.
    pub fn has_password(&self, id: i64) -> StoreResult<bool> {
        Ok(self.db().query_row("SELECT password_hash != '' FROM users WHERE id = ?1", [id], |row| row.get(0))?)
    }

    /// Whether an account is tied to an identity at the provider.
    pub fn has_identity(&self, id: i64) -> StoreResult<bool> {
        Ok(self.db().query_row(
            "SELECT EXISTS (SELECT 1 FROM identities WHERE user_id = ?1)",
            [id],
            |row| row.get(0),
        )?)
    }

    /// The group at the identity provider whose people join a team when they sign in.
    pub fn team_sso_group(&self, team_id: i64) -> StoreResult<Option<String>> {
        let group: Option<String> =
            self.db().query_row("SELECT sso_group FROM teams WHERE id = ?1", [team_id], |row| row.get(0))?;
        Ok(group.filter(|group| !group.is_empty()))
    }

    /// Names the group, or with an empty name stops the team from following one. People
    /// who are on the team through the group stay until they next sign in.
    pub fn set_team_sso_group(&self, team_id: i64, group: &str) -> StoreResult<()> {
        let group = group.trim();
        if group.chars().count() > 200 {
            return invalid("A group name is at most 200 characters.");
        }
        self.db().execute(
            "UPDATE teams SET sso_group = ?2 WHERE id = ?1",
            params![team_id, (!group.is_empty()).then_some(group)],
        )?;
        self.notify(None);
        Ok(())
    }

    /// Brings a person's teams in line with their groups at the identity provider, as
    /// they sign in: they join each team whose group they are in, and leave the teams they
    /// were on only through a group they are no longer in. Memberships made in the
    /// application, by invite link, are left alone, and so is an admin of a team.
    /// Returns the names of the teams joined.
    pub fn sync_sso_teams(&self, user_id: i64, groups: &[String]) -> StoreResult<Vec<String>> {
        // Some providers write a group as a path, like /engineering/aipe.
        let plain = |group: &str| group.trim().trim_start_matches('/').to_lowercase();
        let mine: Vec<String> = groups.iter().map(|group| plain(group)).collect();
        let mut joined = Vec::new();
        {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            type Membership = (i64, String, Option<String>, Option<String>, Option<bool>);
            let teams: Vec<Membership> = tx
                .prepare(
                    "SELECT t.id, t.name, t.sso_group, tm.role, tm.via_sso
                     FROM teams t LEFT JOIN team_members tm ON tm.team_id = t.id AND tm.user_id = ?1
                     WHERE (t.sso_group IS NOT NULL AND t.sso_group != '') OR tm.via_sso = 1",
                )?
                .query_map([user_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?
                .collect::<sql::Result<_>>()?;
            for (team_id, name, group, role, via_sso) in teams {
                let in_group = group.as_deref().is_some_and(|group| mine.contains(&plain(group)));
                match (in_group, role.as_deref(), via_sso) {
                    (true, None, _) => {
                        tx.execute(
                            "INSERT OR IGNORE INTO team_members (team_id, user_id, role, joined_at, via_sso)
                             VALUES (?1, ?2, 'member', ?3, 1)",
                            params![team_id, user_id, now()],
                        )?;
                        joined.push(name);
                    }
                    (false, Some("member"), Some(true)) => {
                        leave_team(&tx, Actor::user(user_id), team_id, user_id)?;
                    }
                    _ => {}
                }
            }
            tx.commit()?;
        }
        self.notify(None);
        Ok(joined)
    }

    pub fn rename_user(&self, id: i64, name: &str) -> StoreResult<()> {
        let name = clean_name(name, "Your name", 60)?;
        self.db().execute("UPDATE users SET name = ?2 WHERE id = ?1", params![id, name])?;
        self.notify(None);
        Ok(())
    }

    /// Whether a person sees the application light, dark, or as their device is set.
    pub fn appearance(&self, id: i64) -> StoreResult<Appearance> {
        let word: String =
            self.db().query_row("SELECT appearance FROM users WHERE id = ?1", [id], |row| row.get(0))?;
        Ok(Appearance::parse(&word).unwrap_or_default())
    }

    pub fn set_appearance(&self, id: i64, appearance: Appearance) -> StoreResult<()> {
        self.db().execute("UPDATE users SET appearance = ?2 WHERE id = ?1", params![id, appearance.as_str()])?;
        Ok(())
    }

    /// Replaces a password. Follow it with [`Store::delete_other_sessions`].
    pub fn set_password(&self, id: i64, password_hash: &str) -> StoreResult<()> {
        let conn = self.db();
        conn.execute(
            "UPDATE users SET password_hash = ?2 WHERE id = ?1",
            params![id, password_hash],
        )?;
        Ok(())
    }

    /// Whether one member may make a link that lets another set a new password. The
    /// first account can for anyone. A team admin can for people who are only on teams
    /// that admin runs, so the link never opens a team the admin has no say over.
    pub fn can_reset_password(&self, actor_id: i64, target_id: i64) -> StoreResult<bool> {
        if actor_id == target_id {
            return Ok(false);
        }
        let conn = self.db();
        let role = |id: i64| -> sql::Result<Option<String>> {
            conn.query_row("SELECT role FROM users WHERE id = ?1", [id], |row| row.get(0)).optional()
        };
        if role(actor_id)?.as_deref() == Some("owner") {
            return Ok(role(target_id)?.is_some());
        }
        if role(target_id)?.as_deref() != Some("member") {
            return Ok(false);
        }
        let (teams, outside): (i64, i64) = conn.query_row(
            "SELECT count(*),
                    count(CASE WHEN NOT EXISTS (
                        SELECT 1 FROM team_members a
                        WHERE a.team_id = m.team_id AND a.user_id = ?1 AND a.role = 'admin'
                    ) THEN 1 END)
             FROM team_members m WHERE m.user_id = ?2",
            [actor_id, target_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(teams > 0 && outside == 0)
    }

    /// Makes a code that lets a member set a new password once, within a day.
    pub fn create_password_reset(&self, user_id: i64) -> StoreResult<String> {
        let code = random_hex(20);
        let conn = self.db();
        conn.execute("DELETE FROM password_resets WHERE user_id = ?1 OR expires_at < ?2", params![user_id, now()])?;
        conn.execute(
            "INSERT INTO password_resets (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
            params![hash_secret(&code), user_id, now() + 24 * 60 * 60],
        )?;
        Ok(code)
    }

    /// The member a reset code is for, while the code is still good.
    pub fn password_reset_user(&self, code: &str) -> StoreResult<Option<User>> {
        let conn = self.db();
        Ok(conn
            .query_row(
                &format!(
                    "SELECT {USER_COLUMNS} FROM users
                     WHERE disabled_at IS NULL AND id = (
                         SELECT user_id FROM password_resets WHERE token_hash = ?1 AND expires_at > ?2
                     )"
                ),
                params![hash_secret(code.trim()), now()],
                user_row,
            )
            .optional()?)
    }

    /// Sets the password a reset code allows, uses the code up, and signs the member
    /// out everywhere.
    pub fn use_password_reset(&self, code: &str, password_hash: &str) -> StoreResult<User> {
        let Some(user) = self.password_reset_user(code)? else {
            return invalid("This link has been used or is more than a day old. Ask for a new one.");
        };
        let conn = self.db();
        conn.execute("UPDATE users SET password_hash = ?2 WHERE id = ?1", params![user.id, password_hash])?;
        conn.execute("DELETE FROM password_resets WHERE user_id = ?1", [user.id])?;
        conn.execute("DELETE FROM sessions WHERE user_id = ?1", [user.id])?;
        Ok(user)
    }

    /// The stored password hash of an account.
    pub fn password_hash(&self, id: i64) -> StoreResult<String> {
        self.db()
            .query_row("SELECT password_hash FROM users WHERE id = ?1", [id], |row| row.get(0))
            .optional()?
            .ok_or(StoreError::NotFound("Member"))
    }

    #[cfg(test)]
    /// Exercises the disabled-account rules on test accounts.
    pub fn set_user_disabled(&self, id: i64, disabled: bool) -> StoreResult<()> {
        let conn = self.db();
        let role: Option<String> = conn
            .query_row("SELECT role FROM users WHERE id = ?1", [id], |row| row.get(0))
            .optional()?;
        match role.as_deref() {
            None => return Err(StoreError::NotFound("Member")),
            Some("owner") => return invalid("The owner cannot be removed."),
            Some(_) => {}
        }
        conn.execute(
            "UPDATE users SET disabled_at = ?2 WHERE id = ?1",
            params![id, disabled.then(now)],
        )?;
        if disabled {
            conn.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
            conn.execute("DELETE FROM api_tokens WHERE user_id = ?1", [id])?;
        }
        drop(conn);
        self.notify(None);
        Ok(())
    }

    // ----- Sessions and API tokens ----------------------------------------------------

    pub fn create_session(&self, token_hash: &[u8], user_id: i64, expires_at: i64) -> StoreResult<()> {
        let conn = self.db();
        conn.execute("DELETE FROM sessions WHERE expires_at < ?1", [now()])?;
        conn.execute(
            "INSERT INTO sessions (token_hash, user_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![token_hash, user_id, now(), expires_at],
        )?;
        Ok(())
    }

    /// The account a session token belongs to, while the session is valid.
    pub fn session_user(&self, token_hash: &[u8]) -> StoreResult<Option<User>> {
        let conn = self.db();
        let user = conn
            .query_row(
                "SELECT u.id, u.name, u.email, u.role, u.color, u.disabled_at
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.disabled_at IS NULL",
                params![token_hash, now()],
                user_row,
            )
            .optional()?;
        Ok(user)
    }

    pub fn delete_session(&self, token_hash: &[u8]) -> StoreResult<()> {
        self.db().execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash])?;
        Ok(())
    }

    /// Signs an account out everywhere except the given session.
    pub fn delete_other_sessions(&self, user_id: i64, keep: &[u8]) -> StoreResult<()> {
        self.db().execute(
            "DELETE FROM sessions WHERE user_id = ?1 AND token_hash != ?2",
            params![user_id, keep],
        )?;
        Ok(())
    }

    /// Creates an API token and returns its secret, which is not stored and cannot be
    /// shown again.
    pub fn create_api_token(&self, user_id: i64, name: &str) -> StoreResult<String> {
        let name = clean(name, "The token name", 60)?;
        let secret = format!("bk_{}", random_hex(24));
        self.db().execute(
            "INSERT INTO api_tokens (user_id, name, token_hash, prefix, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![user_id, name, hash_secret(&secret), &secret[..9], now()],
        )?;
        Ok(secret)
    }

    pub fn api_tokens(&self, user_id: i64) -> StoreResult<Vec<ApiToken>> {
        let conn = self.db();
        let tokens = conn
            .prepare(
                "SELECT id, name, prefix, created_at, last_used_at FROM api_tokens
                 WHERE user_id = ?1 ORDER BY id DESC",
            )?
            .query_map([user_id], |row| {
                Ok(ApiToken {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    prefix: row.get(2)?,
                    created_at: row.get(3)?,
                    last_used_at: row.get(4)?,
                })
            })?
            .collect::<sql::Result<_>>()?;
        Ok(tokens)
    }

    pub fn delete_api_token(&self, user_id: i64, id: i64) -> StoreResult<()> {
        self.db().execute(
            "DELETE FROM api_tokens WHERE id = ?1 AND user_id = ?2",
            params![id, user_id],
        )?;
        Ok(())
    }

    /// The account an API token secret belongs to.
    pub fn api_token_user(&self, secret: &str) -> StoreResult<Option<User>> {
        let conn = self.db();
        let hash = hash_secret(secret);
        let user = conn
            .query_row(
                "SELECT u.id, u.name, u.email, u.role, u.color, u.disabled_at
                 FROM api_tokens t JOIN users u ON u.id = t.user_id
                 WHERE t.token_hash = ?1 AND u.disabled_at IS NULL",
                [&hash],
                user_row,
            )
            .optional()?;
        if user.is_some() {
            conn.execute(
                "UPDATE api_tokens SET last_used_at = ?2 WHERE token_hash = ?1",
                params![hash, now()],
            )?;
        }
        Ok(user)
    }

    // ----- Teams ----------------------------------------------------------------------

    /// The teams a user is on, by name.
    pub fn teams_for(&self, user_id: i64) -> StoreResult<Vec<Team>> {
        let conn = self.db();
        let teams = conn
            .prepare(
                "SELECT t.id, t.slug, t.name FROM teams t
                 JOIN team_members tm ON tm.team_id = t.id
                 WHERE tm.user_id = ?1 ORDER BY LOWER(t.name), t.id",
            )?
            .query_map([user_id], team_row)?
            .collect::<sql::Result<_>>()?;
        Ok(teams)
    }

    pub fn team(&self, id: i64) -> StoreResult<Team> {
        self.db()
            .query_row("SELECT id, slug, name FROM teams WHERE id = ?1", [id], team_row)
            .optional()?
            .ok_or(StoreError::NotFound("Team"))
    }

    pub fn team_by_slug(&self, slug: &str) -> StoreResult<Team> {
        self.db()
            .query_row("SELECT id, slug, name FROM teams WHERE slug = ?1", [slug], team_row)
            .optional()?
            .ok_or(StoreError::NotFound("Team"))
    }

    /// Creates a team with its creator as its admin.
    pub fn create_team(&self, name: &str, creator_id: i64) -> StoreResult<Team> {
        let name = clean_name(name, "The team name", 60)?;
        let id = {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            unused_team_name(&tx, &name, None)?;
            let slug = free_team_slug(&tx, &name, None)?;
            // A new team takes its address even if another team once had it.
            tx.execute("DELETE FROM team_slugs WHERE slug = ?1", [&slug])?;
            tx.execute(
                "INSERT INTO teams (slug, name, invite_code, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![slug, name, random_hex(12), now()],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO team_members (team_id, user_id, role, joined_at)
                 VALUES (?1, ?2, 'admin', ?3)",
                params![id, creator_id, now()],
            )?;
            tx.commit()?;
            id
        };
        self.notify(None);
        self.team(id)
    }

    /// Renames a team. Its address follows the new name, and the old address keeps
    /// leading to it.
    pub fn rename_team(&self, id: i64, name: &str) -> StoreResult<Team> {
        let name = clean_name(name, "The team name", 60)?;
        {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            unused_team_name(&tx, &name, Some(id))?;
            let old: String = tx
                .query_row("SELECT slug FROM teams WHERE id = ?1", [id], |row| row.get(0))
                .optional()?
                .ok_or(StoreError::NotFound("Team"))?;
            let slug = free_team_slug(&tx, &name, Some(id))?;
            tx.execute(
                "UPDATE teams SET name = ?2, slug = ?3 WHERE id = ?1",
                params![id, name, slug],
            )?;
            if old != slug {
                tx.execute("DELETE FROM team_slugs WHERE slug = ?1", [&slug])?;
                tx.execute(
                    "INSERT INTO team_slugs (slug, team_id) VALUES (?1, ?2)
                     ON CONFLICT (slug) DO UPDATE SET team_id = excluded.team_id",
                    params![old, id],
                )?;
            }
            tx.commit()?;
        }
        self.notify(None);
        self.team(id)
    }

    /// The team that used to have this address, before it was renamed.
    pub fn team_by_old_slug(&self, slug: &str) -> StoreResult<Option<Team>> {
        Ok(self
            .db()
            .query_row(
                "SELECT t.id, t.slug, t.name FROM team_slugs s JOIN teams t ON t.id = s.team_id
                 WHERE s.slug = ?1",
                [slug],
                team_row,
            )
            .optional()?)
    }

    /// Everyone on a team, by name.
    pub fn team_members(&self, team_id: i64) -> StoreResult<Vec<Member>> {
        let conn = self.db();
        let members = conn
            .prepare(
                "SELECT u.id, u.name, u.email, u.role, u.color, u.disabled_at, tm.role, tm.via_sso
                 FROM team_members tm JOIN users u ON u.id = tm.user_id
                 WHERE tm.team_id = ?1 AND u.disabled_at IS NULL
                 ORDER BY LOWER(u.name), u.id",
            )?
            .query_map([team_id], |row| {
                let role: String = row.get(6)?;
                Ok(Member { user: user_row(row)?, admin: role == "admin", via_sso: row.get(7)? })
            })?
            .collect::<sql::Result<_>>()?;
        Ok(members)
    }

    pub fn is_member(&self, team_id: i64, user_id: i64) -> StoreResult<bool> {
        Ok(self.db().query_row(
            "SELECT EXISTS (SELECT 1 FROM team_members WHERE team_id = ?1 AND user_id = ?2)",
            [team_id, user_id],
            |row| row.get(0),
        )?)
    }

    pub fn is_team_admin(&self, team_id: i64, user_id: i64) -> StoreResult<bool> {
        Ok(self.db().query_row(
            "SELECT EXISTS (SELECT 1 FROM team_members
                            WHERE team_id = ?1 AND user_id = ?2 AND role = 'admin')",
            [team_id, user_id],
            |row| row.get(0),
        )?)
    }

    /// Whether a user may see and change a board: they are on its team.
    pub fn can_access(&self, user_id: i64, project_id: i64) -> StoreResult<bool> {
        Ok(self.db().query_row(
            "SELECT EXISTS (SELECT 1 FROM projects p JOIN team_members tm ON tm.team_id = p.team_id
                            WHERE p.id = ?1 AND tm.user_id = ?2)",
            [project_id, user_id],
            |row| row.get(0),
        )?)
    }

    /// Puts a user on a team. Someone already on it stays as they are.
    pub fn add_member(&self, team_id: i64, user_id: i64) -> StoreResult<()> {
        self.db().execute(
            "INSERT INTO team_members (team_id, user_id, role, joined_at)
             VALUES (?1, ?2, 'member', ?3)
             ON CONFLICT (team_id, user_id) DO UPDATE SET via_sso = 0",
            params![team_id, user_id, now()],
        )?;
        self.notify(None);
        Ok(())
    }

    /// Makes a member an admin, or an admin a plain member. A team keeps one admin.
    pub fn set_member_admin(&self, team_id: i64, user_id: i64, admin: bool) -> StoreResult<()> {
        {
            let conn = self.db();
            if !admin {
                keep_an_admin(&conn, team_id, user_id)?;
            }
            conn.execute(
                "UPDATE team_members SET role = ?3 WHERE team_id = ?1 AND user_id = ?2",
                params![team_id, user_id, if admin { "admin" } else { "member" }],
            )?;
        }
        self.notify(None);
        Ok(())
    }

    /// Takes a user off a team. Their work items stay assigned to them. Their open
    /// parts of work that each person does for themselves go, so that such work does not
    /// wait for someone who has left; parts they had done stay on record.
    pub fn remove_member(&self, actor: Actor, team_id: i64, user_id: i64) -> StoreResult<()> {
        {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            keep_an_admin(&tx, team_id, user_id)?;
            leave_team(&tx, actor, team_id, user_id)?;
            tx.commit()?;
        }
        self.notify(None);
        Ok(())
    }

    /// The teams a user is an admin of.
    pub fn admin_team_ids(&self, user_id: i64) -> StoreResult<Vec<i64>> {
        let conn = self.db();
        let ids = conn
            .prepare("SELECT team_id FROM team_members WHERE user_id = ?1 AND role = 'admin'")?
            .query_map([user_id], |row| row.get(0))?
            .collect::<sql::Result<_>>()?;
        Ok(ids)
    }

    /// Deletes a team with all of its boards. This cannot be undone.
    pub fn delete_team(&self, team_id: i64) -> StoreResult<()> {
        {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            // Lanes cannot go while work items still point at them.
            tx.execute(
                "DELETE FROM tasks WHERE project_id IN (SELECT id FROM projects WHERE team_id = ?1)",
                [team_id],
            )?;
            tx.execute("DELETE FROM projects WHERE team_id = ?1", [team_id])?;
            tx.execute("DELETE FROM teams WHERE id = ?1", [team_id])?;
            tx.commit()?;
        }
        self.notify(None);
        Ok(())
    }

    /// The code in the team's invite link.
    pub fn team_invite_code(&self, team_id: i64) -> StoreResult<String> {
        self.db()
            .query_row("SELECT invite_code FROM teams WHERE id = ?1", [team_id], |row| row.get(0))
            .optional()?
            .ok_or(StoreError::NotFound("Team"))
    }

    /// Replaces the invite code, so links shared earlier stop working.
    pub fn rotate_team_invite(&self, team_id: i64) -> StoreResult<()> {
        self.db().execute(
            "UPDATE teams SET invite_code = ?2 WHERE id = ?1",
            params![team_id, random_hex(12)],
        )?;
        Ok(())
    }

    /// The team an invite link leads to.
    pub fn team_by_invite(&self, code: &str) -> StoreResult<Option<Team>> {
        let code = code.trim();
        if code.is_empty() {
            return Ok(None);
        }
        Ok(self
            .db()
            .query_row("SELECT id, slug, name FROM teams WHERE invite_code = ?1", [code], team_row)
            .optional()?)
    }

    // ----- Boards ---------------------------------------------------------------------

    /// The boards of every team a user is on, team by team.
    pub fn projects_for(&self, user_id: i64) -> StoreResult<Vec<Project>> {
        let conn = self.db();
        let projects = conn
            .prepare(&format!(
                "{PROJECT_SELECT} WHERE {ON_MY_TEAMS}
                 ORDER BY LOWER(m.name), m.id, p.position, p.id"
            ))?
            .query_map([user_id], project_row)?
            .collect::<sql::Result<_>>()?;
        Ok(projects)
    }

    pub fn project(&self, id: i64) -> StoreResult<Project> {
        self.db()
            .query_row(&format!("{PROJECT_SELECT} WHERE p.id = ?1"), [id], project_row)
            .optional()?
            .ok_or(StoreError::NotFound("Board"))
    }

    pub fn project_by_key(&self, key: &str) -> StoreResult<Project> {
        self.db()
            .query_row(&format!("{PROJECT_SELECT} WHERE p.key = UPPER(?1)"), [key.trim()], project_row)
            .optional()?
            .ok_or(StoreError::NotFound("Board"))
    }

    /// Finds a board by the two names in its address.
    pub fn project_by_slug(&self, team_slug: &str, slug: &str) -> StoreResult<Project> {
        self.db()
            .query_row(
                &format!("{PROJECT_SELECT} WHERE m.slug = ?1 AND p.slug = ?2"),
                [team_slug, slug],
                project_row,
            )
            .optional()?
            .ok_or(StoreError::NotFound("Board"))
    }

    /// A key for a new board that no board uses yet: `WEB`, then `WEB2`, `WEB3`, ...
    pub fn free_key(&self, name: &str) -> StoreResult<String> {
        free_key(&self.db(), name)
    }

    /// Work item counts for each board a user can see.
    pub fn board_stats(&self, user_id: i64) -> StoreResult<Vec<(i64, BoardStats)>> {
        let conn = self.db();
        let today = jiff::Zoned::now().date().to_string();
        let rows: Vec<(i64, String, i64, i64)> = conn
            .prepare(&format!(
                "SELECT p.id, l.kind, count(*),
                        count(CASE WHEN t.due IS NOT NULL AND t.due < ?2 AND l.kind != 'done' THEN 1 END)
                 FROM tasks t JOIN lanes l ON l.id = t.lane_id JOIN projects p ON p.id = t.project_id
                 WHERE t.archived_at IS NULL AND {ON_MY_TEAMS}
                 GROUP BY p.id, l.kind"
            ))?
            .query_map(params![user_id, today], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<sql::Result<_>>()?;
        let mut stats: Vec<(i64, BoardStats)> = Vec::new();
        for (project_id, kind, count, overdue) in rows {
            let index = match stats.iter().position(|(id, _)| *id == project_id) {
                Some(index) => index,
                None => {
                    stats.push((project_id, BoardStats::default()));
                    stats.len() - 1
                }
            };
            let entry = &mut stats[index].1;
            match kind.as_str() {
                "backlog" => entry.backlog += count,
                "todo" => entry.todo += count,
                "doing" => entry.doing += count,
                _ => entry.done += count,
            }
            entry.overdue += overdue;
        }
        Ok(stats)
    }

    /// Creates a board on a team, with the usual lanes.
    pub fn create_project(
        &self,
        team_id: i64,
        name: &str,
        key: &str,
        icon: &str,
        theme: &Theme,
    ) -> StoreResult<Project> {
        let lanes = [
            ("Backlog", LaneKind::Backlog),
            ("To Do", LaneKind::Todo),
            ("In Progress", LaneKind::Doing),
            ("Done", LaneKind::Done),
        ];
        let id = {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            let id = insert_project(&tx, team_id, name, key, icon, theme)?;
            for (position, (lane, kind)) in lanes.iter().enumerate() {
                tx.execute(
                    "INSERT INTO lanes (project_id, name, kind, position) VALUES (?1, ?2, ?3, ?4)",
                    params![id, lane, kind.as_str(), position as f64],
                )?;
            }
            tx.commit()?;
            id
        };
        self.notify(None);
        self.project(id)
    }

    pub fn update_project(
        &self,
        id: i64,
        name: Option<&str>,
        icon: Option<&str>,
        theme: Option<&Theme>,
    ) -> StoreResult<()> {
        let conn = self.db();
        if let Some(name) = name {
            let name = clean_name(name, "The board name", 60)?;
            let team_id: i64 = conn
                .query_row("SELECT team_id FROM projects WHERE id = ?1", [id], |row| row.get(0))
                .optional()?
                .ok_or(StoreError::NotFound("Board"))?;
            unused_board_name(&conn, team_id, &name, Some(id))?;
            conn.execute("UPDATE projects SET name = ?2 WHERE id = ?1", params![id, name])?;
        }
        if let Some(icon) = icon {
            let icon = clean_icon(icon);
            conn.execute("UPDATE projects SET icon = ?2 WHERE id = ?1", params![id, icon])?;
        }
        if let Some(theme) = theme {
            let theme = serde_json::to_string(&clean_theme(theme)?).unwrap_or_default();
            conn.execute("UPDATE projects SET theme = ?2 WHERE id = ?1", params![id, theme])?;
        }
        drop(conn);
        self.notify(None);
        Ok(())
    }

    /// Deletes a space with everything in it. This cannot be undone.
    pub fn delete_project(&self, id: i64) -> StoreResult<()> {
        {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            // Lanes cannot go while work items still point at them.
            tx.execute("DELETE FROM tasks WHERE project_id = ?1", [id])?;
            tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
            tx.commit()?;
        }
        self.notify(None);
        Ok(())
    }

    // ----- Lanes ----------------------------------------------------------------------

    pub fn lanes(&self, project_id: i64) -> StoreResult<Vec<Lane>> {
        Ok(get_lanes(&self.db(), project_id)?)
    }

    pub fn lane(&self, id: i64) -> StoreResult<Lane> {
        get_lane(&self.db(), id)
    }

    pub fn create_lane(&self, actor: Actor, project_id: i64, name: &str, kind: LaneKind) -> StoreResult<Lane> {
        let name = clean(name, "The lane name", 40)?;
        let lane = {
            let mut db = self.db();
            let conn = db.transaction()?;
            if get_lanes(&conn, project_id)?.iter().any(|lane| lane.name.eq_ignore_ascii_case(&name)) {
                return invalid(format!("This board already has a lane named '{name}'."));
            }
            conn.execute(
                "INSERT INTO lanes (project_id, name, kind, position)
                 VALUES (?1, ?2, ?3,
                         (SELECT COALESCE(MAX(position), 0) + 1 FROM lanes WHERE project_id = ?1))",
                params![project_id, name, kind.as_str()],
            )?;
            let lane = get_lane(&conn, conn.last_insert_rowid())?;
            if kind == LaneKind::Done {
                finish_waiting_parts(&conn, actor, project_id)?;
            }
            conn.commit()?;
            lane
        };
        self.notify(Some(project_id));
        Ok(lane)
    }

    pub fn update_lane(&self, actor: Actor, id: i64, name: Option<&str>, kind: Option<LaneKind>) -> StoreResult<()> {
        let project_id = {
            let mut db = self.db();
            let conn = db.transaction()?;
            let lane = get_lane(&conn, id)?;
            if kind == Some(LaneKind::Done) && lane.kind != LaneKind::Done {
                let pending: bool = conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM tasks t JOIN task_parts tp ON t.id = tp.task_id
                                    WHERE t.lane_id = ?1 AND tp.done_at IS NULL)",
                    [id],
                    |row| row.get(0),
                )?;
                if pending {
                    return invalid("This lane contains unfinished shared work. Move it to an open lane first.");
                }
            }
            if lane.kind == LaneKind::Done && kind.is_some_and(|kind| kind != LaneKind::Done) {
                let complete: bool = conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM tasks t JOIN task_parts tp ON t.id = tp.task_id
                     WHERE t.lane_id = ?1 AND NOT EXISTS (
                        SELECT 1 FROM task_parts part WHERE part.task_id = t.id AND part.done_at IS NULL))",
                    [id],
                    |row| row.get(0),
                )?;
                if complete {
                    return invalid("Move completed shared work to another Done lane first.");
                }
            }
            if let Some(name) = name {
                let name = clean(name, "The lane name", 40)?;
                let taken = get_lanes(&conn, lane.project_id)?
                    .iter()
                    .any(|other| other.id != id && other.name.eq_ignore_ascii_case(&name));
                if taken {
                    return invalid(format!("This board already has a lane named '{name}'."));
                }
                conn.execute("UPDATE lanes SET name = ?2 WHERE id = ?1", params![id, name])?;
            }
            if let Some(kind) = kind
                && kind != lane.kind
            {
                conn.execute("UPDATE lanes SET kind = ?2 WHERE id = ?1", params![id, kind.as_str()])?;
                // Work items in the lane are done exactly when the lane is.
                if kind == LaneKind::Done {
                    conn.execute(
                        "UPDATE tasks SET completed_at = ?2 WHERE lane_id = ?1 AND completed_at IS NULL",
                        params![id, now()],
                    )?;
                    // Finished work waits for nothing.
                    conn.execute(
                        "UPDATE tasks SET parked_at = NULL, parked_until = NULL, parked_note = '' WHERE lane_id = ?1",
                        [id],
                    )?;
                    finish_waiting_parts(&conn, actor, lane.project_id)?;
                } else {
                    conn.execute("UPDATE tasks SET completed_at = NULL WHERE lane_id = ?1", [id])?;
                }
            }
            conn.commit()?;
            lane.project_id
        };
        self.notify(Some(project_id));
        Ok(())
    }

    /// Swaps a lane with its neighbor to the left (`-1`) or right (`1`).
    pub fn shift_lane(&self, id: i64, direction: i64) -> StoreResult<()> {
        let project_id = {
            let mut conn = self.db();
            let lane = get_lane(&conn, id)?;
            let lanes = get_lanes(&conn, lane.project_id)?;
            let index = lanes.iter().position(|other| other.id == id).unwrap_or(0) as i64;
            let target = index + direction.signum();
            if target >= 0 && (target as usize) < lanes.len() {
                let mut order: Vec<i64> = lanes.iter().map(|lane| lane.id).collect();
                order.swap(index as usize, target as usize);
                let tx = conn.transaction()?;
                for (position, lane_id) in order.iter().enumerate() {
                    tx.execute(
                        "UPDATE lanes SET position = ?2 WHERE id = ?1",
                        params![lane_id, position as f64],
                    )?;
                }
                tx.commit()?;
            }
            lane.project_id
        };
        self.notify(Some(project_id));
        Ok(())
    }

    /// Deletes a lane and moves its work items to the first remaining lane.
    /// Deletes a lane and returns the lane its work items went to.
    /// Says how many work items a lane should hold at most, or with `None` that it has
    /// no limit. A lane over its limit shows so; nothing is refused.
    pub fn set_lane_limit(&self, id: i64, limit: Option<i64>) -> StoreResult<()> {
        if limit.is_some_and(|limit| !(1..=999).contains(&limit)) {
            return invalid("A lane's limit is a number from 1 to 999, or nothing for no limit.");
        }
        let project_id = {
            let conn = self.db();
            let lane = get_lane(&conn, id)?;
            conn.execute("UPDATE lanes SET wip_limit = ?2 WHERE id = ?1", params![id, limit])?;
            lane.project_id
        };
        self.notify(Some(project_id));
        Ok(())
    }

    // ----- Views ----------------------------------------------------------------------

    /// The saved views of a board, by name.
    pub fn views(&self, project_id: i64) -> StoreResult<Vec<View>> {
        Ok(self
            .db()
            .prepare(&format!("SELECT {VIEW_COLUMNS} FROM views WHERE project_id = ?1 ORDER BY LOWER(name), id"))?
            .query_map([project_id], view_row)?
            .collect::<sql::Result<_>>()?)
    }

    pub fn view(&self, id: i64) -> StoreResult<View> {
        self.db()
            .query_row(&format!("SELECT {VIEW_COLUMNS} FROM views WHERE id = ?1"), [id], view_row)
            .optional()?
            .ok_or(StoreError::NotFound("View"))
    }

    /// Saves filters under a name. A view of that name on the board gets the new filters.
    pub fn save_view(&self, project_id: i64, name: &str, query: &str) -> StoreResult<View> {
        let name = clean_name(name, "The view's name", 40)?;
        let query = query.trim().trim_start_matches('?');
        if query.is_empty() {
            return invalid("Turn on at least one filter, then save the view.");
        }
        if query.len() > 600 {
            return invalid("That is more filters than a view can keep.");
        }
        let view = {
            let conn = self.db();
            let existing: Option<i64> = conn
                .query_row(
                    "SELECT id FROM views WHERE project_id = ?1 AND LOWER(name) = LOWER(?2)",
                    params![project_id, name],
                    |row| row.get(0),
                )
                .optional()?;
            let id = match existing {
                Some(id) => {
                    conn.execute("UPDATE views SET name = ?2, query = ?3 WHERE id = ?1", params![id, name, query])?;
                    id
                }
                None => {
                    let count: i64 =
                        conn.query_row("SELECT count(*) FROM views WHERE project_id = ?1", [project_id], |row| row.get(0))?;
                    if count as usize >= MAX_SAVED {
                        return invalid(format!("A board keeps at most {MAX_SAVED} views. Delete one first."));
                    }
                    conn.execute(
                        "INSERT INTO views (project_id, name, query, created_at) VALUES (?1, ?2, ?3, ?4)",
                        params![project_id, name, query, now()],
                    )?;
                    conn.last_insert_rowid()
                }
            };
            conn.query_row(&format!("SELECT {VIEW_COLUMNS} FROM views WHERE id = ?1"), [id], view_row)?
        };
        self.notify(Some(project_id));
        Ok(view)
    }

    pub fn delete_view(&self, id: i64) -> StoreResult<()> {
        let view = self.view(id)?;
        self.db().execute("DELETE FROM views WHERE id = ?1", [id])?;
        self.notify(Some(view.project_id));
        Ok(())
    }

    // ----- Templates ------------------------------------------------------------------

    /// The templates of a board, by name.
    pub fn templates(&self, project_id: i64) -> StoreResult<Vec<Template>> {
        Ok(self
            .db()
            .prepare(&format!(
                "SELECT {TEMPLATE_COLUMNS} FROM templates WHERE project_id = ?1 ORDER BY LOWER(name), id"
            ))?
            .query_map([project_id], template_row)?
            .collect::<sql::Result<_>>()?)
    }

    pub fn template(&self, id: i64) -> StoreResult<Template> {
        self.db()
            .query_row(&format!("SELECT {TEMPLATE_COLUMNS} FROM templates WHERE id = ?1"), [id], template_row)
            .optional()?
            .ok_or(StoreError::NotFound("Template"))
    }

    /// Keeps a work item as a template of its board: its title, description, type,
    /// priority and labels. Left without a name, the template is named after the title.
    /// A template of that name on the board is replaced.
    pub fn save_template(&self, task_id: i64, name: Option<&str>) -> StoreResult<Template> {
        let task = self.task(task_id)?;
        let name = match name.map(str::trim).filter(|name| !name.is_empty()) {
            Some(name) => clean_name(name, "The template's name", 60)?,
            None => {
                let short: String = task.title.chars().take(60).collect();
                clean_name(&short, "The template's name", 60)?
            }
        };
        let labels = task.label_ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        // A work item made from the template starts with nothing done.
        let notes = unticked(&task.notes);
        let template = {
            let conn = self.db();
            let existing: Option<i64> = conn
                .query_row(
                    "SELECT id FROM templates WHERE project_id = ?1 AND LOWER(name) = LOWER(?2)",
                    params![task.project_id, name],
                    |row| row.get(0),
                )
                .optional()?;
            let id = match existing {
                Some(id) => {
                    conn.execute(
                        "UPDATE templates SET name = ?2, title = ?3, notes = ?4, kind = ?5, priority = ?6, labels = ?7
                         WHERE id = ?1",
                        params![id, name, task.title, notes, task.kind.as_str(), task.priority.as_str(), labels],
                    )?;
                    id
                }
                None => {
                    let count: i64 = conn.query_row(
                        "SELECT count(*) FROM templates WHERE project_id = ?1",
                        [task.project_id],
                        |row| row.get(0),
                    )?;
                    if count as usize >= MAX_SAVED {
                        return invalid(format!("A board keeps at most {MAX_SAVED} templates. Delete one first."));
                    }
                    conn.execute(
                        "INSERT INTO templates (project_id, name, title, notes, kind, priority, labels, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            task.project_id,
                            name,
                            task.title,
                            notes,
                            task.kind.as_str(),
                            task.priority.as_str(),
                            labels,
                            now()
                        ],
                    )?;
                    conn.last_insert_rowid()
                }
            };
            conn.query_row(&format!("SELECT {TEMPLATE_COLUMNS} FROM templates WHERE id = ?1"), [id], template_row)?
        };
        self.notify(Some(task.project_id));
        Ok(template)
    }

    pub fn delete_template(&self, id: i64) -> StoreResult<()> {
        let template = self.template(id)?;
        self.db().execute("DELETE FROM templates WHERE id = ?1", [id])?;
        self.notify(Some(template.project_id));
        Ok(())
    }

    /// A new work item from a template, in the given lane or the board's first To do lane.
    pub fn create_from_template(&self, actor: Actor, template_id: i64, lane_id: Option<i64>) -> StoreResult<Task> {
        let template = self.template(template_id)?;
        let new = NewTask {
            title: template.title,
            notes: template.notes,
            lane_id,
            priority: Some(template.priority),
            kind: Some(template.kind),
            label_ids: template.label_ids,
            ..NewTask::default()
        };
        self.create_task(actor, template.project_id, new)
    }

    pub fn delete_lane(&self, actor: Actor, id: i64) -> StoreResult<Lane> {
        let fallback = {
            let mut conn = self.db();
            let lane = get_lane(&conn, id)?;
            let lanes = get_lanes(&conn, lane.project_id)?;
            let Some(fallback) = heir(&lanes, id) else {
                return invalid("A board needs at least one lane.");
            };
            let tx = conn.transaction()?;
            let tasks: Vec<Task> = tx
                .prepare(&format!("{TASK_SELECT} WHERE t.lane_id = ?1 ORDER BY t.position"))?
                .query_map([id], task_row)?
                .collect::<sql::Result<_>>()?;
            for task in &tasks {
                let position = edge_position(&tx, fallback.id, false)?;
                set_lane(&tx, actor, task, fallback, position)?;
            }
            tx.execute("DELETE FROM lanes WHERE id = ?1", [id])?;
            tx.commit()?;
            fallback.clone()
        };
        self.notify(Some(fallback.project_id));
        Ok(fallback)
    }

    // ----- Labels ---------------------------------------------------------------------

    pub fn labels(&self, project_id: i64) -> StoreResult<Vec<Label>> {
        Ok(get_labels(&self.db(), project_id)?)
    }

    pub fn create_label(&self, project_id: i64, name: &str, color: &str) -> StoreResult<Label> {
        let name = clean(name, "The label name", 40)?;
        let Some(color) = normalize_color(color) else {
            return invalid("A color is written as #RRGGBB, like #22C55E.");
        };
        let label = {
            let conn = self.db();
            let existing = get_labels(&conn, project_id)?;
            if existing.iter().any(|label| label.name.eq_ignore_ascii_case(&name)) {
                return invalid(format!("A label named '{name}' already exists."));
            }
            conn.execute(
                "INSERT INTO labels (project_id, name, color) VALUES (?1, ?2, ?3)",
                params![project_id, name, color],
            )?;
            Label { id: conn.last_insert_rowid(), project_id, name, color }
        };
        self.notify(Some(project_id));
        Ok(label)
    }

    /// Finds a label by name, or creates it with the next palette color. Agents and
    /// imports name labels instead of knowing their ids.
    pub fn ensure_label(&self, project_id: i64, name: &str) -> StoreResult<Label> {
        let wanted = clean(name, "The label name", 40)?;
        let existing = self.labels(project_id)?;
        if let Some(label) = existing.iter().find(|label| label.name.eq_ignore_ascii_case(&wanted)) {
            return Ok(label.clone());
        }
        let color = PALETTE[existing.len() % PALETTE.len()].1;
        self.create_label(project_id, &wanted, color)
    }

    pub fn label(&self, id: i64) -> StoreResult<Label> {
        self.db()
            .query_row("SELECT id, project_id, name, color FROM labels WHERE id = ?1", [id], label_row)
            .optional()?
            .ok_or(StoreError::NotFound("Label"))
    }

    pub fn update_label(&self, id: i64, name: Option<&str>, color: Option<&str>) -> StoreResult<()> {
        let project_id = {
            let conn = self.db();
            let project_id: i64 = conn
                .query_row("SELECT project_id FROM labels WHERE id = ?1", [id], |row| row.get(0))
                .optional()?
                .ok_or(StoreError::NotFound("Label"))?;
            // Check everything before changing anything, so a bad color does not leave
            // a new name behind.
            let name = name.map(|name| clean(name, "The label name", 40)).transpose()?;
            let color = match color {
                Some(color) => match normalize_color(color) {
                    Some(color) => Some(color),
                    None => return invalid("A color is written as #RRGGBB, like #22C55E."),
                },
                None => None,
            };
            if let Some(name) = name {
                conn.execute("UPDATE labels SET name = ?2 WHERE id = ?1", params![id, name])?;
            }
            if let Some(color) = color {
                conn.execute("UPDATE labels SET color = ?2 WHERE id = ?1", params![id, color])?;
            }
            project_id
        };
        self.notify(Some(project_id));
        Ok(())
    }

    pub fn delete_label(&self, id: i64) -> StoreResult<()> {
        let project_id: Option<i64> = {
            let conn = self.db();
            let project_id = conn
                .query_row("SELECT project_id FROM labels WHERE id = ?1", [id], |row| row.get(0))
                .optional()?;
            conn.execute("DELETE FROM labels WHERE id = ?1", [id])?;
            project_id
        };
        if let Some(project_id) = project_id {
            self.notify(Some(project_id));
        }
        Ok(())
    }

    // ----- Work items -----------------------------------------------------------------

    /// A space's work items in board order: by lane position.
    pub fn tasks(&self, project_id: i64, archived: bool) -> StoreResult<Vec<Task>> {
        let conn = self.db();
        let filter = if archived { "IS NOT NULL" } else { "IS NULL" };
        let order = if archived { "t.archived_at DESC" } else { "t.position, t.id" };
        let tasks = conn
            .prepare(&format!(
                "{TASK_SELECT} WHERE t.project_id = ?1 AND t.archived_at {filter} ORDER BY {order}"
            ))?
            .query_map([project_id], task_row)?
            .collect::<sql::Result<_>>()?;
        Ok(tasks)
    }

    pub fn task(&self, id: i64) -> StoreResult<Task> {
        get_task(&self.db(), id)
    }

    /// Compact keys can be ambiguous when a board key ends in a digit.
    /// Never guess which task to change, and count only accessible matches.
    pub fn compact_task(&self, user_id: i64, key: &str) -> StoreResult<Task> {
        let key = key.trim().to_ascii_uppercase();
        let conn = self.db();
        let mut matches = conn.prepare(&format!(
            "{TASK_SELECT} WHERE {ON_MY_TEAMS}
              AND (p.key || t.number = ?2 OR t.id IN
                   (SELECT task_id FROM task_keys WHERE REPLACE(key, '-', '') = ?2))
              LIMIT 2"
        ))?.query_map(params![user_id, key], task_row)?;
        let task = matches.next().transpose()?.ok_or(StoreError::NotFound("Work item"))?;
        if matches.next().transpose()?.is_some() {
            return invalid("That compact key matches several work items. Include the dash, as in WEB-12.");
        }
        Ok(task)
    }

    /// Finds a work item by the id people use, like `WEB-12`.
    pub fn task_by_key(&self, key: &str) -> StoreResult<Task> {
        let not_found = StoreError::NotFound("Work item");
        let Some((project, number)) = key.trim().rsplit_once('-') else {
            return Err(not_found);
        };
        let Ok(number) = number.parse::<i64>() else {
            return Err(not_found);
        };
        let conn = self.db();
        let found = conn
            .query_row(
                &format!("{TASK_SELECT} WHERE p.key = UPPER(?1) AND t.number = ?2"),
                params![project, number],
                task_row,
            )
            .optional()?;
        if found.is_some() {
            return found.ok_or(not_found);
        }
        // A work item that moved to another board is still found by its old key.
        conn.query_row(
            &format!("{TASK_SELECT} WHERE t.id = (SELECT task_id FROM task_keys WHERE key = ?1)"),
            [key.trim()],
            task_row,
        )
        .optional()?
        .ok_or(not_found)
    }

    pub fn create_task(&self, actor: Actor, project_id: i64, new: NewTask) -> StoreResult<Task> {
        let title = clean(&new.title, "The title", 200)?;
        let due = new.due.as_deref().map(clean_date).transpose()?;
        let task = {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            let lanes = get_lanes(&tx, project_id)?;
            let lane = match new.lane_id {
                Some(id) => lanes.iter().find(|lane| lane.id == id),
                None => lanes
                    .iter()
                    .find(|lane| lane.kind == LaneKind::Todo)
                    .or(lanes.first()),
            }
            .ok_or(StoreError::NotFound("Lane"))?;
            if let Some(assignee_id) = new.assignee_id {
                check_assignee(&tx, project_id, assignee_id)?;
            }
            let mut people = new.people.clone();
            people.sort_unstable();
            people.dedup();
            if !people.is_empty() && lane.kind == LaneKind::Done {
                return invalid(OPEN_PARTS);
            }
            if !people.is_empty() && new.assignee_id.is_some() {
                return invalid(ONE_OR_EACH);
            }
            for user_id in &people {
                check_assignee(&tx, project_id, *user_id)?;
            }
            let labels = get_labels(&tx, project_id)?;
            let label_ids: Vec<i64> = new
                .label_ids
                .iter()
                .copied()
                .filter(|id| labels.iter().any(|label| label.id == *id))
                .collect();

            let number: i64 = tx
                .query_row(
                    "UPDATE projects SET next_number = next_number + 1 WHERE id = ?1
                     RETURNING next_number - 1",
                    [project_id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(StoreError::NotFound("Board"))?;
            let at = now();
            let position = edge_position(&tx, lane.id, new.top)?;
            tx.execute(
                "INSERT INTO tasks (project_id, number, title, notes, lane_id, position, priority,
                                    kind, due, assignee_id, created_by, created_at, updated_at,
                                    completed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?13)",
                params![
                    project_id,
                    number,
                    title,
                    readable_text(&new.notes).trim_end(),
                    lane.id,
                    position,
                    new.priority.unwrap_or(Priority::None).as_str(),
                    new.kind.unwrap_or(TaskKind::Task).as_str(),
                    due,
                    new.assignee_id,
                    actor.user_id,
                    at,
                    (lane.kind == LaneKind::Done).then_some(at),
                ],
            )?;
            let id = tx.last_insert_rowid();
            for label_id in &label_ids {
                tx.execute(
                    "INSERT OR IGNORE INTO task_labels (task_id, label_id) VALUES (?1, ?2)",
                    params![id, label_id],
                )?;
            }
            record(&tx, id, actor, "created", None, Some(&lane.name))?;
            if !people.is_empty() {
                for user_id in &people {
                    tx.execute("INSERT INTO task_parts (task_id, user_id) VALUES (?1, ?2)", params![id, user_id])?;
                }
                record(&tx, id, actor, "people", None, Some(&user_names(&tx, &people)?))?;
            }
            let task = get_task(&tx, id)?;
            tx.commit()?;
            task
        };
        self.notify(Some(project_id));
        Ok(task)
    }

    /// Applies a partial update and writes one history entry per changed field.
    pub fn update_task(&self, actor: Actor, id: i64, patch: TaskPatch) -> StoreResult<Task> {
        let task = {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            let task = get_task(&tx, id)?;
            let mut touched = false;

            if let Some(title) = &patch.title {
                let title = clean(title, "The title", 200)?;
                if title != task.title {
                    tx.execute("UPDATE tasks SET title = ?2 WHERE id = ?1", params![id, title])?;
                    record(&tx, id, actor, "title", Some(&task.title), Some(&title))?;
                    touched = true;
                }
            }
            if let Some(notes) = &patch.notes {
                let notes = readable_text(notes).replace("\r\n", "\n");
                let notes = notes.trim_end();
                if notes.len() > 200_000 {
                    return invalid("The description is too long.");
                }
                if notes != task.notes {
                    tx.execute("UPDATE tasks SET notes = ?2 WHERE id = ?1", params![id, notes])?;
                    record(&tx, id, actor, "notes", None, None)?;
                    touched = true;
                }
            }
            if let Some(lane_id) = patch.lane_id
                && lane_id != task.lane_id
            {
                let lane = get_lane(&tx, lane_id)?;
                let position = edge_position(&tx, lane_id, false)?;
                set_lane(&tx, actor, &task, &lane, position)?;
                touched = true;
            }
            if let Some(priority) = patch.priority
                && priority != task.priority
            {
                tx.execute(
                    "UPDATE tasks SET priority = ?2 WHERE id = ?1",
                    params![id, priority.as_str()],
                )?;
                record(&tx, id, actor, "priority", Some(task.priority.label()), Some(priority.label()))?;
                touched = true;
            }
            if let Some(kind) = patch.kind
                && kind != task.kind
            {
                tx.execute("UPDATE tasks SET kind = ?2 WHERE id = ?1", params![id, kind.as_str()])?;
                record(&tx, id, actor, "kind", Some(task.kind.label()), Some(kind.label()))?;
                touched = true;
            }
            if let Some(due) = &patch.due {
                let due = match due.as_deref().map(str::trim) {
                    None | Some("") => None,
                    Some(date) => Some(clean_date(date)?),
                };
                if due != task.due {
                    tx.execute("UPDATE tasks SET due = ?2 WHERE id = ?1", params![id, due])?;
                    record(&tx, id, actor, "due", task.due.as_deref(), due.as_deref())?;
                    touched = true;
                }
            }
            if let Some(people) = &patch.people {
                let mut wanted = people.clone();
                wanted.sort_unstable();
                wanted.dedup();
                let current: Vec<i64> = task.parts.iter().map(|part| part.user_id).collect();
                if !wanted.is_empty() && patch.assignee_id.is_some_and(|assignee| assignee.is_some()) {
                    return invalid(ONE_OR_EACH);
                }
                if wanted != current {
                    let added: Vec<i64> = wanted.iter().copied().filter(|id| !current.contains(id)).collect();
                    let removed: Vec<i64> = current.iter().copied().filter(|id| !wanted.contains(id)).collect();
                    for user_id in &added {
                        check_assignee(&tx, task.project_id, *user_id)?;
                    }
                    // Work that is each person's is not also one person's.
                    if !wanted.is_empty()
                        && let Some(assignee) = task.assignee_id
                    {
                        let from = user_name(&tx, Some(assignee))?;
                        tx.execute("UPDATE tasks SET assignee_id = NULL WHERE id = ?1", [id])?;
                        record(&tx, id, actor, "assignee", from.as_deref(), None)?;
                    }
                    for user_id in &removed {
                        tx.execute("DELETE FROM task_parts WHERE task_id = ?1 AND user_id = ?2", params![id, user_id])?;
                    }
                    for user_id in &added {
                        tx.execute("INSERT INTO task_parts (task_id, user_id) VALUES (?1, ?2)", params![id, user_id])?;
                    }
                    let from = (!removed.is_empty()).then(|| user_names(&tx, &removed)).transpose()?;
                    let to = (!added.is_empty()).then(|| user_names(&tx, &added)).transpose()?;
                    record(&tx, id, actor, "people", from.as_deref(), to.as_deref())?;
                    touched = true;
                    // Taking off the last person who had it to do leaves nothing to do.
                    if added.is_empty() {
                        finish_when_all_done(&tx, actor, id)?;
                    } else {
                        let current = get_task(&tx, id)?;
                        if patch.lane_id.is_some() && current.completed_at.is_some() {
                            return invalid(OPEN_PARTS);
                        }
                        reopen_shared(&tx, actor, &current)?;
                    }
                }
            }
            // The assignee as it stands now: sharing the work out has cleared it.
            let task = if patch.people.is_some() { get_task(&tx, id)? } else { task };
            if let Some(assignee_id) = patch.assignee_id
                && assignee_id != task.assignee_id
            {
                if assignee_id.is_some() && task.shared() {
                    return invalid(
                        "This work is for each person on its list, so it has no single assignee. Empty 'people' first to give it to one person.",
                    );
                }
                let to = user_name(&tx, assignee_id)?;
                if assignee_id.is_some() && to.is_none() {
                    return Err(StoreError::NotFound("Member"));
                }
                if let Some(assignee_id) = assignee_id {
                    check_assignee(&tx, task.project_id, assignee_id)?;
                }
                let from = user_name(&tx, task.assignee_id)?;
                tx.execute(
                    "UPDATE tasks SET assignee_id = ?2 WHERE id = ?1",
                    params![id, assignee_id],
                )?;
                record(&tx, id, actor, "assignee", from.as_deref(), to.as_deref())?;
                touched = true;
            }
            if let Some(label_ids) = &patch.label_ids {
                let labels = get_labels(&tx, task.project_id)?;
                let mut wanted: Vec<i64> = label_ids
                    .iter()
                    .copied()
                    .filter(|id| labels.iter().any(|label| label.id == *id))
                    .collect();
                wanted.sort_unstable();
                wanted.dedup();
                let mut current = task.label_ids.clone();
                current.sort_unstable();
                if wanted != current {
                    tx.execute("DELETE FROM task_labels WHERE task_id = ?1", [id])?;
                    for label_id in &wanted {
                        tx.execute(
                            "INSERT INTO task_labels (task_id, label_id) VALUES (?1, ?2)",
                            params![id, label_id],
                        )?;
                    }
                    let from = label_names(&labels, &current);
                    let to = label_names(&labels, &wanted);
                    record(&tx, id, actor, "labels", Some(&from), Some(&to))?;
                    touched = true;
                }
            }
            if patch.parked.is_some() || patch.parked_until.is_some() || patch.parked_note.is_some() {
                // A move to Done in this same update has already ended the parking.
                let task = get_task(&tx, id)?;
                let was = task.parked.clone();
                if patch.parked == Some(false) {
                    if let Some(was) = &was {
                        tx.execute(UNPARK, [id])?;
                        record(&tx, id, actor, "parked", Some(&was.words()), None)?;
                        touched = true;
                    }
                } else if patch.parked == Some(true) || was.is_some() {
                    if task.completed_at.is_some() {
                        return invalid("Finished work cannot be parked.");
                    }
                    // Work parked when it was archived stays so, and comes back parked.
                    if task.archived_at.is_some() {
                        return invalid(if was.is_some() {
                            "The parking of archived work cannot be changed. Restore it first, or unpark it."
                        } else {
                            "Archived work cannot be parked. Restore it first."
                        });
                    }
                    let until = match &patch.parked_until {
                        None => was.as_ref().and_then(|was| was.until.clone()),
                        Some(until) => match until.as_deref().map(str::trim) {
                            None | Some("") => None,
                            Some(date) => {
                                let date = clean_date(date)?;
                                if date < crate::format::today().to_string() {
                                    return invalid(format!(
                                        "'{date}' has passed. The day to look at parked work again is today or later."
                                    ));
                                }
                                Some(date)
                            }
                        },
                    };
                    let note = match &patch.parked_note {
                        None => was.as_ref().map(|was| was.note.clone()).unwrap_or_default(),
                        Some(note) => {
                            let note = note.split_whitespace().collect::<Vec<_>>().join(" ");
                            if note.chars().count() > 200 {
                                return invalid("What the work waits for is longer than 200 characters.");
                            }
                            note
                        }
                    };
                    let same = was.as_ref().is_some_and(|was| was.until == until && was.note == note);
                    if !same {
                        let next = Parked { at: now(), until, note };
                        tx.execute(
                            "UPDATE tasks SET parked_at = ?2, parked_until = ?3, parked_note = ?4 WHERE id = ?1",
                            params![id, next.at, next.until, next.note],
                        )?;
                        record(&tx, id, actor, "parked", was.as_ref().map(Parked::words).as_deref(), Some(&next.words()))?;
                        touched = true;
                    }
                } else {
                    return invalid("This work item is not parked. Set 'parked' to true to park it.");
                }
            }
            if let Some(archived) = patch.archived
                && archived != task.archived_at.is_some()
            {
                tx.execute(
                    "UPDATE tasks SET archived_at = ?2 WHERE id = ?1",
                    params![id, archived.then(now)],
                )?;
                if !archived {
                    // Back on the board at the bottom of its lane.
                    let position = edge_position(&tx, task.lane_id, false)?;
                    tx.execute("UPDATE tasks SET position = ?2 WHERE id = ?1", params![id, position])?;
                }
                record(&tx, id, actor, if archived { "archived" } else { "restored" }, None, None)?;
                if !archived && task.shared() {
                    if task.has_open_parts() {
                        reopen_shared(&tx, actor, &task)?;
                    } else {
                        finish_when_all_done(&tx, actor, id)?;
                    }
                }
                touched = true;
            }

            if touched {
                tx.execute("UPDATE tasks SET updated_at = ?2 WHERE id = ?1", params![id, now()])?;
            }
            let task = get_task(&tx, id)?;
            tx.commit()?;
            task
        };
        self.notify(Some(task.project_id));
        Ok(task)
    }

    /// Marks one person's part of shared work as done, or as still to do. People mark
    /// their own part; a team admin may mark anyone's. When the last part is done the
    /// work moves to the board's Done lane.
    pub fn set_part(&self, actor: Actor, id: i64, user_id: i64, done: bool) -> StoreResult<Task> {
        let task = {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            let task = get_task(&tx, id)?;
            if !task.shared() {
                return invalid("This work item has one assignee, not a part for each person. Move it to a Done lane to finish it.");
            }
            let name = user_name(&tx, Some(user_id))?.ok_or(StoreError::NotFound("Member"))?;
            let Some(part) = task.parts.iter().find(|part| part.user_id == user_id) else {
                return invalid(format!("{name} is not one of the people this work is for."));
            };
            if user_id != actor.user_id {
                let admin: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM team_members m JOIN projects p ON p.team_id = m.team_id
                                    WHERE p.id = ?1 AND m.user_id = ?2 AND m.role = 'admin')",
                    [task.project_id, actor.user_id],
                    |row| row.get(0),
                )?;
                if !admin {
                    return invalid(format!("Only {name} or an admin of the team can mark {name}'s part."));
                }
            }
            if task.archived_at.is_some() {
                return invalid("Archived work cannot be marked. Restore it first.");
            }
            if part.done_at.is_some() != done {
                if !done {
                    check_assignee(&tx, task.project_id, user_id)?;
                }
                let at = now();
                tx.execute(
                    "UPDATE task_parts SET done_at = ?3 WHERE task_id = ?1 AND user_id = ?2",
                    params![id, user_id, done.then_some(at)],
                )?;
                // Whose part it is: in `to` once it is done, in `from` when that is taken back.
                let (from, to) = if done { (None, Some(name.as_str())) } else { (Some(name.as_str()), None) };
                record(&tx, id, actor, "part", from, to)?;
                tx.execute("UPDATE tasks SET updated_at = ?2 WHERE id = ?1", params![id, at])?;
                if done {
                    finish_when_all_done(&tx, actor, id)?;
                } else {
                    reopen_shared(&tx, actor, &get_task(&tx, id)?)?;
                }
            }
            let task = get_task(&tx, id)?;
            tx.commit()?;
            task
        };
        self.notify(Some(task.project_id));
        Ok(task)
    }

    /// Drops a work item into a lane, above `before` or at the bottom when `before` is
    /// `None`. This is what dragging a card does.
    pub fn move_task(&self, actor: Actor, id: i64, lane_id: i64, before: Option<i64>) -> StoreResult<Task> {
        let task = {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            let task = get_task(&tx, id)?;
            let lane = get_lane(&tx, lane_id)?;

            let siblings: Vec<(i64, f64)> = tx
                .prepare(
                    "SELECT id, position FROM tasks
                     WHERE lane_id = ?1 AND archived_at IS NULL AND id != ?2
                     ORDER BY position, id",
                )?
                .query_map(params![lane_id, id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<sql::Result<_>>()?;
            let index = before
                .and_then(|before| siblings.iter().position(|(sibling, _)| *sibling == before))
                .unwrap_or(siblings.len());
            let above = index.checked_sub(1).map(|above| siblings[above].1);
            let below = siblings.get(index).map(|(_, position)| *position);
            let position = match (above, below) {
                (None, None) => 1.0,
                (Some(above), None) => above + 1.0,
                (None, Some(below)) => below - 1.0,
                (Some(above), Some(below)) => (above + below) / 2.0,
            };
            set_lane(&tx, actor, &task, &lane, position)?;

            // Halving the gap between neighbors eventually runs out of precision, so
            // space the lane out again when the gap gets tiny.
            if let (Some(above), Some(below)) = (above, below)
                && below - above < 1e-6
            {
                let mut order: Vec<i64> = siblings.iter().map(|(sibling, _)| *sibling).collect();
                order.insert(index, id);
                for (position, sibling) in order.iter().enumerate() {
                    tx.execute(
                        "UPDATE tasks SET position = ?2 WHERE id = ?1",
                        params![sibling, (position + 1) as f64],
                    )?;
                }
            }
            let task = get_task(&tx, id)?;
            tx.commit()?;
            task
        };
        self.notify(Some(task.project_id));
        Ok(task)
    }

    /// Puts a work item in a lane at an exact place, as when a move is undone.
    pub fn place_task(&self, actor: Actor, id: i64, lane_id: i64, position: f64) -> StoreResult<Task> {
        if !position.is_finite() {
            return invalid("That is not a place in a lane.");
        }
        let task = {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            let task = get_task(&tx, id)?;
            let lane = get_lane(&tx, lane_id)?;
            set_lane(&tx, actor, &task, &lane, position)?;
            let task = get_task(&tx, id)?;
            tx.commit()?;
            task
        };
        self.notify(Some(task.project_id));
        Ok(task)
    }

    pub fn add_comment(&self, actor: Actor, id: i64, text: &str) -> StoreResult<(i64, String)> {
        let readable = readable_text(text);
        let text = trim_visible(&readable);
        if text.is_empty() {
            return invalid("A comment cannot be empty.");
        }
        if text.len() > 20_000 {
            return invalid("The comment is too long.");
        }
        let (project_id, comment_id) = {
            let conn = self.db();
            let task = get_task(&conn, id)?;
            record(&conn, id, actor, "comment", None, Some(text))?;
            let comment_id = conn.last_insert_rowid();
            conn.execute("UPDATE tasks SET updated_at = ?2 WHERE id = ?1", params![id, now()])?;
            (task.project_id, comment_id)
        };
        self.notify(Some(project_id));
        Ok((comment_id, text.to_owned()))
    }

    /// Consequences of moving shared work. Only consider destinations visible to
    /// the caller and people already named on the source item.
    pub fn move_warnings(&self, user_id: i64, task: &Task) -> StoreResult<HashMap<i64, String>> {
        let mut warnings = HashMap::new();
        if !task.shared() {
            return Ok(warnings);
        }
        let conn = self.db();
        let mut statement = conn.prepare(&format!(
            "SELECT p.id, u.name, tp.done_at IS NULL,
                    EXISTS (SELECT 1 FROM lanes l WHERE l.project_id = p.id AND l.kind = 'done')
             FROM projects p CROSS JOIN task_parts tp JOIN users u ON u.id = tp.user_id
             WHERE {ON_MY_TEAMS} AND tp.task_id = ?2 AND p.id != ?3
               AND NOT EXISTS (SELECT 1 FROM team_members m WHERE m.team_id = p.team_id AND m.user_id = tp.user_id)
             ORDER BY p.id, LOWER(u.name), u.id"
        ))?;
        let rows = statement.query_map([user_id, task.id, task.project_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?, row.get::<_, bool>(3)?))
        })?;
        let mut changes = HashMap::new();
        for row in rows {
            let (board, name, pending, done_lane) = row?;
            let (names, open, _) = changes.entry(board).or_insert((Vec::new(), 0, done_lane));
            names.push(if pending { format!("{name} (unfinished)") } else { format!("{name} (done)") });
            *open += usize::from(pending);
        }
        for (board, (names, open, done_lane)) in changes {
            let mut warning = format!("This removes {} from the item because they are outside the destination team.", names.join(", "));
            if names.len() == task.parts.len() {
                warning.push_str(" The item will be unassigned.");
            } else if task.has_open_parts() && open == task.parts.len() - task.parts_done() && task.archived_at.is_none() {
                warning.push_str(if done_lane {
                    " Everyone remaining has finished, so the item will move to Done automatically."
                } else {
                    " Everyone remaining has finished, but this board has no Done lane."
                });
            }
            warnings.insert(board, warning);
        }
        Ok(warnings)
    }

    /// Moves a work item to another board. It gets a key on that board, keeps its labels
    /// by name and its history, and keeps its assignee when they are on that board's team.
    pub fn move_to_board(&self, actor: Actor, id: i64, project_id: i64, lane_id: Option<i64>) -> StoreResult<Task> {
        let task = {
            let mut conn = self.db();
            let tx = conn.transaction()?;
            let task = get_task(&tx, id)?;
            if task.project_id == project_id {
                return invalid("The work item is already on that board.");
            }
            let from_lane = get_lane(&tx, task.lane_id)?;
            let lanes = get_lanes(&tx, project_id)?;
            let lane = match lane_id {
                Some(lane_id) => lanes.iter().find(|lane| lane.id == lane_id),
                // The lane of the same name, or else one that means the same.
                None => lanes
                    .iter()
                    .find(|lane| lane.name.eq_ignore_ascii_case(&from_lane.name))
                    .or_else(|| lanes.iter().find(|lane| lane.kind == from_lane.kind))
                    .or(lanes.first()),
            }
            .ok_or(StoreError::NotFound("Lane"))?;

            if lane.kind == LaneKind::Done && task.has_open_parts() {
                return invalid(OPEN_PARTS);
            }
            if lane.kind != LaneKind::Done && task.shared_complete() {
                return invalid(FINISHED_PARTS);
            }
            let old_labels = get_labels(&tx, task.project_id)?;
            let mut new_labels = get_labels(&tx, project_id)?;
            let mut label_ids = Vec::new();
            for label in old_labels.iter().filter(|label| task.label_ids.contains(&label.id)) {
                let found = new_labels.iter().find(|other| other.name.eq_ignore_ascii_case(&label.name)).map(|other| other.id);
                let label_id = match found {
                    Some(label_id) => label_id,
                    None => {
                        tx.execute(
                            "INSERT INTO labels (project_id, name, color) VALUES (?1, ?2, ?3)",
                            params![project_id, label.name, label.color],
                        )?;
                        let label_id = tx.last_insert_rowid();
                        new_labels.push(Label { id: label_id, project_id, name: label.name.clone(), color: label.color.clone() });
                        label_id
                    }
                };
                label_ids.push(label_id);
            }
            let assignee = match task.assignee_id {
                Some(user_id) if on_board(&tx, project_id, user_id)? => Some(user_id),
                _ => None,
            };
            let number: i64 = tx
                .query_row(
                    "UPDATE projects SET next_number = next_number + 1 WHERE id = ?1
                     RETURNING next_number - 1",
                    [project_id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(StoreError::NotFound("Board"))?;
            let at = now();
            let completed = (lane.kind == LaneKind::Done).then(|| task.completed_at.unwrap_or(at));
            let position = edge_position(&tx, lane.id, true)?;
            tx.execute(
                "UPDATE tasks SET project_id = ?2, number = ?3, lane_id = ?4, position = ?5,
                                  assignee_id = ?6, completed_at = ?7, updated_at = ?8
                 WHERE id = ?1",
                params![id, project_id, number, lane.id, position, assignee, completed, at],
            )?;
            if lane.kind == LaneKind::Done {
                tx.execute(UNPARK, [id])?;
            }
            // The people it is for stay when they are on that board's team.
            const OTHER_TEAM: &str = "task_id = ?1 AND user_id NOT IN (
                SELECT m.user_id FROM team_members m JOIN projects p ON p.team_id = m.team_id WHERE p.id = ?2)";
            let dropped: Vec<i64> = tx
                .prepare(&format!("SELECT user_id FROM task_parts WHERE {OTHER_TEAM}"))?
                .query_map(params![id, project_id], |row| row.get(0))?
                .collect::<sql::Result<_>>()?;
            if !dropped.is_empty() {
                tx.execute(&format!("DELETE FROM task_parts WHERE {OTHER_TEAM}"), params![id, project_id])?;
            }
            tx.execute("DELETE FROM task_labels WHERE task_id = ?1", [id])?;
            for label_id in &label_ids {
                tx.execute(
                    "INSERT OR IGNORE INTO task_labels (task_id, label_id) VALUES (?1, ?2)",
                    params![id, label_id],
                )?;
            }
            let old_key = task.key();
            tx.execute("INSERT INTO task_keys (key, task_id) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET task_id = excluded.task_id", params![old_key, id])?;
            let moved = get_task(&tx, id)?;
            record(&tx, id, actor, "board", Some(&old_key), Some(&moved.key()))?;
            // Who is not on the new board's team, and so is no longer on its list.
            if !dropped.is_empty() {
                let names = user_names(&tx, &dropped)?;
                record(&tx, id, actor, "people", Some(&names), None)?;
            }
            let result = if dropped.is_empty() && (!moved.shared() || moved.has_open_parts()) {
                moved
            } else {
                finish_when_all_done(&tx, actor, id)?;
                get_task(&tx, id)?
            };
            tx.commit()?;
            result
        };
        self.notify(None);
        Ok(task)
    }

    /// Recent comments by other people that name a member with `@`, or that are on work
    /// assigned to them. Newest first.
    pub fn mentions(&self, user_id: i64, limit: usize) -> StoreResult<Vec<Mention>> {
        let conn = self.db();
        let (name, email): (String, String) =
            conn.query_row("SELECT name, email FROM users WHERE id = ?1", [user_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let since = now() - 30 * 24 * 60 * 60;
        let rows: Vec<(Change, i64, Option<i64>)> = conn
            .prepare(&format!(
                "SELECT c.id, u.name, u.color, c.agent, c.from_value, c.to_value, c.created_at, c.user_id,
                        c.edited_at IS NOT NULL, c.task_id,
                        CASE WHEN EXISTS (SELECT 1 FROM task_parts tp
                                          WHERE tp.task_id = t.id AND tp.user_id = ?1 AND tp.done_at IS NULL)
                             THEN ?1 ELSE t.assignee_id END
                 FROM task_changes c
                 JOIN tasks t ON t.id = c.task_id
                 JOIN projects p ON p.id = t.project_id
                 LEFT JOIN users u ON u.id = c.user_id
                 WHERE c.field = 'comment' AND c.user_id IS DISTINCT FROM ?1 AND c.created_at >= ?2
                   AND t.archived_at IS NULL AND {ON_MY_TEAMS}
                 ORDER BY c.id DESC LIMIT 1000"
            ))?
            .query_map(params![user_id, since], |row| {
                Ok((
                    Change {
                        id: row.get(0)?,
                        user_name: row.get(1)?,
                        user_color: row.get(2)?,
                        agent: row.get(3)?,
                        field: "comment".to_owned(),
                        from: row.get(4)?,
                        to: row.get(5)?,
                        at: row.get(6)?,
                        user_id: row.get(7)?,
                        edited: row.get(8)?,
                    },
                    row.get(9)?,
                    row.get(10)?,
                ))
            })?
            .collect::<sql::Result<_>>()?;
        let mut mentions = Vec::new();
        for (change, task_id, assignee) in rows {
            let named = change.to.as_deref().is_some_and(|text| names(text, &name, &email));
            if !named && assignee != Some(user_id) {
                continue;
            }
            mentions.push(Mention { task: get_task(&conn, task_id)?, change, named });
            if mentions.len() >= limit {
                break;
            }
        }
        Ok(mentions)
    }

    /// What changed lately on one board, or on every board a member can open. Newest
    /// first.
    pub fn activity(&self, user_id: i64, only: &ActivityFilter, limit: usize) -> StoreResult<Vec<Activity>> {
        let conn = self.db();
        // Changes to work items, and the lines that deleted work items left behind. A link
        // is recorded on both work items; the second one's line is left out when the first
        // one's is among what this reader gets, so that a feed says the event once.
        let activity = conn
            .prepare(&format!(
                "SELECT c.id, u.name, u.color, c.agent, {FIELD}, c.from_value, c.to_value, c.created_at,
                        c.user_id, CASE WHEN c.edited_at IS NOT NULL THEN 1 ELSE 0 END, t.project_id, p.key || '-' || t.number, t.title, 0
                 FROM task_changes c
                 JOIN tasks t ON t.id = c.task_id
                 JOIN projects p ON p.id = t.project_id
                 LEFT JOIN users u ON u.id = c.user_id
                 WHERE {ON_MY_TEAMS} AND (CAST(?2 AS BIGINT) IS NULL OR t.project_id = ?2)
                   AND {HAPPENED_HERE}
                   AND (CAST(?3 AS BIGINT) IS NULL OR c.created_at >= ?3)
                   AND (CAST(?4 AS BIGINT) IS NULL OR c.id < ?4)
                   AND (CAST(?5 AS BIGINT) IS NULL OR p.team_id = ?5)
                   AND (CAST(?6 AS BIGINT) IS NULL OR c.user_id = ?6)
                   AND (CAST(?8 AS BIGINT) IS NULL OR c.task_id IN (SELECT task_id FROM task_followers WHERE user_id = ?8))
                   AND (CAST(?8 AS BIGINT) IS NULL OR c.user_id IS DISTINCT FROM ?8)
                   AND (CAST(?8 AS BIGINT) IS NOT NULL OR c.field NOT IN ('linked', 'unlinked') OR NOT EXISTS (
                        SELECT 1 FROM task_changes c0
                        JOIN tasks t0 ON t0.id = c0.task_id
                        JOIN projects p0 ON p0.id = t0.project_id
                        WHERE c0.id = c.id - 1 AND c0.field IN ('link', 'unlink')
                          AND p0.team_id IN (SELECT team_id FROM team_members WHERE user_id = ?1)
                          AND (CAST(?2 AS BIGINT) IS NULL OR t0.project_id = ?2)
                          AND (CAST(?5 AS BIGINT) IS NULL OR p0.team_id = ?5)))
                 UNION ALL
                 SELECT r.id, u.name, u.color, r.agent, 'deleted', NULL, NULL, r.created_at,
                        r.user_id, 0, r.project_id, r.key, r.title, 1
                 FROM removals r
                 JOIN projects p ON p.id = r.project_id
                 LEFT JOIN users u ON u.id = r.user_id
                 WHERE {ON_MY_TEAMS} AND (CAST(?2 AS BIGINT) IS NULL OR r.project_id = ?2)
                   AND (CAST(?3 AS BIGINT) IS NULL OR r.created_at >= ?3)
                   AND (CAST(?4 AS BIGINT) IS NULL OR r.id < ?4)
                   AND (CAST(?5 AS BIGINT) IS NULL OR p.team_id = ?5)
                   AND (CAST(?6 AS BIGINT) IS NULL OR r.user_id = ?6)
                   AND CAST(?8 AS BIGINT) IS NULL
                 ORDER BY 1 DESC LIMIT ?7"
            ))?
            .query_map(
                params![
                    user_id,
                    only.project_id,
                    only.since,
                    only.before,
                    only.team_id,
                    only.by,
                    limit as i64,
                    only.followed_by
                ],
                |row| {
                    Ok(Activity {
                        change: Change {
                            id: row.get(0)?,
                            user_name: row.get(1)?,
                            user_color: row.get(2)?,
                            agent: row.get(3)?,
                            field: row.get(4)?,
                            from: row.get(5)?,
                            to: row.get(6)?,
                            at: row.get(7)?,
                            user_id: row.get(8)?,
                            edited: row.get(9)?,
                        },
                        project_id: row.get(10)?,
                        key: row.get(11)?,
                        title: row.get(12)?,
                        gone: row.get(13)?,
                    })
                },
            )?
            .collect::<sql::Result<Vec<Activity>>>()?;
        let mut activity = activity;
        for item in &mut activity {
            veil(&conn, Reader::Member(user_id), &mut item.change)?;
        }
        Ok(activity)
    }

    /// Puts a lane at a place among its board's lanes, counted from 0 on the left.
    pub fn place_lane(&self, id: i64, index: usize) -> StoreResult<()> {
        let project_id = {
            let mut conn = self.db();
            let lane = get_lane(&conn, id)?;
            let mut order: Vec<i64> = get_lanes(&conn, lane.project_id)?.iter().map(|lane| lane.id).filter(|other| *other != id).collect();
            order.insert(index.min(order.len()), id);
            let tx = conn.transaction()?;
            for (position, lane_id) in order.iter().enumerate() {
                tx.execute("UPDATE lanes SET position = ?2 WHERE id = ?1", params![lane_id, position as f64])?;
            }
            tx.commit()?;
            lane.project_id
        };
        self.notify(Some(project_id));
        Ok(())
    }

    /// Changes the text of a comment. Only its author can.
    pub fn edit_comment(&self, actor: Actor, change_id: i64, text: &str) -> StoreResult<String> {
        let readable = readable_text(text);
        let text = trim_visible(&readable);
        if text.is_empty() {
            return invalid("A comment cannot be empty. Delete it instead.");
        }
        if text.len() > 20_000 {
            return invalid("The comment is too long.");
        }
        let project_id = {
            let conn = self.db();
            let (task_id, author) = comment_of(&conn, change_id)?;
            // A comment on a board the member cannot open reads as missing.
            if !on_board(&conn, get_task(&conn, task_id)?.project_id, actor.user_id)? {
                return Err(StoreError::NotFound("Comment"));
            }
            if author != Some(actor.user_id) {
                return invalid("Only the person who wrote a comment can change it.");
            }
            conn.execute(
                "UPDATE task_changes SET to_value = ?2, edited_at = ?3 WHERE id = ?1",
                params![change_id, text, now()],
            )?;
            get_task(&conn, task_id)?.project_id
        };
        self.notify(Some(project_id));
        Ok(text.to_owned())
    }

    /// Deletes a comment. Its author can, and so can an admin of the board's team.
    /// History keeps a line saying that a comment was deleted, without its text.
    pub fn delete_comment(&self, actor: Actor, change_id: i64) -> StoreResult<()> {
        let project_id = {
            let conn = self.db();
            let (task_id, author) = comment_of(&conn, change_id)?;
            let task = get_task(&conn, task_id)?;
            let admin: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM team_members m JOIN projects p ON p.team_id = m.team_id
                                WHERE p.id = ?1 AND m.user_id = ?2 AND m.role = 'admin')",
                [task.project_id, actor.user_id],
                |row| row.get(0),
            )?;
            if !on_board(&conn, task.project_id, actor.user_id)? {
                return Err(StoreError::NotFound("Comment"));
            }
            if author != Some(actor.user_id) && !admin {
                return invalid("Only the person who wrote a comment, or a team admin, can delete it.");
            }
            let name: Option<String> = conn
                .query_row(
                    "SELECT COALESCE(u.name, c.from_value) FROM task_changes c
                     LEFT JOIN users u ON u.id = c.user_id WHERE c.id = ?1",
                    [change_id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            conn.execute("DELETE FROM task_changes WHERE id = ?1", [change_id])?;
            record(&conn, task_id, actor, "comment-deleted", name.as_deref(), None)?;
            task.project_id
        };
        self.notify(Some(project_id));
        Ok(())
    }

    /// Ticks or unticks the checklist item at `index` in a work item's description,
    /// counting `- [ ]` items from the top.
    pub fn toggle_check(&self, actor: Actor, id: i64, index: usize) -> StoreResult<Task> {
        let notes = self.task(id)?.notes;
        let mut seen = 0;
        let mut found = false;
        let mut lines: Vec<String> = Vec::new();
        let mut fenced = false;
        for line in notes.split('\n') {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                fenced = !fenced;
            }
            let marker = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("+ "))
                .or_else(|| {
                    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
                    (digits > 0)
                        .then(|| &trimmed[digits..])
                        .and_then(|rest| rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")))
                })
                .map(str::trim_start);
            let state = marker.and_then(|rest| match rest.get(..3) {
                Some("[ ]") => Some(false),
                Some("[x]" | "[X]") => Some(true),
                _ => None,
            });
            match state {
                Some(checked) if !fenced => {
                    if seen == index && !found {
                        found = true;
                        let at = line.len() - marker.map_or(0, str::len);
                        let mark = if checked { "[ ]" } else { "[x]" };
                        lines.push(format!("{}{}{}", &line[..at], mark, &line[at + 3..]));
                    } else {
                        lines.push(line.to_owned());
                    }
                    seen += 1;
                }
                _ => lines.push(line.to_owned()),
            }
        }
        if !found {
            return Err(StoreError::NotFound("Checklist item"));
        }
        let patch = TaskPatch { notes: Some(lines.join("\n")), ..TaskPatch::default() };
        self.update_task(actor, id, patch)
    }

    /// Deletes a work item for good, with its history. Only archived items can go, so
    /// nothing disappears from the board in one step.
    /// Deletes an archived work item with its history. One line stays behind for the
    /// activity pages: who deleted what.
    pub fn delete_task(&self, actor: Actor, id: i64) -> StoreResult<()> {
        let project_id = {
            let mut conn = self.db();
            let task = get_task(&conn, id)?;
            if task.archived_at.is_none() {
                return invalid("Archive the work item before deleting it.");
            }
            let at = now();
            let tx = conn.transaction()?;
            // A last change takes the next id of the history, which the line left behind keeps.
            tx.execute(
                "INSERT INTO task_changes (task_id, user_id, agent, field, created_at) VALUES (?1, ?2, ?3, 'deleted', ?4)",
                params![id, actor.user_id, actor.agent, at],
            )?;
            let line = tx.last_insert_rowid();
            tx.execute("DELETE FROM tasks WHERE id = ?1", [id])?;
            tx.execute(
                "INSERT INTO removals (id, project_id, user_id, agent, key, title, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![line, task.project_id, actor.user_id, actor.agent, task.key(), task.title, at],
            )?;
            tx.commit()?;
            task.project_id
        };
        self.notify(Some(project_id));
        Ok(())
    }

    /// Who deleted the work item that had this key for good, and when, if anyone did.
    /// The first value is the board it was on.
    pub fn removal(&self, key: &str) -> StoreResult<Option<(i64, Option<String>, i64)>> {
        let conn = self.db();
        Ok(conn
            .query_row(
                "SELECT r.project_id, u.name, r.created_at FROM removals r
                 LEFT JOIN users u ON u.id = r.user_id
                 WHERE UPPER(r.key) = UPPER(?1) ORDER BY r.id DESC LIMIT 1",
                [key.trim()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?)
    }

    // ----- Following and links ----------------------------------------------------------

    /// Starts or stops following a work item. Changes others make to followed work show
    /// up under My work.
    pub fn set_following(&self, user_id: i64, task_id: i64, on: bool) -> StoreResult<()> {
        let project_id = {
            let conn = self.db();
            let task = get_task(&conn, task_id)?;
            if on {
                conn.execute(
                    "INSERT OR IGNORE INTO task_followers (task_id, user_id) VALUES (?1, ?2)",
                    params![task_id, user_id],
                )?;
            } else {
                conn.execute(
                    "DELETE FROM task_followers WHERE task_id = ?1 AND user_id = ?2",
                    params![task_id, user_id],
                )?;
            }
            task.project_id
        };
        self.notify(Some(project_id));
        Ok(())
    }

    pub fn is_following(&self, user_id: i64, task_id: i64) -> StoreResult<bool> {
        Ok(self.db().query_row(
            "SELECT EXISTS (SELECT 1 FROM task_followers WHERE task_id = ?1 AND user_id = ?2)",
            params![task_id, user_id],
            |row| row.get(0),
        )?)
    }

    /// The work items of a board that something unfinished blocks.
    pub fn blocked_ids(&self, project_id: i64) -> StoreResult<Vec<i64>> {
        let conn = self.db();
        let ids = conn
            .prepare(
                "SELECT DISTINCT l.to_task FROM task_links l
                 JOIN tasks t ON t.id = l.to_task
                 JOIN tasks b ON b.id = l.from_task
                 JOIN lanes ln ON ln.id = b.lane_id
                 WHERE l.kind = 'blocks' AND t.project_id = ?1 AND b.archived_at IS NULL AND ln.kind != 'done'",
            )?
            .query_map([project_id], |row| row.get(0))?
            .collect::<sql::Result<_>>()?;
        Ok(ids)
    }

    /// The work items a work item is linked to, blockers first.
    pub fn links(&self, task_id: i64) -> StoreResult<Vec<Link>> {
        let conn = self.db();
        let rows: Vec<(i64, i64, String)> = conn
            .prepare("SELECT from_task, to_task, kind FROM task_links WHERE from_task = ?1 OR to_task = ?1 ORDER BY id")?
            .query_map([task_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<sql::Result<_>>()?;
        let mut links = Vec::new();
        for (from, to, kind) in rows {
            let (relation, other) = match (kind.as_str(), from == task_id) {
                ("blocks", true) => (Relation::Blocks, to),
                ("blocks", false) => (Relation::BlockedBy, from),
                (_, true) => (Relation::RelatesTo, to),
                (_, false) => (Relation::RelatesTo, from),
            };
            links.push(Link { relation, task: get_task(&conn, other)? });
        }
        links.sort_by_key(|link| match link.relation {
            Relation::BlockedBy => 0,
            Relation::Blocks => 1,
            Relation::RelatesTo => 2,
        });
        Ok(links)
    }

    /// Work items a member could link one to, for the list under the Links field. With
    /// nothing typed these are the others on its board; otherwise those on every board the
    /// member can open whose key or title holds what was typed. Unfinished work and the
    /// item's own board come first. Archived work and work already linked are left out.
    pub fn link_options(&self, user_id: i64, task_id: i64, query: &str, limit: usize) -> StoreResult<Vec<Task>> {
        let query = query.trim();
        let escaped = query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let conn = self.db();
        let task = get_task(&conn, task_id)?;
        let narrowed = if query.is_empty() {
            "t.project_id = ?3 AND CAST(?4 AS TEXT) IS NOT NULL"
        } else {
            "(LOWER(t.title) LIKE LOWER(?4) ESCAPE '\\' OR LOWER(p.key || '-' || t.number) LIKE LOWER(?4) ESCAPE '\\')"
        };
        let tasks = conn
            .prepare(&format!(
                "{TASK_SELECT} JOIN lanes l ON l.id = t.lane_id
                 WHERE t.archived_at IS NULL AND {ON_MY_TEAMS} AND t.id != ?2
                   AND t.id NOT IN (SELECT to_task FROM task_links WHERE from_task = ?2)
                   AND t.id NOT IN (SELECT from_task FROM task_links WHERE to_task = ?2)
                   AND {narrowed}
                 ORDER BY (t.project_id = ?3) DESC, (l.kind = 'done'), t.updated_at DESC, t.id DESC
                 LIMIT ?5"
            ))?
            .query_map(params![user_id, task_id, task.project_id, pattern, limit as i64], task_row)?
            .collect::<sql::Result<_>>()?;
        Ok(tasks)
    }

    /// Ties two work items together. Both histories say so.
    pub fn link_tasks(&self, actor: Actor, task_id: i64, other_id: i64, relation: Relation) -> StoreResult<()> {
        if task_id == other_id {
            return invalid("A work item cannot be linked to itself.");
        }
        {
            let mut conn = self.db();
            let task = get_task(&conn, task_id)?;
            let other = get_task(&conn, other_id)?;
            let (from, to, kind) = match relation {
                Relation::Blocks => (task_id, other_id, "blocks"),
                Relation::BlockedBy => (other_id, task_id, "blocks"),
                Relation::RelatesTo => (task_id.min(other_id), task_id.max(other_id), "relates"),
            };
            let tx = conn.transaction()?;
            // One link per pair: two work items that block each other would say nothing.
            let linked: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM task_links
                 WHERE (from_task = ?1 AND to_task = ?2) OR (from_task = ?2 AND to_task = ?1))",
                params![task_id, other_id],
                |row| row.get(0),
            )?;
            if linked {
                return invalid(format!(
                    "{} and {} are already linked. Remove that link first to change it.",
                    task.key(),
                    other.key()
                ));
            }
            tx.execute(
                "INSERT INTO task_links (from_task, to_task, kind, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![from, to, kind, now()],
            )?;
            record(&tx, task_id, actor, "link", None, Some(&format!("{} {}", relation.phrase(), other.key())))?;
            // The other work item's line is the same event seen from there. It is marked as
            // such, so that a feed of many work items can say the event once.
            record(&tx, other_id, actor, "linked", None, Some(&format!("{} {}", relation.reversed().phrase(), task.key())))?;
            tx.commit()?;
        }
        self.notify(None);
        Ok(())
    }

    /// Removes every link between two work items. Returns how many there were.
    pub fn unlink_tasks(&self, actor: Actor, task_id: i64, other_id: i64) -> StoreResult<usize> {
        let removed = {
            let mut conn = self.db();
            let task = get_task(&conn, task_id)?;
            let other = get_task(&conn, other_id)?;
            let tx = conn.transaction()?;
            let removed = tx.execute(
                "DELETE FROM task_links
                 WHERE (from_task = ?1 AND to_task = ?2) OR (from_task = ?2 AND to_task = ?1)",
                params![task_id, other_id],
            )?;
            if removed > 0 {
                record(&tx, task_id, actor, "unlink", Some(&other.key()), None)?;
                record(&tx, other_id, actor, "unlinked", Some(&task.key()), None)?;
            }
            tx.commit()?;
            removed
        };
        if removed > 0 {
            self.notify(None);
        }
        Ok(removed)
    }

    /// A work item's history as one member may read it, oldest first.
    pub fn history_for(&self, user_id: i64, task_id: i64) -> StoreResult<Vec<Change>> {
        let mut changes = self.history(task_id)?;
        let conn = self.db();
        for change in &mut changes {
            veil(&conn, Reader::Member(user_id), change)?;
        }
        Ok(changes)
    }

    /// A work item's history, oldest first.
    pub fn history(&self, task_id: i64) -> StoreResult<Vec<Change>> {
        let conn = self.db();
        let changes = conn
            .prepare(
                &format!(
                    "SELECT c.id, u.name, u.color, c.agent, {FIELD}, c.from_value, c.to_value, c.created_at,
                            c.user_id, c.edited_at IS NOT NULL
                     FROM task_changes c LEFT JOIN users u ON u.id = c.user_id
                     WHERE c.task_id = ?1 ORDER BY c.id"
                ),
            )?
            .query_map([task_id], |row| {
                Ok(Change {
                    id: row.get(0)?,
                    user_id: row.get(8)?,
                    edited: row.get(9)?,
                    user_name: row.get(1)?,
                    user_color: row.get(2)?,
                    agent: row.get(3)?,
                    field: row.get(4)?,
                    from: row.get(5)?,
                    to: row.get(6)?,
                    at: row.get(7)?,
                })
            })?
            .collect::<sql::Result<_>>()?;
        Ok(changes)
    }

    /// Match every search term in the key, title, notes or comments of visible work.
    pub fn search(
        &self,
        user_id: i64,
        query: &str,
        project_id: Option<i64>,
        archived: bool,
        limit: usize,
    ) -> StoreResult<Vec<Task>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        use sql::ToValue;
        let pattern = |word: &str| {
            let escaped = word.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
            format!("%{escaped}%")
        };
        let compact: String = query.split_whitespace().collect();
        let mut args = vec![
            user_id.to_value(), pattern(query).to_value(), project_id.to_value(),
            (limit as i64).to_value(), archived.to_value(), compact.to_value(),
        ];
        // Bind each word independently so order and intervening words do not
        // matter. Bound the SQL size for pasted text, keeping the rest as a phrase.
        let mut predicates = Vec::new();
        for word in query.splitn(12, char::is_whitespace).map(str::trim).filter(|s| !s.is_empty()) {
            args.push(pattern(word).to_value());
            let n = args.len();
            predicates.push(format!(
                "(LOWER(t.title) LIKE LOWER(?{n}) ESCAPE '\\'
                  OR LOWER(t.notes) LIKE LOWER(?{n}) ESCAPE '\\'
                  OR LOWER(p.key || '-' || t.number) LIKE LOWER(?{n}) ESCAPE '\\'
                  OR t.id IN (SELECT task_id FROM task_keys WHERE LOWER(key) LIKE LOWER(?{n}) ESCAPE '\\')
                  OR t.id IN (SELECT task_id FROM task_changes WHERE field = 'comment'
                              AND LOWER(to_value) LIKE LOWER(?{n}) ESCAPE '\\'))"
            ));
        }
        let all_words = predicates.join(" AND ");
        let conn = self.db();
        let tasks = conn
            .prepare(&format!(
                "{TASK_SELECT}
                 WHERE (?5 OR t.archived_at IS NULL) AND {ON_MY_TEAMS}
                   AND (CAST(?3 AS BIGINT) IS NULL OR t.project_id = ?3)
                   AND (({all_words}) OR LOWER(p.key || t.number) = LOWER(?6)
                        OR t.id IN (SELECT task_id FROM task_keys WHERE LOWER(REPLACE(key, '-', '')) = LOWER(?6)))
                 ORDER BY t.archived_at IS NOT NULL, (LOWER(p.key || t.number) = LOWER(?6)) DESC,
                          (LOWER(t.title) LIKE LOWER(?2) ESCAPE '\\') DESC, t.updated_at DESC
                 LIMIT ?4"
            ))?
            .query_map(sql::params_from_iter(args), task_row)?
            .collect::<sql::Result<_>>()?;
        Ok(tasks)
    }

    /// Open work items assigned to a member, across every space, soonest due first.
    pub fn assigned_to(&self, user_id: i64) -> StoreResult<Vec<Task>> {
        let conn = self.db();
        let tasks = conn
            .prepare(&format!(
                "{TASK_SELECT} JOIN lanes l ON l.id = t.lane_id
                 WHERE (t.assignee_id = ?1
                        OR EXISTS (SELECT 1 FROM task_parts tp
                                   WHERE tp.task_id = t.id AND tp.user_id = ?1 AND tp.done_at IS NULL))
                   AND t.archived_at IS NULL AND l.kind != 'done'
                   AND {ON_MY_TEAMS}
                 ORDER BY t.due IS NULL, t.due, t.updated_at DESC"
            ))?
            .query_map([user_id], task_row)?
            .collect::<sql::Result<_>>()?;
        Ok(tasks)
    }

    /// Work items in lanes of one kind on every board a user can see, soonest due first.
    /// Done items are the most recently finished.
    pub fn work_of_kind(&self, user_id: i64, kind: LaneKind, team: Option<i64>, limit: i64) -> StoreResult<Vec<Task>> {
        let conn = self.db();
        let order = if kind == LaneKind::Done {
            "t.completed_at DESC NULLS LAST, t.id DESC"
        } else {
            "t.due IS NULL, t.due, t.updated_at DESC, t.id"
        };
        let tasks = conn
            .prepare(&format!(
                "{TASK_SELECT} JOIN lanes l ON l.id = t.lane_id
                 WHERE t.archived_at IS NULL AND l.kind = ?2 AND {ON_MY_TEAMS}
                   AND (CAST(?3 AS BIGINT) IS NULL OR p.team_id = ?3)
                 ORDER BY {order}
                 LIMIT ?4"
            ))?
            .query_map(params![user_id, kind.as_str(), team, limit], task_row)?
            .collect::<sql::Result<_>>()?;
        Ok(tasks)
    }

    /// Every unfinished work item on the boards a user can see, or on those of one of
    /// their teams, soonest due first.
    pub fn open_work(&self, user_id: i64, team_id: Option<i64>) -> StoreResult<Vec<OpenWork>> {
        let conn = self.db();
        let kinds: HashMap<i64, LaneKind> = conn
            .prepare(&format!(
                "SELECT l.id, l.kind FROM lanes l JOIN projects p ON p.id = l.project_id WHERE {ON_MY_TEAMS}"
            ))?
            .query_map([user_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?
            .collect::<sql::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(id, kind)| Some((id, LaneKind::parse(&kind)?)))
            .collect();
        // Since when each work item has had a blocker that is not finished.
        // When work that was finished or archived came back: it blocks again from then.
        let reopened: HashMap<i64, i64> = conn
            .prepare(
                "SELECT c.task_id, max(c.created_at) FROM task_changes c
                 JOIN tasks ct ON ct.id = c.task_id
                 WHERE c.field = 'restored'
                    OR (c.field = 'lane' AND EXISTS (
                            SELECT 1 FROM lanes ol
                            WHERE ol.project_id = ct.project_id AND ol.name = c.from_value AND ol.kind = 'done'))
                 GROUP BY c.task_id",
            )?
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?
            .collect::<sql::Result<Vec<_>>>()?
            .into_iter()
            .collect();
        // The one that has blocked longest is named, unless it is on a board of a team the
        // asker is not on.
        let mut blocked: HashMap<i64, (i64, Option<String>)> = HashMap::new();
        let blockers = conn
            .prepare(
                "SELECT l.to_task, l.created_at, bp.key, b.number,
                        CASE WHEN bp.team_id IN (SELECT team_id FROM team_members WHERE user_id = ?1)
                             THEN 1 ELSE 0 END,
                        b.id
                 FROM task_links l
                 JOIN tasks b ON b.id = l.from_task
                 JOIN lanes ln ON ln.id = b.lane_id
                 JOIN projects bp ON bp.id = b.project_id
                 WHERE l.kind = 'blocks' AND b.archived_at IS NULL AND ln.kind != 'done'
                 ORDER BY l.created_at, b.id",
            )?
            .query_map([user_id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?
            .collect::<sql::Result<Vec<_>>>()?;
        for (task, linked, key, number, mine, blocker) in blockers {
            let since = reopened.get(&blocker).map_or(linked, |back| linked.max(*back));
            let by = (mine != 0).then(|| format!("{key}-{number}"));
            match blocked.get(&task) {
                Some((known, _)) if *known <= since => {}
                _ => {
                    blocked.insert(task, (since, by));
                }
            }
        }
        let only = if team_id.is_some() { "AND p.team_id = ?2" } else { "" };
        let sql = format!(
            "{TASK_SELECT} JOIN lanes l ON l.id = t.lane_id
             WHERE t.archived_at IS NULL AND l.kind != 'done' AND {ON_MY_TEAMS} {only}
             ORDER BY t.due IS NULL, t.due, t.updated_at, t.id"
        );
        let mut statement = conn.prepare(&sql)?;
        let tasks: Vec<Task> = match team_id {
            Some(team_id) => statement.query_map(params![user_id, team_id], task_row)?.collect::<sql::Result<_>>()?,
            None => statement.query_map([user_id], task_row)?.collect::<sql::Result<_>>()?,
        };
        Ok(tasks
            .into_iter()
            .filter_map(|task| {
                let lane = *kinds.get(&task.lane_id)?;
                let (blocked_since, blocked_by) = match blocked.get(&task.id) {
                    Some((since, by)) => (Some(*since), by.clone()),
                    None => (None, None),
                };
                Some(OpenWork { task, lane, blocked_since, blocked_by })
            })
            .collect())
    }

    /// Open work items past their due date on every board a user can see, oldest first.
    pub fn overdue(&self, user_id: i64, team: Option<i64>, board: Option<i64>, limit: i64) -> StoreResult<Vec<Task>> {
        let conn = self.db();
        let today = jiff::Zoned::now().date().to_string();
        let tasks = conn
            .prepare(&format!(
                "{TASK_SELECT} JOIN lanes l ON l.id = t.lane_id
                 WHERE t.archived_at IS NULL AND l.kind != 'done'
                   AND t.due IS NOT NULL AND t.due < ?2 AND {ON_MY_TEAMS}
                   AND (CAST(?3 AS BIGINT) IS NULL OR p.team_id = ?3)
                   AND (CAST(?4 AS BIGINT) IS NULL OR p.id = ?4)
                 ORDER BY t.due, t.id
                 LIMIT ?5"
            ))?
            .query_map(params![user_id, today, team, board, limit], task_row)?
            .collect::<sql::Result<_>>()?;
        Ok(tasks)
    }

    // ----- Import and export ----------------------------------------------------------

    /// Creates a space from imported data in one transaction.
    pub fn import_project(&self, actor: Actor, team_id: i64, import: &ImportProject) -> StoreResult<Project> {
        if import.lanes.is_empty() {
            return invalid("The import has no lists to turn into lanes.");
        }
        let id = {
            let mut conn = self.db();
            let tx = conn.transaction()?;

            // A board that was exported keeps its key when the key is free here, and its
            // work items keep their numbers, so that WEB-12 is still WEB-12.
            let wanted = import.key.as_deref().and_then(|key| clean_key(key).ok());
            let key = match wanted {
                Some(key)
                    if !tx.query_row("SELECT EXISTS (SELECT 1 FROM projects WHERE key = ?1)", [&key], |row| {
                        row.get::<_, bool>(0)
                    })? =>
                {
                    key
                }
                _ => free_key(&tx, &import.name)?,
            };
            let id = insert_project(&tx, team_id, &import.name, &key, &import.icon, &import.theme)?;
            let mut numbers: Vec<i64> = import.tasks.iter().filter_map(|task| task.number).filter(|number| *number > 0).collect();
            numbers.sort_unstable();
            numbers.dedup();
            let numbered = numbers.len() == import.tasks.len();
            let next_number = if numbered { numbers.last().map_or(1, |last| last + 1) } else { import.tasks.len() as i64 + 1 };

            let mut lane_ids = Vec::new();
            for (position, (name, kind)) in import.lanes.iter().enumerate() {
                let limit = import.limits.get(position).copied().flatten().filter(|limit| (1..=999).contains(limit));
                tx.execute(
                    "INSERT INTO lanes (project_id, name, kind, position, wip_limit) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, clean(name, "A lane name", 40)?, kind.as_str(), position as f64, limit],
                )?;
                lane_ids.push(tx.last_insert_rowid());
            }
            let mut label_ids = Vec::new();
            for (name, color) in &import.labels {
                let color = normalize_color(color).unwrap_or_else(|| PALETTE[11].1.to_owned());
                tx.execute(
                    "INSERT INTO labels (project_id, name, color) VALUES (?1, ?2, ?3)",
                    params![id, clean(name, "A label name", 40)?, color],
                )?;
                label_ids.push(tx.last_insert_rowid());
            }

            let members: Vec<(i64, String)> = tx
                .prepare(
                    "SELECT u.id, u.email FROM users u JOIN team_members m ON m.user_id = u.id
                     WHERE m.team_id = ?1",
                )?
                .query_map([team_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<sql::Result<_>>()?;

            let at = now();
            // Which new work item each exported number became, to carry the links over.
            let mut imported: Vec<(i64, i64)> = Vec::new();
            for (index, task) in import.tasks.iter().enumerate() {
                let Some(&lane_id) = lane_ids.get(task.lane) else { continue };
                let member = |email: &str| members.iter().find(|(_, known)| known.eq_ignore_ascii_case(email)).map(|(id, _)| *id);
                // Each person's work has no single assignee.
                let mut people: Vec<(i64, Option<i64>)> =
                    task.people.iter().filter_map(|(email, done_at)| Some((member(email)?, *done_at))).collect();
                people.sort_by_key(|(id, _)| *id);
                people.dedup_by_key(|(id, _)| *id);
                let assignee_id = task.assignee.as_deref().and_then(member).filter(|_| people.is_empty());
                let done = import.lanes[task.lane].1 == LaneKind::Done;
                let title: String = trim_visible(&readable_text(&task.title)).split_whitespace().collect::<Vec<_>>().join(" ");
                let title: String = title.chars().take(200).collect();
                tx.execute(
                    "INSERT INTO tasks (project_id, number, title, notes, lane_id, position, due,
                                        created_by, created_at, updated_at, completed_at, archived_at,
                                        priority, kind, assignee_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11, ?12, ?13, ?14)",
                    params![
                        id,
                        task.number.filter(|_| numbered).unwrap_or(index as i64 + 1),
                        if title.is_empty() { "Untitled" } else { &title },
                        readable_text(&task.notes).trim_end(),
                        lane_id,
                        index as f64 + 1.0,
                        task.due.as_deref().and_then(|due| clean_date(due).ok()),
                        actor.user_id,
                        at,
                        done.then_some(at),
                        task.archived.then_some(at),
                        task.priority.unwrap_or(Priority::None).as_str(),
                        task.kind.unwrap_or(TaskKind::Task).as_str(),
                        assignee_id,
                    ],
                )?;
                let task_id = tx.last_insert_rowid();
                if let Some(number) = task.number {
                    imported.push((number, task_id));
                }
                for (user_id, done_at) in &people {
                    tx.execute(
                        "INSERT INTO task_parts (task_id, user_id, done_at) VALUES (?1, ?2, ?3)",
                        params![task_id, user_id, done_at.filter(|at| *at > 0)],
                    )?;
                }
                if done && people.iter().any(|(_, at)| at.is_none_or(|at| at <= 0)) {
                    reopen_shared(&tx, actor, &get_task(&tx, task_id)?)?;
                }
                if let Some(parked) = task.parked.as_ref().filter(|_| !done) {
                    let note: String = parked.note.split_whitespace().collect::<Vec<_>>().join(" ");
                    tx.execute(
                        "UPDATE tasks SET parked_at = ?2, parked_until = ?3, parked_note = ?4 WHERE id = ?1",
                        params![
                            task_id,
                            parked.at,
                            parked.until.as_deref().and_then(|until| clean_date(until).ok()),
                            note.chars().take(200).collect::<String>(),
                        ],
                    )?;
                }
                for label in &task.labels {
                    if let Some(label_id) = label_ids.get(*label) {
                        tx.execute(
                            "INSERT OR IGNORE INTO task_labels (task_id, label_id) VALUES (?1, ?2)",
                            params![task_id, label_id],
                        )?;
                    }
                }
                tx.execute(
                    "INSERT INTO task_changes (task_id, user_id, agent, field, to_value, created_at)
                     VALUES (?1, ?2, 0, 'created', 'import', ?3)",
                    params![task_id, actor.user_id, at],
                )?;
                for (author, text, commented_at) in &task.comments {
                    let readable = readable_text(text);
                    let text = trim_visible(&readable);
                    if text.is_empty() {
                        continue;
                    }
                    tx.execute(
                        "INSERT INTO task_changes (task_id, user_id, agent, field, from_value, to_value, created_at)
                         VALUES (?1, NULL, 0, 'comment', ?2, ?3, ?4)",
                        params![task_id, author, text, commented_at],
                    )?;
                }
            }
            let new_id = |number: i64| imported.iter().find(|(known, _)| *known == number).map(|(_, id)| *id);
            for task in &import.tasks {
                let Some(from) = task.number.and_then(new_id) else { continue };
                for (kind, other) in &task.links {
                    let Some(to) = new_id(*other).filter(|to| *to != from) else { continue };
                    let kind = if kind == "blocks" { "blocks" } else { "relates" };
                    tx.execute(
                        "INSERT OR IGNORE INTO task_links (from_task, to_task, kind, created_at) VALUES (?1, ?2, ?3, ?4)",
                        params![from, to, kind, at],
                    )?;
                }
            }
            // Views name labels and people by their ids here, so they are written anew.
            let list = |ids: &[i64]| ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
            let mut view_names: Vec<String> = Vec::new();
            for view in &import.views {
                let Ok(name) = clean_name(&view.name, "The view's name", 40) else { continue };
                if view_names.len() >= MAX_SAVED || view_names.contains(&name.to_lowercase()) {
                    continue;
                }
                let mut labels: Vec<i64> = view.labels.iter().filter_map(|index| label_ids.get(*index).copied()).collect();
                labels.sort_unstable();
                labels.dedup();
                let mut people: Vec<i64> = view
                    .assignees
                    .iter()
                    .filter_map(|who| {
                        if who.eq_ignore_ascii_case("unassigned") {
                            return Some(UNASSIGNED);
                        }
                        members.iter().find(|(_, known)| known.eq_ignore_ascii_case(who)).map(|(id, _)| *id)
                    })
                    .collect();
                people.sort_unstable();
                people.dedup();
                // A view that named only people who are not on this team would show
                // everybody's work under a name that promises less. It stays behind.
                if (labels.is_empty() && !view.labels.is_empty()) || (people.is_empty() && !view.assignees.is_empty()) {
                    continue;
                }
                let mut pairs = Vec::new();
                if !labels.is_empty() {
                    pairs.push(format!("label={}", list(&labels)));
                }
                if !people.is_empty() {
                    pairs.push(format!("assignee={}", list(&people)));
                }
                if !view.priorities.is_empty() {
                    let words: Vec<&str> = view.priorities.iter().map(|priority| priority.as_str()).collect();
                    pairs.push(format!("priority={}", words.join(",")));
                }
                if !view.kinds.is_empty() {
                    let words: Vec<&str> = view.kinds.iter().map(|kind| kind.as_str()).collect();
                    pairs.push(format!("kind={}", words.join(",")));
                }
                if matches!(view.due.as_str(), "overdue" | "week" | "none") {
                    pairs.push(format!("due={}", view.due));
                }
                if view.blocked {
                    pairs.push("blocked=true".to_owned());
                }
                if let Some(parked) = view.parked {
                    pairs.push(format!("parked={parked}"));
                }
                if let Some(each) = view.for_each_person {
                    pairs.push(format!("for_each_person={each}"));
                }
                if pairs.is_empty() {
                    continue;
                }
                tx.execute(
                    "INSERT INTO views (project_id, name, query, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![id, name, pairs.join("&"), at],
                )?;
                view_names.push(name.to_lowercase());
            }
            let mut template_names: Vec<String> = Vec::new();
            for template in &import.templates {
                let Ok(name) = clean_name(&template.name, "The template's name", 60) else { continue };
                if template_names.len() >= MAX_SAVED || template_names.contains(&name.to_lowercase()) {
                    continue;
                }
                let title: String = template.title.split_whitespace().collect::<Vec<_>>().join(" ");
                let title: String = title.chars().take(200).collect();
                let mut labels: Vec<i64> =
                    template.labels.iter().filter_map(|index| label_ids.get(*index).copied()).collect();
                labels.sort_unstable();
                labels.dedup();
                tx.execute(
                    "INSERT INTO templates (project_id, name, title, notes, kind, priority, labels, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        id,
                        name,
                        if title.is_empty() { "Untitled" } else { &title },
                        template.notes.trim_end(),
                        template.kind.unwrap_or(TaskKind::Task).as_str(),
                        template.priority.unwrap_or(Priority::None).as_str(),
                        list(&labels),
                        at,
                    ],
                )?;
                template_names.push(name.to_lowercase());
            }
            tx.execute(
                "UPDATE projects SET next_number = ?2 WHERE id = ?1",
                params![id, next_number],
            )?;
            tx.commit()?;
            id
        };
        self.notify(None);
        self.project(id)
    }

    /// One board with its lanes and their limits, labels, work items, saved views, and
    /// templates, as JSON. Importing the result makes a copy of the board.
    pub fn export_board(&self, project_id: i64) -> StoreResult<serde_json::Value> {
        use serde_json::json;

        let project = self.project(project_id)?;
        let users = self.users()?;
        let lanes = self.lanes(project.id)?;
        let labels = self.labels(project.id)?;
        // Links between work items of this board, from the one that blocks or was named first.
        let links: Vec<(i64, String, String)> = {
            let conn = self.db();
            conn.prepare(
                "SELECT l.from_task, l.kind, p.key || '-' || o.number FROM task_links l
                 JOIN tasks f ON f.id = l.from_task
                 JOIN tasks o ON o.id = l.to_task
                 JOIN projects p ON p.id = o.project_id
                 WHERE f.project_id = ?1 AND o.project_id = ?1 ORDER BY l.id",
            )?
            .query_map([project.id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<sql::Result<_>>()?
        };
        let mut tasks = Vec::new();
        for archived in [false, true] {
            for task in self.tasks(project.id, archived)? {
                let mut changes = self.history(task.id)?;
                {
                    // The file may go to anyone on the team, and to nobody's eyes beyond it.
                    let conn = self.db();
                    for change in &mut changes {
                        veil(&conn, Reader::Team(project.team_id), change)?;
                    }
                }
                let history: Vec<_> = changes
                    .into_iter()
                    .map(|change| {
                        json!({
                            "by": change.user_name,
                            "agent": change.agent,
                            "field": change.field,
                            "from": change.from,
                            "to": change.to,
                            "at": change.at,
                        })
                    })
                    .collect();
                tasks.push(json!({
                    "id": task.key(),
                    "title": task.title,
                    "notes": task.notes,
                    "lane": lanes.iter().find(|lane| lane.id == task.lane_id).map(|lane| &lane.name),
                    "priority": task.priority.as_str(),
                    "type": task.kind.as_str(),
                    "due": task.due,
                    "assignee": users.iter().find(|user| Some(user.id) == task.assignee_id).map(|user| &user.email),
                    "people": task
                        .parts
                        .iter()
                        .filter_map(|part| {
                            let user = users.iter().find(|user| user.id == part.user_id)?;
                            Some(json!({ "person": user.email, "done_at": part.done_at }))
                        })
                        .collect::<Vec<_>>(),
                    "labels": labels.iter().filter(|label| task.label_ids.contains(&label.id)).map(|label| &label.name).collect::<Vec<_>>(),
                    "created_at": task.created_at,
                    "updated_at": task.updated_at,
                    "completed_at": task.completed_at,
                    "archived_at": task.archived_at,
                    "parked": task.parked.as_ref().map(|parked| json!({
                        "at": parked.at,
                        "until": parked.until,
                        "waiting_for": parked.note,
                    })),
                    "links": links
                        .iter()
                        .filter(|(from, _, _)| *from == task.id)
                        .map(|(_, kind, to)| json!({ "relation": kind, "to": to }))
                        .collect::<Vec<_>>(),
                    "history": history,
                }));
            }
        }
        // A view keeps ids. The file names labels, and people by email, so that another
        // installation can find them again.
        let views: Vec<_> = self
            .views(project.id)?
            .iter()
            .map(|view| {
                let mut out = json!({ "name": view.name });
                for pair in view.query.split('&') {
                    let Some((name, value)) = pair.split_once('=') else { continue };
                    let ids = || value.split(',').filter_map(|id| id.parse::<i64>().ok());
                    let words = || value.split(',').filter(|word| !word.is_empty()).collect::<Vec<_>>();
                    match name {
                        "label" => {
                            out["labels"] = json!(
                                ids()
                                    .filter_map(|id| labels.iter().find(|label| label.id == id).map(|label| &label.name))
                                    .collect::<Vec<_>>()
                            );
                        }
                        "assignee" => {
                            out["assignees"] = json!(
                                ids()
                                    .filter_map(|id| {
                                        if id == UNASSIGNED {
                                            return Some("unassigned");
                                        }
                                        users.iter().find(|user| user.id == id).map(|user| user.email.as_str())
                                    })
                                    .collect::<Vec<_>>()
                            );
                        }
                        "priority" => out["priorities"] = json!(words()),
                        "kind" => out["types"] = json!(words()),
                        "due" => out["due"] = json!(value),
                        "blocked" | "parked" | "for_each_person" => out[name] = json!(value == "true"),
                        _ => {}
                    }
                }
                out
            })
            .collect();
        let templates: Vec<_> = self
            .templates(project.id)?
            .iter()
            .map(|template| {
                json!({
                    "name": template.name,
                    "title": template.title,
                    "notes": template.notes,
                    "type": template.kind.as_str(),
                    "priority": template.priority.as_str(),
                    "labels": labels
                        .iter()
                        .filter(|label| template.label_ids.contains(&label.id))
                        .map(|label| &label.name)
                        .collect::<Vec<_>>(),
                })
            })
            .collect();
        Ok(json!({
            "format": "bitop-kanban-board",
            "version": 1,
            "exported_at": now(),
            "key": project.key,
            "name": project.name,
            "icon": project.icon,
            "theme": project.theme,
            "lanes": lanes
                .iter()
                .map(|lane| json!({ "name": lane.name, "status": lane.kind.as_str(), "limit": lane.limit }))
                .collect::<Vec<_>>(),
            "labels": labels.iter().map(|label| json!({ "name": label.name, "color": label.color })).collect::<Vec<_>>(),
            "tasks": tasks,
            "views": views,
            "templates": templates,
        }))
    }

}

/// Keeps a known icon name and replaces anything else with the default.
fn clean_icon(icon: &str) -> String {
    let icon = icon.trim();
    if BOARD_ICONS.contains(&icon) { icon.to_owned() } else { BOARD_ICONS[0].to_owned() }
}

fn team_row(row: &Row<'_>) -> sql::Result<Team> {
    Ok(Team { id: row.get(0)?, slug: row.get(1)?, name: row.get(2)? })
}

/// Refuses a team name another team already has, whatever the capitals.
fn unused_team_name(conn: &Connection, name: &str, except: Option<i64>) -> StoreResult<()> {
    let taken: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM teams WHERE LOWER(name) = LOWER(?1) AND id IS DISTINCT FROM ?2)",
        params![name, except],
        |row| row.get(0),
    )?;
    if taken {
        return invalid(format!("There is already a team named {name}. Pick another name."));
    }
    Ok(())
}

/// Refuses a board name another board of the team already has.
fn unused_board_name(conn: &Connection, team_id: i64, name: &str, except: Option<i64>) -> StoreResult<()> {
    let taken: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM projects
                        WHERE team_id = ?1 AND LOWER(name) = LOWER(?2) AND id IS DISTINCT FROM ?3)",
        params![team_id, name, except],
        |row| row.get(0),
    )?;
    if taken {
        return invalid(format!("This team already has a board named {name}. Pick another name."));
    }
    Ok(())
}

fn free_team_slug(conn: &Connection, name: &str, except: Option<i64>) -> StoreResult<String> {
    let base = match slugify(name) {
        slug if slug == "board" => "team".to_owned(),
        slug => slug,
    };
    let mut slug = base.clone();
    let mut suffix = 2;
    while conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM teams WHERE slug = ?1 AND id IS DISTINCT FROM ?2)",
        params![slug, except],
        |row| row.get::<_, bool>(0),
    )? {
        slug = format!("{base}-{suffix}");
        suffix += 1;
    }
    Ok(slug)
}

/// Refuses to take the admin role from a team's only admin.
fn keep_an_admin(conn: &Connection, team_id: i64, user_id: i64) -> StoreResult<()> {
    let other_admins: i64 = conn.query_row(
        "SELECT count(*) FROM team_members WHERE team_id = ?1 AND role = 'admin' AND user_id != ?2",
        [team_id, user_id],
        |row| row.get(0),
    )?;
    let is_admin: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM team_members
                        WHERE team_id = ?1 AND user_id = ?2 AND role = 'admin')",
        [team_id, user_id],
        |row| row.get(0),
    )?;
    if is_admin && other_admins == 0 {
        return invalid("A team needs an admin. Make someone else an admin first.");
    }
    Ok(())
}

/// Checks that a work item's assignee is on the board's team.
fn check_assignee(conn: &Connection, project_id: i64, user_id: i64) -> StoreResult<()> {
    let member: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM projects p JOIN team_members tm ON tm.team_id = p.team_id
                        WHERE p.id = ?1 AND tm.user_id = ?2)",
        [project_id, user_id],
        |row| row.get(0),
    )?;
    if member { Ok(()) } else { invalid("Only people on this board's team can be assigned.") }
}

fn free_key(conn: &Connection, name: &str) -> StoreResult<String> {
    let base = suggest_key(name);
    let mut key = base.clone();
    let mut suffix = 2;
    while conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE key = ?1)",
        [&key],
        |row| row.get::<_, bool>(0),
    )? {
        key = format!("{}{suffix}", &base[..base.len().min(5)]);
        suffix += 1;
    }
    Ok(key)
}

fn insert_project(
    conn: &Connection,
    team_id: i64,
    name: &str,
    key: &str,
    icon: &str,
    theme: &Theme,
) -> StoreResult<i64> {
    let name = clean_name(name, "The board name", 60)?;
    unused_board_name(conn, team_id, &name, None)?;
    let key = clean_key(key)?;
    let theme = serde_json::to_string(&clean_theme(theme)?).unwrap_or_default();
    let taken: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE key = ?1)",
        [&key],
        |row| row.get(0),
    )?;
    if taken {
        return invalid(format!("The key {key} is already used by another board."));
    }
    // The address is the name in lowercase. A second board of the same name gets a number.
    let base = slugify(&name);
    let mut slug = base.clone();
    let mut suffix = 2;
    while conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE team_id = ?1 AND slug = ?2)",
        params![team_id, slug],
        |row| row.get::<_, bool>(0),
    )? {
        slug = format!("{base}-{suffix}");
        suffix += 1;
    }
    conn.execute(
        "INSERT INTO projects (team_id, slug, key, name, icon, theme, position, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, (SELECT COALESCE(MAX(position), 0) + 1 FROM projects), ?7)",
        params![team_id, slug, key, name, clean_icon(icon), theme, now()],
    )?;
    Ok(conn.last_insert_rowid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PARKED_DAYS;

    fn setup() -> (Store, User, Project) {
        let store = Store::in_memory();
        let user = store.create_user("Ada Lovelace", "ada@example.com", "hash").unwrap();
        let team = store.create_team("Core", user.id).unwrap();
        let project = store
            .create_project(team.id, "Website", "WEB", "globe", &Theme::default())
            .unwrap();
        (store, user, project)
    }

    fn titled(title: &str) -> NewTask {
        NewTask { title: title.to_owned(), ..NewTask::default() }
    }

    #[test]
    fn first_user_owns_the_workspace() {
        let (store, ada, _) = setup();
        assert_eq!(ada.role, Role::Owner);
        let grace = store.create_user("Grace", "grace@example.com", "hash").unwrap();
        assert_eq!(grace.role, Role::Member);
        assert!(store.create_user("Other", "ADA@example.com", "hash").is_err());
        assert!(store.set_user_disabled(ada.id, true).is_err());
    }

    #[test]
    fn overview_and_overdue_scope_before_limiting() {
        let (store, ada, first) = setup();
        let actor = Actor::user(ada.id);
        let team = store.create_team("Second", ada.id).unwrap();
        let second = store.create_project(team.id, "Delivery", "DEL", "globe", &Theme::default()).unwrap();
        let late = |day: &str| NewTask { due: Some(day.into()), ..titled("Late") };
        store.create_task(actor, first.id, late("2020-01-01")).unwrap();
        let task = store.create_task(actor, second.id, late("2020-02-01")).unwrap();
        for items in [
            store.overdue(ada.id, Some(team.id), None, 1).unwrap(),
            store.overdue(ada.id, None, Some(second.id), 1).unwrap(),
            store.work_of_kind(ada.id, LaneKind::Todo, Some(team.id), 1).unwrap(),
        ] {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].id, task.id);
        }
    }

    #[test]
    fn tasks_get_stable_ids_and_land_in_todo() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let first = store.create_task(actor, project.id, titled("First")).unwrap();
        let second = store.create_task(actor, project.id, titled("Second")).unwrap();
        assert_eq!(first.key(), "WEB-1");
        assert_eq!(second.key(), "WEB-2");
        let lanes = store.lanes(project.id).unwrap();
        assert_eq!(lanes.iter().find(|lane| lane.id == first.lane_id).unwrap().kind, LaneKind::Todo);
        assert!(second.position > first.position);
        assert_eq!(store.task_by_key("web-2").unwrap().id, second.id);
        assert!(store.task_by_key("WEB-99").is_err());
    }

    #[test]
    fn moving_orders_cards_and_tracks_completion() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let a = store.create_task(actor, project.id, titled("A")).unwrap();
        let b = store.create_task(actor, project.id, titled("B")).unwrap();
        let c = store.create_task(actor, project.id, titled("C")).unwrap();

        // C above A, in the same lane.
        store.move_task(actor, c.id, a.lane_id, Some(a.id)).unwrap();
        let order: Vec<i64> = store
            .tasks(project.id, false)
            .unwrap()
            .iter()
            .filter(|task| task.lane_id == a.lane_id)
            .map(|task| task.id)
            .collect();
        assert_eq!(order, [c.id, a.id, b.id]);

        let done = store.lanes(project.id).unwrap().into_iter().find(|lane| lane.kind == LaneKind::Done).unwrap();
        let moved = store.move_task(actor, b.id, done.id, None).unwrap();
        assert!(moved.completed_at.is_some());
        let back = store.move_task(actor, b.id, a.lane_id, None).unwrap();
        assert!(back.completed_at.is_none());

        let fields: Vec<String> = store.history(b.id).unwrap().into_iter().map(|change| change.field).collect();
        assert_eq!(fields, ["created", "lane", "lane"]);
    }

    #[test]
    fn repeated_drops_between_neighbors_keep_their_order() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let a = store.create_task(actor, project.id, titled("A")).unwrap();
        let b = store.create_task(actor, project.id, titled("B")).unwrap();
        let mut expected = vec![a.id];
        for index in 0..80 {
            let task = store.create_task(actor, project.id, titled(&format!("T{index}"))).unwrap();
            store.move_task(actor, task.id, a.lane_id, Some(b.id)).unwrap();
            expected.push(task.id);
        }
        expected.push(b.id);
        let order: Vec<i64> = store.tasks(project.id, false).unwrap().iter().map(|task| task.id).collect();
        assert_eq!(order, expected);
    }

    #[test]
    fn updates_write_history_and_merge_typing() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let task = store.create_task(actor, project.id, titled("Draft")).unwrap();
        let label = store.create_label(project.id, "MVP", "#ff00aa").unwrap();
        assert_eq!(label.color, "#FF00AA");

        store.update_task(actor, task.id, TaskPatch { notes: Some("one".into()), ..TaskPatch::default() }).unwrap();
        store.update_task(actor, task.id, TaskPatch { notes: Some("one two".into()), ..TaskPatch::default() }).unwrap();
        store
            .update_task(
                actor,
                task.id,
                TaskPatch {
                    priority: Some(Priority::High),
                    due: Some(Some("2026-12-30".into())),
                    label_ids: Some(vec![label.id]),
                    assignee_id: Some(Some(ada.id)),
                    ..TaskPatch::default()
                },
            )
            .unwrap();
        // Unchanged values add nothing.
        store.update_task(actor, task.id, TaskPatch { priority: Some(Priority::High), ..TaskPatch::default() }).unwrap();

        let history = store.history(task.id).unwrap();
        let fields: Vec<&str> = history.iter().map(|change| change.field.as_str()).collect();
        assert_eq!(fields, ["created", "notes", "priority", "due", "assignee", "labels"]);
        assert_eq!(history[5].to.as_deref(), Some("MVP"));
        assert!(store.update_task(actor, task.id, TaskPatch { due: Some(Some("tomorrow".into())), ..TaskPatch::default() }).is_err());

        let agent = Actor::agent(ada.id);
        store.update_task(agent, task.id, TaskPatch { due: Some(None), ..TaskPatch::default() }).unwrap();
        assert!(store.history(task.id).unwrap().last().unwrap().agent);
        assert_eq!(store.assigned_to(ada.id).unwrap().len(), 1);
    }

    #[test]
    fn archive_then_delete() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let task = store.create_task(actor, project.id, titled("Old")).unwrap();
        assert!(store.delete_task(actor, task.id).is_err());
        store.update_task(actor, task.id, TaskPatch { archived: Some(true), ..TaskPatch::default() }).unwrap();
        assert!(store.tasks(project.id, false).unwrap().is_empty());
        assert_eq!(store.tasks(project.id, true).unwrap().len(), 1);
        assert!(store.search(ada.id, "Old", None, false, 10).unwrap().is_empty());
        assert_eq!(store.search(ada.id, "Old", None, true, 10).unwrap().len(), 1);
        store.delete_task(actor, task.id).unwrap();
        // One line stays behind for the activity pages, and it is the newest.
        let activity = store.activity(ada.id, &ActivityFilter::default(), 10).unwrap();
        assert!(activity[0].gone);
        assert_eq!((activity[0].key.as_str(), activity[0].change.field.as_str()), ("WEB-1", "deleted"));
        assert!(activity.iter().skip(1).all(|item| !item.gone));
        assert!(store.task(task.id).is_err());
    }

    #[test]
    fn deleting_a_lane_keeps_its_cards() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let task = store.create_task(actor, project.id, titled("Keep me")).unwrap();
        store.delete_lane(actor, task.lane_id).unwrap();
        let lanes = store.lanes(project.id).unwrap();
        assert_eq!(lanes.len(), 3);
        assert_eq!(store.task(task.id).unwrap().lane_id, lanes[0].id);
    }

    #[test]
    fn invisible_text_is_trimmed_without_breaking_emoji_or_multiline_comments() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let task = store.create_task(actor, project.id, titled("\u{200b} Real title \u{a0}")).unwrap();
        assert_eq!(task.title, "Real title");
        assert_eq!(trim_visible(" \u{200b}👩‍💻\n☀️  "), "👩‍💻\n☀️");
        assert!(store.add_comment(actor, task.id, "\u{200b}\u{a0}").is_err());
        assert_eq!(readable_text("abc\u{200b}\u{200c}\u{200d}\u{2060}\u{feff} \u{202e}txet\u{202c}"), "abc txet");
        assert_eq!(readable_text("👩‍💻 می‌روم"), "👩‍💻 می‌روم");
        let (comment, saved) = store.add_comment(actor, task.id, "G\u{200b}ood").unwrap();
        assert_eq!(saved, "Good");
        assert_eq!(store.edit_comment(actor, comment, "\u{202e}Edit\u{202c}").unwrap(), "Edit");
        assert!(store.edit_comment(actor, comment, "\u{200d}").is_err());
    }

    #[test]
    fn search_matches_ids_titles_and_notes() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        store.create_task(actor, project.id, NewTask { notes: "uses redis".into(), ..titled("Cache layer") }).unwrap();
        store.create_task(actor, project.id, titled("100% coverage")).unwrap();
        assert!(store.create_task(actor, project.id, titled("\u{200b}\u{a0}")).is_err());
        assert_eq!(store.compact_task(ada.id, "web2").unwrap().key(), "WEB-2");
        assert_eq!(store.search(ada.id, "web 2", None, false, 10).unwrap()[0].key(), "WEB-2");
        assert_eq!(store.search(ada.id, "layer redis", None, false, 10).unwrap().len(), 1);
        assert_eq!(store.search(ada.id, "redis cache", None, false, 10).unwrap().len(), 1);
        assert_eq!(store.search(ada.id, "redis absent", None, false, 10).unwrap().len(), 0);
        assert_eq!(store.search(ada.id, "redis", None, false, 10).unwrap().len(), 1);
        assert_eq!(store.search(ada.id, "web2", None, false, 10).unwrap()[0].key(), "WEB-2");
        assert_eq!(store.search(ada.id, "web-2", None, false, 10).unwrap().len(), 1);
        assert_eq!(store.search(ada.id, "100%", None, false, 10).unwrap().len(), 1);
        assert_eq!(store.search(ada.id, "%", None, false, 10).unwrap().len(), 1);
    }

    #[test]
    fn tokens_and_sessions_identify_users() {
        let (store, ada, _) = setup();
        let secret = store.create_api_token(ada.id, "Claude").unwrap();
        assert_eq!(store.api_token_user(&secret).unwrap().unwrap().id, ada.id);
        assert!(store.api_token_user("bk_nope").unwrap().is_none());

        store.create_session(b"hash", ada.id, now() + 60).unwrap();
        assert!(store.session_user(b"hash").unwrap().is_some());
        store.create_session(b"old", ada.id, now() - 60).unwrap();
        assert!(store.session_user(b"old").unwrap().is_none());
    }

    #[test]
    fn a_deleted_lane_hands_its_work_to_a_lane_that_means_the_same() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let review = store.create_lane(actor, project.id, "In Review", LaneKind::Doing).unwrap();
        let task = store.create_task(actor, project.id, NewTask { lane_id: Some(review.id), ..titled("Checked") }).unwrap();
        let heir = store.delete_lane(actor, review.id).unwrap();
        assert_eq!(heir.kind, LaneKind::Doing);
        assert_eq!(store.task(task.id).unwrap().lane_id, heir.id);
    }

    #[test]
    fn lanes_take_limits_and_boards_keep_views_and_templates() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let lane = store.lanes(project.id).unwrap().remove(0);
        assert_eq!(lane.limit, None);
        store.set_lane_limit(lane.id, Some(3)).unwrap();
        assert_eq!(store.lane(lane.id).unwrap().limit, Some(3));
        assert!(store.set_lane_limit(lane.id, Some(0)).is_err());
        assert!(store.set_lane_limit(lane.id, Some(1000)).is_err());
        store.set_lane_limit(lane.id, None).unwrap();
        assert_eq!(store.lanes(project.id).unwrap()[0].limit, None);

        // A view of the same name gets the new filters; the name needs something to say.
        let view = store.save_view(project.id, "Open bugs", "?kind=bug").unwrap();
        assert_eq!(view.query, "kind=bug");
        let again = store.save_view(project.id, "open BUGS", "kind=bug&priority=high").unwrap();
        assert_eq!(again.id, view.id);
        assert_eq!(store.views(project.id).unwrap().len(), 1);
        assert!(store.save_view(project.id, "***", "kind=bug").is_err());
        assert!(store.save_view(project.id, "Nothing on", "").is_err());
        store.delete_view(view.id).unwrap();
        assert!(store.views(project.id).unwrap().is_empty());

        // A template keeps what a work item is, not whose it is or when it is due.
        let label = store.ensure_label(project.id, "Release").unwrap();
        let new = NewTask {
            title: "Release checklist".to_owned(),
            notes: "- [x] Tag\n- [ ] Announce\n```\n- [x] in code\n```".to_owned(),
            kind: Some(TaskKind::Improvement),
            priority: Some(Priority::High),
            due: Some("2030-01-02".to_owned()),
            assignee_id: Some(ada.id),
            label_ids: vec![label.id],
            ..NewTask::default()
        };
        let task = store.create_task(actor, project.id, new).unwrap();
        let template = store.save_template(task.id, None).unwrap();
        assert_eq!(template.name, "Release checklist");
        assert_eq!(store.save_template(task.id, Some("release CHECKLIST")).unwrap().id, template.id);
        let made = store.create_from_template(actor, template.id, Some(lane.id)).unwrap();
        // Its checklist starts empty, whatever was ticked on the work item it came from.
        assert_eq!(made.title, "Release checklist");
        assert_eq!(made.notes, "- [ ] Tag\n- [ ] Announce\n```\n- [x] in code\n```");
        assert_eq!((made.kind, made.priority, made.lane_id), (TaskKind::Improvement, Priority::High, lane.id));
        assert_eq!(made.label_ids, vec![label.id]);
        assert_eq!((made.due, made.assignee_id), (None, None));

        // An exported board takes its appearance, limits, views and templates along.
        let theme = Theme { colors: vec!["#EF4444".to_owned()], grain: 12, intensity: 70 };
        store.update_project(project.id, None, Some("rocket"), Some(&theme)).unwrap();
        store.set_lane_limit(lane.id, Some(4)).unwrap();
        let mine = format!("label={}&assignee=-1,{}&priority=high,urgent&kind=bug&due=week&blocked=true&parked=false&for_each_person=true", label.id, ada.id);
        store.save_view(project.id, "Mine this week", &mine).unwrap();
        let export = store.export_board(project.id).unwrap();
        assert_eq!(export["lanes"][0]["limit"], 4);
        assert_eq!(export["views"][0]["assignees"], serde_json::json!(["unassigned", "ada@example.com"]));
        let mut import = crate::import::parse(&export.to_string(), "").unwrap();
        import.name = "Website copy".to_owned();
        let copy = store.import_project(actor, project.team_id, &import).unwrap();
        assert_eq!(copy.icon, "rocket");
        assert_eq!(copy.theme, theme);
        let lanes = store.lanes(copy.id).unwrap();
        assert_eq!(lanes.iter().map(|lane| lane.limit).collect::<Vec<_>>()[..2], [Some(4), None]);
        let copied_label = store.labels(copy.id).unwrap().into_iter().find(|label| label.name == "Release").unwrap();
        let views = store.views(copy.id).unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(
            views[0].query,
            format!("label={}&assignee=-1,{}&priority=high,urgent&kind=bug&due=week&blocked=true&parked=false&for_each_person=true", copied_label.id, ada.id)
        );
        let templates = store.templates(copy.id).unwrap();
        assert_eq!(templates.len(), 1);
        assert_eq!((templates[0].name.as_str(), templates[0].title.as_str()), ("release CHECKLIST", "Release checklist"));
        assert_eq!(templates[0].notes, "- [ ] Tag\n- [ ] Announce\n```\n- [x] in code\n```");
        assert_eq!((templates[0].kind, templates[0].priority), (TaskKind::Improvement, Priority::High));
        assert_eq!(templates[0].label_ids, vec![copied_label.id]);

        store.delete_template(template.id).unwrap();
        assert!(store.templates(project.id).unwrap().is_empty());
        assert!(store.create_from_template(actor, template.id, None).is_err());
    }

    #[test]
    fn moving_shared_work_previews_removed_people_and_completion() {
        let (store, ada, first) = setup();
        let actor = Actor::user(ada.id);
        let grace = store.create_user("Grace", "grace@example.com", "hash").unwrap();
        store.add_member(first.team_id, grace.id).unwrap();
        let team = store.create_team("Second", ada.id).unwrap();
        let second = store.create_project(team.id, "Delivery", "DEL", "globe", &Theme::default()).unwrap();
        let new = NewTask { people: vec![ada.id, grace.id], ..titled("Training") };
        let task = store.create_task(actor, first.id, new).unwrap();
        let task = store.set_part(actor, task.id, ada.id, true).unwrap();
        let warnings = store.move_warnings(ada.id, &task).unwrap();
        assert!(warnings[&second.id].contains("Grace (unfinished)"));
        assert!(warnings[&second.id].contains("Done automatically"));
        assert!(store.move_warnings(grace.id, &task).unwrap().is_empty());
        assert!(store.move_to_board(actor, task.id, second.id, None).unwrap().shared_complete());
    }

    #[test]
    fn completed_parts_catch_up_when_a_done_lane_becomes_available() {
        for create in [false, true] {
            let (store, ada, project) = setup();
            let actor = Actor::user(ada.id);
            let done = store.lanes(project.id).unwrap().into_iter().find(|l| l.kind == LaneKind::Done).unwrap();
            store.update_lane(actor, done.id, None, Some(LaneKind::Doing)).unwrap();
            let new = NewTask { people: vec![ada.id], ..titled("Training") };
            let task = store.create_task(actor, project.id, new).unwrap();
            assert!(store.set_part(actor, task.id, ada.id, true).unwrap().completed_at.is_none());
            if create {
                store.create_lane(actor, project.id, "Finished", LaneKind::Done).unwrap();
            } else {
                store.update_lane(actor, done.id, None, Some(LaneKind::Done)).unwrap();
            }
            assert!(store.task(task.id).unwrap().shared_complete());
        }
    }

    #[test]
    fn shared_work_has_a_part_for_each_person() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let grace = store.create_user("Grace", "grace@example.com", "hash").unwrap();
        let linus = store.create_user("Linus", "linus@example.com", "hash").unwrap();
        let outsider = store.create_user("Mallory", "mallory@example.com", "hash").unwrap();
        store.add_member(project.team_id, grace.id).unwrap();
        store.add_member(project.team_id, linus.id).unwrap();
        let lanes = store.lanes(project.id).unwrap();
        let lane = |kind: LaneKind| lanes.iter().find(|lane| lane.kind == kind).unwrap().id;

        // One person's or each person's, not both, and only people on the team.
        let both = NewTask { assignee_id: Some(ada.id), people: vec![grace.id], ..titled("Both") };
        assert!(store.create_task(actor, project.id, both).is_err());
        let stranger = NewTask { people: vec![outsider.id], ..titled("Stranger") };
        assert!(store.create_task(actor, project.id, stranger).is_err());
        let new = NewTask { people: vec![grace.id, ada.id, grace.id, linus.id], ..titled("Take the training") };
        let task = store.create_task(actor, project.id, new).unwrap();
        assert_eq!((task.parts.len(), task.parts_done(), task.assignee_id), (3, 0, None));
        assert!(task.shared() && !task.unowned() && task.is_for(grace.id));
        // Neither a lane edit nor a manual move can hide pending individual work.
        let done_lane = lane(LaneKind::Done);
        assert!(store.move_task(actor, task.id, done_lane, None).is_err());
        assert!(store.update_task(actor, task.id, TaskPatch { lane_id: Some(done_lane), ..Default::default() }).is_err());
        assert!(store.update_lane(actor, task.lane_id, Some("Renamed"), Some(LaneKind::Done)).is_err());
        assert_eq!(store.lane(task.lane_id).unwrap().kind, LaneKind::Todo);
        let invalid = NewTask { people: vec![ada.id], lane_id: Some(done_lane), ..titled("Already done") };
        assert!(store.create_task(actor, project.id, invalid).is_err());
        // It is everyone's work until their part is done, and nobody's to mark but their own.
        let mine = |user: &User| store.assigned_to(user.id).unwrap().iter().any(|other| other.id == task.id);
        assert!(mine(&ada) && mine(&grace) && mine(&linus));
        assert!(store.set_part(Actor::user(grace.id), task.id, linus.id, true).is_err());
        assert!(store.set_part(Actor::user(grace.id), task.id, outsider.id, true).is_err());
        let after = store.set_part(Actor::user(grace.id), task.id, grace.id, true).unwrap();
        assert_eq!((after.parts_done(), after.lane_id), (1, lane(LaneKind::Todo)));
        assert!(!mine(&grace) && mine(&linus) && !after.is_for(grace.id));
        // Marking it again changes nothing, and it can be taken back.
        store.set_part(Actor::user(grace.id), task.id, grace.id, true).unwrap();
        assert_eq!(store.set_part(Actor::user(grace.id), task.id, grace.id, false).unwrap().parts_done(), 0);
        store.set_part(Actor::user(grace.id), task.id, grace.id, true).unwrap();
        // It has no single assignee while it is shared out.
        let patch = TaskPatch { assignee_id: Some(Some(ada.id)), ..TaskPatch::default() };
        assert!(store.update_task(actor, task.id, patch).is_err());
        // An admin of the team marks for others. The last part finishes the work.
        store.set_part(actor, task.id, linus.id, true).unwrap();
        let done = store.set_part(actor, task.id, ada.id, true).unwrap();
        assert_eq!((done.parts_done(), done.lane_id, done.completed_at.is_some()), (3, lane(LaneKind::Done), true));
        let fields: Vec<String> = store.history(task.id).unwrap().into_iter().map(|change| change.field).collect();
        assert_eq!(fields, ["created", "people", "part", "part", "part", "part", "part", "lane"]);
        assert!(store.move_task(actor, task.id, lane(LaneKind::Todo), None).is_err());
        assert!(store.update_lane(actor, done_lane, None, Some(LaneKind::Doing)).is_err());
        // Undoing completion brings the work back to the person's own list.
        let reopened = store.set_part(actor, task.id, ada.id, false).unwrap();
        assert_eq!((reopened.lane_id, reopened.completed_at), (lane(LaneKind::Todo), None));
        assert!(mine(&ada) && !mine(&grace));
        store.update_task(actor, task.id, TaskPatch { archived: Some(true), ..TaskPatch::default() }).unwrap();
        assert!(store.set_part(actor, task.id, ada.id, true).is_err());

        // Sharing out ordinary work clears its assignee. Those who stay keep what they did.
        let plain = NewTask { assignee_id: Some(ada.id), ..titled("Sign the policy") };
        let plain = store.create_task(actor, project.id, plain).unwrap();
        let shared = TaskPatch { people: Some(vec![ada.id, grace.id, linus.id]), ..TaskPatch::default() };
        let shared = store.update_task(actor, plain.id, shared).unwrap();
        assert_eq!((shared.assignee_id, shared.parts.len()), (None, 3));
        store.set_part(actor, plain.id, ada.id, true).unwrap();
        let fewer = TaskPatch { people: Some(vec![ada.id, grace.id]), ..TaskPatch::default() };
        let fewer = store.update_task(actor, plain.id, fewer).unwrap();
        assert_eq!((fewer.parts.len(), fewer.parts_done(), fewer.lane_id), (2, 1, lane(LaneKind::Todo)));
        // Someone who leaves the team takes their open part along, so the work does not
        // wait for them. Taking the last open part away finishes it.
        store.remove_member(actor, project.team_id, linus.id).unwrap();
        store.remove_member(actor, project.team_id, grace.id).unwrap();
        assert_eq!(store.task(plain.id).unwrap().parts.len(), 1);
        assert_eq!(store.task(plain.id).unwrap().lane_id, lane(LaneKind::Done));
        assert!(store.set_part(actor, task.id, linus.id, false).is_err());
        store.add_member(project.team_id, grace.id).unwrap();
        let again = TaskPatch { people: Some(vec![ada.id, grace.id]), ..TaskPatch::default() };
        let expanded = store.update_task(actor, plain.id, again).unwrap();
        assert_eq!(expanded.lane_id, lane(LaneKind::Todo));
        assert!(store.assigned_to(grace.id).unwrap().iter().any(|t| t.id == plain.id));
        let only = TaskPatch { people: Some(vec![ada.id]), ..TaskPatch::default() };
        assert_eq!(store.update_task(actor, plain.id, only).unwrap().lane_id, lane(LaneKind::Done));
        // An empty list makes it ordinary work again.
        let none = TaskPatch { people: Some(Vec::new()), ..TaskPatch::default() };
        let ordinary = store.update_task(actor, plain.id, none).unwrap();
        assert!(!ordinary.shared() && ordinary.unowned());

        // The parts are kept by an export and an import, for the people on the team.
        store.update_task(actor, task.id, TaskPatch { archived: Some(false), ..TaskPatch::default() }).unwrap();
        let export = store.export_board(project.id).unwrap();
        let exported = export["tasks"].as_array().unwrap().iter().find(|item| item["title"] == "Take the training").unwrap();
        assert_eq!(exported["people"].as_array().unwrap().len(), 3);
        let import = crate::import::parse(&export.to_string(), "A copy").unwrap();
        let copy = store.import_project(actor, project.team_id, &import).unwrap();
        let copied = store.tasks(copy.id, false).unwrap().into_iter().find(|item| item.title == "Take the training").unwrap();
        // Linus has left the team, so his part does not come along.
        assert_eq!((copied.parts.len(), copied.parts_done()), (2, 1));
        // The part he did before he left stays on the first board, under his name.
        let gone = store.people_gone(project.id).unwrap();
        assert_eq!(gone.iter().map(|user| user.name.as_str()).collect::<Vec<_>>(), ["Linus"]);
        assert!(store.people_gone(copy.id).unwrap().is_empty());
    }

    #[test]
    fn links_show_from_both_sides_and_followed_work_is_reported() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let first = store.create_task(actor, project.id, titled("Design the API")).unwrap();
        let second = store.create_task(actor, project.id, titled("Build the client")).unwrap();

        store.link_tasks(actor, first.id, second.id, Relation::Blocks).unwrap();
        let seen = store.links(second.id).unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].relation, Relation::BlockedBy);
        assert_eq!(seen[0].task.id, first.id);
        assert_eq!(store.blocked_ids(project.id).unwrap(), vec![second.id]);
        // One link per pair, whichever way round, and none to itself.
        assert!(store.link_tasks(actor, second.id, first.id, Relation::RelatesTo).is_err());
        assert!(store.link_tasks(actor, first.id, first.id, Relation::RelatesTo).is_err());
        assert!(store.history(second.id).unwrap().iter().any(|change| change.field == "link"));

        let followed = ActivityFilter { followed_by: Some(ada.id), ..ActivityFilter::default() };
        assert!(store.activity(ada.id, &followed, 50).unwrap().is_empty());
        store.set_following(ada.id, second.id, true).unwrap();
        assert!(store.is_following(ada.id, second.id).unwrap());
        // What she did herself is no news to her. What a teammate does is.
        assert!(store.activity(ada.id, &followed, 50).unwrap().is_empty());
        let grace = store.create_user("Grace", "grace@example.com", "hash").unwrap();
        store.add_member(project.team_id, grace.id).unwrap();
        store.add_comment(Actor::user(grace.id), second.id, "On it").unwrap();
        store.add_comment(Actor::user(grace.id), first.id, "Not followed").unwrap();
        let news = store.activity(ada.id, &followed, 50).unwrap();
        assert!(news.len() == 1 && news[0].key == second.key() && news[0].change.field == "comment");

        // One line in a feed of many work items, and the key hidden from a stranger's eyes.
        let feed = store.activity(ada.id, &ActivityFilter::default(), 50).unwrap();
        assert_eq!(feed.iter().filter(|item| item.change.field == "link").count(), 1);
        let mut line = store.history(second.id).unwrap().into_iter().find(|change| change.field == "link").unwrap();
        veil(&store.db(), Reader::Team(project.team_id + 1), &mut line).unwrap();
        assert_eq!(line.to.as_deref(), Some("is blocked by a work item on another team's board"));

        // An export carries the link, and importing it elsewhere brings it back.
        let export = store.export_board(project.id).unwrap();
        let mut import = crate::import::parse(&export.to_string(), "").unwrap();
        import.name = "Website copy".to_owned();
        let copy = store.import_project(actor, project.team_id, &import).unwrap();
        let copied = store.tasks(copy.id, false).unwrap();
        let blocked = copied.iter().find(|task| task.title == "Build the client").unwrap();
        assert_eq!(store.blocked_ids(copy.id).unwrap(), vec![blocked.id]);

        assert_eq!(store.unlink_tasks(actor, second.id, first.id).unwrap(), 1);
        assert!(store.links(first.id).unwrap().is_empty());
        // A comment is found by its words.
        store.add_comment(actor, first.id, "Waiting on the zebra migration").unwrap();
        assert_eq!(store.search(ada.id, "zebra", None, false, 10).unwrap().len(), 1);
    }

    #[test]
    fn open_work_says_what_needs_a_look() {
        let (store, ada, project) = setup();
        let actor = Actor::user(ada.id);
        let lanes = store.lanes(project.id).unwrap();
        let lane = |kind: LaneKind| lanes.iter().find(|lane| lane.kind == kind).unwrap().id;
        let make = |title: &str, kind: LaneKind, mine: bool| {
            let new = NewTask {
                title: title.to_owned(),
                lane_id: Some(lane(kind)),
                assignee_id: mine.then_some(ada.id),
                ..NewTask::default()
            };
            store.create_task(actor, project.id, new).unwrap()
        };
        let age = |id: i64, days: i64| {
            store.db().execute("UPDATE tasks SET updated_at = ?2 WHERE id = ?1", params![id, now() - days * DAY_SECS]).unwrap();
        };

        let waiting = make("Nobody has this", LaneKind::Todo, false);
        make("An idea for later", LaneKind::Backlog, false);
        let fine = make("In hand", LaneKind::Doing, true);
        let late = make("Late", LaneKind::Todo, true);
        store.update_task(actor, late.id, TaskPatch { due: Some(Some("2020-01-01".to_owned())), ..TaskPatch::default() }).unwrap();
        let pressing = make("Pressing", LaneKind::Doing, true);
        store.update_task(actor, pressing.id, TaskPatch { priority: Some(Priority::Urgent), ..TaskPatch::default() }).unwrap();
        let stalled = make("Stalled", LaneKind::Doing, true);
        age(stalled.id, QUIET_DOING_DAYS + 1);
        let resting = make("Resting in To Do", LaneKind::Todo, true);
        age(resting.id, QUIET_DOING_DAYS + 1);
        let forgotten = make("Forgotten in To Do", LaneKind::Todo, true);
        age(forgotten.id, QUIET_TODO_DAYS + 1);
        let held = make("Held up", LaneKind::Todo, true);
        let fresh = make("Held up since today", LaneKind::Todo, true);
        store.link_tasks(actor, fine.id, held.id, Relation::Blocks).unwrap();
        store.link_tasks(actor, fine.id, fresh.id, Relation::Blocks).unwrap();
        store
            .db()
            .execute(
                "UPDATE task_links SET created_at = ?2 WHERE to_task = ?1",
                params![held.id, now() - (BLOCKED_DAYS + 2) * DAY_SECS],
            )
            .unwrap();
        // Linking counts as a change, so set the age of the blocked one after it.
        let finished = make("Finished", LaneKind::Done, false);
        age(finished.id, 90);

        let today = jiff::Zoned::now().date().to_string();
        let open = store.open_work(ada.id, None).unwrap();
        assert!(!open.iter().any(|work| work.task.id == finished.id));
        let reasons = |id: i64| open.iter().find(|work| work.task.id == id).unwrap().reasons(&today, now());
        assert_eq!(reasons(waiting.id), [Reason::Unowned]);
        assert_eq!(reasons(fine.id), []);
        assert_eq!(reasons(late.id), [Reason::Overdue]);
        assert_eq!(reasons(pressing.id), [Reason::Undated]);
        assert_eq!(reasons(stalled.id), [Reason::Quiet]);
        assert_eq!(reasons(resting.id), []);
        assert_eq!(reasons(forgotten.id), [Reason::Quiet]);
        assert_eq!(reasons(held.id), [Reason::Blocked]);
        assert_eq!(reasons(fresh.id), []);
        let blocked = open.iter().find(|work| work.task.id == held.id).unwrap();
        assert_eq!(blocked.blocked_days(now()), Some(BLOCKED_DAYS + 2));
        assert_eq!(blocked.blocked_by, Some(fine.key()), "the blocker is named");
        // Nothing unfinished in the backlog asks for a look, and one reason does not hide another.
        assert_eq!(open.iter().filter(|work| !work.reasons(&today, now()).is_empty()).count(), 6);

        // A blocker that is finished blocks nothing any more.
        store.move_task(actor, fine.id, lane(LaneKind::Done), None).unwrap();
        let open = store.open_work(ada.id, None).unwrap();
        assert_eq!(open.iter().find(|work| work.task.id == held.id).unwrap().blocked_since, None);
        // Taken up again, it blocks from that moment, not from when the link was made.
        store.move_task(actor, fine.id, lane(LaneKind::Doing), None).unwrap();
        let open = store.open_work(ada.id, None).unwrap();
        let again = open.iter().find(|work| work.task.id == held.id).unwrap();
        assert_eq!(again.blocked_days(now()), Some(0));
        assert!(!again.reasons(&today, now()).contains(&Reason::Blocked));

        // Parked work is off the list until its day to look again, except that a date that
        // has passed always shows.
        let day = |ahead: i64| {
            let today = jiff::Zoned::now().date();
            today.checked_add(jiff::ToSpan::days(ahead)).unwrap().to_string()
        };
        let reasons_of = |id: i64| {
            let open = store.open_work(ada.id, None).unwrap();
            open.iter().find(|work| work.task.id == id).unwrap().reasons(&today, now())
        };
        let park = |id: i64, until: Option<String>, note: &str| {
            let patch = TaskPatch {
                parked: Some(true),
                parked_until: Some(until),
                parked_note: Some(note.to_owned()),
                ..TaskPatch::default()
            };
            store.update_task(actor, id, patch)
        };
        let parked = park(late.id, Some(day(7)), "  the vendor's   quote ").unwrap().parked.unwrap();
        assert_eq!((parked.until.clone(), parked.note.as_str()), (Some(day(7)), "the vendor's quote"));
        assert_eq!(reasons_of(late.id), [Reason::Overdue]);
        assert_eq!(reasons_of(waiting.id), [Reason::Unowned]);
        park(waiting.id, Some(day(7)), "").unwrap();
        assert_eq!(reasons_of(waiting.id), []);
        // Late and with nobody on it, only the date shows while it is parked.
        let patch = TaskPatch { due: Some(Some("2020-01-01".to_owned())), ..TaskPatch::default() };
        store.update_task(actor, waiting.id, patch).unwrap();
        assert_eq!(reasons_of(waiting.id), [Reason::Overdue]);
        let patch = TaskPatch { due: Some(None), parked: Some(false), ..TaskPatch::default() };
        store.update_task(actor, waiting.id, patch).unwrap();
        assert_eq!(reasons_of(waiting.id), [Reason::Unowned]);
        // Changing what it waits for keeps the day.
        let patch = TaskPatch { parked_note: Some("the signed contract".to_owned()), ..TaskPatch::default() };
        let parked = store.update_task(actor, late.id, patch).unwrap().parked.unwrap();
        assert_eq!((parked.until, parked.note.as_str()), (Some(day(7)), "the signed contract"));
        // Its day has come: it is back, with what was true of it all along.
        store.db().execute("UPDATE tasks SET parked_until = ?2 WHERE id = ?1", params![late.id, day(0)]).unwrap();
        assert_eq!(reasons_of(late.id), [Reason::Overdue, Reason::Parked]);
        // With no day it comes back after a month.
        park(late.id, None, "").unwrap();
        assert_eq!(reasons_of(late.id), [Reason::Overdue]);
        store
            .db()
            .execute("UPDATE tasks SET parked_at = ?2 WHERE id = ?1", params![late.id, now() - (PARKED_DAYS + 1) * DAY_SECS])
            .unwrap();
        assert_eq!(reasons_of(late.id), [Reason::Overdue, Reason::Parked]);
        // A day that has passed is refused, and so is a day or a reason for work that is not parked.
        assert!(park(late.id, Some(day(-1)), "").is_err());
        let patch = TaskPatch { parked_note: Some("nothing".to_owned()), ..TaskPatch::default() };
        assert!(store.update_task(actor, waiting.id, patch).is_err());
        // Unparked, it is as it was. Finishing work unparks it, and finished work cannot be parked.
        let patch = TaskPatch { parked: Some(false), ..TaskPatch::default() };
        assert_eq!(store.update_task(actor, late.id, patch).unwrap().parked, None);
        assert_eq!(reasons_of(late.id), [Reason::Overdue]);
        park(late.id, Some(day(3)), "").unwrap();
        assert_eq!(store.move_task(actor, late.id, lane(LaneKind::Done), None).unwrap().parked, None);
        assert!(park(late.id, Some(day(3)), "").is_err());
        let said: Vec<(Option<String>, Option<String>)> = store
            .history(late.id)
            .unwrap()
            .into_iter()
            .filter(|change| change.field == "parked")
            .map(|change| (change.from, change.to))
            .collect();
        assert_eq!(said.len(), 6);
        assert_eq!(said.iter().filter(|(_, to)| to.is_none()).count(), 2, "unparked twice: by hand, and by finishing");
        store.move_task(actor, late.id, lane(LaneKind::Todo), None).unwrap();
        let open = store.open_work(ada.id, None).unwrap();

        // One team's work, and nothing for someone who is on no team.
        assert_eq!(store.open_work(ada.id, Some(project.team_id)).unwrap().len(), open.len());
        assert!(store.open_work(ada.id, Some(project.team_id + 1)).unwrap().is_empty());
        let grace = store.create_user("Grace", "grace@example.com", "hash").unwrap();
        assert!(store.open_work(grace.id, None).unwrap().is_empty());
    }

    #[test]
    fn key_suggestions() {
        assert_eq!(suggest_key("Website"), "WEB");
        assert_eq!(suggest_key("URL Shortener"), "US");
        assert_eq!(suggest_key("Home Renovation 2027"), "HR");
        assert_eq!(suggest_key("!!"), "KAN");
    }
}
