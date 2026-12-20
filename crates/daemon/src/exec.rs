//! Run one queued run: make its worktree, start `claude -p` (or, for a
//! codex crew's workers, `codex app-server`), store its events, record how
//! it ended and hand over to the lifecycle.

use mellifer_core::plan::{LEAD_SYSTEM_PROMPT, WORKER_SYSTEM_PROMPT};
use mellifer_core::{Agent, Crew, Id, Run, RunKind, RunStatus, lead_schema, run_branch};
use mellifer_runner_claude::{Event, Outcome, Run as ClaudeRun, RunConfig};
use mellifer_runner_codex as codex;
use mellifer_store::RunEnd;

use crate::boxes::{self, RemoteWorker};
use crate::{Daemon, Error, Result, Stopper, lifecycle};

const RESUME_PROMPT: &str =
    "You were interrupted. Continue the task where you left off, then finish as instructed.";

/// Stream lines not worth keeping: the user's own hook output and command list.
fn keep_event(ev: &Event) -> bool {
    match ev {
        Event::Other(v) => !matches!(
            v.get("subtype").and_then(|s| s.as_str()),
            Some("hook_started" | "hook_response" | "commands_changed")
        ),
        _ => true,
    }
}

fn tools(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// `--settings` JSON turning on Claude Code's sandbox (verified on this Mac:
/// writes outside the working dir fail, network goes through a proxy that
/// denies unknown hosts, and `dangerouslyDisableSandbox` retries are refused).
///
/// `failIfUnavailable` (code.claude.com/docs/en/settings-reference, "sandbox.failIfUnavailable"):
/// without it, claude runs commands unsandboxed when the sandbox can't start (on a
/// Linux box: bubblewrap or socat missing, or AppArmor blocking bubblewrap). With it,
/// claude exits at startup instead, so the run fails loudly rather than unsandboxed.
pub fn sandbox_settings(auto_allow_bash: bool) -> String {
    serde_json::json!({
        "sandbox": {
            "enabled": true,
            "failIfUnavailable": true,
            "autoAllowBashIfSandboxed": auto_allow_bash,
            "allowUnsandboxedCommands": false
        }
    })
    .to_string()
}

/// The `claude` command line for a run. `crew_agent` is the agent the crew's
/// workers use: a codex crew's model names a codex model, so its claude lead
/// runs on the user's default claude model.
pub fn run_config(
    d: &Daemon,
    run: &Run,
    crew: &Crew,
    crew_agent: Agent,
    cwd: &std::path::Path,
) -> RunConfig {
    let resuming = run.session_id.is_some();
    let mut cfg = RunConfig::new(cwd, if resuming { RESUME_PROMPT } else { &run.prompt });
    cfg.claude_bin = d.inner.cfg.claude_bin.clone();
    cfg.resume = run.session_id.clone();
    cfg.model = match crew_agent {
        Agent::Claude => crew.model.clone(),
        Agent::Codex => None,
    };
    match run.kind {
        RunKind::Lead => {
            // Read-only: anything not listed is denied, not guessed at. No
            // `git log`/`git show`: their `--output=<file>` writes files.
            cfg.permission_mode = "dontAsk".into();
            cfg.allowed_tools = tools(&[
                "Read",
                "Glob",
                "Grep",
                "Bash(git ls-files:*)",
                "Bash(git status:*)",
            ]);
            cfg.disallowed_tools =
                tools(&["Edit", "Write", "NotebookEdit", "WebFetch", "WebSearch"]);
            cfg.json_schema = Some(lead_schema().to_string());
            cfg.append_system_prompt = Some(LEAD_SYSTEM_PROMPT.into());
            // Sandboxed too, but Bash is not auto-allowed: the list above rules.
            cfg.settings = Some(sandbox_settings(false));
        }
        RunKind::Worker => {
            // Workers write and run code, so Bash runs in Claude Code's OS
            // sandbox: writes only inside the worktree (git commit still
            // works), no network, and no unsandboxed retry.
            cfg.permission_mode = "auto".into();
            cfg.settings = Some(sandbox_settings(true));
            cfg.allowed_tools = tools(&["Read", "Edit", "Write", "Glob", "Grep"]);
            // A backstop only: the sandbox has no network, so these can't
            // reach anything even if a worker finds a way around the list.
            cfg.disallowed_tools = tools(&[
                "Bash(git push:*)",
                "Bash(gh:*)",
                "Bash(git checkout:*)",
                "Bash(git switch:*)",
                "Bash(git worktree:*)",
            ]);
            cfg.append_system_prompt = Some(WORKER_SYSTEM_PROMPT.into());
        }
    }
    cfg
}

/// The `codex app-server` session for a codex worker: same worktree, same
/// prompt and worker instructions. `approvalPolicy: never` with the
/// `workspace-write` sandbox: writes only in the worktree, no network, and
/// nothing escalates (any approval request that still comes is declined).
pub fn codex_config(d: &Daemon, run: &Run, crew: &Crew, cwd: &std::path::Path) -> codex::RunConfig {
    let resuming = run.session_id.is_some();
    let mut cfg = codex::RunConfig::new(cwd, if resuming { RESUME_PROMPT } else { &run.prompt });
    cfg.codex_bin = d.inner.cfg.codex_bin.clone();
    cfg.resume = run.session_id.clone();
    cfg.model = crew.model.clone();
    cfg.developer_instructions = Some(WORKER_SYSTEM_PROMPT.into());
    cfg
}

/// Where the run works: the main checkout for the lead, a worktree for a worker.
fn prepare_cwd(run: &Run, crew: &Crew) -> Result<(std::path::PathBuf, Option<String>)> {
    match run.kind {
        RunKind::Lead => Ok((crew.repo.clone(), None)),
        RunKind::Worker => {
            if let Some(wt) = &run.worktree
                && wt.is_dir()
            {
                return Ok((wt.clone(), run.branch.clone()));
            }
            let branch = run_branch(run.id, &run.title);
            let wt = mellifer_worktree::create(&crew.repo, &branch, None)
                .map_err(|e| Error::Invalid(format!("could not make a worktree: {e}")))?;
            Ok((wt.path, Some(branch)))
        }
    }
}

fn error_text(o: &Outcome) -> Option<String> {
    if let Some(r) = &o.result {
        if !r.is_error {
            return None;
        }
        let msg = r
            .result
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| r.terminal_reason.clone())
            .unwrap_or_else(|| "claude reported an error".into());
        return Some(msg);
    }
    // stderr can come from a box over ssh: no control characters (terminal escapes).
    let tail = mellifer_core::remote::printable(o.stderr.trim().lines().last().unwrap_or(""), 300);
    Some(if tail.is_empty() {
        format!("claude exited with {:?} and no result", o.exit_code)
    } else {
        tail
    })
}

fn set_stopper(d: &Daemon, id: Id, stopper: Stopper) {
    let mut live = d.inner.live.lock().unwrap_or_else(|p| p.into_inner());
    let l = live.entry(id).or_default();
    if l.stop_requested {
        stopper.stop();
    }
    l.stopper = Some(stopper);
}

fn stop_was_requested(d: &Daemon, id: Id) -> bool {
    d.inner
        .live
        .lock()
        .map(|l| l.get(&id).is_some_and(|r| r.stop_requested))
        .unwrap_or(false)
}

/// How an agent run ended, whichever agent ran it.
struct Ended {
    session_id: Option<String>,
    cost_usd: f64,
    result_text: Option<String>,
    structured: Option<serde_json::Value>,
    denials: serde_json::Value,
    succeeded: bool,
    /// The agent says it was cut off (SIGINT or `turn/interrupt`).
    aborted: bool,
    error: Option<String>,
}

/// Save the agent's pid on its box once known, so a restarted daemon can stop it.
fn save_remote_pid(d: &Daemon, run_id: Id, saved: &mut bool, pid: Option<u32>) -> Result<()> {
    if !*saved && let Some(p) = pid {
        d.db(|s| s.set_remote_pid(run_id, Some(p)))?;
        *saved = true;
    }
    Ok(())
}

async fn drive_claude(
    d: &Daemon,
    run: &Run,
    crew: &Crew,
    crew_agent: Agent,
    cwd: &std::path::Path,
    remote: Option<&RemoteWorker>,
) -> Result<Ended> {
    let mut cfg = run_config(d, run, crew, crew_agent, cwd);
    if let Some(w) = remote {
        cfg.remote = Some(w.remote.clone());
        cfg.claude_bin = boxes::box_bin(Agent::Claude);
    }
    let mut proc = ClaudeRun::spawn(&cfg).map_err(|e| Error::Invalid(e.to_string()))?;
    set_stopper(d, run.id, Stopper::Claude(proc.stopper()));
    let mut session_saved = false;
    let mut pid_saved = false;
    while let Some((raw, ev)) = proc
        .next_raw()
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?
    {
        save_remote_pid(d, run.id, &mut pid_saved, proc.remote_pid())?;
        if !session_saved && let Event::Init(i) = &ev {
            d.db(|s| s.set_run_session(run.id, &i.session_id))?;
            session_saved = true;
        }
        if keep_event(&ev) {
            d.db(|s| s.append_event(run.id, &raw))?;
        }
    }
    let group = proc.stopper();
    let out = proc
        .wait()
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?;
    // Anything the agent left running in its process group must not keep
    // changing the worktree while we read it.
    let _ = group.stop_group();
    let r = out.result.as_ref();
    Ok(Ended {
        session_id: out.session_id.clone(),
        cost_usd: out.cost_usd(),
        result_text: r.and_then(|r| r.result.clone()),
        structured: r.and_then(|r| r.structured_output.clone()),
        denials: r
            .map(|r| serde_json::to_value(&r.permission_denials).unwrap_or_default())
            .unwrap_or_else(|| serde_json::json!([])),
        succeeded: out.succeeded(),
        aborted: r.and_then(|r| r.terminal_reason.as_deref()) == Some("aborted_streaming"),
        error: error_text(&out),
    })
}

/// Codex messages worth storing: not the account notices (plan and rate
/// limits of the user's ChatGPT account are theirs, not the run's).
fn keep_codex_event(ev: &codex::Event) -> bool {
    match ev {
        codex::Event::Other(v) => !v
            .get("method")
            .and_then(|m| m.as_str())
            .is_some_and(|m| m.starts_with("account/")),
        _ => true,
    }
}

async fn drive_codex(
    d: &Daemon,
    run: &Run,
    crew: &Crew,
    cwd: &std::path::Path,
    remote: Option<&RemoteWorker>,
) -> Result<Ended> {
    let mut cfg = codex_config(d, run, crew, cwd);
    if let Some(w) = remote {
        cfg.remote = Some(w.remote.clone());
        cfg.codex_bin = boxes::box_bin(Agent::Codex);
    }
    let mut proc = codex::Run::spawn(&cfg).map_err(|e| Error::Invalid(e.to_string()))?;
    set_stopper(d, run.id, Stopper::Codex(proc.stopper()));
    let mut session_saved = false;
    let mut pid_saved = false;
    while let Some((raw, ev)) = proc
        .next_raw()
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?
    {
        save_remote_pid(d, run.id, &mut pid_saved, proc.remote_pid())?;
        if !session_saved && let codex::Event::ThreadStarted { thread_id } = &ev {
            d.db(|s| s.set_run_session(run.id, thread_id))?;
            session_saved = true;
        }
        if keep_codex_event(&ev) {
            d.db(|s| s.append_event(run.id, &raw))?;
        }
    }
    let group = proc.stopper();
    let out = proc
        .wait()
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let _ = group.stop_group();
    Ok(Ended {
        session_id: out.session_id().map(str::to_string),
        cost_usd: out.cost_usd(),
        result_text: out.result_text().map(str::to_string),
        structured: None,
        denials: serde_json::to_value(&out.denials).unwrap_or_else(|_| serde_json::json!([])),
        succeeded: out.succeeded(),
        aborted: out.interrupted(),
        // May carry a box's stderr: no control characters (terminal escapes).
        error: out
            .error_text()
            .map(|e| mellifer_core::remote::printable(&e, 2000)),
    })
}

async fn exec_inner(d: &Daemon, run: &Run, crew: &Crew) -> Result<(RunStatus, RunEnd)> {
    let crew_agent = d.db(|s| s.crew_agent(crew.id))?;
    // Workers placed on a box run there; the lead always runs here.
    let box_name = match run.kind {
        RunKind::Worker => d.db(|s| s.run_box(run.id))?,
        RunKind::Lead => None,
    };
    let remote = match &box_name {
        Some(name) => {
            let branch = run
                .branch
                .clone()
                .unwrap_or_else(|| run_branch(run.id, &run.title));
            Some(boxes::prepare_worker(d, crew, name, &branch).await?)
        }
        None => None,
    };
    let (cwd, branch) = match &remote {
        Some(w) => (
            std::path::PathBuf::from(&w.remote.cwd),
            Some(w.branch.clone()),
        ),
        None => prepare_cwd(run, crew)?,
    };
    d.db(|s| s.start_run(run.id, Some(&cwd), branch.as_deref()))?;
    // The lead always plans on claude (it needs `--json-schema`).
    let out = match (run.kind, run.agent) {
        (RunKind::Worker, Agent::Codex) => drive_codex(d, run, crew, &cwd, remote.as_ref()).await,
        _ => drive_claude(d, run, crew, crew_agent, &cwd, remote.as_ref()).await,
    };
    if remote.is_some() {
        d.db(|s| s.set_remote_pid(run.id, None))?;
    }
    let out = out?;

    let mut status = if out.succeeded {
        RunStatus::Succeeded
    } else if stop_was_requested(d, run.id) || out.aborted {
        RunStatus::Stopped
    } else {
        RunStatus::Failed
    };
    // A worker that forgot to commit (or, under codex's sandbox, couldn't)
    // still hands over its work. On a box, that commit happens there and the
    // branch is then fetched back here.
    if status == RunStatus::Succeeded && run.kind == RunKind::Worker {
        let msg = format!(
            "mellifer: uncommitted work from run #{} ({})",
            run.id, run.title
        );
        let committed = match (&remote, branch.as_deref()) {
            (Some(w), _) => boxes::collect_worker(d, crew, w, &msg)
                .await
                .map(|_| true)
                .map_err(|e| e.to_string()),
            (None, Some(b)) => {
                mellifer_worktree::commit_all(&crew.repo, &cwd, b, &msg).map_err(|e| e.to_string())
            }
            (None, None) => Ok(false),
        };
        if let Err(e) = committed {
            status = RunStatus::Failed;
            if let Some(w) = &remote {
                boxes::remove_worktree(d, w, false).await;
            }
            return Ok((
                status,
                RunEnd {
                    session_id: out.session_id.clone(),
                    cost_usd: out.cost_usd,
                    error: Some(format!("could not commit the worker's changes: {e}")),
                    ..Default::default()
                },
            ));
        }
    }
    // A stopped run keeps its worktree on the box to resume in.
    if let Some(w) = &remote
        && status != RunStatus::Stopped
    {
        boxes::remove_worktree(d, w, status == RunStatus::Succeeded).await;
    }
    let end = RunEnd {
        session_id: out.session_id,
        cost_usd: out.cost_usd,
        result_text: out.result_text,
        structured: out.structured,
        denials: out.denials,
        error: match status {
            RunStatus::Stopped => Some("stopped".into()),
            RunStatus::Succeeded => None,
            _ => out.error,
        },
    };
    Ok((status, end))
}

/// Run `run` to the end. Never panics the scheduler: errors become a failed run.
pub async fn exec_run(d: Daemon, run: Run, crew: Crew) {
    let (status, end) = match exec_inner(&d, &run, &crew).await {
        Ok(x) => x,
        Err(e) => (
            RunStatus::Failed,
            RunEnd {
                error: Some(e.to_string()),
                ..Default::default()
            },
        ),
    };
    let cost = end.cost_usd;
    if let Err(e) = d.db(|s| s.finish_run(run.id, status, &end)) {
        eprintln!("melliferd: recording run {} failed: {e}", run.id);
    }
    if let Ok(mut live) = d.inner.live.lock() {
        live.remove(&run.id);
    }
    if let Err(e) = lifecycle::on_run_end(&d, run.id, cost) {
        eprintln!("melliferd: after run {}: {e}", run.id);
    }
    d.wake();
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Agent, RunStatus};

    fn run(kind: RunKind) -> Run {
        Run {
            id: 1,
            crew_id: 1,
            goal_id: Some(1),
            kind,
            agent: Agent::Claude,
            title: "t".into(),
            prompt: "--do it".into(),
            status: RunStatus::Queued,
            session_id: None,
            worktree: None,
            branch: None,
            cost_usd: 0.0,
            result_text: None,
            denials: serde_json::json!([]),
            error: None,
            attempt: 1,
            created_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    fn crew() -> Crew {
        Crew {
            id: 1,
            name: "web".into(),
            repo: "/r".into(),
            test_cmd: Some("python3 -m unittest".into()),
            checkin_minutes: 240,
            max_parallel: 3,
            default_budget_usd: 10.0,
            model: Some("sonnet".into()),
            created_at: 0,
        }
    }

    fn daemon() -> (tempfile::TempDir, Daemon) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("h");
        let cfg = crate::Config {
            socket: home.join("d.sock"),
            db: home.join("m.db"),
            home,
            claude_bin: "claude".into(),
            codex_bin: "codex".into(),
            gh_bin: "gh".into(),
            ssh_bin: "ssh".into(),
            max_live: 1,
            tick: std::time::Duration::from_secs(1),
            keep_awake: false,
        };
        (dir, Daemon::new(cfg).unwrap())
    }

    #[test]
    fn lead_is_read_only_and_sandboxed() {
        let (_t, d) = daemon();
        let cfg = run_config(
            &d,
            &run(RunKind::Lead),
            &crew(),
            Agent::Claude,
            std::path::Path::new("/r"),
        );
        assert_eq!(cfg.permission_mode, "dontAsk");
        assert!(
            !cfg.allowed_tools
                .iter()
                .any(|t| t.contains("git log") || t.contains("git show"))
        );
        assert!(
            cfg.allowed_tools
                .iter()
                .all(|t| !t.contains("Edit") && !t.contains("Write"))
        );
        let s: serde_json::Value = serde_json::from_str(cfg.settings.as_deref().unwrap()).unwrap();
        assert_eq!(s["sandbox"]["enabled"], true);
        assert_eq!(s["sandbox"]["autoAllowBashIfSandboxed"], false);
        assert_eq!(s["sandbox"]["failIfUnavailable"], true);
        assert_eq!(cfg.model.as_deref(), Some("sonnet"));
    }

    #[test]
    fn worker_is_sandboxed_without_preapproved_commands() {
        let (_t, d) = daemon();
        let cfg = run_config(
            &d,
            &run(RunKind::Worker),
            &crew(),
            Agent::Claude,
            std::path::Path::new("/w"),
        );
        let s: serde_json::Value = serde_json::from_str(cfg.settings.as_deref().unwrap()).unwrap();
        assert_eq!(s["sandbox"]["enabled"], true);
        assert_eq!(s["sandbox"]["autoAllowBashIfSandboxed"], true);
        assert_eq!(s["sandbox"]["allowUnsandboxedCommands"], false);
        assert_eq!(s["sandbox"]["failIfUnavailable"], true);
        assert!(!cfg.allowed_tools.iter().any(|t| t.starts_with("Bash")));
        let args = cfg.args();
        assert_eq!(&args[args.len() - 2..], ["--", "--do it"]);
    }

    #[test]
    fn resume_uses_session_and_resume_prompt() {
        let (_t, d) = daemon();
        let mut r = run(RunKind::Worker);
        r.session_id = Some("s1".into());
        let cfg = run_config(&d, &r, &crew(), Agent::Claude, std::path::Path::new("/w"));
        assert_eq!(cfg.resume.as_deref(), Some("s1"));
        assert_eq!(cfg.prompt, RESUME_PROMPT);
    }

    #[test]
    fn codex_worker_gets_same_prompt_in_the_sandbox() {
        let (_t, d) = daemon();
        let mut c = crew();
        c.model = Some("gpt-5-codex".into());
        let mut r = run(RunKind::Worker);
        r.agent = Agent::Codex;
        let cfg = codex_config(&d, &r, &c, std::path::Path::new("/w"));
        assert_eq!(cfg.codex_bin, std::path::PathBuf::from("codex"));
        assert_eq!(cfg.prompt, "--do it");
        assert_eq!(cfg.approval_policy, "never");
        assert_eq!(cfg.sandbox, "workspace-write");
        assert_eq!(cfg.model.as_deref(), Some("gpt-5-codex"));
        assert_eq!(
            cfg.developer_instructions.as_deref(),
            Some(WORKER_SYSTEM_PROMPT)
        );
        assert_eq!(cfg.cwd, std::path::PathBuf::from("/w"));

        r.session_id = Some("thr_1".into());
        let cfg = codex_config(&d, &r, &c, std::path::Path::new("/w"));
        assert_eq!(cfg.resume.as_deref(), Some("thr_1"));
        assert_eq!(cfg.prompt, RESUME_PROMPT);

        // The crew's model is a codex model, so its claude lead uses the default.
        let lead = run_config(
            &d,
            &run(RunKind::Lead),
            &c,
            Agent::Codex,
            std::path::Path::new("/r"),
        );
        assert_eq!(lead.model, None);
    }
}
