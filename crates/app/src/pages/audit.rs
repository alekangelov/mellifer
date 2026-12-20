//! The audit page. Reference: docs/screenshots/prototype-audit.png.
//!
//! Demo: the prototype's `AUD` rows. Live: the crews' check-ins, newest
//! first, as the record of what people and agents did.

use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::FluentBuilder, px,
};
use mellifer_core::{Author, CheckIn};
use mellifer_protocol::StatusResult;
use mellifer_ui::{BtnKind, avatar, button_sm, c, color::*, mono, text};

use super::{empty, hhmm, rank, seg, top};
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// Index into `FILTERS`.
    filter: usize,
}

const FILTERS: [&str; 6] = ["All", "People", "Bots", "Secrets", "Merges", "Policy"];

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
                time: hhmm(ci.at),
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
            }
        })
        .collect()
}

/// Local midnight, as a unix timestamp.
pub(crate) fn start_of_today() -> i64 {
    jiff::Zoned::now()
        .start_of_day()
        .map(|z| z.timestamp().as_second())
        .unwrap_or(0)
}

fn tile(k: &str, v: String) -> Div {
    div()
        .flex_1()
        .flex_basis(px(0.))
        .min_w_0()
        .bg(c(RAI))
        .rounded(px(14.))
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .child(text(k.to_string(), 13.5, MUTE))
        .child(
            text(v, 26., INK)
                .mt(px(4.))
                .font_weight(FontWeight::SEMIBOLD),
        )
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.audit;
    let filter = st.filter;
    let (rows, tiles) = if v.model.demo {
        let rows = demo();
        let bots = rows.iter().filter(|r| r.bot).count() + 148;
        let pol = rows.iter().filter(|r| r.cat == Cat::Policy).count();
        let tiles = vec![
            tile("Actions today", (rows.len() + 212).to_string()),
            tile("By bots", bots.to_string()),
            tile("Secret uses", "212".into()),
            tile("Policy changes", pol.to_string()),
        ];
        (rows, tiles)
    } else {
        let live = v.model.live.as_deref();
        let rows = live_rows(&v.model.checkins, live);
        let today = start_of_today();
        let today_ci: Vec<&CheckIn> = v.model.checkins.iter().filter(|c| c.at >= today).collect();
        let bots = today_ci.iter().filter(|c| c.author != Author::You).count();
        let merges = rows.iter().filter(|r| r.cat == Cat::Merge).count();
        let goals: usize = live
            .map(|s| s.crews.iter().map(|c| c.goals.len()).sum())
            .unwrap_or(0);
        let tiles = vec![
            tile("Actions today", today_ci.len().to_string()),
            tile("By bots", bots.to_string()),
            tile("Merges", merges.to_string()),
            tile("Goals", goals.to_string()),
        ];
        (rows, tiles)
    };
    let shown: Vec<&Row> = rows.iter().filter(|r| r.shown(filter)).collect();

    let right = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(seg("au-seg", &FILTERS, filter, 26., cx, |this, i| {
            this.pages.audit.filter = i
        }))
        .child(button_sm(BtnKind::Default).child("Export"));

    let body = if shown.is_empty() {
        let (t, b) = if !v.model.demo && rows.is_empty() {
            (
                "Nothing logged yet",
                "Check-ins from your crews show up here: plans, finished tasks, merges and what you said.",
            )
        } else if !v.model.demo && matches!(filter, 3 | 5) {
            (
                "Nothing here in this build",
                "Mellifer has no secret broker or policy file yet, so there are no secret uses or policy changes to log.",
            )
        } else {
            ("Nothing matches", "No actions match this filter.")
        };
        div().flex_1().min_h(px(320.)).flex().child(empty(t, b))
    } else {
        div()
            .bg(c(RAI))
            .rounded(px(14.))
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
                    .child(head("Time", Some(99.)))
                    .child(head("Who", Some(195.)))
                    .child(head("What", None))
                    .child(head("Where", Some(180.))),
            )
            .children(shown.into_iter().map(row))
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
                "Every check-in by you, a lead or a crew"
            })),
            right,
        ))
        .child(
            rank("audit-body")
                .child(div().flex().gap(px(12.)).children(tiles))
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

fn row(r: &Row) -> Div {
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
        .text_size(px(10.))
        .when(r.bot, |d| d.bg(c(SAGEB)).text_color(c(SAGE)));
    div()
        .flex()
        .items_start()
        .border_t_1()
        .border_color(c(LINE))
        .child(
            text(r.time.clone(), 13.5, DIM)
                .font_family(mono())
                .w(px(99.))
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
