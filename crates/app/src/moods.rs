//! What the background service says about a session, as movement
//! (`mellifer_ui::fx`), and in words for the line at the end of the feed.
//! Only what an agent reported is shown; anything else is plain work.

use mellifer_core::{RunKind, RunStatus, session::ChatMode};
use mellifer_protocol::{Activity, Doing, Helper, Now};
use mellifer_ui::Dot;
use mellifer_ui::fx::{Mood, Scene, Tool, key};

use crate::model::{FeedItem, Model, SessionRow};

/// How a session moves, and how many helpers it has at work.
pub(crate) type Look = (Mood, usize);

/// What `moving` says when a chat comes back.
const HERE: &str = "this computer";

pub(crate) fn tool(d: Doing) -> Tool {
    match d {
        Doing::Running => Tool::Run,
        Doing::Editing => Tool::Edit,
        Doing::Reading => Tool::Read,
        Doing::Searching => Tool::Search,
        Doing::Working | Doing::Thinking | Doing::Writing | Doing::Waiting => Tool::Any,
    }
}

/// `plans`: it was asked to plan, not to change anything.
pub(crate) fn doing(d: Doing, plans: bool) -> Mood {
    match d {
        Doing::Thinking => Mood::Dream,
        Doing::Working if plans => Mood::Dream,
        Doing::Writing => Mood::Write,
        d => Mood::Work(tool(d)),
    }
}

/// An agent at work.
pub(crate) fn at_work(now: &Now, plans: bool) -> Look {
    let n = now.activity.helpers.len();
    let mood = if now.resumes_at.is_some() {
        Mood::Sleep
    } else if let Some(to) = &now.moving {
        Mood::Move { back: to == HERE }
    } else if now.away || now.unsent {
        Mood::Away
    } else if n > 1 {
        Mood::Swarm
    } else {
        doing(now.activity.doing, plans)
    };
    (mood, n)
}

/// `now` may be missing: from an older service, or before it said anything.
fn look(dot: Dot, now: Option<&Now>, plans: bool) -> Look {
    match (dot, now) {
        // A chat that waits for its limit isn't answering.
        (_, Some(n)) if n.resumes_at.is_some() => (Mood::Sleep, 0),
        (Dot::Working, Some(n)) => at_work(n, plans),
        (Dot::Working, None) => (doing(Doing::Working, plans), 0),
        (dot, _) => (dot.into(), 0),
    }
}

fn number(key: &str, of: &str) -> Option<i64> {
    key.strip_prefix(of)?.strip_prefix(':')?.parse().ok()
}

impl Model {
    /// What session `key` does right now.
    pub(crate) fn now(&self, key: &str) -> Option<&Now> {
        let st = self.fleet.as_deref()?;
        match (number(key, "chat"), number(key, "run")) {
            (Some(id), _) => st.chats_now.get(&id),
            (_, Some(id)) => st.runs_now.get(&id),
            _ => None,
        }
    }

    /// Was it asked to plan?
    fn plans(&self, key: &str) -> bool {
        if let Some(id) = number(key, "chat") {
            let projects = self.fleet.as_deref().map_or(&[][..], |f| &f.projects);
            let mut all = projects.iter().flat_map(|p| &p.sessions);
            return all.any(|s| s.id == id && s.options.mode == ChatMode::Plan);
        }
        number(key, "run").is_some_and(|id| {
            let crews = self.live.as_deref().map_or(&[][..], |s| &s.crews);
            let mut runs = crews.iter().flat_map(|c| &c.goals).flat_map(|g| &g.runs);
            runs.any(|r| r.id == id && r.kind == RunKind::Lead)
        })
    }

    /// The mark for session `key`, which is doing as `dot` says.
    pub(crate) fn look(&self, key: &str, dot: Dot) -> Look {
        look(dot, self.now(key), self.plans(key))
    }

    pub(crate) fn row_look(&self, r: &SessionRow) -> Look {
        self.look(&r.key, r.dot)
    }

    /// Everything the message box of the selected session moves for.
    pub(crate) fn scene(&self) -> Scene {
        let Some(sel) = self.selected.as_deref() else {
            return Scene::default();
        };
        if self.demo {
            // The demo has one conversation for all its sessions.
            let rows = self.boxes.iter().flat_map(|b| &b.projects);
            let row = rows.flat_map(|p| &p.sessions).find(|r| r.key == sel);
            let mood = match row.map(|r| r.dot) {
                Some(d @ (Dot::Working | Dot::Needs)) => d.into(),
                _ => Mood::Idle,
            };
            return Scene {
                mood,
                bees: Vec::new(),
            };
        }
        if let Some(name) = sel.strip_prefix("crew:") {
            return self.crew_scene(name);
        }
        let Some(s) = &self.session else {
            return Scene::default();
        };
        let Some(dot) = s.dot else {
            return Scene::default();
        };
        // Read with the feed, so it is newer than the status.
        let now = s.now.as_ref().or_else(|| self.now(sel));
        let (mood, _) = look(dot, now, self.plans(sel));
        let bees = match now {
            Some(n) if dot == Dot::Working => bees(&n.activity),
            _ => Vec::new(),
        };
        Scene {
            mood: if mood == Mood::Done && self.cut().unwrap_or(sel.starts_with("chat:")) {
                Mood::Stopped
            } else {
                mood
            },
            bees,
        }
    }

    /// See [`cut_off`].
    pub(crate) fn cut(&self) -> Option<bool> {
        cut_off(&self.session.as_ref()?.feed)
    }

    /// A crew's chat: each worker at work is a bee.
    fn crew_scene(&self, name: &str) -> Scene {
        let crews = self.live.as_deref().map_or(&[][..], |s| &s.crews);
        let Some(crew) = crews.iter().find(|c| c.crew.name == name) else {
            return Scene::default();
        };
        let open = crew.goals.iter().filter(|g| g.goal.status.is_open());
        let runs: Vec<_> = open.clone().flat_map(|g| &g.runs).collect();
        let busy: Vec<_> = runs
            .iter()
            .filter(|r| r.status == RunStatus::Running)
            .collect();
        let now = |id: i64| self.now(&format!("run:{id}"));
        match busy[..] {
            [] if open
                .clone()
                .any(|g| g.goal.status == mellifer_core::GoalStatus::Paused) =>
            {
                Scene {
                    mood: Mood::Needs,
                    bees: Vec::new(),
                }
            }
            [] => Scene {
                mood: Mood::Done,
                bees: Vec::new(),
            },
            [one] => {
                let n = now(one.id);
                Scene {
                    mood: look(Dot::Working, n, one.kind == RunKind::Lead).0,
                    bees: n.map(|n| bees(&n.activity)).unwrap_or_default(),
                }
            }
            _ => Scene {
                mood: Mood::Swarm,
                bees: busy
                    .iter()
                    .map(|r| {
                        let t = now(r.id).map_or(Tool::Any, |n| tool(n.activity.doing));
                        (key(("run", r.id)), t)
                    })
                    .collect(),
            },
        }
    }
}

/// A helper, or a crew's worker, as listed under the working line.
pub(crate) struct Errand {
    pub key: u64,
    pub look: Look,
    pub title: String,
    /// "Reading src/main.rs", when it is known.
    pub what: Option<String>,
}

impl Model {
    /// Who is at work besides the agent of the selected session.
    pub(crate) fn errands(&self) -> Vec<Errand> {
        let sel = self.selected.as_deref().unwrap_or_default();
        if let Some(name) = sel.strip_prefix("crew:") {
            let crews = self.live.as_deref().map_or(&[][..], |s| &s.crews);
            let crew = crews.iter().filter(|c| c.crew.name == name);
            let runs = crew
                .flat_map(|c| &c.goals)
                .filter(|g| g.goal.status.is_open())
                .flat_map(|g| &g.runs)
                .filter(|r| r.status == RunStatus::Running);
            return runs
                .map(|r| {
                    let id = format!("run:{}", r.id);
                    let now = self.now(&id).map(|n| &n.activity);
                    Errand {
                        key: key(("run", r.id)),
                        look: self.look(&id, Dot::Working),
                        title: cut(&crate::live::run_name(r), 60),
                        what: now.and_then(|a| words(a.doing, &a.target)),
                    }
                })
                .collect();
        }
        let Some(s) = self
            .session
            .as_ref()
            .filter(|s| s.dot == Some(Dot::Working))
        else {
            return Vec::new();
        };
        let Some(now) = s.now.as_ref().or_else(|| self.now(sel)) else {
            return Vec::new();
        };
        now.activity
            .helpers
            .iter()
            .map(|h| Errand {
                key: key(("helper", &h.id)),
                look: (doing(h.doing, false), 0),
                title: errand(h),
                what: words(h.doing, &h.target),
            })
            .collect()
    }
}

pub(crate) fn bees(a: &Activity) -> Vec<(u64, Tool)> {
    let one = |h: &Helper| (key(("helper", &h.id)), tool(h.doing));
    a.helpers.iter().map(one).collect()
}

/// `s` cut after `most` characters.
fn cut(s: &str, most: usize) -> String {
    match s.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", s[..at].trim_end()),
        None => s.to_string(),
    }
}

/// "Running cargo test". `None` when all that is known is that it works.
pub(crate) fn words(d: Doing, target: &str) -> Option<String> {
    const MOST: usize = 72;
    let verb = match d {
        Doing::Working => return None,
        Doing::Thinking => "Thinking",
        Doing::Writing => "Writing",
        Doing::Running => "Running",
        Doing::Editing => "Editing",
        Doing::Reading => "Reading",
        Doing::Searching => "Searching",
        Doing::Waiting => "Waiting",
    };
    let names = !matches!(d, Doing::Thinking | Doing::Writing);
    Some(match cut(target.trim(), MOST) {
        t if !names || t.is_empty() => verb.into(),
        t if matches!(d, Doing::Searching | Doing::Waiting) => format!("{verb} for {t}"),
        t => format!("{verb} {t}"),
    })
}

/// What the agent named `who` does, for the line at the end of the feed.
pub(crate) fn sentence(now: &Now, who: &str) -> Option<String> {
    if now.resumes_at.is_some() {
        return Some("Asleep until the usage limit resets".into());
    }
    if let Some(to) = &now.moving {
        return Some(format!("Moving to {to}"));
    }
    if now.unsent {
        return Some("The box can't be reached. Your message goes out when it can".into());
    }
    if now.away {
        return Some(format!("Connection lost. {who} works on over there"));
    }
    match now.activity.helpers.len() {
        0 => words(now.activity.doing, &now.activity.target),
        // What it does itself, else what it waits for.
        1 => words(now.activity.doing, &now.activity.target)
            .or_else(|| Some("1 helper at work".into())),
        n => Some(format!("{n} helpers at work")),
    }
}

/// Who a helper is and what it was sent to do.
pub(crate) fn errand(h: &Helper) -> String {
    let task = cut(h.task.trim(), 60);
    match (h.name.trim(), task.as_str()) {
        ("", "") => "Helper".into(),
        ("", t) => t.into(),
        (n, "") => n.into(),
        (_, t) => t.into(),
    }
}

/// Whether the last turn was cut off, not ended by itself. `None` while the
/// feed doesn't say yet: the status can be a moment ahead of it.
fn cut_off(feed: &[FeedItem]) -> Option<bool> {
    let turn = feed.iter().rev();
    turn.take_while(|i| !matches!(i, FeedItem::User(_)))
        .find_map(|i| match i {
            FeedItem::End { stopped, code, .. } => Some(*stopped || code.is_some()),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(doing: Doing, helpers: usize) -> Now {
        Now {
            activity: Activity {
                doing,
                target: "cargo test".into(),
                helpers: (0..helpers)
                    .map(|i| Helper {
                        id: format!("h{i}"),
                        ..Helper::default()
                    })
                    .collect(),
            },
            ..Now::default()
        }
    }

    #[test]
    fn it_says_what_it_waits_for() {
        let mut n = now(Doing::Waiting, 0);
        n.activity.target = "the commit in this folder".into();
        let s = sentence(&n, "Claude").unwrap();
        assert_eq!(s, "Waiting for the commit in this folder");
    }

    #[test]
    fn every_state_has_its_own_movement() {
        let at = |n: &Now| look(Dot::Working, Some(n), false).0;
        assert_eq!(at(&now(Doing::Thinking, 0)), Mood::Dream);
        assert_eq!(at(&now(Doing::Writing, 0)), Mood::Write);
        assert_eq!(at(&now(Doing::Running, 1)), Mood::Work(Tool::Run));
        assert_eq!(at(&now(Doing::Running, 2)), Mood::Swarm);
        let away = Now {
            away: true,
            ..now(Doing::Running, 3)
        };
        assert_eq!(at(&away), Mood::Away);
        let to = |to: &str| Now {
            moving: Some(to.into()),
            ..Now::default()
        };
        assert_eq!(at(&to("hz1")), Mood::Move { back: false });
        assert_eq!(at(&to(HERE)), Mood::Move { back: true });
        // It isn't answering while it waits, but it isn't done either.
        let held = Now {
            resumes_at: Some(1),
            ..Now::default()
        };
        assert_eq!(look(Dot::Done, Some(&held), false).0, Mood::Sleep);
    }

    #[test]
    fn what_is_not_known_is_plain_work() {
        let any = (Mood::Work(Tool::Any), 0);
        assert_eq!(look(Dot::Working, None, false), any);
        assert_eq!(look(Dot::Working, Some(&Now::default()), false), any);
        // Unless it was asked to plan.
        assert_eq!(look(Dot::Working, None, true).0, Mood::Dream);
        assert_eq!(look(Dot::Done, None, true).0, Mood::Done);
    }

    #[test]
    fn the_line_says_what_is_known() {
        let say = |n: &Now| sentence(n, "Claude");
        assert_eq!(say(&Now::default()), None);
        let s = say(&now(Doing::Running, 0));
        assert_eq!(s.as_deref(), Some("Running cargo test"));
        let s = say(&now(Doing::Thinking, 0));
        assert_eq!(s.as_deref(), Some("Thinking"));
        let s = say(&now(Doing::Thinking, 4));
        assert_eq!(s.as_deref(), Some("4 helpers at work"));
        let long = words(Doing::Reading, &"é".repeat(200)).unwrap();
        assert_eq!(long.chars().count(), "Reading ".len() + 73);
    }

    #[test]
    fn an_ending_counts_once_the_feed_tells_it() {
        let end = |stopped| FeedItem::End {
            text: "".into(),
            stopped,
            code: None,
        };
        let mut feed = vec![FeedItem::User("a".into()), end(true)];
        assert_eq!(cut_off(&feed), Some(true));
        // The next turn doesn't end like the one before it.
        feed.push(FeedItem::User("b".into()));
        assert_eq!(cut_off(&feed), None);
        feed.push(end(false));
        assert_eq!(cut_off(&feed), Some(false));
    }
}
