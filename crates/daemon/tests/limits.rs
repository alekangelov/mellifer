//! A crew that runs into the user's claude usage limit waits and goes on by
//! itself. Fake `claude`, no network; runs on every OS.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mellifer_core::{Agent, Goal, GoalStatus, Run, RunStatus};
use mellifer_daemon::{Config, Daemon, api, limits};
use mellifer_protocol::method;
use serde_json::json;

const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"s1"}"#;
const LIMIT: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":@RESET@,"isUsingOverage":false}}"#;
const HIT: &str = r#"{"type":"result","subtype":"success","is_error":true,"result":"limit","session_id":"s1","total_cost_usd":@TOTAL@}"#;

#[cfg(windows)]
mod fake;

/// Hits the limit on every call and logs its arguments. Each call costs $0.25;
/// like claude's, the total it gives covers the whole session. On Windows it
/// is started as npm installs it.
fn fake_claude(dir: &Path, reset: i64) -> PathBuf {
    let src = dir.join("fake.rs");
    let limit = LIMIT.replace("@RESET@", &reset.to_string());
    let body = format!(
        r##"use std::io::Write;
fn main() {{
    let log = std::env::current_exe().unwrap().with_file_name("args.log");
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    writeln!(f, "call {{}}", args.join(" ")).unwrap();
    let calls = std::fs::read_to_string(log).unwrap().matches("call ").count();
    println!("{{}}", r#"{INIT}"#);
    println!("{{}}", r#"{limit}"#);
    println!("{{}}", r#"{HIT}"#.replace("@TOTAL@", &(calls as f64 * 0.25).to_string()));
    std::process::exit(1);
}}
"##
    );
    std::fs::write(&src, body).unwrap();
    let exe = dir.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new("rustc").arg(&src).arg("-o").arg(&exe).status();
    assert!(built.unwrap().success());
    #[cfg(windows)]
    let exe = fake::npm(&exe);
    exe
}

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    reset: i64,
}

impl Env {
    fn new() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let reset = mellifer_store::now() + 3600;
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "t"],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            let git = Command::new("git").args(args).current_dir(&repo).status();
            assert!(git.unwrap().success());
        }
        let d = Daemon::new(Config {
            socket: home.join("d.sock"),
            db: home.join("mellifer.db"),
            home,
            claude_bin: fake_claude(tmp.path(), reset),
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
        let e = Env { d, tmp, reset };
        e.call(method::CREW_ADD, json!({"name": "web", "repo": repo}));
        e.call(method::GOAL_CREATE, json!({"crew": "web", "text": "x"}));
        e
    }

    fn call(&self, m: &str, p: serde_json::Value) {
        api::handle(&self.d, m, p).unwrap_or_else(|e| panic!("{m}: {}", e.message));
    }

    fn goal(&self) -> Goal {
        self.d.db(|s| s.goal(1)).unwrap()
    }

    fn runs(&self) -> Vec<Run> {
        self.d.db(|s| s.runs_for_goal(1)).unwrap()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("args.log")).unwrap_or_default()
    }

    /// The goal waits for its limit and has cost `spent` so far.
    async fn waiting_at(&self, spent: f64) {
        for _ in 0..400 {
            let g = self.goal();
            if g.spent_usd == spent && limits::waits_until(&g).is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{:?} {:?}\n{}", self.goal(), self.runs(), self.log());
    }

    fn limit_reset_a_second_ago(&self) {
        let past = limits::note(Agent::Claude, mellifer_store::now() - 1);
        self.d
            .db(|s| s.set_goal_status(1, GoalStatus::Paused, Some(&past)))
            .unwrap();
        self.d.wake();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_used_up_plan_pauses_the_goal_and_it_goes_on_after_the_reset() {
    let e = Env::new();
    let srv = tokio::spawn(e.d.clone().serve(Duration::from_secs(2)));
    e.waiting_at(0.25).await;
    assert_eq!(limits::waits_until(&e.goal()), Some(e.reset + 60));
    // One stopped run: not failed, not retried.
    let runs = e.runs();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].status, RunStatus::Stopped);
    assert_eq!(runs[0].error.as_deref(), Some("claude usage limit"));

    e.limit_reset_a_second_ago();
    e.waiting_at(0.5).await;
    assert_eq!(e.runs().len(), 1, "the same run went on");
    assert!(e.log().contains("--resume s1"), "{}", e.log());

    // Paused by hand meanwhile, it stays paused.
    e.call(method::PAUSE, json!({"goal_id": 1}));
    assert_eq!(e.goal().status, GoalStatus::Paused);
    assert_eq!(limits::waits_until(&e.goal()), None);

    e.d.request_shutdown();
    srv.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_goal_without_budget_does_not_go_on() {
    let e = Env::new();
    let srv = tokio::spawn(e.d.clone().serve(Duration::from_secs(2)));
    e.waiting_at(0.25).await;
    e.d.db(|s| s.add_goal_spend(1, 1000.0)).unwrap();
    e.limit_reset_a_second_ago();
    for _ in 0..100 {
        if e.goal().note.as_deref() == Some("budget reached") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(e.goal().note.as_deref(), Some("budget reached"));
    assert_eq!(e.log().matches("call ").count(), 1);
    e.d.request_shutdown();
    srv.await.unwrap().unwrap();
}
