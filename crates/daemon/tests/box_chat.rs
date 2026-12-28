//! A chat on a box whose connection is bad from the first moment: a login
//! that never says a word, one that is refused, a service that is replaced
//! before the box had the message. The real `melliferd` and its link, with a
//! program for `ssh` that is the box too, on every system.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mellifer_core::asks::{NOT_SENT, UNSURE};
use mellifer_protocol::{Client, SessionFeed, method};
use serde_json::{Value, json};

/// The file `how` beside it says what the connection is like:
/// `mute`: it connects, and nothing ever comes. `refuse`: nobody answers.
/// `deaf`: the box answers, but its agent never does, and hears no stop.
/// Else the box takes a command as `mellifer-box run` does: once for each
/// name, and what was never here is only started when there is a script.
const SSH: &str = r##"
use std::io::Write;
use std::time::Duration;
mod frame { #![allow(dead_code)] include!("frame.rs"); }
fn main() {
    let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let what = std::env::args().last().unwrap();
    let log = |name: &str, text: &str| {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(name)).unwrap();
        f.write_all(format!("{text}\n").as_bytes()).unwrap();
    };
    let after = |t: &str| {
        let rest = what.split_once(t)?.1;
        Some(rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>())
    };
    let how = || std::fs::read_to_string(dir.join("how")).unwrap();
    let run = after("\"$b\" run ");
    let stop = after("held/").filter(|_| what.contains("kill -INT"));
    if how() == "refuse" {
        eprintln!("ssh: connect to host box port 22: Connection refused");
        std::process::exit(255);
    }
    if run.is_none() && stop.is_none() {
        log("other.log", &what.replace('\n', " ").chars().take(600).collect::<String>());
        std::process::exit(1);
    }
    if how() == "mute" {
        log("mute.log", &std::process::id().to_string());
        loop { std::thread::sleep(Duration::from_secs(60)); }
    }
    if let Some(id) = stop {
        log("stops.log", &id);
        return;
    }
    let id = run.unwrap();
    let mut out = std::io::stdout();
    out.write_all(frame::HELLO).unwrap();
    let mut say = |k: u8, d: &[u8]| { frame::write(&mut out, k, d).unwrap(); out.flush().unwrap(); };
    let held = dir.join("held").join(&id);
    if held.exists() {
        return say(frame::GONE, b"");
    }
    if !what.contains(" -- sh -c") {
        return say(frame::GONE, frame::NEVER);
    }
    std::fs::create_dir_all(&held).unwrap();
    log("began.log", &id);
    say(frame::HERE, &[0; 16]);
    let mut got: Vec<u8> = Vec::new();
    let mut read = 0;
    let mut inp = std::io::stdin();
    while let Ok(Some((k, d))) = frame::read(&mut inp) {
        match k {
            frame::PING => say(frame::PONG, &d),
            frame::INPUT => {
                let at = frame::u64_at(&d, 0).unwrap() as usize;
                if at > got.len() { continue; }
                let have = got.len() - at;
                got.extend(d[8..].iter().skip(have));
                say(frame::HERE, &[0u64.to_le_bytes(), (got.len() as u64).to_le_bytes()].concat());
                while let Some(n) = got[read..].iter().position(|b| *b == b'\n') {
                    let line = String::from_utf8_lossy(&got[read..read + n]).into_owned();
                    read += n + 1;
                    if !line.contains("\"type\":\"user\"") { continue; }
                    log("messages.log", &line);
                    let s = format!("s-{id}");
                    let mut tell = |t: String| say(frame::OUT, format!("{t}\n").as_bytes());
                    tell("mellifer-pid 4242 4242".into());
                    tell(format!(r#"{{"type":"system","subtype":"init","session_id":"{s}"}}"#));
                    if how() == "deaf" { continue; }
                    tell(format!(r#"{{"type":"assistant","session_id":"{s}","message":{{"role":"assistant","content":[{{"type":"text","text":"done"}}]}}}}"#));
                    tell(format!(r#"{{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"{s}","total_cost_usd":0.0}}"#));
                }
            }
            frame::END if how() == "ok" => {
                say(frame::EXIT, &0i32.to_le_bytes());
                return;
            }
            _ => {}
        }
    }
}
"##;

fn build(dir: &Path) {
    static ONE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, built) = ONE.get_or_init(|| {
        let tmp = tempfile::tempdir().unwrap();
        let (src, exe) = (tmp.path().join("ssh.rs"), tmp.path().join("built"));
        std::fs::write(&src, SSH).unwrap();
        // What it says about itself and its tests belong to a file alone.
        let frame = include_str!("../../keep/src/frame.rs");
        let frame = frame.split("#[cfg(test)]").next().unwrap();
        let frame: Vec<&str> = frame.lines().filter(|l| !l.starts_with("//!")).collect();
        std::fs::write(tmp.path().join("frame.rs"), frame.join("\n")).unwrap();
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

fn start(tmp: &Path, first_word: &str) -> Child {
    let mut log = std::fs::File::options();
    let log = log.create(true).append(true).open(tmp.join("log")).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_melliferd"));
    c.arg("run")
        .env("MELLIFER_HOME", tmp.join("home"))
        .env("MELLIFER_CLAUDE", "claude-not-used")
        .env("MELLIFER_CODEX", "codex-not-used")
        .env("MELLIFER_GH", "gh-not-used")
        .env("MELLIFER_SSH", tmp.join(ssh()))
        .env("MELLIFER_BOX_HELPERS", tmp)
        .env("MELLIFER_HISTORY", tmp.join("history"))
        .env("MELLIFER_FIRST_WORD_MS", first_word)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    mellifer_sys::quiet(&mut c).spawn().unwrap()
}

/// For what has to come some time: a busy computer takes its time.
const LONG: u64 = 90;

fn soon<T>(what: &str, most: u64, mut f: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(most);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Env {
    tmp: tempfile::TempDir,
    service: Child,
    project: i64,
    first_word: &'static str,
}

impl Env {
    fn new(how: &str, first_word: &'static str) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        build(tmp.path());
        std::fs::write(tmp.path().join("how"), how).unwrap();
        std::fs::create_dir(tmp.path().join("home")).unwrap();
        std::fs::create_dir(tmp.path().join("history")).unwrap();
        let s = mellifer_store::Store::open(&tmp.path().join("home/mellifer.db")).unwrap();
        s.add_box("far", "box").unwrap();
        s.set_auto_ports("far", false).unwrap();
        let project = s.add_project("web", "/w/web", Some("far")).unwrap().id;
        drop(s);
        let service = start(tmp.path(), first_word);
        Env {
            tmp,
            service,
            project,
            first_word,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn how(&self, how: &str) {
        std::fs::write(self.at("how.new"), how).unwrap();
        // One that reads it right now is in the way on Windows.
        soon("the box changes", 10, || {
            std::fs::rename(self.at("how.new"), self.at("how")).ok()
        });
    }

    fn call(&self, m: &str, p: Value) -> Value {
        let socket = self.at("home").join("d.sock");
        let mut c = soon("the service", LONG, || Client::connect(&socket).ok());
        c.call(m, p).unwrap()
    }

    fn chat(&self) -> i64 {
        let p = json!({"project_id": self.project, "kind": "claude", "text": "hello"});
        let v = self.call(method::SESSION_CREATE, p);
        v["id"].as_i64().unwrap()
    }

    fn feed(&self, id: i64) -> SessionFeed {
        let v = self.call(method::SESSION_EVENTS, json!({"id": id}));
        serde_json::from_value(v).unwrap()
    }

    fn waits(&self, id: i64) {
        soon("the chat says that it waits", LONG, || {
            self.feed(id).unsent.then_some(())
        });
    }

    /// What the chat ended with, once it did.
    fn done(&self, id: i64, most: u64) -> Option<String> {
        soon("the chat is free", most, || {
            (!self.feed(id).working).then_some(())
        });
        self.store().session(id).unwrap().error
    }

    fn store(&self) -> mellifer_store::Store {
        mellifer_store::Store::open(&self.at("home/mellifer.db")).unwrap()
    }

    fn lines(&self, name: &str) -> Vec<String> {
        let t = std::fs::read_to_string(self.at(name)).unwrap_or_default();
        t.lines().map(String::from).collect()
    }

    fn messages(&self) -> usize {
        self.lines("messages.log").len()
    }

    /// The box has the message, and its agent said a first word.
    fn deaf(&self) -> i64 {
        let id = self.chat();
        soon("it has the message", LONG, || {
            (self.messages() == 1).then_some(())
        });
        std::thread::sleep(Duration::from_millis(500));
        id
    }

    fn kill(&mut self) {
        self.service.kill().unwrap();
        self.service.wait().unwrap();
    }

    fn again(&mut self) {
        self.service = start(self.tmp.path(), self.first_word);
    }

    /// The ones that never say a word.
    fn silent(&self) -> Vec<u32> {
        let all = self.lines("mute.log");
        all.iter().filter_map(|l| l.parse().ok()).collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.service.kill();
        let _ = self.service.wait();
        if std::thread::panicking() {
            for f in [
                "log",
                "began.log",
                "messages.log",
                "stops.log",
                "mute.log",
                "other.log",
            ] {
                println!("---- {f}\n{}", self.lines(f).join("\n"));
            }
        }
        for p in self.silent() {
            if mellifer_sys::runs(p, "ssh") {
                mellifer_sys::end_group(p);
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn gone(pid: u32) -> bool {
    matches!(mellifer_sys::born(pid), Ok(None))
}

/// A connection that is up and says nothing is a lost one: its ssh is ended,
/// and the message goes out with the next.
#[test]
fn a_silent_connection_is_tried_again() {
    let e = Env::new("mute", "1500");
    let id = e.chat();
    let first = soon("a silent ssh", LONG, || e.silent().first().copied());
    e.waits(id);
    soon("it is ended", LONG, || gone(first).then_some(()));
    e.how("ok");
    assert_eq!(e.done(id, LONG), None);
    assert_eq!(e.messages(), 1);
    assert!(!e.feed(id).away && !e.feed(id).unsent);
}

/// Whatever the connection does, Stop frees the chat, and nothing of ours
/// stays behind. The box hears of it when it can be reached.
#[test]
fn stop_frees_a_chat_whose_connection_is_silent() {
    let e = Env::new("mute", "600000");
    let id = e.chat();
    let pid = soon("a silent ssh", LONG, || e.silent().first().copied());
    let t = Instant::now();
    e.call(method::SESSION_STOP, json!({"id": id}));
    assert_eq!(e.done(id, 15), None);
    assert!(t.elapsed() < Duration::from_secs(12), "{:?}", t.elapsed());
    soon("its ssh is gone", 5, || gone(pid).then_some(()));
    assert!(e.lines("stops.log").is_empty());
    e.how("ok");
    // And the chat goes on, once the box was told.
    e.call(method::SESSION_SEND, json!({"id": id, "text": "again"}));
    assert_eq!(e.done(id, LONG), None);
    assert_eq!(e.messages(), 1);
    let (stops, began) = (e.lines("stops.log"), e.lines("began.log"));
    assert_eq!((stops.len(), began.len()), (1, 1), "told once");
    assert_ne!(stops, began);
}

/// The same with a box that took the message and hears nothing after that.
/// What is said next waits until the one before is stopped there.
#[test]
fn stop_frees_a_chat_whose_agent_does_not_hear() {
    let mut e = Env::new("deaf", "600000");
    let id = e.deaf();
    e.how("refuse");
    e.call(method::SESSION_STOP, json!({"id": id}));
    assert_eq!(e.done(id, 15), None);
    // The next service still knows of it.
    e.kill();
    e.again();
    e.call(method::SESSION_SEND, json!({"id": id, "text": "again"}));
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(e.messages(), 1);
    e.how("ok");
    assert_eq!(e.done(id, LONG), None);
    assert_eq!(e.messages(), 2);
    assert_eq!(e.lines("stops.log"), e.lines("began.log")[..1]);
}

/// Nobody answers: the message waits here and goes out by itself, once.
#[test]
fn a_message_goes_out_when_the_box_is_back() {
    let e = Env::new("refuse", "60000");
    let id = e.chat();
    e.waits(id);
    e.how("ok");
    assert_eq!(e.done(id, LONG), None);
    assert_eq!(e.messages(), 1);
}

/// The service is replaced before the box had the message: the next one sends
/// it, and says nothing of a restart.
#[test]
fn the_next_service_sends_what_never_left() {
    let mut e = Env::new("refuse", "60000");
    let id = e.chat();
    e.waits(id);
    e.kill();
    e.again();
    e.waits(id);
    e.how("ok");
    assert_eq!(e.done(id, LONG), None);
    assert_eq!(e.messages(), 1);
}

/// It is not sent by itself days later. The user is told, and decides.
#[test]
fn what_never_left_for_long_is_not_sent_by_itself() {
    let mut e = Env::new("refuse", "60000");
    let id = e.chat();
    e.waits(id);
    e.kill();
    let s = e.store();
    let held = s.held_by(id).unwrap().unwrap();
    let mut v: Value = serde_json::from_str(&held).unwrap();
    // Its name says when it was sent.
    let name = v["id"].as_str().unwrap().to_string();
    let w: Vec<&str> = name.split('-').collect();
    let at = u128::from_str_radix(w[1], 16).unwrap() - 2 * 86_400 * 1_000_000_000;
    v["id"] = format!("chat-{at:x}-{}-{}", w[2], w[3]).into();
    s.set_held(id, Some(&v.to_string())).unwrap();
    drop(s);
    e.again();
    e.how("ok");
    let why = e.done(id, LONG).unwrap();
    assert!(why.contains(NOT_SENT), "{why}");
    assert!(!why.contains("restarted"), "{why}");
    assert_eq!(e.messages(), 0);
}

/// The box took it and was restarted. That may have done something, so it is
/// said and never sent again by itself.
#[test]
fn what_the_box_took_is_never_sent_again() {
    let mut e = Env::new("deaf", "60000");
    let id = e.deaf();
    e.kill();
    e.how("ok");
    e.again();
    let why = e.done(id, LONG).unwrap();
    assert!(why.contains("restarted") && why.contains(UNSURE), "{why}");
    assert_eq!(e.messages(), 1);
}
