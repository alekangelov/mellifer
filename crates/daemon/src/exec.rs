//! Run one queued run: make its worktree, start `claude -p`, store its
//! events, record how it ended and hand over to the lifecycle.

use mellifer_core::plan::{LEAD_SYSTEM_PROMPT, WORKER_SYSTEM_PROMPT};
use mellifer_core::{Crew, Id, Run, RunKind, RunStatus, lead_schema, run_branch};
use mellifer_runner_claude::{Event, Outcome, Run as ClaudeRun, RunConfig};
use mellifer_store::RunEnd;

use crate::{Daemon, Error, Result, lifecycle};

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

/// The `claude` command line for a run.
pub fn run_config(d: &Daemon, run: &Run, crew: &Crew, cwd: &std::path::Path) -> RunConfig {
    let resuming = run.session_id.is_some();
    let mut cfg = RunConfig::new(cwd, if resuming { RESUME_PROMPT } else { &run.prompt });
    cfg.claude_bin = d.inner.cfg.claude_bin.clone();
    cfg.resume = run.session_id.clone();
    cfg.model = crew.model.clone();
    match run.kind {
        RunKind::Lead => {
            // Read-only, and anything not listed is denied, not guessed at.
            cfg.permission_mode = "dontAsk".into();
            cfg.allowed_tools = tools(&[
                "Read",
                "Glob",
                "Grep",
                "Bash(git log:*)",
                "Bash(git ls-files:*)",
                "Bash(git show:*)",
                "Bash(git status:*)",
            ]);
            cfg.disallowed_tools =
                tools(&["Edit", "Write", "NotebookEdit", "WebFetch", "WebSearch"]);
            cfg.json_schema = Some(lead_schema().to_string());
            cfg.append_system_prompt = Some(LEAD_SYSTEM_PROMPT.into());
        }
        RunKind::Worker => {
            cfg.permission_mode = "auto".into();
            let mut allowed = tools(&[
                "Read",
                "Edit",
                "Write",
                "Glob",
                "Grep",
                "Bash(git add:*)",
                "Bash(git commit:*)",
                "Bash(git status:*)",
                "Bash(git diff:*)",
                "Bash(git log:*)",
            ]);
            if let Some(t) = crew
                .test_cmd
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty() && !t.starts_with('-'))
            {
                allowed.push(format!("Bash({t}:*)"));
            }
            cfg.allowed_tools = allowed;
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
    let tail: String = o
        .stderr
        .trim()
        .lines()
        .last()
        .unwrap_or("")
        .chars()
        .take(300)
        .collect();
    Some(if tail.is_empty() {
        format!("claude exited with {:?} and no result", o.exit_code)
    } else {
        tail
    })
}

fn set_stopper(d: &Daemon, id: Id, run: &ClaudeRun) {
    let mut live = d.inner.live.lock().unwrap_or_else(|p| p.into_inner());
    let l = live.entry(id).or_default();
    l.stopper = Some(run.stopper());
    if l.stop_requested {
        let _ = run.stopper().stop();
    }
}

fn stop_was_requested(d: &Daemon, id: Id) -> bool {
    d.inner
        .live
        .lock()
        .map(|l| l.get(&id).is_some_and(|r| r.stop_requested))
        .unwrap_or(false)
}

async fn exec_inner(d: &Daemon, run: &Run, crew: &Crew) -> Result<(RunStatus, RunEnd)> {
    let (cwd, branch) = prepare_cwd(run, crew)?;
    d.db(|s| s.start_run(run.id, Some(&cwd), branch.as_deref()))?;
    let cfg = run_config(d, run, crew, &cwd);
    let mut proc = ClaudeRun::spawn(&cfg).map_err(|e| Error::Invalid(e.to_string()))?;
    set_stopper(d, run.id, &proc);
    let mut session_saved = false;
    while let Some((raw, ev)) = proc
        .next_raw()
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?
    {
        if !session_saved && let Event::Init(i) = &ev {
            d.db(|s| s.set_run_session(run.id, &i.session_id))?;
            session_saved = true;
        }
        if keep_event(&ev) {
            d.db(|s| s.append_event(run.id, &raw))?;
        }
    }
    let out = proc
        .wait()
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?;

    let aborted = out
        .result
        .as_ref()
        .and_then(|r| r.terminal_reason.as_deref())
        == Some("aborted_streaming");
    let mut status = if out.succeeded() {
        RunStatus::Succeeded
    } else if stop_was_requested(d, run.id) || aborted {
        RunStatus::Stopped
    } else {
        RunStatus::Failed
    };
    // A worker that forgot to commit still hands over its work.
    if status == RunStatus::Succeeded && run.kind == RunKind::Worker {
        let msg = format!(
            "mellifer: uncommitted work from run #{} ({})",
            run.id, run.title
        );
        if let Err(e) = mellifer_worktree::commit_all(&cwd, &msg) {
            status = RunStatus::Failed;
            return Ok((
                status,
                RunEnd {
                    session_id: out.session_id.clone(),
                    cost_usd: out.cost_usd(),
                    error: Some(format!("could not commit the worker's changes: {e}")),
                    ..Default::default()
                },
            ));
        }
    }
    let r = out.result.as_ref();
    let end = RunEnd {
        session_id: out.session_id.clone(),
        cost_usd: out.cost_usd(),
        result_text: r.and_then(|r| r.result.clone()),
        structured: r.and_then(|r| r.structured_output.clone()),
        denials: r
            .map(|r| serde_json::to_value(&r.permission_denials).unwrap_or_default())
            .unwrap_or_else(|| serde_json::json!([])),
        error: if status == RunStatus::Stopped {
            Some("stopped".into())
        } else {
            error_text(&out)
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
