//! A box on which Mellifer goes on while this computer is off: two real
//! `melliferd`s, one of them "on the box", and a program for `ssh` that runs
//! `melliferd pipe` there. On every system; no network, no real `claude`.

mod fake;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mellifer_protocol::homes::{HomeState, HomeView, MARK, method as homes};
use mellifer_protocol::{Client, ClientError, method};
use serde_json::{Value, json};

/// `box` beside it holds the paths of `melliferd` and of the service's folder.
/// Nobody answers while there is a file `offline`.
const SSH: &str = r##"
fn main() {
    let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let what = std::env::args().last().unwrap();
    let text = std::fs::read_to_string(dir.join("box")).unwrap();
    let (program, home) = text.split_once('\n').unwrap();
    if dir.join("offline").exists() {
        eprintln!("ssh: connect to host hz1 port 22: Connection refused");
        std::process::exit(255);
    }
    if what.contains("melliferd\" pipe") {
        println!("Welcome to hz1!");
        let s = std::process::Command::new(program).arg("pipe").env("MELLIFER_HOME", home).status();
        std::process::exit(s.unwrap().code().unwrap_or(1));
    }
    if what.contains("uname -sm; ls") {
        println!("Linux x86_64");
    } else if what.contains(".new-") {
        let n = std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
        std::fs::write(dir.join("sent"), n.to_string()).unwrap();
    } else if what.contains("always-on install") {
        println!(r#"mellifer-home 1 {{"version":"1","build":"x","up":true,"why":null,"lasting":null}}"#);
    } else {
        std::process::exit(1);
    }
}
"##;

fn build(dir: &Path) {
    static ONE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, built) = ONE.get_or_init(|| {
        let tmp = tempfile::tempdir().unwrap();
        let (src, exe) = (tmp.path().join("ssh.rs"), tmp.path().join("built"));
        std::fs::write(&src, SSH).unwrap();
        let mut c = Command::new("rustc");
        c.arg("--edition=2024").arg(&src).arg("-o").arg(&exe);
        assert!(c.status().unwrap().success());
        (tmp, exe)
    });
    std::fs::copy(built, dir.join(ssh())).unwrap();
}

fn ssh() -> String {
    format!("ssh{}", std::env::consts::EXE_SUFFIX)
}

/// Ends with the test.
struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(tmp: &Path, home: &str, claude: &Path) -> Service {
    let log = std::fs::File::create(tmp.join(format!("{home}.log"))).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_melliferd"));
    c.arg("run")
        .env("MELLIFER_HOME", tmp.join(home))
        .env("MELLIFER_CLAUDE", claude)
        .env("MELLIFER_CODEX", "codex-not-used")
        .env("MELLIFER_GH", "gh-not-used")
        .env("MELLIFER_SSH", tmp.join(ssh()))
        .env("MELLIFER_BOX_HELPERS", tmp)
        .env("MELLIFER_HISTORY", tmp.join("history"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    Service(mellifer_sys::quiet(&mut c).spawn().unwrap())
}

fn soon<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn connect(dir: &Path) -> Client {
    soon("a service", || {
        let mut c = Client::connect(&dir.join("d.sock")).ok()?;
        c.call::<_, Value>(method::PING, ()).ok()?;
        Some(c)
    })
}

fn home(c: &mut Client) -> HomeView {
    let mut all: Vec<HomeView> = c.call(homes::LIST, ()).unwrap();
    assert_eq!(all.len(), 1);
    all.remove(0)
}

fn refusal(r: Result<Value, ClientError>) -> String {
    match r {
        Err(ClientError::Rpc { message, .. }) => message,
        r => panic!("{r:?}"),
    }
}

#[test]
fn a_box_goes_on_while_this_computer_is_off() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    build(t);
    let there = t.join("there");
    let shop = t.join("shop");
    std::fs::create_dir_all(&there).unwrap();
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::write(there.join(MARK), "").unwrap();
    std::fs::write(t.join("melliferd-x86_64"), "a program").unwrap();
    let program = env!("CARGO_BIN_EXE_melliferd");
    std::fs::write(t.join("box"), format!("{program}\n{}", there.display())).unwrap();
    let claude = fake::claude(
        t,
        &[
            ("--version", "last 2.1.0 (fake)".into()),
            ("auth", "last {}".into()),
            (
                "night build",
                r#"say {"type":"system","subtype":"init","session_id":"s-1"}"#.into(),
            ),
            (
                "night build",
                r#"say {"type":"assistant","session_id":"s-1","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"All 214 tests pass.\u001b[2J"}]}}"#
                    .into(),
            ),
            (
                "night build",
                r#"last {"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s-1","total_cost_usd":0.01}"#
                    .into(),
            ),
        ],
    );
    let nobody = Path::new("claude-not-used");
    let _box = start(t, "there", &claude);
    let mut on_box = connect(&there);

    // Nothing there opens a port or reaches further.
    for (m, p) in [
        (method::PHONE_ON, json!({"ip": "127.0.0.1"})),
        (method::BOX_ADD, json!({"name": "x", "destination": "y"})),
        (homes::SET_UP, json!({"box": "x"})),
    ] {
        let why = refusal(on_box.call(m, p));
        assert!(why.contains("on your own computer"), "{m}: {why}");
    }

    let pc = start(t, "here", nobody);
    let mut c = connect(&t.join("here"));
    let add = json!({"name": "hz1", "destination": "me@hz1"});
    let _: Value = c.call(method::BOX_ADD, add).unwrap();
    let _: Value = c.call(homes::SET_UP, json!({"box": "hz1"})).unwrap();
    let h = soon("a home", || {
        Some(home(&mut c)).filter(|h| h.state == HomeState::Up)
    });
    assert_eq!(std::fs::read_to_string(t.join("sent")).unwrap(), "9");
    assert!(h.old, "the build that runs isn't the one we bring");
    let why = refusal(c.call(method::BOX_REMOVE, json!({"name": "hz1"})));
    assert!(why.contains("always on there"), "{why}");

    // A window of it.
    let mut w = connect(&h.folder);
    let p = json!({"path": shop.to_str().unwrap(), "box": "hz1"});
    let p: Value = w.call(method::PROJECT_ADD, p).unwrap();
    assert_eq!(p["box_name"], "hz1");
    let s: Value = w.call(method::STATUS, ()).unwrap();
    assert_eq!(s["hostname"], "hz1");
    assert_eq!(s["projects"][0]["box_name"], "hz1");
    assert_eq!(s["boxes"][0]["destination"], "me@hz1");
    let s: Value = on_box.call(method::STATUS, ()).unwrap();
    assert_eq!(s["projects"][0]["box_name"], Value::Null, "its own folder");
    let s: Value = c.call(method::STATUS, ()).unwrap();
    assert_eq!(s["projects"], json!([]), "nothing of it is copied here");
    for (m, p) in [
        (method::PHONE_ON, json!({"ip": "127.0.0.1"})),
        (method::SHUTDOWN, json!({})),
        (homes::REMOVE, json!({"box": "hz1"})),
        (method::BOX_FACTS, json!({"name": "another"})),
    ] {
        refusal(w.call(m, p));
    }
    // The agents of the box see a file of this computer only once it was sent.
    let p = json!({"project_id": p["id"], "text": "look", "attachments": ["box://hz2/tmp/a"]});
    let why = refusal(w.call(method::SESSION_CREATE, p));
    assert!(why.contains("attach it again"), "{why}");

    let at = mellifer_store::now() + 3;
    let schedule = json!({
        "id": 0, "project_id": 1, "name": "Night check", "prompt": "Check the night build",
        "kind": "claude", "options": {}, "when": {"on": "once", "at": at}, "paused": false,
    });
    let _: Value = w.call("schedule.save", schedule).unwrap();
    assert!(mellifer_store::now() < at);
    drop(pc);

    let done = soon("the schedule to fire on the box", || {
        let s: Value = on_box.call(method::STATUS, ()).unwrap();
        let end = s["unread"].as_array()?.first()?.clone();
        Some(end)
    });
    assert_eq!(done["how"], "done", "{done}");
    assert!(done["at"].as_i64().unwrap() >= at);

    // Back again.
    std::fs::write(t.join("offline"), "").unwrap();
    let _pc = start(t, "here", nobody);
    let mut c = connect(&t.join("here"));
    let h = soon("no connection", || {
        Some(home(&mut c)).filter(|h| h.state == HomeState::Away)
    });
    let mut w = Client::connect(&h.folder.join("d.sock")).unwrap();
    let why = refusal(w.call(method::STATUS, ()));
    assert!(why.starts_with("No connection to hz1:"), "{why}");
    std::fs::remove_file(t.join("offline")).unwrap();
    // Whoever asks makes it try again.
    let s: Value = soon("the connection", || w.call(method::STATUS, ()).ok());
    assert_eq!(s["projects"][0]["sessions"][0]["title"], "Night check");
    let h = soon("the news", || {
        Some(home(&mut c)).filter(|h| !h.news.is_empty())
    });
    assert_eq!(h.news[0].title, "Night check");
    assert_eq!(h.news[0].text, "All 214 tests pass.");
    let _: Value = c.call(homes::SEEN, json!({"box": "hz1"})).unwrap();
    assert!(home(&mut c).news.is_empty());

    // Not ended there unless the user knows that it goes on.
    std::fs::write(t.join("offline"), "").unwrap();
    let why = refusal(c.call(homes::REMOVE, json!({"box": "hz1"})));
    assert!(why.contains("couldn’t be ended"), "{why}");
    let p = json!({"box": "hz1", "anyway": true});
    assert_eq!(c.call::<_, Value>(homes::REMOVE, p).unwrap(), json!([]));
    assert!(!h.folder.exists());
    let _: Value = c.call(method::BOX_REMOVE, json!({"name": "hz1"})).unwrap();
}
