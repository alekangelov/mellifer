//! Chats that work in their own copy of the project, over the calls the app
//! makes. Real repositories in temporary folders and a fake `claude`; runs on
//! every OS.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mellifer_core::library::ProjectSettings;
use mellifer_core::{Session, SessionState};
use mellifer_daemon::{Config, Daemon, api};
use mellifer_protocol::copies::{
    self as copy, Brought, CopyView, Deleted, Kept, NewCopy, Wanted, WantedParams,
};
use mellifer_protocol::method;
use mellifer_protocol::review::{Undone, method as review};
use serde_json::{Value, json};

/// Does what the message says, `put <file> <text>`, `port <file>`, `serve` (on
/// its port until it ends), `slow` and `bye`, and notes what it was told, beside itself.
const FAKE: &str = r##"use std::io::Write;
fn main() {
    let me = std::env::current_exe().unwrap();
    for l in std::io::stdin().lines().map_while(Result::ok) {
        if !l.contains(r#""type":"user""#) { continue }
        let text = l.split_once(r#""text":""#).unwrap().1;
        let text = text.replace("\\\"", "'");
        let text = text.split('"').next().unwrap().replace("\\n", "\n");
        let mut f = std::fs::File::options().create(true).append(true).open(me.with_file_name("told.txt")).unwrap();
        writeln!(f, "{text}").unwrap();
        println!("{}", r#"{"type":"system","subtype":"init","session_id":"s1"}"#);
        let mut bye = false;
        for line in text.lines() {
            let w: Vec<&str> = line.splitn(3, ' ').collect();
            match w[..] {
                ["put", f, t] => std::fs::write(f, format!("{t}\n")).unwrap(),
                ["port", f] => std::fs::write(f, std::env::var("PORT").unwrap_or("none".into())).unwrap(),
                ["serve"] => std::mem::forget(std::net::TcpListener::bind(("127.0.0.1", std::env::var("PORT").unwrap().parse().unwrap())).unwrap()),
                ["bye"] => bye = true,
                ["slow"] => std::thread::sleep(std::time::Duration::from_secs(3)),
                _ => {}
            }
        }
        println!("{}", r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1","total_cost_usd":0.5}"#);
        if bye { return }
    }
}
"##;

fn git(dir: &Path, args: &[&str]) -> String {
    let mut c = Command::new("git");
    let out = c.args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    repo: PathBuf,
    project: i64,
}

fn daemon(tmp: &Path) -> Daemon {
    let home = tmp.join("home");
    let d = Daemon::new(Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: tmp.join(format!("claude{}", std::env::consts::EXE_SUFFIX)),
        codex_bin: "codex-not-used".into(),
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
    d.wait_for_snapshots(Duration::from_secs(120));
    d
}

impl Env {
    fn new() -> Env {
        #[cfg(windows)]
        mellifer_sys::set_interrupt_helper(env!("CARGO_BIN_EXE_melliferd").into());
        let tmp = tempfile::tempdir().unwrap();
        let (src, repo) = (tmp.path().join("claude.rs"), tmp.path().join("web"));
        std::fs::write(&src, FAKE).unwrap();
        let mut c = Command::new("rustc");
        c.args(["--edition=2021", "claude.rs"])
            .current_dir(tmp.path());
        assert!(c.status().unwrap().success());
        std::fs::create_dir(tmp.path().join("home")).unwrap();
        std::fs::create_dir(&repo).unwrap();
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "core.autocrlf", "false"],
            &["config", "maintenance.auto", "false"],
            &["config", "user.name", "Ann"],
            &["config", "user.email", "ann@example.com"],
        ] {
            git(&repo, a);
        }
        for (f, t) in [("a.txt", "a\n"), ("b.txt", "b\n"), (".gitignore", ".env\n")] {
            std::fs::write(repo.join(f), t).unwrap();
        }
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let d = daemon(tmp.path());
        let path = mellifer_sys::canonicalize(&repo).unwrap();
        let p = d.db(|s| s.add_project("web", &path.to_string_lossy(), None));
        Env {
            d,
            project: p.unwrap().id,
            repo,
            tmp,
        }
    }

    async fn ask<T: serde::de::DeserializeOwned>(&self, m: &str, p: Value) -> Result<T, String> {
        let r = api::handle_async(&self.d, m, p).await;
        let r = r.map_err(|e| e.message)?;
        Ok(serde_json::from_value(r).unwrap())
    }

    /// A chat that begins with `text`, in its own copy.
    async fn chat(&self, text: &str) -> Session {
        let p = json!({"project_id": self.project, "kind": "claude", "text": text,
            "copy": NewCopy { changes: true }});
        let s: Session = self.ask(method::SESSION_CREATE, p).await.unwrap();
        self.settled(s.id).await
    }

    async fn settled(&self, id: i64) -> Session {
        for _ in 0..2400 {
            let s = self.d.db(|s| s.session(id)).unwrap();
            if s.state != SessionState::Working {
                assert_eq!(s.state, SessionState::Idle, "{:?}", s.error);
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("still working");
    }

    async fn says(&self, id: i64, text: &str) -> Session {
        self.send(id, text).await;
        self.settled(id).await
    }

    async fn send(&self, id: i64, text: &str) {
        let p = json!({"id": id, "message": {"text": text}, "text": text});
        self.ask::<Value>(method::SESSION_SEND, p).await.unwrap();
    }

    async fn list(&self) -> Vec<CopyView> {
        let p = json!({"id": self.project});
        self.ask(copy::LIST, p).await.unwrap()
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.repo.join(name)).unwrap()
    }

    fn told(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("told.txt")).unwrap()
    }
}

fn folder(s: &Session) -> PathBuf {
    s.copy.as_ref().unwrap().path.clone().into()
}

fn of(s: &Session) -> Value {
    json!({"copy": s.copy.as_ref().unwrap().id})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_in_its_own_copy_and_back() {
    let e = Env::new();
    std::fs::write(e.repo.join("a.txt"), "mine\n").unwrap();
    std::fs::write(e.repo.join(".env"), "KEY\n").unwrap();
    let p = serde_json::to_value(WantedParams {
        project_id: e.project,
    });
    let w: Wanted = e.ask(copy::WANTED, p.unwrap()).await.unwrap();
    assert_eq!((w.asked, w.files), (false, vec![".env".to_string()]));
    let set = ProjectSettings {
        copy_files: Some(vec![".env".into()]),
        setup: "echo x> made.txt".into(),
        ..ProjectSettings::default()
    };
    e.d.db(|s| s.set_project_settings(e.project, &set)).unwrap();
    let s = e.chat("Fix the login\nput b.txt changed").await;
    let c = s.copy.clone().unwrap();
    assert_eq!(c.branch, "mellifer/fix-the-login");
    assert_eq!(c.note, None);
    let at = folder(&s);
    let read = |f: &str| std::fs::read_to_string(at.join(f)).unwrap();
    assert_eq!(
        (read("a.txt"), read(".env")),
        ("mine\n".into(), "KEY\n".into())
    );
    assert_eq!(read("made.txt").trim(), "x");
    assert_eq!(
        (read("b.txt"), e.read("b.txt")),
        ("changed\n".into(), "b\n".into())
    );
    // Both at the same time: the folder is free for others.
    let v: CopyView = e.ask(copy::LOOK, json!({"id": s.id})).await.unwrap();
    assert_eq!((v.changed, v.commits), (2, 0), "b.txt and made.txt");
    let b: Brought = e.ask(copy::BRING, json!({"id": s.id})).await.unwrap();
    let Brought::Done { files: 2, undo, .. } = b else {
        panic!("{b:?}");
    };
    assert_eq!(
        (e.read("b.txt"), e.read("a.txt")),
        ("changed\n".into(), "mine\n".into())
    );
    let u: Undone = e.ask(review::REDO, json!({"id": undo})).await.unwrap();
    assert!(matches!(u, Undone::Done { .. }));
    assert_eq!(e.read("b.txt"), "b\n");
    // The agent goes on where it was, and isn't told of a move.
    e.says(s.id, "put c.txt c").await;
    assert_eq!(read("c.txt"), "c\n");
    assert!(!e.told().contains("another"), "{}", e.told());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleted_it_goes_on_in_the_folder_and_can_return() {
    let e = Env::new();
    let s = e.chat("put new.txt work").await;
    let at = folder(&s);
    let d: Deleted = e.ask(copy::DELETE, of(&s)).await.unwrap();
    assert!(d.can_return && !at.exists());
    let now = e.says(s.id, "put here.txt x").await;
    assert_eq!(now.copy, None);
    assert_eq!(e.read("here.txt"), "x\n");
    assert!(e.told().contains("works in another folder"), "{}", e.told());
    let v: CopyView = e.ask(copy::RESTORE, of(&s)).await.unwrap();
    assert_eq!(v.session_id, Some(s.id));
    e.says(s.id, "put more.txt x").await;
    assert_eq!(
        std::fs::read_to_string(at.join("new.txt")).unwrap(),
        "work\n"
    );
    assert!(at.join("more.txt").exists());
    let k: Kept = e.ask(copy::KEEP, of(&s)).await.unwrap();
    assert_eq!(
        git(&e.repo, &["show", &format!("{}:new.txt", k.branch)]),
        "work"
    );
    let who = git(&e.repo, &["log", "-1", "--format=%an", &k.branch]);
    assert_eq!(who, "Ann");
    assert!(e.list().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_while_the_setup_runs() {
    let e = Env::new();
    let setup = match cfg!(windows) {
        true => "echo x>>log.txt & if not exist go.txt ping -n 60 127.0.0.1 >nul",
        false => "echo x >> log.txt; test -e go.txt || sleep 60",
    };
    let set = ProjectSettings {
        copy_files: Some(vec![]),
        setup: setup.into(),
        ..ProjectSettings::default()
    };
    e.d.db(|s| s.set_project_settings(e.project, &set)).unwrap();
    let p = json!({"project_id": e.project, "kind": "claude", "text": "one\nput ran.txt x",
        "copy": NewCopy { changes: true }});
    let s: Session = e.ask(method::SESSION_CREATE, p).await.unwrap();
    let root = e.tmp.path().join(".mellifer-worktrees/web");
    let copy = || {
        std::fs::read_dir(&root)
            .ok()?
            .flatten()
            .next()
            .map(|x| x.path())
    };
    let t = std::time::Instant::now();
    while !copy().is_some_and(|c| c.join("log.txt").exists()) {
        assert!(t.elapsed() < Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let at = copy().unwrap();
    let t = std::time::Instant::now();
    let p = json!({"id": s.id});
    e.ask::<Value>(method::SESSION_STOP, p).await.unwrap();
    e.settled(s.id).await;
    assert!(t.elapsed() < Duration::from_secs(40), "{:?}", t.elapsed());
    assert!(!e.tmp.path().join("told.txt").exists(), "no agent began");
    assert!(at.join("a.txt").exists() && !at.join("ran.txt").exists());
    // The next message goes on with the same copy, and sets it up first.
    std::fs::write(at.join("go.txt"), "").unwrap();
    let s = e.says(s.id, "two\nput ran.txt x").await;
    // The temporary folder may be a link, or have a short name.
    let real = |p: &Path| p.canonicalize().unwrap();
    assert_eq!(real(&folder(&s)), real(&at));
    assert!(at.join("ran.txt").exists());
    let log = std::fs::read_to_string(at.join("log.txt")).unwrap();
    assert_eq!(log.lines().count(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn work_that_the_folder_lacks_stays_when_its_chat_goes() {
    let e = Env::new();
    std::fs::write(e.repo.join(".env"), "K=1").unwrap();
    let set = ProjectSettings {
        copy_files: Some(vec![".env".into()]),
        ..ProjectSettings::default()
    };
    e.d.db(|s| s.set_project_settings(e.project, &set)).unwrap();
    // One edited what git ignores, the other's work was brought and undone.
    let env = e.chat("one\nput .env K=2").await;
    let undone = e.chat("two\nput b.txt changed").await;
    let p = json!({"id": undone.id});
    let b: Brought = e.ask(copy::BRING, p).await.unwrap();
    let Brought::Done { undo, .. } = b else {
        panic!("{b:?}")
    };
    let p = json!({"id": undo});
    let u: Undone = e.ask(review::REDO, p).await.unwrap();
    assert!(matches!(u, Undone::Done { .. }), "{u:?}");
    for s in [&env, &undone] {
        let p = json!({"id": s.id});
        e.ask::<Value>(method::SESSION_REMOVE, p).await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(4)).await;
    let all = e.list().await;
    let of = |s: &Session| {
        let id = &s.copy.as_ref().unwrap().id;
        all.iter()
            .find(|c| c.id == *id && c.gone.is_none())
            .unwrap()
    };
    assert_eq!(of(&env).ignored, [".env"]);
    assert_eq!(of(&undone).changed, 1);
    let read = |s: &Session, n: &str| std::fs::read_to_string(folder(s).join(n)).unwrap();
    assert_eq!(
        (read(&env, ".env"), read(&undone, "b.txt")),
        ("K=2\n".into(), "changed\n".into())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_removed_chat_leaves_is_found() {
    let e = Env::new();
    let (with, without) = (e.chat("one\nput n.txt x").await, e.chat("two").await);
    let empty = folder(&without);
    let r = e.ask::<Value>(method::PROJECT_REMOVE, json!({"id": e.project}));
    assert!(r.await.unwrap_err().contains("own copy"));
    for s in [&with, &without] {
        let p = json!({"id": s.id});
        e.ask::<Value>(method::SESSION_REMOVE, p).await.unwrap();
    }
    for _ in 0..1200 {
        if !empty.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!empty.exists(), "nothing was in it");
    // The other one may still be looked at: the list says so after 3 seconds.
    let mut all = e.list().await;
    for _ in 0..20 {
        if all.iter().all(|c| c.trouble.is_none()) {
            break;
        }
        all = e.list().await;
    }
    let left: Vec<_> = all.iter().filter(|c| c.gone.is_none()).collect();
    assert_eq!(left.len(), 1, "{all:?}");
    let is = (left[0].session_id, left[0].changed);
    assert_eq!(is, (None, 1), "{all:?}");
    assert!(left[0].bytes > 0);
    let p = json!({"copy": left[0].id});
    e.ask::<Deleted>(copy::DELETE, p).await.unwrap();
}

/// The first look can come at a bad moment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_copy_goes_a_little_later_too() {
    let e = Env::new();
    let s = e.chat("one").await;
    let at = folder(&s);
    // Nobody can say what is in it now.
    std::fs::rename(at.join(".git"), at.join("git")).unwrap();
    let p = json!({"id": s.id});
    e.ask::<Value>(method::SESSION_REMOVE, p).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    std::fs::rename(at.join("git"), at.join(".git")).unwrap();
    for _ in 0..1800 {
        if !at.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it stays: {:?}", e.list().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_is_disturbed_and_nothing_is_refused_twice() {
    let e = Env::new();
    let s = e.chat("one").await;
    e.send(s.id, "slow").await;
    let b: Brought = e.ask(copy::BRING, json!({"id": s.id})).await.unwrap();
    assert_eq!(b, Brought::Busy { copy: true });
    let r = e.ask::<Deleted>(copy::DELETE, of(&s)).await;
    assert!(r.unwrap_err().contains("working in this copy"));
    e.settled(s.id).await;
    // Another chat in the folder.
    let p = json!({"project_id": e.project, "kind": "claude", "text": "slow"});
    let o: Session = e.ask(method::SESSION_CREATE, p).await.unwrap();
    let b: Brought = e.ask(copy::BRING, json!({"id": s.id})).await.unwrap();
    assert_eq!(b, Brought::Busy { copy: false });
    e.settled(o.id).await;
    // Its next message works in a copy, and its agent hears of it.
    let p = json!({"id": o.id, "copy": {"changes": false}});
    e.ask::<Session>(copy::CHOOSE, p).await.unwrap();
    let o = e.says(o.id, "put moved.txt x\nbye").await;
    assert!(folder(&o).join("moved.txt").exists());
    assert!(e.told().contains("works in another folder"));
    // Somebody deleted the folder by hand.
    let at = folder(&o);
    while std::fs::remove_dir_all(&at).is_err() && at.exists() {
        // Windows, while git still looks at it.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    e.send(o.id, "hello").await;
    for _ in 0..200 {
        if e.d.db(|s| s.session(o.id)).unwrap().state == SessionState::Failed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let why = e.d.db(|s| s.session(o.id)).unwrap().error.unwrap();
    assert!(why.contains("isn't there any more"), "{why}");
    let d: Deleted = e.ask(copy::DELETE, of(&o)).await.unwrap();
    assert!(!d.can_return);
    assert_eq!(e.says(o.id, "hello").await.copy, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_that_can_have_no_copy_says_why() {
    let e = Env::new();
    std::fs::remove_dir_all(e.repo.join(".git")).unwrap();
    let p = json!({"project_id": e.project, "kind": "claude", "text": "one",
        "copy": {"changes": true}});
    let s: Session = e.ask(method::SESSION_CREATE, p).await.unwrap();
    for _ in 0..400 {
        if e.d.db(|x| x.session(s.id)).unwrap().state == SessionState::Failed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let why = e.d.db(|x| x.session(s.id)).unwrap().error.unwrap();
    assert!(why.contains("Its own copy can't be made"), "{why}");
    // The user takes the folder instead.
    let p = json!({"id": s.id});
    e.ask::<Session>(copy::CHOOSE, p).await.unwrap();
    e.says(s.id, "put x.txt x").await;
    assert_eq!(e.read("x.txt"), "x\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_copy_has_its_own_port_and_the_folder_none() {
    let e = Env::new();
    let set = ProjectSettings {
        copy_files: Some(vec![]),
        setup: match cfg!(windows) {
            true => "echo %PORT%> setup.txt".into(),
            false => "echo $PORT > setup.txt".into(),
        },
        ..ProjectSettings::default()
    };
    e.d.db(|s| s.set_project_settings(e.project, &set)).unwrap();
    let a = e.chat("one\nport agent.txt").await;
    let b = e.chat("two\nport agent.txt").await;
    let port = a.port.unwrap();
    assert_ne!(a.port, b.port);
    for s in [&a, &b] {
        let read = |f: &str| std::fs::read_to_string(folder(s).join(f)).unwrap();
        let port = s.port.unwrap().to_string();
        assert_eq!(read("agent.txt"), port);
        assert_eq!(read("setup.txt").trim(), port);
    }
    // A terminal is opened by the app, with what it knows of it.
    let new = json!({"project_id": e.project, "kind": "terminal", "beside": a.id});
    let t: Session = e.ask(method::SESSION_CREATE, new).await.unwrap();
    assert_eq!(t.port, a.port);
    // What the menu says.
    let look = async || {
        let v: Value = e.ask(copy::PORT, json!({"id": a.id})).await.unwrap();
        (v["port"].clone(), v["url"].clone(), v["other"] == true)
    };
    assert_eq!(look().await, (json!(port), Value::Null, false));
    e.says(a.id, "serve").await;
    let url = json!(format!("http://localhost:{port}"));
    assert_eq!(look().await, (json!(port), url, false));
    // Its own server runs: the next message changes nothing.
    assert_eq!(e.says(a.id, "port agent.txt").await.port, Some(port));
    e.says(a.id, "bye").await;
    // Somebody else's: it isn't shown as the copy's, which gets another port.
    let server = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    assert_eq!(look().await, (json!(port), Value::Null, true));
    let now = e.says(a.id, "port agent.txt").await.port.unwrap();
    assert!(![a.port, b.port].contains(&Some(now)), "{now}");
    assert_eq!(look().await, (json!(now), Value::Null, false));
    let its = std::fs::read_to_string(folder(&a).join("agent.txt"));
    assert_eq!(its.unwrap(), now.to_string());
    drop(server);
    let port = now;
    // In the folder there is none, and back in the copy the same.
    e.ask::<Value>(method::SESSION_REMOVE, json!({"id": t.id}))
        .await
        .unwrap();
    e.ask::<Deleted>(copy::DELETE, of(&a)).await.unwrap();
    let there = e.says(a.id, "port folder.txt\nbye").await;
    assert_eq!((there.port, there.copy), (None, None));
    let own = std::env::var("PORT").unwrap_or("none".into());
    assert_eq!(e.read("folder.txt"), own);
    e.ask::<CopyView>(copy::RESTORE, of(&a)).await.unwrap();
    assert_eq!(e.d.db(|s| s.session(a.id)).unwrap().port, Some(port));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_before_the_agent_has_the_message() {
    let e = Env::new();
    let told = || std::fs::read_to_string(e.tmp.path().join("told.txt")).unwrap_or_default();
    let stop = |id: i64| e.ask::<Value>(method::SESSION_STOP, json!({"id": id}));
    let set = ProjectSettings {
        copy_files: Some(vec![]),
        setup: "echo x> setup.txt".into(),
        ..ProjectSettings::default()
    };
    e.d.db(|s| s.set_project_settings(e.project, &set)).unwrap();
    // In a new copy, right after its setup.
    let p = json!({"project_id": e.project, "kind": "claude", "text": "never one",
        "copy": NewCopy { changes: true }});
    let s: Session = e.ask(method::SESSION_CREATE, p).await.unwrap();
    while !e
        .d
        .db(|x| x.session(s.id))
        .unwrap()
        .copy
        .unwrap()
        .is_ready()
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    stop(s.id).await.unwrap();
    e.settled(s.id).await;
    assert_eq!(told(), "");
    // Without a copy, and what is sent after the stop goes there.
    let p = json!({"project_id": e.project, "kind": "claude", "text": "never two"});
    let s: Session = e.ask(method::SESSION_CREATE, p).await.unwrap();
    stop(s.id).await.unwrap();
    e.send(s.id, "first").await;
    e.settled(s.id).await;
    let t = told();
    assert!(t.contains("first"), "{t}");
    // It hears of the other one as something that was said before.
    assert!(!t.starts_with("never two"), "{t}");
    // One that is ready stays so.
    e.send(s.id, "never three").await;
    stop(s.id).await.unwrap();
    e.settled(s.id).await;
    assert!(!told().contains("never three"), "{}", told());
    e.says(s.id, "last").await;
    assert!(told().contains("last"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_beside_a_chat_is_in_its_copy() {
    let e = Env::new();
    let s = e.chat("one").await;
    let new = |beside: Option<i64>| json!({"project_id": e.project, "kind": "terminal", "beside": beside});
    let t: Session = e
        .ask(method::SESSION_CREATE, new(Some(s.id)))
        .await
        .unwrap();
    assert_eq!(folder(&t), folder(&s));
    let end = s.copy.as_ref().unwrap().branch.replace("mellifer/", "");
    assert_eq!(t.title, format!("terminal 1 · {end}"));
    // From that terminal another one, and one of the project itself.
    let two: Session = e
        .ask(method::SESSION_CREATE, new(Some(t.id)))
        .await
        .unwrap();
    assert_eq!(
        (two.title, two.copy),
        (format!("terminal 2 · {end}"), t.copy)
    );
    let own: Session = e.ask(method::SESSION_CREATE, new(None)).await.unwrap();
    assert_eq!((&own.title[..], &own.copy), ("terminal 3", &None));
    // The copy goes, and its terminals with it: they have no folder.
    e.ask::<Deleted>(copy::DELETE, of(&s)).await.unwrap();
    assert!(e.d.db(|x| x.session(t.id)).is_err());
    assert!(e.d.db(|x| x.session(two.id)).is_err());
    assert!(e.d.db(|x| x.session(own.id)).is_ok());
    assert_eq!(e.d.db(|x| x.session(s.id)).unwrap().copy, None);
}
