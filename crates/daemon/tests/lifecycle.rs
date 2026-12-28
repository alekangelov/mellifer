//! End-to-end daemon tests with a fake `claude`, a fake `gh` and a bare
//! `origin`. No network and no real agents.
#![cfg(unix)] // the fakes are shell scripts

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
    runnable(&tmp);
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
[ "$1" = "--version" ] && {{ echo "9.9.9 (fake claude)"; exit 0; }}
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
        "#!/bin/sh\n[ \"$1\" = --version ] && { echo 'codex-cli 0.0.0 (fake)'; exit 0; }\n[ \"$1\" = login ] && exit 0\nn=$(cat \"$0.count\" 2>/dev/null || echo 0)\necho $((n+1)) > \"$0.count\"\n",
    );
    // Where it is started. It is never told: it would trust the folder for good.
    body.push_str(&format!(
        "echo \"in $(pwd -P)\" >> '{}'\ncase $n in\n",
        dir.join("codex.log").display()
    ));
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

/// A fake `ssh` (tests/fixtures/ssh/fake_ssh.sh) whose "box" is
/// `<dir>/boxhome`, with `<dir>` (the fake claude and codex) on its PATH. The
/// box has the sandbox's tools whether or not this machine does: a check only
/// looks whether they are there.
fn fake_ssh(dir: &Path) -> PathBuf {
    for tool in ["bwrap", "socat"] {
        write_exe(&dir.join(tool), "#!/bin/sh\nexit 0\n");
    }
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/ssh/fake_ssh.sh");
    let path = dir.join("ssh");
    write_exe(
        &path,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{argv}'\nFAKE_SSH_HOME='{home}' FAKE_SSH_PATH='{bin}' FAKE_SSH_LOG='{log}' exec '{fx}' \"$@\"\n",
            argv = dir.join("ssh-argv.log").display(),
            home = dir.join("boxhome").display(),
            bin = dir.display(),
            log = dir.join("ssh.log").display(),
            fx = fixture.display(),
        ),
    );
    path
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
    let ssh = fake_ssh(&dir);
    let home = dir.join("home");
    let cfg = Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: claude,
        codex_bin: dir.join("codex"),
        gh_bin: gh,
        ssh_bin: ssh,
        max_live: 6,
        tick: Duration::from_millis(50),
        keep_awake: false,
        ssh_mux: true,
        box_link: None,
        auto_ports: false,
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
    // Only for what never comes: a busy computer can take over 20 s.
    let begun = std::time::Instant::now();
    while begun.elapsed() < Duration::from_secs(180) {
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
    // The file is there a moment before anybody listens.
    wait_for("socket", || {
        std::os::unix::net::UnixStream::connect(&sock).is_ok()
    })
    .await;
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
    // Said after the goal's state is written.
    wait_for("the chat says it", || {
        chat(&e.d).iter().any(|(_, t)| t.contains("failed twice"))
    })
    .await;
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
    // $0.10 is claude's total for the session, the first part included.
    assert!((w.cost_usd - 0.1).abs() < 1e-9);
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
async fn a_service_that_stops_leaves_no_agent_behind() {
    let e = setup(0.01, "");
    set_plan(&e.dir, &["SLOW job"]);
    let srv = start(&e.d);
    let p = json!({"crew": "web", "text": "slow goal"});
    let gid = call(&e.d, method::GOAL_CREATE, p)["id"].as_i64().unwrap();
    let worker = || {
        let runs = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
        runs.into_iter().find(|r| r.kind == RunKind::Worker)
    };
    wait_for("worker running", || {
        worker().is_some_and(|w| w.status == RunStatus::Running && w.session_id.is_some())
    })
    .await;
    let agents = || {
        let mut c = std::process::Command::new("pgrep");
        let out = c.arg("-f").arg(e.dir.join("claude")).output().unwrap();
        String::from_utf8_lossy(&out.stdout).lines().count()
    };
    assert_eq!(agents(), 1);
    e.d.request_shutdown();
    srv.await.unwrap();
    assert_eq!(agents(), 0);
    assert_eq!(worker().unwrap().status, RunStatus::Stopped);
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
    assert!(!sent.contains("\"cwd\""), "{sent}");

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

// ---- boxes: the fake ssh runs "remote" commands locally in <dir>/boxhome ----

async fn acall(d: &Daemon, m: &str, p: Value) -> Value {
    api::handle_async(d, m, p)
        .await
        .unwrap_or_else(|e| panic!("{m} failed: {}", e.message))
}

fn ssh_log(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("ssh.log")).unwrap_or_default()
}

fn status_info(d: &Daemon) -> mellifer_protocol::StatusInfo {
    serde_json::from_value(call(d, method::STATUS, Value::Null)).unwrap()
}

/// Worktrees left on the fake box.
fn box_worktrees(dir: &Path) -> Vec<String> {
    let root = dir.join("boxhome/.mellifer/worktrees");
    let mut out = Vec::new();
    for crew in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        for wt in std::fs::read_dir(crew.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            out.push(wt.file_name().to_string_lossy().into_owned());
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overflow_runs_extra_workers_on_a_box_and_merges_them() {
    let e = setup(0.1, "ls *.txt && echo proof-ok");
    set_plan(&e.dir, &["alpha task", "beta task", "gamma task"]);
    let b = acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "hz1", "destination": "root@box.example"}),
    )
    .await;
    assert_eq!(b["health"], "ok", "{b}");
    assert!(b["latency_ms"].is_u64());
    assert_eq!(b["check"]["claude"], "9.9.9 (fake claude)");
    let crew = call(
        &e.d,
        method::CREW_UPDATE,
        json!({"name": "web", "boxes": ["hz1"], "run_mode": "overflow", "max_parallel": 1}),
    );
    assert_eq!(crew["run_mode"], "overflow");
    assert_eq!(crew["boxes"], json!(["hz1"]));

    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "Three files, some remote"}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("goal done", || goal_status(&e.d, gid) == GoalStatus::Done).await;

    let st = status_info(&e.d);
    let runs = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
    let workers: Vec<_> = runs.iter().filter(|r| r.kind == RunKind::Worker).collect();
    assert_eq!(workers.len(), 3);
    assert!(workers.iter().all(|r| r.status == RunStatus::Succeeded));
    let lead = runs.iter().find(|r| r.kind == RunKind::Lead).unwrap();
    assert_eq!(st.run_box(lead.id), None, "the lead plans on the Mac");
    let on_box: Vec<_> = workers
        .iter()
        .filter(|r| st.run_box(r.id) == Some("hz1"))
        .collect();
    assert!(!on_box.is_empty(), "nothing overflowed to the box");
    assert!(on_box.len() < 3, "the Mac took its slot first");
    // The remote worker ran in a worktree on the box.
    for r in &on_box {
        let wt = r.worktree.clone().unwrap();
        assert!(
            wt.starts_with(e.dir.join("boxhome/.mellifer/worktrees")),
            "{}",
            wt.display()
        );
    }
    assert_eq!(st.boxes[0].name, "hz1");
    assert_eq!(st.crew_boxes.values().next().unwrap().boxes, ["hz1"]);

    // Everything was fetched back and merged on the Mac, and proved.
    let branch = e.d.db(|s| s.goal(gid)).unwrap().branch.unwrap();
    let files = sh(&e.origin, &format!("git ls-tree --name-only {branch}"));
    for t in ["alpha-task", "beta-task", "gamma-task"] {
        assert!(files.contains(t), "{t} missing in {files}");
    }
    let text: Vec<String> = chat(&e.d).into_iter().map(|(_, t)| t).collect();
    assert!(text.iter().any(|t| t.contains("Tests passed")), "{text:?}");
    // Box worktrees are gone; the bare repo stays.
    assert!(
        box_worktrees(&e.dir).is_empty(),
        "{:?}",
        box_worktrees(&e.dir)
    );
    assert!(
        e.dir
            .join("boxhome/.mellifer/repos/1-web.git/HEAD")
            .exists()
    );
    // Every ssh call used the safe options and `--` before the command.
    let log = ssh_log(&e.dir);
    assert!(log.contains("dest=root@box.example"), "{log}");
    assert!(log.contains("git-receive-pack"), "{log}");
    assert!(log.contains("git-upload-pack"), "{log}");
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn box_run_stops_with_sigint_over_ssh_and_resumes_on_the_same_box() {
    let e = setup(0.01, "");
    set_plan(&e.dir, &["SLOW job"]);
    let b = acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "hz1", "destination": "hz1-alias"}),
    )
    .await;
    // Never reach a real claude: the box must see the fake.
    assert_eq!(b["check"]["claude"], "9.9.9 (fake claude)");
    acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "hz2", "destination": "hz2-alias"}),
    )
    .await;
    call(
        &e.d,
        method::CREW_UPDATE,
        json!({"name": "web", "boxes": ["hz1", "hz2"], "run_mode": "box"}),
    );
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "slow on a box"}),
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
    let w = worker().unwrap();
    let placed = status_info(&e.d).run_box(w.id).map(str::to_string).unwrap();
    // The box's pid is known (and stored) once the wrapper printed it.
    wait_for("remote pid", || {
        e.d.db(|s| s.remote_orphans()).is_ok() && ssh_log(&e.dir).contains("mellifer-pid")
    })
    .await;
    assert_eq!(
        status_info(&e.d)
            .boxes
            .iter()
            .map(|b| b.running)
            .sum::<u32>(),
        1
    );

    call(&e.d, method::PAUSE, json!({"goal_id": gid}));
    wait_for("worker stopped", || {
        worker().unwrap().status == RunStatus::Stopped
    })
    .await;
    assert!((worker().unwrap().cost_usd - 0.02).abs() < 1e-9);
    let log = ssh_log(&e.dir);
    assert!(log.contains("kill -INT "), "{log}");
    assert!(!log.contains("TERM"), "{log}");
    // Its worktree stays on the box to resume in.
    assert_eq!(box_worktrees(&e.dir).len(), 1);
    assert!(e.d.db(|s| s.remote_orphans()).unwrap().is_empty());

    api::chat_send(&e.d, "web", &format!("/resume #{gid}")).unwrap();
    wait_for("goal done", || goal_status(&e.d, gid) == GoalStatus::Done).await;
    let w = worker().unwrap();
    assert_eq!(w.status, RunStatus::Succeeded);
    assert_eq!(status_info(&e.d).run_box(w.id), Some(placed.as_str()));
    let branch = e.d.db(|s| s.goal(gid)).unwrap().branch.unwrap();
    let files = sh(&e.origin, &format!("git ls-tree --name-only {branch}"));
    let session = w.session_id.unwrap();
    assert!(files.contains(&format!("resumed-{session}.txt")), "{files}");
    assert!(box_worktrees(&e.dir).is_empty());
    e.d.request_shutdown();
    srv.await.unwrap();
}

/// The service before noted an agent on a box, and its number is another
/// program's by now.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_service_left_on_a_box_is_ended_only_if_it_is_still_that() {
    let e = setup(0.01, "");
    let add = json!({"name": "hz1", "destination": "hz1-alias"});
    acall(&e.d, method::BOX_ADD, add).await;
    let mut other = Command::new("sleep").arg("60").spawn().unwrap();
    e.d.db(|s| {
        let r = s.insert_run(&mellifer_store::NewRun {
            crew_id: s.crews()?[0].id,
            goal_id: None,
            kind: RunKind::Worker,
            agent: mellifer_core::Agent::Claude,
            title: "left".into(),
            prompt: "left".into(),
            attempt: 1,
            session_id: None,
        })?;
        s.set_run_box(r.id, Some("hz1"))?;
        let was = mellifer_core::remote::BoxProc {
            pid: other.id(),
            pgid: None,
            since: "boot.1".into(),
        };
        s.set_remote_proc(r.id, Some(&was))?;
        s.set_run_status(r.id, RunStatus::Stopped, None)
    })
    .unwrap();
    let srv = start(&e.d);
    wait_for("the note is gone", || {
        e.d.db(|s| s.remote_orphans()).unwrap().is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ended = other.try_wait().unwrap();
    let _ = other.kill();
    let _ = other.wait();
    assert_eq!(ended, None, "somebody else's program was ended");
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codex_worker_runs_app_server_on_a_box() {
    let e = setup_with(0.2, "test -f codex-did-it.txt && echo proof-ok", "codex");
    fake_codex(&e.dir, &["daemon-worker.jsonl"]);
    set_plan(&e.dir, &["codex task"]);
    let b = acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "cx", "destination": "ssh://me@cx.example:2222"}),
    )
    .await;
    assert_eq!(b["check"]["codex"], "codex-cli 0.0.0 (fake)");
    call(
        &e.d,
        method::CREW_UPDATE,
        json!({"name": "web", "boxes": ["cx"], "run_mode": "box"}),
    );
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "Codex on a box"}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("goal done", || goal_status(&e.d, gid) == GoalStatus::Done).await;
    let runs = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
    let w = runs.iter().find(|r| r.kind == RunKind::Worker).unwrap();
    assert_eq!(w.session_id.as_deref(), Some("thr_worker"));
    assert_eq!(status_info(&e.d).run_box(w.id), Some("cx"));
    // It is started in the worktree on the box.
    let sent = std::fs::read_to_string(e.dir.join("codex.log")).unwrap();
    assert!(sent.contains("boxhome/.mellifer/worktrees"), "{sent}");
    assert!(!sent.contains("\"cwd\""), "{sent}");
    let branch = e.d.db(|s| s.goal(gid)).unwrap().branch.unwrap();
    let files = sh(&e.origin, &format!("git ls-tree --name-only {branch}"));
    assert!(files.contains("codex-did-it.txt"), "{files}");
    // Codex didn't commit; the fallback commit ran on the box.
    let log = sh(&e.repo, &format!("git log --format=%s {branch}"));
    assert!(log.contains("mellifer: uncommitted work from run"), "{log}");
    assert!(box_worktrees(&e.dir).is_empty());
    assert!(
        ssh_log(&e.dir).contains("dest=me@cx.example ")
            || ssh_log(&e.dir).contains("dest=ssh://me@cx.example:2222")
    );
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn work_that_cannot_be_fetched_stays_on_the_box_and_is_not_done_again() {
    let e = setup_with(0.2, "", "codex");
    // One recording: a second start of the agent would fail.
    fake_codex(&e.dir, &["daemon-worker.jsonl"]);
    set_plan(&e.dir, &["codex task"]);
    acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "cx", "destination": "me@cx.example"}),
    )
    .await;
    call(
        &e.d,
        method::CREW_UPDATE,
        json!({"name": "web", "boxes": ["cx"], "run_mode": "box"}),
    );
    // In the way of the worker's branch, so git can't fetch it.
    sh(&e.repo, "git branch mellifer/2-codex-task/x");
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "Codex on a box"}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("goal failed", || {
        goal_status(&e.d, gid) == GoalStatus::Failed
    })
    .await;
    let note = e.d.db(|s| s.goal(gid)).unwrap().note.unwrap();
    assert!(
        note.starts_with("Not fetched from its box: #2 codex task"),
        "{note}"
    );
    assert_eq!(box_worktrees(&e.dir).len(), 1);
    sh(&e.repo, "git branch -D mellifer/2-codex-task/x");
    api::chat_send(&e.d, "web", &format!("/resume #{gid}")).unwrap();
    wait_for("goal done", || goal_status(&e.d, gid) == GoalStatus::Done).await;
    let runs = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
    assert_eq!(runs.len(), 2, "{runs:?}");
    let branch = e.d.db(|s| s.goal(gid)).unwrap().branch.unwrap();
    let files = sh(&e.origin, &format!("git ls-tree --name-only {branch}"));
    assert!(files.contains("codex-did-it.txt"), "{files}");
    assert!(box_worktrees(&e.dir).is_empty());
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unhealthy_box_takes_no_work_and_names_are_checked() {
    let e = setup(0.01, "");
    set_plan(&e.dir, &["waits"]);
    // Nothing that could become an ssh option gets in.
    for (name, dest) in [
        ("ok", "-oProxyCommand=touch /tmp/pwned"),
        ("ok", "host -oProxyCommand=x"),
        ("ok", "host;id"),
        ("-o", "host"),
        ("Bad Name", "host"),
    ] {
        let r = api::handle_async(
            &e.d,
            method::BOX_ADD,
            json!({"name": name, "destination": dest}),
        )
        .await;
        assert!(r.is_err(), "{name} {dest} was accepted");
    }
    assert!(!ssh_log(&e.dir).contains("ProxyCommand"));
    let b = acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "down1", "destination": "down.example"}),
    )
    .await;
    assert_eq!(b["health"], "failing");
    assert!(
        b["check"]["error"]
            .as_str()
            .unwrap()
            .contains("Connection refused"),
        "{b}"
    );
    // A crew can only list boxes that exist.
    assert!(
        api::handle(
            &e.d,
            method::CREW_UPDATE,
            json!({"name": "web", "boxes": ["nope"]})
        )
        .is_err()
    );
    call(
        &e.d,
        method::CREW_UPDATE,
        json!({"name": "web", "boxes": ["down1"], "run_mode": "box"}),
    );
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "stuck"}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("waiting check-in", || {
        chat(&e.d)
            .iter()
            .any(|(_, t)| t.contains("No healthy box for crew web"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let w = e.d.db(|s| s.runs_for_goal(gid)).unwrap();
    let w = w.iter().find(|r| r.kind == RunKind::Worker).unwrap();
    assert_eq!(w.status, RunStatus::Queued);
    assert_eq!(status_info(&e.d).run_box(w.id), None);
    // Said once, not every tick.
    let n = chat(&e.d)
        .iter()
        .filter(|(_, t)| t.contains("No healthy box"))
        .count();
    assert_eq!(n, 1);

    // Removing it takes it off the crew.
    acall(&e.d, method::BOX_REMOVE, json!({"name": "down1"})).await;
    let crews = call(&e.d, method::CREW_LIST, Value::Null);
    assert_eq!(crews[0]["boxes"], json!([]));
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ports_forward_through_the_control_master() {
    let e = setup(0.01, "");
    acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "hz1", "destination": "root@h"}),
    )
    .await;
    let f = acall(
        &e.d,
        method::BOX_FORWARD,
        json!({"name": "hz1", "remote_port": 3000, "local_port": 8080}),
    )
    .await;
    assert_eq!(
        f,
        json!({"box": "hz1", "remote_port": 3000, "local_port": 8080})
    );
    let f = acall(
        &e.d,
        method::BOX_FORWARD,
        json!({"name": "hz1", "remote_port": 5173}),
    )
    .await;
    assert_eq!(f["local_port"], 5173);
    // A click on a link takes the forward there is, or makes one.
    let click = |port: u16| json!({"name": "hz1", "remote_port": port, "local_port": 0});
    let f = acall(&e.d, method::BOX_FORWARD, click(3000)).await;
    assert_eq!(f["local_port"], 8080);
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let f = acall(&e.d, method::BOX_FORWARD, click(port)).await;
    let local = f["local_port"].as_u64().unwrap() as u16;
    assert!(local > port && f["auto"] == true, "{f}");
    acall(
        &e.d,
        method::BOX_UNFORWARD,
        json!({"name": "hz1", "local_port": local}),
    )
    .await;
    // A local port is used once.
    assert!(
        api::handle_async(
            &e.d,
            method::BOX_FORWARD,
            json!({"name": "hz1", "remote_port": 9999, "local_port": 8080})
        )
        .await
        .is_err()
    );
    let log = ssh_log(&e.dir);
    assert!(
        log.contains("ctl=forward fwd=127.0.0.1:8080:localhost:3000"),
        "{log}"
    );
    let list = call(&e.d, method::BOX_FORWARDS, Value::Null);
    assert_eq!(list.as_array().unwrap().len(), 2);
    let boxes = call(&e.d, method::BOX_LIST, Value::Null);
    assert_eq!(boxes[0]["forwards"].as_array().unwrap().len(), 2);
    acall(
        &e.d,
        method::BOX_UNFORWARD,
        json!({"name": "hz1", "local_port": 8080}),
    )
    .await;
    assert!(ssh_log(&e.dir).contains("ctl=cancel fwd=127.0.0.1:8080:localhost:3000"));
    assert_eq!(
        call(&e.d, method::BOX_FORWARDS, Value::Null)
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Removing the box closes its forwards and master.
    acall(&e.d, method::BOX_REMOVE, json!({"name": "hz1"})).await;
    assert!(ssh_log(&e.dir).contains("ctl=exit"));
    assert!(
        call(&e.d, method::BOX_FORWARDS, Value::Null)
            .as_array()
            .unwrap()
            .is_empty()
    );
}

// ---- renting boxes: a fake Hetzner project, the fake ssh for the box ----

const PUBKEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEsJHHZjTMysXhyV4B3eKTFkVQosFfm1E/QrqWxXsW6G test@mellifer";

/// Use a fake Hetzner project and short waits; the ready marker lives in the
/// fake box's home. Returns the fake and the marker path.
fn fake_hetzner(e: &Env) -> (std::sync::Arc<mellifer_box_hetzner::fake::FakeApi>, PathBuf) {
    let mut api = mellifer_box_hetzner::fake::FakeApi::new();
    api.polls_to_boot = 1;
    let api = std::sync::Arc::new(api);
    let marker = e.dir.join("boxhome/ready-marker");
    e.d.set_rent_settings(mellifer_daemon::rent::Settings {
        fake: Some(api.clone()),
        ready_marker: marker.to_string_lossy().into_owned(),
        ready_poll: Duration::from_millis(50),
        ready_timeout: Duration::from_secs(60),
        boot_timeout: Duration::from_secs(10),
        boot_poll: Duration::from_millis(10),
    });
    std::fs::create_dir_all(e.dir.join("boxhome")).unwrap();
    std::fs::write(e.dir.join("id_ed25519.pub"), format!("{PUBKEY}\n")).unwrap();
    (api, marker)
}

fn box_entry(d: &Daemon, name: &str) -> Option<Value> {
    let list = call(d, method::BOX_LIST, Value::Null);
    list.as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == name)
        .cloned()
}

fn provision_of(d: &Daemon, name: &str) -> Option<String> {
    box_entry(d, name).and_then(|b| b["provision"].as_str().map(str::to_string))
}

fn rent_params(e: &Env, name: &str, price: f64) -> Value {
    json!({"name": name, "server_type": "cx33", "location": "fsn1",
           "pubkey_path": e.dir.join("id_ed25519.pub"), "confirm_price_eur": price})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rent_installs_then_ready_then_usable_and_release_removes_it() {
    let e = setup(0.01, "");
    let (api, marker) = fake_hetzner(&e);

    let offers = acall(&e.d, method::BOX_PRICES, Value::Null).await;
    assert_eq!(offers[0]["server_type"], "cx33");
    assert_eq!(offers[0]["hetzner_net_eur"], 8.99);
    assert_eq!(offers[0]["price_eur"], 10.70);

    // A price the user wasn't shown is refused, and nothing is created.
    for wrong in [12.0, 8.99, 0.0] {
        let r = api::handle_async(&e.d, method::BOX_RENT, rent_params(&e, "pine", wrong)).await;
        let err = r.unwrap_err().message;
        assert!(err.contains("€10.70/month"), "{err}");
    }
    // Only *.pub files are read.
    let mut p = rent_params(&e, "pine", 10.70);
    p["pubkey_path"] = json!(e.dir.join("id_ed25519"));
    assert!(api::handle_async(&e.d, method::BOX_RENT, p).await.is_err());
    assert!(api.created().is_empty());

    let b = acall(&e.d, method::BOX_RENT, rent_params(&e, "pine", 10.70)).await;
    assert_eq!(b["provision"], "renting");
    // The same name can't be rented twice at once.
    assert!(
        api::handle_async(&e.d, method::BOX_RENT, rent_params(&e, "pine", 10.70))
            .await
            .is_err()
    );
    wait_for("installing", || {
        provision_of(&e.d, "pine").as_deref() == Some("installing")
    })
    .await;
    let b = box_entry(&e.d, "pine").unwrap();
    let id = b["hetzner_id"].as_i64().unwrap();
    assert_eq!(api.created().len(), 1);
    assert_eq!(api.created()[0].labels["mellifer"], "1");
    assert!(
        b["destination"]
            .as_str()
            .unwrap()
            .starts_with("mellifer@203.0.113.")
    );
    // Still installing while the marker is missing: no work for it yet.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(provision_of(&e.d, "pine").as_deref(), Some("installing"));
    assert_ne!(box_entry(&e.d, "pine").unwrap()["health"], "ok");

    std::fs::write(&marker, "done").unwrap();
    wait_for("ready", || {
        provision_of(&e.d, "pine").as_deref() == Some("ready")
    })
    .await;
    wait_for("checked", || {
        box_entry(&e.d, "pine").unwrap()["health"] == "ok"
    })
    .await;
    let b = box_entry(&e.d, "pine").unwrap();
    assert_eq!(b["check"]["claude"], "9.9.9 (fake claude)");
    assert_eq!(b["hetzner_id"], id);

    // accept-new only on the first contact (the readiness poll), never elsewhere.
    let argv = std::fs::read_to_string(e.dir.join("ssh-argv.log")).unwrap();
    let (first, rest): (Vec<&str>, Vec<&str>) =
        argv.lines().partition(|l| l.contains("ready-marker"));
    assert!(!first.is_empty());
    assert!(
        first
            .iter()
            .all(|l| l.contains("StrictHostKeyChecking=accept-new")),
        "{argv}"
    );
    assert!(
        rest.iter().all(|l| !l.contains("StrictHostKeyChecking")),
        "{argv}"
    );

    // The audit trail has the rent, with type and price, and no token.
    let audit: Vec<String> =
        e.d.db(|s| s.audit(50))
            .unwrap()
            .into_iter()
            .map(|a| a.text)
            .collect();
    assert!(
        audit
            .iter()
            .any(|t| t.contains("renting box pine") && t.contains("cx33") && t.contains("€10.70")),
        "{audit:?}"
    );
    assert!(
        audit
            .iter()
            .any(|t| t.contains(&format!("Hetzner server {id}"))),
        "{audit:?}"
    );

    // Release needs confirm, then deletes the server and the box.
    assert!(
        api::handle_async(&e.d, method::BOX_RELEASE, json!({"name": "pine"}))
            .await
            .is_err()
    );
    assert!(api.deleted().is_empty());
    acall(
        &e.d,
        method::BOX_RELEASE,
        json!({"name": "pine", "confirm": true}),
    )
    .await;
    assert_eq!(api.deleted(), vec![id as u64]);
    assert!(box_entry(&e.d, "pine").is_none());
    let audit = e.d.db(|s| s.audit(50)).unwrap();
    assert!(audit.last().unwrap().text.contains("released box pine"));

    // A box added by hand is never released (only removed).
    acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "desk", "destination": "me@desk"}),
    )
    .await;
    let err = api::handle_async(
        &e.d,
        method::BOX_RELEASE,
        json!({"name": "desk", "confirm": true}),
    )
    .await
    .unwrap_err()
    .message;
    assert!(err.contains("box rm"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn release_is_refused_while_runs_are_live_on_the_box() {
    let e = setup(0.01, "");
    set_plan(&e.dir, &["SLOW job"]);
    let (api, marker) = fake_hetzner(&e);
    std::fs::write(&marker, "done").unwrap();
    acall(&e.d, method::BOX_RENT, rent_params(&e, "oak", 10.70)).await;
    wait_for("healthy", || {
        box_entry(&e.d, "oak").is_some_and(|b| b["health"] == "ok")
    })
    .await;
    call(
        &e.d,
        method::CREW_UPDATE,
        json!({"name": "web", "boxes": ["oak"], "run_mode": "box"}),
    );
    let srv = start(&e.d);
    let g = call(
        &e.d,
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "slow"}),
    );
    let gid = g["id"].as_i64().unwrap();
    wait_for("worker on the box", || {
        box_entry(&e.d, "oak").is_some_and(|b| b["running"] == 1)
    })
    .await;
    let err = api::handle_async(
        &e.d,
        method::BOX_RELEASE,
        json!({"name": "oak", "confirm": true}),
    )
    .await
    .unwrap_err()
    .message;
    assert!(err.contains("run(s) going"), "{err}");
    assert!(api.deleted().is_empty());

    call(&e.d, method::PAUSE, json!({"goal_id": gid}));
    wait_for("worker stopped", || {
        box_entry(&e.d, "oak").is_some_and(|b| b["running"] == 0)
    })
    .await;
    acall(
        &e.d,
        method::BOX_RELEASE,
        json!({"name": "oak", "confirm": true}),
    )
    .await;
    assert_eq!(api.deleted().len(), 1);
    e.d.request_shutdown();
    srv.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rent_without_a_token_says_how_to_set_one() {
    // No fake: the real client would be used, but there's no token, so
    // nothing is sent anywhere.
    let e = setup(0.01, "");
    if std::env::var_os("HCLOUD_TOKEN").is_some() {
        return; // never risk the real API from a test
    }
    let err = api::handle_async(&e.d, method::BOX_PRICES, Value::Null)
        .await
        .unwrap_err()
        .message;
    assert_eq!(
        err,
        "Set HCLOUD_TOKEN or ~/.mellifer/hcloud-token (0600) to rent boxes"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn linux_box_without_sandbox_tools_is_not_healthy_for_claude() {
    let e = setup(0.01, "");
    // The fake box says it is Linux, and has all this machine has but the
    // sandbox's tools.
    write_exe(&e.dir.join("uname"), "#!/bin/sh\necho Linux\n");
    let sys = e.dir.join("sys");
    std::fs::create_dir(&sys).unwrap();
    for from in ["/usr/bin", "/bin"] {
        for f in std::fs::read_dir(from).unwrap() {
            let f = f.unwrap();
            if f.file_name() != "bwrap" && f.file_name() != "socat" {
                // Both dirs may be the same one.
                let _ = std::os::unix::fs::symlink(f.path(), sys.join(f.file_name()));
            }
        }
    }
    for tool in ["bwrap", "socat"] {
        std::fs::remove_file(e.dir.join(tool)).unwrap();
    }
    let ssh = std::fs::read_to_string(e.dir.join("ssh")).unwrap();
    let ssh = ssh.replace(
        "FAKE_SSH_HOME=",
        &format!("FAKE_SSH_SYS='{}' FAKE_SSH_HOME=", sys.display()),
    );
    write_exe(&e.dir.join("ssh"), &ssh);
    let b = acall(
        &e.d,
        method::BOX_ADD,
        json!({"name": "lx", "destination": "root@lx"}),
    )
    .await;
    assert_eq!(b["health"], "failing", "{b}");
    assert!(b["check"]["claude"].is_null(), "{b}");
    let err = b["check"]["error"].as_str().unwrap();
    assert!(
        err.contains("bubblewrap and socat missing: claude's sandbox can't run"),
        "{err}"
    );
    assert!(err.contains("9.9.9 (fake claude)"), "{err}");

    write_exe(&e.dir.join("bwrap"), "#!/bin/sh\nexit 0\n");
    let b = acall(&e.d, method::BOX_CHECK, json!({"name": "lx"})).await;
    assert!(
        b["check"]["error"]
            .as_str()
            .unwrap()
            .starts_with("socat missing"),
        "{b}"
    );
    write_exe(&e.dir.join("socat"), "#!/bin/sh\nexit 0\n");
    let b = acall(&e.d, method::BOX_CHECK, json!({"name": "lx"})).await;
    assert_eq!(b["health"], "ok", "{b}");
    assert_eq!(b["check"]["claude"], "9.9.9 (fake claude)");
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
