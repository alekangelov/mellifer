//! The goal lifecycle and the scheduler.
//!
//! goal → lead run (plans tasks) → one worker run per task, each in its own
//! worktree → when every task succeeded, merge and open a PR (see `merge`).
//! A failed run is retried once; a second failure stops the goal. Work that
//! can't be merged gets one repair run (see `repair`). Budgets
//! warn at 80% and pause the goal at 100%. A used-up plan pauses it
//! until the plan resets (see `limits`).

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use mellifer_core::plan::{UncommittedWork, clean_path, lead_prompt_with};
use mellifer_core::stop::{BUDGET_NOTE, UNFETCHED_NOTE, UNSAVED_NOTE};
use mellifer_core::{
    Agent, Author, BudgetState, Crew, FailureAction, Goal, GoalStatus, Id, LeadPlan, Run, RunKind,
    RunMode, RunStatus, budget_state, is_repair, latest_tries, on_failure, usd,
};
use mellifer_store::NewRun;

use crate::{Daemon, Error, LiveRun, Result, boxes, exec, limits, merge, ports, repair};

pub fn crew_named(d: &Daemon, name: &str) -> Result<Crew> {
    d.db(|s| s.crew_by_name(name))?.ok_or_else(|| {
        Error::Invalid(format!(
            "no crew named {name:?}; add one with `mellifer crew add {name} --repo <path>`"
        ))
    })
}

fn say(d: &Daemon, crew_id: Id, goal_id: Option<Id>, author: Author, text: &str) -> Result<()> {
    d.db(|s| s.add_checkin(crew_id, goal_id, author, text))?;
    Ok(())
}

/// Goals to act on: one by id, the open goals of one crew, or all open goals.
pub fn resolve_targets(d: &Daemon, crew: Option<&str>, goal_id: Option<Id>) -> Result<Vec<Goal>> {
    let crew = crew.map(|c| crew_named(d, c)).transpose()?;
    if let Some(id) = goal_id {
        let g = d.db(|s| s.goal(id))?;
        if let Some(c) = &crew
            && g.crew_id != c.id
        {
            return Err(Error::Invalid(format!(
                "goal #{id} is not in crew {}",
                c.name
            )));
        }
        return Ok(vec![g]);
    }
    d.db(|s| s.goals(crew.as_ref().map(|c| c.id), true))
}

/// The longest a new goal waits for git to look at the checkout.
const CHECKOUT_CHECK_LIMIT: Duration = Duration::from_secs(5);

/// Look at the checkout a goal is about to start from. Errors when it has no
/// commit to branch workers from. Returns the work that is not in the last
/// commit, or `None` when it is clean or git could not say (logged: a slow
/// or failing check never blocks a goal). Don't call with the store locked.
fn check_checkout(repo: &Path) -> Result<Option<UncommittedWork>> {
    let check = || {
        let start = Instant::now();
        if !mellifer_worktree::has_commits(repo, CHECKOUT_CHECK_LIMIT)? {
            return Ok(None);
        }
        let left = CHECKOUT_CHECK_LIMIT.saturating_sub(start.elapsed());
        mellifer_worktree::uncommitted(repo, left).map(Some)
    };
    // Goals are created on a runtime thread; let its other work move on.
    // block_in_place panics on a single-threaded runtime.
    let on_pool = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    let found: mellifer_worktree::Result<_> = if on_pool {
        tokio::task::block_in_place(check)
    } else {
        check()
    };
    match found {
        Ok(None) => Err(Error::Invalid(format!(
            "{} has no commits yet. Make a first commit, then start the goal again: \
             workers start from the last commit.",
            repo.display()
        ))),
        Ok(Some(u)) if u.is_clean() => Ok(None),
        Ok(Some(u)) => Ok(Some(UncommittedWork {
            changed: u.changed,
            untracked: u.untracked,
            paths: u
                .sample
                .into_iter()
                .map(|p| match p.renamed_from {
                    Some(old) => format!("{} (renamed from {old})", p.path),
                    None => p.path,
                })
                .collect(),
        })),
        Err(e) => {
            eprintln!(
                "melliferd: could not check {} for uncommitted work: {e}",
                repo.display()
            );
            Ok(None)
        }
    }
}

/// The crew's check-in about uncommitted work when goal `id` starts.
fn uncommitted_warning(id: Id, u: &UncommittedWork) -> String {
    const NAMED: usize = 3;
    let total = u.changed + u.untracked;
    let mut names: Vec<String> = u.paths.iter().take(NAMED).map(|p| clean_path(p)).collect();
    if total > names.len() {
        names.push(format!("and {} more", total - names.len()));
    }
    let (files, them) = if total == 1 {
        ("file is", "it")
    } else {
        ("files are", "them")
    };
    format!(
        "⚠ {total} {files} not in the last commit ({} changed, {} untracked): {}. \
         Workers start from the last commit and will not see {them}. If goal #{id} needs {them}, \
         /pause #{id}, commit, and start it again with /goal.",
        u.changed,
        u.untracked,
        names.join(", ")
    )
}

pub fn create_goal(
    d: &Daemon,
    crew_name: &str,
    text: &str,
    done_when: Option<&str>,
    budget: Option<f64>,
    echo_you: bool,
) -> Result<Goal> {
    let crew = crew_named(d, crew_name)?;
    let budget = budget.unwrap_or(crew.default_budget_usd);
    if !(budget.is_finite() && budget > 0.0) {
        return Err(Error::Invalid("budget must be more than $0".into()));
    }
    let done_when = done_when.map(str::trim).filter(|s| !s.is_empty());
    let uncommitted = check_checkout(&crew.repo)?;
    let goal = d.db(|s| {
        let g = s.create_goal(crew.id, text, done_when, budget)?;
        if echo_you {
            let mut t = format!("/goal {}", g.text);
            if let Some(dw) = &g.done_when {
                t.push_str(&format!(" done when: {dw}"));
            }
            s.add_checkin(crew.id, Some(g.id), Author::You, &t)?;
        }
        s.insert_run(&NewRun {
            crew_id: crew.id,
            goal_id: Some(g.id),
            kind: RunKind::Lead,
            agent: Agent::Claude,
            title: format!("plan goal #{}", g.id),
            prompt: lead_prompt_with(&g, crew.test_cmd.as_deref(), uncommitted.as_ref()),
            attempt: 1,
            session_id: None,
        })?;
        s.add_checkin(
            crew.id,
            Some(g.id),
            Author::Lead,
            &format!(
                "Goal #{} taken. Planning it now (budget {}).",
                g.id,
                usd(g.budget_usd)
            ),
        )?;
        if let Some(u) = &uncommitted {
            let text = uncommitted_warning(g.id, u);
            s.add_checkin(crew.id, Some(g.id), Author::Crew, &text)?;
        }
        Ok(g)
    })?;
    d.wake();
    Ok(goal)
}

pub fn set_budget(d: &Daemon, goal_id: Id, amount: f64) -> Result<Goal> {
    if !(amount.is_finite() && amount > 0.0) {
        return Err(Error::Invalid("budget must be more than $0".into()));
    }
    let g = d.db(|s| s.set_goal_budget(goal_id, amount))?;
    say(
        d,
        g.crew_id,
        Some(g.id),
        Author::Crew,
        &format!(
            "Goal #{} budget is now {} ({} spent).",
            g.id,
            usd(g.budget_usd),
            usd(g.spent_usd)
        ),
    )?;
    // A goal paused by its budget picks up again once there's room.
    if g.status == GoalStatus::Paused
        && g.note.as_deref() == Some(BUDGET_NOTE)
        && budget_state(g.spent_usd, g.budget_usd) != BudgetState::Exceeded
    {
        return resume_goal(d, g);
    }
    // Lowered below what a running goal has spent, it stops there.
    check_budget(d, g.id)?;
    d.db(|s| s.goal(g.id))
}

fn exceeded(g: &Goal) -> bool {
    budget_state(g.spent_usd, g.budget_usd) == BudgetState::Exceeded
}

/// How to go on with a goal whose budget is used up. /resume doesn't.
fn over_budget(g: &Goal) -> String {
    format!(
        "It has spent {} of its {} budget. /budget #{} <usd> to raise it and go on.",
        usd(g.spent_usd),
        usd(g.budget_usd),
        g.id
    )
}

/// Ask live runs to stop with SIGINT; they record themselves as `stopped`.
fn stop_live(d: &Daemon, run_ids: &[Id]) {
    let mut live = d.inner.live.lock().unwrap_or_else(|p| p.into_inner());
    for id in run_ids {
        if let Some(l) = live.get_mut(id) {
            l.stop_requested = true;
            if let Some(s) = &l.stopper {
                s.stop();
            }
        }
    }
}

pub fn stop_all(d: &Daemon) {
    let ids: Vec<Id> = d
        .inner
        .live
        .lock()
        .map(|l| l.keys().copied().collect())
        .unwrap_or_default();
    stop_live(d, &ids);
}

pub fn stop_run(d: &Daemon, run_id: Id) -> Result<Run> {
    let run = d.db(|s| s.run(run_id))?;
    match run.status {
        RunStatus::Running => stop_live(d, &[run_id]),
        RunStatus::Queued => {
            let is_live = d
                .inner
                .live
                .lock()
                .map(|l| l.contains_key(&run_id))
                .unwrap_or(false);
            if is_live {
                stop_live(d, &[run_id]);
            } else {
                d.db(|s| s.set_run_status(run_id, RunStatus::Stopped, Some("stopped by you")))?;
            }
        }
        _ => {}
    }
    d.db(|s| s.run(run_id))
}

pub fn pause_goal(d: &Daemon, goal: Goal, reason: &str) -> Result<Goal> {
    if !goal.status.is_open() {
        return Err(Error::Invalid(format!(
            "goal #{} is {} and can't be paused",
            goal.id, goal.status
        )));
    }
    // Paused by hand, a goal that waits for a usage limit stays paused.
    if goal.status == GoalStatus::Paused && limits::waits_until(&goal).is_none() {
        return Ok(goal);
    }
    let (g, runs) = d.db(|s| {
        let g = s.set_goal_status(goal.id, GoalStatus::Paused, Some(reason))?;
        Ok((g, s.runs_for_goal(goal.id)?))
    })?;
    let live: Vec<Id> = runs
        .iter()
        .filter(|r| r.status.is_live())
        .map(|r| r.id)
        .collect();
    stop_live(d, &live);
    say(
        d,
        g.crew_id,
        Some(g.id),
        Author::Crew,
        &if reason == BUDGET_NOTE {
            format!("Paused goal #{} ({reason}). {}", g.id, over_budget(&g))
        } else {
            format!(
                "Paused goal #{} ({reason}). /resume #{} to continue.",
                g.id, g.id
            )
        },
    )?;
    Ok(g)
}

/// The user's plan with `agent` ran out: wait until `at`, then go on by itself.
pub(crate) fn pause_for_limit(d: &Daemon, goal_id: Id, agent: Agent, at: i64) -> Result<()> {
    let g = d.db(|s| s.goal(goal_id))?;
    // Already paused: by hand, or by another run that hit the same limit.
    if g.status.is_open() && g.status != GoalStatus::Paused {
        pause_goal(d, g, &limits::note(agent, at))?;
    }
    Ok(())
}

/// The limit has reset, but there is no budget left to go on with.
pub(crate) fn pause_for_budget(d: &Daemon, goal: &Goal) -> Result<()> {
    d.db(|s| s.set_goal_status(goal.id, GoalStatus::Paused, Some(BUDGET_NOTE)))?;
    say(
        d,
        goal.crew_id,
        Some(goal.id),
        Author::Crew,
        &format!(
            "The usage limit has reset, but goal #{} has spent its budget. /budget #{} <usd> to continue.",
            goal.id, goal.id
        ),
    )
}

/// Go on with a goal from what is finished. For a failed one that is a retry:
/// failed tasks start over, finished ones stay, and work that could not be
/// merged gets one more repair. Work that only could not be saved is saved,
/// not done again. With its budget used up a goal doesn't go on: it waits,
/// paused, until the budget is raised.
pub fn resume_goal(d: &Daemon, goal: Goal) -> Result<Goal> {
    match goal.status {
        GoalStatus::Done => {
            return Err(Error::Invalid(format!("goal #{} is done", goal.id)));
        }
        GoalStatus::Merging => return Ok(goal),
        _ => {}
    }
    let goal = d.db(|s| s.goal(goal.id))?;
    let broke = exceeded(&goal);
    let retry = goal.status == GoalStatus::Failed;
    if broke && !retry {
        if goal.status != GoalStatus::Paused {
            return pause_goal(d, goal, BUDGET_NOTE);
        }
        let g = d.db(|s| s.set_goal_status(goal.id, GoalStatus::Paused, Some(BUDGET_NOTE)))?;
        let text = format!("Goal #{} stays paused. {}", g.id, over_budget(&g));
        say(d, g.crew_id, Some(g.id), Author::Crew, &text)?;
        return Ok(g);
    }
    if retry && let Some(mut r) = repair::load(d, goal.id)? {
        // Kept with the goal: another look at it (of the merge that is ending,
        // or of a run) may start the merge before ours below does, and with
        // the budget used up it starts later.
        r.allowed = true;
        repair::save(d, goal.id, &r)?;
    }
    let g = d.db(|s| {
        let runs = s.runs_for_goal(goal.id)?;
        let planned = runs
            .iter()
            .any(|r| r.kind == RunKind::Lead && r.status == RunStatus::Succeeded);
        let status = if planned {
            GoalStatus::Running
        } else {
            GoalStatus::Planning
        };
        for r in &runs {
            if r.status == RunStatus::Stopped {
                s.set_run_status(r.id, RunStatus::Queued, None)?;
            }
        }
        if retry {
            // Start the failed tasks over. Not a failed repair: the merge
            // below starts a new one if it is still needed.
            for r in latest_tries(&runs) {
                if r.status != RunStatus::Failed {
                    continue;
                }
                if s.run_unsaved(r.id)? {
                    // `exec` only saves what it left.
                    s.set_run_status(r.id, RunStatus::Queued, None)?;
                } else if !is_repair(r) {
                    s.insert_run(&retry_of(r, 1))?;
                }
            }
        }
        if broke {
            return s.set_goal_status(goal.id, GoalStatus::Paused, Some(BUDGET_NOTE));
        }
        s.set_goal_status(goal.id, status, None)
    })?;
    if broke {
        let text = format!("Goal #{} can't go on yet. {}", g.id, over_budget(&g));
        say(d, g.crew_id, Some(g.id), Author::Crew, &text)?;
        return Ok(g);
    }
    say(
        d,
        g.crew_id,
        Some(g.id),
        Author::Crew,
        &format!("Resumed goal #{}.", g.id),
    )?;
    d.wake();
    if g.status == GoalStatus::Running {
        maybe_merge(d, g.id, retry)?;
    }
    Ok(g)
}

fn retry_of(r: &Run, attempt: u32) -> NewRun {
    NewRun {
        crew_id: r.crew_id,
        goal_id: r.goal_id,
        kind: r.kind,
        agent: r.agent,
        title: r.title.clone(),
        prompt: r.prompt.clone(),
        attempt,
        session_id: None,
    }
}

/// Called by `exec` after a run's end is stored. `cost` is what this leg spent.
pub fn on_run_end(d: &Daemon, run_id: Id, cost: f64) -> Result<()> {
    let run = d.db(|s| s.run(run_id))?;
    let Some(goal_id) = run.goal_id else {
        return Ok(());
    };
    let goal = d.db(|s| s.add_goal_spend(goal_id, cost))?;
    let crew_id = goal.crew_id;
    let tag = format!("#{} {}", run.id, run.title);

    match (run.kind, run.status) {
        (RunKind::Lead, RunStatus::Succeeded) => {
            let structured = d.db(|s| s.run_structured(run.id))?;
            match LeadPlan::from_output(structured.as_ref()) {
                Ok(plan) => start_plan(d, &goal, &run, &plan)?,
                Err(e) => fail_or_retry(d, &goal, &run, &e.to_string())?,
            }
        }
        (_, RunStatus::Failed) if d.db(|s| s.run_unsaved(run.id))? => {
            stop_unsaved(d, &goal, &run)?;
        }
        // A repair isn't tried twice: `merge` looks at what it left and stops
        // the goal with a reason.
        (_, RunStatus::Failed) if is_repair(&run) => maybe_merge(d, goal_id, false)?,
        (_, RunStatus::Failed) => {
            let why = run.error.clone().unwrap_or_else(|| "it failed".into());
            fail_or_retry(d, &goal, &run, &why)?;
        }
        (RunKind::Worker, RunStatus::Succeeded) => {
            say(
                d,
                crew_id,
                Some(goal_id),
                Author::Crew,
                &format!("✓ {tag} done ({}).{}", usd(run.cost_usd), denial_note(&run)),
            )?;
            maybe_merge(d, goal_id, false)?;
        }
        (_, RunStatus::Stopped) if goal.status != GoalStatus::Paused => {
            say(
                d,
                crew_id,
                Some(goal_id),
                Author::Crew,
                &format!("■ {tag} stopped. /resume #{goal_id} to continue it."),
            )?;
        }
        _ => {}
    }
    check_budget(d, goal_id)?;
    d.wake();
    Ok(())
}

/// The agent did its work, but we could not commit or fetch it. Another try
/// of the agent would cost as much again and hit the same problem, so the
/// goal stops, and going on repeats only the saving.
fn stop_unsaved(d: &Daemon, goal: &Goal, run: &Run) -> Result<()> {
    let tag = format!("#{} {}", run.id, run.title);
    let why = run.error.as_deref().unwrap_or("no reason given");
    let on_box = d.db(|s| s.run_box(run.id))?;
    let kind = match on_box {
        Some(_) => UNFETCHED_NOTE,
        None => UNSAVED_NOTE,
    };
    let runs = d.db(|s| {
        s.set_goal_status(
            goal.id,
            GoalStatus::Failed,
            Some(&format!("{kind}{tag}\n{why}")),
        )?;
        s.runs_for_goal(goal.id)
    })?;
    let live = runs.iter().filter(|r| r.status.is_live()).map(|r| r.id);
    stop_live(d, &live.collect::<Vec<_>>());
    let folder = run.worktree.as_deref().unwrap_or(Path::new("?")).display();
    let place = on_box.map_or(String::new(), |b| format!(" on box {b}"));
    say(
        d,
        goal.crew_id,
        Some(goal.id),
        Author::Lead,
        &format!(
            "✗ {tag} is finished, but its work could not be saved: {why}\nI stopped goal #{0}. \
             Nothing is lost: the work is in {folder}{place}.\n/resume #{0} saves it again, \
             without doing the task again.",
            goal.id
        ),
    )
}

fn denial_note(run: &Run) -> String {
    match run.denial_count() {
        0 => String::new(),
        n => format!(" {n} permission denial(s): see run {}.", run.id),
    }
}

fn start_plan(d: &Daemon, goal: &Goal, lead: &Run, plan: &LeadPlan) -> Result<()> {
    let crew = d.db(|s| s.crew(goal.crew_id))?;
    d.db(|s| {
        s.set_goal_plan(goal.id, &plan.summary)?;
        // Workers use the crew's agent. The plan schema lets the lead name
        // one per task, but the lead doesn't know which agents are installed
        // and signed in here, so that choice is ignored.
        let agent = s.crew_agent(goal.crew_id)?;
        for t in &plan.tasks {
            s.insert_run(&NewRun {
                crew_id: goal.crew_id,
                goal_id: Some(goal.id),
                kind: RunKind::Worker,
                agent,
                title: t.title.trim().to_string(),
                prompt: mellifer_core::plan::worker_prompt(goal, t),
                attempt: 1,
                session_id: None,
            })?;
        }
        if s.goal(goal.id)?.status == GoalStatus::Planning {
            s.set_goal_status(goal.id, GoalStatus::Running, None)?;
        }
        let mut msg = format!("{}\n", plan.check_in.trim());
        for (i, t) in plan.tasks.iter().enumerate() {
            msg.push_str(&format!("\n{}. {}", i + 1, t.title.trim()));
        }
        msg.push_str(&format!(
            "\n\n{} worker(s), up to {} at once. Plan cost {}.",
            plan.tasks.len(),
            crew.max_parallel,
            usd(lead.cost_usd)
        ));
        s.add_checkin(goal.crew_id, Some(goal.id), Author::Lead, &msg)?;
        Ok(())
    })?;
    Ok(())
}

fn fail_or_retry(d: &Daemon, goal: &Goal, run: &Run, why: &str) -> Result<()> {
    let tag = format!("#{} {}", run.id, run.title);
    match on_failure(run.attempt) {
        FailureAction::Retry => {
            let next = d.db(|s| s.insert_run(&retry_of(run, run.attempt + 1)))?;
            say(
                d,
                goal.crew_id,
                Some(goal.id),
                Author::Crew,
                &format!("✗ {tag} failed: {why}. Retrying once as #{}.", next.id),
            )?;
        }
        FailureAction::StopGoal => {
            let runs = d.db(|s| {
                s.set_goal_status(
                    goal.id,
                    GoalStatus::Failed,
                    Some(&format!("{tag} failed twice")),
                )?;
                s.runs_for_goal(goal.id)
            })?;
            let live: Vec<Id> = runs
                .iter()
                .filter(|r| r.status.is_live())
                .map(|r| r.id)
                .collect();
            stop_live(d, &live);
            say(
                d,
                goal.crew_id,
                Some(goal.id),
                Author::Lead,
                &format!(
                    "✗ {tag} failed twice ({why}). I stopped goal #{}. /resume #{} to try again.",
                    goal.id, goal.id
                ),
            )?;
        }
    }
    Ok(())
}

fn check_budget(d: &Daemon, goal_id: Id) -> Result<()> {
    let g = d.db(|s| s.goal(goal_id))?;
    if !g.status.is_open() {
        return Ok(());
    }
    match budget_state(g.spent_usd, g.budget_usd) {
        BudgetState::Ok => {}
        BudgetState::Warn => {
            if d.db(|s| s.mark_goal_warned(goal_id))? {
                say(
                    d,
                    g.crew_id,
                    Some(g.id),
                    Author::Crew,
                    &format!(
                        "Goal #{} has used {} of its {} budget (80%). /budget #{} <usd> to raise it.",
                        g.id,
                        usd(g.spent_usd),
                        usd(g.budget_usd),
                        g.id
                    ),
                )?;
            }
        }
        BudgetState::Exceeded => {
            if g.status != GoalStatus::Paused && g.status != GoalStatus::Merging {
                pause_goal(d, g, BUDGET_NOTE)?;
            }
        }
    }
    Ok(())
}

/// If every task of a running goal has succeeded, merge it. A repair run only
/// has to be over: `merge` copes with one that failed. `retry` is set when the
/// user resumed a failed goal, which allows one more repair.
pub fn maybe_merge(d: &Daemon, goal_id: Id, retry: bool) -> Result<()> {
    let (goal, runs) = d.db(|s| Ok((s.goal(goal_id)?, s.runs_for_goal(goal_id)?)))?;
    if goal.status != GoalStatus::Running {
        return Ok(());
    }
    let workers: Vec<&Run> = runs.iter().filter(|r| r.kind == RunKind::Worker).collect();
    if workers.is_empty() || workers.iter().any(|r| r.status.is_live()) {
        return Ok(());
    }
    let all_done = latest_tries(&runs)
        .iter()
        .filter(|r| r.kind == RunKind::Worker)
        .all(|r| {
            r.status == RunStatus::Succeeded || (r.status == RunStatus::Failed && is_repair(r))
        });
    if !all_done {
        return Ok(());
    }
    {
        let mut m = d.inner.merging.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(again) = m.get_mut(&goal_id) {
            // The merge that is ending looks again, and mustn't forget this.
            *again |= retry;
            return Ok(());
        }
        m.insert(goal_id, false);
    }
    d.db(|s| s.set_goal_status(goal_id, GoalStatus::Merging, None))?;
    let d2 = d.clone();
    tokio::spawn(async move {
        if let Err(e) = merge::merge_goal(&d2, goal_id, retry).await {
            eprintln!("melliferd: merging goal #{goal_id} failed: {e}");
            // Not left as "merging" for good.
            let note = format!("the work could not be merged: {e}");
            if let Err(e) = d2.db(|s| s.set_goal_status(goal_id, GoalStatus::Failed, Some(&note))) {
                eprintln!("melliferd: goal #{goal_id}: {e}");
            }
        }
        let again = d2.inner.merging.lock().map(|mut m| m.remove(&goal_id));
        let again = again.ok().flatten().unwrap_or(false);
        // Look again: a repair queued by the merge may already be over, and
        // its own call was turned away while `merging` still held the goal.
        if let Err(e) = maybe_merge(&d2, goal_id, again) {
            eprintln!("melliferd: merging goal #{goal_id} failed: {e}");
        }
        d2.wake();
    });
    Ok(())
}

/// Goals a previous daemon was merging when it stopped: merge them again.
fn resume_merges(d: &Daemon) -> Result<()> {
    for g in d.db(|s| s.goals(None, true))? {
        if g.status == GoalStatus::Merging {
            d.db(|s| s.set_goal_status(g.id, GoalStatus::Running, None))?;
            maybe_merge(d, g.id, false)?;
        }
    }
    Ok(())
}

/// One standup line per open goal of a crew.
pub fn standup_text(d: &Daemon, crew: &Crew) -> Result<String> {
    let goals = d.db(|s| {
        let mut v = Vec::new();
        for g in s.goals(Some(crew.id), true)? {
            let runs = s.runs_for_goal(g.id)?;
            v.push((g, runs));
        }
        Ok(v)
    })?;
    if goals.is_empty() {
        return Ok(format!("Standup for {}: no open goals.", crew.name));
    }
    let mut out = format!("Standup for {}:", crew.name);
    for (g, runs) in goals {
        let mut workers = latest_tries(&runs);
        workers.retain(|r| r.kind == RunKind::Worker);
        let count = |st: RunStatus| workers.iter().filter(|r| r.status == st).count();
        let tasks = if workers.is_empty() {
            "planning".to_string()
        } else {
            let mut parts = vec![format!(
                "{}/{} tasks done",
                count(RunStatus::Succeeded),
                workers.len()
            )];
            for (st, label) in [
                (RunStatus::Running, "working"),
                (RunStatus::Queued, "queued"),
                (RunStatus::Stopped, "stopped"),
                (RunStatus::Failed, "failed"),
            ] {
                if count(st) > 0 {
                    parts.push(format!("{} {label}", count(st)));
                }
            }
            parts.join(", ")
        };
        out.push_str(&format!(
            "\n#{} {} [{}] {} · {} of {}",
            g.id,
            g.text,
            g.status,
            tasks,
            usd(g.spent_usd),
            usd(g.budget_usd)
        ));
        if let Some(n) = &g.note {
            out.push_str(&format!(" ({n})"));
        }
    }
    Ok(out)
}

fn standups(d: &Daemon) -> Result<()> {
    let now = mellifer_store::now();
    for crew in d.db(|s| s.crews())? {
        let open = d.db(|s| s.goals(Some(crew.id), true))?;
        if open.is_empty() {
            continue;
        }
        let last = d.db(|s| s.last_checkin_at(crew.id))?;
        match last {
            None => d.db(|s| s.set_last_checkin_at(crew.id, now))?,
            Some(t) if now - t >= i64::from(crew.checkin_minutes) * 60 => {
                let text = standup_text(d, &crew)?;
                d.db(|s| {
                    s.add_checkin(crew.id, None, Author::Lead, &text)?;
                    s.set_last_checkin_at(crew.id, now)
                })?;
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// Where a run goes: `None` = this Mac, `Some(box)` = that box.
type Placement = Option<String>;

/// What the scheduler knows about one crew's boxes.
struct CrewPlacement {
    mode: RunMode,
    /// The crew's boxes in its order, with whether each takes new work
    /// for the crew's agent.
    boxes: Vec<(String, bool)>,
}

/// Start queued runs within the crew and global limits, placing workers
/// per the crew's run mode:
/// - `local`: this Mac, up to the crew's `max_parallel` (today's behaviour);
/// - `overflow`: this Mac until those slots are full, then the crew's
///   healthy boxes, round-robin, up to `max_parallel` on each;
/// - `box`: only the crew's healthy boxes.
///
/// The lead always runs on the Mac. A run that already ran somewhere (a
/// resumed one) goes back there: its session and worktree live there.
/// `max_live` limits runs on this Mac only.
pub fn start_ready(d: &Daemon) -> Result<()> {
    let (queued, crews, goals, placements, pinned) = d.db(|s| {
        let q = s.runs_with_status(&[RunStatus::Queued])?;
        let crews: HashMap<Id, Crew> = s.crews()?.into_iter().map(|c| (c.id, c)).collect();
        let goals: HashMap<Id, Goal> = s
            .goals(None, true)?
            .into_iter()
            .map(|g| (g.id, g))
            .collect();
        let hosts: HashMap<String, mellifer_core::BoxHost> = s
            .boxes()?
            .into_iter()
            .map(|b| (b.name.clone(), b))
            .collect();
        let mut placements = HashMap::new();
        for id in crews.keys() {
            let (names, mode) = s.crew_boxes(*id)?;
            let agent = s.crew_agent(*id)?;
            let boxes = names
                .into_iter()
                .filter_map(|n| {
                    let h = hosts.get(&n)?;
                    let ok = h.check.as_ref().is_some_and(|c| c.healthy_for(agent));
                    Some((n, ok))
                })
                .collect();
            placements.insert(*id, CrewPlacement { mode, boxes });
        }
        Ok((q, crews, goals, placements, s.run_boxes()?))
    })?;
    let mut live = d.inner.live.lock().unwrap_or_else(|p| p.into_inner());
    let mut local_total = live.values().filter(|l| l.box_name.is_none()).count();
    let mut local_per_crew: HashMap<Id, u32> = HashMap::new();
    let mut per_box: HashMap<(Id, String), u32> = HashMap::new();
    for l in live.values() {
        match &l.box_name {
            None => *local_per_crew.entry(l.crew_id).or_default() += 1,
            Some(b) => *per_box.entry((l.crew_id, b.clone())).or_default() += 1,
        }
    }
    let mut cursor = d.inner.box_cursor.lock().unwrap_or_else(|p| p.into_inner());
    let mut to_start = Vec::new();
    let mut waiting: Vec<Id> = Vec::new();
    let mut broke: Vec<Id> = Vec::new();
    for run in queued {
        if live.contains_key(&run.id) {
            continue;
        }
        if let Some(gid) = run.goal_id {
            match goals.get(&gid) {
                Some(g) if matches!(g.status, GoalStatus::Planning | GoalStatus::Running) => {
                    if exceeded(g) {
                        broke.push(gid);
                        continue;
                    }
                }
                _ => continue,
            }
        }
        let Some(crew) = crews.get(&run.crew_id) else {
            continue;
        };
        let local_free = local_total < d.inner.cfg.max_live
            && local_per_crew.get(&crew.id).copied().unwrap_or(0) < crew.max_parallel;
        let box_free = |name: &str| {
            per_box
                .get(&(crew.id, name.to_string()))
                .copied()
                .unwrap_or(0)
                < crew.max_parallel
        };
        let cp = placements.get(&crew.id);
        let pick_box = |cursor: &mut HashMap<Id, usize>| -> Option<String> {
            let cp = cp?;
            let open: Vec<(String, bool)> = cp
                .boxes
                .iter()
                .map(|(n, healthy)| (n.clone(), *healthy && box_free(n)))
                .collect();
            let at = cursor.get(&crew.id).copied().unwrap_or(0);
            let i = mellifer_core::remote::pick_round_robin(&open, at)?;
            cursor.insert(crew.id, i + 1);
            Some(open[i].0.clone())
        };
        let ran_before = run.started_at.is_some();
        let place: Option<Placement> = match (run.kind, pinned.get(&run.id)) {
            (RunKind::Lead, _) => local_free.then_some(None),
            // The merged work a repair starts from exists only here.
            _ if is_repair(&run) => local_free.then_some(None),
            // Back where it ran, healthy or not (if the box is down, the run
            // fails and says so rather than silently moving).
            (RunKind::Worker, Some(b)) => box_free(b).then(|| Some(b.clone())),
            (RunKind::Worker, None) if ran_before => local_free.then_some(None),
            (RunKind::Worker, None) => match cp.map_or(RunMode::Local, |c| c.mode) {
                RunMode::Local => local_free.then_some(None),
                RunMode::Overflow if local_free => Some(None),
                RunMode::Overflow | RunMode::Box => {
                    let b = pick_box(&mut cursor);
                    if b.is_none() && cp.is_some_and(|c| !c.boxes.iter().any(|(_, ok)| *ok)) {
                        waiting.push(crew.id);
                    }
                    b.map(Some)
                }
            },
        };
        let Some(place) = place else {
            continue;
        };
        match &place {
            None => {
                local_total += 1;
                *local_per_crew.entry(crew.id).or_default() += 1;
            }
            Some(b) => *per_box.entry((crew.id, b.clone())).or_default() += 1,
        }
        live.insert(
            run.id,
            LiveRun {
                crew_id: crew.id,
                box_name: place.clone(),
                ..Default::default()
            },
        );
        to_start.push((run, crew.clone(), place));
    }
    drop(cursor);
    drop(live);
    broke.dedup();
    for g in broke {
        check_budget(d, g)?;
    }
    for (run, crew, place) in to_start {
        if let Some(b) = &place
            && pinned.get(&run.id) != Some(b)
        {
            d.db(|s| s.set_run_box(run.id, Some(b)))?;
        }
        if place.is_some() {
            d.inner
                .box_waiting
                .lock()
                .map(|mut w| w.remove(&crew.id))
                .ok();
        }
        tokio::spawn(exec::exec_run(d.clone(), run, crew));
    }
    waiting.sort_unstable();
    waiting.dedup();
    for crew_id in waiting {
        let first = d
            .inner
            .box_waiting
            .lock()
            .map(|mut w| w.insert(crew_id))
            .unwrap_or(false);
        if first {
            let name = crews.get(&crew_id).map_or("", |c| c.name.as_str());
            say(
                d,
                crew_id,
                None,
                Author::Crew,
                &format!(
                    "No healthy box for crew {name}: its workers wait. \
                     `mellifer box list` shows why; `mellifer box check <name>` checks again."
                ),
            )?;
        }
    }
    Ok(())
}

/// Boxes a crew uses are re-checked this often (seconds), so a box that
/// failed comes back by itself once it's reachable again.
const BOX_RECHECK_SECS: i64 = 300;
/// How often boxes with port forwards are kept connected.
const FORWARD_KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(240);

pub async fn scheduler(d: Daemon) {
    let mut shutdown = d.shutdown_requested();
    tokio::select! {
        _ = crate::left::clear_runs(&d) => {}
        _ = shutdown.changed() => return,
    }
    if let Err(e) = resume_merges(&d) {
        eprintln!("melliferd: going on with merges: {e}");
    }
    let mut last_keepalive = tokio::time::Instant::now();
    loop {
        if *shutdown.borrow() {
            return;
        }
        boxes::recheck_stale(&d, BOX_RECHECK_SECS);
        ports::supervise(&d);
        if last_keepalive.elapsed() >= FORWARD_KEEPALIVE {
            last_keepalive = tokio::time::Instant::now();
            let d2 = d.clone();
            tokio::spawn(async move { ports::keep_masters(&d2).await });
        }
        let now = mellifer_store::now();
        let due =
            limits::resume_due(&d, now).and_then(|a| Ok(a | crate::chats::resume_due(&d, now)?));
        let resets_soon = match due {
            Ok(soon) => soon,
            Err(e) => {
                eprintln!("melliferd: usage limits: {e}");
                false
            }
        };
        if let Err(e) = start_ready(&d) {
            eprintln!("melliferd: scheduler: {e}");
        }
        if let Err(e) = standups(&d) {
            eprintln!("melliferd: standups: {e}");
        }
        if d.inner.cfg.keep_awake {
            // Asleep, the computer would miss the reset it waits for.
            let want = d.live_count() > 0 || resets_soon;
            if let Ok(mut a) = d.inner.awake.lock() {
                a.set(want);
            }
        }
        tokio::select! {
            _ = d.inner.wake.notified() => {}
            _ = tokio::time::sleep(d.inner.cfg.tick) => {}
            _ = shutdown.changed() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A goal is marked failed just before its merge returns. "Try again" in
    /// that moment must not be forgotten.
    #[test]
    fn a_retry_while_a_merge_ends_is_remembered() {
        let (_dir, d) = exec::tests::daemon();
        d.db(|s| {
            let crew = s.add_crew(&mellifer_store::NewCrew {
                name: "web".into(),
                repo: "/r".into(),
                test_cmd: None,
                checkin_minutes: 240,
                max_parallel: 1,
                default_budget_usd: 5.0,
                model: None,
                agent: Agent::Claude,
                boxes: vec![],
                run_mode: RunMode::Local,
            })?;
            let g = s.create_goal(crew.id, "g", None, 5.0)?;
            let run = s.insert_run(&NewRun {
                crew_id: crew.id,
                goal_id: Some(g.id),
                kind: RunKind::Worker,
                agent: Agent::Claude,
                title: "t".into(),
                prompt: String::new(),
                attempt: 1,
                session_id: None,
            })?;
            s.set_run_status(run.id, RunStatus::Succeeded, None)?;
            s.set_goal_status(g.id, GoalStatus::Running, None)
        })
        .unwrap();
        let ending = || d.inner.merging.lock().unwrap().get(&1).copied();
        d.inner.merging.lock().unwrap().insert(1, false);
        maybe_merge(&d, 1, false).unwrap();
        assert_eq!(ending(), Some(false));
        maybe_merge(&d, 1, true).unwrap();
        maybe_merge(&d, 1, false).unwrap();
        assert_eq!(ending(), Some(true));
    }

    /// Between "running again" and our own look, the merge that is ending can
    /// look too, and it knows nothing of the retry. So the goal has to.
    #[test]
    fn a_retry_counts_whoever_starts_the_merge() {
        let (_dir, d) = exec::tests::daemon();
        d.db(|s| {
            let crew = s.add_crew(&mellifer_store::NewCrew {
                name: "web".into(),
                repo: "/r".into(),
                test_cmd: None,
                checkin_minutes: 240,
                max_parallel: 1,
                default_budget_usd: 5.0,
                model: None,
                agent: Agent::Claude,
                boxes: vec![],
                run_mode: RunMode::Local,
            })?;
            let g = s.create_goal(crew.id, "g", None, 5.0)?;
            s.set_goal_status(g.id, GoalStatus::Failed, Some("markers left"))
        })
        .unwrap();
        repair::save(&d, 1, &repair::Repair::default()).unwrap();
        let g = resume_goal(&d, d.db(|s| s.goal(1)).unwrap()).unwrap();
        assert_ne!(g.status, GoalStatus::Failed);
        assert!(repair::load(&d, 1).unwrap().unwrap().allowed);
    }
}
