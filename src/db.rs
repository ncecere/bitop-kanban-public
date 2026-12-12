//! The SQLite database: one file, opened once, with its schema kept up to date.

use std::path::Path;

use rusqlite::{Connection, Transaction, params};

use crate::sql;

use crate::model::slugify;

/// One schema change: SQL to run, then an optional step in Rust for what SQL cannot do.
struct Migration {
    sql: &'static str,
    then: Option<fn(&Transaction<'_>) -> rusqlite::Result<()>>,
}

/// Schema changes, applied in order. `PRAGMA user_version` records how many have run, so
/// add new steps at the end and never edit one that has shipped.
const MIGRATIONS: &[Migration] = &[
    Migration { sql: INITIAL, then: None },
    Migration { sql: TEAMS, then: Some(adopt_boards) },
    Migration { sql: RESETS_AND_EDITS, then: None },
    Migration { sql: OLD_KEYS, then: None },
    Migration { sql: REMOVALS, then: None },
    Migration { sql: FOLLOWS_AND_LINKS, then: None },
    Migration { sql: LINK_MIRRORS, then: None },
    Migration { sql: APPEARANCE, then: None },
    Migration { sql: SINGLE_SIGN_ON, then: None },
    Migration { sql: PLANNING, then: None },
    Migration { sql: PARKING, then: None },
    Migration { sql: PARTS, then: None },
];

/// Work that each of several people does for themselves, like a yearly training: one row
/// per person, with when they finished their part.
const PARTS: &str = r"
    CREATE TABLE task_parts (
        task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        done_at INTEGER,
        PRIMARY KEY (task_id, user_id)
    );
    CREATE INDEX task_parts_user ON task_parts(user_id);
";

/// Parked work: work that waits on something outside the team, with the day to look at
/// it again and what it waits for.
const PARKING: &str = r"
    ALTER TABLE tasks ADD COLUMN parked_at INTEGER;
    ALTER TABLE tasks ADD COLUMN parked_until TEXT;
    ALTER TABLE tasks ADD COLUMN parked_note TEXT NOT NULL DEFAULT '';
";

/// Three aids for planning on a board. A lane can say how many work items it should
/// hold at most. A view is a set of filters saved under a name for the whole team. A
/// template is a work item to start new ones from: its title, description, type,
/// priority and labels.
const PLANNING: &str = r"
    ALTER TABLE lanes ADD COLUMN wip_limit INTEGER;
    CREATE TABLE views (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        query      TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX views_project ON views(project_id);
    CREATE TABLE templates (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        title      TEXT NOT NULL,
        notes      TEXT NOT NULL,
        kind       TEXT NOT NULL,
        priority   TEXT NOT NULL,
        labels     TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX templates_project ON templates(project_id);
";

/// Signing in through an identity provider (OpenID Connect). An identity ties what the
/// provider calls a person to an account here. A team can name a group at the provider
/// whose people join it when they sign in, and a membership remembers that it came about
/// that way, so that it ends when the person leaves the group.
const SINGLE_SIGN_ON: &str = r"
    CREATE TABLE identities (
        issuer     TEXT NOT NULL,
        subject    TEXT NOT NULL,
        user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (issuer, subject)
    );
    CREATE INDEX identities_user ON identities(user_id);
    ALTER TABLE teams ADD COLUMN sso_group TEXT;
    ALTER TABLE team_members ADD COLUMN via_sso INTEGER NOT NULL DEFAULT 0;
";

/// Light or dark is each person's choice, kept with the account. `system` follows the
/// device. A board's theme no longer says which.
const APPEARANCE: &str = "ALTER TABLE users ADD COLUMN appearance TEXT NOT NULL DEFAULT 'system';";

/// A link is recorded in the history of both work items. The second line gets a field
/// name of its own (`linked`, `unlinked`), so that a feed of many work items can say the
/// event once. This renames the second lines written before that.
const LINK_MIRRORS: &str = r"
    UPDATE task_changes SET field = field || 'ed'
    WHERE field IN ('link', 'unlink') AND EXISTS (
        SELECT 1 FROM task_changes c0
        JOIN tasks t0 ON t0.id = c0.task_id
        JOIN projects p0 ON p0.id = t0.project_id
        JOIN tasks t1 ON t1.id = task_changes.task_id
        JOIN projects p1 ON p1.id = t1.project_id
        WHERE c0.id = task_changes.id - 1 AND c0.field = task_changes.field
          AND c0.created_at = task_changes.created_at
          AND COALESCE(task_changes.to_value, task_changes.from_value) LIKE '%' || p0.key || '-' || t0.number
          AND COALESCE(c0.to_value, c0.from_value) LIKE '%' || p1.key || '-' || t1.number
    );
";

/// Who follows a work item, and which work items are tied to which. A link of the kind
/// `blocks` runs from the blocking item to the blocked one; `relates` has no direction
/// and is stored once, from the lower id to the higher.
const FOLLOWS_AND_LINKS: &str = r"
    CREATE TABLE task_followers (
        task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        PRIMARY KEY (task_id, user_id)
    );
    CREATE INDEX task_followers_user ON task_followers(user_id);

    CREATE TABLE task_links (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        from_task  INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        to_task    INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        kind       TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        UNIQUE (from_task, to_task, kind)
    );
    CREATE INDEX task_links_to ON task_links(to_task);
";

/// A work item that was deleted for good leaves one line behind: who deleted what, when.
/// Its id comes from the sequence of `task_changes`, so the two sort together.
const REMOVALS: &str = r"
    CREATE TABLE removals (
        id         INTEGER PRIMARY KEY,
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        user_id    INTEGER REFERENCES users(id) ON DELETE SET NULL,
        agent      INTEGER NOT NULL DEFAULT 0,
        key        TEXT NOT NULL,
        title      TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX removals_project ON removals(project_id, id);
";

/// The key a work item had before it moved to another board still finds it.
const OLD_KEYS: &str = r"
    CREATE TABLE task_keys (
        key     TEXT PRIMARY KEY,
        task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE
    );
";

const INITIAL: &str = r"
    CREATE TABLE users (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        email         TEXT NOT NULL UNIQUE COLLATE NOCASE,
        name          TEXT NOT NULL,
        password_hash TEXT NOT NULL,
        role          TEXT NOT NULL DEFAULT 'member',
        color         TEXT NOT NULL,
        created_at    INTEGER NOT NULL,
        disabled_at   INTEGER
    );

    CREATE TABLE sessions (
        token_hash BLOB PRIMARY KEY,
        user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL
    );

    CREATE TABLE api_tokens (
        id           INTEGER PRIMARY KEY AUTOINCREMENT,
        user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        name         TEXT NOT NULL,
        token_hash   TEXT NOT NULL UNIQUE,
        prefix       TEXT NOT NULL,
        created_at   INTEGER NOT NULL,
        last_used_at INTEGER
    );

    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );

    CREATE TABLE projects (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        key         TEXT NOT NULL UNIQUE COLLATE NOCASE,
        name        TEXT NOT NULL,
        icon        TEXT NOT NULL,
        theme       TEXT NOT NULL,
        position    REAL NOT NULL,
        next_number INTEGER NOT NULL DEFAULT 1,
        created_at  INTEGER NOT NULL
    );

    CREATE TABLE lanes (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        kind       TEXT NOT NULL,
        position   REAL NOT NULL
    );
    CREATE INDEX lanes_project ON lanes(project_id);

    CREATE TABLE labels (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        color      TEXT NOT NULL
    );
    CREATE INDEX labels_project ON labels(project_id);

    CREATE TABLE tasks (
        id           INTEGER PRIMARY KEY AUTOINCREMENT,
        project_id   INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        number       INTEGER NOT NULL,
        title        TEXT NOT NULL,
        notes        TEXT NOT NULL DEFAULT '',
        lane_id      INTEGER NOT NULL REFERENCES lanes(id),
        position     REAL NOT NULL,
        priority     TEXT NOT NULL DEFAULT 'none',
        kind         TEXT NOT NULL DEFAULT 'task',
        due          TEXT,
        assignee_id  INTEGER REFERENCES users(id) ON DELETE SET NULL,
        created_by   INTEGER REFERENCES users(id) ON DELETE SET NULL,
        created_at   INTEGER NOT NULL,
        updated_at   INTEGER NOT NULL,
        completed_at INTEGER,
        archived_at  INTEGER,
        UNIQUE (project_id, number)
    );
    CREATE INDEX tasks_lane ON tasks(lane_id, position);
    CREATE INDEX tasks_assignee ON tasks(assignee_id);

    CREATE TABLE task_labels (
        task_id  INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        label_id INTEGER NOT NULL REFERENCES labels(id) ON DELETE CASCADE,
        PRIMARY KEY (task_id, label_id)
    );

    CREATE TABLE task_changes (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        task_id    INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        user_id    INTEGER REFERENCES users(id) ON DELETE SET NULL,
        agent      INTEGER NOT NULL DEFAULT 0,
        field      TEXT NOT NULL,
        from_value TEXT,
        to_value   TEXT,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX task_changes_task ON task_changes(task_id, id);
";

/// Teams own boards, and people reach a board by being on its team.
const TEAMS: &str = r"
    CREATE TABLE teams (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        slug        TEXT NOT NULL UNIQUE,
        name        TEXT NOT NULL,
        invite_code TEXT NOT NULL UNIQUE,
        created_at  INTEGER NOT NULL
    );

    CREATE TABLE team_members (
        team_id   INTEGER NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
        user_id   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        role      TEXT NOT NULL DEFAULT 'member',
        joined_at INTEGER NOT NULL,
        PRIMARY KEY (team_id, user_id)
    );
    CREATE INDEX team_members_user ON team_members(user_id);

    ALTER TABLE projects ADD COLUMN team_id INTEGER REFERENCES teams(id) ON DELETE CASCADE;
    ALTER TABLE projects ADD COLUMN slug TEXT NOT NULL DEFAULT '';
";

/// Old team addresses that still lead somewhere, links for setting a new password, and
/// a mark on comments that were edited.
const RESETS_AND_EDITS: &str = r"
    CREATE TABLE team_slugs (
        slug    TEXT PRIMARY KEY,
        team_id INTEGER NOT NULL REFERENCES teams(id) ON DELETE CASCADE
    );

    CREATE TABLE password_resets (
        token_hash TEXT PRIMARY KEY,
        user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        expires_at INTEGER NOT NULL
    );

    ALTER TABLE task_changes ADD COLUMN edited_at INTEGER;
";

/// Puts boards made before teams existed into one team that everyone is on.
fn adopt_boards(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let boards: Vec<(i64, String)> = tx
        .prepare("SELECT id, name FROM projects ORDER BY position, id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if !boards.is_empty() {
        tx.execute(
            "INSERT INTO teams (slug, name, invite_code, created_at)
             VALUES ('my-team', 'My Team', lower(hex(randomblob(12))), unixepoch())",
            [],
        )?;
        let team_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO team_members (team_id, user_id, role, joined_at)
             SELECT ?1, id, CASE role WHEN 'owner' THEN 'admin' ELSE 'member' END, unixepoch()
             FROM users",
            [team_id],
        )?;
        let mut taken: Vec<String> = Vec::new();
        for (id, name) in boards {
            let base = slugify(&name);
            let mut slug = base.clone();
            let mut suffix = 2;
            while taken.contains(&slug) {
                slug = format!("{base}-{suffix}");
                suffix += 1;
            }
            tx.execute(
                "UPDATE projects SET team_id = ?2, slug = ?3 WHERE id = ?1",
                params![id, team_id, slug],
            )?;
            taken.push(slug);
        }
    }
    // Board icons are names of line icons now. Earlier ones start over with the default.
    tx.execute("UPDATE projects SET icon = 'kanban'", [])?;
    tx.execute_batch("CREATE UNIQUE INDEX projects_team_slug ON projects(team_id, slug);")
}

/// Opens the database file, creating it and its tables when missing.
pub fn open(path: &Path) -> sql::Result<sql::Connection> {
    let mut conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    prepare(&mut conn)?;
    Ok(sql::Connection::sqlite(conn))
}

/// Opens a private in-memory database, for tests.
#[cfg(test)]
pub fn open_in_memory() -> sql::Result<sql::Connection> {
    let mut conn = Connection::open_in_memory()?;
    prepare(&mut conn)?;
    Ok(sql::Connection::sqlite(conn))
}

fn prepare(conn: &mut Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let applied: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    for (index, migration) in MIGRATIONS.iter().enumerate().skip(applied as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(migration.sql)?;
        if let Some(then) = migration.then {
            then(&tx)?;
        }
        tx.pragma_update(None, "user_version", index as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

// ----- Postgres -----------------------------------------------------------------------

/// The schema on Postgres, step by step, as on SQLite. Postgres support began when the
/// SQLite schema had had its first eight steps, so the first step here is all of those.
/// A change to the schema is one new step in [`MIGRATIONS`] and one here.
const POSTGRES_MIGRATIONS: &[&str] =
    &[POSTGRES_INITIAL, POSTGRES_SINGLE_SIGN_ON, POSTGRES_PLANNING, POSTGRES_PARKING, POSTGRES_PARTS];

/// The same as [`PARTS`].
const POSTGRES_PARTS: &str = r"
    CREATE TABLE task_parts (
        task_id BIGINT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        done_at BIGINT,
        PRIMARY KEY (task_id, user_id)
    );
    CREATE INDEX task_parts_user ON task_parts(user_id);
";

/// The same as [`PARKING`].
const POSTGRES_PARKING: &str = r"
    ALTER TABLE tasks ADD COLUMN parked_at BIGINT;
    ALTER TABLE tasks ADD COLUMN parked_until TEXT;
    ALTER TABLE tasks ADD COLUMN parked_note TEXT NOT NULL DEFAULT '';
";

/// The same as [`PLANNING`].
const POSTGRES_PLANNING: &str = r"
    ALTER TABLE lanes ADD COLUMN wip_limit BIGINT;
    CREATE TABLE views (
        id         BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        project_id BIGINT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        query      TEXT NOT NULL,
        created_at BIGINT NOT NULL
    );
    CREATE INDEX views_project ON views(project_id);
    CREATE TABLE templates (
        id         BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        project_id BIGINT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        title      TEXT NOT NULL,
        notes      TEXT NOT NULL,
        kind       TEXT NOT NULL,
        priority   TEXT NOT NULL,
        labels     TEXT NOT NULL,
        created_at BIGINT NOT NULL
    );
    CREATE INDEX templates_project ON templates(project_id);
";

/// The same as [`SINGLE_SIGN_ON`].
const POSTGRES_SINGLE_SIGN_ON: &str = r"
    CREATE TABLE identities (
        issuer     TEXT NOT NULL,
        subject    TEXT NOT NULL,
        user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at BIGINT NOT NULL,
        PRIMARY KEY (issuer, subject)
    );
    CREATE INDEX identities_user ON identities(user_id);
    ALTER TABLE teams ADD COLUMN sso_group TEXT;
    ALTER TABLE team_members ADD COLUMN via_sso BIGINT NOT NULL DEFAULT 0;
";

const POSTGRES_INITIAL: &str = r"
    CREATE TABLE users (
        id            BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        email         TEXT NOT NULL,
        name          TEXT NOT NULL,
        password_hash TEXT NOT NULL,
        role          TEXT NOT NULL DEFAULT 'member',
        color         TEXT NOT NULL,
        created_at    BIGINT NOT NULL,
        disabled_at   BIGINT,
        appearance    TEXT NOT NULL DEFAULT 'system'
    );
    CREATE UNIQUE INDEX users_email ON users (LOWER(email));
    CREATE TABLE sessions (
        token_hash BYTEA PRIMARY KEY,
        user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at BIGINT NOT NULL,
        expires_at BIGINT NOT NULL
    );
    CREATE TABLE api_tokens (
        id           BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        user_id      BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        name         TEXT NOT NULL,
        token_hash   TEXT NOT NULL UNIQUE,
        prefix       TEXT NOT NULL,
        created_at   BIGINT NOT NULL,
        last_used_at BIGINT
    );
    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    CREATE TABLE teams (
        id          BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        slug        TEXT NOT NULL UNIQUE,
        name        TEXT NOT NULL,
        invite_code TEXT NOT NULL UNIQUE,
        created_at  BIGINT NOT NULL
    );
    CREATE TABLE team_members (
        team_id   BIGINT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
        user_id   BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        role      TEXT NOT NULL DEFAULT 'member',
        joined_at BIGINT NOT NULL,
        PRIMARY KEY (team_id, user_id)
    );
    CREATE INDEX team_members_user ON team_members(user_id);
    CREATE TABLE team_slugs (
        slug    TEXT PRIMARY KEY,
        team_id BIGINT NOT NULL REFERENCES teams(id) ON DELETE CASCADE
    );
    CREATE TABLE password_resets (
        token_hash TEXT PRIMARY KEY,
        user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        expires_at BIGINT NOT NULL
    );
    CREATE TABLE projects (
        id          BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        key         TEXT NOT NULL,
        name        TEXT NOT NULL,
        icon        TEXT NOT NULL,
        theme       TEXT NOT NULL,
        position    DOUBLE PRECISION NOT NULL,
        next_number BIGINT NOT NULL DEFAULT 1,
        created_at  BIGINT NOT NULL,
        team_id     BIGINT REFERENCES teams(id) ON DELETE CASCADE,
        slug        TEXT NOT NULL DEFAULT ''
    );
    CREATE UNIQUE INDEX projects_key ON projects (UPPER(key));
    CREATE UNIQUE INDEX projects_team_slug ON projects(team_id, slug);
    CREATE TABLE lanes (
        id         BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        project_id BIGINT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        kind       TEXT NOT NULL,
        position   DOUBLE PRECISION NOT NULL
    );
    CREATE INDEX lanes_project ON lanes(project_id);
    CREATE TABLE labels (
        id         BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        project_id BIGINT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        color      TEXT NOT NULL
    );
    CREATE INDEX labels_project ON labels(project_id);
    CREATE TABLE tasks (
        id           BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        project_id   BIGINT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        number       BIGINT NOT NULL,
        title        TEXT NOT NULL,
        notes        TEXT NOT NULL DEFAULT '',
        lane_id      BIGINT NOT NULL REFERENCES lanes(id),
        position     DOUBLE PRECISION NOT NULL,
        priority     TEXT NOT NULL DEFAULT 'none',
        kind         TEXT NOT NULL DEFAULT 'task',
        due          TEXT,
        assignee_id  BIGINT REFERENCES users(id) ON DELETE SET NULL,
        created_by   BIGINT REFERENCES users(id) ON DELETE SET NULL,
        created_at   BIGINT NOT NULL,
        updated_at   BIGINT NOT NULL,
        completed_at BIGINT,
        archived_at  BIGINT,
        UNIQUE (project_id, number)
    );
    CREATE INDEX tasks_lane ON tasks(lane_id, position);
    CREATE INDEX tasks_assignee ON tasks(assignee_id);
    CREATE INDEX tasks_project ON tasks(project_id);
    CREATE TABLE task_labels (
        task_id  BIGINT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        label_id BIGINT NOT NULL REFERENCES labels(id) ON DELETE CASCADE,
        PRIMARY KEY (task_id, label_id)
    );
    CREATE INDEX task_labels_label ON task_labels(label_id);
    CREATE TABLE task_changes (
        id         BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        task_id    BIGINT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        user_id    BIGINT REFERENCES users(id) ON DELETE SET NULL,
        agent      BIGINT NOT NULL DEFAULT 0,
        field      TEXT NOT NULL,
        from_value TEXT,
        to_value   TEXT,
        created_at BIGINT NOT NULL,
        edited_at  BIGINT
    );
    CREATE INDEX task_changes_task ON task_changes(task_id, id);
    CREATE TABLE task_keys (
        key     TEXT PRIMARY KEY,
        task_id BIGINT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE
    );
    CREATE TABLE removals (
        id         BIGINT PRIMARY KEY,
        project_id BIGINT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        user_id    BIGINT REFERENCES users(id) ON DELETE SET NULL,
        agent      BIGINT NOT NULL DEFAULT 0,
        key        TEXT NOT NULL,
        title      TEXT NOT NULL,
        created_at BIGINT NOT NULL
    );
    CREATE INDEX removals_project ON removals(project_id, id);
    CREATE TABLE task_followers (
        task_id BIGINT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        PRIMARY KEY (task_id, user_id)
    );
    CREATE INDEX task_followers_user ON task_followers(user_id);
    CREATE TABLE task_links (
        id         BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
        from_task  BIGINT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        to_task    BIGINT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
        kind       TEXT NOT NULL,
        created_at BIGINT NOT NULL,
        UNIQUE (from_task, to_task, kind)
    );
    CREATE INDEX task_links_to ON task_links(to_task);
";

/// Connects to Postgres and brings its schema up to date. `schema` names a schema to
/// use in place of `public`, for tests.
pub fn open_postgres(url: &str, schema: Option<&str>) -> sql::Result<sql::Connection> {
    let mut conn = sql::Connection::postgres(url, schema)?;
    conn.execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version BIGINT NOT NULL)")?;
    let applied: i64 = conn.query_row("SELECT COALESCE(MAX(version), 0) FROM schema_version", [], |row| row.get(0))?;
    for (index, step) in POSTGRES_MIGRATIONS.iter().enumerate().skip(applied as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(step)?;
        tx.execute("INSERT INTO schema_version (version) VALUES (?1)", [index as i64 + 1])?;
        tx.commit()?;
    }
    Ok(conn)
}

/// Every table, parents before the tables that point at them.
const TABLES: &[&str] = &[
    "users",
    "identities",
    "sessions",
    "api_tokens",
    "settings",
    "teams",
    "team_members",
    "team_slugs",
    "password_resets",
    "projects",
    "lanes",
    "labels",
    "tasks",
    "task_labels",
    "task_changes",
    "task_keys",
    "removals",
    "task_followers",
    "task_parts",
    "task_links",
    "views",
    "templates",
];

/// Copies everything in a SQLite file into an empty Postgres database, keeping every id,
/// so that links, keys, tokens, and sessions go on working. Returns how many rows each
/// table had.
pub fn copy_to_postgres(file: &Path, target: &mut sql::Connection) -> sql::Result<Vec<(&'static str, usize)>> {
    let users: i64 = target.query_row("SELECT count(*) FROM users", [], |row| row.get(0))?;
    if users > 0 {
        return Err(sql::Error::Type(
            "the Postgres database already has accounts; copying is only done into an empty one".to_owned(),
        ));
    }
    // Opening the file brings its schema up to date first, so the two match.
    let source = open(file)?;
    let mut copied = Vec::new();
    let tx = target.transaction()?;
    for table in TABLES {
        let columns: Vec<String> = source
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?
            .query_map([], |row| row.get(0))?
            .collect::<sql::Result<_>>()?;
        let rows: Vec<Vec<sql::Value>> = source
            .prepare(&format!("SELECT {} FROM {table}", columns.join(", ")))?
            .query_map([], |row| (0..columns.len()).map(|index| row.get(index)).collect())?
            .collect::<sql::Result<_>>()?;
        let places: Vec<String> = (1..=columns.len()).map(|place| format!("?{place}")).collect();
        let insert = format!("INSERT INTO {table} ({}) VALUES ({})", columns.join(", "), places.join(", "));
        for row in &rows {
            tx.execute(&insert, sql::params_from_iter(row))?;
        }
        copied.push((*table, rows.len()));
    }
    // Each table goes on numbering after the highest id it was given. A deleted work
    // item's line took its id from the history's numbering, so that one counts both.
    for table in TABLES {
        let has_sequence: bool = tx.query_row(
            "SELECT pg_get_serial_sequence(?1, 'id') IS NOT NULL
             FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = ?1 AND column_name = 'id'",
            [table],
            |row| row.get(0),
        ).unwrap_or(false);
        if !has_sequence {
            continue;
        }
        let highest = if *table == "task_changes" {
            "GREATEST((SELECT COALESCE(MAX(id), 0) FROM task_changes), (SELECT COALESCE(MAX(id), 0) FROM removals))".to_owned()
        } else {
            format!("(SELECT COALESCE(MAX(id), 0) FROM {table})")
        };
        tx.query_row(
            &format!("SELECT setval(pg_get_serial_sequence('{table}', 'id'), GREATEST({highest}, 1), {highest} > 0)"),
            [],
            |_| Ok(()),
        )?;
    }
    tx.commit()?;
    Ok(copied)
}
