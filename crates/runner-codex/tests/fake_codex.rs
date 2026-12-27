//! Runner tests against a fake `codex app-server` that replays recorded
//! conversations from tests/fixtures/codex and checks what the client sends.
//! No network and no real `codex` needed.
#![cfg(unix)] // the fake agent is a shell script

use std::path::{Path, PathBuf};
use std::time::Duration;

use mellifer_runner_codex::{Event, Item, Run, RunConfig, TurnStatus, run_task};
use serde_json::Value;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/codex")
}

/// A `codex` that runs the fake server on `fixture`. Made with [`runnable`].
fn fake_codex(dir: &Path, fixture: &str) -> PathBuf {
    let tmp = dir.join(".codex.tmp");
    std::fs::write(
        &tmp,
        format!(
            "#!/bin/sh\nexec python3 '{}' '{}' '{}' \"$@\"\n",
            fixtures().join("fake_codex.py").display(),
            fixtures().join(fixture).display(),
            dir.join("client.log").display()
        ),
    )
    .unwrap();
    runnable(&tmp);
    let path = dir.join("codex");
    std::fs::rename(&tmp, &path).unwrap();
    path
}

fn config(dir: &Path, fixture: &str, prompt: &str) -> RunConfig {
    let mut cfg = RunConfig::new(dir, prompt);
    cfg.codex_bin = fake_codex(dir, fixture);
    cfg.developer_instructions = Some("You are a worker.".into());
    cfg.stop_grace = Duration::from_millis(500);
    cfg
}

/// Every message the client sent, as the fake saw it.
fn sent(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("client.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn assert_clean_exit(out: &mellifer_runner_codex::Outcome) {
    assert_eq!(out.exit_code, Some(0), "stderr: {}", out.stderr);
    assert!(out.stderr.is_empty(), "stderr: {}", out.stderr);
}

#[tokio::test]
async fn happy_path_collects_messages_items_and_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("rec.jsonl");
    let mut cfg = config(dir.path(), "happy.jsonl", "fix the off-by-one");
    cfg.record_to = Some(rec.clone());
    let mut events = Vec::new();
    let out = run_task(&cfg, |e| events.push(e.clone())).await.unwrap();
    assert_clean_exit(&out);

    assert!(out.succeeded());
    assert_eq!(out.session_id(), Some("thr_happy"));
    assert_eq!(
        out.result_text(),
        Some("Fixed the off-by-one in src/lib.rs; cargo test passes.")
    );
    assert_eq!(out.cost_usd(), 0.0);
    assert_eq!(out.error_text(), None);
    assert_eq!(out.commands.len(), 1);
    assert_eq!(out.commands[0].command, "cargo test");
    assert_eq!(out.commands[0].exit_code, Some(0));
    assert_eq!(out.files_changed, ["src/lib.rs"]);
    let u = out.usage.unwrap();
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.total_tokens),
        (5000, 300, 5300)
    );
    assert!(out.denials.is_empty());

    // Deltas are not handed out; the thread and turn ids are.
    assert!(events.contains(&Event::ThreadStarted {
        thread_id: "thr_happy".into()
    }));
    assert!(events.contains(&Event::TurnStarted {
        turn_id: "turn_1".into()
    }));
    assert!(!events.iter().any(|e| matches!(e, Event::Other(v)
        if v["method"].as_str().is_some_and(|m| m.ends_with("elta")))));
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted(t)) if t.status == TurnStatus::Completed)
    );

    // What the client sent, in order.
    let msgs = sent(dir.path());
    let methods: Vec<&str> = msgs.iter().filter_map(|m| m["method"].as_str()).collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "thread/start", "turn/start"]
    );
    assert!(msgs.iter().all(|m| m.get("jsonrpc").is_none()));
    let start = &msgs[2]["params"];
    assert_eq!(start["cwd"], dir.path().to_str().unwrap());
    assert_eq!(start["developerInstructions"], "You are a worker.");
    assert_eq!(msgs[3]["params"]["input"][0]["text"], "fix the off-by-one");

    // The recording is in the fixture format, both directions.
    let rec = std::fs::read_to_string(rec).unwrap();
    assert!(rec.lines().next().unwrap().starts_with("{\"c\":"));
    assert!(rec.contains("item/agentMessage/delta"));
}

#[tokio::test]
async fn approval_requests_are_declined_and_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "approval.jsonl", "fetch it");
    let mut denied = 0;
    let out = run_task(&cfg, |e| {
        if matches!(e, Event::Denied(_)) {
            denied += 1;
        }
    })
    .await
    .unwrap();
    assert_clean_exit(&out);
    assert!(out.succeeded());
    assert_eq!(denied, 2);
    let names: Vec<&str> = out.denials.iter().map(|d| d.tool_name.as_str()).collect();
    assert_eq!(names, ["commandExecution", "fileChange"]);
    assert_eq!(
        out.denials[0].tool_input["command"],
        "curl https://example.com"
    );
    // Denials serialize like claude's permission_denials.
    let v = serde_json::to_value(&out.denials).unwrap();
    assert_eq!(v[0]["tool_name"], "commandExecution");
}

#[tokio::test]
async fn failed_turn_reports_its_error() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "failed.jsonl", "do it");
    let mut retries = 0;
    let out = run_task(&cfg, |e| {
        if matches!(
            e,
            Event::Error {
                will_retry: true,
                ..
            }
        ) {
            retries += 1;
        }
    })
    .await
    .unwrap();
    assert_clean_exit(&out);
    assert_eq!(retries, 1);
    assert!(!out.succeeded());
    assert!(!out.interrupted());
    assert_eq!(out.status(), Some(&TurnStatus::Failed));
    assert_eq!(
        out.error_text().as_deref(),
        Some("You've hit your usage limit.")
    );
}

#[tokio::test]
async fn refused_thread_start_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "not-signed-in.jsonl", "do it");
    let out = run_task(&cfg, |_| {}).await.unwrap();
    assert_clean_exit(&out);
    assert!(!out.succeeded());
    assert_eq!(out.session_id(), None);
    assert_eq!(
        out.error_text().as_deref(),
        Some("codex refused thread/start: not logged in; run codex login")
    );
    // No turn was started.
    assert!(!sent(dir.path()).iter().any(|m| m["method"] == "turn/start"));
}

#[tokio::test]
async fn stop_sends_turn_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "interrupt.jsonl", "long job");
    let mut run = Run::spawn(&cfg).unwrap();
    let stopper = run.stopper();
    while let Some(ev) = run.next_event().await.unwrap() {
        if matches!(ev, Event::TurnStarted { .. }) {
            stopper.stop().unwrap();
        }
    }
    let out = run.wait().await.unwrap();
    assert_clean_exit(&out);
    assert!(out.interrupted());
    assert!(out.stop_requested);
    assert_eq!(out.status(), Some(&TurnStatus::Interrupted));
    assert_eq!(out.session_id(), Some("thr_int"));
    let msgs = sent(dir.path());
    let int = msgs
        .iter()
        .find(|m| m["method"] == "turn/interrupt")
        .unwrap();
    assert_eq!(int["params"]["threadId"], "thr_int");
    assert_eq!(int["params"]["turnId"], "turn_1");
}

#[tokio::test]
async fn stuck_server_gets_sigint_after_grace() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "stuck.jsonl", "long job");
    let mut run = Run::spawn(&cfg).unwrap();
    let stopper = run.stopper();
    let started = std::time::Instant::now();
    while let Some(ev) = run.next_event().await.unwrap() {
        if matches!(ev, Event::TurnStarted { .. }) {
            stopper.stop().unwrap();
        }
    }
    let out = run.wait().await.unwrap();
    // The fake exits 130 on SIGINT (it would ignore SIGTERM's default too,
    // but we never send that).
    assert_eq!(out.exit_code, Some(130), "stderr: {}", out.stderr);
    assert!(started.elapsed() >= Duration::from_millis(400));
    assert!(out.interrupted());
    assert!(out.turn.is_none());
    assert_eq!(out.session_id(), Some("thr_stuck"));
}

#[tokio::test]
async fn resume_continues_the_thread() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), "resume.jsonl", "carry on");
    cfg.resume = Some("thr_old".into());
    let mut run = Run::spawn(&cfg).unwrap();
    assert_eq!(run.session_id(), Some("thr_old"));
    let mut items = Vec::new();
    while let Some(ev) = run.next_event().await.unwrap() {
        if let Event::Item(i) = ev {
            items.push(i);
        }
    }
    let out = run.wait().await.unwrap();
    assert_clean_exit(&out);
    assert!(out.succeeded());
    assert_eq!(out.session_id(), Some("thr_old"));
    assert_eq!(
        items,
        [Item::AgentMessage {
            text: "Picked up where I left off.".into()
        }]
    );
    assert!(
        !sent(dir.path())
            .iter()
            .any(|m| m["method"] == "thread/start")
    );
}

#[tokio::test]
async fn mismatched_request_fails_loudly() {
    // The resume fixture expects thread/resume; a fresh run sends thread/start.
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "resume.jsonl", "carry on");
    let out = run_task(&cfg, |_| {}).await.unwrap();
    assert!(!out.succeeded());
    assert_eq!(out.exit_code, Some(3));
    assert!(out.stderr.contains("expected"), "{}", out.stderr);
    assert!(out.error_text().unwrap().contains("got"));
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
