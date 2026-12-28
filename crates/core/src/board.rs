//! The board: every chat and goal as one card in one of four lanes.
//!
//! Nobody moves a card. What needs the user, and what is ready to look at, is
//! what [`crate::attention`] says, so the board, the inbox and the phone agree.

use std::collections::HashMap;

use crate::attention::{Group, Item, Kind, clean_line};
use crate::{
    Agent, Author, ChatEnd, CheckIn, Goal, GoalStatus, Id, Project, Run, RunKind, RunStatus,
    Session, SessionState, latest_tries,
};

/// Left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lane {
    /// Stands still until the user acts.
    Needs,
    Working,
    /// Finished, and nobody has looked at it.
    Review,
    Done,
}

impl Lane {
    pub const ALL: [Lane; 4] = [Lane::Needs, Lane::Working, Lane::Review, Lane::Done];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Of {
    Goal(Id),
    Chat(Id),
}

/// What the crew's test command said about a finished goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proof {
    Passed,
    Failed,
    /// There is a command, but it wasn't run.
    NotRun,
    NoCommand,
}

impl Proof {
    /// From the lead's report on a goal (`daemon/src/merge.rs` writes it).
    /// `None` when it doesn't say.
    fn read(report: &str) -> Option<Self> {
        const SAYS: [(&str, Proof); 4] = [
            ("Tests passed.", Proof::Passed),
            ("Tests FAILED", Proof::Failed),
            ("NOT proved", Proof::NotRun),
            ("No test command set", Proof::NoCommand),
        ];
        report
            .lines()
            .find_map(|l| SAYS.iter().find(|(s, _)| l.starts_with(s)))
            .map(|(_, p)| *p)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub of: Of,
    pub lane: Lane,
    /// The crew, or the project of a chat.
    pub place: String,
    /// The box a chat works on. A goal can use several, so it has none here.
    pub box_name: Option<String>,
    pub title: String,
    /// Why it is where it is, in one line. Empty when nothing is known.
    pub line: String,
    /// It ended with an error.
    pub failed: bool,
    pub agent: Option<Agent>,
    /// When it came to be like this, in Unix seconds.
    pub at: i64,
    pub cost_usd: f64,
    /// Files its last answer changed.
    pub files: usize,
    /// Tasks done and all of them, of a goal that is planned.
    pub tasks: Option<(usize, usize)>,
    pub proof: Option<Proof>,
    /// What the inbox says about it.
    pub item: Option<Item>,
}

/// What the board is made of.
#[derive(Default)]
pub struct Sources<'a> {
    /// The inbox.
    pub items: &'a [Item],
    /// Goals with their runs and the name of their crew.
    pub goals: Vec<(&'a str, &'a Goal, &'a [Run])>,
    pub chats: Vec<(&'a Project, &'a Session)>,
    /// How chats ended that nobody has looked at since.
    pub ends: &'a [ChatEnd],
    pub reports: &'a [CheckIn],
    /// Chats at rest that go on by themselves, as after a usage limit.
    pub busy: Vec<Id>,
}

/// The cards of all lanes: what waits longest first, elsewhere the newest.
/// What is done and older than `since` is left out.
pub fn board(from: &Sources, since: i64) -> Vec<Card> {
    let items = from.items.iter();
    let by_goal: HashMap<Id, &Item> = items
        .clone()
        .filter(|i| i.chat_id.is_none())
        .map(|i| (i.goal_id, i))
        .collect();
    let by_chat: HashMap<Id, &Item> = items.filter_map(|i| Some((i.chat_id?, i))).collect();
    let ends: HashMap<Id, &ChatEnd> = from.ends.iter().map(|e| (e.session_id, e)).collect();

    let goals = from.goals.iter().map(|(crew, g, runs)| {
        let item = by_goal.get(&g.id).copied();
        goal(crew, g, runs, item, from.reports)
    });
    let chats = from.chats.iter().filter_map(|(p, s)| {
        let item = by_chat.get(&s.id).copied();
        let end = ends.get(&s.id).copied();
        chat(p, s, item, end, from.busy.contains(&s.id))
    });
    let mut cards: Vec<Card> = goals
        .chain(chats)
        .filter(|c| c.lane != Lane::Done || c.at >= since)
        .collect();
    cards.sort_by_key(|c| {
        let at = if c.lane == Lane::Needs { c.at } else { -c.at };
        (c.lane, at, c.of)
    });
    cards
}

fn lane(item: Option<&Item>, at_work: bool) -> Lane {
    match item.map(|i| i.kind.group()) {
        Some(Group::Blocked) => Lane::Needs,
        Some(Group::Review) => Lane::Review,
        // The rest is worth knowing, but nothing waits on it.
        _ if at_work => Lane::Working,
        _ => Lane::Done,
    }
}

fn goal(crew: &str, g: &Goal, runs: &[Run], item: Option<&Item>, reports: &[CheckIn]) -> Card {
    let mut workers = latest_tries(runs);
    workers.retain(|r| r.kind == RunKind::Worker);
    let count = |s| workers.iter().filter(|r| r.status == s).count();
    let line = match (item, g.status) {
        (Some(i), _) => i.reason.clone(),
        (None, GoalStatus::Planning) => "planning".into(),
        (None, GoalStatus::Merging) => "merging and testing".into(),
        (None, GoalStatus::Running) => match count(RunStatus::Running) {
            0 => "waiting to start".into(),
            1 => "1 agent at work".into(),
            n => format!("{n} agents at work"),
        },
        _ => g.note.as_deref().map(clean_line).unwrap_or_default(),
    };
    Card {
        of: Of::Goal(g.id),
        lane: lane(item, g.status.is_open()),
        place: clean_line(crew),
        box_name: None,
        title: clean_line(&g.text),
        line,
        failed: g.status == GoalStatus::Failed,
        agent: None,
        at: g.updated_at,
        cost_usd: g.spent_usd,
        files: 0,
        tasks: (!workers.is_empty()).then(|| (count(RunStatus::Succeeded), workers.len())),
        proof: if g.status == GoalStatus::Done {
            proof(g, reports)
        } else {
            None
        },
        item: item.cloned(),
    }
}

/// What the newest report on `g` that speaks of tests says.
fn proof(g: &Goal, reports: &[CheckIn]) -> Option<Proof> {
    reports
        .iter()
        .filter(|c| c.goal_id == Some(g.id) && c.author == Author::Lead)
        .filter_map(|c| Some((c.id, Proof::read(&c.text)?)))
        .max_by_key(|(id, _)| *id)
        .map(|(_, p)| p)
}

/// `None` for a chat in which nothing was said yet.
fn chat(
    p: &Project,
    s: &Session,
    item: Option<&Item>,
    end: Option<&ChatEnd>,
    busy: bool,
) -> Option<Card> {
    if !s.kind.is_chat() {
        return None;
    }
    let at_work = busy || s.state == SessionState::Working;
    let failed = s.state == SessionState::Failed && !at_work;
    if item.is_none() && !at_work && !failed && s.agent_session.is_none() {
        return None;
    }
    let line = match (item, &s.error) {
        (Some(i), _) => i.reason.clone(),
        (None, Some(e)) if failed => format!("failed: {}", clean_line(e)),
        (None, None) if failed => "failed".into(),
        _ => String::new(),
    };
    // What it did last is news only while nobody has looked at it.
    let end = end.filter(|_| item.is_some());
    Some(Card {
        of: Of::Chat(s.id),
        lane: lane(item, at_work),
        place: clean_line(&p.name),
        box_name: p.box_name.as_deref().map(clean_line),
        title: clean_line(&s.title),
        line,
        failed: item.map_or(failed, |i| i.kind == Kind::ChatFailed),
        agent: s.kind.agent(),
        at: end.map_or(s.updated_at, |e| e.at),
        cost_usd: s.cost_usd,
        files: end.map_or(0, |e| e.files.len()),
        tasks: None,
        proof: None,
        item: item.cloned(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::attention::{DEFAULT_DAYS, attention, with_chats};

    const NOW: i64 = 10_000_000;

    fn a_goal(id: Id, status: &str) -> Goal {
        serde_json::from_value(json!({
            "id": id, "crew_id": 1, "text": format!("goal {id}"), "done_when": null,
            "budget_usd": 5.0, "spent_usd": 1.0, "status": status, "plan_summary": null,
            "branch": null, "pr_url": null, "note": null,
            "created_at": NOW - 1000, "updated_at": NOW - 100,
        }))
        .unwrap()
    }

    fn run(id: Id, goal: Id, title: &str, status: RunStatus) -> Run {
        serde_json::from_value(json!({
            "id": id, "crew_id": 1, "goal_id": goal, "kind": RunKind::Worker, "agent": "claude",
            "title": title, "prompt": "", "status": status, "session_id": null, "worktree": null,
            "branch": null, "cost_usd": 0.0, "result_text": null, "denials": [], "error": null,
            "attempt": 1, "created_at": NOW - 500, "started_at": null, "finished_at": null,
        }))
        .unwrap()
    }

    fn a_chat(id: Id, state: &str) -> Session {
        serde_json::from_value(json!({
            "id": id, "project_id": 1, "kind": "claude", "title": format!("chat {id}"),
            "state": state, "agent_session": "x", "created_at": NOW - 900,
            "updated_at": NOW - 10 * id,
        }))
        .unwrap()
    }

    fn end(chat: Id, how: &str) -> ChatEnd {
        serde_json::from_value(json!({
            "id": chat, "session_id": chat, "at": NOW - 50, "how": how, "text": "words",
            "files": ["a.rs", "b.rs"],
        }))
        .unwrap()
    }

    fn report(id: Id, goal: Id, text: &str) -> CheckIn {
        CheckIn {
            id,
            crew_id: 1,
            goal_id: Some(goal),
            author: Author::Lead,
            text: text.into(),
            at: NOW,
        }
    }

    #[derive(Default)]
    struct World {
        goals: Vec<(Goal, Vec<Run>)>,
        chats: Vec<Session>,
        ends: Vec<ChatEnd>,
        reports: Vec<CheckIn>,
        busy: Vec<Id>,
    }

    impl World {
        fn board(&self) -> (Vec<Item>, Vec<Card>) {
            let p: Project =
                serde_json::from_value(json!({"id": 1, "name": "web", "path": "/w"})).unwrap();
            let items = attention(
                self.goals.iter().map(|g| &g.0),
                self.goals.iter().flat_map(|g| &g.1),
                &BTreeMap::from([(1, "api".to_string())]),
                NOW,
                DEFAULT_DAYS,
            );
            let find = |id| Some((&p, self.chats.iter().find(|s| s.id == id)?));
            let items = with_chats(items, &self.ends, find, NOW);
            let from = Sources {
                items: &items,
                goals: self
                    .goals
                    .iter()
                    .map(|(g, r)| ("api", g, r.as_slice()))
                    .collect(),
                chats: self.chats.iter().map(|s| (&p, s)).collect(),
                ends: &self.ends,
                reports: &self.reports,
                busy: self.busy.clone(),
            };
            let cards = board(&from, NOW - 1000);
            (items, cards)
        }
    }

    fn find(cards: &[Card], of: Of) -> &Card {
        cards.iter().find(|c| c.of == of).unwrap()
    }

    #[test]
    fn goals_stand_in_the_lane_of_their_state() {
        let mut pr = a_goal(5, "done");
        pr.pr_url = Some("https://github.com/a/b/pull/9".into());
        let two = vec![
            run(1, 2, "a", RunStatus::Succeeded),
            run(2, 2, "b", RunStatus::Running),
        ];
        let w = World {
            goals: vec![
                (a_goal(1, "failed"), vec![]),
                (a_goal(2, "running"), two),
                (
                    a_goal(3, "running"),
                    vec![run(3, 3, "a", RunStatus::Stopped)],
                ),
                (a_goal(4, "merging"), vec![]),
                (pr, vec![]),
                (a_goal(6, "done"), vec![]),
            ],
            ..World::default()
        };
        let cards = w.board().1;
        assert_eq!(
            [1, 2, 3, 4, 5, 6].map(|id| find(&cards, Of::Goal(id)).lane),
            [
                Lane::Needs,
                Lane::Working,
                Lane::Needs,
                Lane::Working,
                Lane::Review,
                Lane::Done
            ]
        );
        let two = find(&cards, Of::Goal(2));
        assert_eq!(two.tasks, Some((1, 2)));
        assert_eq!(two.line, "1 agent at work");
    }

    #[test]
    fn a_worker_that_is_done_does_not_finish_its_goal() {
        let done = vec![run(1, 1, "a", RunStatus::Succeeded)];
        let w = World {
            goals: vec![(a_goal(1, "running"), done)],
            ..World::default()
        };
        let cards = w.board().1;
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].lane, Lane::Working);
    }

    #[test]
    fn chats_stand_in_the_lane_of_their_state() {
        let mut empty = a_chat(6, "idle");
        empty.agent_session = None;
        let mut term = a_chat(7, "idle");
        term.kind = crate::SessionKind::Terminal;
        let mut seen_fault = a_chat(8, "failed");
        seen_fault.error = Some("no network".into());
        let w = World {
            chats: vec![
                a_chat(1, "working"),
                a_chat(2, "idle"),
                a_chat(3, "failed"),
                a_chat(4, "idle"),
                a_chat(5, "idle"),
                empty,
                term,
                seen_fault,
                a_chat(9, "idle"),
            ],
            ends: vec![end(2, "asks"), end(3, "failed"), end(4, "done")],
            // It goes on by itself, after a limit.
            busy: vec![9],
            ..World::default()
        };
        let cards = w.board().1;
        let card = |id| find(&cards, Of::Chat(id));
        assert_eq!(
            [1, 2, 3, 4, 5, 8, 9].map(|id| card(id).lane),
            [
                Lane::Working,
                Lane::Needs,
                Lane::Needs,
                Lane::Review,
                Lane::Done,
                Lane::Done,
                Lane::Working
            ]
        );
        // Nothing was said in one, and a terminal has no work to follow.
        assert_eq!(cards.len(), 7);
        assert_eq!((card(4).files, card(4).line.as_str()), (2, "words"));
        assert_eq!(card(8).line, "failed: no network");
        assert!(card(8).failed && !card(5).failed);
    }

    #[test]
    fn it_agrees_with_the_inbox() {
        let w = World {
            goals: vec![(a_goal(1, "failed"), vec![]), (a_goal(2, "paused"), vec![])],
            chats: vec![a_chat(1, "idle"), a_chat(2, "idle"), a_chat(3, "working")],
            ends: vec![end(1, "asks"), end(2, "done")],
            ..World::default()
        };
        let (items, cards) = w.board();
        for (group, lane, n) in [
            (Group::Blocked, Lane::Needs, 3),
            (Group::Review, Lane::Review, 1),
        ] {
            assert_eq!(items.iter().filter(|i| i.kind.group() == group).count(), n);
            assert_eq!(cards.iter().filter(|c| c.lane == lane).count(), n);
        }
    }

    #[test]
    fn only_what_is_done_gets_too_old() {
        let old = |id, status| {
            let mut g = a_goal(id, status);
            g.updated_at = NOW - 5000;
            (g, vec![])
        };
        let w = World {
            goals: vec![old(1, "done"), old(2, "failed")],
            ..World::default()
        };
        let cards = w.board().1;
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].of, Of::Goal(2));
    }

    #[test]
    fn who_waits_longest_is_first_and_elsewhere_the_newest() {
        let mut long = a_goal(2, "failed");
        long.updated_at = NOW - 400;
        let w = World {
            goals: vec![(a_goal(1, "failed"), vec![]), (long, vec![])],
            chats: vec![a_chat(3, "working"), a_chat(1, "working")],
            ..World::default()
        };
        let order: Vec<Of> = w.board().1.iter().map(|c| c.of).collect();
        assert_eq!(order, [Of::Goal(2), Of::Goal(1), Of::Chat(1), Of::Chat(3)]);
    }

    #[test]
    fn proof_is_what_the_last_report_says() {
        let proof = |status: &str, reports: Vec<CheckIn>| {
            let w = World {
                goals: vec![(a_goal(1, status), vec![])],
                reports,
                ..World::default()
            };
            w.board().1[0].proof
        };
        let ok = "Goal #1 is ready for review: x\nTests passed.\nTotal cost $1.00.";
        let bad = "Ready.\nTests FAILED: the PR is a draft.";
        for (text, want) in [
            (ok, Some(Proof::Passed)),
            (bad, Some(Proof::Failed)),
            ("Ready.\nNOT proved: no sandbox.", Some(Proof::NotRun)),
            (
                "Ready.\nNo test command set, so no proof was run.",
                Some(Proof::NoCommand),
            ),
            ("I think the Tests passed.", None),
        ] {
            assert_eq!(proof("done", vec![report(1, 1, text)]), want, "{text}");
        }
        // Of another goal, of the user, and of a goal that is built again.
        assert_eq!(proof("done", vec![report(1, 2, ok)]), None);
        let mut said = report(1, 1, ok);
        said.author = Author::You;
        assert_eq!(proof("done", vec![said]), None);
        assert_eq!(proof("running", vec![report(1, 1, ok)]), None);
        // The newest one counts, in any order.
        let two = vec![report(2, 1, ok), report(1, 1, bad)];
        assert_eq!(proof("done", two), Some(Proof::Passed));
    }
}
