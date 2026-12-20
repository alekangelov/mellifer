//! The crew lead's plan: a JSON schema for `claude --json-schema`, the
//! prompts, and validation of what comes back.

use serde::{Deserialize, Serialize};

use crate::{Agent, Goal};

pub const MAX_TASKS: usize = 5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanTask {
    /// Short imperative title, used for the branch name.
    pub title: String,
    /// Full instructions for the worker.
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Agent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeadPlan {
    /// One or two sentences on the approach.
    pub summary: String,
    /// The check-in message to post in the crew chat.
    pub check_in: String,
    pub tasks: Vec<PlanTask>,
}

/// JSON schema the lead's `structured_output` must follow.
pub fn lead_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["summary", "check_in", "tasks"],
        "properties": {
            "summary": {"type": "string", "description": "One or two sentences on the approach."},
            "check_in": {"type": "string", "description": "Short message to the human: the plan in plain words."},
            "tasks": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_TASKS,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["title", "prompt"],
                    "properties": {
                        "title": {"type": "string", "description": "Short imperative title, under 60 characters."},
                        "prompt": {"type": "string", "description": "Complete, self-contained instructions for one worker."},
                        "agent": {"type": "string", "enum": ["claude", "codex"]}
                    }
                }
            }
        }
    })
}

pub const LEAD_SYSTEM_PROMPT: &str = "You are the lead of a crew of coding agents. \
You do not edit code. Read the repository, then split the goal into 1 to 5 independent tasks \
that workers can do in parallel, each in its own git worktree branched from the current HEAD. \
Tasks must not depend on each other's changes and should touch different files where possible. \
Each task prompt must be self-contained: the worker sees only that prompt and the repository. \
Tell each worker how to check its own work (which tests to run). \
Prefer fewer, larger tasks over many small ones; one task is fine for a small goal.";

/// The prompt for the lead run.
pub fn lead_prompt(goal: &Goal, test_cmd: Option<&str>) -> String {
    let mut p = format!("Goal #{}: {}\n", goal.id, goal.text);
    if let Some(d) = &goal.done_when {
        p.push_str(&format!("Done when: {d}\n"));
    }
    if let Some(t) = test_cmd {
        p.push_str(&format!("The crew proves its work with: {t}\n"));
    }
    p.push_str("\nPlan the work. Answer only with the structured plan.");
    p
}

pub const WORKER_SYSTEM_PROMPT: &str = "You are a worker in a crew of coding agents, \
running unattended in your own git worktree. Nobody will answer questions: make reasonable \
choices and note them in your final message. Stay inside this worktree. When the task is done \
and checked, commit all your changes on the current branch with git (do not push, do not \
switch branches). End with a short summary of what you changed and how you checked it.";

/// The prompt for one worker.
pub fn worker_prompt(goal: &Goal, task: &PlanTask) -> String {
    let mut p = format!("{}\n\n{}\n", task.title, task.prompt);
    p.push_str(&format!(
        "\n(This task is part of goal #{}: {}",
        goal.id, goal.text
    ));
    if let Some(d) = &goal.done_when {
        p.push_str(&format!("; done when: {d}"));
    }
    p.push(')');
    p
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum PlanError {
    #[error("the lead returned no structured plan")]
    Missing,
    #[error("the lead's plan doesn't match the schema: {0}")]
    Shape(String),
    #[error("the plan has no tasks")]
    Empty,
}

impl LeadPlan {
    /// Read and tidy the lead's `structured_output`. More than five tasks are cut to five.
    pub fn from_output(v: Option<&serde_json::Value>) -> Result<LeadPlan, PlanError> {
        let v = v.ok_or(PlanError::Missing)?;
        let mut plan: LeadPlan =
            serde_json::from_value(v.clone()).map_err(|e| PlanError::Shape(e.to_string()))?;
        plan.tasks
            .retain(|t| !t.title.trim().is_empty() && !t.prompt.trim().is_empty());
        plan.tasks.truncate(MAX_TASKS);
        if plan.tasks.is_empty() {
            return Err(PlanError::Empty);
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GoalStatus;

    fn goal() -> Goal {
        Goal {
            id: 7,
            crew_id: 1,
            text: "Add a dark mode".into(),
            done_when: Some("toggle persists".into()),
            budget_usd: 10.0,
            spent_usd: 0.0,
            status: GoalStatus::Planning,
            plan_summary: None,
            branch: None,
            pr_url: None,
            note: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn plan_from_output() {
        let v = serde_json::json!({
            "summary": "s", "check_in": "c",
            "tasks": [
                {"title": "a", "prompt": "do a"},
                {"title": "", "prompt": "skip"},
                {"title": "b", "prompt": "do b", "agent": "codex"}
            ]
        });
        let p = LeadPlan::from_output(Some(&v)).unwrap();
        assert_eq!(p.tasks.len(), 2);
        assert_eq!(p.tasks[1].agent, Some(Agent::Codex));
        assert_eq!(LeadPlan::from_output(None), Err(PlanError::Missing));
        assert!(matches!(
            LeadPlan::from_output(Some(&serde_json::json!({"summary": 1}))),
            Err(PlanError::Shape(_))
        ));
        let empty = serde_json::json!({"summary": "s", "check_in": "c", "tasks": []});
        assert_eq!(LeadPlan::from_output(Some(&empty)), Err(PlanError::Empty));
    }

    #[test]
    fn prompts() {
        let g = goal();
        let lp = lead_prompt(&g, Some("cargo test"));
        assert!(lp.contains("Goal #7: Add a dark mode"));
        assert!(lp.contains("Done when: toggle persists"));
        assert!(lp.contains("cargo test"));
        let t = PlanTask {
            title: "Theme".into(),
            prompt: "Add tokens".into(),
            agent: None,
        };
        let wp = worker_prompt(&g, &t);
        assert!(wp.starts_with("Theme\n\nAdd tokens"));
        assert!(wp.contains("goal #7"));
        assert_eq!(lead_schema()["properties"]["tasks"]["maxItems"], 5);
    }
}
