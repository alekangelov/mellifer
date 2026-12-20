//! Where the window's data comes from: the prototype's demo screen, or the
//! running daemon through `mellifer-protocol`. A background thread owns the
//! socket so the UI thread never blocks on it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mellifer_core::{RunKind, RunStatus, usd};
use mellifer_protocol::{
    BoxHealth, CheckIn, Client, CrewView, EventView, RunEventsParams, StatusInfo, StatusResult,
    method,
};
use mellifer_ui::Dot;
use serde_json::{Value, json};

use crate::model::{
    BoxRow, FeedItem, FileKind, FileRow, Fleet, FleetBox, Model, ProjectRow, RemoteShell, Reply,
    SessionRow, SessionView, StatusBar, Tone, Turn, turns_from_feed,
};

/// Box methods a newer daemon has (`box.prices`, `box.rent`, `box.release`).
/// Named here so this app builds against a protocol crate without them.
pub mod box_method {
    pub const PRICES: &str = "box.prices";
    pub const RENT: &str = "box.rent";
    pub const RELEASE: &str = "box.release";
}

pub enum Command {
    Select(String),
    Chat(String),
    /// Call `method` on the daemon; the answer lands in `Model::replies`
    /// under `tag`, and the status is refreshed after it.
    Rpc {
        tag: String,
        method: String,
        params: Value,
    },
    /// Refresh the status now.
    Refresh,
}

#[derive(Default)]
struct Shared {
    model: Model,
    dirty: bool,
    replies: BTreeMap<String, Reply>,
}

impl Shared {
    fn set_reply(&mut self, tag: &str, r: Reply) {
        self.replies.insert(tag.to_string(), r);
        self.model.replies = self.replies.clone();
        self.dirty = true;
    }
}

pub struct Backend {
    shared: Arc<Mutex<Shared>>,
    tx: Option<Sender<Command>>,
}

impl Backend {
    pub fn demo() -> Backend {
        Backend {
            shared: Arc::new(Mutex::new(Shared {
                model: Model::demo(),
                dirty: false,
                replies: BTreeMap::new(),
            })),
            tx: None,
        }
    }

    /// Connect to melliferd (starting it if needed) from a background thread.
    pub fn live() -> Backend {
        let shared = Arc::new(Mutex::new(Shared {
            model: Model {
                org: "Mellifer".into(),
                offline: Some("Connecting to melliferd…".into()),
                ..Model::default()
            },
            dirty: false,
            replies: BTreeMap::new(),
        }));
        let (tx, rx) = mpsc::channel();
        let s = shared.clone();
        std::thread::Builder::new()
            .name("mellifer-live".into())
            .spawn(move || Worker::new(s, rx).run())
            .expect("spawn live thread");
        Backend {
            shared,
            tx: Some(tx),
        }
    }

    pub fn snapshot(&self) -> Model {
        self.shared.lock().unwrap().model.clone()
    }

    /// The latest model, if it changed since the last poll.
    pub fn poll(&self) -> Option<Model> {
        let mut s = self.shared.lock().unwrap();
        if !s.dirty {
            return None;
        }
        s.dirty = false;
        Some(s.model.clone())
    }

    /// Demo: rename the workspace (Settings › General › Workspace name), so
    /// the sidebar keeps the new name when the model is polled again.
    pub fn set_org(&self, org: &str) {
        if self.tx.is_none() {
            self.shared.lock().unwrap().model.org = org.to_string();
        }
    }

    /// Demo: a new working session `name` under the project `repo` in the
    /// sidebar (the prototype's `createSession`), selected. Returns the name
    /// it got (`-2` is added while it is taken).
    pub fn demo_add_session(&self, repo: &str, name: &str) -> String {
        if self.tx.is_some() {
            return name.to_string();
        }
        let mut s = self.shared.lock().unwrap();
        let taken = |m: &Model, n: &str| {
            m.boxes
                .iter()
                .flat_map(|b| &b.projects)
                .flat_map(|p| &p.sessions)
                .any(|r| r.key == n)
        };
        let mut name = name.to_string();
        while taken(&s.model, &name) {
            name.push_str("-2");
        }
        if let Some(p) = s
            .model
            .boxes
            .iter_mut()
            .flat_map(|b| b.projects.iter_mut())
            .find(|p| p.name == repo)
        {
            p.sessions.insert(
                0,
                SessionRow {
                    key: name.clone(),
                    name: name.clone(),
                    dot: Dot::Working,
                    state: "working".into(),
                    chip: false,
                },
            );
        }
        s.model.selected = Some(name.clone());
        s.dirty = true;
        name
    }

    /// Forget the answer stored under `tag`.
    pub fn clear_reply(&self, tag: &str) {
        let mut s = self.shared.lock().unwrap();
        if s.replies.remove(tag).is_some() {
            s.model.replies = s.replies.clone();
            s.dirty = true;
        }
    }

    pub fn send(&self, cmd: Command) {
        match &self.tx {
            Some(tx) => {
                if let Command::Rpc {
                    tag,
                    method,
                    params,
                } = cmd
                {
                    self.rpc(tx.clone(), tag, method, params);
                    return;
                }
                let _ = tx.send(cmd);
            }
            None => {
                // Demo: keep it local.
                let mut s = self.shared.lock().unwrap();
                match cmd {
                    Command::Select(k) => s.model.selected = Some(k),
                    Command::Chat(t) => {
                        if let Some(v) = s.model.session.as_mut() {
                            v.feed.push(FeedItem::User(t));
                        }
                    }
                    Command::Rpc { .. } | Command::Refresh => {}
                }
                s.dirty = true;
            }
        }
    }

    /// Box commands can take a while (an ssh check has a 15 s connect
    /// timeout, renting waits on Hetzner), so each runs on its own thread and
    /// connection while the status keeps polling.
    fn rpc(&self, tx: Sender<Command>, tag: String, method: String, params: Value) {
        self.shared.lock().unwrap().set_reply(&tag, Reply::Pending);
        let shared = self.shared.clone();
        let tag2 = tag.clone();
        let spawned = std::thread::Builder::new()
            .name("mellifer-rpc".into())
            .spawn(move || {
                let r = Client::connect_default()
                    .map_err(|e| e.to_string())
                    .and_then(|mut c| {
                        c.call::<Value, Value>(&method, params)
                            .map_err(|e| e.to_string())
                    });
                let reply = match r {
                    Ok(v) => Reply::Ok(v),
                    Err(e) => Reply::Err(e),
                };
                shared.lock().unwrap().set_reply(&tag, reply);
                let _ = tx.send(Command::Refresh);
            });
        if let Err(e) = spawned {
            self.shared
                .lock()
                .unwrap()
                .set_reply(&tag2, Reply::Err(e.to_string()));
        }
    }
}

// ---------------------------------------------------------------- worker

struct Worker {
    shared: Arc<Mutex<Shared>>,
    rx: Receiver<Command>,
    client: Option<Client>,
    selected: Option<String>,
    status: Option<StatusResult>,
    fleet: Option<Fleet>,
    events: Vec<EventView>,
    events_for: Option<i64>,
    checkins: Vec<CheckIn>,
    checkins_for: Option<String>,
    files: Vec<FileRow>,
    files_at: Option<(PathBuf, Instant)>,
    error: Option<String>,
    started_daemon: bool,
}

impl Worker {
    fn new(shared: Arc<Mutex<Shared>>, rx: Receiver<Command>) -> Worker {
        Worker {
            shared,
            rx,
            client: None,
            selected: None,
            status: None,
            fleet: None,
            events: Vec::new(),
            events_for: None,
            checkins: Vec::new(),
            checkins_for: None,
            files: Vec::new(),
            files_at: None,
            error: None,
            started_daemon: false,
        }
    }

    fn run(mut self) {
        loop {
            if let Err(e) = self.refresh() {
                self.client = None;
                self.error = Some(e);
            }
            self.publish();
            match self.rx.recv_timeout(Duration::from_millis(1000)) {
                Ok(cmd) => self.handle(cmd),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            // Drain anything else queued.
            while let Ok(cmd) = self.rx.try_recv() {
                self.handle(cmd);
            }
        }
    }

    fn client(&mut self) -> Result<&mut Client, String> {
        if self.client.is_none() {
            match Client::connect_default() {
                Ok(c) => self.client = Some(c),
                Err(_) if !self.started_daemon => {
                    self.started_daemon = true;
                    start_daemon()?;
                    std::thread::sleep(Duration::from_millis(400));
                    self.client =
                        Some(Client::connect_default().map_err(|e| format!("melliferd: {e}"))?);
                }
                Err(e) => return Err(format!("melliferd is not running ({e})")),
            }
        }
        Ok(self.client.as_mut().unwrap())
    }

    fn call<R: serde::de::DeserializeOwned>(&mut self, m: &str, p: Value) -> Result<R, String> {
        self.client()?.call(m, p).map_err(|e| e.to_string())
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Select(k) => {
                self.selected = Some(k);
                if let Err(e) = self.refresh() {
                    self.error = Some(e);
                }
                self.publish();
            }
            Command::Rpc { .. } => {}
            Command::Refresh => {
                if let Err(e) = self.refresh() {
                    self.error = Some(e);
                }
                self.publish();
            }
            Command::Chat(text) => {
                let Some(crew) = self.selected_crew() else {
                    self.error = Some("Add a crew first: mellifer crew add <name> <repo>".into());
                    return;
                };
                // With a crew selected, plain text is a goal; on a run it is a note.
                let text = if self.selected_run().is_none() && !text.starts_with('/') {
                    format!("/goal {text}")
                } else {
                    text
                };
                let r: Result<Vec<CheckIn>, _> =
                    self.call(method::CHAT_SEND, json!({"crew": crew, "text": text}));
                if let Err(e) = r {
                    self.error = Some(e);
                }
                self.checkins_for = None;
            }
        }
    }

    fn selected_run(&self) -> Option<i64> {
        self.selected.as_deref()?.strip_prefix("run:")?.parse().ok()
    }

    fn selected_crew(&self) -> Option<String> {
        let status = self.status.as_ref()?;
        if let Some(c) = self
            .selected
            .as_deref()
            .and_then(|k| k.strip_prefix("crew:"))
        {
            return Some(c.to_string());
        }
        if let Some(run) = self.selected_run() {
            for cv in &status.crews {
                if cv.goals.iter().flat_map(|g| &g.runs).any(|r| r.id == run) {
                    return Some(cv.crew.name.clone());
                }
            }
        }
        status.crews.first().map(|c| c.crew.name.clone())
    }

    fn refresh(&mut self) -> Result<(), String> {
        let raw: Value = self.call(method::STATUS, json!({}))?;
        let (status, fleet) = parse_status(raw)?;
        self.error = None;
        self.status = Some(status);
        self.fleet = Some(fleet);
        if self.selected.is_none() {
            self.selected = self
                .status
                .as_ref()
                .and_then(|s| s.crews.first())
                .map(|c| format!("crew:{}", c.crew.name));
        }

        if let Some(run) = self.selected_run() {
            if self.events_for != Some(run) {
                self.events.clear();
                self.events_for = Some(run);
            }
            loop {
                let after = self.events.last().map(|e| e.seq).unwrap_or(0);
                let batch: Vec<EventView> = self.call(
                    method::RUN_EVENTS,
                    serde_json::to_value(RunEventsParams {
                        run_id: run,
                        after_seq: after,
                        limit: 500,
                    })
                    .unwrap(),
                )?;
                let n = batch.len();
                self.events.extend(batch);
                if n < 500 {
                    break;
                }
            }
        }

        if let Some(crew) = self.selected_crew() {
            if self.checkins_for.as_deref() != Some(crew.as_str()) {
                self.checkins.clear();
                self.checkins_for = Some(crew.clone());
            }
            let after = self.checkins.last().map(|c| c.id).unwrap_or(0);
            let more: Vec<CheckIn> = self.call(
                method::CHAT_LIST,
                json!({"crew": crew, "after_id": after, "limit": 200}),
            )?;
            self.checkins.extend(more);
        }

        // Files of the selected run's worktree, else the crew's repo.
        let dir = self.files_dir();
        let stale = match (&dir, &self.files_at) {
            (Some(d), Some((p, at))) => p != d || at.elapsed() > Duration::from_secs(5),
            (Some(_), None) => true,
            (None, _) => false,
        };
        if stale && let Some(d) = dir {
            self.files = worktree_files(&d);
            self.files_at = Some((d, Instant::now()));
        } else if self.files_dir().is_none() {
            self.files.clear();
            self.files_at = None;
        }
        Ok(())
    }

    fn files_dir(&self) -> Option<PathBuf> {
        let status = self.status.as_ref()?;
        if let Some(run) = self.selected_run() {
            for cv in &status.crews {
                for r in cv.goals.iter().flat_map(|g| &g.runs) {
                    if r.id == run {
                        return Some(
                            r.worktree
                                .clone()
                                .filter(|p| p.exists())
                                .unwrap_or_else(|| cv.crew.repo.clone()),
                        );
                    }
                }
            }
        }
        let crew = self.selected_crew()?;
        status
            .crews
            .iter()
            .find(|c| c.crew.name == crew)
            .map(|c| c.crew.repo.clone())
    }

    fn publish(&mut self) {
        let model = build_model(
            self.status.as_ref().zip(self.fleet.as_ref()),
            self.selected.as_deref(),
            &self.events,
            &self.checkins,
            self.files.clone(),
            self.files_dir().as_deref(),
            self.error.clone(),
        );
        let mut s = self.shared.lock().unwrap();
        s.model = Model {
            replies: s.replies.clone(),
            ..model
        };
        s.dirty = true;
    }
}

fn start_daemon() -> Result<(), String> {
    let bin = std::env::var_os("MELLIFERD")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("melliferd")))
                .filter(|p| p.exists())
        })
        .unwrap_or_else(|| PathBuf::from("melliferd"));
    Proc::new(bin)
        .args(["run", "--detach"])
        .status()
        .map_err(|e| format!("could not start melliferd: {e}"))
        .and_then(|s| {
            s.success()
                .then_some(())
                .ok_or_else(|| "melliferd failed to start".to_string())
        })
}

// ---------------------------------------------------------------- model building

fn run_dot(s: RunStatus) -> Dot {
    match s {
        RunStatus::Queued => Dot::Paused,
        RunStatus::Running => Dot::Working,
        RunStatus::Stopped => Dot::Needs,
        RunStatus::Failed => Dot::Red,
        RunStatus::Succeeded => Dot::Done,
    }
}

fn run_name(r: &mellifer_core::Run) -> String {
    match r.kind {
        RunKind::Lead => format!("lead-{}", r.goal_id.unwrap_or(r.id)),
        RunKind::Worker => mellifer_core::slug(&r.title, 28),
    }
}

/// Goals shown per crew in the sidebar (newest first).
const GOALS_SHOWN: usize = 4;

/// Read `status`: a [`StatusInfo`] (or a plain [`StatusResult`] from an
/// older daemon), plus the rented-box fields a newer daemon adds to each box.
pub fn parse_status(raw: Value) -> Result<(StatusResult, Fleet), String> {
    let extras: Vec<(Option<i64>, Option<String>)> = raw["boxes"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|b| {
                    (
                        b["hetzner_id"].as_i64(),
                        b["provision"].as_str().map(str::to_string),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let info: StatusInfo =
        serde_json::from_value(raw).map_err(|e| format!("bad status from melliferd: {e}"))?;
    let boxes = info
        .boxes
        .into_iter()
        .enumerate()
        .map(|(i, view)| {
            let (hetzner_id, provision) = extras.get(i).cloned().unwrap_or_default();
            FleetBox {
                view,
                hetzner_id,
                provision,
            }
        })
        .collect();
    Ok((
        info.status,
        Fleet {
            boxes,
            run_boxes: info.run_boxes,
            crew_boxes: info.crew_boxes,
        },
    ))
}

/// `N boxes online`: this Mac plus every healthy box.
pub fn online_text(fleet: &Fleet) -> String {
    let n = 1 + fleet
        .boxes
        .iter()
        .filter(|b| b.view.health == BoxHealth::Ok && !b.installing())
        .count();
    if n == 1 {
        "1 box online".into()
    } else {
        format!("{n} boxes online")
    }
}

pub fn build_model(
    status: Option<(&StatusResult, &Fleet)>,
    selected: Option<&str>,
    events: &[EventView],
    checkins: &[CheckIn],
    files: Vec<FileRow>,
    files_dir: Option<&Path>,
    error: Option<String>,
) -> Model {
    let Some((st, fleet_ref)) = status else {
        return Model {
            org: "Mellifer".into(),
            offline: Some(error.unwrap_or_else(|| "Connecting to melliferd…".into())),
            status: StatusBar {
                online: "0 boxes online".into(),
                right: "melliferd offline".into(),
                ..StatusBar::default()
            },
            ..Model::default()
        };
    };

    let rb = &fleet_ref.run_boxes;

    // This Mac first: every crew (the lead always runs here), with the runs
    // that are not on a box.
    let projects = st
        .crews
        .iter()
        .map(|cv| project_row(cv, true, |id| !rb.contains_key(&id)))
        .collect();
    let mut boxes = vec![BoxRow {
        name: st.hostname.clone(),
        meta: "this Mac".into(),
        down: false,
        projects,
    }];
    // Then each box, with the crews that have runs on it.
    for b in &fleet_ref.boxes {
        let name = &b.view.name;
        let projects = st
            .crews
            .iter()
            .map(|cv| project_row(cv, false, |id| rb.get(&id) == Some(name)))
            .filter(|p| !p.sessions.is_empty())
            .collect();
        boxes.push(BoxRow {
            name: name.clone(),
            meta: b.meta(),
            down: b.view.health != BoxHealth::Ok || b.installing(),
            projects,
        });
    }

    let session = session_view(st, fleet_ref, selected, events, checkins);
    let forwards: usize = fleet_ref.boxes.iter().map(|b| b.view.forwards.len()).sum();
    let mut right = format!("melliferd {} · {}", st.version, st.hostname);
    for b in &fleet_ref.boxes {
        right.push_str(&format!(" · {} {}", b.view.name, b.meta()));
    }
    if st.keeping_awake {
        right.push_str(" · keeping awake");
    }
    let files_root = files_dir
        .and_then(|d| d.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    Model {
        demo: false,
        live: Some(std::sync::Arc::new(st.clone())),
        fleet: Some(std::sync::Arc::new(fleet_ref.clone())),
        replies: BTreeMap::new(),
        checkins: checkins.to_vec(),
        org: "Mellifer".into(),
        need_count: st.needs_you as usize,
        review_badge: None,
        boxes,
        selected: selected.map(str::to_string),
        session,
        files,
        files_root,
        status: StatusBar {
            online: online_text(fleet_ref),
            working: st.running as usize,
            need: st.needs_you as usize,
            ports: (forwards > 0).then_some(forwards),
            today: format!("{} today", usd(st.today_usd)),
            right,
        },
        offline: error.or_else(|| {
            st.crews
                .is_empty()
                .then(|| "No crews yet. Add one: mellifer crew add <name> <repo>".into())
        }),
    }
}

/// A crew in the sidebar with the runs `keep` accepts. `count` shows the
/// number of open goals (only under this Mac, so it isn't repeated).
fn project_row(cv: &CrewView, count: bool, keep: impl Fn(i64) -> bool) -> ProjectRow {
    let mut goals: Vec<_> = cv.goals.iter().collect();
    goals.sort_by_key(|g| std::cmp::Reverse(g.goal.id));
    let mut sessions = Vec::new();
    for g in goals.into_iter().take(GOALS_SHOWN) {
        let mut runs: Vec<_> = g.runs.iter().filter(|r| keep(r.id)).collect();
        runs.sort_by_key(|r| r.id);
        for r in runs {
            sessions.push(SessionRow {
                key: format!("run:{}", r.id),
                name: run_name(r),
                dot: run_dot(r.status),
                state: r.status.label().to_string(),
                chip: r.kind == RunKind::Lead,
            });
        }
    }
    let open = cv
        .goals
        .iter()
        .filter(|g| {
            !matches!(
                g.goal.status,
                mellifer_core::GoalStatus::Done | mellifer_core::GoalStatus::Failed
            )
        })
        .count();
    ProjectRow {
        key: Some(format!("crew:{}", cv.crew.name)),
        name: cv.crew.name.clone(),
        count: (count && open > 0).then_some(open),
        sessions,
    }
}

fn session_view(
    st: &StatusResult,
    fleet: &Fleet,
    selected: Option<&str>,
    events: &[EventView],
    checkins: &[CheckIn],
) -> Option<SessionView> {
    let sel = selected?;
    if let Some(name) = sel.strip_prefix("crew:") {
        let cv = st.crews.iter().find(|c| c.crew.name == name)?;
        // The crew chat's checkpoints are its goals, oldest first.
        let mut goals: Vec<_> = cv.goals.iter().collect();
        goals.sort_by_key(|g| g.goal.id);
        let turns: Vec<Turn> = goals
            .iter()
            .map(|g| Turn {
                kind: format!("#{}", g.goal.id),
                target: g.goal.text.lines().next().unwrap_or("").to_string(),
                meta: g.goal.status.as_str().to_string(),
                tone: match g.goal.status {
                    mellifer_core::GoalStatus::Failed => Tone::Bad,
                    mellifer_core::GoalStatus::Paused => Tone::Warn,
                    _ => Tone::Ok,
                },
                said: None,
                diff: Vec::new(),
            })
            .collect();
        let feed = checkins
            .iter()
            .map(|c| match c.author {
                mellifer_core::Author::You => FeedItem::User(c.text.clone()),
                mellifer_core::Author::Lead => FeedItem::Prose(c.text.clone()),
                mellifer_core::Author::Crew => FeedItem::System(c.text.clone()),
            })
            .collect();
        return Some(SessionView {
            title: cv.crew.name.clone(),
            dot: None,
            subtitle: format!("{} / {} · crew chat", st.hostname, cv.crew.repo.display()),
            feed,
            decision: None,
            model_label: format!(
                "Claude · {}",
                cv.crew.model.clone().unwrap_or_else(|| "default".into())
            ),
            worktree: format!("repo · {}", cv.crew.repo.display()),
            history: turns.len(),
            pr_url: None,
            cwd: Some(cv.crew.repo.clone()),
            repo: Some(cv.crew.repo.clone()),
            host: st.hostname.clone(),
            asked: String::new(),
            turns,
            ports: Vec::new(),
            remote: None,
        });
    }
    let id: i64 = sel.strip_prefix("run:")?.parse().ok()?;
    for cv in &st.crews {
        for g in &cv.goals {
            let Some(r) = g.runs.iter().find(|r| r.id == id) else {
                continue;
            };
            let mut feed = vec![FeedItem::User(match r.kind {
                RunKind::Lead => g.goal.text.clone(),
                RunKind::Worker => r.title.clone(),
            })];
            let mut items = feed_from_events(events);
            if let Some(wt) = &r.worktree {
                let prefix = format!("{}/", wt.display());
                for it in &mut items {
                    if let FeedItem::Tool { target, .. } = it {
                        *target = target.replace(&prefix, "");
                    }
                }
            }
            feed.extend(items);
            if let Some(e) = &r.error {
                feed.push(FeedItem::System(e.clone()));
            }
            let turns = turns_from_feed(&feed);
            let asked = match r.kind {
                RunKind::Lead => g.goal.text.clone(),
                RunKind::Worker => r.title.clone(),
            };
            let remote = remote_shell(fleet, r, &cv.crew);
            let host = remote
                .as_ref()
                .map(|x| x.box_name.clone())
                .unwrap_or_else(|| st.hostname.clone());
            return Some(SessionView {
                title: run_name(r),
                dot: Some(run_dot(r.status)),
                subtitle: format!(
                    "{} / {} · goal #{} · {}",
                    host,
                    cv.crew.name,
                    g.goal.id,
                    usd(r.cost_usd)
                ),
                feed,
                decision: None,
                model_label: format!(
                    "Claude · {} · {}",
                    cv.crew.model.clone().unwrap_or_else(|| "default".into()),
                    match r.kind {
                        RunKind::Lead => "lead",
                        RunKind::Worker => "worker",
                    }
                ),
                worktree: match &r.branch {
                    Some(b) => format!("worktree · {b}"),
                    None => format!("repo · {}", cv.crew.repo.display()),
                },
                history: turns.len(),
                pr_url: g.goal.pr_url.clone(),
                cwd: Some(
                    r.worktree
                        .clone()
                        .filter(|p| p.exists())
                        .unwrap_or_else(|| cv.crew.repo.clone()),
                ),
                repo: Some(cv.crew.repo.clone()),
                host,
                asked,
                turns,
                ports: Vec::new(),
                remote,
            });
        }
    }
    None
}

/// Where the Terminal tab opens a shell for run `r`, when it runs on a box:
/// the box's destination and the run's worktree there (relative to home).
pub fn remote_shell(
    fleet: &Fleet,
    r: &mellifer_core::Run,
    crew: &mellifer_core::Crew,
) -> Option<RemoteShell> {
    let name = fleet.run_boxes.get(&r.id)?;
    let destination = fleet
        .find(name)
        .map(|b| b.view.destination.clone())
        .unwrap_or_default();
    Some(RemoteShell {
        box_name: name.clone(),
        destination,
        dir: r
            .branch
            .as_deref()
            .map(|b| mellifer_core::remote::remote_worktree(crew.id, &crew.name, b)),
    })
}

/// Turn stored stream-json events into feed items. Tool calls get their
/// result summary from the matching `tool_result`.
pub fn feed_from_events(events: &[EventView]) -> Vec<FeedItem> {
    let mut out = Vec::new();
    let mut pending: BTreeMap<String, usize> = BTreeMap::new();
    for ev in events {
        let e = &ev.event;
        match e["type"].as_str() {
            Some("assistant") => {
                for b in e
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    match b["type"].as_str() {
                        Some("text") => {
                            let t = b["text"].as_str().unwrap_or("").trim();
                            if !t.is_empty() {
                                out.push(FeedItem::Prose(t.to_string()));
                            }
                        }
                        Some("tool_use") => {
                            let input = &b["input"];
                            let target = input["command"]
                                .as_str()
                                .or(input["file_path"].as_str())
                                .or(input["pattern"].as_str())
                                .or(input["path"].as_str())
                                .unwrap_or("");
                            // Keep the whole first line: the view clips it, and the
                            // worktree prefix is stripped later.
                            let target = target.lines().next().unwrap_or("").to_string();
                            if let Some(id) = b["id"].as_str() {
                                pending.insert(id.to_string(), out.len());
                            }
                            out.push(FeedItem::Tool {
                                ok: true,
                                name: b["name"].as_str().unwrap_or("?").to_string(),
                                target,
                                meta: String::new(),
                            });
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for b in e
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if b["type"].as_str() != Some("tool_result") {
                        continue;
                    }
                    let Some(ix) = b["tool_use_id"].as_str().and_then(|id| pending.remove(id))
                    else {
                        continue;
                    };
                    let err = b["is_error"].as_bool() == Some(true);
                    let text = tool_result_text(&b["content"]);
                    if let FeedItem::Tool { ok, meta, .. } = &mut out[ix] {
                        *ok = !err;
                        *meta = if err {
                            "denied or failed".into()
                        } else {
                            match text.lines().count() {
                                0 => "done".into(),
                                1 => "1 line".into(),
                                n => format!("{n} lines"),
                            }
                        };
                    }
                }
            }
            Some("result") => {
                let ok = e["is_error"].as_bool() != Some(true);
                out.push(FeedItem::System(format!(
                    "{} · {} turns · {}",
                    if ok {
                        "finished".to_string()
                    } else {
                        e["terminal_reason"]
                            .as_str()
                            .unwrap_or("stopped")
                            .to_string()
                    },
                    e["num_turns"].as_u64().unwrap_or(0),
                    usd(e["total_cost_usd"].as_f64().unwrap_or(0.0))
                )));
            }
            _ => {}
        }
    }
    out
}

fn tool_result_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------- files

/// A compact tree of `dir`: top-level entries, with directories that hold
/// changed files opened down to those files.
pub fn worktree_files(dir: &Path) -> Vec<FileRow> {
    let git = |args: &[&str]| -> String {
        Proc::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let tracked: Vec<String> = git(&["ls-files"]).lines().map(str::to_string).collect();
    let mut changed: BTreeMap<String, char> = BTreeMap::new();
    for line in git(&["status", "--porcelain", "--untracked-files=all"]).lines() {
        if line.len() < 4 {
            continue;
        }
        let code = &line[..2];
        let path = line[3..].rsplit(" -> ").next().unwrap_or("").to_string();
        let mark = if code.contains('?') || code.contains('A') {
            'A'
        } else if code.contains('D') {
            'D'
        } else {
            'M'
        };
        changed.insert(path, mark);
    }
    tree_rows(&tracked, &changed)
}

pub fn tree_rows(tracked: &[String], changed: &BTreeMap<String, char>) -> Vec<FileRow> {
    let mut all: BTreeSet<&str> = tracked.iter().map(String::as_str).collect();
    all.extend(changed.keys().map(String::as_str));
    let mut rows = Vec::new();
    walk("", 0, &all, changed, &mut rows);
    rows.truncate(400);
    rows
}

fn walk(
    prefix: &str,
    depth: usize,
    all: &BTreeSet<&str>,
    changed: &BTreeMap<String, char>,
    rows: &mut Vec<FileRow>,
) {
    let mut dirs: BTreeSet<&str> = BTreeSet::new();
    let mut files: Vec<&str> = Vec::new();
    for p in all.iter().filter(|p| p.starts_with(prefix)) {
        let rest = &p[prefix.len()..];
        match rest.split_once('/') {
            Some((d, _)) => {
                dirs.insert(d);
            }
            None => files.push(rest),
        }
    }
    for d in dirs {
        let sub = format!("{prefix}{d}/");
        let open = changed.keys().any(|c| c.starts_with(&sub));
        rows.push(FileRow {
            indent: 8. + 14. * depth as f32,
            name: d.to_string(),
            kind: FileKind::Dir { open },
            marker: None,
        });
        if open {
            walk(&sub, depth + 1, all, changed, rows);
        }
    }
    for f in files {
        let full = format!("{prefix}{f}");
        rows.push(FileRow {
            indent: 20. + 14. * depth as f32,
            name: f.to_string(),
            kind: FileKind::File,
            marker: changed.get(&full).copied(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<EventView> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/claude")
            .join(name);
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .enumerate()
            .filter_map(|(i, l)| {
                Some(EventView {
                    seq: i as i64 + 1,
                    at: 0,
                    event: serde_json::from_str(l).ok()?,
                })
            })
            .collect()
    }

    #[test]
    fn fixture_feed_has_tools_prose_and_result() {
        let feed = feed_from_events(&fixture("fix-bug.jsonl"));
        assert!(
            feed.iter()
                .any(|f| matches!(f, FeedItem::Tool { meta, .. } if !meta.is_empty()))
        );
        assert!(matches!(feed.last(), Some(FeedItem::System(s)) if s.starts_with("finished")));
    }

    #[test]
    fn denied_tool_is_marked() {
        let feed = feed_from_events(&fixture("denied.jsonl"));
        assert!(
            feed.iter()
                .any(|f| matches!(f, FeedItem::Tool { ok: false, .. }))
        );
    }

    #[test]
    fn tree_opens_changed_dirs() {
        let tracked: Vec<String> = ["README.md", "src/a.rs", "src/b/c.rs", "docs/x.md"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let changed: BTreeMap<String, char> = [("src/b/c.rs".to_string(), 'M')].into();
        let rows = tree_rows(&tracked, &changed);
        let names: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.indent)).collect();
        assert_eq!(
            names,
            vec![
                ("docs", 8.),
                ("src", 8.),
                ("b", 22.),
                ("c.rs", 48.),
                ("a.rs", 34.),
                ("README.md", 20.)
            ]
        );
        assert_eq!(rows[3].marker, Some('M'));
        assert_eq!(rows[1].kind, FileKind::Dir { open: true });
        assert_eq!(rows[0].kind, FileKind::Dir { open: false });
    }

    fn status_json() -> Value {
        let run = |id: i64, status: &str| {
            json!({
                "id": id, "crew_id": 1, "goal_id": 1, "kind": "worker", "agent": "claude",
                "title": format!("job {id}"), "prompt": "p", "status": status,
                "session_id": null, "worktree": null, "branch": format!("mellifer/{id}-job"),
                "cost_usd": 0.1, "result_text": null, "denials": null, "error": null,
                "attempt": 1, "created_at": 0, "started_at": null, "finished_at": null
            })
        };
        json!({
            "version": "0.1.0", "pid": 7, "hostname": "mac",
            "running": 2, "queued": 0, "needs_you": 0, "today_usd": 0.2, "keeping_awake": false,
            "crews": [{
                "crew": {
                    "id": 1, "name": "stats", "repo": "/tmp/stats", "test_cmd": null,
                    "checkin_minutes": 240, "max_parallel": 2, "default_budget_usd": 5.0,
                    "model": null, "created_at": 0
                },
                "goals": [{
                    "goal": {
                        "id": 1, "crew_id": 1, "text": "g", "done_when": null, "budget_usd": 5.0,
                        "spent_usd": 0.2, "status": "running", "plan_summary": null,
                        "branch": null, "pr_url": null, "note": null,
                        "created_at": 0, "updated_at": 0
                    },
                    "runs": [run(1, "running"), run(2, "running")]
                }]
            }],
            "boxes": [
                {
                    "name": "gpu-box", "destination": "me@gpu", "added_at": 0, "health": "ok",
                    "latency_ms": 41,
                    "check": {"at": 0, "reachable": true, "latency_ms": 41,
                              "git": "git version 2.43.0", "claude": "2.1.353 (Claude Code)",
                              "codex": null, "error": null},
                    "running": 1,
                    "forwards": [{"box": "gpu-box", "remote_port": 3000, "local_port": 3000}]
                },
                {
                    "name": "cloud", "destination": "root@1.2.3.4", "added_at": 0,
                    "health": "unknown", "hetzner_id": 99, "provision": "installing"
                },
                {
                    "name": "old", "destination": "old", "added_at": 0, "health": "failing",
                    "check": {"at": 0, "reachable": false, "latency_ms": null, "git": null,
                              "claude": null, "codex": null, "error": "timed out"}
                }
            ],
            "run_boxes": {"2": "gpu-box"},
            "crew_boxes": {"1": {"boxes": ["gpu-box"], "run_mode": "overflow"}}
        })
    }

    #[test]
    fn parses_status_info_with_rented_fields() {
        let (st, fleet) = parse_status(status_json()).unwrap();
        assert_eq!(st.hostname, "mac");
        assert_eq!(fleet.boxes.len(), 3);
        assert_eq!(fleet.boxes[0].hetzner_id, None);
        assert_eq!(fleet.boxes[1].hetzner_id, Some(99));
        assert!(fleet.boxes[1].installing() && fleet.boxes[1].rented());
        assert_eq!(fleet.boxes[0].meta(), "41 ms");
        assert_eq!(fleet.boxes[1].meta(), "installing");
        assert_eq!(fleet.boxes[2].meta(), "unreachable");
        assert_eq!(fleet.run_boxes.get(&2).map(String::as_str), Some("gpu-box"));
        assert_eq!(fleet.crew_boxes[&1].boxes, vec!["gpu-box".to_string()]);
        assert_eq!(online_text(&fleet), "2 boxes online");
    }

    #[test]
    fn plain_status_from_an_older_daemon_still_parses() {
        let mut v = status_json();
        let o = v.as_object_mut().unwrap();
        o.remove("boxes");
        o.remove("run_boxes");
        o.remove("crew_boxes");
        let (_, fleet) = parse_status(v).unwrap();
        assert!(fleet.boxes.is_empty());
        assert_eq!(online_text(&fleet), "1 box online");
    }

    #[test]
    fn sidebar_puts_runs_under_their_box() {
        let (st, fleet) = parse_status(status_json()).unwrap();
        let m = build_model(
            Some((&st, &fleet)),
            Some("run:2"),
            &[],
            &[],
            vec![],
            None,
            None,
        );
        let names: Vec<_> = m.boxes.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["mac", "gpu-box", "cloud", "old"]);
        let keys = |i: usize| -> Vec<String> {
            m.boxes[i]
                .projects
                .iter()
                .flat_map(|p| p.sessions.iter().map(|s| s.key.clone()))
                .collect()
        };
        assert_eq!(keys(0), vec!["run:1"]);
        assert_eq!(keys(1), vec!["run:2"]);
        assert!(m.boxes[2].projects.is_empty() && m.boxes[2].down);
        assert_eq!(m.boxes[1].meta, "41 ms");
        assert!(!m.boxes[1].down);
        assert_eq!(m.status.online, "2 boxes online");
        assert_eq!(m.status.ports, Some(1));
        assert_eq!(
            m.status.right,
            "melliferd 0.1.0 · mac · gpu-box 41 ms · cloud installing · old unreachable"
        );
        // The selected run is on gpu-box: its terminal is an ssh shell there.
        let s = m.session.unwrap();
        assert_eq!(s.host, "gpu-box");
        let r = s.remote.unwrap();
        assert_eq!(r.destination, "me@gpu");
        assert_eq!(
            r.dir.as_deref(),
            Some(".mellifer/worktrees/1-stats/mellifer-2-job")
        );
    }

    #[test]
    fn offline_model() {
        let m = build_model(None, None, &[], &[], vec![], None, Some("down".into()));
        assert_eq!(m.offline.as_deref(), Some("down"));
        assert!(m.boxes.is_empty());
    }
}
