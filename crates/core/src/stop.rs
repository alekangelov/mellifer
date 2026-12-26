//! Why a goal stands still, in plain words, and what the user can do about it.
//!
//! The daemon leaves the reason in `goal.note`: one sentence, then details on
//! the lines after it. This reads it back (notes of older versions too), so
//! every client says the same thing.

use std::path::PathBuf;

use crate::{Goal, GoalStatus, Id, Run, RunKind, RunStatus, is_repair, latest_tries, usd};

/// The note on a goal paused for its budget.
pub const BUDGET_NOTE: &str = "budget reached";
/// The note on a goal the user paused.
pub const BY_YOU_NOTE: &str = "paused by you";
/// How the note starts when the finished tasks could not be merged.
pub const CONFLICT_NOTE: &str = "Merge conflict: ";
/// How the note starts when the merged work did not pass the test command.
pub const PROOF_NOTE: &str = "Tests failed: ";
/// How the note starts when a finished task's files could not be committed.
/// "#<run> <title>" follows.
pub const UNSAVED_NOTE: &str = "Not saved: ";
/// The same for a task that ran on a box: committing there or fetching failed.
pub const UNFETCHED_NOTE: &str = "Not fetched from its box: ";
/// Between the agent and the time in the note of a goal that waits for a plan.
pub const LIMIT_NOTE: &str = " usage limit, resumes ";

/// What the user can do. The client draws one button for each.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// Go on from the finished work, with this label.
    Resume(&'static str),
    /// Raise the budget; a goal paused for it goes on by itself.
    Raise,
    /// Stay paused instead of going on by itself.
    Pause,
    /// Open the folder with the half-repaired work.
    Folder(PathBuf),
    /// Look at what this run did.
    Look(Id),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    /// Why it stopped.
    pub why: String,
    /// What the buttons do.
    pub help: String,
    /// The end of the failing output, or the agent's own words.
    pub detail: Option<String>,
    pub acts: Vec<Act>,
}

/// "The 3 finished tasks are kept and not paid for again."
fn kept(runs: &[&Run]) -> String {
    let n = runs
        .iter()
        .filter(|r| r.kind == RunKind::Worker && r.status == RunStatus::Succeeded && !is_repair(r))
        .count();
    match n {
        0 => String::new(),
        1 => " The finished task is kept and not paid for again.".into(),
        n => format!(" The {n} finished tasks are kept and not paid for again."),
    }
}

fn sentence(s: &str) -> String {
    let s = s.trim().trim_end_matches('.');
    let mut c = s.chars();
    match c.next() {
        Some(f) => format!("{}{}.", f.to_uppercase(), c.as_str()),
        None => String::new(),
    }
}

/// Why `goal` stands still. `None` while it works, merges or is done.
pub fn explain(goal: &Goal, runs: &[Run]) -> Option<Stop> {
    let latest = latest_tries(runs);
    let note = goal.note.as_deref().unwrap_or("").trim();
    let (first, rest) = note.split_once('\n').unwrap_or((note, ""));
    let detail = Some(rest.trim().to_string()).filter(|d| !d.is_empty());
    match goal.status {
        GoalStatus::Failed => Some(failed(first, detail, &latest)),
        GoalStatus::Paused => Some(paused(goal, first, detail)),
        GoalStatus::Planning | GoalStatus::Running => {
            let r = latest.iter().find(|r| r.status == RunStatus::Stopped)?;
            let what = match r.kind {
                RunKind::Lead => "The planning was stopped".to_string(),
                RunKind::Worker => format!("“{}” was stopped", r.title),
            };
            Some(Stop {
                why: format!("{what} before it finished."),
                help: "Resume goes on where it stopped, in the same conversation.".into(),
                detail: None,
                acts: vec![Act::Resume("Resume"), Act::Look(r.id)],
            })
        }
        GoalStatus::Merging | GoalStatus::Done => None,
    }
}

/// The run in "#12 Add the toggle".
fn by_tag<'a>(text: &str, latest: &[&'a Run]) -> Option<&'a Run> {
    let id: Id = text.strip_prefix('#')?.split(' ').next()?.parse().ok()?;
    latest.iter().copied().find(|r| r.id == id)
}

fn failed(first: &str, detail: Option<String>, latest: &[&Run]) -> Stop {
    let kept = kept(latest);
    // Notes from before repairs: "merging <branch> conflicted:".
    let old = first.starts_with("merging ") && first.contains(" conflicted");
    let conflict = old || first.starts_with(CONFLICT_NOTE);
    if conflict || first.starts_with(PROOF_NOTE) {
        let repair = latest.iter().rev().find(|r| is_repair(r));
        let why = if old {
            "Two or more tasks changed the same lines, so their work could not be merged.".into()
        } else {
            sentence(
                first
                    .trim_start_matches(CONFLICT_NOTE)
                    .trim_start_matches(PROOF_NOTE),
            )
        };
        let mut acts = vec![Act::Resume("Try again")];
        let mut help = if repair.is_some() {
            "Try again starts one more repair, from where the last one got to.".to_string()
        } else {
            "Try again has an agent repair it.".to_string()
        };
        if let Some(r) = repair {
            if let Some(wt) = &r.worktree {
                help.push_str(
                    " Or repair it yourself: open the folder, change the files, save, then press \
                     Try again.",
                );
                acts.push(Act::Folder(wt.clone()));
            }
            acts.push(Act::Look(r.id));
        }
        return Stop {
            why,
            help: help + &kept,
            detail,
            acts,
        };
    }
    let unsaved = first.strip_prefix(UNSAVED_NOTE);
    if let Some(rest) = unsaved.or_else(|| first.strip_prefix(UNFETCHED_NOTE)) {
        let run = by_tag(rest, latest);
        let title = run.map_or(rest, |r| r.title.as_str());
        let mut acts = vec![Act::Resume("Try again")];
        let (why, help) = if unsaved.is_some() {
            if let Some(wt) = run.and_then(|r| r.worktree.clone()) {
                acts.push(Act::Folder(wt));
            }
            (
                format!("“{title}” is finished, but its files could not be committed."),
                "Open the folder and put right what is named below, then press Try again.",
            )
        } else {
            (
                format!("“{title}” is finished, but its work could not be fetched from the box."),
                "Put right what is named below, then press Try again.",
            )
        };
        acts.extend(run.map(|r| Act::Look(r.id)));
        return Stop {
            why,
            help: format!("{help} Only that step is repeated: the task is not paid for again."),
            detail,
            acts,
        };
    }
    // "#12 Add the toggle failed twice"
    let run = first
        .strip_suffix(" failed twice")
        .and_then(|t| by_tag(t, latest));
    if let Some(r) = run {
        let (why, help) = match r.kind {
            RunKind::Lead => (
                "Planning the goal failed twice.".to_string(),
                "Try again plans it once more.".to_string(),
            ),
            RunKind::Worker => (
                format!("“{}” failed twice.", r.title),
                format!("Try again does only this task again.{kept}"),
            ),
        };
        return Stop {
            why,
            help,
            detail: r.error.clone().filter(|e| !e.trim().is_empty()),
            acts: vec![Act::Resume("Try again"), Act::Look(r.id)],
        };
    }
    Stop {
        why: if first.is_empty() {
            "It failed, and no reason was recorded.".into()
        } else {
            sentence(first)
        },
        help: format!("Try again goes on from what is finished.{kept}"),
        detail,
        acts: vec![Act::Resume("Try again")],
    }
}

fn paused(goal: &Goal, first: &str, detail: Option<String>) -> Stop {
    if first == BUDGET_NOTE {
        return Stop {
            why: format!(
                "It has spent {} of its {} budget.",
                usd(goal.spent_usd),
                usd(goal.budget_usd)
            ),
            help: "Raise the budget and it goes on by itself, from what is finished.".into(),
            detail,
            acts: vec![Act::Raise],
        };
    }
    if let Some((agent, when)) = first.split_once(LIMIT_NOTE) {
        // "2026-12-26 15:04:05 +02:00": to the minute is enough.
        let when = when.get(..16).unwrap_or(when);
        return Stop {
            why: format!("Your {agent} plan has reached its usage limit."),
            help: format!("It goes on by itself at {when}. Go on now tries at once."),
            detail,
            acts: vec![Act::Resume("Go on now"), Act::Pause],
        };
    }
    Stop {
        why: match first {
            "" => "It is paused.".into(),
            BY_YOU_NOTE => "You paused it.".into(),
            n => sentence(n),
        },
        help: "Resume goes on where it stopped. Nothing is done twice.".into(),
        detail,
        acts: vec![Act::Resume("Resume")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::REPAIR_TITLE;

    fn goal(status: GoalStatus, note: &str) -> Goal {
        serde_json::from_value(serde_json::json!({
            "id": 1, "crew_id": 1, "text": "g", "budget_usd": 4.0, "spent_usd": 4.5,
            "status": status, "note": note, "created_at": 0, "updated_at": 0
        }))
        .unwrap()
    }

    fn run(id: Id, title: &str, status: RunStatus) -> Run {
        serde_json::from_value(serde_json::json!({
            "id": id, "crew_id": 1, "kind": "worker", "agent": "claude", "title": title,
            "prompt": "", "status": status, "cost_usd": 0.0, "denials": [], "attempt": 1,
            "created_at": 0, "worktree": format!("/w/{id}"), "error": "boom"
        }))
        .unwrap()
    }

    #[test]
    fn a_conflict_from_before_repairs() {
        let runs = [
            run(2, "A", RunStatus::Succeeded),
            run(3, "B", RunStatus::Succeeded),
        ];
        let g = goal(
            GoalStatus::Failed,
            "merging mellifer/3-b conflicted:\nCONFLICT (content): a.rs",
        );
        let s = explain(&g, &runs).unwrap();
        assert!(s.why.contains("changed the same lines"), "{s:?}");
        assert!(s.help.contains("The 2 finished tasks are kept"), "{s:?}");
        assert_eq!(s.detail.as_deref(), Some("CONFLICT (content): a.rs"));
        assert_eq!(s.acts, [Act::Resume("Try again")]);
    }

    #[test]
    fn a_failed_repair_offers_its_folder() {
        let runs = [
            run(2, "A", RunStatus::Succeeded),
            run(5, REPAIR_TITLE, RunStatus::Failed),
        ];
        for note in [CONFLICT_NOTE, PROOF_NOTE] {
            let g = goal(GoalStatus::Failed, &format!("{note}it did not work\nmore"));
            let s = explain(&g, &runs).unwrap();
            assert_eq!(s.why, "It did not work.");
            assert!(s.help.contains("The finished task is kept"), "{s:?}");
            assert_eq!(
                s.acts,
                [
                    Act::Resume("Try again"),
                    Act::Folder("/w/5".into()),
                    Act::Look(5)
                ]
            );
        }
    }

    #[test]
    fn work_that_could_not_be_saved() {
        let runs = [run(3, "B", RunStatus::Failed)];
        let g = goal(GoalStatus::Failed, "Not saved: #3 B\nerror: 'sub/'");
        let s = explain(&g, &runs).unwrap();
        assert!(s.why.starts_with("“B” is finished"), "{s:?}");
        assert!(s.help.contains("not paid for again"), "{s:?}");
        assert_eq!(s.detail.as_deref(), Some("error: 'sub/'"));
        let again = Act::Resume("Try again");
        assert_eq!(
            s.acts,
            [again.clone(), Act::Folder("/w/3".into()), Act::Look(3)]
        );
        // Its folder is on the box: nothing to open here.
        let g = goal(
            GoalStatus::Failed,
            "Not fetched from its box: #3 B\nno route",
        );
        assert_eq!(explain(&g, &runs).unwrap().acts, [again, Act::Look(3)]);
    }

    #[test]
    fn every_other_stop() {
        let runs = [
            run(2, "A", RunStatus::Succeeded),
            run(3, "B", RunStatus::Failed),
        ];
        let s = explain(&goal(GoalStatus::Failed, "#3 B failed twice"), &runs).unwrap();
        assert_eq!(s.why, "“B” failed twice.");
        assert_eq!(s.detail.as_deref(), Some("boom"));
        assert_eq!(s.acts, [Act::Resume("Try again"), Act::Look(3)]);

        let s = explain(&goal(GoalStatus::Paused, BUDGET_NOTE), &runs).unwrap();
        assert_eq!(s.why, "It has spent $4.50 of its $4.00 budget.");
        assert_eq!(s.acts, [Act::Raise]);

        let note = "codex usage limit, resumes 2026-12-26 15:04:05 +02:00";
        let s = explain(&goal(GoalStatus::Paused, note), &runs).unwrap();
        assert!(s.why.contains("codex plan"), "{s:?}");
        assert!(s.help.contains("at 2026-12-26 15:04."), "{s:?}");
        assert_eq!(s.acts, [Act::Resume("Go on now"), Act::Pause]);

        let s = explain(&goal(GoalStatus::Paused, BY_YOU_NOTE), &runs).unwrap();
        assert_eq!(s.why, "You paused it.");

        assert_eq!(explain(&goal(GoalStatus::Running, ""), &runs), None);
        assert_eq!(explain(&goal(GoalStatus::Done, "no PR"), &runs), None);
        let stopped = [run(4, "C", RunStatus::Stopped)];
        let s = explain(&goal(GoalStatus::Running, ""), &stopped).unwrap();
        assert_eq!(s.why, "“C” was stopped before it finished.");
    }
}
