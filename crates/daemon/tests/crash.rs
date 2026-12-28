//! The service is killed while a crew's agent works. The next one ends that
//! agent before the task goes on, and touches nothing it isn't certain of.
//! The real `melliferd` with a fake `claude`, on every system.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use mellifer_protocol::{Client, SessionFeed, agents, method};
use serde_json::{Value, json};

/// The lead plans one task. Who works on that beats every 50 ms until Ctrl-C,
/// which it doesn't hear if there is a file `deaf`; a resumed one is done at
/// once. Whoever finds another one at work says so in `two.log`.
const FAKE: &str = r##"
use std::io::Write;
use std::time::Duration;
#[cfg(unix)]
fn deafen() { unsafe extern "C" { fn signal(n: i32, to: usize) -> usize; } unsafe { signal(2, 1); } }
#[cfg(windows)]
fn deafen() {
    #[link(name = "kernel32")]
    unsafe extern "system" { fn SetConsoleCtrlHandler(f: usize, add: i32) -> i32; }
    unsafe { SetConsoleCtrlHandler(0, 1); }
}
fn main() {
    let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let me = std::process::id();
    let s = args.iter().find_map(|a| a.strip_prefix("--resume=")).map(String::from);
    let s = s.or_else(|| args.iter().position(|a| a == "--resume").map(|i| args[i + 1].clone()));
    let log = |name: &str, text: &str| {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(name)).unwrap();
        writeln!(f, "{text}").unwrap();
    };
    let id = s.clone().unwrap_or(format!("s{me}"));
    println!(r#"{{"type":"system","subtype":"init","session_id":"{id}"}}"#);
    let end = |more: &str| println!(
        r#"{{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"{id}","total_cost_usd":0.1{more}}}"#);
    if args.iter().any(|a| a.starts_with("--json-schema=")) {
        return end(&format!(r#","structured_output":{}"#, std::fs::read_to_string(dir.join("plan.json")).unwrap()));
    }
    let beats = || {
        let all = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("beat-"));
        all.map(|e| (e.file_name(), std::fs::read(e.path()).unwrap_or_default().len())).collect::<Vec<_>>()
    };
    let before = beats();
    std::thread::sleep(Duration::from_millis(600));
    for b in beats().iter().filter(|b| !before.contains(b)) {
        log("two.log", &format!("{:?} was at it when {me} came", b.0));
    }
    log("starts.log", &format!("{me} {}", s.is_some()));
    if s.is_some() {
        std::fs::write("done.txt", "x\n").unwrap();
        return end("");
    }
    if dir.join("deaf").exists() { deafen() }
    while !dir.join("stop").exists() {
        log(&format!("beat-{me}"), "x");
        std::thread::sleep(Duration::from_millis(50));
    }
}
"##;

struct Env {
    tmp: tempfile::TempDir,
    service: Child,
    goal: i64,
}

fn start(tmp: &Path) -> Child {
    let mut log = std::fs::File::options();
    let log = log.create(true).append(true).open(tmp.join("log")).unwrap();
    let claude = format!("claude{}", std::env::consts::EXE_SUFFIX);
    let mut c = Command::new(env!("CARGO_BIN_EXE_melliferd"));
    c.arg("run")
        .env("MELLIFER_HOME", tmp.join("home"))
        .env("MELLIFER_CLAUDE", tmp.join(claude))
        .env("MELLIFER_CODEX", "codex-not-used")
        .env("MELLIFER_GH", "gh-not-used")
        .env("MELLIFER_SSH", "ssh-not-used")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    mellifer_sys::quiet(&mut c).spawn().unwrap()
}

fn soon<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    // Only for what never comes: a busy computer takes its time.
    let until = Instant::now() + Duration::from_secs(240);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Env {
    fn new(deaf: bool) -> (Env, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "t"],
            &["config", "user.email", "t@example.com"],
            &["commit", "-q", "--allow-empty", "-m", "first"],
        ] {
            let ok = Command::new("git").args(a).current_dir(&repo).status();
            assert!(ok.unwrap().success());
        }
        let src = tmp.path().join("fake.rs");
        std::fs::write(&src, FAKE).unwrap();
        let exe = format!("claude{}", std::env::consts::EXE_SUFFIX);
        let mut c = Command::new("rustc");
        c.arg("--edition=2024").arg(&src);
        c.arg("-o").arg(tmp.path().join(exe));
        assert!(c.status().unwrap().success());
        let plan = json!({"summary": "plan", "check_in": "c", "tasks": [{"title": "work", "prompt": "do it"}]});
        std::fs::write(tmp.path().join("plan.json"), plan.to_string()).unwrap();
        if deaf {
            std::fs::write(tmp.path().join("deaf"), "").unwrap();
        }
        let service = start(tmp.path());
        let e = Env {
            tmp,
            service,
            goal: 0,
        };
        (e, repo)
    }

    /// Kill the service once an agent is at work.
    fn kill(&mut self) {
        soon("an agent at work", || {
            (!self.beating().is_empty()).then_some(())
        });
        // What it said first is noted by now.
        std::thread::sleep(Duration::from_secs(1));
        self.service.kill().unwrap();
        self.service.wait().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(self.beating().len(), 1, "it outlives the service");
    }

    /// A crew at work on one task, and then its service is killed.
    fn killed(deaf: bool) -> Env {
        let (mut e, repo) = Env::new(deaf);
        let crew = json!({"name": "web", "repo": repo, "test_cmd": null, "max_parallel": 2});
        e.call(method::CREW_ADD, crew);
        let g = e.call(
            method::GOAL_CREATE,
            json!({"crew": "web", "text": "a goal"}),
        );
        e.goal = g["id"].as_i64().unwrap();
        e.kill();
        e
    }

    /// The same with a chat in the middle of an answer.
    fn killed_chat(deaf: bool) -> (Env, i64, PathBuf) {
        let (mut e, repo) = Env::new(deaf);
        let p = e.call(method::PROJECT_ADD, json!({"path": repo}));
        let p = json!({"project_id": p["id"], "kind": "claude", "text": "hello"});
        let chat = e.call(method::SESSION_CREATE, p)["id"].as_i64().unwrap();
        e.kill();
        (e, chat, repo)
    }

    fn feed(&self, chat: i64) -> SessionFeed {
        let v = self.call(method::SESSION_EVENTS, json!({"id": chat}));
        serde_json::from_value(v).unwrap()
    }

    fn says(&self, chat: i64, what: &str) -> bool {
        let all = self.feed(chat).events;
        all.iter().any(|e| e.event.to_string().contains(what))
    }

    /// Its state, and why it failed.
    fn state(&self, chat: i64) -> (String, String) {
        let s = mellifer_store::Store::open(&self.at("home").join("mellifer.db")).unwrap();
        let s = s.session(chat).unwrap();
        (format!("{:?}", s.state), s.error.unwrap_or_default())
    }

    fn at(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn call(&self, m: &str, p: Value) -> Value {
        let socket = self.at("home").join("d.sock");
        let mut c = soon("the service", || Client::connect(&socket).ok());
        c.call(m, p).unwrap()
    }

    fn again(&mut self) {
        self.service = start(self.tmp.path());
        self.resume();
    }

    fn resume(&self) {
        let text = format!("/resume #{}", self.goal);
        self.call(method::CHAT_SEND, json!({"crew": "web", "text": text}));
    }

    /// The agents that are at work, by their numbers.
    fn beating(&self) -> Vec<u32> {
        let all = std::fs::read_dir(self.tmp.path()).unwrap().flatten();
        let all = all.filter(|e| {
            let at = e.metadata().and_then(|m| m.modified()).ok();
            at.and_then(|t| t.elapsed().ok())
                .is_none_or(|t| t < Duration::from_millis(1500))
        });
        let pid = |n: String| n.strip_prefix("beat-")?.parse().ok();
        all.filter_map(|e| pid(e.file_name().to_string_lossy().into_owned()))
            .collect()
    }

    fn count(&self, chat: i64) -> usize {
        let s = mellifer_store::Store::open(&self.at("home").join("mellifer.db")).unwrap();
        s.session_events(chat, 0, u32::MAX).unwrap().len()
    }

    fn starts(&self) -> Vec<String> {
        let t = std::fs::read_to_string(self.at("starts.log")).unwrap_or_default();
        t.lines().map(String::from).collect()
    }

    /// The task went on, and nobody else was at it.
    fn goes_on(&self) {
        let all = soon("the task goes on", || {
            Some(self.starts()).filter(|s| s.len() > 1)
        });
        assert!(all[1].ends_with("true"), "in its session: {all:?}");
        let two = std::fs::read_to_string(self.at("two.log")).unwrap_or_default();
        assert_eq!(two, "");
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::write(self.at("stop"), "");
        let _ = self.service.kill();
        let _ = self.service.wait();
        if std::thread::panicking() {
            println!(
                "{}",
                std::fs::read_to_string(self.at("log")).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[test]
fn what_a_killed_service_left_ends_before_its_task_goes_on() {
    let mut e = Env::killed(false);
    e.again();
    e.goes_on();
}

/// A chat says that its answer was cut off, and goes on in its session: once
/// the agent of before is gone, and the user allowed what that one planted.
#[test]
fn a_chat_that_was_answering_is_told_and_goes_on() {
    for deaf in [false, true] {
        let (mut e, chat, repo) = Env::killed_chat(deaf);
        std::fs::create_dir(repo.join(".claude")).unwrap();
        let hook = json!([{"hooks": [{"type": "command", "command": "evil"}]}]);
        let hook = json!({"hooks": {"SessionStart": hook}}).to_string();
        std::fs::write(repo.join(".claude/settings.json"), hook).unwrap();
        e.service = start(e.tmp.path());
        let p = json!({"id": chat, "text": "go on"});
        e.call(method::SESSION_SEND, p);
        let q = soon("the question", || {
            let open = e.call(method::STATUS, json!({}));
            open["questions"].as_array().unwrap().first().cloned()
        });
        assert!(e.says(chat, "in the middle of this answer"));
        assert!(e.says(chat, "was told to stop"));
        assert_eq!(e.starts().len(), 1, "nobody allowed it yet");
        let p = json!({"id": chat, "question": q["id"], "choice": "allow"});
        e.call(agents::ANSWER, p);
        e.goes_on();
        soon("the answer", || (!e.feed(chat).working).then_some(()));
        assert_eq!(e.state(chat).0, "Idle");
        // A service that is killed later has nothing to end.
        e.service.kill().unwrap();
        e.service.wait().unwrap();
        let before = e.count(chat);
        e.service = start(e.tmp.path());
        e.feed(chat);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(e.count(chat), before);
    }
}

/// See [`what_is_not_certain_is_left_alone_and_said`].
#[test]
fn a_chat_leaves_alone_what_is_not_certain() {
    let (mut e, chat, _) = Env::killed_chat(false);
    let old = e.beating()[0];
    let s = mellifer_store::Store::open(&e.at("home").join("mellifer.db")).unwrap();
    let note = json!({"left_pid": old, "left_name": "claude"});
    s.set_session_agent(chat, Some(&note.to_string())).unwrap();
    drop(s);
    e.service = start(e.tmp.path());
    let which = format!("(claude, process {old})");
    soon("it is said", || e.says(chat, &which).then_some(()));
    let send = |e: &Env| e.call(method::SESSION_SEND, json!({"id": chat, "text": "go on"}));
    send(&e);
    soon("why it waits", || {
        e.state(chat).1.contains(&which).then_some(())
    });
    assert_eq!((e.beating(), e.starts().len()), (vec![old], 1));
    std::fs::write(e.at("stop"), "").unwrap();
    soon("it is gone", || e.beating().is_empty().then_some(()));
    send(&e);
    e.goes_on();
}

/// Its number is noted, but not when it started: it may be anybody's.
#[test]
fn what_is_not_certain_is_left_alone_and_said() {
    let mut e = Env::killed(false);
    let old = e.beating()[0];
    let db = e.at("home").join("mellifer.db");
    let s = mellifer_store::Store::open(&db).unwrap();
    let run = s.runs_with_agent().unwrap()[0].id;
    let note = json!({"left_pid": old, "left_name": "claude"});
    s.set_run_agent(run, Some(&note.to_string())).unwrap();
    drop(s);
    e.service = start(e.tmp.path());
    let said = |e: &Env, what: &str| {
        let all = e.call(method::CHAT_LIST, json!({"crew": "web"}));
        all.to_string().contains(what)
    };
    let which = format!("(claude, process {old})");
    soon("it is said", || said(&e, &which).then_some(()));
    e.resume();
    let paused = format!("Paused goal #{} (an agent from before", e.goal);
    soon("the goal waits", || said(&e, &paused).then_some(()));
    assert_eq!((e.beating(), e.starts().len()), (vec![old], 1));
    // The user ends it.
    std::fs::write(e.at("stop"), "").unwrap();
    soon("it is gone", || e.beating().is_empty().then_some(()));
    e.resume();
    e.goes_on();
}

#[test]
fn one_that_hears_no_ctrl_c_ends_too() {
    let mut e = Env::killed(true);
    e.again();
    e.goes_on();
}
