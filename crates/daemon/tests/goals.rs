//! Goals that must finish: conflicts between finished tasks, failing tests,
//! retries and interrupted merges. One fake program plays `claude`, `codex`
//! and `gh`. No network; runs on every OS.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mellifer_core::stop::{BUDGET_NOTE, CONFLICT_NOTE, PROOF_NOTE};
use mellifer_core::{Agent, Goal, GoalStatus, Run, RunKind, RunStatus, is_repair, stop};
use mellifer_daemon::{Config, Daemon, api, limits};
use mellifer_protocol::method;
use serde_json::{Value, json};

/// As `claude`: the lead prints `plan.json`. A task "clash X" writes X into
/// shared.txt, "drop" deletes it, "nest" makes a repository in its folder,
/// "wait" waits for `go`, anything else writes a file of its own. The
/// n-th repair does what line n of `repair.txt` says (the last line repeats).
/// As `codex`: every turn hits the usage limit. As `gh`: keeps what it got.
const FAKE: &str = r##"
use std::io::{BufRead, Write};
fn main() {
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().unwrap().to_path_buf();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log = |name: &str, text: &str| {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(name)).unwrap();
        writeln!(f, "{text}").unwrap();
    };
    match exe.file_stem().unwrap().to_str().unwrap() {
        "gh" => {
            log("gh.log", &args.join(" "));
            // Somebody edits every task and repair folder at the last moment.
            if let Ok(root) = std::fs::read_to_string(dir.join("edit.txt")) {
                for d in std::fs::read_dir(root).unwrap().flatten() {
                    if !d.file_name().to_str().unwrap().contains("goal-") {
                        std::fs::write(d.path().join("late.txt"), "late\n").unwrap();
                    }
                }
            }
            let i = args.iter().position(|a| a == "--body-file").unwrap();
            std::fs::copy(&args[i + 1], dir.join("pr-body")).unwrap();
            println!("https://github.com/acme/web/pull/7");
            return;
        }
        "codex" => {
            for l in std::io::stdin().lock().lines() {
                let l = l.unwrap();
                let id = l.split("\"id\":").nth(1).map(|r| r.chars().take_while(|c| c.is_ascii_digit()).collect::<String>());
                let Some(id) = id else { continue };
                let result = if l.contains("thread/start") { r#"{"thread":{"id":"t1"}}"# }
                    else if l.contains("turn/start") { r#"{"turn":{"id":"u1","status":"inProgress"}}"# } else { "{}" };
                println!("{{\"id\":{id},\"result\":{result}}}");
                if l.contains("turn/start") {
                    let at = std::fs::read_to_string(dir.join("reset.txt")).unwrap();
                    println!(r#"{{"method":"account/rateLimits/updated","params":{{"rateLimits":{{"primary":{{"usedPercent":100,"resetsAt":{at}}}}}}}}}"#);
                    println!("{}", r#"{"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","status":"failed","error":{"message":"You've hit your usage limit.","codexErrorInfo":"usageLimitExceeded"}}}}"#);
                }
            }
            return;
        }
        _ => {}
    }
    let prompt = args.last().unwrap().clone();
    let title = prompt.lines().next().unwrap().to_string();
    let end = |error: bool, text: &str, more: &str| {
        println!(r#"{{"type":"system","subtype":"init","session_id":"s-{}"}}"#, std::process::id());
        println!(r#"{{"type":"result","subtype":"success","is_error":{error},"result":"{text}","session_id":"s-{}","total_cost_usd":0.1{more}}}"#, std::process::id());
        std::process::exit(error as i32);
    };
    if args.iter().any(|a| a.starts_with("--json-schema=")) {
        let plan = std::fs::read_to_string(dir.join("plan.json")).unwrap();
        end(false, "planned", &format!(",\"structured_output\":{plan}"));
    }
    let shared = std::path::Path::new("shared.txt");
    if title == "@REPAIR@" {
        log("repairs.log", &prompt);
        let n = std::fs::read_to_string(dir.join("repairs.log")).unwrap().matches("@REPAIR@\n").count();
        let how = std::fs::read_to_string(dir.join("repair.txt")).unwrap();
        let how: Vec<&str> = how.lines().collect();
        let clean = || {
            let t = std::fs::read_to_string(shared).unwrap();
            let mut keep = String::new();
            let mut base = false;
            for l in t.lines() {
                if l.starts_with("|||||||") { base = true }
                if l.starts_with("=======") { base = false }
                if !base && !["<<<<<<<", "=======", ">>>>>>>"].iter().any(|m| l.starts_with(m)) {
                    keep.push_str(l);
                    keep.push('\n');
                }
            }
            std::fs::write(shared, keep).unwrap();
        };
        match how[(n - 1).min(how.len() - 1)] {
            "fix" => clean(),
            "wrong" => std::fs::write(shared, "nonsense\n").unwrap(),
            "right" => std::fs::write(shared, "one\ntwo\n").unwrap(),
            "crash" => { clean(); end(true, "repair gave up", "") }
            _ => {}
        }
        end(false, "Repaired it", "");
    }
    log("tasks.log", &title);
    match title.split_once(' ') {
        Some(("clash", x)) => std::fs::write(shared, format!("{x}\n")).unwrap(),
        _ if title == "wait" => while !dir.join("go").exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        },
        // A repository in the worktree, which git refuses to add.
        _ if title == "nest" => {
            let made = std::process::Command::new("git").args(["init", "-q", "sub"]).status();
            assert!(made.unwrap().success());
            std::fs::write("sub/x", "x\n").unwrap();
        }
        _ if title == "drop" => std::fs::remove_file(shared).unwrap(),
        _ => std::fs::write(format!("{title}.txt"), "x\n").unwrap(),
    }
    end(false, "Wrote it", "");
}
"##;

/// The fake, compiled once: Windows can't pass a prompt of several lines to a
/// script.
fn fake(to: &Path) {
    static BUILT: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, exe) = BUILT.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("fake.rs");
        std::fs::write(
            &src,
            FAKE.replace("@REPAIR@", mellifer_core::plan::REPAIR_TITLE),
        )
        .unwrap();
        let exe = dir
            .path()
            .join(format!("fake{}", std::env::consts::EXE_SUFFIX));
        let built = Command::new("rustc").arg(&src).arg("-o").arg(&exe).status();
        assert!(built.unwrap().success());
        (dir, exe)
    });
    std::fs::copy(exe, to).unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// Can the proof command run here? On Linux only with a working bubblewrap.
fn proof_runs() -> bool {
    let ok = !cfg!(target_os = "linux")
        || Command::new("bwrap")
            .args(["--ro-bind", "/", "/", "--unshare-net", "--proc", "/proc"])
            .args(["--unshare-pid", "true"])
            .status()
            .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("skipped: no sandbox for the proof command here");
    }
    ok
}

/// Passes when shared.txt has both words.
const BOTH: &str = if cfg!(windows) {
    "findstr one shared.txt && findstr two shared.txt"
} else {
    "grep one shared.txt && grep two shared.txt"
};

/// A goal nothing happens to for this long hangs. Not a limit for the whole
/// goal: on a full disk queue one write alone took 160 s.
const STUCK: Duration = Duration::from_secs(300);

struct Env {
    tmp: tempfile::TempDir,
    repo: PathBuf,
    d: Daemon,
}

impl Env {
    fn new(tasks: &[&str], repair: &str, test_cmd: &str) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let repo = dir.join("web");
        git(&dir, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(&dir, &["init", "-q", "-b", "main", "web"]);
        for (k, v) in [
            ("user.email", "t@example.com"),
            ("user.name", "t"),
            ("core.autocrlf", "false"),
        ] {
            git(&repo, &["config", k, v]);
        }
        std::fs::write(repo.join("shared.txt"), "start\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "init"]);
        git(&repo, &["remote", "add", "origin", "../origin.git"]);
        let bin = |n: &str| {
            let p = dir.join(format!("{n}{}", std::env::consts::EXE_SUFFIX));
            fake(&p);
            p
        };
        let home = dir.join("home");
        std::fs::create_dir(&home).unwrap();
        let d = Daemon::new(Config {
            socket: home.join("d.sock"),
            db: home.join("mellifer.db"),
            home,
            claude_bin: bin("claude"),
            codex_bin: bin("codex"),
            gh_bin: bin("gh"),
            ssh_bin: "ssh-not-used".into(),
            max_live: 6,
            tick: Duration::from_millis(50),
            keep_awake: false,
            ssh_mux: false,
            box_link: None,
            auto_ports: false,
        })
        .unwrap();
        let e = Env { tmp, repo, d };
        let tasks: Vec<Value> = tasks
            .iter()
            .map(|t| json!({"title": t, "prompt": "do it"}))
            .collect();
        e.write(
            "plan.json",
            &json!({"summary": "s", "check_in": "c", "tasks": tasks}).to_string(),
        );
        e.write("repair.txt", repair);
        e.call(
            method::CREW_ADD,
            json!({"name": "web", "repo": e.repo, "test_cmd": test_cmd}),
        );
        e
    }

    fn call(&self, m: &str, p: Value) {
        api::handle(&self.d, m, p).unwrap_or_else(|e| panic!("{m}: {}", e.message));
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.tmp.path().join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.tmp.path().join(name)).unwrap_or_default()
    }

    fn start(&self, budget: f64) -> tokio::task::JoinHandle<()> {
        let d = self.d.clone();
        let srv = tokio::spawn(async move { d.serve(Duration::from_secs(5)).await.unwrap() });
        self.call(
            method::GOAL_CREATE,
            json!({"crew": "web", "text": "Goal", "budget_usd": budget}),
        );
        srv
    }

    fn resume(&self) {
        self.call(method::RESUME, json!({"goal_id": 1}));
    }

    fn goal(&self) -> Goal {
        self.d.db(|s| s.goal(1)).unwrap()
    }

    fn runs(&self) -> Vec<Run> {
        self.d.db(|s| s.runs_for_goal(1)).unwrap()
    }

    fn repairs(&self) -> Vec<Run> {
        self.runs().into_iter().filter(is_repair).collect()
    }

    fn said(&self) -> String {
        let all = self.d.db(|s| s.checkins(1, 0, 100)).unwrap();
        let all: Vec<String> = all.into_iter().map(|c| c.text).collect();
        all.join("\n--\n")
    }

    async fn until(&self, want: GoalStatus) {
        // Never by way of a failure that wasn't expected.
        let over = [want, GoalStatus::Failed, GoalStatus::Done];
        let g = self.when(|g| over.contains(&g.status)).await;
        assert_eq!(g.status, want, "{g:?}\n{}", self.said());
    }

    async fn when(&self, ok: impl Fn(&Goal) -> bool) -> Goal {
        let mut last = (String::new(), Instant::now());
        loop {
            let g = self.goal();
            if ok(&g) {
                return g;
            }
            let now = format!("{g:?}\n{:?}\n{}", self.runs(), self.said());
            if now != last.0 {
                last = (now, Instant::now());
            }
            assert!(last.1.elapsed() < STUCK, "it hangs: {}", last.0);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn end(&self, srv: tokio::task::JoinHandle<()>) {
        self.d.request_shutdown();
        srv.await.unwrap();
    }

    /// Every task ran once, whatever happened after.
    fn tasks_ran_once(&self, n: usize) {
        assert_eq!(self.read("tasks.log").lines().count(), n);
        let workers = self.runs();
        let workers: Vec<_> = workers
            .iter()
            .filter(|r| r.kind == RunKind::Worker && !is_repair(r))
            .collect();
        assert_eq!(workers.len(), n);
        assert!(workers.iter().all(|r| r.status == RunStatus::Succeeded));
    }

    /// The goal branch has every task as an ancestor, and `file` says `want`.
    fn branch_has(&self, file: &str, want: &str) {
        let branch = self.goal().branch.expect("a goal branch");
        for r in self.runs() {
            if r.kind == RunKind::Worker && !is_repair(&r) {
                let b = r.branch.unwrap();
                git(&self.repo, &["merge-base", "--is-ancestor", &b, &branch]);
            }
        }
        let text = git(&self.repo, &["show", &format!("{branch}:{file}")]);
        assert_eq!(text, want);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conflict_is_repaired_and_the_goal_finishes() {
    let e = Env::new(&["clash one", "quiet", "clash two"], "fix", "");
    let srv = e.start(5.0);
    e.until(GoalStatus::Done).await;
    e.tasks_ran_once(3);
    let repairs = e.repairs();
    assert_eq!(repairs.len(), 1);
    assert_eq!(repairs[0].agent, Agent::Claude);
    e.branch_has("shared.txt", "one\ntwo");
    e.branch_has("quiet.txt", "x");
    let prompt = e.read("repairs.log");
    assert!(prompt.contains("- shared.txt\n"), "{prompt}");
    assert!(prompt.contains("already merged"), "{prompt}");
    // No conflict marker was ever pushed, in no commit.
    let log = git(
        &e.repo,
        &[
            "log",
            "-p",
            "--first-parent",
            "-m",
            "origin/mellifer/goal-1-goal",
        ],
    );
    assert!(!log.contains("<<<<<<<"), "{log}");
    assert!((e.goal().spent_usd - 0.5).abs() < 1e-9);
    let body = e.read("pr-body");
    assert!(body.contains("## Repair"), "{body}");
    assert!(body.contains("shared.txt"), "{body}");
    assert!(!e.read("gh.log").contains("--draft"));
    // Everything is cleaned up; the branches stay.
    assert_eq!(mellifer_worktree::list(&e.repo).unwrap().len(), 1);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn markers_left_stop_the_goal_and_a_fix_by_hand_is_used() {
    let e = Env::new(&["clash one", "clash two"], "nothing", "");
    let srv = e.start(5.0);
    e.until(GoalStatus::Failed).await;
    let g = e.goal();
    let note = g.note.clone().unwrap();
    assert!(note.starts_with(CONFLICT_NOTE), "{note}");
    assert!(
        note.contains("1 file still has conflict markers after the repair: shared.txt"),
        "{note}"
    );
    assert_eq!(e.read("gh.log"), "", "nothing was published");
    let said = e.said();
    for r in e.runs().iter().filter(|r| r.kind == RunKind::Worker) {
        assert!(said.contains(r.branch.as_deref().unwrap()), "{said}");
    }
    // The page offers the folder, and what is in it is used as it is.
    let acts = stop::explain(&g, &e.runs()).unwrap().acts;
    let Some(stop::Act::Folder(wt)) = acts.iter().find(|a| matches!(a, stop::Act::Folder(_)))
    else {
        panic!("{acts:?}");
    };
    std::fs::write(wt.join("shared.txt"), "one and two\n").unwrap();
    e.resume();
    e.until(GoalStatus::Done).await;
    e.branch_has("shared.txt", "one and two");
    assert_eq!(e.repairs().len(), 1, "no second repair");
    e.tasks_ran_once(2);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_repair_stops_once_and_a_retry_goes_on_from_it() {
    let e = Env::new(&["clash one", "clash two"], "crash\nnothing", "");
    let srv = e.start(5.0);
    e.until(GoalStatus::Failed).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.repairs().len(), 1, "not retried by itself");
    let note = e.goal().note.unwrap();
    assert!(note.contains("the repair failed: repair gave up"), "{note}");

    // From the chat, as the check-in says.
    api::chat_send(&e.d, "web", "/resume #1").unwrap();
    e.until(GoalStatus::Done).await;
    assert_eq!(e.repairs().len(), 2);
    assert!(e.read("repairs.log").contains("An earlier repair stopped"));
    // The second run changed nothing: this is what the first had left.
    e.branch_has("shared.txt", "one\ntwo");
    e.tasks_ran_once(2);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repair_that_fails_the_tests_is_no_pr() {
    if !proof_runs() {
        return;
    }
    let e = Env::new(&["clash one", "clash two"], "wrong\nright", BOTH);
    let srv = e.start(5.0);
    e.until(GoalStatus::Failed).await;
    let g = e.goal();
    assert!(g.note.unwrap().starts_with(PROOF_NOTE));
    assert_eq!(e.read("gh.log"), "");
    // It can be looked at.
    assert_eq!(
        git(&e.repo, &["show", "mellifer/goal-1-goal:shared.txt"]),
        "nonsense"
    );
    assert_eq!(e.repairs().len(), 1);

    e.resume();
    e.until(GoalStatus::Done).await;
    assert_eq!(e.repairs().len(), 2);
    e.branch_has("shared.txt", "one\ntwo");
    assert!(!e.read("gh.log").contains("--draft"));
    assert!(e.said().contains("Tests passed."));
    e.tasks_ran_once(2);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failing_tests_get_one_repair_then_a_draft() {
    if !proof_runs() {
        return;
    }
    for (repair, draft) in [("right", false), ("nothing", true)] {
        let e = Env::new(&["quiet"], repair, BOTH);
        let srv = e.start(5.0);
        e.until(GoalStatus::Done).await;
        assert_eq!(e.repairs().len(), 1);
        assert_eq!(e.read("gh.log").contains("--draft"), draft, "{}", e.said());
        assert_eq!(e.read("gh.log").lines().count(), 1);
        let body = e.read("pr-body");
        assert_eq!(body.contains("did not fix it"), draft, "{body}");
        e.tasks_ran_once(1);
        e.end(srv).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repair_waits_for_budget() {
    let e = Env::new(&["clash one", "clash two"], "fix", "");
    // The plan and two tasks cost $0.30.
    let srv = e.start(0.3);
    e.until(GoalStatus::Paused).await;
    // The budget may run out before the last task is even merged.
    for _ in 0..3 {
        assert_eq!(e.goal().note.as_deref(), Some(BUDGET_NOTE));
        assert!(e.repairs().is_empty());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    e.call(method::GOAL_BUDGET, json!({"goal_id": 1, "usd": 5.0}));
    e.until(GoalStatus::Done).await;
    assert_eq!(e.repairs().len(), 1);
    e.tasks_ran_once(2);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_file_in_conflict_is_named() {
    let e = Env::new(&["clash one", "drop"], "nothing", "");
    let srv = e.start(5.0);
    e.until(GoalStatus::Done).await;
    let prompt = e.read("repairs.log");
    assert!(
        prompt.contains("in conflict without markers") && prompt.contains("- shared.txt\n"),
        "{prompt}"
    );
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merge_cut_off_by_a_restart_goes_on() {
    let e = Env::new(&["quiet"], "", "");
    let g =
        e.d.db(|s| {
            let g = s.create_goal(1, "Goal", None, 5.0)?;
            let run = |kind, title: &str| mellifer_store::NewRun {
                crew_id: 1,
                goal_id: Some(g.id),
                kind,
                agent: Agent::Claude,
                title: title.into(),
                prompt: String::new(),
                attempt: 1,
                session_id: None,
            };
            s.insert_run(&run(RunKind::Lead, "plan"))?;
            let w = s.insert_run(&run(RunKind::Worker, "quiet"))?;
            s.start_run(w.id, None, Some("mellifer/2-quiet"))?;
            for id in [w.id - 1, w.id] {
                s.set_run_status(id, RunStatus::Succeeded, None)?;
            }
            s.set_goal_status(g.id, GoalStatus::Merging, None)
        })
        .unwrap();
    git(&e.repo, &["branch", "mellifer/2-quiet"]);
    assert_eq!(g.status, GoalStatus::Merging);
    let d = e.d.clone();
    let srv = tokio::spawn(async move { d.serve(Duration::from_secs(5)).await.unwrap() });
    e.until(GoalStatus::Done).await;
    // A finished goal can't be resumed into another merge.
    assert!(api::handle(&e.d, method::RESUME, json!({"goal_id": 1})).is_err());
    assert_eq!(e.goal().status, GoalStatus::Done);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_used_up_codex_plan_pauses_the_goal() {
    let e = Env::new(&["quiet"], "", "");
    let reset = mellifer_store::now() + 3600;
    e.write("reset.txt", &reset.to_string());
    e.call(
        method::CREW_UPDATE,
        json!({"name": "web", "agent": "codex"}),
    );
    let srv = e.start(5.0);
    e.until(GoalStatus::Paused).await;
    let g = e.goal();
    assert!(g.note.as_deref().unwrap().starts_with("codex usage limit"));
    assert_eq!(limits::waits_until(&g), Some(reset + 60));
    let runs = e.runs();
    let w = runs.last().unwrap();
    assert_eq!((w.status, w.attempt), (RunStatus::Stopped, 1));
    assert_eq!(w.error.as_deref(), Some("codex usage limit"));
    // Nothing about the account is stored.
    let events = e.d.db(|s| s.events(w.id, 0, 100)).unwrap();
    assert!(events.iter().all(|ev| !ev.json.contains("rateLimits")));
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uncommitted_work_is_warned_about() {
    let e = Env::new(&["quiet"], "", "");
    let goal = || e.call(method::GOAL_CREATE, json!({"crew": "web", "text": "x"}));
    goal();
    assert!(!e.said().contains("not in the last commit"));
    assert!(!e.runs()[0].prompt.contains("uncommitted-files"));

    std::fs::write(e.repo.join("shared.txt"), "edited\n").unwrap();
    for f in ["my notes.txt", "n2", "n3"] {
        std::fs::write(e.repo.join(f), "x").unwrap();
    }
    goal();
    let said = e.said();
    assert!(
        said.contains(
            "4 files are not in the last commit (1 changed, 3 untracked): \
             shared.txt, my notes.txt, n2, and 1 more."
        ),
        "{said}"
    );
    let runs = e.d.db(|s| s.runs_for_goal(2)).unwrap();
    assert!(runs[0].prompt.contains("- shared.txt\n- my notes.txt\n"));

    // git failing doesn't block a goal; a repository without commits does.
    std::fs::write(e.repo.join(".git/index"), "broken").unwrap();
    goal();
    let empty = e.tmp.path().join("empty");
    git(e.tmp.path(), &["init", "-q", "empty"]);
    e.call(method::CREW_ADD, json!({"name": "empty", "repo": empty}));
    let new = json!({"crew": "empty", "text": "x"});
    let err = api::handle(&e.d, method::GOAL_CREATE, new).unwrap_err();
    assert!(err.message.contains("Make a first commit"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edits_by_hand_in_finished_folders_are_not_lost() {
    let e = Env::new(&["clash one", "clash two"], "nothing\nfix", "");
    let srv = e.start(5.0);
    e.until(GoalStatus::Failed).await;
    // Before the merge: the edit is part of the goal.
    let first = e.runs()[1].clone();
    let folder = first.worktree.clone().unwrap();
    std::fs::write(folder.join("mine.txt"), "mine\n").unwrap();
    // While it is merged: too late for the goal, but kept.
    e.write("edit.txt", folder.parent().unwrap().to_str().unwrap());
    e.resume();
    e.until(GoalStatus::Done).await;
    let branch = e.goal().branch.unwrap();
    for (f, want) in [("mine.txt", "mine"), ("shared.txt", "one\ntwo")] {
        assert_eq!(git(&e.repo, &["show", &format!("{branch}:{f}")]), want);
    }
    let said = e.said();
    for r in e.runs().iter().filter(|r| r.kind == RunKind::Worker) {
        let wt = r.worktree.clone().unwrap();
        assert!(wt.join("late.txt").exists(), "{} is gone", wt.display());
        assert!(
            said.contains(&format!("I kept the folder {}", wt.display())),
            "{said}"
        );
        let late = format!("{}:late.txt", r.branch.as_deref().unwrap());
        assert_eq!(git(&e.repo, &["show", &late]), "late");
    }
    e.tasks_ran_once(2);
    e.end(srv).await;
}

/// Nothing can be committed on the task branches, before the merge or after:
/// the folders stay with everything in them, and the chat says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edits_that_can_not_be_committed_stay_in_their_folder() {
    let e = Env::new(&["clash one", "clash two"], "nothing\nfix", "");
    let srv = e.start(5.0);
    e.until(GoalStatus::Failed).await;
    let workers = e.runs()[1..3].to_vec();
    let made = workers.iter().all(|r| r.branch.is_some());
    assert!(made, "{workers:?}\n{}", e.said());
    for r in &workers {
        let lock = format!(".git/refs/heads/{}.lock", r.branch.as_deref().unwrap());
        std::fs::write(e.repo.join(lock), "").unwrap();
        let folder = r.worktree.as_deref().unwrap();
        std::fs::write(folder.join("mine.txt"), "mine\n").unwrap();
    }
    e.resume();
    e.until(GoalStatus::Done).await;
    let said = e.said();
    for r in &workers {
        let folder = r.worktree.as_deref().unwrap();
        assert!(folder.join("mine.txt").exists());
        for want in [
            format!("Changes in {} could not be saved", folder.display()),
            format!("I kept the folder {}", folder.display()),
        ] {
            assert!(said.contains(&want), "{want}\n{said}");
        }
    }
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_tasks_with_one_title_are_both_merged() {
    let e = Env::new(&["quiet", "quiet"], "", "");
    let srv = e.start(5.0);
    e.until(GoalStatus::Done).await;
    e.tasks_ran_once(2);
    e.branch_has("quiet.txt", "x");
    e.branch_has("quiet (2).txt", "x");
    e.end(srv).await;
}

/// Goals planned before titles were made unique.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_goal_with_equal_titles_keeps_both_tasks() {
    let e = Env::new(&[], "", "");
    e.d.db(|s| {
        let g = s.create_goal(1, "Goal", None, 5.0)?;
        for (kind, prompt, status) in [
            (RunKind::Lead, "", RunStatus::Succeeded),
            (RunKind::Worker, "for a", RunStatus::Succeeded),
            (RunKind::Worker, "for b", RunStatus::Failed),
        ] {
            let r = s.insert_run(&mellifer_store::NewRun {
                crew_id: 1,
                goal_id: Some(g.id),
                kind,
                agent: Agent::Claude,
                title: "same".into(),
                prompt: format!("same\n{prompt}"),
                attempt: 1,
                session_id: None,
            })?;
            if prompt == "for a" {
                s.start_run(r.id, None, Some("mellifer/2-same"))?;
            }
            s.set_run_status(r.id, status, None)?;
        }
        s.set_goal_status(g.id, GoalStatus::Failed, Some("#3 same failed twice"))
    })
    .unwrap();
    git(&e.repo, &["checkout", "-qb", "mellifer/2-same"]);
    std::fs::write(e.repo.join("a.txt"), "a\n").unwrap();
    git(&e.repo, &["add", "."]);
    git(&e.repo, &["commit", "-qm", "a"]);
    git(&e.repo, &["checkout", "-q", "main"]);
    let d = e.d.clone();
    let srv = tokio::spawn(async move { d.serve(Duration::from_secs(5)).await.unwrap() });
    e.resume();
    e.until(GoalStatus::Done).await;
    // Only the failed one ran again, and both are in the goal.
    assert_eq!(e.read("tasks.log").lines().count(), 1);
    let branch = e.goal().branch.unwrap();
    for f in ["a.txt", "same.txt"] {
        git(&e.repo, &["show", &format!("{branch}:{f}")]);
    }
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trying_again_does_not_go_past_the_budget() {
    let e = Env::new(&["clash one", "clash two"], "nothing\nfix", "");
    // The plan, two tasks and the repair cost $0.40.
    let srv = e.start(0.35);
    e.until(GoalStatus::Failed).await;
    for _ in 0..2 {
        e.resume();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let g = e.goal();
        assert_eq!(g.status, GoalStatus::Paused);
        assert_eq!(g.note.as_deref(), Some(BUDGET_NOTE));
        assert_eq!(e.repairs().len(), 1, "nothing was started");
    }
    let said = e.said();
    assert!(said.contains("/budget #1 <usd> to raise it"), "{said}");
    // With budget it goes on with what was asked for: one more repair.
    api::chat_send(&e.d, "web", "/budget #1 5").unwrap();
    e.until(GoalStatus::Done).await;
    assert_eq!(e.repairs().len(), 2);
    e.tasks_ran_once(2);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_budget_lowered_below_the_cost_pauses_the_goal() {
    let e = Env::new(&["wait"], "", "");
    let srv = e.start(5.0);
    e.when(|_| !e.read("tasks.log").is_empty()).await;
    e.call(method::GOAL_BUDGET, json!({"goal_id": 1, "usd": 0.05}));
    let g = e.goal();
    assert_eq!(g.status, GoalStatus::Paused);
    assert_eq!(g.note.as_deref(), Some(BUDGET_NOTE));
    assert!(!e.said().contains("/resume"), "{}", e.said());
    // On Windows a test binary can't send the Ctrl-C that stops it.
    e.write("go", "");
    e.end(srv).await;
}

/// Left running past its budget (by a crash, or an older version).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_run_starts_for_a_goal_past_its_budget() {
    let e = Env::new(&["quiet"], "", "");
    e.call(
        method::GOAL_CREATE,
        json!({"crew": "web", "text": "Goal", "budget_usd": 1.0}),
    );
    e.d.db(|s| s.add_goal_spend(1, 1.5)).unwrap();
    let d = e.d.clone();
    let srv = tokio::spawn(async move { d.serve(Duration::from_secs(5)).await.unwrap() });
    e.until(GoalStatus::Paused).await;
    assert_eq!(e.goal().note.as_deref(), Some(BUDGET_NOTE));
    assert_eq!(e.runs()[0].status, RunStatus::Queued);
    assert!((e.goal().spent_usd - 1.5).abs() < 1e-9);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finished_work_that_cannot_be_committed_is_not_paid_for_again() {
    let e = Env::new(&["nest", "quiet"], "", "");
    let srv = e.start(5.0);
    let mut folder = PathBuf::new();
    for _ in 0..2 {
        e.until(GoalStatus::Failed).await;
        let g = e.goal();
        assert!(g.note.as_deref().unwrap().starts_with("Not saved: #2 nest"));
        let stop = stop::explain(&g, &e.runs()).unwrap();
        assert!(stop.detail.unwrap().contains("sub"));
        let Some(stop::Act::Folder(wt)) = stop.acts.get(1) else {
            panic!("{:?}", stop.acts);
        };
        assert_eq!(std::fs::read_to_string(wt.join("sub/x")).unwrap(), "x\n");
        folder = wt.clone();
        let nests = e.read("tasks.log").matches("nest").count();
        assert_eq!(nests, 1, "the agent ran again");
        // The first time round nothing was put right.
        let before = e.said().matches("could not be saved").count();
        e.resume();
        e.when(|_| e.said().matches("could not be saved").count() > before)
            .await;
    }
    std::fs::remove_dir_all(folder.join("sub/.git")).unwrap();
    e.resume();
    e.until(GoalStatus::Done).await;
    e.branch_has("sub/x", "x");
    assert_eq!(e.read("tasks.log").matches("nest").count(), 1);
    let nest = e.d.db(|s| s.run(2)).unwrap();
    assert_eq!(nest.result_text.as_deref(), Some("Wrote it"));
    assert!((nest.cost_usd - 0.1).abs() < 1e-9);
    e.end(srv).await;
}

/// Somebody commits on the goal's branch, in the main checkout.
fn commit_on_goal(e: &Env, file: &str, text: &str, args: &[&str]) -> String {
    git(&e.repo, &["checkout", "-q", "mellifer/goal-1-goal"]);
    std::fs::write(e.repo.join(file), text).unwrap();
    git(&e.repo, &["add", "."]);
    git(&e.repo, &[&["commit", "-qm", "by hand"], args].concat());
    let tip = git(&e.repo, &["rev-parse", "HEAD"]);
    git(&e.repo, &["checkout", "-q", "main"]);
    tip
}

fn no_refs_left(e: &Env) {
    assert_eq!(git(&e.repo, &["for-each-ref", "refs/mellifer/"]), "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commits_on_the_goal_branch_come_along() {
    let e = Env::new(&["clash one", "clash two"], "nothing\nfix", "");
    let srv = e.start(5.0);
    e.until(GoalStatus::Failed).await;
    commit_on_goal(&e, "own.txt", "own\n", &[]);
    commit_on_goal(&e, "own2.txt", "own\n", &[]);
    e.resume();
    e.until(GoalStatus::Done).await;
    e.branch_has("own.txt", "own");
    e.branch_has("own2.txt", "own");
    e.branch_has("shared.txt", "one\ntwo");
    let said = e.said();
    assert!(said.contains("brought your 2 commit(s) onto it"), "{said}");
    let branches = git(&e.repo, &["branch", "--list", "*your-commits*"]);
    assert_eq!(branches, "");
    no_refs_left(&e);
    e.end(srv).await;
}

/// Through a failed proof, a repair, and a merge that starts over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commits_on_the_goal_branch_survive_every_rebuild() {
    if !proof_runs() {
        return;
    }
    let e = Env::new(
        &["clash one", "clash two"],
        "wrong\nwrong\nwrong\nright",
        BOTH,
    );
    let srv = e.start(5.0);
    e.until(GoalStatus::Failed).await;
    commit_on_goal(&e, "own.txt", "own\n", &[]);
    // A repair from there, which fails the tests too.
    e.resume();
    e.when(|g| e.repairs().len() == 2 && g.status == GoalStatus::Failed)
        .await;
    let has_it = || git(&e.repo, &["show", "mellifer/goal-1-goal:own.txt"]);
    assert_eq!(has_it(), "own");
    // Another commit, and a changed task: now everything is merged anew.
    commit_on_goal(&e, "own2.txt", "own\n", &[]);
    let task = e.runs()[1].worktree.clone().unwrap();
    std::fs::write(task.join("mine.txt"), "mine\n").unwrap();
    e.resume();
    // The third repair is wrong again, the fourth is right.
    e.when(|g| e.repairs().len() == 3 && g.status == GoalStatus::Failed)
        .await;
    e.resume();
    e.until(GoalStatus::Done).await;
    for (f, want) in [
        ("own.txt", "own"),
        ("own2.txt", "own"),
        ("mine.txt", "mine"),
        ("shared.txt", "one\ntwo"),
    ] {
        e.branch_has(f, want);
    }
    let log = git(&e.repo, &["log", "--format=%s", "mellifer/goal-1-goal"]);
    assert_eq!(log.matches("by hand").count(), 2, "{log}");
    no_refs_left(&e);
    e.end(srv).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commits_that_do_not_fit_are_saved_on_a_branch() {
    // One that conflicts with the rebuilt branch, and one that rewrites it.
    for (file, args) in [("shared.txt", &[][..]), ("own.txt", &["--amend"][..])] {
        let e = Env::new(&["clash one", "clash two"], "nothing\nfix", "");
        let srv = e.start(5.0);
        e.until(GoalStatus::Failed).await;
        let tip = commit_on_goal(&e, file, "by hand\n", args);
        e.resume();
        e.until(GoalStatus::Done).await;
        e.branch_has("shared.txt", "one\ntwo");
        let saved = "mellifer/goal-1-goal-your-commits";
        assert_eq!(git(&e.repo, &["rev-parse", saved]), tip);
        assert!(e.said().contains(saved), "{}", e.said());
        no_refs_left(&e);
        e.end(srv).await;
    }
}

/// From before the branch's tip was stored, or simply somebody else's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_goal_branch_nobody_can_explain_is_saved() {
    let e = Env::new(&["quiet"], "", "");
    git(&e.repo, &["branch", "mellifer/goal-1-goal"]);
    let tip = commit_on_goal(&e, "own.txt", "own\n", &[]);
    // The name is taken by something else.
    git(&e.repo, &["branch", "mellifer/goal-1-goal-your-commits"]);
    let srv = e.start(5.0);
    e.until(GoalStatus::Done).await;
    let saved = "mellifer/goal-1-goal-your-commits-2";
    assert_eq!(git(&e.repo, &["rev-parse", saved]), tip);
    assert!(e.said().contains(saved), "{}", e.said());
    e.branch_has("quiet.txt", "x");
    e.end(srv).await;
}
