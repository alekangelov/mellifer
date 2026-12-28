//! Taking changes back, committing them, checking the tests and a second
//! look, over the same calls the app makes. Real repositories in temporary
//! folders and a fake `claude`; runs on every OS.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use mellifer_core::{SessionKind, SessionState};
use mellifer_daemon::{Config, Daemon, api, chats};
use mellifer_protocol::review::{Committed, ProofLook, Review, Undone, method};
use mellifer_store::NewCrew;
use serde_json::{Value, json};

#[cfg(windows)]
mod fake;

/// Does what the message says: `put <file> <text>`, `slow`, `limit`. Asked for
/// a review it has two remarks, one of them on a line that isn't there. Like the real
/// one it stays for the next message until its input ends: one that ends by
/// itself after its answer looks ready for a moment, and loses what it gets.
const FAKE: &str = r##"use std::io::Read;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a.starts_with("--input-format")) {
        for l in std::io::stdin().lines().map_while(Result::ok) {
            let Some((_, t)) = l.split_once(r#""text":""#) else { continue };
            let text = t.split(r#"","type""#).next().unwrap().split(r#""}"#).next().unwrap().replace("\\n", "\n").replace("\\\"", "\"");
            answer(&args, text);
        }
        return;
    }
    let mut text = args.last().cloned().unwrap_or_default();
    if !args.iter().any(|a| a == "--") { let _ = std::io::stdin().read_to_string(&mut text); }
    answer(&args, text);
}
fn answer(args: &[String], text: String) {
    println!("{}", r#"{"type":"system","subtype":"init","session_id":"s1"}"#);
    let mut result = String::from("ok");
    let mut bad = false;
    if text.contains("careful reviewer") {
        std::fs::write("../asked.txt", &text).unwrap();
        assert!(args.windows(2).any(|w| w[0] == "--permission-mode" && w[1] == "plan")
            || args.iter().any(|a| a == "--permission-mode=plan"), "{args:?}");
        result = "{\\\"remarks\\\":[{\\\"path\\\":\\\"a.txt\\\",\\\"line\\\":2,\\\"text\\\":\\\"Too loud.\\\"},{\\\"path\\\":\\\"a.txt\\\",\\\"line\\\":77,\\\"text\\\":\\\"Far off.\\\"}]}".into();
        if std::path::Path::new("limit").exists() { bad = true; result = "You've hit your session limit".into(); }
    }
    for line in text.lines() {
        let w: Vec<&str> = line.splitn(3, ' ').collect();
        match w[..] {
            ["put", f, t] => std::fs::write(f, format!("{}\n", t.replace('|', "\n"))).unwrap(),
            ["slow"] => std::thread::sleep(std::time::Duration::from_secs(3)),
            _ => {}
        }
    }
    println!(r#"{{"type":"result","subtype":"success","is_error":{bad},"result":"{result}","session_id":"s1","total_cost_usd":0.5}}"#);
}
"##;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

fn fake() -> &'static Path {
    static ONE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, exe) = ONE.get_or_init(|| {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("fake.rs");
        std::fs::write(&src, FAKE).unwrap();
        let exe = tmp
            .path()
            .join(format!("claude{}", std::env::consts::EXE_SUFFIX));
        let built = Command::new("rustc")
            .arg("--edition=2021")
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .status();
        assert!(built.unwrap().success());
        // As npm installs it.
        #[cfg(windows)]
        let exe = fake::npm(&exe);
        (tmp, exe)
    });
    exe
}

struct Env {
    d: Daemon,
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    chat: i64,
}

impl Env {
    /// A chat in a repository with two files.
    fn new() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let (home, repo) = (tmp.path().join("home"), tmp.path().join("repo"));
        std::fs::create_dir_all(&home).unwrap();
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
        #[cfg(windows)]
        {
            mellifer_sys::set_interrupt_helper(env!("CARGO_BIN_EXE_melliferd").into());
            mellifer_sys::allow_ctrl_c();
        }
        let d = Daemon::new(Config {
            socket: home.join("d.sock"),
            db: home.join("mellifer.db"),
            home,
            claude_bin: fake().into(),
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
        let path = mellifer_sys::canonicalize(&repo).unwrap();
        let path = path.to_string_lossy().into_owned();
        let chat = d.db(|s| {
            let p = s.add_project("web", &path, None)?;
            s.add_session(p.id, SessionKind::Claude, "a chat")
        });
        let e = Env {
            d,
            _tmp: tmp,
            repo,
            chat: chat.unwrap().id,
        };
        e.write(
            "a.txt",
            "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n",
        );
        e.write("b.txt", "b\n");
        git(&e.repo, &["add", "-A"]);
        git(&e.repo, &["commit", "-q", "-m", "first"]);
        e
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.repo.join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.repo.join(name)).unwrap()
    }

    async fn ask(&self, m: &str, mut p: Value) -> Result<Value, String> {
        let of = match p.as_object_mut().unwrap().remove("goal") {
            Some(id) => json!({"of": "goal", "id": id}),
            None => json!({"of": "session", "id": self.chat}),
        };
        match m {
            method::LOOK => p
                .as_object_mut()
                .unwrap()
                .extend(of.as_object().unwrap().clone()),
            method::REDO | method::PROOF => {}
            _ => p["review"] = of,
        }
        api::handle_async(&self.d, m, p)
            .await
            .map_err(|e| e.message)
    }

    async fn look(&self, p: Value) -> Review {
        serde_json::from_value(self.ask(method::LOOK, p).await.unwrap()).unwrap()
    }

    async fn undo(&self, m: &str, p: Value) -> Undone {
        serde_json::from_value(self.ask(m, p).await.unwrap()).unwrap()
    }

    fn send(&self, text: &str) {
        chats::send(&self.d, self.chat, text, false).unwrap();
    }

    async fn settled(&self) {
        for _ in 0..2400 {
            let s = self.d.db(|s| s.session(self.chat)).unwrap();
            if s.state != SessionState::Working {
                assert_eq!(s.state, SessionState::Idle, "{:?}", s.error);
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("still working");
    }

    async fn says(&self, text: &str) {
        self.send(text);
        self.settled().await;
    }

    async fn followed(&self, first: Value) -> ProofLook {
        let mut l: ProofLook = serde_json::from_value(first).unwrap();
        while l.running {
            let p = json!({"id": l.id, "seen": l.step});
            l = serde_json::from_value(self.ask(method::PROOF, p).await.unwrap()).unwrap();
        }
        l
    }
}

fn paths(r: &Review) -> Vec<&str> {
    r.files.iter().map(|f| f.path.as_str()).collect()
}

fn id(u: &Undone) -> i64 {
    match u {
        Undone::Done { id } => *id,
        u => panic!("{u:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn since_the_first_and_since_the_last_message() {
    let e = Env::new();
    // The user's own change from before counts for the last commit only.
    e.write("b.txt", "mine\n");
    e.says("put a.txt changed").await;
    e.says("put new.txt fresh").await;
    let r = e.look(json!({"since": "base"})).await;
    assert_eq!(r.files.len(), 3);
    let r = e.look(json!({"since": "chat"})).await;
    assert_eq!(r.note, None);
    let mut p = paths(&r);
    p.sort_unstable();
    assert_eq!(p, ["a.txt", "new.txt"]);
    let r = e.look(json!({"since": "answer"})).await;
    assert_eq!(paths(&r), ["new.txt"]);
    // An answer that goes on by itself is still the same answer.
    e.says("Go on where you left off.").await;
    let r = e.look(json!({"since": "answer"})).await;
    assert_eq!(paths(&r), ["new.txt"]);
    // Nothing of it shows in the repository.
    assert_eq!(git(&e.repo, &["stash", "list"]), "");
    assert_eq!(git(&e.repo, &["branch", "--list"]), "* main");
    assert_eq!(git(&e.repo, &["diff", "--cached", "--name-only"]), "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_without_git_takes_messages_too() {
    let e = Env::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let p = chats::add_project(&e.d, &path, None).await.unwrap();
    let chat =
        e.d.db(|s| s.add_session(p.id, SessionKind::Claude, "x"))
            .unwrap();
    let e = Env { chat: chat.id, ..e };
    e.says("put x.txt hello").await;
    let r = e.look(json!({"since": "answer"})).await;
    assert!(r.note.unwrap().contains("no git"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_change_is_taken_back_and_brought_back() {
    let e = Env::new();
    let text = "ONE|two|three|four|five|six|seven|eight|nine|TEN";
    e.says(&format!("put a.txt {text}\nput new.txt fresh"))
        .await;
    let after = e.read("a.txt");
    let r = e.look(json!({})).await;
    let a = r.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert_eq!(a.hunks.len(), 2);
    let p = json!({"version": r.version, "hunks": [a.hunks[1].id], "files": ["new.txt"]});
    let u = e.undo(method::UNDO, p.clone()).await;
    assert_eq!(
        e.read("a.txt"),
        "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n"
    );
    assert!(!e.repo.join("new.txt").exists());
    // The user hasn't seen the folder like this.
    assert_eq!(e.undo(method::UNDO, p).await, Undone::Changed);
    let again = e.undo(method::REDO, json!({"id": id(&u)})).await;
    assert_eq!(
        (e.read("a.txt"), e.read("new.txt")),
        (after, "fresh\n".into())
    );
    // And once more, from the bringing back.
    let last = e.undo(method::REDO, json!({"id": id(&again)})).await;
    assert!(e.read("a.txt").ends_with("nine\nten\n"));
    e.write("new.txt", "mine\n");
    assert_eq!(
        e.undo(method::REDO, json!({"id": id(&last)})).await,
        Undone::Changed
    );
    assert_eq!(e.read("new.txt"), "mine\n");
    let none = e.ask(method::UNDO, json!({"version": "x"})).await;
    assert_eq!(none.unwrap_err(), "Nothing is picked.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_goes_out_without_a_snapshot() {
    let e = Env::new();
    e.d.wait_for_snapshots(Duration::ZERO);
    e.says("put a.txt changed").await;
    assert_eq!(e.read("a.txt"), "changed\n");
    // It says that it can't tell, and shows it all.
    let r = e.look(json!({"since": "answer"})).await;
    let note = r.note.clone().unwrap();
    assert!(note.contains("too long"), "{note}");
    assert_eq!(paths(&r), ["a.txt"]);
    // A script came while nobody looked.
    let hooks = e.repo.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    std::fs::write(&hook, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    // The next message is noted, but the script isn't taken for the user's.
    e.d.wait_for_snapshots(Duration::from_secs(120));
    e.says("put new.txt fresh").await;
    let r = e.look(json!({"since": "answer"})).await;
    assert_eq!((r.note.as_deref(), paths(&r)), (None, vec!["new.txt"]));
    assert!(e.look(json!({"since": "chat"})).await.note.is_some());
    let r = e.look(json!({})).await;
    let p = json!({"version": r.version, "message": "x"});
    let (names, _) = held(e.ask(method::COMMIT, p).await);
    assert!(names[0].contains("pre-commit"), "{names:?}");
}

/// The scripts that hold a commit back, and what stands for them.
fn held(r: Result<Value, String>) -> (Vec<String>, String) {
    match serde_json::from_value(r.unwrap()).unwrap() {
        Committed::Hooks { names, print } => (names, print),
        c => panic!("{c:?}"),
    }
}

fn done(r: Result<Value, String>) -> String {
    match serde_json::from_value(r.unwrap()).unwrap() {
        Committed::Done { commit, .. } => commit,
        c => panic!("{c:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_done_while_an_agent_works() {
    let e = Env::new();
    e.write("a.txt", "mine\n");
    let r = e.look(json!({})).await;
    e.send("slow\nput b.txt agent");
    let p = json!({"version": r.version, "files": ["a.txt"]});
    assert_eq!(e.undo(method::UNDO, p.clone()).await, Undone::Busy);
    let c = json!({"version": r.version, "message": "x"});
    let c = e.ask(method::COMMIT, c).await.unwrap();
    assert_eq!(
        serde_json::from_value::<Committed>(c).unwrap(),
        Committed::Busy
    );
    e.settled().await;
    assert_eq!(e.read("a.txt"), "mine\n");
    assert_eq!(e.undo(method::UNDO, p).await, Undone::Changed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_of_what_was_picked() {
    let e = Env::new();
    e.says("put a.txt changed\nput b.txt changed").await;
    let r = e.look(json!({})).await;
    let p = json!({"version": r.version, "message": "Only a\n\nWhy.", "files": ["a.txt"]});
    let commit = done(e.ask(method::COMMIT, p.clone()).await);
    let said = git(
        &e.repo,
        &["log", "-1", "--format=%H%n%an%n%B", "--name-only"],
    );
    assert!(
        said.starts_with(&format!("{commit}\nAnn\nOnly a\n\nWhy.")),
        "{said}"
    );
    assert!(said.ends_with("a.txt"), "{said}");
    assert_eq!(git(&e.repo, &["status", "--porcelain"]), " M b.txt");
    let c = e.ask(method::COMMIT, p).await.unwrap();
    assert_eq!(
        serde_json::from_value::<Committed>(c).unwrap(),
        Committed::Changed
    );
    // A script that came after the agent began runs only when the user says so.
    let hook = e.repo.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho ran > ran.log\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let r = e.look(json!({})).await;
    let mut p = json!({"version": r.version, "message": "b"});
    let (names, print) = held(e.ask(method::COMMIT, p.clone()).await);
    assert_eq!(names, [".git/hooks/pre-commit"]);
    // Another one by now: "anyway" was about the first.
    std::fs::write(&hook, "#!/bin/sh\necho ran >> ran.log\n").unwrap();
    p["hooks"] = json!(print);
    p["hooks_seen"] = json!(true);
    let (_, now) = held(e.ask(method::COMMIT, p.clone()).await);
    assert_ne!(now, print);
    assert!(!e.repo.join("ran.log").exists());
    p["hooks"] = json!(now);
    done(e.ask(method::COMMIT, p).await);
    assert!(e.repo.join("ran.log").exists());
    assert_eq!(git(&e.repo, &["log", "-1", "--format=%s"]), "b");
    // From now on it is known.
    std::fs::remove_file(e.repo.join("ran.log")).unwrap();
    e.says("put b.txt again").await;
    let r = e.look(json!({})).await;
    let p = json!({"version": r.version, "message": "c"});
    done(e.ask(method::COMMIT, p).await);
}

impl Env {
    /// Leave a script that a commit runs in `dir`, which git's folder is in.
    fn hook(&self, git: &str, script: &str) {
        let hooks = self.repo.join(git).join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }

    /// The same service, with a new chat in another folder.
    fn at(&self, dir: &Path) -> i64 {
        let path = mellifer_sys::canonicalize(dir).unwrap();
        let path = path.to_string_lossy().into_owned();
        let s = self.d.db(|s| {
            let p = s.add_project("more", &path, None)?;
            s.add_session(p.id, SessionKind::Claude, "x")
        });
        s.unwrap().id
    }

    /// Change a file in the chat's folder and commit it.
    async fn commits(&self, seen: bool) -> Result<Value, String> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.says(&format!("put more.txt {n}")).await;
        let r = self.look(json!({})).await;
        let mut p = json!({"version": r.version, "message": "c"});
        if seen {
            p["hooks"] = json!(held(self.ask(method::COMMIT, p.clone()).await).1);
        }
        self.ask(method::COMMIT, p).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_planted_script_is_found_from_every_folder_of_the_repository() {
    let mut e = Env::new();
    e.says("put a.txt changed").await;
    // The agent leaves a script, and the user opens a folder in there.
    e.hook(".git", "exit 0");
    let two = e.repo.with_file_name("two");
    let to = two.to_string_lossy().into_owned();
    git(&e.repo, &["worktree", "add", "-q", &to]);
    std::fs::create_dir(e.repo.join("web")).unwrap();
    for dir in [e.repo.join("web"), two] {
        e.chat = e.at(&dir);
        let (names, _) = held(e.commits(false).await);
        assert!(names.contains(&".git/hooks/pre-commit".into()), "{names:?}");
    }
    // The user has looked: that is so for all of them.
    done(e.commits(true).await);
    e.chat = e.at(&e.repo.join("web"));
    done(e.commits(false).await);

    // A repository of its own, made where an agent worked before.
    let own = e.repo.join("own");
    std::fs::create_dir(&own).unwrap();
    git(&own, &["init", "-q"]);
    git(&own, &["config", "user.name", "Mallory"]);
    git(&own, &["config", "user.email", "m@example.com"]);
    e.chat = e.at(&own);
    held(e.commits(false).await);
    // One the user had all along is taken as it is.
    let mine = e.repo.with_file_name("mine");
    git(&e.repo, &["clone", "-q", ".", &mine.to_string_lossy()]);
    git(&mine, &["config", "user.name", "Ann"]);
    git(&mine, &["config", "user.email", "ann@example.com"]);
    e.chat = e.at(&mine);
    done(e.commits(false).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_says_that_it_waits_for_a_commit_and_can_be_stopped() {
    let e = Env::new();
    e.says("put a.txt changed").await;
    let go = e.repo.join("go");
    // The hook ends when the test says so.
    e.hook(
        ".git",
        "touch .git/began; while [ ! -f go ]; do sleep 0.1; done",
    );
    let r = e.look(json!({})).await;
    let p = json!({"version": r.version, "message": "c"});
    let (_, print) = held(e.ask(method::COMMIT, p).await);
    let p = json!({"review": {"of": "session", "id": e.chat}, "version": r.version,
        "message": "c", "hooks": print});
    let d = e.d.clone();
    let commit = tokio::spawn(async move { api::handle_async(&d, method::COMMIT, p).await });
    let began = std::time::Instant::now();
    while !e.repo.join(".git/began").exists() {
        assert!(began.elapsed() < Duration::from_secs(60), "no hook ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let busy = json!({"version": r.version, "files": ["a.txt"]});
    assert_eq!(e.undo(method::UNDO, busy).await, Undone::Busy);
    let started = std::time::Instant::now();
    e.send("put b.txt never");
    let feed = || async {
        let m = mellifer_protocol::method::SESSION_EVENTS;
        let p = json!({"id": e.chat, "after_seq": 0, "limit": 500});
        api::handle_async(&e.d, m, p).await.unwrap()
    };
    loop {
        let f = feed().await;
        if f["activity"]["doing"] == "waiting" {
            let what = f["activity"]["target"].as_str().unwrap();
            assert!(what.contains("commit"), "{what}");
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "{f}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    chats::stop(&e.d, e.chat);
    e.settled().await;
    assert!(!go.exists() && !commit.is_finished());
    assert_eq!(e.read("b.txt"), "b\n");
    std::fs::write(&go, "").unwrap();
    let done = commit.await.unwrap().unwrap();
    assert_eq!(done["state"], "done");
    // The next message goes through.
    e.says("put b.txt later").await;
    assert_eq!(e.read("b.txt"), "later\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshots_go_with_their_chat() {
    let e = Env::new();
    e.write("notes.txt", "never committed\n");
    e.says("put a.txt changed").await;
    e.look(json!({"since": "chat"})).await;
    assert_eq!(git(&e.repo, &["for-each-ref"]).lines().count(), 1);
    let shelf = e.d.config().home.join("snapshots");
    let left = |d: &str| {
        let all = std::fs::read_dir(shelf.join(d)).into_iter().flatten();
        all.count()
    };
    assert_eq!((left("chats"), left("trees")), (1, 1));
    chats::remove(&e.d, e.chat).unwrap();
    for _ in 0..200 {
        if left("chats") + left("trees") + left("now") == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{} {} {}", left("chats"), left("trees"), left("now"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_that_the_service_did_not_finish_is_told() {
    let e = Env::new();
    let dir = e.d.config().home.join("snapshots/moving");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(e.chat.to_string());
    std::fs::write(&file, "fast").unwrap();
    let serving = tokio::spawn(e.d.clone().serve(Duration::from_secs(1)));
    for _ in 0..200 {
        if !file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let events = e.d.db(|s| s.session_events(e.chat, 0, 100)).unwrap();
    let all: Vec<_> = events
        .iter()
        .filter(|e| e.json.contains("Not moved"))
        .collect();
    assert_eq!(all.len(), 1);
    assert!(
        all[0].json.contains("Move it to fast again"),
        "{}",
        all[0].json
    );
    e.d.request_shutdown();
    serving.await.unwrap().unwrap();
}

/// What a move left that was killed, when somebody saved a file since.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_tells_once_of_a_move_that_was_cut_off() {
    let e = Env::new();
    let top = git(&e.repo, &["rev-parse", "--show-toplevel"]);
    let at = e.d.config().home.join("snapshots/carry/some");
    std::fs::create_dir_all(at.join("kept-1")).unwrap();
    std::fs::write(at.join("kept-1/a.txt"), "old").unwrap();
    std::fs::write(
        at.join("kept-1.txt"),
        format!("{top}\nWhat a.txt is now stays"),
    )
    .unwrap();
    let told = async || {
        let p = json!({"id": e.chat, "after_seq": 0, "limit": 100});
        let r = api::handle_async(&e.d, mellifer_protocol::method::SESSION_EVENTS, p).await;
        let r = r.map_err(|e| e.message).unwrap().to_string();
        r.matches("What a.txt is now stays").count()
    };
    for _ in 0..200 {
        if told().await > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for _ in 0..10 {
        assert_eq!(told().await, 1);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let missing = e.look(json!({})).await.note.unwrap_or_default();
    assert!(missing.contains("What a.txt is now stays"), "{missing}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tests_with_and_without_the_change() {
    let e = Env::new();
    // What finds a word in a file on this computer, and fails when it can't.
    let find = if cfg!(windows) { "findstr" } else { "grep" };
    let says = match cfg!(windows) {
        true => "|| (echo 1 failed& exit 1)",
        false => "|| { echo 1 failed; exit 1; }",
    };
    e.says("put a.txt fixed\nput test_a.txt x").await;
    let folder = git(&e.repo, &["status", "--porcelain"]);
    let prove = |c: String| e.ask(method::PROVE, json!({"command": c}));
    let l = e
        .followed(prove(format!("{find} fixed a.txt {says}")).await.unwrap())
        .await;
    assert_eq!(
        (l.with_change, l.without_change),
        (Some(true), Some(false)),
        "{l:?}"
    );
    let good = l.verdict;
    assert!(good.contains("fail without it"), "{good}");
    // Without a word of a test, that isn't said.
    let l = e
        .followed(prove(format!("{find} fixed a.txt")).await.unwrap())
        .await;
    assert_eq!((l.with_change, l.without_change), (Some(true), None));
    assert!(l.verdict.contains("doesn't show"), "{}", l.verdict);
    let l = e
        .followed(prove(format!("{find} b b.txt")).await.unwrap())
        .await;
    assert_eq!((l.with_change, l.without_change), (Some(true), Some(true)));
    assert!(
        l.verdict.contains("prove nothing about it"),
        "{}",
        l.verdict
    );
    let l = e
        .followed(prove(format!("{find} nope a.txt")).await.unwrap())
        .await;
    assert_eq!((l.with_change, l.without_change), (Some(false), None));
    assert_eq!(git(&e.repo, &["status", "--porcelain"]), folder);
    assert_eq!(e.read("a.txt"), "fixed\n");
    // It can be stopped.
    let long = if cfg!(windows) {
        "ping -n 600 127.0.0.1"
    } else {
        "sleep 600"
    };
    let first: ProofLook = serde_json::from_value(prove(long.into()).await.unwrap()).unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let p = json!({"id": first.id, "stop": true});
    let l = e.followed(e.ask(method::PROOF, p).await.unwrap());
    // Long before its end; how soon depends on how busy the machine is.
    let l = tokio::time::timeout(Duration::from_secs(120), l)
        .await
        .unwrap();
    assert_eq!((l.verdict.as_str(), l.error), ("Stopped.", None));
    // What can't be told apart is said, and nothing runs.
    e.says("put mock_a.txt x").await;
    let l = e.followed(prove("exit 0".into()).await.unwrap()).await;
    assert!(l.error.unwrap().contains("mock_a.txt") && l.with_change.is_none());
}

/// The part that is shown doesn't say that it is one; the file does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_look_reads_the_whole_file_for_secrets() {
    let e = Env::new();
    let names = ["ash", "bay", "elm", "fir", "oak", "yew", "fig", "box"];
    let tree = |last: &str| {
        let all: String = names.iter().map(|n| format!("  {n}: green\n")).collect();
        format!("kind: Secret\nstringData:\n{all}  colour: {last}\n")
    };
    e.write("k.yaml", &tree("blue"));
    git(&e.repo, &["add", "-A"]);
    git(&e.repo, &["commit", "-qm", "k"]);
    e.write("k.yaml", &tree("red"));
    let ask = e.ask(method::SECOND_LOOK, json!({"agent": "claude"}));
    let l = e.followed(ask.await.unwrap()).await;
    let asked = std::fs::read_to_string(e.repo.parent().unwrap().join("asked.txt")).unwrap();
    assert!(asked.contains("=== k.yaml (changed)"), "{asked}");
    for bad in ["green", "blue", "colour: red"] {
        assert!(!asked.contains(bad), "{bad}: {asked}");
    }
    assert!(
        l.verdict.contains("lines that look like a password"),
        "{l:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_look_brings_remarks_and_its_cost() {
    let e = Env::new();
    e.write("a.txt", "one\nTWO\nthree\n");
    let ask = || e.ask(method::SECOND_LOOK, json!({"agent": "claude"}));
    let l = e.followed(ask().await.unwrap()).await;
    assert_eq!(
        (l.verdict.as_str(), &l.error),
        ("Claude has 2 remarks.", &None)
    );
    let r = e.look(json!({})).await;
    let c: Vec<_> = r
        .comments
        .iter()
        .map(|c| (c.line, &c.text[..], c.by_agent))
        .collect();
    assert_eq!(c[0], (Some(2), "Too loud.", true));
    assert_eq!(
        c[1],
        (
            Some(1),
            "(About line 77, which is not among these changes.) Far off.",
            true
        )
    );
    let s = e.d.db(|s| s.session(e.chat)).unwrap();
    assert!((s.cost_usd - 0.5).abs() < 1e-9);
    assert_eq!(e.read("a.txt"), "one\nTWO\nthree\n");
    // The plan is used up: it says so, and doesn't come back by itself.
    e.write("limit", "");
    let l = e.followed(ask().await.unwrap()).await;
    assert!(
        l.error
            .unwrap()
            .starts_with("Your Claude usage limit is used up.")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn part_of_a_goal_is_taken_back() {
    let e = Env::new();
    let goal = e.d.db(|s| {
        let c = s.add_crew(&NewCrew::new("c", &e.repo))?;
        s.create_goal(c.id, "make it loud", None, 1.0)
    });
    let goal = goal.unwrap().id;
    git(&e.repo, &["checkout", "-q", "-b", "goal/1-loud"]);
    e.write("a.txt", "loud\n");
    e.write("b.txt", "loud\n");
    git(&e.repo, &["commit", "-qam", "loud"]);
    e.d.db(|s| s.set_goal_branch(goal, "goal/1-loud")).unwrap();
    git(&e.repo, &["checkout", "-q", "main"]);
    let r = e.look(json!({"goal": goal})).await;
    let p = json!({"goal": goal, "version": r.version, "files": ["a.txt"]});
    // Not while the branch is open somewhere: its files would stay behind.
    git(&e.repo, &["checkout", "-q", "goal/1-loud"]);
    let no = e.ask(method::UNDO, p.clone()).await.unwrap_err();
    assert!(no.contains("is open in"), "{no}");
    git(&e.repo, &["checkout", "-q", "main"]);
    let u = e.undo(method::UNDO, p.clone()).await;
    let show = |f: &str| git(&e.repo, &["show", &format!("goal/1-loud:{f}")]);
    assert!(show("a.txt").starts_with("one\n") && show("b.txt") == "loud");
    assert_eq!(
        git(&e.repo, &["rev-list", "--count", "main..goal/1-loud"]),
        "2"
    );
    assert_eq!(e.undo(method::UNDO, p).await, Undone::Changed);
    let u = e.undo(method::REDO, json!({"id": id(&u)})).await;
    assert_eq!(show("a.txt"), "loud");
    // Somebody's commit on top is not taken away.
    git(&e.repo, &["checkout", "-q", "goal/1-loud"]);
    git(&e.repo, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
    git(&e.repo, &["checkout", "-q", "main"]);
    assert_eq!(
        e.undo(method::REDO, json!({"id": id(&u)})).await,
        Undone::Changed
    );
    assert_eq!(git(&e.repo, &["status", "--porcelain"]), "");
    let no = e
        .ask(
            method::COMMIT,
            json!({"goal": goal, "version": "x", "message": "m"}),
        )
        .await;
    assert!(no.unwrap_err().contains("committed already"));
}
