//! The audit page. Reference: docs/screenshots/prototype-audit.png.
//!
//! Demo: the prototype's `AUD` rows. Live: every crew's check-ins, newest
//! first, as the record of what people and agents did. A row opens to its
//! full text, and Export writes what is listed to a CSV file.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_core::{Author, CheckIn};
use mellifer_protocol::{StatusResult, method};
use mellifer_ui::{BtnKind, avatar, button, button_sm, c, color::*, mono, px, rd, text, ts};

use super::{Page, empty, empty_with, hhmm, kpi, kpis, rank, seg, top};
use crate::live::Command;
use crate::model::Reply;
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// Index into `FILTERS`.
    filter: usize,
    /// Live: the check-in whose row is open.
    open: Option<i64>,
    /// Live: how many times "Show more" was clicked.
    more: usize,
    /// Live: every crew's check-ins so far, by id.
    log: RefCell<Log>,
    /// Live: when the crews were last asked for new check-ins.
    asked: Cell<Option<Instant>>,
}

const FILTERS: [&str; 6] = ["All", "People", "Bots", "Secrets", "Merges", "Policy"];
/// Live there is no secret broker or policy file, so nothing to filter by.
const FILTERS_LIVE: [&str; 4] = ["All", "People", "Bots", "Merges"];
/// The [`FILTERS`] index of each of [`FILTERS_LIVE`].
const LIVE_IX: [usize; 4] = [0, 1, 2, 4];

/// Rows drawn before "Show more", and added by it.
const PAGE_ROWS: usize = 200;
/// How often the open page asks for new check-ins.
const ASK_EVERY: Duration = Duration::from_secs(5);

/// The crews' check-ins, collected from `chat.list` answers.
#[derive(Default)]
struct Log {
    all: BTreeMap<i64, CheckIn>,
    /// The newest id answered for each crew.
    last: HashMap<String, i64>,
}

impl Log {
    /// Take in one crew's answer (oldest first). Cheap when it is already in.
    fn absorb(&mut self, crew: &str, answer: &serde_json::Value) {
        let newest = answer
            .as_array()
            .and_then(|a| a.last())
            .and_then(|c| c["id"].as_i64());
        let Some(newest) = newest else { return };
        if self.last.get(crew).is_some_and(|l| *l >= newest) {
            return;
        }
        if let Ok(v) = serde_json::from_value::<Vec<CheckIn>>(answer.clone()) {
            self.last.insert(crew.to_string(), newest);
            self.all.extend(v.into_iter().map(|c| (c.id, c)));
        }
    }
}

fn log_tag(crew: &str) -> String {
    format!("audit:{crew}")
}

/// Take in the answers so far and, every [`ASK_EVERY`], ask each crew for
/// what came after them. Returns the first failure.
fn refresh(v: &MainView) -> Option<String> {
    let s = v.model.live.as_deref()?;
    let st = &v.pages.audit;
    let mut log = st.log.borrow_mut();
    for c in &v.model.checkins {
        log.all.entry(c.id).or_insert_with(|| c.clone());
    }
    let mut err = None;
    for cv in &s.crews {
        let crew = &cv.crew.name;
        match v.model.replies.get(&log_tag(crew)) {
            Some(Reply::Ok(a)) => log.absorb(crew, a),
            Some(Reply::Err(e)) if err.is_none() => err = Some(format!("{crew}: {e}")),
            _ => {}
        }
    }
    if st.asked.get().is_none_or(|t| t.elapsed() >= ASK_EVERY) {
        st.asked.set(Some(Instant::now()));
        for cv in &s.crews {
            let crew = &cv.crew.name;
            v.backend.send(Command::Rpc {
                tag: log_tag(crew),
                method: method::CHAT_LIST.into(),
                params: serde_json::json!({
                    "crew": crew,
                    "after_id": log.last.get(crew).copied().unwrap_or(0),
                    "limit": 1000,
                }),
            });
        }
    }
    err
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cat {
    Person,
    Bot,
    Secret,
    Merge,
    Policy,
}

#[derive(Debug, Clone, PartialEq)]
struct Row {
    time: String,
    who: String,
    bot: bool,
    cat: Cat,
    what: String,
    place: String,
    /// Live: the check-in behind the row.
    src: Option<Src>,
}

#[derive(Debug, Clone, PartialEq)]
struct Src {
    id: i64,
    at: i64,
    /// The whole check-in; `what` is its first line.
    full: String,
}

impl Row {
    /// The prototype's filter: the seg value matches the kind or the category.
    fn shown(&self, filter: usize) -> bool {
        match filter {
            0 => true,
            1 => !self.bot || self.cat == Cat::Person,
            2 => self.bot || self.cat == Cat::Bot,
            3 => self.cat == Cat::Secret,
            4 => self.cat == Cat::Merge,
            5 => self.cat == Cat::Policy,
            _ => false,
        }
    }
}

fn demo() -> Vec<Row> {
    let r = |time: &str, who: &str, bot: bool, cat: Cat, what: &str, place: &str| Row {
        time: time.into(),
        who: who.into(),
        bot,
        cat,
        what: what.into(),
        place: place.into(),
        src: None,
    };
    let mut v = vec![
        r(
            "09:12",
            "Mira",
            false,
            Cat::Policy,
            "Required two approvers for aws-prod",
            "policy.yaml",
        ),
        r(
            "09:40",
            "review-bot",
            true,
            Cat::Bot,
            "Flagged 2 risky lines in #415",
            "api-server",
        ),
        r(
            "10:02",
            "Alek",
            false,
            Cat::Secret,
            "Approved stripe-test once for fix-auth-redirect",
            "api-server",
        ),
        r(
            "10:31",
            "deps-bot",
            true,
            Cat::Merge,
            "Merged #411: bump undici to 6.21",
            "api-server",
        ),
        r(
            "11:05",
            "flaky-bot",
            true,
            Cat::Bot,
            "Proved orders.spec.ts stable over 50 runs",
            "api-server",
        ),
        r(
            "11:48",
            "Jonas",
            false,
            Cat::Person,
            "Sent back #413: missing test",
            "web",
        ),
        r(
            "12:20",
            "eval-bot",
            true,
            Cat::Secret,
            "Asked for s3://acme-evals write access",
            "ml-evals",
        ),
        r(
            "13:02",
            "Sara",
            false,
            Cat::Policy,
            "Turned off \"merge on its own\" for eval-bot",
            "ML crew",
        ),
    ];
    v.reverse();
    v
}

fn is_merge(text: &str) -> bool {
    // The daemon's closing check-in for a goal (see daemon/src/merge.rs):
    // "Goal #N is ready for review: <url>" or "Goal #N is merged on branch …".
    // Progress lines like "Merging into …" are not merges.
    let first = text.lines().next().unwrap_or("");
    first.starts_with("Goal #")
        && (first.contains(" is ready for review") || first.contains(" is merged on branch"))
}

fn author_name(a: Author) -> &'static str {
    match a {
        Author::You => "You",
        Author::Lead => "Lead",
        Author::Crew => "Crew",
    }
}

/// Check-ins, newest first, as audit rows.
fn live_rows(checkins: &[CheckIn], live: Option<&StatusResult>) -> Vec<Row> {
    let mut v: Vec<&CheckIn> = checkins.iter().collect();
    v.sort_by(|a, b| b.at.cmp(&a.at).then(b.id.cmp(&a.id)));
    v.into_iter()
        .map(|ci| {
            let bot = ci.author != Author::You;
            let place = live
                .and_then(|s| s.crews.iter().find(|cv| cv.crew.id == ci.crew_id))
                .map(|cv| cv.crew.name.clone())
                .unwrap_or_else(|| format!("crew {}", ci.crew_id));
            Row {
                time: day_time(ci.at),
                who: author_name(ci.author).into(),
                bot,
                cat: if is_merge(&ci.text) {
                    Cat::Merge
                } else if bot {
                    Cat::Bot
                } else {
                    Cat::Person
                },
                what: ci.text.lines().next().unwrap_or("").trim().to_string(),
                place,
                src: Some(Src {
                    id: ci.id,
                    at: ci.at,
                    full: ci.text.trim().to_string(),
                }),
            }
        })
        .collect()
}

/// "09:12" today, "Dec 24 09:12" before that.
fn day_time(at: i64) -> String {
    if at >= start_of_today() {
        return hhmm(at);
    }
    jiff::Timestamp::from_second(at)
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%b %-d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// The first web link in `t`: a goal's pull request.
fn link(t: &str) -> Option<String> {
    t.split_whitespace()
        .map(|w| w.trim_matches(|c: char| "()<>[]`'\",.;".contains(c)))
        .find(|w| super::is_web_url(w))
        .map(str::to_string)
}

/// `rows` as CSV. Cells a spreadsheet would run as a formula get a leading
/// quote: agents wrote some of this text.
fn csv(rows: &[&Row]) -> String {
    let cell = |s: &str| {
        let s = if s.starts_with(['=', '+', '-', '@']) {
            format!("'{s}")
        } else {
            s.to_string()
        };
        format!("\"{}\"", s.replace('"', "\"\""))
    };
    let mut out = String::from("time,who,kind,crew,text\r\n");
    for r in rows {
        let (time, full) = match &r.src {
            Some(s) => (
                jiff::Timestamp::from_second(s.at)
                    .map(|t| t.to_string())
                    .unwrap_or_default(),
                s.full.as_str(),
            ),
            None => (r.time.clone(), r.what.as_str()),
        };
        let kind = format!("{:?}", r.cat).to_lowercase();
        let line = [time.as_str(), &r.who, &kind, &r.place, full].map(cell);
        out.push_str(&line.join(","));
        out.push_str("\r\n");
    }
    out
}

/// Ask where to put it, then write the listed rows there.
fn export(v: &mut MainView, cx: &mut Context<MainView>) {
    let data = {
        let log = v.pages.audit.log.borrow();
        let all: Vec<CheckIn> = log.all.values().cloned().collect();
        let rows = live_rows(&all, v.model.live.as_deref());
        let filter = v.pages.audit.filter;
        csv(&rows.iter().filter(|r| r.shown(filter)).collect::<Vec<_>>())
    };
    let home = mellifer_sys::user_home().unwrap_or_else(|| ".".into());
    let dir = Some(home.join("Downloads"))
        .filter(|d| d.is_dir())
        .unwrap_or(home);
    let name = format!(
        "mellifer-audit-{}.csv",
        jiff::Zoned::now().strftime("%Y-%m-%d")
    );
    let picked = cx.prompt_for_new_path(&dir, Some(&name));
    cx.spawn(async move |this, cx| {
        let msg = match picked.await {
            Ok(Ok(Some(p))) => match std::fs::write(&p, data) {
                Ok(()) => Ok(format!("Saved {}", mellifer_sys::tilde(&p))),
                Err(e) => Err(format!("Couldn't write {}: {e}", mellifer_sys::tilde(&p))),
            },
            // Cancelled.
            Ok(Ok(None)) | Err(_) => return,
            Ok(Err(e)) => Err(format!("Couldn't open the save window: {e}")),
        };
        let _ = this.update(cx, |this, cx| {
            match msg {
                Ok(m) => crate::toast::push(this, m),
                Err(m) => crate::toast::error(this, m),
            }
            cx.notify();
        });
    })
    .detach();
}

/// Local midnight, as a unix timestamp.
pub(crate) fn start_of_today() -> i64 {
    jiff::Zoned::now()
        .start_of_day()
        .map(|z| z.timestamp().as_second())
        .unwrap_or(0)
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.audit;
    let filter = st.filter;
    let demo_mode = v.model.demo;
    let err = if demo_mode { None } else { refresh(v) };
    let (rows, tiles) = if demo_mode {
        let rows = demo();
        let bots = rows.iter().filter(|r| r.bot).count() + 148;
        let pol = rows.iter().filter(|r| r.cat == Cat::Policy).count();
        let tiles = vec![
            kpi("Actions today", (rows.len() + 212).to_string(), None),
            kpi("By bots", bots.to_string(), None),
            kpi("Secret uses", "212", None),
            kpi("Policy changes", pol.to_string(), None),
        ];
        (rows, tiles)
    } else {
        let live = v.model.live.as_deref();
        let all: Vec<CheckIn> = st.log.borrow().all.values().cloned().collect();
        let rows = live_rows(&all, live);
        let today = start_of_today();
        let today_ci: Vec<&CheckIn> = all.iter().filter(|c| c.at >= today).collect();
        let bots = today_ci.iter().filter(|c| c.author != Author::You).count();
        let merges = rows.iter().filter(|r| r.cat == Cat::Merge).count();
        let goals: usize = live
            .map(|s| s.crews.iter().map(|c| c.goals.len()).sum())
            .unwrap_or(0);
        let tiles = vec![
            kpi("Actions today", today_ci.len().to_string(), None),
            kpi("By bots", bots.to_string(), None),
            kpi("Merges", merges.to_string(), None),
            kpi("Recent goals", goals.to_string(), None),
        ];
        (rows, tiles)
    };
    let shown: Vec<&Row> = rows.iter().filter(|r| r.shown(filter)).collect();

    let right = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(if demo_mode {
            seg("au-seg", &FILTERS, filter, 26., cx, |this, i| {
                this.pages.audit.filter = i
            })
        } else {
            let on = LIVE_IX.iter().position(|i| *i == filter).unwrap_or(0);
            seg("au-seg", &FILTERS_LIVE, on, 26., cx, |this, i| {
                let st = &mut this.pages.audit;
                st.filter = LIVE_IX[i];
                st.more = 0;
            })
        })
        .when(demo_mode, |d| {
            d.child(button_sm(BtnKind::Default).child("Export"))
        })
        .when(!demo_mode && !shown.is_empty(), |d| {
            d.child(
                button_sm(BtnKind::Default)
                    .id("au-export")
                    .cursor_pointer()
                    .child("Export")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| export(this, cx))),
            )
        });

    // Older days carry their date.
    let time_w = if demo_mode { 99. } else { 135. };
    let limit = PAGE_ROWS * (st.more + 1);
    let left = shown.len().saturating_sub(limit);
    let body = if shown.is_empty() {
        let el = if demo_mode {
            empty("Nothing matches", "No actions match this filter.")
        } else if v.model.live.is_none() {
            empty_with(
                "Not connected yet",
                "Can't reach Mellifer's background service, so there is nothing to show.",
                super::retry_button(cx),
            )
        } else if rows.is_empty() {
            empty_with(
                "Nothing logged yet",
                "Give a crew a goal. Its plans, finished tasks and merges show up here.",
                button(BtnKind::Primary)
                    .id("au-goal")
                    .cursor_pointer()
                    .child("New goal")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        crate::forms::new_goal(this, window, cx)
                    })),
            )
        } else {
            empty_with(
                "Nothing matches",
                "No actions match this filter.",
                button(BtnKind::Default)
                    .id("au-all")
                    .cursor_pointer()
                    .child("Show all")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.pages.audit.filter = 0;
                        cx.notify();
                    })),
            )
        };
        div().flex_1().min_h(px(320.)).flex().child(el)
    } else {
        div()
            .bg(c(RAI))
            .rounded(rd(14.))
            .border_1()
            .border_color(c(LINE))
            .py(px(16.))
            .px(px(18.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .pb(px(8.))
                    .child(head("Time", Some(time_w)))
                    .child(head("Who", Some(195.)))
                    .child(head("What", None))
                    .child(head("Where", Some(180.))),
            )
            .children(
                shown
                    .iter()
                    .take(limit)
                    .map(|r| live_or_demo_row(r, time_w, st.open, cx)),
            )
            .when(left > 0, |d| {
                d.child(
                    div().pt(px(12.)).flex().justify_center().child(
                        button_sm(BtnKind::Default)
                            .id("au-more")
                            .cursor_pointer()
                            .child(format!("Show more ({left} older)"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.pages.audit.more += 1;
                                cx.notify();
                            })),
                    ),
                )
            })
    };

    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(top(
            "Audit log",
            Some(SharedString::from(if v.model.demo {
                "Every action by a person or a bot, kept for 1 year"
            } else {
                "Every check-in by you, a lead or a crew. Click one to read it all."
            })),
            right,
        ))
        .child(
            rank("audit-body")
                .children(kpis(tiles))
                .when_some(err, |d, e| {
                    d.child(
                        text(format!("Couldn't read all of the log. {e}"), 13., RED)
                            .line_height(ts(19.)),
                    )
                })
                .child(body),
        )
        .into_any_element()
}

fn head(t: &str, w: Option<f32>) -> Div {
    let d = text(t.to_string(), 12.5, DIM)
        .px(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap();
    match w {
        Some(w) => d.w(px(w)).flex_none(),
        None => d.flex_1().min_w_0(),
    }
}

/// A row; live, clicking it opens the whole check-in under it.
fn live_or_demo_row(
    r: &Row,
    time_w: f32,
    open: Option<i64>,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let Some(src) = &r.src else {
        return row(r, time_w).into_any_element();
    };
    let id = src.id;
    let is_open = open == Some(id);
    let head = row(r, time_w)
        .id(("au-row", id as usize))
        .cursor_pointer()
        .hover(|h| h.bg(mellifer_ui::hover()))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let o = &mut this.pages.audit.open;
            *o = (*o != Some(id)).then_some(id);
            cx.notify();
        }));
    if !is_open {
        return head.into_any_element();
    }
    let crew = format!("crew:{}", r.place);
    let mut acts = div().flex().gap(px(8.)).mt(px(10.)).child(
        button_sm(BtnKind::Default)
            .id("au-crew")
            .cursor_pointer()
            .child("Open crew")
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.go(Page::Session, cx);
                this.select(crew.clone(), cx);
            })),
    );
    if let Some(u) = link(&src.full) {
        acts = acts.child(
            button_sm(BtnKind::Default)
                .id("au-link")
                .cursor_pointer()
                .child("Open link")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| super::open_web_url(&u, cx))),
        );
    }
    div()
        .flex()
        .flex_col()
        .child(head)
        .child(
            div()
                .pl(px(time_w + 10.))
                .pr(px(10.))
                .pb(px(14.))
                .flex()
                .flex_col()
                .children(
                    src.full
                        .lines()
                        .map(|l| text(l.to_string(), 13.5, INK2).min_h(px(20.))),
                )
                .child(acts),
        )
        .into_any_element()
}

fn row(r: &Row, time_w: f32) -> Div {
    let initial: SharedString = if r.bot && r.who.ends_with("-bot") {
        "B".into()
    } else {
        r.who
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_default()
            .into()
    };
    let av = avatar(initial, 22., false)
        .text_size(ts(10.))
        .when(r.bot, |d| d.bg(c(SAGEB)).text_color(c(SAGE)));
    div()
        .flex()
        .items_start()
        .border_t_1()
        .border_color(c(LINE))
        .child(
            text(r.time.clone(), 13.5, DIM)
                .font_family(mono())
                .w(px(time_w))
                .flex_none()
                .p(px(10.)),
        )
        .child(
            div()
                .w(px(195.))
                .flex_none()
                .p(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(av)
                .child(
                    text(r.who.clone(), 13.5, INK2)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                ),
        )
        .child(
            text(r.what.clone(), 13.5, INK2)
                .flex_1()
                .min_w_0()
                .p(px(10.))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
        .child(
            text(r.place.clone(), 13.5, MUTE)
                .font_family(mono())
                .w(px(180.))
                .flex_none()
                .p(px(10.))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ci(id: i64, crew: i64, author: Author, text: &str, at: i64) -> CheckIn {
        CheckIn {
            id,
            crew_id: crew,
            goal_id: None,
            author,
            text: text.into(),
            at,
        }
    }

    #[test]
    fn live_rows_are_newest_first_with_first_line_and_categories() {
        let cis = vec![
            ci(1, 7, Author::You, "/goal fix it\nmore", 100),
            ci(2, 7, Author::Lead, "Plan ready: 2 tasks", 200),
            ci(
                3,
                7,
                Author::Crew,
                "Goal #1 is ready for review: https://github.com/o/r/pull/1",
                300,
            ),
        ];
        let rows = live_rows(&cis, None);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].cat, Cat::Merge);
        assert_eq!(rows[1].who, "Lead");
        assert!(rows[1].bot);
        assert_eq!(rows[2].what, "/goal fix it");
        assert_eq!(rows[2].cat, Cat::Person);
        assert_eq!(rows[2].place, "crew 7");
    }

    #[test]
    fn the_log_keeps_each_check_in_once() {
        let j = |ids: &[i64]| {
            serde_json::to_value(
                ids.iter()
                    .map(|i| ci(*i, 1, Author::Lead, "x", *i))
                    .collect::<Vec<_>>(),
            )
            .unwrap()
        };
        let mut l = Log::default();
        l.absorb("web", &j(&[1, 3]));
        l.absorb("web", &j(&[1, 3]));
        l.absorb("web", &j(&[]));
        l.absorb("web", &j(&[4]));
        l.absorb("api", &j(&[2]));
        assert_eq!(l.all.keys().copied().collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!((l.last["web"], l.last["api"]), (4, 2));
    }

    #[test]
    fn csv_quotes_text_and_defuses_formulas() {
        let rows = live_rows(&[ci(1, 7, Author::You, "=1+1, \"hi\"\nmore", 0)], None);
        assert_eq!(
            csv(&rows.iter().collect::<Vec<_>>()),
            "time,who,kind,crew,text\r\n\"1970-01-01T00:00:00Z\",\"You\",\"person\",\"crew 7\",\"'=1+1, \"\"hi\"\"\nmore\"\r\n"
        );
    }

    #[test]
    fn finds_the_pull_request_link() {
        assert_eq!(
            link("Goal #1 is ready for review: https://github.com/o/r/pull/1.").as_deref(),
            Some("https://github.com/o/r/pull/1")
        );
        assert_eq!(link("see file:///etc/passwd"), None);
    }

    #[test]
    fn live_filters_name_the_same_kinds() {
        for (i, name) in FILTERS_LIVE.iter().enumerate() {
            assert_eq!(FILTERS[LIVE_IX[i]], *name);
        }
    }

    #[test]
    fn filters_match_the_prototype() {
        let rows = demo();
        let n = |f| rows.iter().filter(|r| r.shown(f)).count();
        assert_eq!(n(0), 8);
        assert_eq!(n(1), 4);
        assert_eq!(n(2), 4);
        assert_eq!(n(3), 2);
        assert_eq!(n(4), 1);
        assert_eq!(n(5), 2);
        assert!(!is_merge(
            "All 1 task(s) done. Merging into mellifer/goal-5"
        ));
        assert!(!is_merge("Running tests on the merged branch..."));
        assert!(is_merge(
            "Goal #5 is merged on branch mellifer/goal-5, but I didn't open a PR"
        ));
    }
}
