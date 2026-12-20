//! End-to-end daemon tests with a fake `claude`, a fake `gh` and a bare
//! `origin`. No network and no real agents.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mellifer_core::{Author, GoalStatus, RunKind, RunStatus};
use mellifer_daemon::{Config, Daemon, api};
use mellifer_protocol::{Client, PingResult, StatusResult, method};
use serde_json::{Value, json};

fn sh(dir: &Path, cmd: &str) -> String {
    let o = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{cmd}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn write_exe(path: &Path, body: &str) {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, body).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

/// A fake `claude`: the lead prints the plan from `plan.json`; workers write a
/// file named after their task and commit it. Prompts containing FAIL fail;
/// SLOW runs until SIGINT (and finish when resumed).
fn fake_claude(dir: &Path, lead_cost: f64) -> PathBuf {
    let path = dir.join("claude");
    let plan = dir.join("plan.json");
    write_exe(
        &path,
        &format!(
            r#"#!/bin/sh
prompt=""; schema=0; resume=""
while [ $# -gt 0 ]; do
  case "$1" in
    --json-schema=*) schema=1;;
    --resume) shift; resume="$1";;
    --) shift; prompt="$1"; break;;
  esac
  shift
done
sid="${{resume:-sess-$$}}"
echo "{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"$sid\"}}"
echo '{{"type":"system","subtype":"hook_response","output":"private"}}'
if [ $schema = 1 ]; then
  printf '{{"type":"result","subtype":"success","is_error":false,"session_id":"%s","total_cost_usd":{lead_cost},"result":"planned","structured_output":%s}}\n' "$sid" "$(cat '{plan}')"
  exit 0
fi
case "$prompt" in
  *FAIL*)
    echo "{{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"session_id\":\"$sid\",\"total_cost_usd\":0.05,\"result\":\"tests broke\"}}"
    exit 1;;
  *SLOW*)
    if [ -z "$resume" ]; then
      trap 'echo "{{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"session_id\":\"$sid\",\"total_cost_usd\":0.02,\"terminal_reason\":\"aborted_streaming\"}}"; exit 0' INT
      while :; do sleep 0.05; done
    fi;;
esac
if [ -n "$resume" ]; then case "$prompt" in *interrupted*) ;; *) echo "bad resume prompt" >&2; exit 3;; esac; fi
name=$(printf '%s' "$prompt" | head -1 | tr -c 'a-zA-Z0-9' '-')
[ -n "$resume" ] && name="resumed-$resume"
echo "$prompt" > "$name.txt"
git add -A >/dev/null && git commit -qm "task $name" >/dev/null
echo "{{\"type\":\"assistant\",\"session_id\":\"$sid\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"did it\"}}]}}}}"
echo "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"$sid\",\"total_cost_usd\":0.1,\"result\":\"Wrote $name.txt\",\"permission_denials\":[]}}"
"#,
            plan = plan.display()
        ),
    );
    path
}

fn codex_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/codex")
        .join(name)
}

/// A fake `codex app-server` (tests/fixtures/codex/fake_codex.py) replaying
/// `fixtures` in turn: the first run gets the first, the next run the next.
fn fake_codex(dir: &Path, fixtures: &[&str]) {
    let mut body = String::from(
        "#!/bin/sh\nn=$(cat \"$0.count\" 2>/dev/null || echo 0)\necho $((n+1)) > \"$0.count\"\ncase $n in\n",
    );
    for (i, f) in fixtures.iter().enumerate() {
        body.push_str(&format!(
            "  {i}) exec python3 '{}' '{}' '{}' \"$@\";;\n",
            codex_fixture("fake_codex.py").display(),
            codex_fixture(f).display(),
            dir.join("codex.log").display()
        ));
    }
    body.push_str("esac\necho 'fake codex: no more fixtures' >&2\nexit 9\n");
    write_exe(&dir.join("codex"), &body);
}

fn set_plan(dir: &Path, titles: &[&str]) {
    let tasks: Vec<Value> = titles
        .iter()
        .map(|t| json!({"title": t, "prompt": format!("do {t}")}))
        .collect();
    let plan = json!({"summary": "split it", "check_in": "Here is the plan.", "tasks": tasks});
    std::fs::write(dir.join("plan.json"), plan.to_string()).unwrap();
}

struct Env {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    repo: PathBuf,
    origin: PathBuf,
    d: Daemon,
}

fn setup(lead_cost: f64, test_cmd: &str) -> Env {
    setup_with(lead_cost, test_cmd, "claude")
}

/// `agent` is the crew's worker agent. A codex crew runs `<dir>/codex`,
/// which a test writes with [`fake_codex`] (or leaves missing).
fn setup_with(lead_cost: f64, test_cmd: &str, agent: &str) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let origin = dir.join("origin.git");
    sh(&dir, "git init -q --bare -b main origin.git");
    let repo = dir.join("web");
    std::fs::create_dir(&repo).unwrap();
    sh(
        &repo,
        "git init -q -b main && git config user.email t@example.com && git config user.name t \
         && echo hi > README.md && git add . && git commit -qm init && git remote add origin ../origin.git \
         && git push -q origin main",
    );
    let claude = fake_claude(&dir, lead_cost);
    let gh = dir.join("gh");
    write_exe(
        &gh,
        &format!(
            "#!/bin/sh\necho \"$@\" > '{}'\necho 'Creating pull request...'\necho https://github.com/acme/web/pull/7\n",
            dir.join("gh-args").display()
        ),
    );
    let home = dir.join("home");
    let cfg = Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: claude,
        codex_bin: dir.join("codex"),
        gh_bin: gh,
        max_live: 6,
        tick: Duration::from_millis(50),
        keep_awake: false,
    };
    let d = Daemon::new(cfg).unwrap();
    call(
        &d,
        method::CREW_ADD,
        json!({"name": "web", "repo": repo, "test_cmd": test_cmd, "max_parallel": 2, "agent": agent}),
    );
    Env {
        _tmp: tmp,
        dir,
        repo,
        origin,
        d,
    }
}

fn call(d: &Daemon, m: &str, p: Value) -> Value {
    api::handle(d, m, p).unwrap_or_else(|e| panic!("{m} failed: {}", e.message))
}

fn status(d: &Daemon) -> StatusResult {
    serde_json::from_value(call(d, method::STATUS, Value::Null)).unwrap()
}

fn goal_status(d: &Daemon, id: i64) -> GoalStatus {
    d.db(|s| s.goal(id)).unwrap().status
}

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..400 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn chat(d: &Daemon) -> Vec<(Author, String)> {
    let v = call(d, method::CHAT_LIST, json!({"crew": "web"}));
    v.as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                serde_json::from_value(c["author"].clone()).unwrap(),
                c["text"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn start(d: &Daemon) -> tokio::task::JoinHandle<()> {
    let d = d.clone();
    tokio::spawn(async move {
        d.serve(Duration::from_secs(5)).await.unwrap();
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn goal_becomes_three_workers_and_a_pr() {
    let e = setup(0.2, "test -f README.md && echo proof-ok");
    set_plan(&e.dir, &["alpha task", "beta task", "gamma task"]);
    let srv = start(&e.d);

    // The socket works too.
    let sock = e.d.config().socket.clone();
    wait_for("socket", || sock.exists()).await;
    let ping: PingResult = tokio::task::spawn_blocking(move || {
        Client::connect(&sock)
            .unwrap()
            .call(method::PING, ())
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(ping.pid, std::process::id());

    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "Ship three files", "done_when": "three files exist", "budget_usd": 5.0}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("goal done", || goal_status(&e.d, gid) == GoalStatus::Done).await;

    let runs = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
    let workers: Vec<_> = runs.iter().filter(|r| r.kind == RunKind::Worker).collect();
    assert_eq!(workers.len(), 3);
    assert!(workers.iter().all(|r| r.status == RunStatus::Succeeded));
    // Each worker had its own worktree and branch.
    let mut wts: Vec<_> = workers
        .iter()
        .map(|r| r.worktree.clone().unwrap())
        .collect();
    wts.dedup();
    assert_eq!(wts.len(), 3);
    assert!(
        wts.iter()
            .all(|w| w.starts_with(e.dir.join(".mellifer-worktrees/web")))
    );
    // Hook output is not stored.
    let evs = e.d.db(|s| s.events(workers[0].id, 0, 100)).unwrap();
    assert!(!evs.iter().any(|ev| ev.json.contains("hook_response")));
    assert!(evs.iter().any(|ev| ev.json.contains("did it")));

    let goal = e.d.db(|s| s.goal(gid)).unwrap();
    assert_eq!(
        goal.pr_url.as_deref(),
        Some("https://github.com/acme/web/pull/7")
    );
    let branch = goal.branch.unwrap();
    assert_eq!(branch, format!("mellifer/goal-{gid}-ship-three-files"));
    assert!((goal.spent_usd - 0.5).abs() < 1e-9);

    // The goal branch was pushed and holds all three tasks as merges.
    let files = sh(&e.origin, &format!("git ls-tree --name-only {branch}"));
    for t in ["alpha-task", "beta-task", "gamma-task"] {
        assert!(files.contains(t), "{t} missing in {files}");
    }
    let merges = sh(&e.origin, &format!("git log --merges --format=%s {branch}"));
    assert_eq!(merges.lines().count(), 3);
    // gh got the body and no --draft (tests passed).
    let gh_args = std::fs::read_to_string(e.dir.join("gh-args")).unwrap();
    assert!(gh_args.contains("pr create --head mellifer/goal-"));
    assert!(!gh_args.contains("--draft"));
    // Worktrees cleaned up, branches kept.
    assert_eq!(mellifer_worktree::list(&e.repo).unwrap().len(), 1);

    let msgs = chat(&e.d);
    let text: Vec<&str> = msgs.iter().map(|(_, t)| t.as_str()).collect();
    assert!(text[0].starts_with("/goal Ship three files done when: three files exist"));
    assert!(msgs.iter().any(|(a, t)| *a == Author::Lead
        && t.contains("Here is the plan.")
        && t.contains("3. gamma task")));
    assert_eq!(text.iter().filter(|t| t.starts_with("✓ ")).count(), 3);
    assert!(text.iter().any(
        |t| t.contains("ready for review: https://github.com/acme/web/pull/7")
            && t.contains("Tests passed")
    ));

    let st = status(&e.d);
    assert_eq!((st.running, st.queued, st.needs_you), (0, 0, 0));
    assert!((st.today_usd - 0.5).abs() < 1e-9);

    e.d.request_shutdown();
    srv.await.unwrap();
    assert!(!e.d.config().socket.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_task_retries_once_then_stops_goal() {
    let e = setup(0.01, "true");
    set_plan(&e.dir, &["FAIL always"]);
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "break it"}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("goal failed", || {
        goal_status(&e.d, gid) == GoalStatus::Failed
    })
    .await;
    let workers: Vec<_> =
        e.d.db(|s| s.runs_for_goal(gid))
            .unwrap()
            .into_iter()
            .filter(|r| r.kind == RunKind::Worker)
            .collect();
    assert_eq!(
        workers.iter().map(|r| r.attempt).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(workers.iter().all(|r| r.status == RunStatus::Failed));
    assert_eq!(workers[0].error.as_deref(), Some("tests broke"));
    let text: Vec<String> = chat(&e.d).into_iter().map(|(_, t)| t).collect();
    assert!(text.iter().any(|t| t.contains("Retrying once")));
    assert!(text.iter().any(|t| t.contains("failed twice")));
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_stops_with_sigint_and_resume_continues_session() {
    let e = setup(0.01, "");
    set_plan(&e.dir, &["SLOW job"]);
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "slow goal"}),
    );
    let gid = g["id"].as_i64().unwrap();
    let running_worker = || {
        e.d.db(|s| s.runs_for_goal(gid))
            .unwrap()
            .into_iter()
            .find(|r| {
                r.kind == RunKind::Worker
                    && r.status == RunStatus::Running
                    && r.session_id.is_some()
            })
    };
    wait_for("worker running", || running_worker().is_some()).await;
    let session = running_worker().unwrap().session_id.unwrap();
    assert_eq!(status(&e.d).running, 1);

    call(&e.d, method::PAUSE, json!({"goal_id": gid}));
    let worker = || {
        e.d.db(|s| s.runs_for_goal(gid))
            .unwrap()
            .into_iter()
            .find(|r| r.kind == RunKind::Worker)
            .unwrap()
    };
    wait_for("worker stopped", || worker().status == RunStatus::Stopped).await;
    assert_eq!(goal_status(&e.d, gid), GoalStatus::Paused);
    assert!((worker().cost_usd - 0.02).abs() < 1e-9);
    assert_eq!(status(&e.d).needs_you, 1);

    // Resume from the crew chat: the same run picks up the same session.
    api::chat_send(&e.d, "web", &format!("/resume #{gid}")).unwrap();
    wait_for("goal done", || goal_status(&e.d, gid) == GoalStatus::Done).await;
    let w = worker();
    assert_eq!(w.status, RunStatus::Succeeded);
    assert_eq!(w.session_id.as_deref(), Some(session.as_str()));
    assert!((w.cost_usd - 0.12).abs() < 1e-9);
    let branch = e.d.db(|s| s.goal(gid)).unwrap().branch.unwrap();
    let files = sh(&e.origin, &format!("git ls-tree --name-only {branch}"));
    assert!(files.contains(&format!("resumed-{session}.txt")), "{files}");
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn budget_pauses_goal_and_budget_command_resumes_it() {
    let e = setup(1.0, "");
    set_plan(&e.dir, &["one"]);
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "pricey", "budget_usd": 0.9}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("paused", || goal_status(&e.d, gid) == GoalStatus::Paused).await;
    let goal = e.d.db(|s| s.goal(gid)).unwrap();
    assert_eq!(goal.note.as_deref(), Some("budget reached"));
    // The planned worker waits while paused.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let w = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
    assert!(
        w.iter()
            .any(|r| r.kind == RunKind::Worker && r.status == RunStatus::Queued)
    );

    let posted = api::chat_send(&e.d, "web", &format!("/budget #{gid} 5")).unwrap();
    assert!(
        posted
            .iter()
            .any(|c| c.text.contains("budget is now $5.00"))
    );
    wait_for("done", || goal_status(&e.d, gid) == GoalStatus::Done).await;
    let goal = e.d.db(|s| s.goal(gid)).unwrap();
    assert!(goal.pr_url.is_some(), "{:?}", goal.note);
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_commands() {
    let e = setup(0.01, "");
    set_plan(&e.dir, &["SLOW x"]);
    let srv = start(&e.d);
    let out = api::chat_send(
        &e.d,
        "web",
        "/goal Make it fast done when: p99 < 50ms budget: 3",
    )
    .unwrap();
    assert_eq!(out[0].author, Author::You);
    assert!(
        out.iter()
            .any(|c| c.author == Author::Lead && c.text.contains("budget $3.00"))
    );
    let goals = e.d.db(|s| s.goals(None, false)).unwrap();
    assert_eq!(goals[0].done_when.as_deref(), Some("p99 < 50ms"));

    let out = api::chat_send(&e.d, "web", "/status").unwrap();
    assert!(out.last().unwrap().text.contains("Standup for web"));
    let out = api::chat_send(&e.d, "web", "/dance").unwrap();
    assert!(out.last().unwrap().text.contains("unknown command"));
    let out = api::chat_send(&e.d, "web", "nice work").unwrap();
    assert_eq!(out.len(), 1);
    api::chat_send(&e.d, "web", "/pause").unwrap();
    assert_eq!(goal_status(&e.d, goals[0].id), GoalStatus::Paused);
    assert!(api::chat_send(&e.d, "nope", "hi").is_err());
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_crew_workers_run_through_app_server() {
    let e = setup_with(0.2, "test -f codex-did-it.txt && echo proof-ok", "codex");
    fake_codex(&e.dir, &["daemon-worker.jsonl"]);
    set_plan(&e.dir, &["codex task"]);
    let crews = call(&e.d, method::CREW_LIST, Value::Null);
    assert_eq!(crews[0]["agent"], "codex");
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "Codex goal"}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("goal done", || goal_status(&e.d, gid) == GoalStatus::Done).await;

    let runs = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
    let lead = runs.iter().find(|r| r.kind == RunKind::Lead).unwrap();
    assert_eq!(lead.agent, mellifer_core::Agent::Claude);
    let w = runs.iter().find(|r| r.kind == RunKind::Worker).unwrap();
    assert_eq!(w.agent, mellifer_core::Agent::Codex);
    assert_eq!(w.status, RunStatus::Succeeded);
    assert_eq!(w.session_id.as_deref(), Some("thr_worker"));
    assert_eq!(w.result_text.as_deref(), Some("Wrote codex-did-it.txt."));
    assert_eq!(w.cost_usd, 0.0);
    assert_eq!(w.denial_count(), 1);
    assert_eq!(w.denials[0]["tool_name"], "commandExecution");

    // The worker ran in its own worktree with the worker prompt.
    let sent = std::fs::read_to_string(e.dir.join("codex.log")).unwrap();
    assert!(sent.contains("codex task"), "{sent}");
    assert!(sent.contains("You are a worker in a crew"), "{sent}");
    assert!(sent.contains(".mellifer-worktrees/web"), "{sent}");

    // Its events are stored; account notices and deltas are not.
    let evs = e.d.db(|s| s.events(w.id, 0, 100)).unwrap();
    assert!(evs.iter().any(|ev| ev.json.contains("turn/completed")));
    assert!(!evs.iter().any(|ev| ev.json.contains("account/")));

    // The daemon committed the uncommitted file, merged it and proved it.
    let goal = e.d.db(|s| s.goal(gid)).unwrap();
    let branch = goal.branch.unwrap();
    let files = sh(&e.origin, &format!("git ls-tree --name-only {branch}"));
    assert!(files.contains("codex-did-it.txt"), "{files}");
    assert!(goal.pr_url.is_some());
    let text: Vec<String> = chat(&e.d).into_iter().map(|(_, t)| t).collect();
    assert!(
        text.iter()
            .any(|t| t.starts_with("✓ ") && t.contains("1 permission denial")),
        "{text:?}"
    );
    assert!(text.iter().any(|t| t.contains("Tests passed")), "{text:?}");
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_pause_interrupts_and_resume_continues_thread() {
    let e = setup_with(0.01, "", "codex");
    fake_codex(&e.dir, &["daemon-interrupt.jsonl", "daemon-resume.jsonl"]);
    set_plan(&e.dir, &["slow codex job"]);
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "slow codex goal"}),
    );
    let gid = g["id"].as_i64().unwrap();
    let worker = || {
        e.d.db(|s| s.runs_for_goal(gid))
            .unwrap()
            .into_iter()
            .find(|r| r.kind == RunKind::Worker)
    };
    wait_for("worker running", || {
        worker().is_some_and(|w| w.status == RunStatus::Running && w.session_id.is_some())
    })
    .await;
    // Wait until the turn is started, so the pause becomes turn/interrupt.
    let log = e.dir.join("codex.log");
    wait_for("turn started", || {
        std::fs::read_to_string(&log).is_ok_and(|l| l.contains("turn/start"))
    })
    .await;
    call(&e.d, method::PAUSE, json!({"goal_id": gid}));
    wait_for("worker stopped", || {
        worker().unwrap().status == RunStatus::Stopped
    })
    .await;
    assert_eq!(goal_status(&e.d, gid), GoalStatus::Paused);
    let sent = std::fs::read_to_string(&log).unwrap();
    assert!(sent.contains("turn/interrupt"), "{sent}");

    api::chat_send(&e.d, "web", &format!("/resume #{gid}")).unwrap();
    wait_for("goal done", || goal_status(&e.d, gid) == GoalStatus::Done).await;
    let w = worker().unwrap();
    assert_eq!(w.status, RunStatus::Succeeded);
    assert_eq!(w.session_id.as_deref(), Some("thr_slow"));
    let branch = e.d.db(|s| s.goal(gid)).unwrap().branch.unwrap();
    let files = sh(&e.origin, &format!("git ls-tree --name-only {branch}"));
    assert!(files.contains("resumed-by-codex.txt"), "{files}");
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missing_codex_fails_with_a_clear_check_in() {
    // No fake codex is written: `<dir>/codex` doesn't exist.
    let e = setup_with(0.01, "", "codex");
    set_plan(&e.dir, &["needs codex"]);
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "no codex"}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("goal failed", || {
        goal_status(&e.d, gid) == GoalStatus::Failed
    })
    .await;
    let w = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
    let w = w.iter().find(|r| r.kind == RunKind::Worker).unwrap();
    assert_eq!(
        w.error.as_deref(),
        Some("codex is not installed; install it and sign in inside codex")
    );
    let text: Vec<String> = chat(&e.d).into_iter().map(|(_, t)| t).collect();
    assert!(
        text.iter()
            .any(|t| t.contains("codex is not installed; install it and sign in inside codex")),
        "{text:?}"
    );
    e.d.request_shutdown();
    srv.await.unwrap();
}
