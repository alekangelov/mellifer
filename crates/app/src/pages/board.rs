//! The board: all chats and goals of all projects in four lanes. Which lane a
//! card is in is worked out by `mellifer_core::board` from the same list as the
//! inbox, so cards can't be dragged. Not in docs/prototype.html.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use mellifer_core::attention::{Item, Kind, NextStep};
use mellifer_core::board::{Card, Lane, Of, Proof, Sources, board};
use mellifer_core::{Id, usd};
use mellifer_protocol::method;
use mellifer_ui::{
    BtnKind, Dot, Tone, button_sm, c, color::*, dot, icon, mono_text, pill_tone, px, rd, text,
};
use serde_json::{Value, json};

use super::tasks::waiting;
use super::{changes, empty, top};
use crate::away::{self, span};
use crate::context::{self, RightClick};
use crate::model::Model;
use crate::view::MainView;

/// How long finished work stays.
const DAYS: i64 = 7;
/// Cards in one lane; the sidebar has the rest.
const MOST: usize = 40;

// ------------------------------------------------------------------ model

/// A card and what only the app knows about it.
struct Shown {
    card: Card,
    line: String,
    /// A chat that is answering right now, so it can be stopped.
    answering: bool,
    /// A goal whose changes can be read.
    branch: bool,
}

fn chat_key(id: Id) -> String {
    format!("chat:{id}")
}

fn live(m: &Model, now: i64) -> Vec<Shown> {
    let (Some(status), Some(fleet)) = (&m.live, &m.fleet) else {
        return Vec::new();
    };
    let items = away::items(m);
    let goals = || {
        let crews = status.crews.iter();
        crews.flat_map(|c| c.goals.iter().map(move |g| (c.crew.name.as_str(), g)))
    };
    let from = Sources {
        items: &items,
        goals: goals()
            .map(|(crew, g)| (crew, &g.goal, g.runs.as_slice()))
            .collect(),
        chats: fleet
            .projects
            .iter()
            .flat_map(|p| p.sessions.iter().map(move |s| (&p.project, s)))
            .collect(),
        ends: &fleet.unread,
        reports: &m.checkins,
        busy: fleet.chats_now.keys().copied().collect(),
    };
    let cards = board(&from, now - DAYS * 86_400);
    let show = |card: Card| {
        let does = match card.of {
            Of::Chat(id) => fleet.chats_now.get(&id),
            Of::Goal(_) => None,
        };
        let at_work = card.lane == Lane::Working;
        let who = card.agent.map_or("The agent", crate::agents::label);
        let line = match &card.item {
            // The link is on its button.
            Some(i) if i.kind == Kind::PrReady => "PR ready for review".into(),
            Some(i) => away::said(i),
            None if at_work && card.agent.is_some() => does
                .and_then(|n| crate::moods::sentence(n, who))
                .unwrap_or_else(|| "Working".into()),
            None => upper(&card.line),
        };
        Shown {
            answering: at_work && does.is_some_and(|n| n.resumes_at.is_none()),
            branch: match card.of {
                Of::Goal(id) => goals().any(|(_, g)| g.goal.id == id && g.goal.branch.is_some()),
                Of::Chat(_) => false,
            },
            line,
            card,
        }
    };
    cards.into_iter().map(show).collect()
}

fn upper(s: &str) -> String {
    let mut all = s.chars();
    match all.next() {
        Some(f) => f.to_uppercase().chain(all).collect(),
        None => String::new(),
    }
}

/// `5 min · 3 files · $0.42`.
fn facts(k: &Card, now: i64) -> String {
    let files = match k.files {
        0 => None,
        1 => Some("1 file".into()),
        n => Some(format!("{n} files")),
    };
    let cost = match k.agent {
        Some(a) => crate::agents::cost(a, k.cost_usd),
        None => (k.cost_usd >= 0.005).then(|| usd(k.cost_usd)),
    };
    let tasks = k
        .tasks
        .filter(|_| matches!(k.lane, Lane::Needs | Lane::Working))
        .map(|(done, all)| format!("{done} of {all} tasks"));
    let all = [Some(span(now - k.at)), tasks, files, cost];
    all.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// What a button on a card does.
#[derive(Debug, Clone, PartialEq)]
enum Act {
    /// Go to the chat, or to the crew of a goal.
    Open,
    Rpc(&'static str, Value),
    Changes,
    Url(String),
    Seen,
}

/// The buttons of a card, the main one first.
fn acts(s: &Shown) -> Vec<(SharedString, Act)> {
    let k = &s.card;
    let mut v: Vec<(SharedString, Act)> = Vec::new();
    match (k.of, &k.item, k.lane) {
        (_, Some(i), Lane::Needs) => match &i.next {
            NextStep::Resume { goal_id } => {
                let label = match i.kind {
                    Kind::GoalFailed => "Try again",
                    _ => "Resume",
                };
                let p = json!({ "goal_id": goal_id });
                v.push((label.into(), Act::Rpc(method::RESUME, p)));
            }
            NextStep::RaiseBudget { goal_id, usd: to } => {
                let p = json!({ "goal_id": goal_id, "usd": to });
                let label = format!("Raise to {} and go on", usd(*to));
                v.push((label.into(), Act::Rpc(method::GOAL_BUDGET, p)));
            }
            NextStep::AllowStart { .. } => v.push(("Answer".into(), Act::Open)),
            _ if i.kind == Kind::ChatAsks => v.push(("Answer".into(), Act::Open)),
            _ => v.push(("Open".into(), Act::Open)),
        },
        (Of::Chat(id), _, Lane::Working) if s.answering => {
            let p = json!({ "id": id });
            v.push(("Stop".into(), Act::Rpc(method::SESSION_STOP, p)));
        }
        (Of::Goal(id), _, Lane::Working) => {
            let p = json!({ "goal_id": id });
            // Merging can't be paused.
            if !s.line.starts_with("Merging") {
                v.push(("Pause".into(), Act::Rpc(method::PAUSE, p)));
            }
        }
        (Of::Chat(_), _, Lane::Review) => {
            if k.files > 0 {
                v.push(("Changes".into(), Act::Changes));
            }
            v.push(("Mark as done".into(), Act::Seen));
        }
        (Of::Goal(_), Some(i), Lane::Review) => {
            if let NextStep::OpenPr { url } = &i.next {
                v.push(("Open PR".into(), Act::Url(url.clone())));
            }
            if s.branch {
                v.push(("Changes".into(), Act::Changes));
            }
        }
        _ => {}
    }
    v
}

fn go(v: &mut MainView, of: Of, place: &str, cx: &mut Context<MainView>) {
    if v.model.demo {
        return;
    }
    match of {
        Of::Chat(id) => v.open_row(chat_key(id), cx),
        Of::Goal(id) => {
            let asks = |i: &Item| matches!(i.next, NextStep::AllowStart { .. });
            let stopped = away::items(&v.model)
                .into_iter()
                .find(|i| i.goal_id == id && (i.kind == Kind::RunStopped || asks(i)));
            let to = match stopped {
                Some(i) => away::target(&v.model, &i),
                None => away::Target::Session(format!("crew:{place}")),
            };
            away::open(v, to, cx);
        }
    }
}

fn run(v: &mut MainView, of: Of, place: &str, act: &Act, cx: &mut Context<MainView>) {
    if v.model.demo {
        return;
    }
    match (act, of) {
        (Act::Open, _) => go(v, of, place, cx),
        (Act::Rpc(m, p), _) => v.act(m, p.clone(), "board", |_| None, cx),
        (Act::Url(u), _) => super::open_web_url(u, cx),
        (Act::Changes, Of::Goal(id)) => changes::open_goal(v, id, cx),
        (Act::Changes, Of::Chat(id)) => {
            v.open_row(chat_key(id), cx);
            changes::open_answer(v, cx);
        }
        (Act::Seen, Of::Chat(id)) => {
            away::see(v, id);
            cx.notify();
        }
        (Act::Seen, Of::Goal(_)) => {}
    }
}

// ------------------------------------------------------------------- draw

fn name(l: Lane) -> &'static str {
    match l {
        Lane::Needs => "Needs you",
        Lane::Working => "Working",
        Lane::Review => "Ready to review",
        Lane::Done => "Done",
    }
}

fn nothing(l: Lane) -> &'static str {
    match l {
        Lane::Needs => "Nothing waits for you.",
        Lane::Working => "No agent is at work.",
        Lane::Review => "Nothing new to look at.",
        Lane::Done => "Nothing in the last 7 days.",
    }
}

fn mark(k: &Card) -> AnyElement {
    match k.lane {
        _ if k.failed => dot(Dot::Red),
        Lane::Needs => dot(Dot::Needs),
        Lane::Working => dot(Dot::Working),
        Lane::Review => away::mark(Dot::Done),
        Lane::Done => dot(Dot::Paused),
    }
}

fn proof(p: Proof) -> Div {
    match p {
        Proof::Passed => pill_tone("Tests passed", Tone::Sage),
        Proof::Failed => pill_tone("Tests failed", Tone::Red),
        Proof::NotRun => pill_tone("Tests not run", Tone::Amb),
        Proof::NoCommand => pill_tone("No test command", Tone::Mute),
    }
}

fn card(s: &Shown, now: i64, cx: &mut Context<MainView>) -> Stateful<Div> {
    let k = &s.card;
    let quiet = k.lane == Lane::Done;
    let (of, place) = (k.of, k.place.clone());
    let id: SharedString = match of {
        Of::Goal(id) => format!("board-goal-{id}").into(),
        Of::Chat(id) => format!("board-chat-{id}").into(),
    };
    let head = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(mark(k))
        .child(
            text(k.title.clone(), 13.5, if quiet { INK2 } else { INK })
                .flex_1()
                .min_w_0()
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .truncate(),
        )
        .child(match k.agent {
            Some(a) => crate::view::agent_logo(a, 13.),
            None => div().flex_none().child(icon("team", 13., DIM)),
        });
    let place_line = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .child(mono_text(place.clone(), 12., MUTE).min_w_0().truncate())
        .when_some(k.box_name.clone(), |d, b| {
            d.child(icon("server", 11., DIM).flex_none())
                .child(mono_text(b, 12., MUTE).min_w_0().truncate())
        });
    let all = acts(s);
    let main = matches!(k.lane, Lane::Needs | Lane::Review);
    let buttons = div()
        .flex()
        .flex_wrap()
        .gap(px(6.))
        .children(all.iter().enumerate().map(|(ix, (label, act))| {
            let (act, place) = (act.clone(), place.clone());
            let what = format!("{id}-{ix}");
            let kind = if main && ix == 0 {
                BtnKind::Default
            } else {
                BtnKind::Ghost
            };
            button_sm(kind)
                .id(SharedString::from(what.clone()))
                .debug_selector(move || what)
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(label.clone())
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    // Not a click on the card.
                    cx.stop_propagation();
                    run(v, of, &place, &act, cx);
                }))
        }));
    let (menu, title) = (all.clone(), k.title.clone());
    let menu_place = place.clone();
    let what = id.to_string();
    div()
        .id(id)
        .debug_selector(move || what)
        .flex_none()
        .p(px(12.))
        .rounded(rd(10.))
        .bg(c(if quiet { PAN } else { RAI }))
        .border_1()
        .border_color(c(LINE))
        .flex()
        .flex_col()
        .gap(px(6.))
        .cursor_pointer()
        .hover(|s| s.border_color(c(BORDER_STRONG)))
        .child(head)
        .child(place_line)
        .when(!s.line.is_empty(), |d| {
            let color = if quiet { DIM } else { INK2 };
            d.child(
                text(s.line.clone(), 13., color)
                    .line_height(px(19.))
                    .text_ellipsis()
                    .line_clamp(2),
            )
        })
        .children(k.proof.map(|p| div().flex().child(proof(p))))
        .child(text(facts(k, now), 12., DIM).line_height(px(17.)))
        .when(!all.is_empty(), |d| d.child(buttons))
        .menu(cx, move |v| match of {
            Of::Chat(id) => context::session(v, &chat_key(id), &title, false),
            Of::Goal(_) => {
                let at = menu_place.clone();
                let open = context::item("Open", move |v, _, cx| go(v, of, &at, cx)).icon("open");
                let more = menu.iter().filter(|(_, a)| *a != Act::Open);
                let more = more.map(|(label, act)| {
                    let (act, at) = (act.clone(), menu_place.clone());
                    context::item(label.clone(), move |v, _, cx| run(v, of, &at, &act, cx))
                });
                let copy = context::copy("Copy goal", title.clone()).sep();
                std::iter::once(open).chain(more).chain([copy]).collect()
            }
        })
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| go(v, of, &place, cx)))
}

fn lane(l: Lane, all: &[Shown], now: i64, cx: &mut Context<MainView>) -> Div {
    let cards: Vec<&Shown> = all.iter().filter(|s| s.card.lane == l).collect();
    let n = cards.len();
    let head = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(2.))
        .child(text(name(l), 13., INK).font_weight(FontWeight::SEMIBOLD))
        .child(text(n.to_string(), 13., DIM));
    let list = div()
        .id(name(l))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .pb(px(24.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .when(n == 0, |d| {
            d.child(text(nothing(l), 13., DIM).px(px(2.)).py(px(4.)))
        })
        .children(cards.into_iter().take(MOST).map(|s| card(s, now, cx)))
        .when(n > MOST, |d| {
            let more = format!("{} more, in the sidebar", n - MOST);
            d.child(text(more, 12., DIM).px(px(2.)))
        });
    div()
        .flex_1()
        .flex_basis(px(0.))
        .min_w(px(224.))
        .h_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(head)
        .child(list)
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let page = div().flex_1().min_h_0().flex().flex_col();
    let head = top("Board", None, div());
    if !v.model.demo && (v.model.live.is_none() || v.model.fleet.is_none()) {
        return page.child(head).child(waiting(v, cx)).into_any_element();
    }
    let now = away::now();
    let all = if v.model.demo {
        demo(now)
    } else {
        live(&v.model, now)
    };
    if all.is_empty() {
        let none = empty(
            "Nothing on the board yet",
            "Every chat and every goal gets a card here. It moves by itself: from working, to what needs you, to what is ready to look at.",
        );
        return page.child(head).child(none).into_any_element();
    }
    page.child(head)
        .child(
            div()
                .id("board")
                .flex_1()
                .min_h_0()
                .overflow_x_scroll()
                .pt(px(10.))
                .px(px(24.))
                .flex()
                .gap(px(14.))
                .children(Lane::ALL.map(|l| lane(l, &all, now, cx))),
        )
        .into_any_element()
}

// ------------------------------------------------------------------- demo

/// Sample cards with the names of the other demo pages.
fn demo(now: i64) -> Vec<Shown> {
    use mellifer_core::Agent::{Claude, Codex};
    use mellifer_core::attention::Item;
    let base = |of, lane, place: &str, title: &str, line: &str, mins: i64| Shown {
        line: line.into(),
        answering: lane == Lane::Working,
        branch: true,
        card: Card {
            of,
            lane,
            place: place.into(),
            box_name: None,
            title: title.into(),
            line: line.into(),
            failed: false,
            agent: None,
            at: now - mins * 60,
            cost_usd: 0.,
            files: 0,
            tasks: None,
            proof: None,
            item: None,
        },
    };
    let because = |mut s: Shown, kind, next| {
        s.card.item = Some(Item {
            kind,
            place: s.card.place.clone(),
            crew_id: None,
            goal_id: 0,
            chat_id: None,
            title: s.card.title.clone(),
            reason: s.line.clone(),
            age_secs: now - s.card.at,
            next,
        });
        s
    };
    let read = |chat_id| NextStep::ReadChat { chat_id };
    let mut v = Vec::new();

    let ask = "Run `pnpm test auth` against the Stripe test account?";
    let mut s = base(
        Of::Chat(1),
        Lane::Needs,
        "api-server",
        "fix-auth-redirect",
        ask,
        6,
    );
    (s.card.agent, s.card.cost_usd) = (Some(Claude), 0.84);
    s.card.box_name = Some("gpu-box".into());
    v.push(because(s, Kind::ChatAsks, read(1)));

    let why = "Failed: 3 tests fail after the tokenizer bump";
    let mut s = base(
        Of::Goal(12),
        Lane::Needs,
        "ml-evals",
        "Move the evals to the new tokenizer",
        why,
        48,
    );
    (s.card.failed, s.card.tasks, s.card.cost_usd) = (true, Some((3, 4)), 2.31);
    v.push(because(
        s,
        Kind::GoalFailed,
        NextStep::Resume { goal_id: 12 },
    ));

    let mut s = base(
        Of::Chat(2),
        Lane::Working,
        "api-server",
        "add-pagination",
        "Running pnpm test orders",
        2,
    );
    (s.card.agent, s.card.cost_usd) = (Some(Codex), 0.);
    v.push(s);
    let mut s = base(
        Of::Goal(14),
        Lane::Working,
        "web",
        "Every page passes the accessibility check",
        "2 agents at work",
        31,
    );
    (s.card.tasks, s.card.cost_usd) = (Some((1, 4)), 1.92);
    v.push(s);

    let url = "https://github.com/acme/api/pull/214".to_string();
    let mut s = base(
        Of::Goal(11),
        Lane::Review,
        "api-server",
        "Checkout twice as fast",
        "PR ready for review",
        22,
    );
    (s.card.tasks, s.card.cost_usd) = (Some((3, 3)), 3.40);
    s.card.proof = Some(Proof::Passed);
    v.push(because(s, Kind::PrReady, NextStep::OpenPr { url }));
    let mut s = base(
        Of::Chat(3),
        Lane::Review,
        "api-server",
        "webhook-retry",
        "Retries now back off, and a webhook is never sent twice.",
        75,
    );
    (s.card.agent, s.card.cost_usd, s.card.files) = (Some(Claude), 0.38, 4);
    v.push(because(s, Kind::ChatDone, read(3)));

    for (id, title, mins, agent, cost) in [
        (4, "migrate-to-vite", 190, Claude, 1.10),
        (5, "dataloader-speed", 1500, Codex, 0.),
    ] {
        let place = if id == 4 { "web" } else { "ml-evals" };
        let mut s = base(Of::Chat(id), Lane::Done, place, title, "", mins);
        (s.card.agent, s.card.cost_usd) = (Some(agent), cost);
        v.push(s);
    }
    v
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::Entity;

    use super::*;
    use crate::model::Fleet;

    const NOW: i64 = 10_000_000;

    /// Chat 1 asks, 2 works, 3 changed files, 4 was looked at, 5 waits for a
    /// limit. Goal 7 ran out of budget, goal 8 has a PR.
    fn model() -> Model {
        let at = away::now() - 60;
        let chat = |id: i64, state: &str| {
            json!({"id": id, "project_id": 1, "kind": "claude", "title": format!("chat {id}"),
                "state": state, "agent_session": "x", "created_at": at, "updated_at": at})
        };
        let goal = |id: i64, status: &str, note: Value, pr: Value| {
            json!({"goal": {"id": id, "crew_id": 1, "text": format!("goal {id}"),
                "done_when": null, "budget_usd": 5.0, "spent_usd": 6.0, "status": status,
                "plan_summary": null, "branch": "mellifer/x", "pr_url": pr, "note": note,
                "created_at": at, "updated_at": at}, "runs": []})
        };
        let end = |id: i64, how: &str, files: Value| {
            json!({"id": id, "session_id": id, "at": at, "how": how, "text": "words",
                "files": files})
        };
        let live = json!({"version": "0", "pid": 1, "hostname": "pc", "running": 0, "queued": 0,
        "needs_you": 1, "today_usd": 0.0, "keeping_awake": false, "crews": [{
            "crew": {"id": 1, "name": "api", "repo": "/r", "test_cmd": null,
                "checkin_minutes": 240, "max_parallel": 2, "default_budget_usd": 5.0,
                "model": null, "created_at": 0},
            "goals": [goal(7, "paused", json!("budget reached"), Value::Null),
                goal(8, "done", Value::Null, json!("https://github.com/a/b/pull/9"))]}]});
        let fleet = Fleet {
            projects: vec![
                serde_json::from_value(json!({"id": 1, "name": "web", "path": "/web",
                    "sessions": [chat(1, "idle"), chat(2, "working"), chat(3, "idle"),
                        chat(4, "idle"), chat(5, "idle")]}))
                .unwrap(),
            ],
            unread: vec![
                serde_json::from_value(end(1, "asks", json!([]))).unwrap(),
                serde_json::from_value(end(3, "done", json!(["a.rs"]))).unwrap(),
            ],
            chats_now: [
                (
                    2,
                    json!({"activity": {"doing": "running", "target": "cargo test"}}),
                ),
                (5, json!({"resumes_at": at + 9000})),
            ]
            .into_iter()
            .map(|(id, n)| (id, serde_json::from_value(n).unwrap()))
            .collect(),
            ..Default::default()
        };
        Model {
            live: Some(Arc::new(serde_json::from_value(live).unwrap())),
            fleet: Some(Arc::new(fleet)),
            ..Default::default()
        }
    }

    fn of(all: &[Shown], of: Of) -> &Shown {
        all.iter().find(|s| s.card.of == of).unwrap()
    }

    #[test]
    fn a_card_offers_what_fits_its_state() {
        let all = live(&model(), away::now());
        let labels = |o| -> Vec<String> {
            let a = acts(of(&all, o));
            a.into_iter().map(|(l, _)| l.to_string()).collect()
        };
        assert_eq!(labels(Of::Chat(1)), ["Answer"]);
        assert_eq!(labels(Of::Chat(2)), ["Stop"]);
        assert_eq!(labels(Of::Chat(3)), ["Changes", "Mark as done"]);
        assert!(labels(Of::Chat(4)).is_empty());
        // Asleep until its limit resets: nothing runs that could be stopped.
        assert!(labels(Of::Chat(5)).is_empty());
        assert_eq!(labels(Of::Goal(7)), ["Raise to $9.00 and go on"]);
        assert_eq!(labels(Of::Goal(8)), ["Open PR", "Changes"]);
    }

    /// The files are read where the question stands: its button only goes there.
    #[test]
    fn a_question_about_files_is_opened_and_not_answered() {
        let mut m = model();
        let live = Arc::make_mut(m.live.as_mut().unwrap());
        live.crews[0].goals[0].goal.note = Some(mellifer_core::asks::START_NOTE.into());
        let fleet = Arc::make_mut(m.fleet.as_mut().unwrap());
        let ask = json!({"id": "start-1", "session": 4, "agent": "claude", "kind": "other",
            "command": "evil", "choices": [{"id": "allow", "name": "Allow these files",
            "means": "unclear"}, {"id": "no", "name": "Don't start", "means": "no"}]});
        fleet.questions = vec![serde_json::from_value(ask).unwrap()];
        let all = super::live(&m, away::now());
        for o in [Of::Goal(7), Of::Chat(4)] {
            let s = of(&all, o);
            assert_eq!(s.card.lane, Lane::Needs, "{o:?}");
            let a = acts(s);
            let open = matches!(&a[..], [(l, Act::Open)] if l.as_ref() == "Answer");
            assert!(open, "{o:?}");
        }
    }

    #[test]
    fn a_card_says_what_its_chat_does() {
        let all = live(&model(), away::now());
        let line = |id| of(&all, Of::Chat(id)).line.as_str();
        assert_eq!(line(1), "words");
        assert_eq!(line(2), "Running cargo test");
        assert_eq!(line(5), "Asleep until the usage limit resets");
    }

    #[test]
    fn it_counts_what_the_inbox_counts() {
        let m = model();
        let all = live(&m, away::now());
        let waits = all
            .iter()
            .filter(|s| matches!(s.card.lane, Lane::Needs | Lane::Review))
            .count();
        assert_eq!(waits, away::items(&m).len());
    }

    #[test]
    fn facts_leave_out_what_is_not_known() {
        let mut k = demo(NOW).remove(0).card;
        assert_eq!(facts(&k, NOW), "6 min · $0.84");
        k.files = 1;
        assert_eq!(facts(&k, NOW), "6 min · 1 file · $0.84");
        // Codex reports no cost.
        (k.files, k.cost_usd) = (0, 0.);
        k.agent = Some(mellifer_core::Agent::Codex);
        assert_eq!(facts(&k, NOW), "6 min");
    }

    fn on_screen(cx: &mut gpui::TestAppContext) -> (Entity<MainView>, gpui::VisualTestContext) {
        cx.update(crate::components);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let b = crate::live::Backend::showing(model());
            let mut v = MainView::new(b, window, cx);
            v.page = super::super::Page::Board;
            v
        });
        cx.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(900.)));
        for _ in 0..4 {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        let cx = cx.clone();
        (view, cx)
    }

    fn click(cx: &mut gpui::VisualTestContext, what: &'static str) {
        let at = cx.debug_bounds(what).expect("it is on screen").center();
        cx.simulate_click(at, Default::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_click_on_a_card_opens_its_chat(cx: &mut gpui::TestAppContext) {
        let (view, mut cx) = on_screen(cx);
        click(&mut cx, "board-chat-4");
        view.read_with(&cx, |v, _| {
            assert_eq!(v.page, super::super::Page::Session);
            assert_eq!(v.model.selected.as_deref(), Some("chat:4"));
        });
    }

    #[gpui::test]
    fn done_moves_the_card_and_stays_on_the_board(cx: &mut gpui::TestAppContext) {
        let (view, mut cx) = on_screen(cx);
        let lane_of = |v: &MainView| of(&live(&v.model, away::now()), Of::Chat(3)).card.lane;
        view.read_with(&cx, |v, _| assert_eq!(lane_of(v), Lane::Review));
        click(&mut cx, "board-chat-3-1");
        view.read_with(&cx, |v, _| {
            assert_eq!(v.page, super::super::Page::Board);
            assert_eq!(lane_of(v), Lane::Done);
        });
    }
}
