//! What the user missed: how chats and goals ended.

use mellifer_core::ends::{self, ChatEnd, How};
use mellifer_core::{GoalStatus, Id, Project};
use mellifer_protocol::{AwayView, GoalNews};
use mellifer_store::Store;

use crate::{Daemon, Result};

/// Store how the answer of chat `id` ended: `Err` says why it failed, `None`
/// that the user stopped it.
pub(crate) fn note(
    s: &Store,
    id: Id,
    project: &Project,
    how: Option<std::result::Result<(), &str>>,
) -> mellifer_store::Result<()> {
    let events: Vec<serde_json::Value> = s
        .session_events(id, s.last_end_seq(id)?, u32::MAX)?
        .iter()
        .filter_map(|e| serde_json::from_str(&e.json).ok())
        .collect();
    let told = ends::told(&events, &project.path);
    let (how, text) = match how {
        None => (How::Stopped, String::new()),
        Some(Err(e)) => (How::Failed, ends::first_line(e)),
        Some(Ok(())) => match told.question {
            Some(q) => (How::Asks, q),
            None => (How::Done, ends::first_line(&told.last)),
        },
    };
    s.add_chat_end(&ChatEnd {
        session_id: id,
        how,
        text,
        files: told.files,
        box_name: project.box_name.clone(),
        ..Default::default()
    })
}

/// What ended between two moments, without what the user did themselves.
pub(crate) fn away(d: &Daemon, since: i64, until: Option<i64>) -> Result<AwayView> {
    let until = until.unwrap_or(i64::MAX);
    d.db(|s| {
        let boxes = s.run_boxes()?;
        let mut goals = Vec::new();
        for crew in s.crews()? {
            for goal in s.goals(Some(crew.id), false)? {
                let ended = match goal.status {
                    GoalStatus::Done | GoalStatus::Failed => true,
                    GoalStatus::Paused => goal.note.as_deref() != Some("paused by you"),
                    _ => false,
                };
                if !ended || goal.updated_at < since || goal.updated_at > until {
                    continue;
                }
                let runs = s.runs_for_goal(goal.id)?;
                let runs = runs
                    .iter()
                    .filter(|r| r.finished_at.is_some_and(|t| t >= since && t <= until));
                let mut on: Vec<String> = Vec::new();
                let mut cost_usd = 0.0;
                for r in runs {
                    cost_usd += r.cost_usd;
                    if let Some(b) = boxes.get(&r.id).filter(|b| !on.contains(b)) {
                        on.push(b.clone());
                    }
                }
                goals.push(GoalNews {
                    crew: crew.name.clone(),
                    goal,
                    cost_usd,
                    boxes: on,
                });
            }
        }
        Ok(AwayView {
            chats: s.chat_ends(since, until)?,
            goals,
        })
    })
}
