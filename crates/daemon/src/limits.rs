//! Usage limits of the user's own claude and codex plans.
//!
//! A run that ends because the plan's limit is used up is not a failed task:
//! trying again at once only fails again, and two failures stop the goal. So
//! the goal is paused with a note that says when the limit resets, and the
//! scheduler resumes it then, in the same agent sessions.
//!
//! The reset time is kept in the goal's note, which people read and which
//! outlives the daemon. That time is all we keep about a plan.

use chrono::{DateTime, Local, TimeZone};
use mellifer_core::stop::LIMIT_NOTE;
use mellifer_core::{Agent, BudgetState, Goal, GoalStatus, budget_state};
use mellifer_runner_claude::{Event, RunResult};
use serde_json::Value;

use crate::{Daemon, Result, lifecycle};

const WHEN: &str = "%Y-%m-%d %H:%M:%S %:z";

/// Start a little after the reset, not on the second.
const GRACE_SECS: i64 = 60;
/// Never come back sooner than this, whatever the reset time says.
const MIN_WAIT_SECS: i64 = 300;
/// How long to wait when a limit has no reset time we can use.
const UNKNOWN_WAIT_SECS: i64 = 3600;
/// The longest window is seven days, so a reset further away is not believed
/// (it may be in milliseconds, or garbage).
const MAX_WAIT_SECS: i64 = 8 * 24 * 3600;
/// Keep the computer awake for a reset at most this far away: long enough for
/// the 5-hour window, not for a weekly one.
pub(crate) const AWAKE_SECS: i64 = 6 * 3600;

/// What a run's events said about the plan's limit so far.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    /// Set while the last word was "used up"; the reset time if it had one.
    used_up: Option<Option<i64>>,
}

impl Watch {
    pub fn see(&mut self, ev: &Event) {
        let Event::Other(v) = ev else { return };
        if v["type"] != "rate_limit_event" {
            return;
        }
        let info = &v["rate_limit_info"];
        // On extra usage the plan's limit is used up but the run goes on.
        let refused = |v: &Value| {
            v["status"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("rejected"))
        };
        let blocked = refused(info) && info["isUsingOverage"] != true;
        self.used_up = blocked.then(|| {
            seconds(info).or_else(|| {
                // No reset at the top: the refused window's own, the latest if several.
                let windows = info["unifiedWindows"].as_object()?;
                windows
                    .values()
                    .filter(|w| refused(w))
                    .filter_map(seconds)
                    .max()
            })
        });
    }

    /// When to go on, if the limit is what ended a failed run.
    pub fn resume_at(&self, result: Option<&RunResult>, now: i64) -> Option<i64> {
        let r = result.filter(|r| r.is_error)?;
        let reset = match self.used_up {
            Some(reset) => reset,
            None if names_a_limit(r.result.as_deref()?) => None,
            None => return None,
        };
        Some(resume_after(reset, now))
    }
}

fn seconds(v: &Value) -> Option<i64> {
    let t = &v["resetsAt"];
    t.as_i64().or_else(|| t.as_f64().map(|f| f as i64))
}

/// When to go on after a limit that resets at `reset`, if that is known.
pub(crate) fn resume_after(reset: Option<i64>, now: i64) -> i64 {
    match reset.filter(|t| *t <= now + MAX_WAIT_SECS) {
        Some(t) => t.saturating_add(GRACE_SECS).max(now + MIN_WAIT_SECS),
        None => now + UNKNOWN_WAIT_SECS,
    }
}

/// "You've hit your session limit · resets 3:45pm". A spend limit is not one
/// that comes back by waiting.
fn names_a_limit(text: &str) -> bool {
    let first = text
        .trim()
        .lines()
        .next()
        .unwrap_or("")
        .replace('\u{2019}', "'");
    first.starts_with("You've hit your ") && first.contains("limit") && !first.contains("spend")
}

/// The note on a goal that waits for `agent`'s limit to reset at `at`.
pub fn note(agent: Agent, at: i64) -> String {
    let t = Local
        .timestamp_opt(at, 0)
        .earliest()
        .unwrap_or_else(Local::now);
    format!("{agent}{LIMIT_NOTE}{}", t.format(WHEN))
}

/// When `goal` goes on by itself, if it waits for a limit.
pub fn waits_until(goal: &Goal) -> Option<i64> {
    if goal.status != GoalStatus::Paused {
        return None;
    }
    let (_, when) = goal.note.as_deref()?.split_once(LIMIT_NOTE)?;
    Some(DateTime::parse_from_str(when, WHEN).ok()?.timestamp())
}

/// Resume the goals whose limit has reset. True while one that is still
/// waiting is close enough to keep the computer awake for.
pub(crate) fn resume_due(d: &Daemon, now: i64) -> Result<bool> {
    let mut soon = false;
    for g in d.db(|s| s.goals(None, true))? {
        let Some(at) = waits_until(&g) else { continue };
        if at > now {
            soon |= at - now <= AWAKE_SECS;
        } else if budget_state(g.spent_usd, g.budget_usd) == BudgetState::Exceeded {
            lifecycle::pause_for_budget(d, &g)?;
        } else {
            lifecycle::resume_goal(d, g)?;
        }
    }
    Ok(soon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_runner_claude::parse_line;

    fn limit(status: &str, overage: bool) -> Event {
        parse_line(&format!(
            r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"{status}","resetsAt":5000,"isUsingOverage":{overage}}}}}"#
        ))
        .unwrap()
    }

    fn result(is_error: bool, text: &str) -> RunResult {
        serde_json::from_value(
            serde_json::json!({"session_id": "s", "is_error": is_error, "result": text}),
        )
        .unwrap()
    }

    #[test]
    fn only_a_used_up_limit_that_ended_the_run_counts() {
        let bad = result(true, "API Error");
        let mut w = Watch::default();
        assert_eq!(w.resume_at(Some(&bad), 1000), None);
        w.see(&limit("allowed_warning", false));
        assert_eq!(w.resume_at(Some(&bad), 1000), None);
        w.see(&limit("rejected", true));
        assert_eq!(w.resume_at(Some(&bad), 1000), None);
        w.see(&limit("rejected", false));
        assert_eq!(w.resume_at(Some(&bad), 1000), Some(5060));
        assert_eq!(w.resume_at(Some(&bad), 9000), Some(9300), "already past");
        assert_eq!(w.resume_at(Some(&result(false, "ok")), 1000), None);
        // No usable reset, or only the refused window has one.
        for (info, want) in [
            (r#"{"status":"rejected"}"#, 1000 + 3600),
            (r#"{"status":"rejected","resetsAt":"soon"}"#, 1000 + 3600),
            (
                r#"{"status":"rejected","resetsAt":1798000000000}"#,
                1000 + 3600,
            ),
            (r#"{"status":"Rejected","resetsAt":5000.0}"#, 5060),
            (
                r#"{"status":"rejected","unifiedWindows":{"a":{"status":"rejected","resetsAt":7000},"b":{"status":"allowed","resetsAt":9000},"c":3}}"#,
                7060,
            ),
        ] {
            let line = format!(r#"{{"type":"rate_limit_event","rate_limit_info":{info}}}"#);
            let mut w = Watch::default();
            w.see(&parse_line(&line).unwrap());
            assert_eq!(w.resume_at(Some(&bad), 1000), Some(want), "{info}");
        }
        w.see(&limit("allowed", false));
        assert_eq!(w.resume_at(Some(&bad), 1000), None);
    }

    #[test]
    fn the_message_alone_is_enough() {
        let w = Watch::default();
        for (text, want) in [
            ("You've hit your session limit · resets 3:45pm", true),
            ("You\u{2019}ve hit your weekly limit", true),
            ("You've hit your monthly spend limit", false),
            ("The tests hit your limit", false),
        ] {
            let at = w.resume_at(Some(&result(true, text)), 0);
            assert_eq!(at.is_some(), want, "{text}");
        }
    }

    #[test]
    fn recorded_runs_are_not_limited() {
        let line = include_str!("../../../tests/fixtures/claude/fix-bug.jsonl")
            .lines()
            .find(|l| l.contains("rate_limit_event"))
            .unwrap();
        let mut w = Watch::default();
        w.see(&parse_line(line).unwrap());
        assert_eq!(w.resume_at(Some(&result(true, "x")), 0), None);
    }
}
