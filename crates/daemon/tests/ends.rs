//! What the user finds when they come back, with a fake `claude` that prints
//! `say.jsonl`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mellifer_core::ends::How;
use mellifer_core::session::ChatOptions;
use mellifer_core::{SessionKind, SessionState};
use mellifer_daemon::{Config, Daemon, api, chats};
use mellifer_protocol::{AwayView, StatusInfo, method};
use serde_json::{Value, json};

#[cfg(windows)]
mod fake;

/// With a file `slow` it waits before it says anything: an answer is over at
/// its result, and then there is nothing to stop.
fn fake_claude(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let rules = [
            ("", "wait-if slow 3000".into()),
            ("", "show say.jsonl".into()),
        ];
        fake::claude(dir, &rules)
    }
    #[cfg(unix)]
    {
        let p = dir.join("claude");
        std::fs::write(
            &p,
            "#!/bin/sh\nl=; case \"$*\" in *--input-format*) while read -r l; do case \"$l\" in *'\"type\":\"user\"'*) break;; esac; done;; esac; set -- \"$* $l\"\nd=$(dirname \"$0\")\n[ -e \"$d/slow\" ] && exec sleep 3\ncat \"$d/say.jsonl\"\nexit 0\n",
        )
        .unwrap();
        runnable(&p);
        p
    }
}

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(tmp.path().join("web")).unwrap();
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
    Env { d, tmp }
}

impl Env {
    /// What claude says next, and the total it gives as the session's cost.
    fn says(&self, content: Value, error: bool, total: f64) {
        let lines = [
            json!({"type": "system", "subtype": "init", "session_id": "s1"}),
            json!({"type": "assistant", "session_id": "s1", "message": {"content": content}}),
            json!({"type": "result", "subtype": "success", "is_error": error,
                "result": "no more disk space", "session_id": "s1", "total_cost_usd": total,
                "num_turns": 1, "duration_ms": 1, "permission_denials": []}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(self.tmp.path().join("say.jsonl"), text).unwrap();
    }

    async fn settled(&self, id: i64) {
        for _ in 0..400 {
            if self.d.db(|s| s.session(id)).unwrap().state != SessionState::Working {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("still working");
    }

    async fn call<T: serde::de::DeserializeOwned>(&self, m: &str, p: Value) -> T {
        let v = api::handle_async(&self.d, m, p).await.unwrap();
        serde_json::from_value(v).unwrap()
    }

    async fn unread(&self) -> Vec<(How, String)> {
        let st: StatusInfo = self.call(method::STATUS, Value::Null).await;
        st.unread.into_iter().map(|e| (e.how, e.text)).collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_end_of_an_answer_waits_until_it_is_seen() {
    let e = env();
    let web = e.tmp.path().join("web");
    let p = chats::add_project(&e.d, &web.to_string_lossy(), None)
        .await
        .unwrap();
    let file = Path::new(&p.path).join("a.rs");
    e.says(
        json!([
            {"type": "tool_use", "id": "t", "name": "Write", "input": {"file_path": file}},
            {"type": "text", "text": "**Fixed** the loop.\nTests pass."}
        ]),
        false,
        0.25,
    );
    let options = ChatOptions::default();
    let c = chats::create(&e.d, p.id, SessionKind::Claude, options, "fix it".into()).unwrap();
    e.settled(c.id).await;
    assert_eq!(e.unread().await, [(How::Done, "Fixed the loop.".into())]);
    let st: StatusInfo = e.call(method::STATUS, Value::Null).await;
    let end = &st.unread[0];
    assert_eq!(
        (end.session_id, end.files.as_slice()),
        (c.id, &["a.rs".to_string()][..])
    );
    assert_eq!(end.cost_usd, 0.25);

    let _: bool = e
        .call(method::SESSION_SEEN, json!({"id": c.id, "end": end.id}))
        .await;
    assert!(e.unread().await.is_empty());

    // The next answer has its own cost, and a question.
    e.says(
        json!([{"type": "text", "text": "Done. Shall I commit?"}]),
        false,
        0.375,
    );
    chats::send(&e.d, c.id, "and the docs", false).unwrap();
    e.settled(c.id).await;
    assert_eq!(e.unread().await, [(How::Asks, "Shall I commit?".into())]);

    // Writing in it is seeing it, and a failure says why.
    e.says(json!([]), true, 0.375);
    chats::send(&e.d, c.id, "yes", false).unwrap();
    e.settled(c.id).await;
    let unread = e.unread().await;
    assert_eq!((unread.len(), unread[0].0), (1, How::Failed));
    assert!(unread[0].1.contains("no more disk space"), "{unread:?}");

    let away: AwayView = e.call(method::AWAY, json!({"since": 0})).await;
    let all: Vec<_> = away.chats.iter().map(|c| (c.how, c.cost_usd)).collect();
    assert_eq!(
        all,
        [(How::Done, 0.25), (How::Asks, 0.125), (How::Failed, 0.0)]
    );
    let none: AwayView = e.call(method::AWAY, json!({"since": 0, "until": 9})).await;
    assert_eq!(none, AwayView::default());

    // What the user stops is no news.
    std::fs::write(e.tmp.path().join("slow"), "").unwrap();
    chats::send(&e.d, c.id, "again", false).unwrap();
    assert!(e.unread().await.is_empty());
    tokio::time::sleep(Duration::from_millis(500)).await;
    chats::stop(&e.d, c.id);
    e.settled(c.id).await;
    assert!(e.unread().await.is_empty());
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
