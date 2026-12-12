//! The data the application stores and passes around.

use serde::{Deserialize, Serialize};

/// The category of a lane. A work item's status is always the kind of the lane it sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LaneKind {
    Backlog,
    Todo,
    Doing,
    Done,
}

impl LaneKind {
    pub const ALL: [LaneKind; 4] = [Self::Backlog, Self::Todo, Self::Doing, Self::Done];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::Todo => "todo",
            Self::Doing => "doing",
            Self::Done => "done",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Backlog => "Backlog",
            Self::Todo => "To do",
            Self::Doing => "In progress",
            Self::Done => "Done",
        }
    }
}

/// Why an open work item needs someone to look at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// Its due date has passed.
    Overdue,
    /// It waits in To Do or is in progress, and nobody has it.
    Unowned,
    /// Nothing has changed on it for a long while.
    Quiet,
    /// Unfinished work has blocked it for a long while.
    Blocked,
    /// It is high or urgent and has no due date.
    Undated,
    /// It is parked, and the day to look at it again has come.
    Parked,
}

/// A work item in progress is quiet after this many days without a change.
pub const QUIET_DOING_DAYS: i64 = 14;
/// A work item in To Do is quiet after this many days without a change.
pub const QUIET_TODO_DAYS: i64 = 30;
/// A blocked work item needs a look after this many days.
pub const BLOCKED_DAYS: i64 = 7;
/// Work parked with no day to look again needs a look after this many days.
pub const PARKED_DAYS: i64 = 30;

impl Reason {
    pub const ALL: [Reason; 6] =
        [Self::Overdue, Self::Unowned, Self::Quiet, Self::Blocked, Self::Undated, Self::Parked];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Overdue => "overdue",
            Self::Unowned => "unowned",
            Self::Quiet => "quiet",
            Self::Blocked => "blocked",
            Self::Undated => "undated",
            Self::Parked => "parked",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.as_str() == value)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Overdue => "Overdue",
            Self::Unowned => "Nobody has it",
            Self::Quiet => "Gone quiet",
            Self::Blocked => "Blocked for long",
            Self::Undated => "Pressing, no date",
            Self::Parked => "Parked too long",
        }
    }

    /// The rule behind the reason, in a sentence.
    pub fn rule(self) -> String {
        match self {
            Self::Overdue => "Unfinished work whose due date has passed.".to_owned(),
            Self::Unowned => "Work in To Do or in progress that is assigned to nobody.".to_owned(),
            Self::Quiet => format!(
                "Work in progress with no change for {QUIET_DOING_DAYS} days, or in To Do with no change for {QUIET_TODO_DAYS}."
            ),
            Self::Blocked => format!("Work that something unfinished has blocked for {BLOCKED_DAYS} days or more."),
            Self::Undated => "High or urgent work in To Do or in progress with no due date.".to_owned(),
            Self::Parked => format!(
                "Parked work whose day to look again has come, or that was parked with no such day {PARKED_DAYS} days ago."
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    None,
    Low,
    Medium,
    High,
    Urgent,
}

impl Priority {
    pub const ALL: [Priority; 5] = [Self::None, Self::Low, Self::Medium, Self::High, Self::Urgent];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|priority| priority.as_str() == value)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "No priority",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Urgent => "Urgent",
        }
    }

    /// How many of the three signal bars are filled.
    pub fn bars(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High | Self::Urgent => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    Task,
    Bug,
    Feature,
    Improvement,
    /// Something a person asked the team for.
    Request,
    /// Something that broke or went wrong and needs handling now.
    Incident,
    /// A choice someone has to make.
    Decision,
    /// Something to buy or renew.
    Purchase,
    /// Something to write: a report, a policy, a guide.
    Document,
    /// A meeting, a workshop, a visit.
    Event,
}

impl TaskKind {
    pub const ALL: [TaskKind; 10] = [
        Self::Task,
        Self::Bug,
        Self::Feature,
        Self::Improvement,
        Self::Request,
        Self::Incident,
        Self::Decision,
        Self::Purchase,
        Self::Document,
        Self::Event,
    ];

    /// The words agents and exports use, in the order of [`Self::ALL`]: `task, bug, ...`.
    pub fn words() -> String {
        Self::ALL.map(Self::as_str).join(", ")
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Bug => "bug",
            Self::Feature => "feature",
            Self::Improvement => "improvement",
            Self::Request => "request",
            Self::Incident => "incident",
            Self::Decision => "decision",
            Self::Purchase => "purchase",
            Self::Document => "document",
            Self::Event => "event",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Task => "Task",
            Self::Bug => "Bug",
            Self::Feature => "Feature",
            Self::Improvement => "Improvement",
            Self::Request => "Request",
            Self::Incident => "Incident",
            Self::Decision => "Decision",
            Self::Purchase => "Purchase",
            Self::Document => "Document",
            Self::Event => "Event",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The first account. Manages members and the invite link.
    Owner,
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
        }
    }
}

/// Whether a person sees the application light or dark, on every board alike.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    /// As the device is set.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub role: Role,
    /// Avatar color, `#RRGGBB`.
    pub color: String,
    pub disabled: bool,
}

impl User {
    /// Up to two letters for the avatar.
    pub fn initials(&self) -> String {
        let mut words = self.name.split_whitespace();
        let first = words.next().and_then(|word| word.chars().next());
        let last = words.next_back().and_then(|word| word.chars().next());
        first
            .into_iter()
            .chain(last)
            .flat_map(char::to_uppercase)
            .collect()
    }
}

/// How a space tints the window, in the spirit of Arc's spaces.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    /// One to three `#RRGGBB` colors. More than one makes a gradient.
    pub colors: Vec<String>,
    /// How strongly the colors tint the window, 0 to 100.
    pub intensity: u8,
    /// Grain texture over the tint, 0 to 100.
    pub grain: u8,
}

pub const MAX_THEME_COLORS: usize = 3;

impl Default for Theme {
    fn default() -> Self {
        Self {
            colors: vec!["#6366F1".to_owned()],
            intensity: 55,
            grain: 20,
        }
    }
}

/// A group of people and the boards they share.
#[derive(Clone, Debug)]
pub struct Team {
    pub id: i64,
    /// The team's name as it appears in addresses, like `aipe`.
    pub slug: String,
    pub name: String,
}

impl Team {
    pub fn url(&self) -> String {
        format!("/t/{}", self.slug)
    }
}

/// Someone on a team.
#[derive(Clone, Debug)]
pub struct Member {
    pub user: User,
    /// Admins can rename the team, replace its invite link, and remove members.
    pub admin: bool,
    /// Whether they are on the team through its group at the identity provider.
    pub via_sso: bool,
}

/// A board. Each belongs to one team, and everyone on the team can use it.
#[derive(Clone, Debug)]
pub struct Project {
    pub id: i64,
    pub team_id: i64,
    pub team_slug: String,
    /// The board's name as it appears in addresses, unique within its team.
    pub slug: String,
    /// Short uppercase prefix for work item ids, like `WEB` in `WEB-12`.
    pub key: String,
    pub name: String,
    /// The name of the icon shown beside the name, one of [`BOARD_ICONS`].
    pub icon: String,
    pub theme: Theme,
}

impl Project {
    pub fn url(&self) -> String {
        format!("/t/{}/{}", self.team_slug, self.slug)
    }
}

/// The icons a board can have. The first is the default.
pub const BOARD_ICONS: [&str; 24] = [
    "kanban", "rocket", "globe", "smartphone", "server", "database", "wrench", "code", "bot",
    "message", "compass", "package", "shield", "flask", "chart", "megaphone", "palette",
    "lightbulb", "target", "zap", "book", "puzzle", "users", "star",
];

/// Turns a name into the form used in addresses: lowercase letters and digits joined by
/// single hyphens, like `navigator-chat`.
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if let Some(plain) = unaccented(c) {
            slug.push_str(plain);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_end_matches('-').chars().take(40).collect();
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() { "board".to_owned() } else { slug }
}

/// The plain letters an accented Latin letter is read as in a web address: é is e, ß is ss.
fn unaccented(c: char) -> Option<&'static str> {
    Some(match c.to_lowercase().next()? {
        'à' | 'á' | 'â' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'ä' | 'æ' => "ae",
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
        'ğ' | 'ĝ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => "i",
        'ĵ' => "j",
        'ķ' => "k",
        'ł' | 'ľ' | 'ĺ' | 'ļ' => "l",
        'ñ' | 'ń' | 'ň' | 'ņ' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ō' | 'ő' => "o",
        'ö' | 'ø' | 'œ' => "oe",
        'ŕ' | 'ř' | 'ŗ' => "r",
        'ś' | 'š' | 'ş' | 'ș' | 'ŝ' => "s",
        'ß' => "ss",
        'ť' | 'ţ' | 'ț' | 'ŧ' => "t",
        'ù' | 'ú' | 'û' | 'ū' | 'ů' | 'ű' | 'ų' | 'ŭ' => "u",
        'ü' => "ue",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ž' | 'ż' => "z",
        'þ' => "th",
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub struct Lane {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    pub kind: LaneKind,
    /// How many work items the lane should hold at most. More are not refused; the lane
    /// shows that it is over.
    pub limit: Option<i64>,
}

/// Filters of a board saved under a name, for everyone on its team.
#[derive(Clone, Debug)]
pub struct View {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    /// The filters as they stand in an address: `label=3&priority=high`.
    pub query: String,
}

/// A work item to start new ones from.
#[derive(Clone, Debug)]
pub struct Template {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    pub title: String,
    /// Markdown.
    pub notes: String,
    pub kind: TaskKind,
    pub priority: Priority,
    pub label_ids: Vec<i64>,
}

#[derive(Clone, Debug)]
pub struct Label {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    pub color: String,
}

#[derive(Clone, Debug)]
pub struct Task {
    pub id: i64,
    pub project_id: i64,
    pub project_key: String,
    pub number: i64,
    pub title: String,
    /// Markdown.
    pub notes: String,
    pub lane_id: i64,
    pub position: f64,
    pub priority: Priority,
    pub kind: TaskKind,
    /// `YYYY-MM-DD`.
    pub due: Option<String>,
    pub assignee_id: Option<i64>,
    pub label_ids: Vec<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
    pub archived_at: Option<i64>,
    pub comment_count: i64,
    /// Set while the work waits on something outside the team.
    pub parked: Option<Parked>,
    /// The people who each do this work for themselves, like a yearly training. Empty
    /// for ordinary work, which has one assignee or none.
    pub parts: Vec<Part>,
}

/// One person's part of work that each of several people does for themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub user_id: i64,
    /// When they finished their part, or `None` while it is still to do.
    pub done_at: Option<i64>,
}

/// A work item set aside because it waits on something outside the team. While it is
/// parked it does not count as needing attention, until the day to look again. Overdue
/// work is the exception: a date that has passed always shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parked {
    /// When it was parked, or when the parking last changed.
    pub at: i64,
    /// The day to look at it again, as `YYYY-MM-DD`.
    pub until: Option<String>,
    /// What it waits for, in a line. May be empty.
    pub note: String,
}

impl Parked {
    /// Whole days since it was parked.
    pub fn days(&self, now: i64) -> i64 {
        (now - self.at).max(0) / (24 * 60 * 60)
    }

    /// Whether it is time to look again: the day has come, or there is no day and it
    /// has been parked for [`PARKED_DAYS`]. `today` is a `YYYY-MM-DD` date.
    pub fn over(&self, today: &str, now: i64) -> bool {
        match &self.until {
            Some(until) => until.as_str() <= today,
            None => self.days(now) >= PARKED_DAYS,
        }
    }

    /// The parking as history keeps it: `until 2026-12-20: the vendor's quote`.
    pub fn words(&self) -> String {
        let when = match &self.until {
            Some(until) => format!("until {until}"),
            None => "with no day".to_owned(),
        };
        if self.note.is_empty() { when } else { format!("{when}: {}", self.note) }
    }
}

impl Task {
    /// The id people use, like `WEB-12`. It never changes.
    pub fn key(&self) -> String {
        format!("{}-{}", self.project_key, self.number)
    }

    /// Whether each of several people does this work for themselves.
    pub fn shared(&self) -> bool {
        !self.parts.is_empty()
    }

    pub fn has_open_parts(&self) -> bool {
        self.parts.iter().any(|part| part.done_at.is_none())
    }

    /// A completed shared task can be reopened by undoing a part or adding a person.
    pub fn shared_complete(&self) -> bool {
        self.shared() && !self.has_open_parts() && self.completed_at.is_some()
    }

    /// How many of those people have done their part.
    pub fn parts_done(&self) -> usize {
        self.parts.iter().filter(|part| part.done_at.is_some()).count()
    }

    /// Whether a person still has their part of it to do.
    pub fn owes(&self, user_id: i64) -> bool {
        self.parts.iter().any(|part| part.user_id == user_id && part.done_at.is_none())
    }

    /// Whether the work is this person's to do: it is assigned to them, or their part of
    /// it is still open.
    pub fn is_for(&self, user_id: i64) -> bool {
        self.assignee_id == Some(user_id) || self.owes(user_id)
    }

    /// Whether nobody has the work: no assignee, and it is not shared out.
    pub fn unowned(&self) -> bool {
        self.assignee_id.is_none() && self.parts.is_empty()
    }
}

/// One line of a work item's history.
#[derive(Clone, Debug)]
pub struct Change {
    pub id: i64,
    pub user_id: Option<i64>,
    /// Whether a comment was changed after it was written.
    pub edited: bool,
    pub user_name: Option<String>,
    pub user_color: Option<String>,
    /// Whether an agent made the change on the user's behalf.
    pub agent: bool,
    /// What changed: `created`, `title`, `notes`, `lane`, `priority`, `kind`, `due`,
    /// `assignee`, `people`, `part`, `labels`, `parked`, `archived`, `restored`, or
    /// `comment`.
    pub field: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub at: i64,
}

/// An API token for agents, as listed in settings. The secret itself is shown once.
#[derive(Clone, Debug)]
pub struct ApiToken {
    pub id: i64,
    pub name: String,
    /// The first characters of the secret, to tell tokens apart.
    pub prefix: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

/// The palette offered for labels, avatars, and themes.
pub const PALETTE: [(&str, &str); 12] = [
    ("Red", "#EF4444"),
    ("Orange", "#F97316"),
    ("Amber", "#F59E0B"),
    ("Green", "#22C55E"),
    ("Teal", "#14B8A6"),
    ("Cyan", "#06B6D4"),
    ("Blue", "#3B82F6"),
    ("Indigo", "#6366F1"),
    ("Purple", "#A855F7"),
    ("Pink", "#EC4899"),
    ("Rose", "#F43F5E"),
    ("Gray", "#6B7280"),
];

/// Normalizes a `#RRGGBB` color to upper case, or rejects it.
pub fn normalize_color(color: &str) -> Option<String> {
    let color = color.trim().to_ascii_uppercase();
    let valid = color.len() == 7
        && color.starts_with('#')
        && color[1..].chars().all(|c| c.is_ascii_hexdigit());
    valid.then_some(color)
}

#[cfg(test)]
mod tests {
    use super::slugify;

    #[test]
    fn addresses_read_accented_letters_as_plain_ones() {
        assert_eq!(slugify("Équipe Zoë"), "equipe-zoe");
        assert_eq!(slugify("Café Board"), "cafe-board");
        assert_eq!(slugify("Straße & Öl"), "strasse-oel");
        assert_eq!(slugify("  Navigator   Chat!  "), "navigator-chat");
        assert_eq!(slugify("***"), "board");
    }
}
