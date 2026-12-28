//! The service stops for an update while a chat answers, and the next one goes
//! on with it. A fake `claude`, on every system.

use std::path::Path;
use std::time::Duration;

use mellifer_core::session::ChatOptions;
use mellifer_core::{SessionKind, SessionState};
use mellifer_daemon::{Config, Daemon, chats, server};
use mellifer_protocol::{BEGAN, RESTORED, USER_MESSAGE};

#[path = "fake/agent.rs"]
mod fake;

fn daemon(tmp: &Path, claude: &Path) -> Daemon {
    #[cfg(windows)]
    {
        mellifer_sys::set_interrupt_helper(env!("CARGO_BIN_EXE_melliferd").into());
        mellifer_sys::allow_ctrl_c();
    }
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Daemon::new(Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: claude.into(),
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
    .unwrap()
}

async fn ask(d: &Daemon, method: &str, params: serde_json::Value) -> serde_json::Value {
    let line = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let r = server::handle_line(d, &line.to_string()).await.unwrap();
    r.result.unwrap_or_else(|| panic!("{:?}", r.error))
}

fn said(d: &Daemon, id: i64) -> Vec<String> {
    let evs = d.db(|s| s.session_events(id, 0, 500)).unwrap();
    evs.iter()
        .map(|e| serde_json::from_str::<serde_json::Value>(&e.json).unwrap())
        .filter(|e| e["type"] == USER_MESSAGE)
        .map(|e| e["text"].as_str().unwrap().to_string())
        .collect()
}

async fn stop_in_the_middle(
    go_on: bool,
    restored: Option<&str>,
) -> (tempfile::TempDir, Daemon, i64) {
    let tmp = tempfile::tempdir().unwrap();
    fake::agent(tmp.path(), "claude");
    let claude = tmp
        .path()
        .join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    let folder = tmp.path().join("web");
    std::fs::create_dir_all(&folder).unwrap();
    let d = daemon(tmp.path(), &claude);
    let serving = tokio::spawn(d.clone().serve(Duration::from_secs(8)));
    let p = chats::add_project(&d, &folder.to_string_lossy(), None)
        .await
        .unwrap();
    let quiet = ask(&d, "daemon.busy", serde_json::json!({})).await;
    assert_eq!(
        quiet,
        serde_json::json!({"chats": 0, "tasks": 0, "other": 0})
    );
    let s = chats::create(
        &d,
        p.id,
        SessionKind::Claude,
        ChatOptions::default(),
        "SLOW one".into(),
    )
    .unwrap();
    chats::send(&d, s.id, "and then two", false).unwrap();
    // Its session is known.
    for _ in 0..200 {
        if d.db(|x| x.session(s.id)).unwrap().agent_session.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let busy = ask(&d, "daemon.busy", serde_json::json!({})).await;
    assert_eq!(busy["chats"], 1);
    ask(&d, "daemon.shutdown", serde_json::json!({"go_on": go_on})).await;
    let end = tokio::time::timeout(Duration::from_secs(9), serving).await;
    end.unwrap().unwrap().unwrap();
    drop(d);
    if let Some(why) = restored {
        std::fs::write(tmp.path().join("home").join(RESTORED), why).unwrap();
    }
    let d = daemon(tmp.path(), &claude);
    tokio::spawn(d.clone().serve(Duration::from_secs(1)));
    (tmp, d, s.id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_ends_no_answer() {
    let (tmp, d, id) = stop_in_the_middle(true, None).await;
    for _ in 0..200 {
        let s = d.db(|x| x.session(id)).unwrap();
        if s.state == SessionState::Idle && said(&d, id).len() > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Once, with the message that was waiting, in the same agent session.
    let go = "Go on where you left off.\n\nand then two";
    assert_eq!(said(&d, id), ["SLOW one", go]);
    let read = |n: &str| std::fs::read_to_string(tmp.path().join(n)).unwrap();
    let starts = read("starts.log");
    let session = d.db(|x| x.session(id)).unwrap().agent_session.unwrap();
    let last = starts.lines().last().unwrap();
    assert!(last.contains(&format!("--resume {session}")), "{last}");
    assert_eq!(read("in.log").matches("Go on where").count(), 1);
    let s = d.db(|x| x.session(id)).unwrap();
    assert_eq!((s.state, s.error), (SessionState::Idle, None));
    assert_eq!(d.db(|x| x.held_by(id)).unwrap(), None, "and not again");
    d.request_shutdown();
}

/// It used to be forgotten, and the service went on.
#[tokio::test]
async fn a_stop_while_it_starts_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let d = daemon(tmp.path(), &tmp.path().join("claude"));
    d.request_shutdown();
    let end = tokio::time::timeout(Duration::from_secs(60), d.serve(Duration::from_secs(1)));
    end.await.expect("it goes on").unwrap();
}

/// The uninstaller, or whoever stops the service by hand.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_stop_starts_nothing_later() {
    let (_tmp, d, id) = stop_in_the_middle(false, None).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(said(&d, id), ["SLOW one"]);
    d.request_shutdown();
}

/// The database is a copy from before an update: what waits in it was sent by
/// the version after it, or may have been.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_database_from_before_sends_nothing_again() {
    for why in ["back", "update"] {
        let (tmp, d, id) = stop_in_the_middle(true, Some(why)).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(said(&d, id), ["SLOW one"]);
        let s = d.db(|x| x.session(id)).unwrap();
        assert_eq!((s.state, s.error), (SessionState::Idle, None));
        let evs = d.db(|s| s.session_events(id, 0, 500)).unwrap();
        let last = &evs.last().unwrap().json;
        assert!(last.contains("and then two"), "{last}");
        let home = tmp.path().join("home");
        assert!(!home.join(RESTORED).exists(), "only this once");
        assert!(home.join(BEGAN).exists());
        // The chat goes on when the user wants it.
        chats::send(&d, id, "and then two", false).unwrap();
        assert_eq!(said(&d, id).len(), 2);
        d.request_shutdown();
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
