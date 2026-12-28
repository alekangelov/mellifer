//! Runner tests against the recorded fixture and a fake `claude` script.
//! No network and no real `claude` needed.
#![cfg(unix)] // the fake agent is a shell script

use std::path::{Path, PathBuf};
use std::time::Duration;

use mellifer_runner_claude::{Block, Event, Run, RunConfig, parse_line, run_task};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/claude")
        .join(name)
}

/// A script that can be started: see [`runnable`].
fn fake_claude(dir: &Path, body: &str) -> PathBuf {
    let tmp = dir.join(".claude.tmp");
    std::fs::write(&tmp, format!("#!/bin/sh\n{body}\n")).unwrap();
    runnable(&tmp);
    let path = dir.join("claude");
    std::fs::rename(&tmp, &path).unwrap();
    path
}

#[test]
fn recorded_fixture_parses() {
    let raw = std::fs::read_to_string(fixture("fix-bug.jsonl")).unwrap();
    let events: Vec<Event> = raw.lines().map(|l| parse_line(l).unwrap()).collect();

    let inits: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Init(i) => Some(i),
            _ => None,
        })
        .collect();
    assert_eq!(inits.len(), 1);
    assert_eq!(inits[0].permission_mode.as_deref(), Some("auto"));
    assert!(inits[0].tools.iter().any(|t| t == "Bash"));

    let tools: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::Assistant(m) => Some(m),
            _ => None,
        })
        .flat_map(|m| m.blocks())
        .filter_map(|b| match b {
            Block::ToolUse { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(tools, ["Bash", "Bash"]);

    let Some(Event::Result(r)) = events.iter().find(|e| matches!(e, Event::Result(_))) else {
        panic!("no result line");
    };
    assert!(!r.is_error);
    assert_eq!(r.subtype.as_deref(), Some("success"));
    assert_eq!(r.terminal_reason.as_deref(), Some("completed"));
    assert!((r.total_cost_usd - 0.226513).abs() < 1e-9);
    assert!(r.permission_denials.is_empty());
    assert_eq!(r.session_id, inits[0].session_id);

    // Types beyond the docs stay as Other.
    assert!(events.iter().any(|e| matches!(e, Event::Other(v)
        if v["type"] == "rate_limit_event")));
}

#[tokio::test]
async fn replays_fixture_through_a_fake_binary() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_claude(
        dir.path(),
        &format!("cat '{}'", fixture("fix-bug.jsonl").display()),
    );
    let mut cfg = RunConfig::new(dir.path(), "fix it");
    cfg.claude_bin = bin;
    cfg.record_to = Some(dir.path().join("rec.jsonl"));

    let mut n = 0;
    let out = run_task(&cfg, |_| n += 1).await.unwrap();
    assert_eq!(n, 12);
    assert!(out.succeeded());
    assert_eq!(
        out.session_id.as_deref(),
        Some("e45d4a24-d3ba-4052-ae78-a830b5814268")
    );
    assert!((out.cost_usd() - 0.226513).abs() < 1e-9);
    let rec = std::fs::read_to_string(dir.path().join("rec.jsonl")).unwrap();
    assert_eq!(
        rec,
        std::fs::read_to_string(fixture("fix-bug.jsonl")).unwrap()
    );
}

#[tokio::test]
async fn passes_args_and_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_claude(
        dir.path(),
        r#"printf '{"type":"system","subtype":"init","session_id":"s","cwd":"%s"}\n' "$PWD"
for a in "$@"; do printf '{"type":"arg","v":"%s"}\n' "$a"; done
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"s","total_cost_usd":0}'"#,
    );
    let mut cfg = RunConfig::new(dir.path(), "hello world");
    cfg.claude_bin = bin;
    cfg.resume = Some("s0".into());
    let mut args = Vec::new();
    let mut cwd = None;
    let out = run_task(&cfg, |e| match e {
        Event::Init(i) => cwd = i.cwd.clone(),
        Event::Other(v) => args.push(v["v"].as_str().unwrap().to_string()),
        _ => {}
    })
    .await
    .unwrap();
    assert_eq!(args, cfg.args());
    assert_eq!(
        PathBuf::from(cwd.unwrap()).canonicalize().unwrap(),
        dir.path().canonicalize().unwrap()
    );
    assert!(out.succeeded());
}

#[tokio::test]
async fn stop_sends_sigint_and_keeps_cost() {
    let dir = tempfile::tempdir().unwrap();
    // Like the real CLI (recorded in interrupted.jsonl): on SIGINT, print a
    // final error result with the cost so far, and exit 0.
    let bin = fake_claude(
        dir.path(),
        r#"trap 'echo "{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"session_id\":\"s9\",\"total_cost_usd\":0.05,\"terminal_reason\":\"aborted_streaming\"}"; exit 0' INT
trap 'echo got-term >&2; exit 143' TERM
echo '{"type":"system","subtype":"init","session_id":"s9"}'
while :; do sleep 0.05; done"#,
    );
    let mut cfg = RunConfig::new(dir.path(), "long task");
    cfg.claude_bin = bin;
    let mut run = Run::spawn(&cfg).unwrap();

    // Own process group, so a Ctrl-C in the user's terminal can't reach it.
    let pid = nix::unistd::Pid::from_raw(run.pid() as i32);
    assert_eq!(nix::unistd::getpgid(Some(pid)).unwrap(), pid);

    let first = run.next_event().await.unwrap().unwrap();
    assert!(matches!(first, Event::Init(_)));
    assert_eq!(run.session_id(), Some("s9"));

    run.stopper().stop().unwrap();
    let out = tokio::time::timeout(Duration::from_secs(5), run.wait())
        .await
        .expect("run stopped")
        .unwrap();
    assert_eq!(out.exit_code, Some(0)); // real claude exits 0 after SIGINT
    assert!(!out.stderr.contains("got-term"));
    let r = out.result.unwrap();
    assert!(r.is_error);
    assert_eq!(r.terminal_reason.as_deref(), Some("aborted_streaming"));
    assert_eq!(out.session_id.as_deref(), Some("s9"));
    assert!((r.total_cost_usd - 0.05).abs() < 1e-9);
}

/// As 2.1.354 does with a server it started: it says `keep_alive` for ever.
#[tokio::test]
async fn one_that_left_a_server_running_ends_after_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_claude(
        dir.path(),
        r#"trap 'exit 130' INT
echo '{"type":"system","subtype":"init","session_id":"s1"}'
echo '{"type":"system","subtype":"task_started","task_id":"t","task_type":"local_bash","description":"d"}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1","total_cost_usd":0.5}'
while :; do echo '{"type":"keep_alive"}'; sleep 0.2; done"#,
    );
    let mut cfg = RunConfig::new(dir.path(), "start it");
    cfg.claude_bin = bin;
    let run = tokio::time::timeout(Duration::from_secs(20), run_task(&cfg, |_| {}));
    let out = run.await.expect("it never ended").unwrap();
    assert!(out.succeeded(), "{out:?}");
    assert_eq!(out.cost_usd(), 0.5);
}

#[tokio::test]
async fn missing_binary_is_said() {
    let mut cfg = RunConfig::new(".", "x");
    cfg.claude_bin = "/nonexistent/claude".into();
    assert!(matches!(
        Run::spawn(&cfg),
        Err(mellifer_runner_claude::Error::NotInstalled)
    ));
}

fn events(name: &str) -> Vec<Event> {
    std::fs::read_to_string(fixture(name))
        .unwrap()
        .lines()
        .map(|l| parse_line(l).unwrap())
        .collect()
}

fn result_of(evs: &[Event]) -> &mellifer_runner_claude::RunResult {
    evs.iter()
        .find_map(|e| match e {
            Event::Result(r) => Some(r),
            _ => None,
        })
        .expect("result line")
}

#[test]
fn recorded_interrupt_keeps_cost() {
    let evs = events("interrupted.jsonl");
    let r = result_of(&evs);
    assert!(r.is_error);
    assert_eq!(r.subtype.as_deref(), Some("error_during_execution"));
    assert_eq!(r.terminal_reason.as_deref(), Some("aborted_streaming"));
    assert!(r.total_cost_usd > 0.0);
}

#[test]
fn recorded_denial_is_listed() {
    let evs = events("denied.jsonl");
    let r = result_of(&evs);
    assert!(!r.is_error);
    assert_eq!(r.permission_denials.len(), 1);
    assert_eq!(r.permission_denials[0].tool_name, "Bash");
    assert_eq!(
        r.permission_denials[0].tool_input["command"],
        "python3 -m unittest"
    );
    // Resumed runs report the session they resumed.
    assert_eq!(
        r.session_id,
        result_of(&events("interrupted.jsonl")).session_id
    );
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
