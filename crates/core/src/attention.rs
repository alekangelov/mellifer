//! What needs the user: one ordered list built from goals and their runs, and
//! from chats whose answer nobody has looked at.
//!
//! Pure logic for any client. The text in an [`Item`] is already cleaned
//! ([`clean_line`]); how a [`NextStep`] is offered (a command, a button) is up
//! to the client.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use crate::asks::Question;
use crate::asks::START_NOTE;
use crate::ends::{ChatEnd, How};
use crate::{
    BudgetState, Goal, GoalStatus, Id, Project, Run, RunKind, RunStatus, Session, budget_state, usd,
};

/// How long a finished goal stays on the list, unless the client says otherwise.
pub const DEFAULT_DAYS: u32 = 7;

/// The note the daemon leaves on a goal it paused for its budget.
const BUDGET_NOTE: &str = "budget reached";

/// Longest text kept from a goal, note or title, in characters.
const MAX_TEXT: usize = 160;
const MAX_URL: usize = 300;

/// Groups, in the order they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    /// Work that stands still until the user acts.
    Blocked,
    /// Finished work to look at.
    Review,
    /// Worth knowing; nothing waits on it.
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    GoalFailed,
    BudgetReached,
    GoalPaused,
    RunStopped,
    /// A finished goal with a PR. Whether it is a draft, or merged already,
    /// is not known here.
    PrReady,
    /// A finished goal with a branch and no PR to link to.
    BranchReady,
    /// Successful work that was refused some permissions.
    Denials,
    /// A chat that ended with a question.
    ChatAsks,
    ChatFailed,
    ChatDone,
}

impl Kind {
    pub fn group(self) -> Group {
        match self {
            Self::GoalFailed
            | Self::BudgetReached
            | Self::GoalPaused
            | Self::RunStopped
            | Self::ChatAsks
            | Self::ChatFailed => Group::Blocked,
            Self::PrReady | Self::BranchReady | Self::ChatDone => Group::Review,
            Self::Denials => Group::Info,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::GoalFailed => "goal_failed",
            Self::BudgetReached => "budget_reached",
            Self::GoalPaused => "goal_paused",
            Self::RunStopped => "run_stopped",
            Self::PrReady => "pr_ready",
            Self::BranchReady => "branch_ready",
            Self::Denials => "permission_denials",
            Self::ChatAsks => "chat_asks",
            Self::ChatFailed => "chat_failed",
            Self::ChatDone => "chat_done",
        }
    }
}

/// The one thing to do about an item.
#[derive(Debug, Clone, PartialEq)]
pub enum NextStep {
    Resume {
        goal_id: Id,
    },
    /// Read what the project's files would start, and say yes or no. Nothing
    /// that says yes by itself.
    AllowStart {
        goal_id: Id,
    },
    /// Raise the goal's budget. `usd` is a suggestion with room to continue.
    RaiseBudget {
        goal_id: Id,
        usd: f64,
    },
    /// A URL that passed [`plain_https_url`].
    OpenPr {
        url: String,
    },
    ReviewBranch {
        branch: String,
    },
    ReadLogs {
        run_id: Id,
    },
    ReadChat {
        chat_id: Id,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: Kind,
    /// The crew, or the project of a chat.
    pub place: String,
    pub crew_id: Option<Id>,
    /// 0 for a chat.
    pub goal_id: Id,
    pub chat_id: Option<Id>,
    /// The goal's text or the chat's name, one line.
    pub title: String,
    /// Why it is listed, one line.
    pub reason: String,
    /// Seconds since it came to need the user.
    pub age_secs: i64,
    pub next: NextStep,
}

/// Everything that needs the user, each goal at most once under its most
/// important reason: blocked work, then reviews, then information, oldest
/// first within each.
///
/// Goals finished more than `days` ago are left out. Failed and open goals are
/// listed whatever their age. Times are Unix seconds.
pub fn attention<'a>(
    goals: impl IntoIterator<Item = &'a Goal>,
    runs: impl IntoIterator<Item = &'a Run>,
    crews: &BTreeMap<Id, String>,
    now: i64,
    days: u32,
) -> Vec<Item> {
    let mut by_goal: HashMap<Id, Vec<&Run>> = HashMap::new();
    for r in runs {
        if let Some(g) = r.goal_id {
            by_goal.entry(g).or_default().push(r);
        }
    }
    let oldest_done = now.saturating_sub(i64::from(days) * 86_400);
    let mut items: Vec<Item> = goals
        .into_iter()
        .filter(|g| g.status != GoalStatus::Done || g.updated_at >= oldest_done)
        .filter_map(|g| {
            let runs = current_runs(by_goal.get(&g.id).map_or(&[], Vec::as_slice));
            let (kind, reason, since, next) = most_important(g, &runs)?;
            Some(Item {
                kind,
                crew_id: Some(g.crew_id),
                place: crews
                    .get(&g.crew_id)
                    .map_or_else(|| format!("crew {}", g.crew_id), |n| clean_line(n)),
                goal_id: g.id,
                chat_id: None,
                title: clean_line(&g.text),
                reason,
                age_secs: now.saturating_sub(since).max(0),
                next,
            })
        })
        .collect();
    sort(&mut items);
    items
}

fn sort(items: &mut [Item]) {
    items.sort_by_key(|i| (i.kind.group(), Reverse(i.age_secs), i.goal_id, i.chat_id));
}

/// [`attention`]'s `items` with the chats that ended unseen among them.
pub fn with_chats<'a>(
    mut items: Vec<Item>,
    unread: &[ChatEnd],
    chats: impl Fn(Id) -> Option<(&'a Project, &'a Session)>,
    now: i64,
) -> Vec<Item> {
    items.extend(unread.iter().filter_map(|e| {
        let (project, chat) = chats(e.session_id)?;
        let text = clean_line(&e.text);
        let (kind, reason) = match e.how {
            How::Stopped => return None,
            How::Asks => (Kind::ChatAsks, text),
            How::Failed if text.is_empty() => {
                (Kind::ChatFailed, "failed: no reason was recorded".into())
            }
            How::Failed => (Kind::ChatFailed, format!("failed: {text}")),
            How::Done => (Kind::ChatDone, text),
        };
        Some(Item {
            kind,
            place: chat_place(project),
            crew_id: None,
            goal_id: 0,
            chat_id: Some(chat.id),
            title: clean_line(&chat.title),
            reason,
            age_secs: now.saturating_sub(e.at).max(0),
            next: NextStep::ReadChat { chat_id: chat.id },
        })
    }));
    sort(&mut items);
    items
}

/// `items` with the chats whose agent waits for a yes or no.
pub fn with_questions<'a>(
    mut items: Vec<Item>,
    questions: &[Question],
    chats: impl Fn(Id) -> Option<(&'a Project, &'a Session)>,
    now: i64,
) -> Vec<Item> {
    for q in questions {
        let Some((project, chat)) = chats(q.session) else {
            continue;
        };
        // Its first one stands for all of them.
        let there = |i: &Item| i.chat_id == Some(chat.id);
        if items.iter().any(|i| there(i) && i.kind == Kind::ChatAsks) {
            continue;
        }
        items.retain(|i| !there(i));
        items.push(Item {
            kind: Kind::ChatAsks,
            place: chat_place(project),
            crew_id: None,
            goal_id: 0,
            chat_id: Some(chat.id),
            title: clean_line(&chat.title),
            reason: clean_line(&q.words()),
            age_secs: now.saturating_sub(q.at).max(0),
            next: NextStep::ReadChat { chat_id: chat.id },
        });
    }
    sort(&mut items);
    items
}

fn chat_place(project: &Project) -> String {
    clean_line(&match &project.box_name {
        Some(b) => format!("{} on {b}", project.name),
        None => project.name.clone(),
    })
}

type Found = (Kind, String, i64, NextStep);

fn most_important(g: &Goal, runs: &[&Run]) -> Option<Found> {
    let resume = NextStep::Resume { goal_id: g.id };
    let note = g.note.as_deref().map(clean_line).filter(|n| !n.is_empty());
    let at = g.updated_at;
    match g.status {
        GoalStatus::Failed => {
            let why = note.unwrap_or_else(|| "no reason was recorded".into());
            Some((Kind::GoalFailed, format!("failed: {why}"), at, resume))
        }
        GoalStatus::Paused
            if note.as_deref() == Some(BUDGET_NOTE)
                && budget_state(g.spent_usd, g.budget_usd) == BudgetState::Exceeded =>
        {
            Some((
                Kind::BudgetReached,
                format!(
                    "budget reached: {} spent of {}",
                    usd(g.spent_usd),
                    usd(g.budget_usd)
                ),
                at,
                NextStep::RaiseBudget {
                    goal_id: g.id,
                    usd: raised_budget(g.spent_usd, g.budget_usd),
                },
            ))
        }
        GoalStatus::Paused => {
            let next = match g.note.as_deref() == Some(START_NOTE) {
                true => NextStep::AllowStart { goal_id: g.id },
                false => resume,
            };
            let why = note.unwrap_or_else(|| "paused".into());
            Some((Kind::GoalPaused, why, at, next))
        }
        GoalStatus::Planning | GoalStatus::Running => stopped(runs)
            .map(|(why, since)| (Kind::RunStopped, why, since, resume))
            .or_else(|| denials(runs)),
        GoalStatus::Merging => denials(runs),
        GoalStatus::Done => finished(g, note).or_else(|| denials(runs)),
    }
}

fn finished(g: &Goal, note: Option<String>) -> Option<Found> {
    let pr = g.pr_url.as_deref();
    if let Some(url) = pr.and_then(plain_https_url) {
        return Some((
            Kind::PrReady,
            format!("PR ready for review: {url}"),
            g.updated_at,
            NextStep::OpenPr { url: url.into() },
        ));
    }
    let branch = g
        .branch
        .as_deref()
        .map(clean_line)
        .filter(|b| !b.is_empty())?;
    let why = if pr.is_some() {
        "PR link hidden, it is not a plain https URL".into()
    } else {
        format!(
            "no PR: {}",
            note.unwrap_or_else(|| "no reason was recorded".into())
        )
    };
    Some((
        Kind::BranchReady,
        format!("branch {branch} is ready, {why}"),
        g.updated_at,
        NextStep::ReviewBranch { branch },
    ))
}

/// The run that has been stopped longest, and since when.
fn stopped(runs: &[&Run]) -> Option<(String, i64)> {
    let all: Vec<_> = runs
        .iter()
        .filter(|r| r.status == RunStatus::Stopped)
        .collect();
    let r = all.iter().min_by_key(|r| (ended(r), r.id))?;
    let more = match all.len() - 1 {
        0 => String::new(),
        n => format!(" (and {n} more)"),
    };
    Some((
        format!("run {} stopped: {}{more}", r.id, clean_line(&r.title)),
        ended(r),
    ))
}

/// The successful run with the most permission denials.
fn denials(runs: &[&Run]) -> Option<Found> {
    let r = runs
        .iter()
        .filter(|r| r.status == RunStatus::Succeeded && r.denial_count() > 0)
        .max_by_key(|r| (r.denial_count(), Reverse(r.id)))?;
    let n = r.denial_count();
    Some((
        Kind::Denials,
        format!(
            "run {} succeeded with {n} permission denial{}: {}",
            r.id,
            if n == 1 { "" } else { "s" },
            clean_line(&r.title)
        ),
        ended(r),
        NextStep::ReadLogs { run_id: r.id },
    ))
}

fn ended(r: &Run) -> i64 {
    r.finished_at.or(r.started_at).unwrap_or(r.created_at)
}

/// The newest run of each task. Retries share the kind and title of the run
/// they replace, so an earlier failure disappears here.
fn current_runs<'a>(runs: &[&'a Run]) -> Vec<&'a Run> {
    let mut newest: BTreeMap<(bool, &str), &Run> = BTreeMap::new();
    for &r in runs {
        let e = newest
            .entry((r.kind == RunKind::Lead, r.title.as_str()))
            .or_insert(r);
        if r.id > e.id {
            *e = r;
        }
    }
    newest.into_values().collect()
}

/// Half as much again as was spent or allowed, in whole dollars: always more
/// than was spent.
fn raised_budget(spent: f64, budget: f64) -> f64 {
    let base = spent.max(budget).max(0.0);
    (base * 1.5).ceil().max(1.0)
}

/// `s` if it is a plain `https://host[:port]/path` URL. Refuses anything that
/// could mislead a reader or a shell: user info, queries, quotes, spaces,
/// escapes and non-ASCII characters.
pub fn plain_https_url(s: &str) -> Option<&str> {
    let rest = s.strip_prefix("https://")?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    let ok = s.len() <= MAX_URL
        && host.starts_with(|c: char| c.is_ascii_alphanumeric())
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        && port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0))
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._~/%#=+".contains(c));
    ok.then_some(s)
}

/// `s` as one safe line of at most 160 characters: terminal escapes, control
/// characters and invisible direction marks removed, whitespace collapsed.
pub fn clean_line(s: &str) -> String {
    let plain: String = strip_escapes(s)
        .chars()
        // Newlines and tabs are control characters too; they become spaces.
        .filter(|c| c.is_whitespace() || !(c.is_control() || is_invisible(*c)))
        .collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_TEXT {
        return line;
    }
    let cut: String = line.chars().take(MAX_TEXT - 1).collect();
    format!("{}…", cut.trim_end())
}

/// Zero-width and text-direction characters that can disguise a line.
pub(crate) fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
}

/// Remove ANSI escape sequences whole, so their parameters don't stay behind
/// as text.
pub(crate) fn strip_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s.chars().peekable();
    while let Some(c) = rest.next() {
        // The byte after ESC, or its one-character (C1) form.
        let intro = match c {
            '\u{1b}' => rest.next_if(|c| "[]PX^_".contains(*c)),
            '\u{9b}' => Some('['),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => Some(']'),
            _ => {
                out.push(c);
                continue;
            }
        };
        match intro {
            // CSI: parameters, then a final byte.
            Some('[') => {
                while rest.next_if(|c| matches!(c, ' '..='?')).is_some() {}
                rest.next_if(|c| matches!(c, '@'..='~'));
            }
            // A string (window title, link, ...) up to BEL or ST. Without an
            // end, only the introducer goes, so no text is lost.
            Some(_) => {
                let mut ahead = rest.clone();
                while let Some(c) = ahead.next() {
                    let st = c == '\u{1b}' && ahead.next_if_eq(&'\\').is_some();
                    if st || matches!(c, '\u{7}' | '\u{9c}') {
                        rest = ahead;
                        break;
                    }
                }
            }
            // Short escapes such as ESC c and ESC ( B.
            None => {
                while rest.next_if(|c| matches!(c, ' '..='/')).is_some() {}
                rest.next_if(|c| matches!(c, '0'..='~'));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Agent;

    const NOW: i64 = 10_000_000;
    const DAY: i64 = 86_400;
    const PR: &str = "https://github.com/a/b/pull/9";

    fn goal(id: Id, status: GoalStatus) -> Goal {
        Goal {
            id,
            crew_id: 1,
            text: format!("goal {id}"),
            done_when: None,
            budget_usd: 5.0,
            spent_usd: 1.0,
            status,
            plan_summary: None,
            branch: None,
            pr_url: None,
            note: None,
            created_at: NOW - 1000,
            updated_at: NOW - 100,
        }
    }

    fn noted(id: Id, status: GoalStatus, note: &str) -> Goal {
        Goal {
            note: Some(note.into()),
            ..goal(id, status)
        }
    }

    fn run(id: Id, goal_id: Id, title: &str, status: RunStatus) -> Run {
        Run {
            id,
            crew_id: 1,
            goal_id: Some(goal_id),
            kind: RunKind::Worker,
            agent: Agent::Claude,
            title: title.into(),
            prompt: String::new(),
            status,
            session_id: None,
            worktree: None,
            branch: None,
            cost_usd: 0.0,
            result_text: None,
            denials: serde_json::json!([]),
            error: None,
            attempt: 1,
            created_at: NOW - 500,
            started_at: Some(NOW - 400),
            finished_at: Some(NOW - 300),
        }
    }

    fn denied(r: Run, n: usize) -> Run {
        Run {
            denials: vec![serde_json::json!({"tool_name": "Bash"}); n].into(),
            ..r
        }
    }

    fn list(goals: &[Goal], runs: &[Run]) -> Vec<Item> {
        let crews = BTreeMap::from([(1, "web".to_string())]);
        attention(goals, runs, &crews, NOW, DEFAULT_DAYS)
    }

    fn only(g: Goal, runs: &[Run]) -> Item {
        let mut v = list(&[g], runs);
        assert_eq!(v.len(), 1, "{v:?}");
        v.remove(0)
    }

    #[test]
    fn failed_goal() {
        let i = only(noted(3, GoalStatus::Failed, "#12 build failed twice"), &[]);
        assert_eq!(i.kind, Kind::GoalFailed);
        assert_eq!((i.place.as_str(), i.goal_id, i.age_secs), ("web", 3, 100));
        assert_eq!(i.reason, "failed: #12 build failed twice");
        assert_eq!(i.next, NextStep::Resume { goal_id: 3 });
        let i = only(goal(3, GoalStatus::Failed), &[]);
        assert_eq!(i.reason, "failed: no reason was recorded");
    }

    #[test]
    fn budget_pause() {
        let mut g = noted(3, GoalStatus::Paused, "budget reached");
        g.spent_usd = 5.2;
        let i = only(g.clone(), &[]);
        assert_eq!(i.kind, Kind::BudgetReached);
        assert_eq!(i.reason, "budget reached: $5.20 spent of $5.00");
        let next = NextStep::RaiseBudget {
            goal_id: 3,
            usd: 8.0,
        };
        assert_eq!(i.next, next);
        // With room again, resuming is what it takes.
        g.budget_usd = 20.0;
        assert_eq!(only(g, &[]).next, NextStep::Resume { goal_id: 3 });
        for (spent, budget) in [(0.0, 0.0), (0.4, 0.3), (2.0, 2.0), (99.5, 10.0)] {
            assert!(raised_budget(spent, budget) > spent);
        }
    }

    /// Yes and no belong to the files that are shown with the goal.
    #[test]
    fn a_goal_that_waits_for_its_files_is_not_resumed() {
        let i = only(noted(3, GoalStatus::Paused, START_NOTE), &[]);
        assert_eq!(i.kind, Kind::GoalPaused);
        assert_eq!(i.next, NextStep::AllowStart { goal_id: 3 });
    }

    #[test]
    fn other_pause() {
        // Over budget too, but the user paused it: the daemon would not pick
        // it up again for a new budget alone.
        let mut g = noted(3, GoalStatus::Paused, "paused by you");
        g.spent_usd = 9.0;
        let i = only(g, &[]);
        assert_eq!(i.kind, Kind::GoalPaused);
        assert_eq!(i.reason, "paused by you");
        assert_eq!(i.next, NextStep::Resume { goal_id: 3 });
        assert_eq!(only(goal(3, GoalStatus::Paused), &[]).reason, "paused");
    }

    #[test]
    fn stopped_run() {
        for status in [GoalStatus::Planning, GoalStatus::Running] {
            let i = only(goal(3, status), &[run(7, 3, "login", RunStatus::Stopped)]);
            assert_eq!(i.kind, Kind::RunStopped);
            assert_eq!(i.reason, "run 7 stopped: login");
            assert_eq!(i.age_secs, 300);
            assert_eq!(i.next, NextStep::Resume { goal_id: 3 });
        }
        let mut old = run(8, 3, "logout", RunStatus::Stopped);
        old.finished_at = Some(NOW - 900);
        let i = only(
            goal(3, GoalStatus::Running),
            &[run(7, 3, "login", RunStatus::Stopped), old],
        );
        assert_eq!(i.reason, "run 8 stopped: logout (and 1 more)");
        assert_eq!(i.age_secs, 900);
    }

    #[test]
    fn finished_with_pr() {
        let mut g = goal(3, GoalStatus::Done);
        g.branch = Some("mellifer/goal-3-x".into());
        g.pr_url = Some(PR.into());
        let i = only(g.clone(), &[]);
        assert_eq!(i.kind, Kind::PrReady);
        assert_eq!(i.reason, format!("PR ready for review: {PR}"));
        assert_eq!(i.next, NextStep::OpenPr { url: PR.into() });
        // A bad link is never shown; the branch still is.
        g.pr_url = Some("https://github.com@evil.example/$(x)".into());
        let i = only(g, &[]);
        assert_eq!(i.kind, Kind::BranchReady);
        assert!(!i.reason.contains("evil"), "{}", i.reason);
    }

    #[test]
    fn finished_without_pr() {
        let mut g = noted(3, GoalStatus::Done, "the repo has no `origin` remote");
        g.branch = Some("mellifer/goal-3-x".into());
        let i = only(g, &[]);
        assert_eq!(i.kind, Kind::BranchReady);
        assert_eq!(
            i.reason,
            "branch mellifer/goal-3-x is ready, no PR: the repo has no `origin` remote"
        );
        let branch = "mellifer/goal-3-x".into();
        assert_eq!(i.next, NextStep::ReviewBranch { branch });
    }

    #[test]
    fn denials_on_successful_work() {
        let runs = [
            denied(run(7, 3, "a", RunStatus::Succeeded), 1),
            denied(run(8, 3, "b", RunStatus::Succeeded), 2),
            denied(run(9, 3, "c", RunStatus::Running), 5),
        ];
        for status in [GoalStatus::Running, GoalStatus::Merging, GoalStatus::Done] {
            let i = only(goal(3, status), &runs);
            assert_eq!(i.kind, Kind::Denials);
            assert_eq!(i.reason, "run 8 succeeded with 2 permission denials: b");
            assert_eq!(i.next, NextStep::ReadLogs { run_id: 8 });
        }
        let i = only(goal(3, GoalStatus::Running), &runs[..1]);
        assert_eq!(i.reason, "run 7 succeeded with 1 permission denial: a");
    }

    #[test]
    fn quiet_work_is_not_listed() {
        let goals = [
            goal(1, GoalStatus::Planning),
            goal(2, GoalStatus::Running),
            goal(3, GoalStatus::Merging),
        ];
        assert!(list(&goals, &[run(7, 2, "a", RunStatus::Running)]).is_empty());
        assert!(list(&[], &[]).is_empty());
    }

    #[test]
    fn one_item_per_goal_under_the_worst_reason() {
        let runs = [
            run(7, 3, "a", RunStatus::Stopped),
            denied(run(8, 3, "b", RunStatus::Succeeded), 2),
        ];
        let kind = |g: Goal| only(g, &runs).kind;
        assert_eq!(kind(goal(3, GoalStatus::Failed)), Kind::GoalFailed);
        assert_eq!(kind(goal(3, GoalStatus::Paused)), Kind::GoalPaused);
        assert_eq!(kind(goal(3, GoalStatus::Running)), Kind::RunStopped);
        let mut g = goal(3, GoalStatus::Done);
        g.pr_url = Some(PR.into());
        assert_eq!(kind(g), Kind::PrReady);
    }

    #[test]
    fn successful_retry_hides_the_earlier_run() {
        for before in [RunStatus::Failed, RunStatus::Stopped] {
            let first = denied(run(7, 3, "a", before), 1);
            let retry = run(8, 3, "a", RunStatus::Succeeded);
            // In either order.
            for runs in [[first.clone(), retry.clone()], [retry, first]] {
                assert!(list(&[goal(3, GoalStatus::Running)], &runs).is_empty());
            }
        }
        // Another task with its own title still counts.
        let runs = [
            run(7, 3, "a", RunStatus::Stopped),
            run(8, 3, "b", RunStatus::Succeeded),
        ];
        assert_eq!(list(&[goal(3, GoalStatus::Running)], &runs).len(), 1);
    }

    #[test]
    fn order_is_group_then_oldest() {
        let aged = |id, status, age: i64| Goal {
            updated_at: NOW - age,
            pr_url: Some(PR.into()),
            ..goal(id, status)
        };
        let goals = [
            goal(1, GoalStatus::Running),
            aged(2, GoalStatus::Done, 50),
            aged(3, GoalStatus::Done, 5000),
            aged(4, GoalStatus::Paused, 10),
            aged(6, GoalStatus::Failed, 20),
            aged(5, GoalStatus::Failed, 20),
        ];
        let runs = [denied(run(7, 1, "a", RunStatus::Succeeded), 1)];
        let ids: Vec<Id> = list(&goals, &runs).iter().map(|i| i.goal_id).collect();
        assert_eq!(ids, [5, 6, 4, 3, 2, 1]);
    }

    #[test]
    fn time_window_limits_finished_goals_only() {
        let at = |status, age| Goal {
            branch: Some("b".into()),
            updated_at: NOW - age,
            ..goal(3, status)
        };
        let count = |g: Goal, days| attention([&g], [], &BTreeMap::new(), NOW, days).len();
        assert_eq!(count(at(GoalStatus::Done, 7 * DAY), 7), 1);
        assert_eq!(count(at(GoalStatus::Done, 7 * DAY + 1), 7), 0);
        assert_eq!(count(at(GoalStatus::Done, 7 * DAY + 1), 8), 1);
        assert_eq!(count(at(GoalStatus::Failed, 90 * DAY), 7), 1);
        assert_eq!(count(at(GoalStatus::Paused, 90 * DAY), 7), 1);
        // A clock that went back doesn't give a negative age.
        assert_eq!(only(at(GoalStatus::Done, -60), &[]).age_secs, 0);
    }

    #[test]
    fn text_in_items_is_clean() {
        let mut g = noted(
            3,
            GoalStatus::Failed,
            "merging \u{1b}[31mb\u{1b}[0m\n\tbroke",
        );
        g.text = "a\u{1b}]0;title\u{7}b\r\nc".into();
        let crews = BTreeMap::from([(1, "w\u{1b}[2Jeb".to_string())]);
        let i = attention([&g], [], &crews, NOW, 7).remove(0);
        assert_eq!(i.reason, "failed: merging b broke");
        assert_eq!((i.title.as_str(), i.place.as_str()), ("ab c", "web"));
        let i = only(
            goal(3, GoalStatus::Running),
            &[run(7, 3, "x\u{7}\ny", RunStatus::Stopped)],
        );
        assert_eq!(i.reason, "run 7 stopped: x y");
        // An unknown crew still gets a name.
        let i = attention([&g], [], &BTreeMap::new(), NOW, 7).remove(0);
        assert_eq!(i.place, "crew 1");
    }

    #[test]
    fn unread_chats_are_among_the_goals() {
        let shop = Project {
            id: 1,
            name: "shop".into(),
            path: "/shop".into(),
            box_name: Some("hz1".into()),
        };
        let chat: Session = serde_json::from_value(serde_json::json!({
            "id": 7, "project_id": 1, "kind": "claude", "title": "fix\nlogin", "state": "idle",
            "created_at": 0, "updated_at": 0}))
        .unwrap();
        let end = |session_id, how, text: &str, age: i64| ChatEnd {
            session_id,
            how,
            text: text.into(),
            at: NOW - age,
            ..Default::default()
        };
        let ends = [
            end(7, How::Done, "Fixed it.", 10),
            end(7, How::Asks, "Commit it?", 5),
            end(7, How::Failed, "", 500),
            end(7, How::Stopped, "", 1),
            // Deleted meanwhile.
            end(8, How::Done, "", 1),
        ];
        let goals = list(&[noted(3, GoalStatus::Failed, "x")], &[]);
        let find = |id| (id == 7).then_some((&shop, &chat));
        let all = with_chats(goals, &ends, find, NOW);
        let kinds: Vec<_> = all.iter().map(|i| i.kind).collect();
        assert_eq!(
            kinds,
            [
                Kind::ChatFailed,
                Kind::GoalFailed,
                Kind::ChatAsks,
                Kind::ChatDone
            ]
        );
        assert_eq!(all[0].reason, "failed: no reason was recorded");
        let i = &all[2];
        assert_eq!(
            (i.place.as_str(), i.title.as_str()),
            ("shop on hz1", "fix login")
        );
        assert_eq!((i.reason.as_str(), i.chat_id), ("Commit it?", Some(7)));
    }

    #[test]
    fn cleaning() {
        for (dirty, clean) in [
            ("  a \n\n b\t", "a b"),
            ("\u{1b}[1;31mred\u{1b}[0m", "red"),
            ("\u{9b}31mred", "red"),
            (
                "\u{1b}]8;;https://x.example\u{1b}\\link\u{1b}]8;;\u{1b}\\",
                "link",
            ),
            ("\u{9d}0;t\u{9c}ok", "ok"),
            ("\u{1b}Pq#0\u{1b}\\ok", "ok"),
            ("\u{1b}]0;no end", "0;no end"),
            ("\u{1b}(Bok\u{1b}c", "ok"),
            ("a\u{1b}\nb", "a b"),
            ("a\u{0}\u{8}\u{7f}b", "ab"),
            ("a\u{202e}b\u{200b}c\u{2028}d", "abc d"),
            ("naïve 日本", "naïve 日本"),
            ("end\u{1b}", "end"),
            ("end\u{1b}[", "end"),
        ] {
            assert_eq!(clean_line(dirty), clean, "{dirty:?}");
        }
        assert_eq!(clean_line(&"é".repeat(MAX_TEXT)), "é".repeat(MAX_TEXT));
        for long in ["é".repeat(500), "ab ".repeat(500)] {
            let c = clean_line(&long);
            assert!(c.chars().count() <= MAX_TEXT && c.ends_with('…'), "{c}");
        }
    }

    #[test]
    fn urls() {
        for good in [
            PR,
            "https://git.example.com:8443/a/b_c/-/merge_requests/1#note",
        ] {
            assert_eq!(plain_https_url(good), Some(good));
        }
        for bad in [
            "",
            "http://github.com/a",
            "https://",
            "https:///a",
            "https://-x/a",
            "https://user@evil.example/a",
            "https://a.example:0/x",
            "https://a.example:x/x",
            "https://a.example/x y",
            "https://a.example/x?y=1",
            "https://a.example/$(id)",
            "https://a.example/;id",
            "https://a.example/\u{1b}[0m",
            // A Cyrillic letter in the host.
            "https://g\u{456}thub.com/a",
            " https://a.example/",
        ] {
            assert_eq!(plain_https_url(bad), None, "{bad:?}");
        }
        let long = format!("https://a.example/{}", "x".repeat(MAX_URL));
        assert_eq!(plain_https_url(&long), None);
    }
}
