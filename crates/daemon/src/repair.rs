//! The repair of a goal's merged work: finished tasks that conflict, or that
//! fail the crew's test command once they are together.
//!
//! The daemon does all the merging itself. On a conflict it commits the files
//! as git left them, markers included, and one repair run works from there: it
//! only has to edit files, so any agent can do it, also one that may not write
//! merge commits. Of its branch only the files are used. They are checked, and
//! become one merge commit on top of the finished tasks.
//!
//! What a retry needs is kept in the goal's `repair` column, so that it goes
//! on from the finished work and from what an earlier repair (or the user, in
//! that run's folder) already put right.

use std::path::Path;

use mellifer_core::plan::{REPAIR_TITLE, RepairJob, repair_prompt};
use mellifer_core::{
    Agent, Author, BudgetState, Crew, Goal, GoalStatus, Id, Run, RunKind, RunStatus, budget_state,
};
use mellifer_store::NewRun;
use serde::{Deserialize, Serialize};

use crate::{Daemon, Error, Result, lifecycle};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Repair {
    /// The finished tasks' commits. When these change, the merge starts over.
    pub tasks: Vec<String>,
    /// The parents of the repaired commit.
    pub parents: Vec<String>,
    /// Where the goal's work starts, for the diff.
    pub base: String,
    /// The commit the repair run starts from.
    pub start: String,
    /// The tasks conflicted (not only failed the tests together).
    pub conflict: bool,
    /// Files in conflict that carry no markers.
    pub unmarked: Vec<String>,
    /// The end of the output that says what is wrong.
    pub output: String,
    pub run: Id,
    /// The files of a repair run that failed: not to be taken for finished
    /// work unless somebody changed them since.
    pub unfinished: Option<String>,
    /// The user asked for another repair, which only waits for budget.
    pub allowed: bool,
}

/// What came out of the repair run.
pub(crate) enum Verdict {
    /// These files (a tree) can be proved.
    Ready { tree: String },
    /// Why not, and the commit to go on from.
    NotYet { why: String, from: String },
}

pub(crate) fn load(d: &Daemon, goal: Id) -> Result<Option<Repair>> {
    let json = d.db(|s| s.goal_repair(goal))?;
    Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
}

fn json(r: &Repair) -> String {
    serde_json::to_string(r).unwrap_or_default()
}

pub(crate) fn save(d: &Daemon, goal: Id, r: &Repair) -> Result<()> {
    d.db(|s| s.set_goal_repair(goal, Some(&json(r))))
}

/// The commit a repair run's worktree starts at.
pub(crate) fn start_of(d: &Daemon, run: &Run) -> Result<String> {
    let r = match run.goal_id {
        Some(g) => load(d, g)?,
        None => None,
    };
    r.filter(|r| r.run == run.id)
        .map(|r| r.start)
        .ok_or_else(|| Error::Invalid("nothing is known about what to repair".into()))
}

/// "a.rs, b.rs and 2 more"
pub(crate) fn names(files: &[String]) -> String {
    const SHOWN: usize = 4;
    let shown: Vec<String> = files
        .iter()
        .take(SHOWN)
        .map(|f| mellifer_core::plan::clean_path(f))
        .collect();
    let more = files.len().saturating_sub(SHOWN);
    if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

/// Look at what the repair run (or the user after it) left. `retry`: the user
/// asked to try again.
pub(crate) fn judge(repo: &Path, r: &mut Repair, run: &Run, retry: bool) -> Verdict {
    let not_yet = |why: String, from: &str| Verdict::NotYet {
        why,
        from: from.to_string(),
    };
    let Some(branch) = &run.branch else {
        let why = run.error.as_deref().unwrap_or("it did not start");
        return not_yet(format!("the repair failed: {why}"), &r.start);
    };
    // What a failed run left uncommitted, or the user changed by hand. (An
    // emptied folder is not a wish to delete everything.)
    if let Some(wt) = run.worktree.as_deref().filter(|w| w.join(".git").exists()) {
        let msg = format!("mellifer: work left in the folder of run #{}", run.id);
        if let Err(e) = mellifer_worktree::commit_all(repo, wt, branch, &msg) {
            return not_yet(
                format!("the repaired files could not be saved: {e}"),
                &r.start,
            );
        }
    }
    let found = mellifer_worktree::commit_of(repo, branch)
        .and_then(|c| Ok((mellifer_worktree::tree_of(repo, &c)?, c)))
        .and_then(|(t, c)| {
            let left = mellifer_worktree::conflict_markers(repo, &c, &r.parents)?;
            Ok((c, t, left))
        });
    let (tip, tree, left) = match found {
        Ok(f) => f,
        Err(e) => return not_yet(format!("the repair could not be read: {e}"), &r.start),
    };
    if run.status != RunStatus::Succeeded {
        let same = r.unfinished.as_ref() == Some(&tree);
        if !retry || same || r.unfinished.is_none() {
            r.unfinished = Some(tree);
            let why = run.error.as_deref().unwrap_or("it did not finish");
            return not_yet(format!("the repair failed: {why}"), &tip);
        }
    }
    if !left.is_empty() {
        let (n, have) = match left.len() {
            1 => ("1 file".to_string(), "has"),
            n => (format!("{n} files"), "have"),
        };
        return not_yet(
            format!(
                "{n} still {have} conflict markers after the repair: {}",
                names(&left)
            ),
            &tip,
        );
    }
    Verdict::Ready { tree }
}

/// Queue a repair run and set the goal back to running (one the user paused
/// meanwhile stays paused, and the run waits). Without budget the goal is
/// paused instead, and goes on when the budget is raised.
pub(crate) fn start(
    d: &Daemon,
    goal: &Goal,
    crew: &Crew,
    runs: &[Run],
    mut r: Repair,
    branches: Vec<String>,
    what: &str,
) -> Result<()> {
    let now = d.db(|s| s.goal(goal.id))?;
    if budget_state(now.spent_usd, now.budget_usd) == BudgetState::Exceeded {
        r.allowed = true;
        save(d, goal.id, &r)?;
        d.db(|s| s.add_checkin(goal.crew_id, Some(goal.id), Author::Lead, what))?;
        lifecycle::pause_goal(d, now, mellifer_core::stop::BUDGET_NOTE)?;
        return Ok(());
    }
    let marked = mellifer_worktree::conflict_markers(&crew.repo, &r.start, &r.parents)
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let job = RepairJob {
        branches,
        marked,
        unmarked: r.unmarked.clone(),
        again: r.run != 0,
        output: r.output.clone(),
    };
    let test_cmd = crew.test_cmd.as_deref().filter(|t| !t.trim().is_empty());
    let prompt = repair_prompt(goal, test_cmd, &job);
    // The lead's agent: it is known to work here.
    let agent = runs
        .iter()
        .rev()
        .find(|r| r.kind == RunKind::Lead)
        .map_or(Agent::Claude, |r| r.agent);
    r.unfinished = None;
    r.allowed = false;
    d.db(|s| {
        let run = s.insert_run(&NewRun {
            crew_id: crew.id,
            goal_id: Some(goal.id),
            kind: RunKind::Worker,
            agent,
            title: REPAIR_TITLE.into(),
            prompt,
            attempt: 1,
            session_id: None,
        })?;
        r.run = run.id;
        s.set_goal_repair(goal.id, Some(&json(&r)))?;
        let next = if s.goal(goal.id)?.status == GoalStatus::Paused {
            "The goal is paused, so the repair waits until you resume it"
        } else {
            s.set_goal_status(goal.id, GoalStatus::Running, None)?;
            "An agent repairs it now"
        };
        s.add_checkin(
            goal.crew_id,
            Some(goal.id),
            Author::Lead,
            &format!("{what}\n{next} (run #{}).", run.id),
        )
    })?;
    d.wake();
    Ok(())
}
