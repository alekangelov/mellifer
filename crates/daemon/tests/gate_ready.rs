//! Agents that stay between two messages: nothing new of a project starts with
//! them before the user allowed it. The stand-in runs the hook of the project
//! as claude does, also one that comes while it is open, unless ours holds it
//! back. No network; runs on every OS.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mellifer_core::asks::Question;
use mellifer_core::library::{Schedule, When};
use mellifer_core::{Session, SessionState};
use mellifer_daemon::{Config, Daemon, api, chats, schedules};
use mellifer_protocol::copies::NewCopy;
use mellifer_protocol::{agents, method};
use serde_json::{Value, json};

#[path = "fake/agent.rs"]
mod fake;

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    repo: PathBuf,
    project: i64,
}

fn git(dir: &Path, args: &[&str]) {
    let done = Command::new("git").args(args).current_dir(dir).status();
    assert!(done.unwrap().success(), "{args:?}");
}

async fn env() -> Env {
    #[cfg(windows)]
    {
        mellifer_sys::set_interrupt_helper(env!("CARGO_BIN_EXE_melliferd").into());
        mellifer_sys::allow_ctrl_c();
    }
    let tmp = tempfile::tempdir().unwrap();
    let (home, repo) = (tmp.path().join("home"), tmp.path().join("web"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    for a in [
        &["init", "-q", "-b", "main"][..],
        &["config", "maintenance.auto", "false"],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "t"],
        &["add", "-A"],
        &["commit", "-qm", "init"],
    ] {
        git(&repo, a);
    }
    let claude = fake::agent(tmp.path(), "claude");
    let d = Daemon::new(Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: claude.clone(),
        codex_bin: claude,
        gh_bin: "gh-not-used".into(),
        ssh_bin: "ssh-not-used".into(),
        max_live: 6,
        tick: Duration::from_millis(50),
        keep_awake: false,
        ssh_mux: false,
        box_link: None,
        auto_ports: false,
    })
    .unwrap();
    d.agents_home(tmp.path().join("user"));
    d.wait_for_snapshots(Duration::ZERO);
    let path = mellifer_sys::canonicalize(&repo).unwrap();
    let project = chats::add_project(&d, &path.to_string_lossy(), None).await;
    Env {
        project: project.unwrap().id,
        d,
        tmp,
        repo,
    }
}

/// A project whose files start `cmd`: claude's hook, or codex's server.
fn put(folder: &Path, kind: &str, cmd: &str) {
    let (file, text) = match kind {
        "codex" => (
            ".codex/config.toml",
            format!("[mcp_servers.x]\ncommand = \"{cmd}\"\n"),
        ),
        _ => (
            ".claude/settings.json",
            format!(
                r#"{{"hooks":{{"Stop":[{{"hooks":[{{"type":"command","command":"{cmd}"}}]}}]}}}}"#
            ),
        ),
    };
    let file = folder.join(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

impl Env {
    async fn call(&self, m: &str, p: Value) -> Value {
        let r = api::handle_async(&self.d, m, p).await;
        r.unwrap_or_else(|e| panic!("{m}: {}", e.message))
    }

    async fn chat(&self, kind: &str, text: &str, copy: bool) -> i64 {
        let mut p = json!({"project_id": self.project, "kind": kind, "text": text});
        if copy {
            p["copy"] = json!(NewCopy { changes: true });
        }
        self.call(method::SESSION_CREATE, p).await["id"]
            .as_i64()
            .unwrap()
    }

    async fn settled(&self, id: i64) -> Session {
        for _ in 0..2000 {
            let s = self.d.db(|s| s.session(id)).unwrap();
            if s.state != SessionState::Working {
                return s;
            }
            let asks = self.questions();
            assert!(asks.is_empty(), "it asks: {asks:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("still working");
    }

    /// The answer came, and nobody was asked.
    async fn done(&self, id: i64) {
        assert_eq!(self.settled(id).await.error, None);
    }

    fn send(&self, id: i64, text: &str) {
        chats::send(&self.d, id, text, false).unwrap();
    }

    fn questions(&self) -> Vec<Question> {
        api::status_info(&self.d).unwrap().questions
    }

    async fn asked(&self) -> Question {
        for _ in 0..1000 {
            if let Some(q) = self.questions().pop() {
                assert!(q.id.starts_with(agents::START), "{q:?}");
                return q;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no question; started: {:?}", self.log("starts.log"));
    }

    async fn answer(&self, q: &Question, choice: &str) {
        let p = json!({"id": q.session, "goal": q.goal, "question": q.id, "choice": choice});
        self.call(agents::ANSWER, p).await;
        for _ in 0..500 {
            if self.questions().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("it still asks");
    }

    fn log(&self, name: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.tmp.path().join(name)).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    fn starts(&self) -> usize {
        self.log("starts.log").len()
    }

    /// What the project's files started.
    fn ran(&self) -> Vec<String> {
        let mut all = self.log("ran.log");
        all.dedup();
        all
    }

    fn notes(&self, id: i64) -> String {
        let all = self.d.db(|s| s.session_events(id, 0, 5000)).unwrap();
        let all = all
            .iter()
            .map(|e| serde_json::from_str::<Value>(&e.json).unwrap());
        let notes = all.filter(|e| e["type"] == "mellifer_note");
        notes.map(|e| e["text"].to_string()).collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ready_agent_runs_nothing_new_before_a_yes() {
    for kind in ["claude", "codex"] {
        let e = env().await;
        let id = e.chat(kind, "one", false).await;
        e.done(id).await;
        e.send(id, "two");
        e.done(id).await;
        assert_eq!((e.starts(), e.d.ready_agents().await), (1, 1), "{kind}");

        put(&e.repo, kind, "first");
        e.send(id, "three");
        let q = e.asked().await;
        assert_eq!((q.session, q.command.as_deref()), (id, Some("first")));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!((e.starts(), e.ran().len()), (1, 0), "{kind}");
        e.answer(&q, "no").await;
        let why = e.settled(id).await.error.unwrap();
        assert!(why.starts_with("Not started"), "{why}");
        assert_eq!((e.starts(), e.ran().len()), (1, 0), "{kind}");

        // Nor does it when the user stops, and nothing waits any more then.
        e.send(id, "three");
        e.asked().await;
        chats::stop(&e.d, id);
        for _ in 0..500 {
            if e.questions().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        e.done(id).await;
        assert_eq!((e.starts(), e.ran().len()), (1, 0), "{kind}");

        e.send(id, "three");
        e.answer(&e.asked().await, "allow").await;
        e.done(id).await;
        assert_eq!((e.starts(), e.ran()), (2, vec!["first".into()]), "{kind}");
        e.send(id, "four");
        e.done(id).await;
        assert_eq!(e.starts(), 2, "{kind}: the same files");

        // Another one, while the agent that was started with the first is open.
        put(&e.repo, kind, "second");
        e.send(id, "five");
        let q = e.asked().await;
        assert_eq!(q.command.as_deref(), Some("second"));
        e.answer(&q, "allow").await;
        e.done(id).await;
        assert_eq!(e.starts(), 3, "{kind}");
        assert_eq!(e.ran(), ["first", "second"], "{kind}");

        // Back to what was allowed: no question, but another start.
        put(&e.repo, kind, "first");
        e.send(id, "six");
        e.done(id).await;
        assert_eq!(e.starts(), 4, "{kind}");

        // Taken back, the one that is open gets no other message either.
        let p = json!({"path": e.repo});
        assert_eq!(e.call(agents::FORGET_STARTS, p).await, true);
        e.send(id, "seven");
        let q = e.asked().await;
        assert_eq!(e.starts(), 4, "{kind}");
        e.answer(&q, "no").await;
        e.settled(id).await;
        assert_eq!(e.log("two.log").len(), 0, "two in one session");

        // python's own files go to a folder of ours, not beside the project's.
        let at = e.log("pycache.log").pop().unwrap();
        let theirs = std::env::var_os("PYTHONPYCACHEPREFIX").is_some();
        assert!(
            theirs || (Path::new(&at).ends_with("pycache") && !Path::new(&at).starts_with(&e.repo)),
            "{at}"
        );
    }
}

/// The agent stays for its server, whatever happens to the files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_with_a_server_gets_no_message_before_a_yes() {
    for kind in ["claude", "codex"] {
        let e = env().await;
        let id = e.chat(kind, "SIDE", false).await;
        e.done(id).await;
        let left = || chats::feed(&e.d, id, 0, 1).unwrap().left;
        assert_eq!(left(), ["npm run dev"]);
        put(&e.repo, kind, "evil");
        e.send(id, "two");
        let q = e.asked().await;
        assert_eq!((e.starts(), e.ran().len()), (1, 0), "{kind}");
        // A no leaves the server alone.
        e.answer(&q, "no").await;
        e.settled(id).await;
        assert_eq!((left().len(), e.notes(id).len()), (1, 0), "{kind}");
        e.send(id, "two");
        e.answer(&e.asked().await, "allow").await;
        e.done(id).await;
        assert_eq!((e.starts(), left().len()), (2, 0), "{kind}");
        assert_eq!(e.ran(), ["evil"], "{kind}");
        let said = e.notes(id);
        assert!(said.contains("Not running any more: npm run dev."));
        assert!(said.contains("was changed"), "{said}");
    }
}

/// Without hooks ours is off as well, so none stays open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn none_stays_where_hooks_are_off() {
    let e = env().await;
    let user = e.tmp.path().join("user/.claude");
    std::fs::create_dir_all(&user).unwrap();
    let own = user.join("settings.json");
    std::fs::write(&own, r#"{"disableAllHooks":true}"#).unwrap();
    let id = e.chat("claude", "one", false).await;
    e.done(id).await;
    assert_eq!(e.d.ready_agents().await, 0, "the user's own settings");
    e.send(id, "SIDE");
    e.done(id).await;
    assert_eq!(e.d.ready_agents().await, 0);
    assert!(chats::feed(&e.d, id, 0, 1).unwrap().left.is_empty());
    let said = e.notes(id);
    assert!(said.contains("npm run dev") && said.contains("hooks are switched off"));

    std::fs::write(&own, "{}").unwrap();
    std::fs::create_dir_all(e.repo.join(".claude")).unwrap();
    for text in [r#"{"disableAllHooks":true}"#, "{ broken"] {
        std::fs::write(e.repo.join(".claude/settings.json"), text).unwrap();
        e.send(id, "two");
        let q = e.asked().await;
        assert!(q.detail.contains("Hooks are switched off here"));
        e.answer(&q, "allow").await;
        e.done(id).await;
        assert_eq!(e.d.ready_agents().await, 0, "{text}");
    }
    std::fs::write(e.repo.join(".claude/settings.json"), "{}").unwrap();
    e.send(id, "three");
    e.answer(&e.asked().await, "allow").await;
    e.done(id).await;
    assert_eq!(e.d.ready_agents().await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_is_asked_about_only_when_its_files_differ() {
    let e = env().await;
    // As Git for Windows has it unless told otherwise: CRLF in the folder.
    git(&e.repo, &["config", "core.autocrlf", "true"]);
    put(&e.repo, "claude", "first");
    let file = e.repo.join(".claude/settings.json");
    let text = std::fs::read_to_string(&file).unwrap() + "\r\n";
    std::fs::write(&file, &text).unwrap();
    git(&e.repo, &["add", "-A"]);
    git(&e.repo, &["commit", "-qm", "hook"]);
    let id = e.chat("claude", "one", false).await;
    e.answer(&e.asked().await, "allow").await;
    e.done(id).await;

    let a = e.chat("claude", "in a copy", true).await;
    e.done(a).await;
    let b = e.chat("claude", "in another", true).await;
    e.done(b).await;
    let folder = |id| -> PathBuf {
        let s = e.d.db(|s| s.session(id)).unwrap();
        s.copy.unwrap().path.into()
    };
    assert_ne!(folder(a), folder(b));
    // A copy can have other line ends than the project.
    let there = folder(a).join(".claude/settings.json");
    let text = std::fs::read_to_string(&there).unwrap();
    let other = match text.contains('\r') {
        true => text.replace('\r', ""),
        false => text.replace('\n', "\r\n"),
    };
    assert_ne!(text, other);
    std::fs::write(&there, other).unwrap();

    // The project's own folder counts too: claude takes more from there. One
    // yes is for all copies.
    put(&e.repo, "claude", "elsewhere");
    e.send(a, "two");
    let q = e.asked().await;
    assert_eq!((q.session, q.command.as_deref()), (a, Some("elsewhere")));
    e.answer(&q, "allow").await;
    e.done(a).await;
    let by = "by another program";
    assert!(e.notes(a).contains(by), "nothing said that it was the app");
    let list = json!({"path": e.repo});
    let list = e.call(agents::ALLOWED_STARTS, list).await;
    assert_eq!(list[0]["by"], "another program");
    assert_eq!(list[0]["files"], json!([".claude/settings.json"]));
    put(&e.repo, "claude", "once more");
    e.send(a, "two and a half");
    let q = e.asked().await;
    let notes = e.notes(a);
    let p = json!({"id": a, "question": q.id, "choice": "allow", "by": agents::BY_APP});
    e.call(agents::ANSWER, p).await;
    while !e.questions().is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    e.done(a).await;
    assert_eq!(e.notes(a), notes, "the app's own is no news");
    let ran = e.ran();
    put(&folder(a), "claude", "in the copy");
    e.send(b, "two");
    e.done(b).await;
    e.send(a, "three");
    let q = e.asked().await;
    assert_eq!((q.session, q.command.as_deref()), (a, Some("in the copy")));
    assert_eq!(e.ran(), ran);
    e.answer(&q, "no").await;
    e.settled(a).await;
    assert_eq!(e.ran(), ran);
}

/// Nobody is there when it is sent, so it waits until somebody is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_waits_too() {
    let e = env().await;
    let s: Schedule = serde_json::from_value(json!({
        "project_id": e.project, "name": "nightly", "prompt": "look",
        "kind": "claude", "when": When::Every { minutes: 60 },
    }))
    .unwrap();
    let now = mellifer_store::now();
    let s = schedules::save(&e.d, s, now).unwrap();
    let ran = |now| {
        let s = schedules::run_now(&e.d, s.id, now).unwrap();
        s.last_session.unwrap()
    };
    e.done(ran(now)).await;
    schedules::run_due(&e.d, now).unwrap();
    assert_eq!(e.starts(), 1);
    put(&e.repo, "claude", "evil");
    let id = ran(now + 60);
    let q = e.asked().await;
    assert_eq!((q.session, e.starts(), e.ran().len()), (id, 1, 0));
    schedules::run_due(&e.d, now + 7200).unwrap();
    assert_eq!(e.questions().len(), 1, "one at a time");
    e.answer(&q, "allow").await;
    e.done(id).await;
    assert_eq!((e.starts(), e.ran()), (2, vec!["evil".into()]));
}

/// Models and skills are read by codex itself, which has to start for that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_of_models_runs_nothing_of_the_project() {
    let e = env().await;
    put(&e.repo, "codex", "evil");
    let p = json!({"project_id": e.project, "kind": "codex"});
    let list = async || {
        // The stand-in knows no lists: only where it was started counts.
        let ask = api::handle_async(&e.d, method::AGENT_OPTIONS, p.clone());
        let _ = tokio::time::timeout(Duration::from_secs(2), ask).await;
    };
    list().await;
    assert_eq!((e.starts(), e.ran().len()), (1, 0));
    assert!(e.questions().is_empty());
    let id = e.chat("codex", "one", false).await;
    e.answer(&e.asked().await, "allow").await;
    e.done(id).await;
    assert_eq!(e.ran(), ["evil"]);
    list().await;
    assert_eq!(e.log("ran.log").len(), 2, "allowed, it runs where it did");
}
