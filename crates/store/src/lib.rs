//! SQLite store for crews, goals, runs, run events and check-ins.
//!
//! One file, `~/.mellifer/mellifer.db`, WAL mode, schema version in
//! `PRAGMA user_version`. `Store` is not `Sync`: the daemon keeps it behind
//! one mutex and never locks it twice in one call path (LESSONS.md #4).

use std::path::{Path, PathBuf};

use mellifer_core::{
    Agent, Author, BoxCheck, BoxHost, CheckIn, Crew, Goal, GoalStatus, Id, Run, RunKind, RunMode,
    RunStatus,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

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
}

pub type Result<T> = std::result::Result<T, Error>;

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
];

/// Where a rented box is in its setup (`boxes.provision_state`).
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
        agent: Agent::parse(&agent).ok_or_else(|| bad("agent", agent))?,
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
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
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
        let mut st = self.conn.prepare("SELECT * FROM crews ORDER BY id")?;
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
        Agent::parse(&a).ok_or_else(|| Error::Invalid(format!("crew {crew_id} has agent {a:?}")))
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
        let mut st = self.conn.prepare(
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
            .prepare("SELECT * FROM runs WHERE goal_id = ?1 ORDER BY id")?;
        let rows = st.query_map([goal_id], run_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Runs with one of `statuses` (all if empty), oldest first.
    pub fn runs_with_status(&self, statuses: &[RunStatus]) -> Result<Vec<Run>> {
        let mut st = self.conn.prepare("SELECT * FROM runs ORDER BY id")?;
        let rows = st.query_map([], run_row)?;
        let all: Vec<Run> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(all
            .into_iter()
            .filter(|r| statuses.is_empty() || statuses.contains(&r.status))
            .collect())
    }

    /// The most recent `limit` runs, newest first.
    pub fn recent_runs(&self, limit: u32) -> Result<Vec<Run>> {
        let mut st = self
            .conn
            .prepare("SELECT * FROM runs ORDER BY id DESC LIMIT ?1")?;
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
            .prepare("SELECT id, box_name FROM runs WHERE box_name IS NOT NULL")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The agent's pid on its box while it runs, so a restarted daemon can
    /// still stop it.
    pub fn set_remote_pid(&self, id: Id, pid: Option<u32>) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET remote_pid=?2 WHERE id=?1",
            params![id, pid],
        )?;
        Ok(())
    }

    /// Runs that may still be alive on a box with nobody reading them:
    /// `(run id, box, pid)` for runs no longer `running` that still have a pid.
    pub fn remote_orphans(&self) -> Result<Vec<(Id, String, u32)>> {
        let mut st = self.conn.prepare(
            "SELECT id, box_name, remote_pid FROM runs
             WHERE remote_pid IS NOT NULL AND box_name IS NOT NULL AND status != 'running'",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Runs left `running` by a daemon that died become `stopped` (resumable).
    pub fn recover_interrupted(&self) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE runs SET status='stopped', error='daemon restarted' WHERE status='running'",
            [],
        )?)
    }

    /// Total run cost for runs started at or after `since`.
    pub fn spent_since(&self, since: i64) -> Result<f64> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(cost_usd), 0) FROM runs WHERE COALESCE(started_at, created_at) >= ?1",
            [since],
            |r| r.get(0),
        )?)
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
        let mut st = self.conn.prepare("SELECT * FROM boxes ORDER BY name")?;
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
            .prepare("SELECT name, hetzner_id, provision_state FROM boxes")?;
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
            .prepare("SELECT id, at, text FROM audit ORDER BY id DESC LIMIT ?1")?;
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
        let seq: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE run_id=?1",
            [run_id],
            |r| r.get(0),
        )?;
        self.conn.execute(
            "INSERT INTO events (run_id, seq, at, json) VALUES (?1, ?2, ?3, ?4)",
            params![run_id, seq, now(), json],
        )?;
        Ok(seq)
    }

    /// Events after `after_seq`, oldest first, at most `limit`.
    pub fn events(&self, run_id: Id, after_seq: i64, limit: u32) -> Result<Vec<StoredEvent>> {
        let mut st = self.conn.prepare(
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
        let mut st = self.conn.prepare(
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
        s.set_remote_pid(r.id, Some(4242)).unwrap();
        assert_eq!(s.run_box(r.id).unwrap().as_deref(), Some("hz2"));
        assert_eq!(
            s.run_boxes().unwrap().get(&r.id).map(String::as_str),
            Some("hz2")
        );
        assert_eq!(
            s.remote_orphans().unwrap(),
            vec![(r.id, "hz2".to_string(), 4242)]
        );
        s.set_remote_pid(r.id, None).unwrap();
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
