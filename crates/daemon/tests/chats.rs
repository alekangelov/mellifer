//! Projects and chats end to end, with a fake `claude`. No network and no
//! real agents.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{SessionKind, SessionState};
use mellifer_daemon::{Config, Daemon, chats};
use mellifer_protocol::{ChatMessage, USER_MESSAGE};

#[cfg(windows)]
mod fake;

/// Writes its arguments to `args.log`; a message with SLOW takes a while and
/// one with FAIL fails. Like claude, a resumed session counts its cost on
/// from what it had.
fn fake_claude(dir: &Path) -> PathBuf {
    let init = r#"{"type":"system","subtype":"init","session_id":"s1"}"#;
    let result = |err: bool, total: f64| {
        format!(
            r#"{{"type":"result","subtype":"success","is_error":{err},"result":"over","session_id":"s1","total_cost_usd":{total},"num_turns":1,"duration_ms":1,"permission_denials":[]}}"#
        )
    };
    let (ok, bad) = (result(false, 0.25), result(true, 0.25));
    let more = result(false, 0.375);
    let limit = bad.replace("over", "You've hit your session limit");
    #[cfg(windows)]
    {
        let rules = [
            ("", format!("say {init}")),
            ("SLOW", "wait 2000".into()),
            ("FAIL", format!("end {bad}")),
            ("LIMIT", format!("end {limit}")),
            ("--resume", format!("last {more}")),
            ("", format!("say {ok}")),
        ];
        fake::claude(dir, &rules)
    }
    #[cfg(unix)]
    {
        let p = dir.join("claude");
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\nl=; case \"$*\" in *--input-format*) while read -r l; do case \"$l\" in *'\"type\":\"user\"'*) break;; esac; done;; esac; set -- \"$* $l\"\necho \"$*\" >> \"$(dirname \"$0\")/args.log\"\necho '{init}'\n\
                 case \"$*\" in *SLOW*) sleep 2;; esac\n\
                 case \"$*\" in *FAIL*) echo '{bad}'; exit 1;; esac\n\
                 case \"$*\" in *LIMIT*) echo \"{q}\"; exit 1;; esac\n\
                 case \"$*\" in *--resume*) echo '{more}'; exit 0;; esac\necho '{ok}'\n",
                q = limit.replace('"', "\\\""),
            ),
        )
        .unwrap();
        runnable(&p);
        p
    }
}

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    folder: PathBuf,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let folder = tmp.path().join("web");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    let d = Daemon::new(Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: fake_claude(tmp.path()),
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
    // The fake one ends after one answer: it must not pass for a ready one.
    d.keep_ready(0, Duration::ZERO);
    Env { d, tmp, folder }
}

impl Env {
    async fn settled(&self, id: i64) -> mellifer_core::Session {
        for _ in 0..400 {
            let s = self.d.db(|s| s.session(id)).unwrap();
            if s.state != SessionState::Working {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("still working");
    }

    fn said(&self, id: i64) -> Vec<String> {
        let evs = self.d.db(|s| s.session_events(id, 0, 500)).unwrap();
        evs.iter()
            .map(|e| serde_json::from_str::<serde_json::Value>(&e.json).unwrap())
            .filter(|e| e["type"] == USER_MESSAGE)
            .map(|e| e["text"].as_str().unwrap().to_string())
            .collect()
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.tmp.path().join("args.log"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_goes_on_in_the_same_agent_session() {
    let e = env();
    let folder = e.folder.to_string_lossy().into_owned();
    let p = chats::add_project(&e.d, &folder, None).await.unwrap();
    assert_eq!((p.name.as_str(), &p.box_name), ("web", &None));

    let s = chats::create(
        &e.d,
        p.id,
        SessionKind::Claude,
        ChatOptions::default(),
        "SLOW hello there".into(),
    )
    .unwrap();
    assert_eq!(s.title, "SLOW hello there");
    assert_eq!(s.state, SessionState::Working);
    assert_eq!(e.d.live_count(), 1);
    // Sent while it answers: waits its turn, and nothing can be deleted.
    chats::send(&e.d, s.id, "second message", false).unwrap();
    chats::send(&e.d, s.id, "never mind", false).unwrap();
    // It isn't said until the agent gets to it, and can be taken back.
    assert_eq!(e.said(s.id), ["SLOW hello there"]);
    let waiting = chats::feed(&e.d, s.id, 0, 10).unwrap().waiting;
    assert_eq!(waiting.len(), 2);
    let back = chats::unqueue(&e.d, s.id, waiting[1].n).unwrap();
    assert_eq!(back.message.text, "never mind");
    assert!(chats::unqueue(&e.d, s.id, waiting[1].n).is_err());
    assert!(chats::remove(&e.d, s.id).is_err());
    assert!(chats::remove_project(&e.d, p.id).is_err());

    let s = e.settled(s.id).await;
    assert_eq!((s.state, s.error), (SessionState::Idle, None));
    assert_eq!(s.agent_session.as_deref(), Some("s1"));
    assert_eq!(
        s.cost_usd, 0.375,
        "the session's total, not a sum of totals"
    );
    assert_eq!(e.said(s.id), ["SLOW hello there", "second message"]);
    let calls = e.calls();
    assert_eq!(calls.len(), 2);
    assert!(!calls[0].contains("--resume"), "{calls:?}");
    assert!(calls[1].contains("--resume s1"), "{calls:?}");
    assert!(calls[1].contains("second message"), "{calls:?}");

    // A failed answer says why, and the next message tries again.
    chats::send(&e.d, s.id, "FAIL now", false).unwrap();
    let s = e.settled(s.id).await;
    assert_eq!(s.state, SessionState::Failed);
    assert!(s.error.is_some());
    chats::send(&e.d, s.id, "again", false).unwrap();
    assert_eq!(e.settled(s.id).await.state, SessionState::Idle);

    chats::remove_project(&e.d, p.id).unwrap();
    assert!(chats::views(&e.d).unwrap().is_empty());
    assert!(e.folder.is_dir(), "the folder is the user's");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_runs_with_its_options_and_attachments() {
    let e = env();
    let folder = e.folder.to_string_lossy().into_owned();
    let p = chats::add_project(&e.d, &folder, None).await.unwrap();
    let options = ChatOptions {
        model: Some("opus".into()),
        effort: Some("high".into()),
        mode: ChatMode::Plan,
    };
    let bad = ChatOptions {
        model: Some("--dangerously-skip-permissions".into()),
        ..Default::default()
    };
    let kind = SessionKind::Claude;
    assert!(chats::create(&e.d, p.id, kind, bad.clone(), "x".into()).is_err());
    let s = chats::create(&e.d, p.id, kind, options.clone(), "plan it".into()).unwrap();
    assert_eq!(e.settled(s.id).await.options, options);

    // A changed model applies from the next message; an image goes on stdin.
    assert!(chats::update(&e.d, s.id, kind, bad).is_err());
    let haiku = ChatOptions {
        model: Some("haiku".into()),
        ..Default::default()
    };
    chats::update(&e.d, s.id, kind, haiku).unwrap();
    let shot = e.tmp.path().join("shot.png");
    std::fs::write(&shot, b"\x89PNG\r\n\x1a\n").unwrap();
    let shown = ChatMessage {
        text: String::new(),
        attachments: vec![shot.to_string_lossy().into_owned()],
    };
    chats::send(&e.d, s.id, shown, false).unwrap();
    assert_eq!(e.settled(s.id).await.error, None);
    let gone = ChatMessage {
        text: "x".into(),
        attachments: vec!["/no/such.png".into()],
    };
    assert!(chats::send(&e.d, s.id, gone, false).is_err());

    let calls = e.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    for has in ["--permission-mode plan", "--model=opus", "--effort=high"] {
        assert!(calls[0].contains(has), "{has}: {calls:?}");
    }
    for has in [
        "--permission-mode auto",
        "--model=haiku",
        "--resume s1",
        "--input-format stream-json",
    ] {
        assert!(calls[1].contains(has), "{has}: {calls:?}");
    }
    assert!(!calls[1].contains("--effort"), "{calls:?}");

    // Codex takes over: a new agent session, the same chat.
    let s = chats::update(&e.d, s.id, SessionKind::Codex, ChatOptions::default()).unwrap();
    assert_eq!((s.kind, s.agent_session), (SessionKind::Codex, None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_now_goes_before_what_waits() {
    let e = env();
    let folder = e.folder.to_string_lossy().into_owned();
    let p = chats::add_project(&e.d, &folder, None).await.unwrap();
    let (kind, o) = (SessionKind::Claude, ChatOptions::default());
    let s = chats::create(&e.d, p.id, kind, o, "SLOW one".into()).unwrap();
    chats::send(&e.d, s.id, "later", false).unwrap();
    chats::send(&e.d, s.id, "urgent", true).unwrap();
    let s = e.settled(s.id).await;
    assert_eq!((s.state, s.error), (SessionState::Idle, None));
    assert_eq!(e.said(s.id), ["SLOW one", "urgent", "later"]);

    // Stopping gives back what was waiting, and the next message still runs.
    chats::send(&e.d, s.id, "SLOW two", false).unwrap();
    chats::send(&e.d, s.id, "waiting", false).unwrap();
    let dropped = chats::stop(&e.d, s.id);
    assert_eq!(dropped[0].message.text, "waiting");
    chats::send(&e.d, s.id, "after", false).unwrap();
    let s = e.settled(s.id).await;
    assert_eq!(s.state, SessionState::Idle);
    assert_eq!(e.said(s.id).last().unwrap(), "after");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminals_are_numbered_and_take_no_messages() {
    let e = env();
    let folder = e.folder.to_string_lossy().into_owned();
    let p = chats::add_project(&e.d, &folder, None).await.unwrap();
    let mk = || {
        let (o, m) = (ChatOptions::default(), ChatMessage::default());
        chats::create(&e.d, p.id, SessionKind::Terminal, o, m).unwrap()
    };
    let (a, b) = (mk(), mk());
    assert_eq!(
        (a.title.as_str(), b.title.as_str()),
        ("terminal 1", "terminal 2")
    );
    assert!(chats::send(&e.d, a.id, "x", false).is_err());
    chats::remove(&e.d, a.id).unwrap();
    assert_eq!(mk().title, "terminal 3");
    assert!(
        chats::add_project(&e.d, "/no/such/folder", None)
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_goes_on_when_the_usage_limit_is_back() {
    let e = env();
    let folder = e.folder.to_string_lossy().into_owned();
    let p = chats::add_project(&e.d, &folder, None).await.unwrap();
    let o = ChatOptions::default;
    let s = chats::create(&e.d, p.id, SessionKind::Claude, o(), "LIMIT one".into()).unwrap();
    let s = e.settled(s.id).await;
    assert_eq!((s.state, s.error), (SessionState::Idle, None));
    let at = chats::feed(&e.d, s.id, 0, 500).unwrap().resumes_at.unwrap();
    let now = mellifer_store::now();
    assert!(at > now + 3000);
    // Not before its time, then once.
    assert!(chats::resume_due(&e.d, now).unwrap());
    assert_eq!(e.said(s.id), ["LIMIT one"]);
    chats::resume_due(&e.d, at).unwrap();
    e.settled(s.id).await;
    assert_eq!(e.said(s.id), ["LIMIT one", "Go on where you left off."]);
    assert!(!chats::resume_due(&e.d, at).unwrap());
    assert_eq!(chats::feed(&e.d, s.id, 0, 500).unwrap().resumes_at, None);
    // Stop means: don't go on.
    chats::send(&e.d, s.id, "LIMIT two", false).unwrap();
    e.settled(s.id).await;
    assert!(
        chats::feed(&e.d, s.id, 0, 500)
            .unwrap()
            .resumes_at
            .is_some()
    );
    chats::stop(&e.d, s.id);
    assert_eq!(chats::feed(&e.d, s.id, 0, 500).unwrap().resumes_at, None);
}

/// Make the script `p` a program. `cp` writes the file that is started: were
/// it ours, a test that starts something meanwhile would hold it open too,
/// and Linux refuses to start it ("text file busy").
#[cfg(unix)]
fn runnable(p: &std::path::Path) {
    let sh = "cp \"$0\" \"$0.new\" && chmod 755 \"$0.new\" && mv \"$0.new\" \"$0\"";
    let mut c = std::process::Command::new("sh");
    assert!(c.args(["-c", sh]).arg(p).status().unwrap().success());
}
