//! What the window shows, independent of GPUI. `Model::demo()` is the
//! prototype's default screen; `live.rs` builds the same shape from the daemon.

use mellifer_ui::Dot;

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
    pub status: StatusBar,
    /// Set when the daemon could not be reached.
    pub offline: Option<String>,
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
}

/// Boxes as `status` reports them.
#[derive(Debug, Clone, Default)]
pub struct Fleet {
    pub boxes: Vec<FleetBox>,
    /// Run id → the box it runs (or ran) on. Runs not listed are on this Mac.
    pub run_boxes: std::collections::BTreeMap<mellifer_core::Id, String>,
    /// Crew id → its boxes and run mode.
    pub crew_boxes: std::collections::BTreeMap<mellifer_core::Id, mellifer_protocol::CrewBoxes>,
}

impl Fleet {
    pub fn find(&self, name: &str) -> Option<&FleetBox> {
        self.boxes.iter().find(|b| b.view.name == name)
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
            (BoxHealth::Failing, _) => "failing".into(),
            (BoxHealth::Ok, Some(ms)) => format!("{ms} ms"),
            (BoxHealth::Ok, None) => "healthy".into(),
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
    pub name: String,
    pub meta: String,
    /// Unreachable or failing: the sidebar square is dimmed.
    pub down: bool,
    pub projects: Vec<ProjectRow>,
}

#[derive(Debug, Clone)]
pub struct ProjectRow {
    /// Selection key for the crew chat (live mode).
    pub key: Option<String>,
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
    pub feed: Vec<FeedItem>,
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
    pub turns: Vec<Turn>,
    /// Dev servers the prototype shows for this session (demo only; live
    /// mode scans the worktree's listening ports).
    pub ports: Vec<(u16, String)>,
    /// Set when the run is on a box: the Terminal tab opens an ssh shell
    /// there instead of a local one.
    pub remote: Option<RemoteShell>,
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
                ok,
                name,
                target,
                meta,
            } => {
                out.push(Turn {
                    kind: name.clone(),
                    target: target.clone(),
                    meta: meta.clone(),
                    tone: if *ok { Tone::Ok } else { Tone::Bad },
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
                    None => *slot = Some(t.clone()),
                }
            }
            FeedItem::User(_) | FeedItem::System(_) => {}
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

#[derive(Debug, Clone, PartialEq)]
pub enum FeedItem {
    User(String),
    Tool {
        ok: bool,
        name: String,
        target: String,
        meta: String,
    },
    /// Agent prose; text between backticks renders as a code chip.
    Prose(String),
    System(String),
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

#[derive(Debug, Clone, Default)]
pub struct StatusBar {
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
        name: name.into(),
        kind: FileKind::Dir { open },
        marker: None,
    }
}

fn file(indent: f32, name: &str, marker: Option<char>) -> FileRow {
    FileRow {
        indent,
        name: name.into(),
        kind: FileKind::File,
        marker,
    }
}

fn ignored(name: &str) -> FileRow {
    FileRow {
        indent: 8.,
        name: name.into(),
        kind: FileKind::Ignored,
        marker: None,
    }
}

fn tool(name: &str, target: &str, meta: &str) -> FeedItem {
    FeedItem::Tool {
        ok: true,
        name: name.into(),
        target: target.into(),
        meta: meta.into(),
    }
}

impl Model {
    /// The prototype's default screen (docs/prototype.html, Session view).
    pub fn demo() -> Model {
        let s = |x: &str| x.to_string();
        Model {
            demo: true,
            live: None,
            checkins: Vec::new(),
            fleet: None,
            replies: Default::default(),
            org: s("Acme Labs"),
            need_count: 4,
            review_badge: Some(6),
            boxes: vec![
                BoxRow {
                    name: s("alek-mac"),
                    down: false,
                    meta: s("this Mac"),
                    projects: vec![],
                },
                BoxRow {
                    name: s("gpu-box"),
                    down: false,
                    meta: s("RTX PRO 6000 · 62%"),
                    projects: vec![
                        ProjectRow {
                            key: None,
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
                    name: s("build-box"),
                    down: false,
                    meta: s("CPU · 20%"),
                    projects: vec![ProjectRow {
                        key: None,
                        name: s("ml-evals"),
                        count: None,
                        sessions: vec![
                            sess("eval-sweep", Dot::Red, "tests red", true),
                            sess("dataloader-speed", Dot::Working, "working", false),
                        ],
                    }],
                },
                BoxRow {
                    name: s("web-box"),
                    down: false,
                    meta: s("Work Pro · idle"),
                    projects: vec![],
                },
            ],
            selected: Some(s("fix-auth-redirect")),
            session: Some(SessionView {
                title: s("fix-auth-redirect"),
                dot: Some(Dot::Needs),
                subtitle: s("gpu-box / api-server · Claude Opus"),
                feed: vec![
                    FeedItem::User(s(
                        "Login redirects loop forever once the session cookie expires. Find the cause, fix it, then run the auth tests and the login smoke test.",
                    )),
                    tool("Read", "src/auth/middleware.ts", "184 lines"),
                    FeedItem::Prose(s(
                        "The middleware treats `/login` like any protected route.",
                    )),
                    tool("Read", "src/auth/session.ts", "96 lines"),
                    tool("Edit", "src/auth/middleware.ts", "+12 −4"),
                    FeedItem::Prose(s("I’ll skip auth routes and cap the redirect depth.")),
                    tool("Edit", "test/auth.spec.ts", "+12"),
                    tool("Bash", "pnpm test auth", "14 passed"),
                    FeedItem::Prose(s(
                        "Auth tests pass. The smoke test creates a checkout session, so I’ve asked for `stripe-test`.",
                    )),
                    FeedItem::System(s("Mira joined and is watching")),
                ],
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
                turns: vec![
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
                ],
                ports: vec![(3000, s("api dev server"))],
                remote: None,
            }),
            files_root: s("mellifer/fix-auth-redirect"),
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
                online: s("2 boxes online"),
                working: 2,
                need: 4,
                ports: Some(7),
                today: s("$9.51 today"),
                right: s("melliferd 0.4.2 · gpu-box 41 ms · build-box 63 ms"),
            },
            offline: None,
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
    fn feed_turns_attach_prose() {
        let feed = vec![
            FeedItem::User("do it".into()),
            FeedItem::Prose("Looking first.".into()),
            tool("Read", "a.rs", "3 lines"),
            FeedItem::Prose("Found it.".into()),
            FeedItem::Tool {
                ok: false,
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
