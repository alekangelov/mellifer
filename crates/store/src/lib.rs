//! SQLite store for crews, goals, runs, run events and check-ins.
//!
//! One file, `~/.mellifer/mellifer.db`, WAL mode, schema version in
//! `PRAGMA user_version`. `Store` is not `Sync`: the daemon keeps it behind
//! one mutex and never locks it twice in one call path (LESSONS.md #4).

mod acts;
mod agents;
mod allowed;
mod copies;
mod ends;
mod history;
mod kept;
mod library;
mod phone;
mod reach;
mod restored;
mod review;
mod ship;
mod shrink;
mod starts;

use std::path::{Path, PathBuf};

use mellifer_core::{
    Agent, Author, BoxCheck, BoxHost, CheckIn, Crew, Goal, GoalStatus, Id, Project, Run, RunKind,
    RunMode, RunStatus, Session, SessionKind, SessionState,
    remote::BoxProc,
    session::{ChatMode, ChatOptions},
};
pub use phone::{Phone, PhoneAccess};
use rusqlite::{Connection, OptionalExtension, Row, params};

pub use acts::{Trees, UndoNote};
pub use agents::AgentSeen;
pub use history::{Import, Shelved};
pub use kept::{Kept, drop_kept, is_kept, kept, tidy_kept};
pub use library::Hit;
pub use reach::{Link, Waits};
pub use review::{Remark, Reviewed};
pub use shrink::{Room, copy};
pub use starts::AllowedStart;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("{0} not found")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("could not create {path}: {source}")]
    Dir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(
        "your chats were last used with a newer Mellifer (database {found}, this one reads up to \
         {reads}). Install the newer version again to open them; nothing was changed"
    )]
    Newer { found: usize, reads: usize },
    #[error("could not copy the database before changing it: {0}. Nothing was changed")]
    Copy(String),
}

pub type Result<T> = std::result::Result<T, Error>;

fn version_of(conn: &Connection) -> Result<usize> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    Ok(v.max(0) as usize)
}

/// An older Mellifer can't read what a newer one makes of the database, so
/// before that a copy goes to `mellifer.db.v<kind>`. `mellifer-update` puts it
/// back when a new version doesn't work, and when the user goes back.
///
/// It has a name of its own and never replaces an earlier one, which may hold
/// what is nowhere else.
fn copy_before(conn: &Connection, path: &Path, kind: usize) -> Result<PathBuf> {
    let name = |end: &str| {
        let mut n = path.as_os_str().to_owned();
        n.push(format!(".v{kind}{end}"));
        PathBuf::from(n)
    };
    let mut all = std::iter::once(name("")).chain((2..).map(|n| name(&format!("-{n}"))));
    let copy = all.find(|p| std::fs::symlink_metadata(p).is_err());
    let (part, copy) = (name(".part"), copy.expect("there is no end of names"));
    let bad = |e: &dyn std::fmt::Display| Error::Copy(e.to_string());
    let _ = std::fs::remove_file(&part);
    conn.execute("VACUUM INTO ?1", [part.to_string_lossy()])
        .map_err(|e| {
            let _ = std::fs::remove_file(&part);
            bad(&e)
        })?;
    // Under its name only when it is whole and on the disk.
    std::fs::File::options()
        .write(true)
        .open(&part)
        .and_then(|f| f.sync_all())
        .and_then(|()| std::fs::rename(&part, &copy))
        .map_err(|e| bad(&e))?;
    Ok(copy)
}

/// Unix seconds now.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

const MIGRATIONS: &[&str] = &[
    // 1: first schema
    r#"
    CREATE TABLE crews (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        repo TEXT NOT NULL,
        test_cmd TEXT,
        checkin_minutes INTEGER NOT NULL DEFAULT 240,
        max_parallel INTEGER NOT NULL DEFAULT 3,
        default_budget_usd REAL NOT NULL DEFAULT 10,
        model TEXT,
        created_at INTEGER NOT NULL,
        last_checkin_at INTEGER
    );
    CREATE TABLE goals (
        id INTEGER PRIMARY KEY,
        crew_id INTEGER NOT NULL REFERENCES crews(id),
        text TEXT NOT NULL,
        done_when TEXT,
        budget_usd REAL NOT NULL,
        spent_usd REAL NOT NULL DEFAULT 0,
        status TEXT NOT NULL,
        plan_summary TEXT,
        branch TEXT,
        pr_url TEXT,
        note TEXT,
        warned INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE runs (
        id INTEGER PRIMARY KEY,
        crew_id INTEGER NOT NULL REFERENCES crews(id),
        goal_id INTEGER REFERENCES goals(id),
        kind TEXT NOT NULL,
        agent TEXT NOT NULL,
        title TEXT NOT NULL,
        prompt TEXT NOT NULL,
        status TEXT NOT NULL,
        session_id TEXT,
        worktree TEXT,
        branch TEXT,
        cost_usd REAL NOT NULL DEFAULT 0,
        result_text TEXT,
        structured TEXT,
        denials TEXT NOT NULL DEFAULT '[]',
        error TEXT,
        attempt INTEGER NOT NULL DEFAULT 1,
        created_at INTEGER NOT NULL,
        started_at INTEGER,
        finished_at INTEGER
    );
    CREATE INDEX runs_goal ON runs(goal_id);
    CREATE INDEX runs_status ON runs(status);
    CREATE TABLE events (
        run_id INTEGER NOT NULL REFERENCES runs(id),
        seq INTEGER NOT NULL,
        at INTEGER NOT NULL,
        json TEXT NOT NULL,
        PRIMARY KEY (run_id, seq)
    );
    CREATE TABLE checkins (
        id INTEGER PRIMARY KEY,
        crew_id INTEGER NOT NULL REFERENCES crews(id),
        goal_id INTEGER REFERENCES goals(id),
        author TEXT NOT NULL,
        text TEXT NOT NULL,
        at INTEGER NOT NULL
    );
    CREATE INDEX checkins_crew ON checkins(crew_id, id);
    "#,
    // 2: which agent a crew's workers use; old crews stay on claude
    "ALTER TABLE crews ADD COLUMN agent TEXT NOT NULL DEFAULT 'claude';",
    // 3: boxes; which boxes a crew may use and how; where each run ran
    r#"
    CREATE TABLE boxes (
        name TEXT PRIMARY KEY,
        destination TEXT NOT NULL,
        added_at INTEGER NOT NULL,
        check_json TEXT
    );
    ALTER TABLE crews ADD COLUMN boxes TEXT NOT NULL DEFAULT '[]';
    ALTER TABLE crews ADD COLUMN run_mode TEXT NOT NULL DEFAULT 'local';
    ALTER TABLE runs ADD COLUMN box_name TEXT;
    ALTER TABLE runs ADD COLUMN remote_pid INTEGER;
    "#,
    // 4: boxes rented on the user's Hetzner account; a crew-less audit trail
    r#"
    ALTER TABLE boxes ADD COLUMN hetzner_id INTEGER;
    ALTER TABLE boxes ADD COLUMN provision_state TEXT;
    CREATE TABLE audit (
        id INTEGER PRIMARY KEY,
        at INTEGER NOT NULL,
        text TEXT NOT NULL
    );
    "#,
    // 5: forward ports that open on a box by themselves (on unless switched off)
    "ALTER TABLE boxes ADD COLUMN auto_ports INTEGER NOT NULL DEFAULT 1;",
    // 6: projects (folders on this computer or a box) and the chats and
    // terminals in them
    r#"
    CREATE TABLE projects (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        path TEXT NOT NULL,
        box_name TEXT,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE sessions (
        id INTEGER PRIMARY KEY,
        project_id INTEGER NOT NULL REFERENCES projects(id),
        kind TEXT NOT NULL,
        title TEXT NOT NULL,
        state TEXT NOT NULL DEFAULT 'idle',
        agent_session TEXT,
        error TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX sessions_project ON sessions(project_id);
    CREATE TABLE session_events (
        session_id INTEGER NOT NULL REFERENCES sessions(id),
        seq INTEGER NOT NULL,
        at INTEGER NOT NULL,
        cost_usd REAL NOT NULL DEFAULT 0,
        json TEXT NOT NULL,
        PRIMARY KEY (session_id, seq)
    );
    "#,
    // 7: the model, effort and mode a chat runs with
    r#"
    ALTER TABLE sessions ADD COLUMN model TEXT;
    ALTER TABLE sessions ADD COLUMN effort TEXT;
    ALTER TABLE sessions ADD COLUMN mode TEXT NOT NULL DEFAULT 'edit';
    "#,
    // 8: chats recorded before `turn_cost` kept claude's running total as the
    // cost of every answer. The same sums as there, from the recorded lines.
    r#"
    UPDATE session_events SET cost_usd = t.cost FROM (
        SELECT session_id AS sid, seq AS n,
               CASE WHEN total < before THEN total ELSE total - before END AS cost
        FROM (
            SELECT session_id, seq, total, COALESCE(LAG(total) OVER (
                PARTITION BY session_id, agent ORDER BY seq), 0) AS before
            FROM (
                SELECT session_id, seq,
                       json_extract(json, '$.total_cost_usd') AS total,
                       json_extract(json, '$.session_id') AS agent
                FROM session_events
                WHERE CASE WHEN json_valid(json)
                      THEN json_extract(json, '$.type') = 'result' ELSE 0 END
            )
            WHERE total IS NOT NULL AND agent IS NOT NULL
        )
    ) AS t
    WHERE session_events.session_id = t.sid AND session_events.seq = t.n;
    "#,
    // 9: what a chat on a box is answering, to go on with after a restart
    r#"
    ALTER TABLE sessions ADD COLUMN held TEXT;
    "#,
    ENDS,
    // 11: how a goal's merged work is being repaired
    "ALTER TABLE goals ADD COLUMN repair TEXT;",
    // 12: search, saved prompts, project settings, schedules
    library::SCHEMA,
    phone::TABLES,
    // 14: what today cost, asked every second, without reading every event
    "CREATE INDEX session_events_cost ON session_events(at, cost_usd) WHERE cost_usd != 0;",
    // 15: and what each chat cost
    "CREATE INDEX session_events_chat_cost ON session_events(session_id, cost_usd) \
     WHERE cost_usd != 0;",
    // 16: where phones were paired from
    phone::BOUND,
    // 17: the agent finished, but its work is not committed (or fetched) yet
    "ALTER TABLE runs ADD COLUMN unsaved INTEGER NOT NULL DEFAULT 0;",
    // 18: what others added to a goal's branch, which is built again and again
    "ALTER TABLE goals ADD COLUMN own TEXT;",
    // 19: comments on changes, and which of them the user has seen
    review::TABLES,
    // 20: how folders were before each message, and what was undone
    acts::TABLES,
    // 21: the user's own agents, what is known about all of them, and
    // terminals that run something else than the shell
    agents::TABLES,
    // 22: the few events and runs that are looked for among all of them
    LOOKED_FOR,
    // 23: chats that work in a copy of their project
    copies::TABLES,
    // 24: messages to the user while they are away
    reach::TABLES,
    // 25: commands that need no question any more
    allowed::TABLES,
    // 26: chats from the agents' own files, and chats being deleted
    history::TABLES,
    // 27: the pull request each chat follows
    ship::TABLES,
    // 28: how much of a chat is in the agent's own file as well
    history::KNOWN,
    // 29: to see that the agent's own file is another one than before
    history::MARK,
    // 30: the port of each copy
    copies::PORTS,
    // 31: which files the user allowed to start programs
    starts::TABLES,
    // 32: who said yes
    starts::BY,
    // 33: the agent of a run on this computer, for a service after a crash
    "ALTER TABLE runs ADD COLUMN agent_proc TEXT;",
    // 34: stops that a box doesn't know of yet
    stops::TABLES,
    // 35: the same as 33 for the answer that a chat's agent is writing
    "ALTER TABLE sessions ADD COLUMN agent_proc TEXT;",
    // 36: when the agent with `remote_pid` began, as its box says it
    "ALTER TABLE runs ADD COLUMN remote_since TEXT;",
];

/// A query uses such an index only if it repeats what stands after `WHERE`,
/// word for word. Lines hold up to megabytes, and the store is locked while
/// they are read.
const LOOKED_FOR: &str = r#"
    CREATE INDEX session_events_init ON session_events(session_id, at, seq)
        WHERE substr(json, 1, 200) LIKE '%"subtype":"init"%';
    CREATE INDEX session_events_total ON session_events(session_id, seq)
        WHERE json LIKE '%"total_cost_usd"%';
    CREATE INDEX runs_spent ON runs(COALESCE(started_at, created_at), cost_usd);
    CREATE INDEX runs_box ON runs(id, box_name) WHERE box_name IS NOT NULL;
"#;

const TOTAL: &str = r#"SELECT json_extract(json, '$.total_cost_usd') FROM session_events
    WHERE session_id=?1 AND json LIKE '%"total_cost_usd"%'
    AND CASE WHEN json_valid(json) THEN json_extract(json, '$.type')='result'
        AND json_extract(json, '$.session_id')=?2 ELSE 0 END
    ORDER BY seq DESC LIMIT 1"#;

/// Without `INDEXED BY` a small database reads the chats instead.
const LAST_INIT: &str = r#"SELECT e.json FROM sessions s
    JOIN session_events e INDEXED BY session_events_init ON s.id=e.session_id
    WHERE s.project_id=?1 AND substr(e.json, 1, 200) LIKE '%"subtype":"init"%'
    AND e.json LIKE '%"slash_commands"%' ORDER BY e.at DESC, e.seq DESC LIMIT 1"#;

const SPENT: &str = "SELECT (SELECT COALESCE(SUM(cost_usd), 0) FROM runs \
      WHERE COALESCE(started_at, created_at) >= ?1) + \
     (SELECT COALESCE(SUM(cost_usd), 0) FROM session_events WHERE at >= ?1 AND cost_usd != 0)";

const SESSIONS: &str = "SELECT id, project_id, kind, title, state, agent_session, error, \
             (SELECT COALESCE(SUM(cost_usd), 0) FROM session_events WHERE session_id=sessions.id \
              AND cost_usd != 0), \
             created_at, updated_at, model, effort, mode, run, copy, \
             (SELECT port FROM copy_ports \
              WHERE copy=json_extract(sessions.copy, '$.id')) FROM sessions \
             WHERE shelf=0 ORDER BY id";

const SESSION: &str = "SELECT id, project_id, kind, title, state, agent_session, error, \
             (SELECT COALESCE(SUM(cost_usd), 0) FROM session_events WHERE session_id=sessions.id \
              AND cost_usd != 0), \
             created_at, updated_at, model, effort, mode, run, copy, \
             (SELECT port FROM copy_ports \
              WHERE copy=json_extract(sessions.copy, '$.id')) FROM sessions \
             WHERE id=?1 AND shelf!=2";

/// 10: how each answer in a chat ended, and which end the user has seen. What
/// was there before counts as seen.
const ENDS: &str = r#"
    CREATE TABLE chat_ends (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        session_id INTEGER NOT NULL REFERENCES sessions(id),
        seq INTEGER NOT NULL,
        at INTEGER NOT NULL,
        how TEXT NOT NULL,
        text TEXT NOT NULL DEFAULT '',
        files TEXT NOT NULL DEFAULT '[]',
        cost_usd REAL NOT NULL DEFAULT 0,
        box_name TEXT
    );
    CREATE INDEX chat_ends_session ON chat_ends(session_id, id);
    CREATE INDEX chat_ends_at ON chat_ends(at);
    INSERT INTO chat_ends (session_id, seq, at, how)
        SELECT session_id, MAX(seq), MAX(at), 'stopped' FROM session_events GROUP BY session_id;
    ALTER TABLE sessions ADD COLUMN seen_end INTEGER NOT NULL DEFAULT 0;
"#;

/// Where a rented box is in its setup (`boxes.provision_state`).
pub mod stops;

pub mod provision {
    /// Hetzner is creating and booting the server.
    pub const RENTING: &str = "renting";
    /// The server runs; cloud-init is installing git, claude and codex.
    pub const INSTALLING: &str = "installing";
    /// Cloud-init finished; the box is an ordinary ssh box.
    pub const READY: &str = "ready";
    /// Renting or installing failed (the box may still cost money).
    pub const FAILED: &str = "failed";
}

/// How a rented box came to be: its Hetzner server and setup state.
/// Boxes added with `box add` have neither.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoxRental {
    pub hetzner_id: Option<i64>,
    pub provision: Option<String>,
}

/// One line of the crew-less audit trail (box rent/release).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLine {
    pub id: Id,
    pub at: i64,
    pub text: String,
}

/// Fields for a new crew.
#[derive(Debug, Clone)]
pub struct NewCrew {
    pub name: String,
    pub repo: PathBuf,
    pub test_cmd: Option<String>,
    pub checkin_minutes: u32,
    pub max_parallel: u32,
    pub default_budget_usd: f64,
    pub model: Option<String>,
    /// Agent for the crew's worker runs (the lead always runs on claude).
    pub agent: Agent,
    /// Boxes the crew may place workers on.
    pub boxes: Vec<String>,
    pub run_mode: RunMode,
}

impl NewCrew {
    pub fn new(name: impl Into<String>, repo: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            repo: repo.into(),
            test_cmd: None,
            checkin_minutes: 240,
            max_parallel: 3,
            default_budget_usd: 10.0,
            model: None,
            agent: Agent::Claude,
            boxes: Vec::new(),
            run_mode: RunMode::Local,
        }
    }
}

/// Fields for a new run.
#[derive(Debug, Clone)]
pub struct NewRun {
    pub crew_id: Id,
    pub goal_id: Option<Id>,
    pub kind: RunKind,
    pub agent: Agent,
    pub title: String,
    pub prompt: String,
    pub attempt: u32,
    /// Resume this session (for a retry of a stopped run).
    pub session_id: Option<String>,
}

/// How a run ended, to store.
#[derive(Debug, Clone, Default)]
pub struct RunEnd {
    pub session_id: Option<String>,
    pub cost_usd: f64,
    pub result_text: Option<String>,
    pub structured: Option<serde_json::Value>,
    pub denials: serde_json::Value,
    pub error: Option<String>,
}

/// One stored stream event.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub seq: i64,
    pub at: i64,
    pub json: String,
}

pub struct Store {
    conn: Connection,
}

fn path_of(s: Option<String>) -> Option<PathBuf> {
    s.map(PathBuf::from)
}

fn crew_row(r: &Row) -> rusqlite::Result<Crew> {
    Ok(Crew {
        id: r.get("id")?,
        name: r.get("name")?,
        repo: PathBuf::from(r.get::<_, String>("repo")?),
        test_cmd: r.get("test_cmd")?,
        checkin_minutes: r.get("checkin_minutes")?,
        max_parallel: r.get("max_parallel")?,
        default_budget_usd: r.get("default_budget_usd")?,
        model: r.get("model")?,
        created_at: r.get("created_at")?,
    })
}

fn bad(col: &str, v: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        format!("bad {col}: {v}").into(),
    )
}

fn goal_row(r: &Row) -> rusqlite::Result<Goal> {
    let status: String = r.get("status")?;
    Ok(Goal {
        id: r.get("id")?,
        crew_id: r.get("crew_id")?,
        text: r.get("text")?,
        done_when: r.get("done_when")?,
        budget_usd: r.get("budget_usd")?,
        spent_usd: r.get("spent_usd")?,
        status: GoalStatus::parse(&status).ok_or_else(|| bad("goal status", status))?,
        plan_summary: r.get("plan_summary")?,
        branch: r.get("branch")?,
        pr_url: r.get("pr_url")?,
        note: r.get("note")?,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

fn run_row(r: &Row) -> rusqlite::Result<Run> {
    let kind: String = r.get("kind")?;
    let agent: String = r.get("agent")?;
    let status: String = r.get("status")?;
    let denials: String = r.get("denials")?;
    Ok(Run {
        id: r.get("id")?,
        crew_id: r.get("crew_id")?,
        goal_id: r.get("goal_id")?,
        kind: RunKind::parse(&kind).ok_or_else(|| bad("run kind", kind))?,
        agent: Agent::read(&agent),
        title: r.get("title")?,
        prompt: r.get("prompt")?,
        status: RunStatus::parse(&status).ok_or_else(|| bad("run status", status))?,
        session_id: r.get("session_id")?,
        worktree: path_of(r.get("worktree")?),
        branch: r.get("branch")?,
        cost_usd: r.get("cost_usd")?,
        result_text: r.get("result_text")?,
        denials: serde_json::from_str(&denials).unwrap_or_default(),
        error: r.get("error")?,
        attempt: r.get("attempt")?,
        created_at: r.get("created_at")?,
        started_at: r.get("started_at")?,
        finished_at: r.get("finished_at")?,
    })
}

fn box_row(r: &Row) -> rusqlite::Result<BoxHost> {
    let check: Option<String> = r.get("check_json")?;
    Ok(BoxHost {
        name: r.get("name")?,
        destination: r.get("destination")?,
        added_at: r.get("added_at")?,
        check: check.and_then(|c| serde_json::from_str(&c).ok()),
    })
}

fn checkin_row(r: &Row) -> rusqlite::Result<CheckIn> {
    let author: String = r.get("author")?;
    Ok(CheckIn {
        id: r.get("id")?,
        crew_id: r.get("crew_id")?,
        goal_id: r.get("goal_id")?,
        author: Author::parse(&author).ok_or_else(|| bad("author", author))?,
        text: r.get("text")?,
        at: r.get("at")?,
    })
}

impl Store {
    /// Open (and migrate) the database at `path`, creating its folder.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| Error::Dir {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        shrink::recover(path)?;
        let conn = Connection::open(path)?;
        shrink::prepare(&conn)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let found = version_of(&conn)?;
        if found == 0 || found >= MIGRATIONS.len() {
            return Self::init(conn);
        }
        let copy = copy_before(&conn, path, found)?;
        Self::init(conn).inspect_err(|_| {
            // Nothing was changed, so whoever tries again and again doesn't
            // fill the disk.
            if Self::kind_of(path).is_ok_and(|now| now == found) {
                let _ = std::fs::remove_file(&copy);
            }
        })
    }

    /// Which kind of database is at `path`, without changing it. 0: none.
    pub fn kind_of(path: &Path) -> Result<usize> {
        if !path.exists() {
            return Ok(0);
        }
        version_of(&Connection::open(path)?)
    }

    /// The [`Self::kind_of`] a database has once this version opened it.
    pub fn newest_kind() -> usize {
        MIGRATIONS.len()
    }

    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // The same few questions are asked every second.
        conn.set_prepared_statement_cache_capacity(64);
        let version = version_of(&conn)?;
        if version > MIGRATIONS.len() {
            return Err(Error::Newer {
                found: version,
                reads: MIGRATIONS.len(),
            });
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(Store { conn })
    }

    pub fn schema_version(&self) -> Result<usize> {
        let v: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok(v as usize)
    }

    // ---- crews ----

    pub fn add_crew(&self, c: &NewCrew) -> Result<Crew> {
        if c.name.trim().is_empty() {
            return Err(Error::Invalid("crew name is empty".into()));
        }
        if self.crew_by_name(&c.name)?.is_some() {
            return Err(Error::Invalid(format!("crew {:?} already exists", c.name)));
        }
        self.conn.execute(
            "INSERT INTO crews (name, repo, test_cmd, checkin_minutes, max_parallel, default_budget_usd, model, created_at, agent, boxes, run_mode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                c.name,
                c.repo.to_string_lossy(),
                c.test_cmd,
                c.checkin_minutes,
                c.max_parallel.max(1),
                c.default_budget_usd,
                c.model,
                now(),
                c.agent.as_str(),
                serde_json::to_string(&c.boxes).unwrap_or_else(|_| "[]".into()),
                c.run_mode.as_str()
            ],
        )?;
        self.crew(self.conn.last_insert_rowid())
    }

    pub fn crew(&self, id: Id) -> Result<Crew> {
        self.conn
            .query_row("SELECT * FROM crews WHERE id = ?1", [id], crew_row)
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("crew {id}")))
    }

    pub fn crew_by_name(&self, name: &str) -> Result<Option<Crew>> {
        Ok(self
            .conn
            .query_row("SELECT * FROM crews WHERE name = ?1", [name], crew_row)
            .optional()?)
    }

    pub fn crews(&self) -> Result<Vec<Crew>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT * FROM crews ORDER BY id")?;
        let rows = st.query_map([], crew_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn update_crew(&self, c: &Crew) -> Result<Crew> {
        let n = self.conn.execute(
            "UPDATE crews SET name=?2, repo=?3, test_cmd=?4, checkin_minutes=?5, max_parallel=?6,
             default_budget_usd=?7, model=?8 WHERE id=?1",
            params![
                c.id,
                c.name,
                c.repo.to_string_lossy(),
                c.test_cmd,
                c.checkin_minutes,
                c.max_parallel.max(1),
                c.default_budget_usd,
                c.model
            ],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("crew {}", c.id)));
        }
        self.crew(c.id)
    }

    /// The agent a crew's worker runs use.
    pub fn crew_agent(&self, crew_id: Id) -> Result<Agent> {
        let a: Option<String> = self
            .conn
            .query_row("SELECT agent FROM crews WHERE id=?1", [crew_id], |r| {
                r.get(0)
            })
            .optional()?;
        let a = a.ok_or_else(|| Error::NotFound(format!("crew {crew_id}")))?;
        Ok(Agent::read(&a))
    }

    pub fn set_crew_agent(&self, crew_id: Id, agent: Agent) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE crews SET agent=?2 WHERE id=?1",
            params![crew_id, agent.as_str()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("crew {crew_id}")));
        }
        Ok(())
    }

    /// The boxes a crew may use and how it places workers.
    pub fn crew_boxes(&self, crew_id: Id) -> Result<(Vec<String>, RunMode)> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT boxes, run_mode FROM crews WHERE id=?1",
                [crew_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (boxes, mode) = row.ok_or_else(|| Error::NotFound(format!("crew {crew_id}")))?;
        Ok((
            serde_json::from_str(&boxes).unwrap_or_default(),
            RunMode::parse(&mode).unwrap_or_default(),
        ))
    }

    pub fn set_crew_boxes(&self, crew_id: Id, boxes: &[String], mode: RunMode) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE crews SET boxes=?2, run_mode=?3 WHERE id=?1",
            params![
                crew_id,
                serde_json::to_string(boxes).unwrap_or_else(|_| "[]".into()),
                mode.as_str()
            ],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("crew {crew_id}")));
        }
        Ok(())
    }

    pub fn last_checkin_at(&self, crew_id: Id) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT last_checkin_at FROM crews WHERE id=?1",
            [crew_id],
            |r| r.get(0),
        )?)
    }

    pub fn set_last_checkin_at(&self, crew_id: Id, at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE crews SET last_checkin_at=?2 WHERE id=?1",
            params![crew_id, at],
        )?;
        Ok(())
    }

    // ---- goals ----

    pub fn create_goal(
        &self,
        crew_id: Id,
        text: &str,
        done_when: Option<&str>,
        budget_usd: f64,
    ) -> Result<Goal> {
        if text.trim().is_empty() {
            return Err(Error::Invalid("goal text is empty".into()));
        }
        self.crew(crew_id)?;
        let t = now();
        self.conn.execute(
            "INSERT INTO goals (crew_id, text, done_when, budget_usd, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![crew_id, text.trim(), done_when, budget_usd, GoalStatus::Planning.as_str(), t],
        )?;
        self.goal(self.conn.last_insert_rowid())
    }

    pub fn goal(&self, id: Id) -> Result<Goal> {
        self.conn
            .query_row("SELECT * FROM goals WHERE id = ?1", [id], goal_row)
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("goal #{id}")))
    }

    /// Goals, newest first. `crew_id` filters by crew; `open_only` hides done and failed.
    pub fn goals(&self, crew_id: Option<Id>, open_only: bool) -> Result<Vec<Goal>> {
        let mut st = self.conn.prepare_cached(
            "SELECT * FROM goals WHERE (?1 IS NULL OR crew_id = ?1)
             AND (?2 = 0 OR status IN ('planning','running','paused','merging'))
             ORDER BY id DESC",
        )?;
        let rows = st.query_map(params![crew_id, open_only as i32], goal_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn touch_goal(&self, sql: &str, id: Id, v: &dyn rusqlite::ToSql) -> Result<Goal> {
        let n = self.conn.execute(sql, params![id, v, now()])?;
        if n == 0 {
            return Err(Error::NotFound(format!("goal #{id}")));
        }
        self.goal(id)
    }

    pub fn set_goal_status(&self, id: Id, status: GoalStatus, note: Option<&str>) -> Result<Goal> {
        let n = self.conn.execute(
            "UPDATE goals SET status=?2, note=?3, updated_at=?4 WHERE id=?1",
            params![id, status.as_str(), note, now()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("goal #{id}")));
        }
        self.goal(id)
    }

    pub fn add_goal_spend(&self, id: Id, usd: f64) -> Result<Goal> {
        self.touch_goal(
            "UPDATE goals SET spent_usd = spent_usd + ?2, updated_at=?3 WHERE id=?1",
            id,
            &usd,
        )
    }

    /// Set the budget; clears the 80% warning so it can fire again.
    pub fn set_goal_budget(&self, id: Id, usd: f64) -> Result<Goal> {
        self.touch_goal(
            "UPDATE goals SET budget_usd=?2, warned=0, updated_at=?3 WHERE id=?1",
            id,
            &usd,
        )
    }

    pub fn set_goal_plan(&self, id: Id, summary: &str) -> Result<Goal> {
        self.touch_goal(
            "UPDATE goals SET plan_summary=?2, updated_at=?3 WHERE id=?1",
            id,
            &summary,
        )
    }

    pub fn set_goal_branch(&self, id: Id, branch: &str) -> Result<Goal> {
        self.touch_goal(
            "UPDATE goals SET branch=?2, updated_at=?3 WHERE id=?1",
            id,
            &branch,
        )
    }

    /// What the daemon keeps about the repair of a goal's merged work (JSON).
    pub fn goal_repair(&self, id: Id) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT repair FROM goals WHERE id=?1", [id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn set_goal_repair(&self, id: Id, json: Option<&str>) -> Result<()> {
        self.conn
            .execute("UPDATE goals SET repair=?2 WHERE id=?1", params![id, json])?;
        Ok(())
    }

    /// What the daemon keeps about commits by others on a goal's branch (JSON).
    pub fn goal_own(&self, id: Id) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT own FROM goals WHERE id=?1", [id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn set_goal_own(&self, id: Id, json: Option<&str>) -> Result<()> {
        self.conn
            .execute("UPDATE goals SET own=?2 WHERE id=?1", params![id, json])?;
        Ok(())
    }

    pub fn set_goal_pr(&self, id: Id, url: &str) -> Result<Goal> {
        self.touch_goal(
            "UPDATE goals SET pr_url=?2, updated_at=?3 WHERE id=?1",
            id,
            &url,
        )
    }

    /// Mark the 80% warning as sent. Returns false if it already was.
    pub fn mark_goal_warned(&self, id: Id) -> Result<bool> {
        Ok(self
            .conn
            .execute("UPDATE goals SET warned=1 WHERE id=?1 AND warned=0", [id])?
            == 1)
    }

    // ---- runs ----

    pub fn insert_run(&self, r: &NewRun) -> Result<Run> {
        self.conn.execute(
            "INSERT INTO runs (crew_id, goal_id, kind, agent, title, prompt, status, attempt, session_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?8, ?9)",
            params![
                r.crew_id,
                r.goal_id,
                r.kind.as_str(),
                r.agent.as_str(),
                r.title,
                r.prompt,
                r.attempt,
                r.session_id,
                now()
            ],
        )?;
        self.run(self.conn.last_insert_rowid())
    }

    pub fn run(&self, id: Id) -> Result<Run> {
        self.conn
            .query_row("SELECT * FROM runs WHERE id = ?1", [id], run_row)
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("run {id}")))
    }

    /// The lead's structured output, if stored.
    pub fn run_structured(&self, id: Id) -> Result<Option<serde_json::Value>> {
        let s: Option<String> =
            self.conn
                .query_row("SELECT structured FROM runs WHERE id=?1", [id], |r| {
                    r.get(0)
                })?;
        Ok(s.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn runs_for_goal(&self, goal_id: Id) -> Result<Vec<Run>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT * FROM runs WHERE goal_id = ?1 ORDER BY id")?;
        let rows = st.query_map([goal_id], run_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Runs with one of `statuses` (all if empty), oldest first.
    pub fn runs_with_status(&self, statuses: &[RunStatus]) -> Result<Vec<Run>> {
        let some = match statuses.len() {
            0 => String::new(),
            n => format!("WHERE status IN ({})", vec!["?"; n].join(",")),
        };
        let mut st = self
            .conn
            .prepare_cached(&format!("SELECT * FROM runs {some} ORDER BY id"))?;
        let names = statuses.iter().map(|s| s.as_str());
        let rows = st.query_map(rusqlite::params_from_iter(names), run_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The most recent `limit` runs, newest first.
    pub fn recent_runs(&self, limit: u32) -> Result<Vec<Run>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT * FROM runs ORDER BY id DESC LIMIT ?1")?;
        let rows = st.query_map([limit], run_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn start_run(&self, id: Id, worktree: Option<&Path>, branch: Option<&str>) -> Result<Run> {
        self.conn.execute(
            "UPDATE runs SET status='running', started_at=?2,
             worktree=COALESCE(?3, worktree), branch=COALESCE(?4, branch), error=NULL
             WHERE id=?1",
            params![
                id,
                now(),
                worktree.map(|p| p.to_string_lossy().into_owned()),
                branch
            ],
        )?;
        self.run(id)
    }

    pub fn set_run_session(&self, id: Id, session_id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET session_id=?2 WHERE id=?1",
            params![id, session_id],
        )?;
        Ok(())
    }

    /// Record the end of a run. Cost is added (a resumed run accumulates).
    pub fn finish_run(&self, id: Id, status: RunStatus, end: &RunEnd) -> Result<Run> {
        self.conn.execute(
            "UPDATE runs SET status=?2, session_id=COALESCE(?3, session_id), cost_usd=cost_usd+?4,
             result_text=?5, structured=?6, denials=?7, error=?8, finished_at=?9 WHERE id=?1",
            params![
                id,
                status.as_str(),
                end.session_id,
                end.cost_usd,
                end.result_text,
                end.structured.as_ref().map(|v| v.to_string()),
                if end.denials.is_null() {
                    "[]".to_string()
                } else {
                    end.denials.to_string()
                },
                end.error,
                now()
            ],
        )?;
        self.run(id)
    }

    pub fn set_run_status(&self, id: Id, status: RunStatus, error: Option<&str>) -> Result<Run> {
        self.conn.execute(
            "UPDATE runs SET status=?2, error=COALESCE(?3, error) WHERE id=?1",
            params![id, status.as_str(), error],
        )?;
        self.run(id)
    }

    /// Has the agent finished this run, with its work still to be committed
    /// (and fetched)? Then only that is left to do.
    pub fn run_unsaved(&self, id: Id) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT unsaved FROM runs WHERE id=?1", [id], |r| r.get(0))?)
    }

    pub fn set_run_unsaved(&self, id: Id, unsaved: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET unsaved=?2 WHERE id=?1",
            params![id, unsaved],
        )?;
        Ok(())
    }

    /// The box a run is placed on (`None` = this Mac).
    pub fn run_box(&self, id: Id) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT box_name FROM runs WHERE id=?1", [id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn set_run_box(&self, id: Id, box_name: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET box_name=?2 WHERE id=?1",
            params![id, box_name],
        )?;
        Ok(())
    }

    /// Every run placed on a box: run id → box name.
    pub fn run_boxes(&self) -> Result<std::collections::BTreeMap<Id, String>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT id, box_name FROM runs WHERE box_name IS NOT NULL")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The agent on its box while it runs, so a restarted daemon can still
    /// stop it.
    pub fn set_remote_proc(&self, id: Id, p: Option<&BoxProc>) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET remote_pid=?2, remote_since=?3 WHERE id=?1",
            params![id, p.map(|p| p.pid), p.map(|p| &p.since)],
        )?;
        Ok(())
    }

    /// Runs that may still be alive on a box with nobody reading them:
    /// run id, box and agent of runs no longer `running` that still have one.
    pub fn remote_orphans(&self) -> Result<Vec<(Id, String, BoxProc)>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, box_name, remote_pid, COALESCE(remote_since, '') FROM runs
             WHERE remote_pid IS NOT NULL AND box_name IS NOT NULL AND status != 'running'",
        )?;
        let rows = st.query_map([], |r| {
            let p = BoxProc {
                pid: r.get(2)?,
                pgid: None,
                since: r.get(3)?,
            };
            Ok((r.get(0)?, r.get(1)?, p))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The agent of a run on this computer while it works, as the daemon notes
    /// it. What is still there after a start was left by one that crashed.
    pub fn set_run_agent(&self, id: Id, agent: Option<&str>) -> Result<()> {
        let sql = "UPDATE runs SET agent_proc=?2 WHERE id=?1";
        self.conn.execute(sql, params![id, agent])?;
        Ok(())
    }

    pub fn run_agent(&self, id: Id) -> Result<Option<String>> {
        let sql = "SELECT agent_proc FROM runs WHERE id=?1";
        Ok(self.conn.query_row(sql, [id], |r| r.get(0))?)
    }

    /// Every run with such a note.
    pub fn runs_with_agent(&self) -> Result<Vec<Run>> {
        let sql = "SELECT * FROM runs WHERE agent_proc IS NOT NULL ORDER BY id";
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st.query_map([], run_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// As [`Store::set_run_agent`], while the agent of chat `id` answers.
    pub fn set_session_agent(&self, id: Id, agent: Option<&str>) -> Result<()> {
        let sql = "UPDATE sessions SET agent_proc=?2 WHERE id=?1";
        self.conn.execute(sql, params![id, agent])?;
        Ok(())
    }

    /// `None` also for a chat that is deleted.
    pub fn session_agent(&self, id: Id) -> Result<Option<String>> {
        let sql = "SELECT agent_proc FROM sessions WHERE id=?1";
        let r = self.conn.query_row(sql, [id], |r| r.get(0)).optional()?;
        Ok(r.flatten())
    }

    /// Every chat with such a note.
    pub fn sessions_with_agent(&self) -> Result<Vec<Id>> {
        let sql = "SELECT id FROM sessions WHERE agent_proc IS NOT NULL ORDER BY id";
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Runs left `running` by a daemon that died become `stopped` (resumable).
    pub fn recover_interrupted(&self) -> Result<usize> {
        const WHY: &str = "Mellifer’s background service was restarted during this answer";
        // The files it changed count for the next answer.
        self.conn.execute(
            "INSERT INTO chat_ends (session_id, seq, at, how, text) SELECT id, \
             (SELECT COALESCE(MAX(seq), 0) FROM chat_ends WHERE session_id=sessions.id), \
             ?1, 'failed', ?2 FROM sessions WHERE state='working' \
             AND (held IS NULL OR agent_proc IS NOT NULL)",
            params![now(), WHY],
        )?;
        self.conn.execute(
            "UPDATE sessions SET state='failed', error=?1 WHERE state='working' \
             AND (held IS NULL OR agent_proc IS NOT NULL)",
            [WHY],
        )?;
        Ok(self.conn.execute(
            "UPDATE runs SET status='stopped', error='daemon restarted' WHERE status='running'",
            [],
        )?)
    }

    // ---- projects and sessions ----

    /// Add a folder, or return the project that already is that folder.
    pub fn add_project(&self, name: &str, path: &str, box_name: Option<&str>) -> Result<Project> {
        if let Some(p) = self
            .projects()?
            .into_iter()
            .find(|p| p.path == path && p.box_name.as_deref() == box_name)
        {
            return Ok(p);
        }
        self.conn.execute(
            "INSERT INTO projects (name, path, box_name, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![name, path, box_name, now()],
        )?;
        self.project(self.conn.last_insert_rowid())
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, name, path, box_name FROM projects WHERE gone=0 ORDER BY id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Project {
                id: r.get(0)?,
                name: r.get(1)?,
                path: r.get(2)?,
                box_name: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn project(&self, id: Id) -> Result<Project> {
        self.projects()?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| Error::NotFound(format!("project {id}")))
    }

    pub fn add_session(&self, project_id: Id, kind: SessionKind, title: &str) -> Result<Session> {
        self.project(project_id)?;
        self.conn.execute(
            "INSERT INTO sessions (project_id, kind, title, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![project_id, kind.as_str(), title, now()],
        )?;
        self.session(self.conn.last_insert_rowid())
    }

    /// Every session in the sidebar, oldest first.
    pub fn sessions(&self) -> Result<Vec<Session>> {
        self.sessions_by(SESSIONS, [])
    }

    fn sessions_by(&self, sql: &str, p: impl rusqlite::Params) -> Result<Vec<Session>> {
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st.query_map(p, |r| {
            Ok(Session {
                id: r.get(0)?,
                project_id: r.get(1)?,
                kind: SessionKind::read(&r.get::<_, String>(2)?),
                title: r.get(3)?,
                state: SessionState::parse(&r.get::<_, String>(4)?).unwrap_or(SessionState::Idle),
                agent_session: r.get(5)?,
                options: ChatOptions {
                    model: r.get(10)?,
                    effort: r.get(11)?,
                    mode: ChatMode::parse(&r.get::<_, String>(12)?).unwrap_or_default(),
                },
                error: r.get(6)?,
                cost_usd: r.get(7)?,
                run: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_default(),
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
                copy: copies::read(r.get(14)?),
                port: r.get(15)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn session(&self, id: Id) -> Result<Session> {
        self.sessions_by(SESSION, [id])?
            .pop()
            .ok_or_else(|| Error::NotFound(format!("session {id}")))
    }

    pub fn set_session_state(
        &self,
        id: Id,
        state: SessionState,
        error: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET state=?2, error=?3, updated_at=?4 WHERE id=?1",
            params![id, state.as_str(), error, now()],
        )?;
        Ok(())
    }

    /// Another folder, so another session of the agent there.
    pub fn move_session(&self, id: Id, project: Id) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET project_id=?2, agent_session=NULL, updated_at=?3 WHERE id=?1",
            params![id, project, now()],
        )?;
        Ok(())
    }

    /// What a chat is answering on a box (the daemon's own JSON).
    pub fn set_held(&self, id: Id, held: Option<&str>) -> Result<()> {
        self.conn
            .execute("UPDATE sessions SET held=?2 WHERE id=?1", params![id, held])?;
        Ok(())
    }

    pub fn held_by(&self, id: Id) -> Result<Option<String>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT held FROM sessions WHERE id=?1")?;
        let mut rows = st.query([id])?;
        Ok(rows.next()?.map(|r| r.get(0)).transpose()?.flatten())
    }

    pub fn held(&self) -> Result<Vec<(Id, String)>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT id, held FROM sessions WHERE held IS NOT NULL")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_agent_session(&self, id: Id, agent_session: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET agent_session=?2 WHERE id=?1",
            params![id, agent_session],
        )?;
        Ok(())
    }

    /// How a chat goes on. Another agent can't continue this one's session,
    /// so changing `kind` starts a new one.
    pub fn set_session_options(&self, id: Id, kind: SessionKind, o: &ChatOptions) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET agent_session=CASE WHEN kind=?2 THEN agent_session END, \
             kind=?2, model=?3, effort=?4, mode=?5 WHERE id=?1",
            params![id, kind.as_str(), o.model, o.effort, o.mode.as_str()],
        )?;
        Ok(())
    }

    pub fn rename_session(&self, id: Id, title: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET title=?2 WHERE id=?1",
            params![id, title],
        )?;
        Ok(())
    }

    fn delete_session(&self, id: Id) -> Result<()> {
        self.forget_review(id)?;
        self.forget_pr(id)?;
        self.conn
            .execute("DELETE FROM chat_ends WHERE session_id=?1", [id])?;
        self.conn
            .execute("DELETE FROM session_events WHERE session_id=?1", [id])?;
        let n = self
            .conn
            .execute("DELETE FROM sessions WHERE id=?1", [id])?;
        if n == 0 {
            return Err(Error::NotFound(format!("session {id}")));
        }
        Ok(())
    }

    pub fn append_session_event(&self, id: Id, json: &str, cost_usd: f64) -> Result<()> {
        let add = || {
            self.conn
                .prepare_cached(
                    "INSERT INTO session_events (session_id, seq, at, cost_usd, json) VALUES (?1, \
                     (SELECT COALESCE(MAX(seq), 0) + 1 FROM session_events WHERE session_id=?1), \
                     ?2, ?3, ?4)",
                )?
                .execute(params![id, now(), cost_usd, json])?;
            self.read_new_text(id, json)
        };
        // What was paid is on the disk before anything goes on.
        if cost_usd == 0.0 {
            self.soon(add)
        } else {
            self.at_once(add)
        }
    }

    /// Do `f` as one change, or as part of the one that is under way.
    fn at_once<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.conn.is_autocommit() {
            return f();
        }
        let tx = self.conn.unchecked_transaction()?;
        let r = f()?;
        tx.commit()?;
        Ok(r)
    }

    /// Like [`Self::at_once`], without waiting for the disk: agents say many
    /// things a second, and everybody waits for the store meanwhile. The
    /// service may crash. Only when the whole computer does, the last of it
    /// can be missing, back to the last change that did wait.
    fn soon<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.conn.is_autocommit() {
            return f();
        }
        self.conn.pragma_update(None, "synchronous", "NORMAL")?;
        let r = self.at_once(f);
        self.conn.pragma_update(None, "synchronous", "FULL")?;
        r
    }

    /// The last total claude gave for one of its sessions in a chat.
    pub fn agent_session_total(&self, id: Id, agent_session: &str) -> Result<f64> {
        Ok(self
            .conn
            .query_row(TOTAL, params![id, agent_session], |r| {
                r.get::<_, Option<f64>>(0)
            })
            .optional()?
            .flatten()
            .unwrap_or(0.0))
    }

    /// The last total claude gave for one of its sessions in a crew's run.
    pub fn run_session_total(&self, run_id: Id, agent_session: &str) -> Result<f64> {
        Ok(self
            .conn
            .query_row(
                "SELECT json_extract(json, '$.total_cost_usd') FROM events \
                 WHERE run_id=?1 AND CASE WHEN json_valid(json) \
                 THEN json_extract(json, '$.type')='result' ELSE 0 END \
                 AND json_extract(json, '$.session_id')=?2 ORDER BY seq DESC LIMIT 1",
                params![run_id, agent_session],
                |r| r.get::<_, Option<f64>>(0),
            )
            .optional()?
            .flatten()
            .unwrap_or(0.0))
    }

    /// The last `init` line claude printed in a project's chats: it names the
    /// commands claude has there.
    pub fn last_init(&self, project: Id) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(LAST_INIT, [project], |r| r.get(0))
            .optional()?)
    }

    /// Events after `after_seq`, oldest first, at most `limit`.
    pub fn session_events(&self, id: Id, after_seq: i64, limit: u32) -> Result<Vec<StoredEvent>> {
        let mut st = self.conn.prepare_cached(
            "SELECT seq, at, json FROM session_events WHERE session_id=?1 AND seq>?2 \
             ORDER BY seq LIMIT ?3",
        )?;
        let rows = st.query_map(params![id, after_seq, limit], |r| {
            Ok(StoredEvent {
                seq: r.get(0)?,
                at: r.get(1)?,
                json: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The last event's number in a chat, 0 when it has none.
    pub fn last_session_seq(&self, id: Id) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM session_events WHERE session_id=?1",
            [id],
            |r| r.get(0),
        )?)
    }

    /// Total run cost for runs started at or after `since`.
    pub fn spent_since(&self, since: i64) -> Result<f64> {
        let mut st = self.conn.prepare_cached(SPENT)?;
        Ok(st.query_row([since], |r| r.get(0))?)
    }

    // ---- boxes ----

    pub fn add_box(&self, name: &str, destination: &str) -> Result<BoxHost> {
        mellifer_core::remote::validate_box_name(name).map_err(|e| Error::Invalid(e.0))?;
        mellifer_core::remote::validate_destination(destination)
            .map_err(|e| Error::Invalid(e.0))?;
        if self.box_by_name(name)?.is_some() {
            return Err(Error::Invalid(format!("box {name:?} already exists")));
        }
        self.conn.execute(
            "INSERT INTO boxes (name, destination, added_at) VALUES (?1, ?2, ?3)",
            params![name, destination, now()],
        )?;
        self.box_named(name)
    }

    pub fn box_by_name(&self, name: &str) -> Result<Option<BoxHost>> {
        Ok(self
            .conn
            .query_row("SELECT * FROM boxes WHERE name=?1", [name], box_row)
            .optional()?)
    }

    pub fn box_named(&self, name: &str) -> Result<BoxHost> {
        self.box_by_name(name)?
            .ok_or_else(|| Error::NotFound(format!("box {name:?}")))
    }

    pub fn boxes(&self) -> Result<Vec<BoxHost>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT * FROM boxes ORDER BY name")?;
        let rows = st.query_map([], box_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_box_check(&self, name: &str, check: &BoxCheck) -> Result<BoxHost> {
        let n = self.conn.execute(
            "UPDATE boxes SET check_json=?2 WHERE name=?1",
            params![
                name,
                serde_json::to_string(check).map_err(|e| Error::Invalid(e.to_string()))?
            ],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("box {name:?}")));
        }
        self.box_named(name)
    }

    /// Add a box Mellifer just rented: its Hetzner server id, setup `installing`.
    pub fn add_rented_box(
        &self,
        name: &str,
        destination: &str,
        hetzner_id: i64,
    ) -> Result<BoxHost> {
        let b = self.add_box(name, destination)?;
        self.conn.execute(
            "UPDATE boxes SET hetzner_id=?2, provision_state=?3 WHERE name=?1",
            params![name, hetzner_id, provision::INSTALLING],
        )?;
        Ok(b)
    }

    /// A box's Hetzner server and setup state (both `None` for added boxes).
    pub fn box_rental(&self, name: &str) -> Result<BoxRental> {
        self.conn
            .query_row(
                "SELECT hetzner_id, provision_state FROM boxes WHERE name=?1",
                [name],
                |r| {
                    Ok(BoxRental {
                        hetzner_id: r.get(0)?,
                        provision: r.get(1)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("box {name:?}")))
    }

    /// Every box's rental, by name.
    pub fn box_rentals(&self) -> Result<std::collections::BTreeMap<String, BoxRental>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT name, hetzner_id, provision_state FROM boxes")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                BoxRental {
                    hetzner_id: r.get(1)?,
                    provision: r.get(2)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_box_provision(&self, name: &str, state: &str) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE boxes SET provision_state=?2 WHERE name=?1",
            params![name, state],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("box {name:?}")));
        }
        Ok(())
    }

    /// Boxes whose ports are forwarded by themselves.
    pub fn auto_port_boxes(&self) -> Result<std::collections::BTreeSet<String>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT name FROM boxes WHERE auto_ports != 0")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_auto_ports(&self, name: &str, on: bool) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE boxes SET auto_ports=?2 WHERE name=?1",
            params![name, on],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("box {name:?}")));
        }
        Ok(())
    }

    /// Remove a box and take it off every crew's list.
    pub fn remove_box(&self, name: &str) -> Result<()> {
        let n = self
            .conn
            .execute("DELETE FROM boxes WHERE name=?1", [name])?;
        if n == 0 {
            return Err(Error::NotFound(format!("box {name:?}")));
        }
        for c in self.crews()? {
            let (boxes, mode) = self.crew_boxes(c.id)?;
            if boxes.iter().any(|b| b == name) {
                let rest: Vec<String> = boxes.into_iter().filter(|b| b != name).collect();
                self.set_crew_boxes(c.id, &rest, mode)?;
            }
        }
        Ok(())
    }

    // ---- audit ----

    /// Add a line to the crew-less audit trail (renting and releasing boxes).
    pub fn add_audit(&self, text: &str) -> Result<AuditLine> {
        let at = now();
        self.conn.execute(
            "INSERT INTO audit (at, text) VALUES (?1, ?2)",
            params![at, text],
        )?;
        Ok(AuditLine {
            id: self.conn.last_insert_rowid(),
            at,
            text: text.to_string(),
        })
    }

    /// The last `limit` audit lines, oldest first.
    pub fn audit(&self, limit: u32) -> Result<Vec<AuditLine>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT id, at, text FROM audit ORDER BY id DESC LIMIT ?1")?;
        let rows = st.query_map([limit], |r| {
            Ok(AuditLine {
                id: r.get(0)?,
                at: r.get(1)?,
                text: r.get(2)?,
            })
        })?;
        let mut v: Vec<AuditLine> = rows.collect::<rusqlite::Result<_>>()?;
        v.reverse();
        Ok(v)
    }

    // ---- events ----

    pub fn append_event(&self, run_id: Id, json: &str) -> Result<i64> {
        self.soon(|| {
            let seq: i64 = self
                .conn
                .prepare_cached("SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE run_id=?1")?
                .query_row([run_id], |r| r.get(0))?;
            self.conn
                .prepare_cached(
                    "INSERT INTO events (run_id, seq, at, json) VALUES (?1, ?2, ?3, ?4)",
                )?
                .execute(params![run_id, seq, now(), json])?;
            Ok(seq)
        })
    }

    /// Events after `after_seq`, oldest first, at most `limit`.
    pub fn events(&self, run_id: Id, after_seq: i64, limit: u32) -> Result<Vec<StoredEvent>> {
        let mut st = self.conn.prepare_cached(
            "SELECT seq, at, json FROM events WHERE run_id=?1 AND seq>?2 ORDER BY seq LIMIT ?3",
        )?;
        let rows = st.query_map(params![run_id, after_seq, limit], |r| {
            Ok(StoredEvent {
                seq: r.get(0)?,
                at: r.get(1)?,
                json: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- check-ins ----

    pub fn add_checkin(
        &self,
        crew_id: Id,
        goal_id: Option<Id>,
        author: Author,
        text: &str,
    ) -> Result<CheckIn> {
        self.conn.execute(
            "INSERT INTO checkins (crew_id, goal_id, author, text, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![crew_id, goal_id, author.as_str(), text, now()],
        )?;
        let id = self.conn.last_insert_rowid();
        Ok(self
            .conn
            .query_row("SELECT * FROM checkins WHERE id=?1", [id], checkin_row)?)
    }

    /// Check-ins of a crew after `after_id`, oldest first, at most `limit` (the latest ones).
    pub fn checkins(&self, crew_id: Id, after_id: Id, limit: u32) -> Result<Vec<CheckIn>> {
        let mut st = self.conn.prepare_cached(
            "SELECT * FROM (SELECT * FROM checkins WHERE crew_id=?1 AND id>?2 ORDER BY id DESC LIMIT ?3)
             ORDER BY id",
        )?;
        let rows = st.query_map(params![crew_id, after_id, limit], checkin_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_do_not_wait_for_the_disk_but_everything_else_does() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("a.db")).unwrap();
        let level = || -> i64 {
            s.conn
                .query_row("PRAGMA synchronous", [], |r| r.get(0))
                .unwrap()
        };
        let p = s.add_project("web", "/w", None).unwrap();
        let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        assert_eq!(s.soon(|| Ok(level())).unwrap(), 1, "NORMAL");
        assert_eq!(level(), 2, "FULL again");
        // Also after one that failed, and that one left nothing behind.
        assert!(s.append_session_event(c.id + 1, "{}", 0.0).is_err());
        assert_eq!(level(), 2);
        assert!(s.conn.is_autocommit());
        s.append_session_event(c.id, "{}", 0.0).unwrap();
        s.append_session_event(c.id, "{}", 0.5).unwrap();
        assert_eq!(s.last_session_seq(c.id).unwrap(), 2);
        // Inside a bigger change it belongs to that.
        let tx = s.conn.unchecked_transaction().unwrap();
        s.append_session_event(c.id, "{}", 0.0).unwrap();
        tx.rollback().unwrap();
        assert_eq!(s.last_session_seq(c.id).unwrap(), 2);
    }

    fn store_with_crew() -> (Store, Crew) {
        let s = Store::open_in_memory().unwrap();
        let mut c = NewCrew::new("web", "/src/web");
        c.test_cmd = Some("cargo test".into());
        let crew = s.add_crew(&c).unwrap();
        (s, crew)
    }

    fn worker(crew: &Crew, goal: Option<Id>, title: &str) -> NewRun {
        NewRun {
            crew_id: crew.id,
            goal_id: goal,
            kind: RunKind::Worker,
            agent: Agent::Claude,
            title: title.into(),
            prompt: format!("do {title}"),
            attempt: 1,
            session_id: None,
        }
    }

    #[test]
    fn migrates_once_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub/m.db");
        let s = Store::open(&p).unwrap();
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len());
        s.add_crew(&NewCrew::new("a", "/r")).unwrap();
        drop(s);
        let s = Store::open(&p).unwrap();
        assert_eq!(s.crews().unwrap().len(), 1);
    }

    #[test]
    fn a_copy_is_made_before_the_database_changes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.db");
        let copies = || {
            let all = std::fs::read_dir(dir.path()).unwrap().flatten();
            let mut n: Vec<String> = all
                .map(|e| e.file_name().into_string().unwrap())
                .filter(|n| n.starts_with("m.db.v"))
                .collect();
            n.sort();
            n
        };
        assert_eq!(Store::kind_of(&p).unwrap(), 0);
        assert!(!p.exists());
        drop(Store::open(&p).unwrap());
        assert!(copies().is_empty(), "nothing to lose yet");
        // As the version before left it.
        let old = MIGRATIONS.len() - 1;
        std::fs::remove_file(&p).unwrap();
        let conn = Connection::open(&p).unwrap();
        for m in &MIGRATIONS[..old] {
            conn.execute_batch(m).unwrap();
        }
        conn.pragma_update(None, "user_version", old as i64)
            .unwrap();
        conn.execute(
            "INSERT INTO projects (name, path, created_at) VALUES ('web', '/w', 0)",
            [],
        )
        .unwrap();
        drop(conn);
        assert_eq!(Store::kind_of(&p).unwrap(), old);
        assert_eq!(Store::open(&p).unwrap().projects().unwrap().len(), 1);
        assert_eq!(copies(), [format!("m.db.v{old}")]);
        let copy = dir.path().join(format!("m.db.v{old}"));
        assert_eq!(Store::kind_of(&copy).unwrap(), old);
        let n: i64 = Connection::open(&copy)
            .unwrap()
            .query_row("SELECT count(*) FROM projects", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        drop(Store::open(&p).unwrap());
        assert_eq!(copies().len(), 1, "only when something changes");
        // The same again, as after going back: beside the one that is there.
        std::fs::write(&copy, "something else").unwrap();
        std::fs::remove_file(&p).unwrap();
        let conn = Connection::open(&p).unwrap();
        for m in &MIGRATIONS[..old] {
            conn.execute_batch(m).unwrap();
        }
        conn.pragma_update(None, "user_version", old as i64)
            .unwrap();
        // What the next change makes is there: it fails.
        let table = "CREATE TABLE x (y); PRAGMA user_version=1";
        conn.execute_batch(table).unwrap();
        drop(conn);
        assert!(Store::open(&p).is_err());
        assert_eq!(copies().len(), 1, "nothing changed, so no copy stays");
        let conn = Connection::open(&p).unwrap();
        conn.pragma_update(None, "user_version", old as i64)
            .unwrap();
        drop(conn);
        drop(Store::open(&p).unwrap());
        assert_eq!(copies().len(), 2);
        assert_eq!(std::fs::read(&copy).unwrap(), b"something else");
    }

    #[test]
    fn a_newer_database_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.db");
        let s = Store::open(&p).unwrap();
        let newer = MIGRATIONS.len() + 1;
        s.conn
            .pragma_update(None, "user_version", newer as i64)
            .unwrap();
        drop(s);
        let e = Store::open(&p).err().unwrap();
        assert!(matches!(e, Error::Newer { found, .. } if found == newer));
        assert!(e.to_string().contains("newer Mellifer"));
        assert_eq!(Store::kind_of(&p).unwrap(), newer);
    }

    #[test]
    fn old_chat_costs_become_what_each_answer_cost() {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/src/web", None).unwrap();
        let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        let said = |agent: &str, total: f64| {
            let j =
                format!(r#"{{"type":"result","session_id":"{agent}","total_cost_usd":{total}}}"#);
            s.append_session_event(c.id, &j, total).unwrap();
        };
        said("a", 0.25);
        s.append_session_event(c.id, "not json", 0.0).unwrap();
        said("a", 0.75);
        said("b", 0.5);
        said("a", 1.0);
        assert_eq!(s.session(c.id).unwrap().cost_usd, 2.5);
        s.conn.execute_batch(MIGRATIONS[7]).unwrap();
        assert_eq!(s.session(c.id).unwrap().cost_usd, 1.5);
        // Right ones stay as they are.
        s.conn.execute_batch(MIGRATIONS[7]).unwrap();
        assert_eq!(s.session(c.id).unwrap().cost_usd, 1.5);
    }

    #[test]
    fn crews() {
        let (s, crew) = store_with_crew();
        assert_eq!(crew.test_cmd.as_deref(), Some("cargo test"));
        assert!(matches!(
            s.add_crew(&NewCrew::new("web", "/x")),
            Err(Error::Invalid(_))
        ));
        let mut c = crew.clone();
        c.max_parallel = 5;
        assert_eq!(s.update_crew(&c).unwrap().max_parallel, 5);
        assert_eq!(s.crew_by_name("web").unwrap().unwrap().id, crew.id);
        assert!(s.crew_by_name("nope").unwrap().is_none());
        assert!(matches!(s.crew(99), Err(Error::NotFound(_))));
    }

    #[test]
    fn the_last_total_and_init_are_found_among_other_lines() {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/src/web", None).unwrap();
        let c = s
            .add_session(p.id, SessionKind::Claude, "New chat")
            .unwrap();
        let add = |json: &str, cost| s.append_session_event(c.id, json, cost).unwrap();
        let init = r#"{"type":"system","subtype":"init","slash_commands":["a"]}"#;
        add(init, 0.0);
        // Keys come in any order.
        add(
            r#"{"total_cost_usd":0.5,"session_id":"s1","type":"result"}"#,
            0.5,
        );
        add(
            r#"{"type":"result","session_id":"s2","total_cost_usd":9.0}"#,
            9.0,
        );
        // What claude prints that is no JSON is kept too.
        add(r#"warning: "total_cost_usd" is odd"#, 0.0);
        assert_eq!(s.agent_session_total(c.id, "s1").unwrap(), 0.5);
        assert_eq!(s.agent_session_total(c.id, "s2").unwrap(), 9.0);
        assert_eq!(s.agent_session_total(c.id, "s3").unwrap(), 0.0);
        assert_eq!(s.last_init(p.id).unwrap().as_deref(), Some(init));
    }

    #[test]
    fn projects_hold_sessions_and_are_not_doubled() {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/src/web", None).unwrap();
        assert_eq!(s.add_project("again", "/src/web", None).unwrap(), p);
        let there = s.add_project("web", "/src/web", Some("hz1")).unwrap();
        assert_ne!(there.id, p.id);

        let c = s.add_session(p.id, SessionKind::Codex, "New chat").unwrap();
        assert_eq!((c.kind, c.state), (SessionKind::Codex, SessionState::Idle));
        s.append_session_event(c.id, "{}", 0.25).unwrap();
        s.append_session_event(c.id, "{}", 0.5).unwrap();
        assert_eq!(s.session(c.id).unwrap().cost_usd, 0.75);
        assert_eq!(s.spent_since(0).unwrap(), 0.75);
        // Never by reading the events themselves: they hold whole answers.
        for (sql, index) in [
            (SPENT, "COVERING INDEX session_events_cost "),
            (SESSIONS, "COVERING INDEX session_events_chat_cost "),
            (SESSIONS, "INDEX sessions_listed"),
            (SPENT, "COVERING INDEX runs_spent "),
            (TOTAL, "INDEX session_events_total "),
            (LAST_INIT, "INDEX session_events_init "),
            // Only what came since the last end.
            (ends::ADD, "(session_id=? AND seq>?)"),
        ] {
            let mut st = s
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let bound = vec![0; st.parameter_count()];
            let plan = st
                .query_map(rusqlite::params_from_iter(bound), |r| r.get::<_, String>(3))
                .unwrap();
            let plan: Vec<String> = plan.map(|p| p.unwrap()).collect();
            assert!(plan.iter().any(|p| p.contains(index)), "{plan:?}");
        }
        assert_eq!(s.session_events(c.id, 1, 9).unwrap().len(), 1);
        // Options stay with the agent's session; another agent starts anew.
        assert_eq!(c.options, ChatOptions::default());
        s.set_agent_session(c.id, "thr").unwrap();
        let o = ChatOptions {
            model: Some("m".into()),
            effort: None,
            mode: ChatMode::Plan,
        };
        s.set_session_options(c.id, SessionKind::Codex, &o).unwrap();
        let c2 = s.session(c.id).unwrap();
        assert_eq!(
            (&c2.options, c2.agent_session.as_deref()),
            (&o, Some("thr"))
        );
        s.set_session_options(c.id, SessionKind::Claude, &o)
            .unwrap();
        let c2 = s.session(c.id).unwrap();
        assert_eq!((c2.kind, c2.agent_session), (SessionKind::Claude, None));

        s.set_session_state(c.id, SessionState::Working, None)
            .unwrap();
        s.recover_interrupted().unwrap();
        let c2 = s.session(c.id).unwrap();
        assert_eq!(c2.state, SessionState::Failed);
        assert!(c2.error.unwrap().contains("restarted"));

        s.remove_project(p.id).unwrap();
        assert!(s.sessions().unwrap().is_empty());
        assert_eq!(s.projects().unwrap(), vec![there]);
        assert!(s.add_session(p.id, SessionKind::Claude, "x").is_err());
    }

    #[test]
    fn crew_agent_defaults_to_claude_and_old_crews_load() {
        let (s, crew) = store_with_crew();
        assert_eq!(s.crew_agent(crew.id).unwrap(), Agent::Claude);
        s.set_crew_agent(crew.id, Agent::Codex).unwrap();
        assert_eq!(s.crew_agent(crew.id).unwrap(), Agent::Codex);
        let mut c = NewCrew::new("cx", "/r");
        c.agent = Agent::Codex;
        let cx = s.add_crew(&c).unwrap();
        assert_eq!(s.crew_agent(cx.id).unwrap(), Agent::Codex);
        assert!(matches!(s.crew_agent(99), Err(Error::NotFound(_))));

        // A database from before the agent column: its crews are claude crews.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("old.db");
        {
            let conn = Connection::open(&p).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO crews (name, repo, created_at) VALUES ('old', '/r', 0)",
                [],
            )
            .unwrap();
        }
        let s = Store::open(&p).unwrap();
        let old = s.crew_by_name("old").unwrap().unwrap();
        assert_eq!(s.crew_agent(old.id).unwrap(), Agent::Claude);
    }

    #[test]
    fn boxes_and_crew_placement() {
        let (s, crew) = store_with_crew();
        assert_eq!(s.crew_boxes(crew.id).unwrap(), (vec![], RunMode::Local));
        let b = s.add_box("hz1", "root@1.2.3.4").unwrap();
        assert_eq!(b.check, None);
        s.add_box("hz2", "box2").unwrap();
        assert!(matches!(s.add_box("hz1", "x"), Err(Error::Invalid(_))));
        assert!(matches!(s.add_box("bad name", "x"), Err(Error::Invalid(_))));
        assert!(matches!(
            s.add_box("ok", "-oProxyCommand=id"),
            Err(Error::Invalid(_))
        ));
        let check = BoxCheck {
            at: 5,
            reachable: true,
            latency_ms: Some(40),
            git: Some("git version 2".into()),
            claude: Some("2.1".into()),
            ..Default::default()
        };
        let b = s.set_box_check("hz1", &check).unwrap();
        assert!(b.check.unwrap().healthy());
        assert_eq!(
            s.boxes()
                .unwrap()
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            ["hz1", "hz2"]
        );

        s.set_crew_boxes(crew.id, &["hz1".into(), "hz2".into()], RunMode::Overflow)
            .unwrap();
        assert_eq!(
            s.crew_boxes(crew.id).unwrap(),
            (
                vec!["hz1".to_string(), "hz2".to_string()],
                RunMode::Overflow
            )
        );
        let r = s.insert_run(&worker(&crew, None, "a")).unwrap();
        assert_eq!(s.run_box(r.id).unwrap(), None);
        s.set_run_box(r.id, Some("hz2")).unwrap();
        let there = BoxProc {
            pid: 4242,
            pgid: None,
            since: "b.7".into(),
        };
        s.set_remote_proc(r.id, Some(&there)).unwrap();
        assert_eq!(s.run_box(r.id).unwrap().as_deref(), Some("hz2"));
        assert_eq!(
            s.run_boxes().unwrap().get(&r.id).map(String::as_str),
            Some("hz2")
        );
        assert_eq!(
            s.remote_orphans().unwrap(),
            vec![(r.id, "hz2".to_string(), there)]
        );
        s.set_remote_proc(r.id, None).unwrap();
        assert!(s.remote_orphans().unwrap().is_empty());

        s.remove_box("hz1").unwrap();
        assert_eq!(s.crew_boxes(crew.id).unwrap().0, vec!["hz2".to_string()]);
        assert!(matches!(s.remove_box("hz1"), Err(Error::NotFound(_))));
    }

    #[test]
    fn rented_boxes_and_audit() {
        let s = Store::open_in_memory().unwrap();
        s.add_box("home", "me@desk").unwrap();
        s.add_rented_box("pine", "mellifer@203.0.113.7", 4242)
            .unwrap();
        assert_eq!(s.box_rental("home").unwrap(), BoxRental::default());
        let r = s.box_rental("pine").unwrap();
        assert_eq!(r.hetzner_id, Some(4242));
        assert_eq!(r.provision.as_deref(), Some(provision::INSTALLING));
        s.set_box_provision("pine", provision::READY).unwrap();
        let all = s.box_rentals().unwrap();
        assert_eq!(all["pine"].provision.as_deref(), Some("ready"));
        assert_eq!(all["home"].hetzner_id, None);
        assert!(matches!(
            s.set_box_provision("nope", "ready"),
            Err(Error::NotFound(_))
        ));
        assert!(s.add_rented_box("pine", "mellifer@203.0.113.8", 1).is_err());
        s.add_audit("rented a").unwrap();
        s.add_audit("released a").unwrap();
        let a = s.audit(10).unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].text, "rented a");
        assert_eq!(s.audit(1).unwrap()[0].text, "released a");
    }

    #[test]
    fn version_2_databases_get_boxes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("v2.db");
        {
            let conn = Connection::open(&p).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute_batch(MIGRATIONS[1]).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                "INSERT INTO crews (name, repo, created_at, agent) VALUES ('old', '/r', 0, 'codex')",
                [],
            )
            .unwrap();
        }
        let s = Store::open(&p).unwrap();
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len());
        let old = s.crew_by_name("old").unwrap().unwrap();
        assert_eq!(s.crew_agent(old.id).unwrap(), Agent::Codex);
        assert_eq!(s.crew_boxes(old.id).unwrap(), (vec![], RunMode::Local));
        assert!(s.boxes().unwrap().is_empty());
    }

    #[test]
    fn goals_and_budget() {
        let (s, crew) = store_with_crew();
        let g = s
            .create_goal(crew.id, " dark mode ", Some("toggle"), 5.0)
            .unwrap();
        assert_eq!(g.text, "dark mode");
        assert_eq!(g.status, GoalStatus::Planning);
        let g = s.add_goal_spend(g.id, 1.5).unwrap();
        let g = s.add_goal_spend(g.id, 1.0).unwrap();
        assert!((g.spent_usd - 2.5).abs() < 1e-9);
        assert!(s.mark_goal_warned(g.id).unwrap());
        assert!(!s.mark_goal_warned(g.id).unwrap());
        s.set_goal_budget(g.id, 20.0).unwrap();
        assert!(s.mark_goal_warned(g.id).unwrap());
        s.set_goal_status(g.id, GoalStatus::Done, None).unwrap();
        assert_eq!(s.goals(Some(crew.id), true).unwrap().len(), 0);
        assert_eq!(s.goals(None, false).unwrap().len(), 1);
        assert!(matches!(
            s.create_goal(crew.id, "  ", None, 1.0),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn runs_and_events() {
        let (s, crew) = store_with_crew();
        let g = s.create_goal(crew.id, "g", None, 5.0).unwrap();
        let r = s.insert_run(&worker(&crew, Some(g.id), "a")).unwrap();
        assert_eq!(r.status, RunStatus::Queued);
        let r = s
            .start_run(r.id, Some(Path::new("/wt/a")), Some("mellifer/1-a"))
            .unwrap();
        assert_eq!(r.status, RunStatus::Running);
        assert_eq!(r.branch.as_deref(), Some("mellifer/1-a"));
        s.set_run_session(r.id, "sess").unwrap();
        assert_eq!(s.append_event(r.id, "{\"a\":1}").unwrap(), 1);
        assert_eq!(s.append_event(r.id, "{\"a\":2}").unwrap(), 2);
        let evs = s.events(r.id, 1, 10).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].json, "{\"a\":2}");

        let end = RunEnd {
            cost_usd: 0.25,
            result_text: Some("done".into()),
            structured: Some(serde_json::json!({"x": 1})),
            denials: serde_json::json!([{"tool_name": "Bash"}]),
            ..Default::default()
        };
        let r = s.finish_run(r.id, RunStatus::Stopped, &end).unwrap();
        // resumed later: cost accumulates
        let r = s.finish_run(r.id, RunStatus::Succeeded, &end).unwrap();
        assert!((r.cost_usd - 0.5).abs() < 1e-9);
        assert_eq!(r.session_id.as_deref(), Some("sess"));
        assert_eq!(r.denial_count(), 1);
        assert_eq!(s.run_structured(r.id).unwrap().unwrap()["x"], 1);
        assert!((s.spent_since(0).unwrap() - 0.5).abs() < 1e-9);
        assert_eq!(s.runs_for_goal(g.id).unwrap().len(), 1);
    }

    #[test]
    fn recovery_and_filters() {
        let (s, crew) = store_with_crew();
        let a = s.insert_run(&worker(&crew, None, "a")).unwrap();
        let b = s.insert_run(&worker(&crew, None, "b")).unwrap();
        s.start_run(a.id, None, None).unwrap();
        assert_eq!(s.recover_interrupted().unwrap(), 1);
        assert_eq!(s.run(a.id).unwrap().status, RunStatus::Stopped);
        assert_eq!(
            s.runs_with_status(&[RunStatus::Queued]).unwrap()[0].id,
            b.id
        );
        assert_eq!(s.recent_runs(1).unwrap()[0].id, b.id);
    }

    #[test]
    fn a_goal_keeps_its_repair_and_a_run_its_session_total() {
        let (s, crew) = store_with_crew();
        let g = s.create_goal(crew.id, "x", None, 1.0).unwrap();
        assert_eq!(s.goal_repair(g.id).unwrap(), None);
        s.set_goal_repair(g.id, Some("{}")).unwrap();
        assert_eq!(s.goal_repair(g.id).unwrap().as_deref(), Some("{}"));
        s.set_goal_repair(g.id, None).unwrap();
        assert_eq!(s.goal_repair(g.id).unwrap(), None);

        let r = s.insert_run(&worker(&crew, Some(g.id), "a")).unwrap();
        assert_eq!(s.run_session_total(r.id, "s1").unwrap(), 0.0);
        for line in [
            r#"{"type":"result","session_id":"s1","total_cost_usd":0.1}"#,
            "not json",
            r#"{"type":"result","session_id":"s1","total_cost_usd":0.3}"#,
            r#"{"type":"result","session_id":"s2","total_cost_usd":9}"#,
        ] {
            s.append_event(r.id, line).unwrap();
        }
        assert_eq!(s.run_session_total(r.id, "s1").unwrap(), 0.3);
    }

    #[test]
    fn checkins_window() {
        let (s, crew) = store_with_crew();
        for i in 0..5 {
            s.add_checkin(crew.id, None, Author::Lead, &format!("m{i}"))
                .unwrap();
        }
        let last2 = s.checkins(crew.id, 0, 2).unwrap();
        assert_eq!(
            last2.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["m3", "m4"]
        );
        let after = s.checkins(crew.id, last2[0].id, 10).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].author, Author::Lead);
    }
}
