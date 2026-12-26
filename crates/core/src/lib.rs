//! Types and logic: Crew, Goal, Run, CheckIn, budget rules and crew-chat
//! commands. No I/O, no UI.

pub mod activity;
pub mod attention;
pub mod command;
pub mod connect;
pub mod ends;
pub mod found;
pub mod library;
pub mod phone;
pub mod plan;
pub mod ports;
pub mod probe;
pub mod remote;
pub mod said;
pub mod session;
pub mod stop;
pub use session::{Project, Session, SessionKind, SessionState};

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use command::{ChatCommand, GoalTarget, parse_chat};
pub use ends::ChatEnd;
pub use plan::{LeadPlan, PlanTask, is_repair, latest_tries, lead_prompt, lead_schema, same_task};
pub use remote::{BoxCheck, BoxHost, RunMode};

pub type Id = i64;

/// A team of agents working on one repository.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crew {
    pub id: Id,
    pub name: String,
    pub repo: PathBuf,
    /// Run after merging a goal's branches, as proof (e.g. `cargo test`).
    pub test_cmd: Option<String>,
    /// Minutes between standup check-ins.
    pub checkin_minutes: u32,
    /// Worker runs at once for this crew.
    pub max_parallel: u32,
    /// Budget for a new goal when none is given.
    pub default_budget_usd: f64,
    /// `--model` for this crew's runs; `None` uses the user's default.
    pub model: Option<String>,
    pub created_at: i64,
}

macro_rules! str_enum {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $var:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$vm])* $var),+ }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$var => $s),+ }
            }
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some(Self::$var),)+ _ => None }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

str_enum!(
    /// Where a goal is in its life.
    GoalStatus {
        Planning = "planning",
        Running = "running",
        Paused = "paused",
        Merging = "merging",
        Done = "done",
        Failed = "failed",
    }
);

str_enum!(
    RunStatus {
        Queued = "queued",
        Running = "running",
        Stopped = "stopped",
        Failed = "failed",
        Succeeded = "succeeded",
    }
);

str_enum!(
    RunKind {
        /// Plans a goal into tasks; read-only, in the main checkout.
        Lead = "lead",
        /// Does one task in its own worktree.
        Worker = "worker",
    }
);

str_enum!(
    /// Which coding agent a run uses. Crews default to claude.
    #[derive(Default)]
    Agent {
        #[default]
        Claude = "claude",
        Codex = "codex",
    }
);

str_enum!(
    Author {
        You = "you",
        Lead = "lead",
        Crew = "crew",
    }
);

impl GoalStatus {
    pub fn is_open(self) -> bool {
        matches!(
            self,
            Self::Planning | Self::Running | Self::Paused | Self::Merging
        )
    }
}

impl RunStatus {
    pub fn is_live(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    /// The label the app shows next to a session (docs/MOCKUP.md).
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "working",
            Self::Stopped => "needs you",
            Self::Failed => "failed",
            Self::Succeeded => "ready",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    pub id: Id,
    pub crew_id: Id,
    pub text: String,
    pub done_when: Option<String>,
    pub budget_usd: f64,
    pub spent_usd: f64,
    pub status: GoalStatus,
    /// Summary from the lead's plan.
    pub plan_summary: Option<String>,
    /// `mellifer/goal-<n>-<slug>` once merged.
    pub branch: Option<String>,
    pub pr_url: Option<String>,
    /// Why it stopped, when failed or paused by a rule.
    pub note: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: Id,
    pub crew_id: Id,
    pub goal_id: Option<Id>,
    pub kind: RunKind,
    pub agent: Agent,
    pub title: String,
    pub prompt: String,
    pub status: RunStatus,
    pub session_id: Option<String>,
    pub worktree: Option<PathBuf>,
    pub branch: Option<String>,
    pub cost_usd: f64,
    /// Final message of the run.
    pub result_text: Option<String>,
    /// JSON array of `{tool_name, tool_input}`.
    pub denials: serde_json::Value,
    pub error: Option<String>,
    /// 1 for the first try, 2 for the retry.
    pub attempt: u32,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

impl Run {
    pub fn denial_count(&self) -> usize {
        self.denials.as_array().map_or(0, Vec::len)
    }
}

/// A message in a crew's chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckIn {
    pub id: Id,
    pub crew_id: Id,
    pub goal_id: Option<Id>,
    pub author: Author,
    pub text: String,
    pub at: i64,
}

/// Where spending stands against a budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetState {
    Ok,
    /// At or past 80%.
    Warn,
    /// At or past 100%: pause the goal.
    Exceeded,
}

pub fn budget_state(spent: f64, budget: f64) -> BudgetState {
    if budget <= 0.0 || spent >= budget {
        BudgetState::Exceeded
    } else if spent >= budget * 0.8 {
        BudgetState::Warn
    } else {
        BudgetState::Ok
    }
}

/// What to do after a worker run fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureAction {
    Retry,
    StopGoal,
}

/// A failed run is retried once; a second failure stops the goal.
pub fn on_failure(attempt: u32) -> FailureAction {
    if attempt < 2 {
        FailureAction::Retry
    } else {
        FailureAction::StopGoal
    }
}

/// `mellifer/goal-<id>-<slug>` for a goal's merged branch.
pub fn goal_branch(goal_id: Id, text: &str) -> String {
    format!("mellifer/goal-{goal_id}-{}", slug(text, 32))
}

/// `mellifer/<run>-<slug>` for a worker branch.
pub fn run_branch(run_id: Id, title: &str) -> String {
    format!("mellifer/{run_id}-{}", slug(title, 32))
}

/// Lowercase ASCII slug of at most `max` chars.
pub fn slug(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if out.len() >= max {
            break;
        }
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    // Cut at a word boundary when the text went on past `max`.
    let cut = s.chars().filter(|c| c.is_ascii_alphanumeric()).count()
        > out.chars().filter(|c| c.is_ascii_alphanumeric()).count();
    let out = match out.rfind('-') {
        Some(i) if cut && !out.ends_with('-') && i >= max / 2 => &out[..i],
        _ => out.as_str(),
    };
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "task".into()
    } else {
        out.into()
    }
}

/// Format USD the way the app shows it.
pub fn usd(v: f64) -> String {
    // Under half a cent is nothing, on either side (an empty sum is -0.0).
    if v.abs() < 0.005 {
        return "$0.00".into();
    }
    let sign = if v < 0. { "-" } else { "" };
    format!("{sign}${:.2}", v.abs())
}

/// What one turn cost. After `--resume`, claude's `total_cost_usd` covers the
/// whole session; `before` is the last total seen in it (0 for a new one).
pub fn turn_cost(total: f64, before: f64) -> f64 {
    // A smaller total can't include what came before: it is the turn's own.
    if total < before {
        total
    } else {
        total - before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dollars() {
        assert_eq!(usd(1.2), "$1.20");
        assert_eq!(usd(0.), "$0.00");
        assert_eq!(usd(-0.0), "$0.00");
        assert_eq!(usd(0.004), "$0.00");
        assert_eq!(usd(-0.004), "$0.00");
        assert_eq!(usd(0.006), "$0.01");
        assert_eq!(usd(-1.2), "-$1.20");
    }

    #[test]
    fn budgets() {
        assert_eq!(budget_state(1.0, 10.0), BudgetState::Ok);
        assert_eq!(budget_state(8.0, 10.0), BudgetState::Warn);
        assert_eq!(budget_state(10.0, 10.0), BudgetState::Exceeded);
        assert_eq!(budget_state(0.0, 0.0), BudgetState::Exceeded);
    }

    #[test]
    fn failures() {
        assert_eq!(on_failure(1), FailureAction::Retry);
        assert_eq!(on_failure(2), FailureAction::StopGoal);
    }

    #[test]
    fn enums_round_trip() {
        for s in [
            RunStatus::Queued,
            RunStatus::Running,
            RunStatus::Stopped,
            RunStatus::Failed,
            RunStatus::Succeeded,
        ] {
            assert_eq!(RunStatus::parse(s.as_str()), Some(s));
        }
        assert_eq!(GoalStatus::parse("paused"), Some(GoalStatus::Paused));
        assert_eq!(GoalStatus::parse("nope"), None);
        assert_eq!(
            serde_json::to_string(&GoalStatus::Merging).unwrap(),
            "\"merging\""
        );
        assert_eq!(RunStatus::Stopped.label(), "needs you");
    }

    #[test]
    fn branches() {
        assert_eq!(
            goal_branch(3, "Add dark mode!"),
            "mellifer/goal-3-add-dark-mode"
        );
        assert_eq!(run_branch(12, "Fix: login"), "mellifer/12-fix-login");
        assert_eq!(slug("???", 10), "task");
        assert!(slug(&"ab ".repeat(40), 32).len() <= 32);
        assert_eq!(
            slug("Add three new helpers to this package, each", 32),
            "add-three-new-helpers-to-this"
        );
        assert_eq!(slug("abcdefghij", 5), "abcde");
    }
}
