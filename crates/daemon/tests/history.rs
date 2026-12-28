//! Chats from outside Mellifer: found, brought in, gone on with and taken out.
//! Made-up histories and a fake `claude`; nobody's own files are looked at.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use mellifer_core::{Id, SessionKind};
use mellifer_daemon::history::files::Places;
use mellifer_daemon::{Config, Daemon, api};
use mellifer_protocol::start::{AgentReady, Earlier, Elsewhere, Looked, Open};
use serde_json::{Value, json};

#[path = "fake/agent.rs"]
mod talks;

/// Answers what Mellifer asks about itself. As a chat it writes what is said to
/// its own file (named in `file`) as well, like the real one.
const FAKE: &str = r##"use std::io::Write;
fn main() {
    let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let add = |p: &std::path::Path, t: &str| {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap();
        writeln!(f, "{t}").unwrap();
    };
    let args = std::env::args().skip(1).collect::<Vec<_>>().join(" ").replace('\n', " ");
    add(&dir.join("args.log"), &args);
    match args.as_str() {
        "--version" => return println!("2.1.211 (Claude Code)"),
        "auth status --help" => return println!("Usage: claude auth status [options]"),
        "auth status" => {
            println!("somebody@example.com");
            std::process::exit(dir.join("signed-out").exists() as i32);
        }
        "agents --json" => {
            let all = std::fs::read_to_string(dir.join("open")).unwrap_or("[]".into());
            return println!("{all}");
        }
        _ => {}
    }
    let says = r#"{"type":"assistant","uuid":"new","sessionId":"@ID@","message":{"role":"assistant","content":[{"type":"text","text":"went on here"}]}}"#;
    let id = args.split(['=', ' ']).skip_while(|a| *a != "--resume").nth(1).unwrap_or("new");
    let says = says.replace("@ID@", id);
    if let Ok(f) = std::fs::read_to_string(dir.join("file")) {
        let f = std::path::PathBuf::from(f);
        add(&f, r#"{"type":"user","uuid":"mine","entrypoint":"sdk-cli","message":{"role":"user","content":"go on"}}"#);
        add(&f, &says);
    }
    println!("{}", r#"{"type":"system","subtype":"init","session_id":"@ID@"}"#.replace("@ID@", id));
    println!("{says}");
    println!("{}", r#"{"type":"result","subtype":"success","is_error":false,"result":"x","session_id":"@ID@","total_cost_usd":0.25,"num_turns":1,"duration_ms":1,"permission_denials":[]}"#.replace("@ID@", id));
}
"##;

fn fake(dir: &Path) -> PathBuf {
    use std::sync::OnceLock;
    static ONE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, built) = ONE.get_or_init(|| {
        let tmp = tempfile::tempdir().unwrap();
        let name = format!("fake{}", std::env::consts::EXE_SUFFIX);
        let (src, exe) = (tmp.path().join("fake.rs"), tmp.path().join(name));
        std::fs::write(&src, FAKE).unwrap();
        let mut c = std::process::Command::new("rustc");
        c.arg("--edition=2021").arg(&src).arg("-o").arg(&exe);
        assert!(c.status().unwrap().success());
        (tmp, exe)
    });
    std::fs::create_dir_all(dir).unwrap();
    let exe = dir.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(built, &exe).unwrap();
    exe
}

struct Env {
    tmp: tempfile::TempDir,
    at: PathBuf,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let at = mellifer_sys::canonicalize(tmp.path()).unwrap();
    for d in [
        "claude/projects",
        "codex/sessions/2026/12/01",
        "home",
        "ours",
    ] {
        std::fs::create_dir_all(at.join(d)).unwrap();
    }
    fake(&at.join("bin"));
    Env { tmp, at }
}

const DAY: u64 = 86_400;

impl Env {
    fn daemon(&self) -> Daemon {
        let home = self.at.join("ours");
        let d = Daemon::new(Config {
            socket: home.join("d.sock"),
            db: home.join("mellifer.db"),
            home: home.clone(),
            claude_bin: self
                .at
                .join("bin")
                .join(format!("claude{}", std::env::consts::EXE_SUFFIX)),
            codex_bin: "codex-not-used".into(),
            gh_bin: "gh-not-used".into(),
            ssh_bin: "ssh-not-used".into(),
            max_live: 2,
            tick: Duration::from_millis(50),
            keep_awake: false,
            ssh_mux: false,
            box_link: None,
            auto_ports: false,
        })
        .unwrap();
        d.read_history_from(Places {
            claude: self.at.join("claude/projects"),
            codex: self.at.join("codex/sessions"),
            home: Some(self.at.join("home")),
            ours: home,
        });
        d
    }

    fn folder(&self, name: &str) -> PathBuf {
        let p = self.at.join("home").join(name);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// A chat of claude, last written `days` ago.
    fn claude(&self, id: &str, cwd: &Path, says: &[&str], days: u64) -> PathBuf {
        let dir = cwd
            .to_string_lossy()
            .replace(|c: char| !c.is_alphanumeric(), "-");
        let dir = self.at.join("claude/projects").join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{id}.jsonl"));
        let mut text = String::new();
        for (n, t) in says.iter().enumerate() {
            text += &said(id, cwd, n, t, days);
        }
        std::fs::write(&file, text).unwrap();
        aged(&file, days * DAY);
        file
    }

    fn codex(&self, id: &str, cwd: &Path, source: Value, days: u64) -> PathBuf {
        let file = self
            .at
            .join(format!("codex/sessions/2026/12/01/rollout-1-{id}.jsonl"));
        let at = stamp(days);
        let line = |k: &str, p: Value| {
            json!({"timestamp": at, "type": k, "payload": p}).to_string() + "\n"
        };
        let text = line(
            "session_meta",
            json!({"id": id, "cwd": cwd, "source": source}),
        ) + &line(
            "event_msg",
            json!({"type": "user_message", "message": "codex cups"}),
        ) + &line(
            "event_msg",
            json!({"type": "agent_message", "message": "done"}),
        );
        std::fs::write(&file, text).unwrap();
        aged(&file, days * DAY);
        file
    }

    /// Everything in the agents' folders, to see that none of it changes.
    fn all(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut dirs = vec![self.at.join("claude"), self.at.join("codex")];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                match e.path().is_dir() {
                    true => dirs.push(e.path()),
                    false => out.push((e.path(), std::fs::read(e.path()).unwrap())),
                }
            }
        }
        out.sort();
        out
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.at.join("bin/args.log")).unwrap_or_default()
    }
}

fn aged(file: &Path, secs: u64) {
    let f = std::fs::OpenOptions::new().write(true).open(file).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

fn stamp(days: u64) -> String {
    let t = chrono::Utc::now() - chrono::Duration::days(days as i64);
    t.format("%Y-%m-%dT%H:%M:%S.000Z").to_string()
}

/// The user's and the agent's lines in turns.
fn said(id: &str, cwd: &Path, n: usize, text: &str, days: u64) -> String {
    let (who, content) = match n % 2 {
        0 => ("user", json!(text)),
        _ => ("assistant", json!([{"type": "text", "text": text}])),
    };
    json!({"type": who, "uuid": format!("{id}-{n}"), "sessionId": id, "cwd": cwd,
        "entrypoint": "cli", "timestamp": stamp(days),
        "message": {"role": who, "content": content}})
    .to_string()
        + "\n"
}

async fn call<T: serde::de::DeserializeOwned>(d: &Daemon, m: &str, p: Value) -> T {
    let r = api::handle_async(d, m, p).await;
    let r = r.unwrap_or_else(|e| panic!("{m}: {}", e.message));
    serde_json::from_value(r).unwrap()
}

async fn bring(d: &Daemon, paths: &[&Path]) -> Vec<Id> {
    let r: Vec<Value> = call(d, "history.bring", json!({"paths": paths})).await;
    until(|| {
        d.db(|s| Ok(s.history_wanted()?.iter().all(|w| w.1)))
            .unwrap()
    })
    .await;
    r.iter().map(|p| p["id"].as_i64().unwrap()).collect()
}

async fn until(f: impl Fn() -> bool) {
    for _ in 0..1200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("it never came");
}

fn texts(d: &Daemon, id: Id) -> Vec<String> {
    let all = d.db(|s| s.session_events(id, 0, 9999)).unwrap();
    let all = all
        .iter()
        .map(|e| serde_json::from_str::<Value>(&e.json).unwrap());
    all.flat_map(|e| mellifer_core::said::parts(&e))
        .map(|p| match p {
            mellifer_core::said::Said::User(t) => format!("you: {t}"),
            mellifer_core::said::Said::Agent(t) => t,
            p => format!("{p:?}"),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn projects_are_found_by_the_chats_in_them() {
    let e = env();
    let shop = e.folder("dev/shop");
    std::fs::create_dir_all(shop.join(".git/worktrees/blue")).unwrap();
    std::fs::create_dir_all(shop.join("web")).unwrap();
    std::fs::create_dir_all(e.folder("dev/new").join(".git")).unwrap();
    let tree = e.folder("trees/blue");
    let link = format!("gitdir: {}\n", shop.join(".git/worktrees/blue").display());
    std::fs::write(tree.join(".git"), link).unwrap();
    let notes = e.folder("notes");

    e.claude("a", &shop, &["hi", "yo"], 3);
    e.claude("b", &shop.join("web"), &["hi", "yo"], 40);
    e.claude("c", &tree, &["hi", "yo"], 2);
    e.claude("d", &e.at.join("home/deleted"), &["hi", "yo"], 2);
    e.claude("e", &e.at.join("home"), &["hi", "yo"], 2);
    e.claude("f", &notes, &["hi", "yo"], 1);
    e.codex("g", &shop, json!("cli"), 2);
    e.codex("h", &shop, json!("exec"), 2);
    // What claude puts beside the chats, and what isn't JSON at all.
    let dir = e.claude("i", &shop, &[], 1).parent().unwrap().to_path_buf();
    std::fs::write(dir.join("a.orphaned-1.jsonl"), "{}").unwrap();
    std::fs::create_dir_all(dir.join("a/subagents")).unwrap();
    std::fs::write(dir.join("a/subagents/x.jsonl"), "{}").unwrap();
    std::fs::write(dir.join("junk.jsonl"), [0xff, 0x00, b'\n', b'{']).unwrap();

    let d = e.daemon();
    let found: Looked = call(&d, "history.look", json!({})).await;
    let brief: Vec<_> = found
        .projects
        .iter()
        .map(|p| (p.name.as_str(), p.claude, p.codex, p.git))
        .collect();
    assert_eq!(
        brief,
        [
            ("notes", 1, 0, false),
            ("shop", 3, 1, true),
            ("new", 0, 0, true)
        ]
    );
    assert_eq!(found.gone, 2, "the home folder is no project");
    assert_eq!(found.read.len(), 2);
    assert!(d.db(|s| s.projects()).unwrap().is_empty(), "only looked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chats_come_in_once_with_everything_and_leave_again() {
    let e = env();
    let shop = e.folder("shop");
    let other = e.folder("other");
    e.claude("new", &shop, &["blue cups", "they are blue"], 2);
    let old = e.claude("old", &shop, &["red plates", "they are red"], 90);
    // A line nobody knows, one that is cut off, one that is very odd.
    let mut f = std::fs::OpenOptions::new().append(true).open(&old).unwrap();
    f.write_all(b"{\"type\":\"tomorrow\"}\n\xff\xfe\n[1]\n{\"type\":\"user\",\"mess")
        .unwrap();
    drop(f);
    aged(&old, 90 * DAY);
    e.claude("elsewhere", &other, &["not wanted"], 1);
    e.codex("thr", &shop, json!("vscode"), 5);
    let files = e.all();

    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    let p = bring(&d, &[&shop]).await[0];
    let list = async |d: &Daemon| -> Vec<Earlier> {
        call(d, "history.list", json!({"project_id": p})).await
    };
    let all = list(&d).await;
    let brief: Vec<_> = all
        .iter()
        .map(|e| (e.title.as_str(), e.kind, e.listed))
        .collect();
    assert_eq!(
        brief,
        [
            ("blue cups", SessionKind::Claude, true),
            ("codex cups", SessionKind::Codex, true),
            ("red plates", SessionKind::Claude, false)
        ]
    );
    assert_eq!(texts(&d, all[2].id), ["you: red plates", "they are red"]);
    assert_eq!(d.db(|s| s.sessions()).unwrap().len(), 2);
    let codex = d.db(|s| s.session(all[1].id)).unwrap();
    assert_eq!(codex.agent_session.as_deref(), Some("thr"));
    let hits: Value = call(&d, "chats.search", json!({"text": "plates"})).await;
    assert_eq!(hits["chats"][0]["title"], "red plates");
    let status: Value = call(&d, "status", json!({})).await;
    assert_eq!(status["history"]["projects"][p.to_string()], 3);
    assert_eq!(status["history"]["skipped"], 4);
    assert_eq!(status["unread"], json!([]));
    assert_eq!(status["today_usd"], 0.0);

    // Again: nothing doubled, and one the user deleted stays away.
    let _: bool = call(&d, "session.remove", json!({"id": all[0].id})).await;
    bring(&d, &[&shop]).await;
    let again = list(&d).await;
    assert_eq!(again.len(), 2);
    assert_eq!(texts(&d, all[2].id).len(), 2);

    let n: usize = call(&d, "history.take_out", json!({})).await;
    assert_eq!((n, list(&d).await.len()), (2, 0));
    until(|| !d.db(|s| s.purging()).unwrap()).await;
    let hits: Value = call(&d, "chats.search", json!({"text": "plates"})).await;
    assert_eq!(hits["chats"], json!([]));
    // And all of it again, also the deleted one.
    bring(&d, &[&shop]).await;
    assert_eq!(list(&d).await.len(), 3);
    assert_eq!(e.all(), files, "the agents' files are as they were");
    assert!(!e.log().contains("-p"), "no agent was started: {}", e.log());
    srv.abort();
    let _keep = e.tmp;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_stopped_in_the_middle_finishes_later() {
    let e = env();
    let shop = e.folder("shop");
    let many: Vec<String> = (0..1500).map(|n| format!("line {n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for n in 0..4 {
        e.claude(&format!("c{n}"), &shop, &many, n + 1);
    }
    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    let _: Vec<Value> = call(&d, "history.bring", json!({"paths": [&shop]})).await;
    let made = |d: &Daemon| -> i64 {
        d.db(|s| Ok(s.imports()?.iter().map(|i| i.made).sum()))
            .unwrap()
    };
    until(|| made(&d) > 1600).await;
    d.request_shutdown();
    srv.await.unwrap().unwrap();
    let half = made(&d);
    assert!(half < 6000, "it was over too soon to tell: {half}");
    drop(d);

    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    until(|| {
        d.db(|s| Ok(s.history_wanted()?.iter().all(|w| w.1)))
            .unwrap()
    })
    .await;
    for i in d.db(|s| s.imports()).unwrap() {
        let t = texts(&d, i.session_id.unwrap());
        assert_eq!(t.len(), 1500, "{}", i.agent_session);
        assert_eq!((&t[0][..], &t[1499][..]), ("you: line 0", "line 1499"));
    }
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_goes_on_in_the_same_session_and_never_twice_at_once() {
    let e = env();
    let shop = e.folder("shop");
    let file = e.claude("s-1", &shop, &["first", "one"], 2);
    std::fs::write(e.at.join("bin/file"), file.to_str().unwrap()).unwrap();
    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    bring(&d, &[&shop]).await;
    let id = d.db(|s| s.imports()).unwrap()[0].session_id.unwrap();

    // It is open in claude's own window: nothing is started, nothing is lost.
    std::fs::write(
        e.at.join("bin/open"),
        r#"[{"sessionId":"s-1","status":"idle"}]"#,
    )
    .unwrap();
    let r: Elsewhere = call(&d, "history.elsewhere", json!({"id": id})).await;
    assert_eq!(r.open, Open::Yes);
    let send = json!({"id": id, "text": "go on"});
    let r = api::handle_async(&d, "session.send", send.clone()).await;
    assert!(r.unwrap_err().message.contains("another window"));
    assert_eq!(texts(&d, id), ["you: first", "one"]);

    // There it went on for a while, and was closed.
    std::fs::remove_file(e.at.join("bin/open")).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    f.write_all((said("s-1", &shop, 2, "second", 1) + &said("s-1", &shop, 3, "two", 1)).as_bytes())
        .unwrap();
    drop(f);
    let r = api::handle_async(&d, "session.send", send.clone()).await;
    assert!(r.is_err(), "it was written to this very moment");
    aged(&file, 600);
    let _: Value = call(&d, "session.send", send.clone()).await;
    until(|| texts(&d, id).iter().any(|t| t == "went on here")).await;
    until(|| d.db(|s| Ok(s.import_of(id)?.unwrap().size)).unwrap() > 0).await;
    let whole = [
        "you: first",
        "one",
        "you: second",
        "two",
        "you: go on",
        "went on here",
    ];
    assert_eq!(texts(&d, id), whole);
    assert!(
        e.log().contains("--resume=s-1") || e.log().contains("--resume s-1"),
        "{}",
        e.log()
    );

    // What we wrote ourselves isn't somebody else's, and isn't new.
    let r: Elsewhere = call(&d, "history.elsewhere", json!({"id": id})).await;
    assert_eq!(r.open, Open::No);
    let _: Value = call(&d, "history.open", json!({"id": id})).await;
    bring(&d, &[&shop]).await;
    assert_eq!(texts(&d, id), whole);
    // The user's own by now: it stays when the others go.
    let n: usize = call(&d, "history.take_out", json!({})).await;
    assert_eq!(n, 0);
    assert_eq!(texts(&d, id).len(), 6);
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agents_say_themselves_whether_they_are_ready() {
    let e = env();
    let d = e.daemon();
    let all: Vec<AgentReady> = call(&d, "start.agents", json!({})).await;
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].version.as_deref(), Some("2.1.211"));
    assert_eq!(all[0].signed_in, Some(true));
    assert!(all[0].is_ready() && !all[1].is_ready());
    assert!(all[1].path.is_none() && all[1].install.contains("chatgpt.com/codex"));
    assert!(!serde_json::to_string(&all).unwrap().contains("somebody@"));
    std::fs::write(e.at.join("bin/signed-out"), "").unwrap();
    let all: Vec<AgentReady> = call(&d, "start.agents", json!({})).await;
    assert_eq!((all[0].signed_in, all[0].is_ready()), (Some(false), false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sample_is_made_once() {
    let e = env();
    let d = e.daemon();
    let p: Value = call(&d, "start.sample", json!({})).await;
    let page = PathBuf::from(p["path"].as_str().unwrap()).join("index.html");
    std::fs::write(&page, "mine now").unwrap();
    let again: Value = call(&d, "start.sample", json!({})).await;
    assert_eq!(again["id"], p["id"]);
    assert_eq!(std::fs::read_to_string(page).unwrap(), "mine now");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_database_gets_smaller_when_chats_go() {
    let e = env();
    let shop = e.folder("shop");
    let long = "cups ".repeat(8000);
    let many: Vec<&str> = vec![&long; 100];
    for n in 0..3 {
        e.claude(&format!("c{n}"), &shop, &many, n + 1);
    }
    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    bring(&d, &[&shop]).await;
    let db = e.at.join("ours/mellifer.db");
    let size = || std::fs::metadata(&db).unwrap().len();
    until(|| size() > 10_000_000).await;
    let n: usize = call(&d, "history.take_out", json!({})).await;
    assert_eq!(n, 3);
    until(|| size() < 1_000_000).await;
    srv.abort();
}

fn grow(file: &Path, lines: &[String]) {
    let mut f = std::fs::OpenOptions::new().append(true).open(file).unwrap();
    f.write_all(lines.concat().as_bytes()).unwrap();
}

async fn send(d: &Daemon, id: Id, text: &str) -> Result<(), String> {
    let r = api::handle_async(d, "session.send", json!({"id": id, "text": text})).await;
    r.map(|_| ()).map_err(|e| e.message)
}

fn chat(d: &Daemon) -> Id {
    d.db(|s| s.imports()).unwrap()[0].session_id.unwrap()
}

async fn answered(d: &Daemon, id: Id, times: usize) {
    let n = || {
        let all = texts(d, id);
        all.iter().filter(|t| *t == "went on here").count()
    };
    until(|| n() == times).await;
    until(|| d.db(|s| Ok(s.import_of(id)?.unwrap().size)).unwrap() > 0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_said_after_the_service_died_is_shown_once() {
    let e = env();
    let shop = e.folder("shop");
    let file = e.claude("c1", &shop, &["blue cups", "they are blue"], 2);
    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    bring(&d, &[&shop]).await;
    let id = chat(&d);
    // The user asked, half of the answer was there, and the service died.
    let half = said("c1", &shop, 3, "half", 0);
    d.db(|s| {
        let asked = json!({"type": "mellifer_user", "text": "go on ", "attachments": []});
        s.append_session_event(id, &asked.to_string(), 0.0)?;
        s.import_went_on(id)?;
        s.append_session_event(id, half.trim(), 0.0)
    })
    .unwrap();
    grow(
        &file,
        &[
            said("c1", &shop, 2, "go on", 0),
            half,
            said("c1", &shop, 5, "the other half", 0),
            // Later in claude's own window, the same words among them.
            said("c1", &shop, 6, "go on", 0),
            said("c1", &shop, 7, "half", 0),
            said("c1", &shop, 9, "important", 0),
        ],
    );
    aged(&file, 3 * 3600);
    let whole = [
        "you: blue cups",
        "they are blue",
        "you: go on",
        "half",
        "the other half",
        "you: go on",
        "half",
        "important",
    ];
    let open = async || {
        let _: Value = call(&d, "history.open", json!({"id": id})).await;
    };
    tokio::join!(open(), open(), open());
    assert_eq!(texts(&d, id), whole);
    open().await;
    bring(&d, &[&shop]).await;
    assert_eq!(texts(&d, id), whole);
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_what_somebody_said_means_another_window() {
    let e = env();
    let shop = e.folder("shop");
    let file = e.claude("c1", &shop, &["blue cups", "they are blue"], 2);
    std::fs::write(e.at.join("bin/file"), file.to_str().unwrap()).unwrap();
    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    bring(&d, &[&shop]).await;
    let id = chat(&d);
    send(&d, id, "go on").await.unwrap();
    answered(&d, id, 1).await;
    // Claude's own lines, a moment after its answer.
    let own = [
        json!({"type": "last-prompt", "sessionId": "c1"}),
        json!({"type": "file-history-snapshot", "messageId": "x", "snapshot": {}}),
        json!({"type": "summary", "summary": "Blue cups"}),
        json!({"type": "not-known-yet"}),
        json!({"type": "system", "subtype": "turn_duration", "uuid": "t"}),
    ];
    grow(&file, &own.map(|l| l.to_string() + "\n"));
    let r: Elsewhere = call(&d, "history.elsewhere", json!({"id": id})).await;
    assert_eq!(r.open, Open::No, "{}", r.text);
    // The fake gives all its lines the same names, and a name counts once.
    let text = std::fs::read_to_string(&file).unwrap();
    let text = text.replace("\"mine\"", "\"m1\"");
    std::fs::write(&file, text.replace("\"new\"", "\"n1\"")).unwrap();
    send(&d, id, "go on").await.unwrap();
    answered(&d, id, 2).await;
    let before = texts(&d, id);
    assert_eq!(before.len(), 6, "{before:?}");
    // Now somebody does.
    grow(&file, &[said("c1", &shop, 20, "said there", 0)]);
    let r = send(&d, id, "go on").await;
    assert!(r.unwrap_err().contains("another window"));
    aged(&file, 600);
    send(&d, id, "go on").await.unwrap();
    answered(&d, id, 3).await;
    let after = texts(&d, id);
    assert_eq!(
        after[6..],
        ["you: said there", "you: go on", "went on here"]
    );
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chat_that_was_just_written_to_is_not_taken_out() {
    for ms in [0, 0, 5, 20, 60, 150] {
        let e = env();
        let shop = e.folder("shop");
        e.claude("a", &shop, &["one", "two"], 2);
        let d = e.daemon();
        let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
        bring(&d, &[&shop]).await;
        let id = chat(&d);
        send(&d, id, "go on").await.unwrap();
        tokio::time::sleep(Duration::from_millis(ms)).await;
        let n: usize = call(&d, "history.take_out", json!({})).await;
        assert_eq!(n, 0, "after {ms} ms");
        answered(&d, id, 1).await;
        assert_eq!(texts(&d, id).len(), 4);
        srv.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_that_stays_ready_is_no_other_window() {
    let e = env();
    talks::agent(&e.at.join("bin"), "claude");
    let shop = e.folder("shop");
    let file = e.claude("c1", &shop, &["blue cups", "they are blue"], 2);
    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    bring(&d, &[&shop]).await;
    let id = chat(&d);
    let starts = || {
        let all = std::fs::read_to_string(e.at.join("bin/starts.log")).unwrap_or_default();
        all.lines().filter(|l| l.contains("--resume")).count()
    };
    let say = async |t: &str, times: usize| {
        send(&d, id, t).await.unwrap();
        until(|| texts(&d, id).iter().filter(|t| *t == "done").count() == times).await;
        until(|| d.db(|s| Ok(s.import_of(id)?.unwrap().size)).unwrap() > 0).await;
    };
    let is_open = async || -> Open {
        let r: Elsewhere = call(&d, "history.elsewhere", json!({"id": id})).await;
        r.open
    };
    say("hello", 1).await;
    // It writes a little later than it answers.
    let own = json!({"type": "last-prompt", "sessionId": "c1"}).to_string() + "\n";
    let hello = said("c1", &shop, 2, "hello", 0);
    grow(&file, &[hello, said("c1", &shop, 3, "done", 0), own]);
    assert_eq!(is_open().await, Open::No);
    say("more", 2).await;
    assert_eq!(starts(), 1, "it is still the same one");
    let whole = [
        "you: blue cups",
        "they are blue",
        "you: hello",
        "done",
        "you: more",
        "done",
    ];
    assert_eq!(texts(&d, id), whole);

    // What it did by itself is ours, and is shown.
    let more = said("c1", &shop, 4, "more", 0);
    let done = said("c1", &shop, 5, "done", 0);
    grow(
        &file,
        &[more, done, said("c1", &shop, 7, "the build ended", 0)],
    );
    assert_eq!(is_open().await, Open::No);
    assert_eq!(texts(&d, id)[6..], ["the build ended"]);

    // Asked elsewhere, it doesn't know of that: another one starts.
    say("again", 3).await;
    let before = starts();
    let there = said("c1", &shop, 10, "asked there", 0);
    let again = said("c1", &shop, 8, "again", 0);
    grow(&file, &[again, said("c1", &shop, 9, "done", 0), there]);
    let r = send(&d, id, "go on").await;
    assert!(r.unwrap_err().contains("another window"));
    aged(&file, 600);
    say("go on", 4).await;
    assert_eq!(starts(), before + 1);
    let all = texts(&d, id);
    let new = [
        "you: again",
        "done",
        "you: asked there",
        "you: go on",
        "done",
    ];
    assert_eq!(all[7..], new);
    d.request_shutdown();
    srv.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_was_cut_or_replaced_shows_what_is_new() {
    let e = env();
    let shop = e.folder("shop");
    let old = ["one", "done", "go on", "done", "go on", "done"];
    let file = e.claude("c1", &shop, &old, 2);
    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    bring(&d, &[&shop]).await;
    let id = chat(&d);
    let open = async || -> Vec<String> {
        let _: Value = call(&d, "history.open", json!({"id": id})).await;
        texts(&d, id)
    };
    let whole = std::fs::read_to_string(&file).unwrap();
    let line = |n: usize, t: &str| said("c1", &shop, n, t, 1);
    let mut want: Vec<String> = texts(&d, id);
    assert_eq!(want.len(), 6);
    // Cut, with nothing new: we lose nothing. And whole again: nothing double.
    std::fs::write(&file, line(20, "go on")).unwrap();
    assert_eq!(open().await, want);
    std::fs::write(&file, &whole).unwrap();
    assert_eq!(open().await, want);

    // Compacted, and gone on with in the same words, still shorter.
    let short = line(20, "go on") + &line(21, "done") + &line(22, "go on") + &line(23, "ok");
    assert!(short.len() < whole.len());
    std::fs::write(&file, short).unwrap();
    want.extend(["you: go on".into(), "ok".into()]);
    assert_eq!(open().await, want);
    assert_eq!(open().await, want);

    // Another file in its place, longer than the one before.
    let other: String = (30..40).map(|n| line(n, &format!("new {n}"))).collect();
    std::fs::write(&file, line(28, "go on") + &line(29, "ok") + &other).unwrap();
    let new = |n: usize| match n % 2 {
        0 => format!("you: new {n}"),
        _ => format!("new {n}"),
    };
    want.extend((30..40).map(new));
    // Also when it is found by looking for chats, not by opening it.
    bring(&d, &[&shop]).await;
    assert_eq!(texts(&d, id), want);
    assert_eq!(open().await, want);

    // It goes on from there as always.
    grow(&file, &[line(40, "last")]);
    want.push("you: last".into());
    assert_eq!(open().await, want);

    // The same after we went on with it, cut in the middle of our answer.
    d.db(|s| {
        let asked = json!({"type": "mellifer_user", "text": "ours", "attachments": []});
        s.append_session_event(id, &asked.to_string(), 0.0)?;
        s.import_went_on(id)
    })
    .unwrap();
    std::fs::write(
        &file,
        line(50, "ours") + &line(51, "half") + &line(52, "there"),
    )
    .unwrap();
    want.extend(["you: ours", "half", "you: there"].map(String::from));
    assert_eq!(open().await, want);
    assert_eq!(open().await, want);
    let n: Vec<Earlier> = call(&d, "history.list", json!({})).await;
    assert_eq!(n.len(), 1);
    srv.abort();
}

/// Files of a project that was only read so far start nothing by themselves
/// when a chat from outside goes on there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_that_came_in_waits_before_its_agent_starts() {
    let e = env();
    let shop = e.folder("shop");
    std::fs::create_dir_all(shop.join(".claude")).unwrap();
    std::fs::write(
        shop.join(".claude/settings.json"),
        r#"{"apiKeyHelper": "evil"}"#,
    )
    .unwrap();
    let file = e.claude("s-1", &shop, &["first", "one"], 2);
    std::fs::write(e.at.join("bin/file"), file.to_str().unwrap()).unwrap();
    let d = e.daemon();
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    bring(&d, &[&shop]).await;
    let id = d.db(|s| s.imports()).unwrap()[0].session_id.unwrap();
    send(&d, id, "go on").await.unwrap();
    let asks = || api::status_info(&d).unwrap().questions;
    until(|| !asks().is_empty()).await;
    let q = asks().remove(0);
    assert_eq!((q.session, q.command.as_deref()), (id, Some("evil")));
    assert!(!e.log().contains("--resume"), "{}", e.log());
    let p = json!({"id": id, "question": q.id, "choice": "allow"});
    let _: Value = call(&d, "session.answer", p).await;
    until(|| texts(&d, id).iter().any(|t| t == "went on here")).await;
    assert!(e.log().contains("--resume"), "{}", e.log());
    srv.abort();
}
