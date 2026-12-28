//! What the window shows, independent of GPUI. `Model::demo()` is the
//! prototype's default screen; `live.rs` builds the same shape from the daemon.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::SharedString;
use mellifer_core::{GoalStatus, Run, RunStatus};
use mellifer_protocol::{CrewView, GoalView};
use mellifer_ui::Dot;

/// Selection key of the computer the app runs on. Boxes are `box:<name>`,
/// crews `crew:<name>`, runs `run:<id>`.
pub const HOST_KEY: &str = "host:";

#[derive(Debug, Clone, Default)]
pub struct Model {
    pub org: String,
    pub need_count: usize,
    pub review_badge: Option<usize>,
    pub boxes: Vec<BoxRow>,
    pub selected: Option<String>,
    pub session: Option<SessionView>,
    pub files: Vec<FileRow>,
    pub files_root: String,
    /// Live: the paths behind `files` and what changed, for the inspector.
    pub tree: Option<std::sync::Arc<Tree>>,
    pub status: StatusBar,
    /// Set when the daemon could not be reached.
    pub offline: Option<String>,
    /// Live: why the last talk with the daemon failed; cleared when it answers.
    pub trouble: Option<String>,
    /// Live: the agent each crew's workers run on, by crew name.
    pub crew_agents: std::collections::BTreeMap<String, mellifer_core::Agent>,
    /// Running with `--demo`: pages show the prototype's data.
    pub demo: bool,
    /// The daemon's latest `status`, for the pages that show live data.
    pub live: Option<std::sync::Arc<mellifer_protocol::StatusResult>>,
    /// Recent check-ins across all crews, newest last.
    pub checkins: Vec<mellifer_core::CheckIn>,
    /// The daemon's boxes and where runs are placed (live mode).
    pub fleet: Option<std::sync::Arc<Fleet>>,
    /// Answers to the box commands the pages sent, by tag (live mode).
    pub replies: std::collections::BTreeMap<String, Reply>,
    /// Live: another number when more changed than the words of the answer
    /// being written.
    pub news: u64,
}

/// Boxes as `status` reports them.
#[derive(Debug, Clone, Default)]
pub struct Fleet {
    pub boxes: Vec<FleetBox>,
    /// Run id → the box it runs (or ran) on. Runs not listed are on this Mac.
    pub run_boxes: std::collections::BTreeMap<mellifer_core::Id, String>,
    /// Crew id → its boxes and run mode.
    pub crew_boxes: std::collections::BTreeMap<mellifer_core::Id, mellifer_protocol::CrewBoxes>,
    /// Folders and the chats and terminals in them.
    pub projects: Vec<mellifer_protocol::ProjectView>,
    /// Prompts, project settings, pairs of chats and schedules.
    pub library: mellifer_protocol::library::Library,
    /// How chats ended that the user hasn't looked at since.
    pub unread: Vec<mellifer_protocol::ChatEnd>,
    /// What the chats and runs at work do right now.
    pub chats_now: std::collections::BTreeMap<mellifer_core::Id, mellifer_protocol::Now>,
    pub runs_now: std::collections::BTreeMap<mellifer_core::Id, mellifer_protocol::Now>,
    /// What agents want a yes or no to, the oldest first.
    pub questions: Vec<mellifer_protocol::agents::Question>,
    /// Bringing in the agents' own chats.
    pub history: mellifer_protocol::start::History,
    /// Boxes on which another Mellifer of the user's goes on.
    pub homes: Vec<mellifer_protocol::homes::HomeView>,
    /// This window shows the one on this box (home.rs).
    pub home: Option<String>,
}

impl Fleet {
    pub fn find(&self, name: &str) -> Option<&FleetBox> {
        self.boxes.iter().find(|b| b.view.name == name)
    }

    /// Chat `id` waits for a yes or no.
    pub fn asks(&self, id: mellifer_core::Id) -> bool {
        self.questions.iter().any(|q| q.session == id)
    }

    /// How chat `s` is doing.
    pub fn dot(&self, s: &mellifer_core::Session) -> Dot {
        match self.asks(s.id) {
            true => Dot::Needs,
            false => crate::live::chat_dot(s.state),
        }
    }
}

/// One box, with the fields a newer daemon adds for rented boxes (read from
/// the raw JSON so this app also works against a daemon without them).
#[derive(Debug, Clone)]
pub struct FleetBox {
    pub view: mellifer_protocol::BoxView,
    /// The Hetzner server id when Mellifer rented this box.
    pub hetzner_id: Option<i64>,
    /// `renting`, `installing`, `ready` or `failed` for a rented box.
    pub provision: Option<String>,
}

impl FleetBox {
    /// Still being rented or set up.
    pub fn installing(&self) -> bool {
        matches!(self.provision.as_deref(), Some("renting" | "installing"))
    }

    /// Chats and terminals work there. A crew may still want more of it.
    pub fn usable(&self) -> bool {
        let agent = |c: &mellifer_core::BoxCheck| {
            c.claude.is_some() || c.claude_found.is_some() || c.codex.is_some()
        };
        !self.installing()
            && (self.view.health == mellifer_protocol::BoxHealth::Ok
                || self
                    .view
                    .check
                    .as_ref()
                    .is_some_and(|c| c.reachable && agent(c)))
    }

    pub fn rented(&self) -> bool {
        self.hetzner_id.is_some() || self.provision.is_some()
    }

    /// Sidebar text: latency, or why there is none.
    pub fn meta(&self) -> String {
        use mellifer_protocol::BoxHealth;
        if self.installing() {
            return "installing".into();
        }
        if self.provision.as_deref() == Some("failed") {
            return "setup failed".into();
        }
        match (self.view.health, self.view.latency_ms) {
            (BoxHealth::Unknown, _) => "unchecked".into(),
            (_, _) if self.view.check.as_ref().is_some_and(|c| !c.reachable) => {
                "unreachable".into()
            }
            (BoxHealth::Failing, _) if !self.usable() => "not ready".into(),
            (_, Some(ms)) => format!("{ms} ms"),
            (_, None) => "ready".into(),
        }
    }
}

/// The state of one command a page sent to the daemon.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Pending,
    Ok(serde_json::Value),
    Err(String),
}

#[derive(Debug, Clone)]
pub struct BoxRow {
    /// Selection key (live mode).
    pub key: Option<String>,
    pub name: String,
    pub meta: String,
    /// Unreachable or failing: the sidebar square is dimmed.
    pub down: bool,
    pub projects: Vec<ProjectRow>,
}

#[derive(Debug, Clone)]
pub struct ProjectRow {
    /// Selection key: the project, or the crew chat (live mode).
    pub key: Option<String>,
    /// Set for a project, not for a crew.
    pub id: Option<mellifer_core::Id>,
    pub name: String,
    pub count: Option<usize>,
    pub sessions: Vec<SessionRow>,
}

#[derive(Debug, Clone)]
pub struct SessionRow {
    /// Stable key used for selection (a run id in live mode).
    pub key: String,
    pub name: String,
    pub dot: Dot,
    pub state: String,
    /// Shows the small agent chip after the name.
    pub chip: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SessionView {
    pub title: String,
    pub dot: Option<Dot>,
    pub subtitle: String,
    /// Project and cost of a chat, shown instead of `subtitle`.
    pub place: String,
    pub feed: Arc<Vec<FeedItem>>,
    /// The event each entry of a chat's feed comes from.
    pub seqs: Arc<Vec<i64>>,
    pub decision: Option<Decision>,
    pub model_label: String,
    pub worktree: String,
    pub history: usize,
    pub pr_url: Option<String>,
    /// Where the Terminal tab's shell starts: the run's worktree, else the
    /// crew's repo. `None` in demo mode.
    pub cwd: Option<std::path::PathBuf>,
    /// The crew's repository: `cwd` is this repo or one of its worktrees.
    pub repo: Option<std::path::PathBuf>,
    /// The machine the session runs on (prompt, browser bar).
    pub host: String,
    /// What the session was asked to do (first line of the terminal demo).
    pub asked: String,
    /// Checkpoints for the History tab, oldest first.
    pub turns: Arc<Vec<Turn>>,
    /// Dev servers the prototype shows for this session (demo only; live
    /// mode scans the worktree's listening ports).
    pub ports: Vec<(u16, String)>,
    /// Set when the run is on a box: the Terminal tab opens an ssh shell
    /// there instead of a local one.
    pub remote: Option<RemoteShell>,
    /// Messages that wait for the answer being written.
    pub waiting: Vec<mellifer_protocol::Waiting>,
    /// The usage limit is used up: when the chat goes on by itself.
    pub resumes_at: Option<i64>,
    /// What the agent left running after an answer, as commands.
    pub left: Vec<String>,
    /// When the agent was last given something to do (unix seconds).
    pub since: Option<i64>,
    /// What a chat's agent does right now, read with its feed.
    pub now: Option<mellifer_protocol::Now>,
    /// What a terminal runs instead of the shell: a program and its arguments.
    pub run: Vec<String>,
    /// `PORT` for its terminals: that of the copy it works in.
    pub port: Option<u16>,
}

/// Where a run on a box lives, for the Terminal tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteShell {
    pub box_name: String,
    /// The box's ssh destination.
    pub destination: String,
    /// The run's worktree, relative to the box user's home.
    pub dir: Option<String>,
}

/// How a turn went: the colour of its dot and meta text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Ok,
    Warn,
    Bad,
}

/// One checkpoint in the History tab (the prototype's `turns` rows).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Turn {
    pub kind: String,
    pub target: String,
    pub meta: String,
    pub tone: Tone,
    /// What the agent said at this turn; `code` in backticks.
    pub said: Option<String>,
    /// Diff lines: (`'c'` context, `'m'` removed, `'p'` added; line number; text).
    pub diff: Vec<(char, String, String)>,
}

/// Build the History tab's turns from a session feed: every tool call is a
/// checkpoint, and agent prose is attached to the turn before it.
pub fn turns_from_feed(feed: &[FeedItem]) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    let mut lead: Option<String> = None;
    for item in feed {
        match item {
            FeedItem::Tool {
                state,
                name,
                target,
                meta,
            } => {
                out.push(Turn {
                    kind: name.to_string(),
                    target: target.to_string(),
                    meta: meta.to_string(),
                    tone: match state {
                        ToolState::Failed => Tone::Bad,
                        _ => Tone::Ok,
                    },
                    said: lead.take(),
                    diff: Vec::new(),
                });
            }
            FeedItem::Prose(t) => {
                let slot = match out.last_mut() {
                    Some(last) => &mut last.said,
                    None => &mut lead,
                };
                match slot {
                    Some(s) => {
                        s.push('\n');
                        s.push_str(t);
                    }
                    None => *slot = Some(t.to_string()),
                }
            }
            FeedItem::User(_) | FeedItem::Files(_) | FeedItem::System(_) | FeedItem::End { .. } => {
            }
        }
    }
    out
}

fn turn(kind: &str, target: &str, meta: &str, tone: Tone, said: Option<&str>) -> Turn {
    Turn {
        kind: kind.into(),
        target: target.into(),
        meta: meta.into(),
        tone,
        said: said.map(str::to_string),
        diff: Vec::new(),
    }
}

/// How far a tool call got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    /// Called, and no result yet.
    Running,
    Ok,
    Failed,
    /// The turn ended before a result came.
    Stopped,
}

/// Its texts are shared: the whole feed is copied for each piece of an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum FeedItem {
    User(SharedString),
    /// Paths of the images and files sent with the message after it.
    Files(Vec<String>),
    Tool {
        state: ToolState,
        name: SharedString,
        target: SharedString,
        meta: SharedString,
    },
    /// Agent prose; text between backticks renders as a code chip.
    Prose(SharedString),
    System(SharedString),
    /// The end of an answer: what it cost, or why it ended early.
    End {
        text: SharedString,
        /// The user stopped it.
        stopped: bool,
        /// The agent's own word for the reason, when `text` doesn't have it.
        code: Option<SharedString>,
    },
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub pill: String,
    pub waiting: String,
    pub title: String,
    pub why: String,
    pub facts: Vec<(String, String)>,
    pub approve: (String, String),
    pub deny: (String, String),
    pub always: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileRow {
    pub indent: f32,
    /// Path from the root of the tree, `/`-separated (live mode).
    pub path: String,
    pub name: String,
    pub kind: FileKind,
    /// Git marker shown at the right (M, A, D).
    pub marker: Option<char>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Dir { open: bool },
    File,
    Ignored,
}

/// Where the inspector's files come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesSrc {
    /// A folder: the crew's repository or one of its worktrees.
    Dir { repo: PathBuf, dir: PathBuf },
    /// A branch whose worktree is not here (it is gone, or on a box).
    Branch { repo: PathBuf, branch: String },
    /// The folder of a project on a box, which only the daemon can reach.
    Box {
        project: mellifer_core::Id,
        name: String,
        dir: String,
    },
}

/// Every path of a session's worktree, and what changed in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Tree {
    pub src: FilesSrc,
    /// The commit the changes are measured against, when there is one.
    pub base: Option<String>,
    /// Sorted, `/`-separated.
    pub paths: Vec<String>,
    /// Sorted by path.
    pub changed: Vec<Change>,
    /// Why there is nothing to show.
    pub note: Option<String>,
}

/// One changed file against [`Tree::base`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    /// `M`, `A` or `D`.
    pub mark: char,
    /// Lines added and removed; `None` for binary and untracked files.
    pub lines: Option<(u32, u32)>,
    pub untracked: bool,
}

/// Most rows the file tree draws.
pub const MAX_ROWS: usize = 400;

/// The file tree with the folders in `open` toggled. A folder starts open
/// when something in it changed.
pub fn tree_rows(tree: &Tree, open: &HashMap<String, bool>) -> Vec<FileRow> {
    let mut rows = Vec::new();
    walk("", 0, &tree.paths, &tree.changed, open, &mut rows);
    rows.truncate(MAX_ROWS);
    rows
}

/// The entries of the sorted `v` whose path starts with `prefix`.
fn under<'a, T>(v: &'a [T], prefix: &str, path: impl Fn(&T) -> &str) -> &'a [T] {
    let a = v.partition_point(|x| path(x) < prefix);
    let n = v[a..].partition_point(|x| path(x).starts_with(prefix));
    &v[a..a + n]
}

fn walk(
    prefix: &str,
    depth: usize,
    paths: &[String],
    changed: &[Change],
    toggled: &HashMap<String, bool>,
    rows: &mut Vec<FileRow>,
) {
    let mut dirs: std::collections::BTreeSet<&str> = Default::default();
    let mut files: Vec<&str> = Vec::new();
    for p in under(paths, prefix, |p| p.as_str()) {
        let rest = &p[prefix.len()..];
        match rest.split_once('/') {
            Some((d, _)) => {
                dirs.insert(d);
            }
            None => files.push(rest),
        }
    }
    for d in dirs {
        if rows.len() > MAX_ROWS {
            return;
        }
        let sub = format!("{prefix}{d}/");
        let has = !under(changed, &sub, |c| c.path.as_str()).is_empty();
        let open = toggled.get(&sub).copied().unwrap_or(has);
        rows.push(FileRow {
            indent: 8. + 14. * depth as f32,
            path: sub.clone(),
            name: crate::box_files::shown(d),
            kind: FileKind::Dir { open },
            marker: None,
        });
        if open {
            walk(&sub, depth + 1, paths, changed, toggled, rows);
        }
    }
    for f in files {
        let full = format!("{prefix}{f}");
        rows.push(FileRow {
            indent: 20. + 14. * depth as f32,
            name: crate::box_files::shown(f),
            kind: FileKind::File,
            marker: changed
                .binary_search_by(|c| c.path.as_str().cmp(full.as_str()))
                .ok()
                .map(|i| changed[i].mark),
            path: full,
        });
    }
}

#[derive(Debug, Clone, Default)]
pub struct StatusBar {
    /// The daemon isn't answering.
    pub down: bool,
    /// It runs, but it doesn't answer.
    pub stuck: bool,
    pub online: String,
    pub working: usize,
    pub need: usize,
    pub ports: Option<usize>,
    pub today: String,
    pub right: String,
}

fn sess(name: &str, dot: Dot, state: &str, chip: bool) -> SessionRow {
    SessionRow {
        key: name.to_string(),
        name: name.to_string(),
        dot,
        state: state.to_string(),
        chip,
    }
}

fn dir(indent: f32, name: &str, open: bool) -> FileRow {
    FileRow {
        indent,
        path: String::new(),
        name: name.into(),
        kind: FileKind::Dir { open },
        marker: None,
    }
}

fn file(indent: f32, name: &str, marker: Option<char>) -> FileRow {
    FileRow {
        indent,
        path: String::new(),
        name: name.into(),
        kind: FileKind::File,
        marker,
    }
}

fn ignored(name: &str) -> FileRow {
    FileRow {
        indent: 8.,
        path: String::new(),
        name: name.into(),
        kind: FileKind::Ignored,
        marker: None,
    }
}

fn tool(name: &str, target: &str, meta: &str) -> FeedItem {
    FeedItem::Tool {
        state: ToolState::Ok,
        name: name.into(),
        target: target.into(),
        meta: meta.into(),
    }
}

impl Model {
    /// The selected run, with its crew and goal (live mode).
    pub fn cur_run(&self) -> Option<(&CrewView, &GoalView, &Run)> {
        let id: i64 = self
            .selected
            .as_deref()?
            .strip_prefix("run:")?
            .parse()
            .ok()?;
        self.live.as_deref()?.crews.iter().find_map(|cv| {
            cv.goals
                .iter()
                .find_map(|g| g.runs.iter().find(|r| r.id == id).map(|r| (cv, g, r)))
        })
    }

    /// The selected crew, or the selected run's crew (live mode).
    pub fn cur_crew(&self) -> Option<&CrewView> {
        if let Some((cv, _, _)) = self.cur_run() {
            return Some(cv);
        }
        let name = self.selected.as_deref()?.strip_prefix("crew:")?;
        self.live
            .as_deref()?
            .crews
            .iter()
            .find(|c| c.crew.name == name)
    }

    /// The selected project, or the project of the selected chat or terminal
    /// and that session.
    pub fn cur_project(
        &self,
    ) -> Option<(
        &mellifer_protocol::ProjectView,
        Option<&mellifer_core::Session>,
    )> {
        let sel = self.selected.as_deref()?;
        let projects = &self.fleet.as_deref()?.projects;
        if let Some(id) = sel.strip_prefix("project:") {
            let id: i64 = id.parse().ok()?;
            return projects
                .iter()
                .find(|p| p.project.id == id)
                .map(|p| (p, None));
        }
        let id = crate::projects::session_id(sel)?;
        projects.iter().find_map(|p| {
            let s = p.sessions.iter().find(|s| s.id == id)?;
            Some((p, Some(s)))
        })
    }

    /// The machine selected in the sidebar: its box, or `None` inside for
    /// this computer.
    pub fn cur_box(&self) -> Option<Option<&FleetBox>> {
        let sel = self.selected.as_deref()?;
        if sel == HOST_KEY {
            return self.live.is_some().then_some(None);
        }
        let name = sel.strip_prefix("box:")?;
        self.fleet.as_deref()?.find(name).map(Some)
    }

    /// What needs you, as selection keys: what `N` steps through. Live, it is
    /// what the daemon counts in `needs_you` (paused goals and stopped runs),
    /// then the chats that ask and the unread ones, those that wait before those
    /// that are done.
    pub fn need_keys(&self) -> Vec<String> {
        let Some(st) = self.live.as_deref() else {
            return self
                .boxes
                .iter()
                .flat_map(|b| &b.projects)
                .flat_map(|p| &p.sessions)
                .filter(|s| matches!(s.dot, Dot::Needs | Dot::Red))
                .map(|s| s.key.clone())
                .collect();
        };
        let mut out: Vec<String> = Vec::new();
        for cv in &st.crews {
            for g in cv.goals.iter().filter(|g| g.goal.status.is_open()) {
                let stopped = g.runs.iter().filter(|r| r.status == RunStatus::Stopped);
                let mut keys: Vec<String> = stopped.map(|r| format!("run:{}", r.id)).collect();
                if g.goal.status == GoalStatus::Paused {
                    keys.truncate(1);
                    if keys.is_empty() {
                        keys.push(format!("crew:{}", cv.crew.name));
                    }
                }
                for k in keys {
                    if !out.contains(&k) {
                        out.push(k);
                    }
                }
            }
        }
        let unread = self.fleet.iter().flat_map(|f| &f.unread);
        let (done, wait): (Vec<_>, Vec<_>) =
            unread.partition(|e| e.how == mellifer_core::ends::How::Done);
        let chats = wait.into_iter().chain(done);
        // Those that can't go on without an answer first.
        let asks = self.fleet.iter().flat_map(|f| &f.questions);
        let asks = asks.filter(|q| q.goal.is_none()).map(|q| q.session);
        for id in asks.chain(chats.map(|e| e.session_id)) {
            let k = format!("chat:{id}");
            if !out.contains(&k) {
                out.push(k);
            }
        }
        out
    }

    /// The prototype's default screen (docs/prototype.html, Session view).
    pub fn demo() -> Model {
        let s = |x: &str| x.to_string();
        let text = |x: &str| SharedString::from(x.to_string());
        Model {
            demo: true,
            live: None,
            checkins: Vec::new(),
            fleet: None,
            replies: Default::default(),
            news: 0,
            org: s("Acme Labs"),
            need_count: 4,
            review_badge: Some(6),
            boxes: vec![
                BoxRow {
                    key: None,
                    name: s("alek-mac"),
                    down: false,
                    meta: s("this Mac"),
                    projects: vec![],
                },
                BoxRow {
                    key: None,
                    name: s("gpu-box"),
                    down: false,
                    meta: s("RTX PRO 6000 · 62%"),
                    projects: vec![
                        ProjectRow {
                            key: None,
                            id: None,
                            name: s("api-server"),
                            count: Some(1),
                            sessions: vec![
                                sess("fix-auth-redirect", Dot::Needs, "needs you", false),
                                sess("checkout-perf", Dot::Done, "ready", false),
                                sess("add-pagination", Dot::Working, "working", false),
                                sess("webhook-retry", Dot::Done, "ready", true),
                            ],
                        },
                        ProjectRow {
                            key: None,
                            id: None,
                            name: s("web"),
                            count: Some(2),
                            sessions: vec![
                                sess("a11y-pass", Dot::Needs, "needs you", false),
                                sess("migrate-to-vite", Dot::Needs, "needs you", false),
                            ],
                        },
                    ],
                },
                BoxRow {
                    key: None,
                    name: s("build-box"),
                    down: false,
                    meta: s("CPU · 20%"),
                    projects: vec![ProjectRow {
                        key: None,
                        id: None,
                        name: s("ml-evals"),
                        count: None,
                        sessions: vec![
                            sess("eval-sweep", Dot::Red, "tests red", true),
                            sess("dataloader-speed", Dot::Working, "working", false),
                        ],
                    }],
                },
                BoxRow {
                    key: None,
                    name: s("web-box"),
                    down: false,
                    meta: s("Work Pro · idle"),
                    projects: vec![],
                },
            ],
            selected: Some(s("fix-auth-redirect")),
            session: Some(SessionView {
                run: Vec::new(),
                port: None,
                seqs: Default::default(),
                place: String::new(),
                since: None,
                now: None,
                title: s("fix-auth-redirect"),
                dot: Some(Dot::Needs),
                subtitle: s("gpu-box / api-server · Claude Opus"),
                feed: Arc::new(vec![
                    FeedItem::User(text(
                        "Login redirects loop forever once the session cookie expires. Find the cause, fix it, then run the auth tests and the login smoke test.",
                    )),
                    tool("Read", "src/auth/middleware.ts", "184 lines"),
                    FeedItem::Prose(text(
                        "The middleware treats `/login` like any protected route.",
                    )),
                    tool("Read", "src/auth/session.ts", "96 lines"),
                    tool("Edit", "src/auth/middleware.ts", "+12 −4"),
                    FeedItem::Prose(text("I’ll skip auth routes and cap the redirect depth.")),
                    tool("Edit", "test/auth.spec.ts", "+12"),
                    tool("Bash", "pnpm test auth", "14 passed"),
                    FeedItem::Prose(text(
                        "Auth tests pass. The smoke test creates a checkout session, so I’ve asked for `stripe-test`.",
                    )),
                    FeedItem::System(text("Mira joined and is watching")),
                ]),
                decision: Some(Decision {
                    pill: s("Requires approval"),
                    waiting: s("waiting 6m 12s"),
                    title: s("Allow Stripe test access?"),
                    why: s(
                        "The agent fixed the redirect loop and needs to create one Stripe checkout session to prove the login flow works end to end.",
                    ),
                    facts: vec![
                        (s("Credential"), s("stripe-test (test mode)")),
                        (s("Destination"), s("api.stripe.com")),
                        (s("Operation"), s("POST /v1/checkout/sessions")),
                        (s("Scope"), s("One request, then the lease ends")),
                        (
                            s("The key"),
                            s("Swapped in by the broker. Never on the box."),
                        ),
                    ],
                    approve: (
                        s("If you approve"),
                        s(
                            "One request goes out with the test key. It cannot be recalled once sent.",
                        ),
                    ),
                    deny: (
                        s("If you deny"),
                        s(
                            "The agent skips the payment step and tells you which check it could not run.",
                        ),
                    ),
                    always: s("Always allow on api-server…"),
                }),
                model_label: s("Claude Code · Claude Opus · High"),
                worktree: s("worktree · mellifer/fix-auth-redirect"),
                history: 6,
                pr_url: None,
                cwd: None,
                repo: None,
                host: s("gpu-box"),
                asked: s(
                    "Login redirects loop forever once the session cookie expires. Find the cause, fix it, then run the auth tests and the login smoke test.",
                ),
                turns: Arc::new(vec![
                    turn(
                        "Read",
                        "src/auth/middleware.ts",
                        "184 lines",
                        Tone::Ok,
                        Some("The middleware treats `/login` like any protected route."),
                    ),
                    turn("Read", "src/auth/session.ts", "96 lines", Tone::Ok, None),
                    Turn {
                        diff: vec![
                            ('c', s("38"), s("export function requireSession(req) {")),
                            (
                                'm',
                                s("41"),
                                s("  if (!session) return redirect('/login?next=' + req.url)"),
                            ),
                            ('p', s("41"), s("  if (!session && !isAuthRoute(req)) {")),
                            (
                                'p',
                                s("42"),
                                s("    return redirect(loginUrl(req, { maxDepth: 1 }))"),
                            ),
                        ],
                        ..turn(
                            "Edit",
                            "src/auth/middleware.ts",
                            "+12 −4",
                            Tone::Ok,
                            Some("I’ll skip auth routes and cap the redirect depth."),
                        )
                    },
                    turn("Edit", "test/auth.spec.ts", "+12", Tone::Ok, None),
                    turn(
                        "Bash",
                        "pnpm test auth",
                        "14 passed",
                        Tone::Ok,
                        Some(
                            "Auth tests pass. The smoke test creates a checkout session, so I’ve asked for `stripe-test`.",
                        ),
                    ),
                    turn("Ask", "stripe-test", "waiting on you", Tone::Warn, None),
                ]),
                ports: vec![(3000, s("api dev server"))],
                remote: None,
                waiting: Vec::new(),
                resumes_at: None,
                left: Vec::new(),
            }),
            files_root: s("mellifer/fix-auth-redirect"),
            tree: None,
            files: vec![
                dir(8., "docs", false),
                dir(8., "src", true),
                dir(22., "auth", true),
                file(48., "middleware.ts", Some('M')),
                file(48., "routes.ts", None),
                file(48., "session.ts", None),
                dir(22., "checkout", false),
                dir(22., "db", false),
                dir(22., "routes", false),
                file(34., "server.ts", None),
                dir(8., "test", true),
                file(34., "auth.spec.ts", Some('A')),
                file(34., "checkout.spec.ts", None),
                file(34., "orders.spec.ts", None),
                file(34., "webhook.spec.ts", None),
                dir(8., ".github", false),
                dir(8., ".mellifer", false),
                ignored("dist"),
                ignored("node_modules"),
                ignored(".turbo"),
                file(20., "README.md", None),
                file(20., "package.json", None),
                file(20., "pnpm-lock.yaml", None),
                file(20., "tsconfig.json", None),
            ],
            status: StatusBar {
                down: false,
                stuck: false,
                online: s("2 boxes online"),
                working: 2,
                need: 4,
                ports: Some(7),
                today: s("$9.51 today"),
                right: s("melliferd 0.4.2 · gpu-box 41 ms · build-box 63 ms"),
            },
            offline: None,
            trouble: None,
            crew_agents: Default::default(),
        }
    }
}

/// Split prose into plain and `code` parts.
pub fn prose_parts(text: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    for (i, part) in text.split('`').enumerate() {
        if !part.is_empty() {
            out.push((i % 2 == 1, part));
        }
    }
    out
}

/// Break one line of prose into words for inline layout. Each word is a run
/// of plain/code segments with no space between them, so punctuation stays
/// glued to the chip before it. `**bold**` markers are dropped.
pub fn prose_words(line: &str) -> Vec<Vec<(bool, String)>> {
    let line = line.replace("**", "");
    let mut words: Vec<Vec<(bool, String)>> = Vec::new();
    let mut cur: Vec<(bool, String)> = Vec::new();
    for (code, part) in prose_parts(&line) {
        if code {
            cur.push((true, part.to_string()));
            continue;
        }
        for (i, piece) in part.split(' ').enumerate() {
            if i > 0 && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            if !piece.is_empty() {
                cur.push((false, piece.to_string()));
            }
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prose_code_parts() {
        assert_eq!(
            prose_parts("treats `/login` like"),
            vec![(false, "treats "), (true, "/login"), (false, " like")]
        );
        assert_eq!(prose_parts("plain"), vec![(false, "plain")]);
    }

    #[test]
    fn prose_words_glue_punctuation() {
        let w = prose_words("as `9cc0386`. **Tests:** ok");
        assert_eq!(
            w,
            vec![
                vec![(false, "as".to_string())],
                vec![(true, "9cc0386".to_string()), (false, ".".to_string())],
                vec![(false, "Tests:".to_string())],
                vec![(false, "ok".to_string())],
            ]
        );
    }

    #[test]
    fn demo_matches_prototype_counts() {
        let m = Model::demo();
        let sessions: usize = m
            .boxes
            .iter()
            .flat_map(|b| &b.projects)
            .map(|p| p.sessions.len())
            .sum();
        assert_eq!(sessions, 8);
        assert_eq!(m.files.len(), 24);
        let s = m.session.unwrap();
        assert_eq!(s.turns.len(), s.history);
    }

    #[test]
    fn tree_opens_changed_dirs_and_toggles() {
        let mut paths: Vec<String> = ["README.md", "src/a.rs", "src/b/c.rs", "docs/x.md"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        paths.sort();
        let tree = Tree {
            src: FilesSrc::Dir {
                repo: "/r".into(),
                dir: "/r".into(),
            },
            base: None,
            paths,
            changed: vec![Change {
                path: "src/b/c.rs".into(),
                mark: 'M',
                lines: Some((1, 0)),
                untracked: false,
            }],
            note: None,
        };
        let rows = tree_rows(&tree, &HashMap::new());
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
        assert_eq!(rows[3].path, "src/b/c.rs");
        assert_eq!(rows[1].kind, FileKind::Dir { open: true });
        assert_eq!(rows[0].kind, FileKind::Dir { open: false });
        // Toggled by hand: docs opens, src closes.
        let open = HashMap::from([("docs/".to_string(), true), ("src/".to_string(), false)]);
        let names: Vec<_> = tree_rows(&tree, &open)
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, vec!["docs", "x.md", "src", "README.md"]);
    }

    #[test]
    fn feed_turns_attach_prose() {
        let feed = vec![
            FeedItem::User("do it".into()),
            FeedItem::Prose("Looking first.".into()),
            tool("Read", "a.rs", "3 lines"),
            FeedItem::Prose("Found it.".into()),
            FeedItem::Tool {
                state: ToolState::Failed,
                name: "Bash".into(),
                target: "rm -rf /".into(),
                meta: "denied or failed".into(),
            },
        ];
        let t = turns_from_feed(&feed);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].said.as_deref(), Some("Looking first.\nFound it."));
        assert_eq!(t[1].tone, Tone::Bad);
        assert_eq!(t[1].said, None);
    }
}
