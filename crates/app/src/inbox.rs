//! The inbox: everything that needs the user, in one list. What is on it is
//! worked out by `mellifer_core::attention`, the same as for `mellifer inbox`.

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, Size, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use mellifer_core::attention::{Group, Item, Kind};
use mellifer_ui::{Dot, c, color::*, display, kbd, motion, px, rd, text};

use crate::away::{self, items, span};
use crate::overlay::{Overlay, scrim};
use crate::view::MainView;

/// Open it, or close it if it is open.
pub fn open(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if v.overlay == Overlay::Inbox {
        v.close_overlay(window, cx);
        return;
    }
    v.pages.menu = None;
    v.form = None;
    v.overlay = Overlay::Inbox;
    v.palette_sel = 0;
    v.palette_scroll.set_offset(Default::default());
    // A text box must not get the arrows.
    v.focus_page(window, cx);
    cx.notify();
}

fn pick(v: &mut MainView, i: &Item, window: &mut Window, cx: &mut Context<MainView>) {
    let to = away::target(&v.model, i);
    v.close_overlay(window, cx);
    away::open(v, to, cx);
}

/// A key while the inbox is open. Returns whether it was used.
pub fn key(v: &mut MainView, key: &str, window: &mut Window, cx: &mut Context<MainView>) -> bool {
    if v.overlay != Overlay::Inbox {
        return false;
    }
    let all = items(&v.model);
    let last = all.len().saturating_sub(1);
    let sel = v.palette_sel.min(last);
    match key {
        "down" | "j" => v.palette_sel = if sel == last { 0 } else { sel + 1 },
        "up" | "k" => v.palette_sel = if sel == 0 { last } else { sel - 1 },
        "enter" => {
            if let Some(i) = all.get(sel) {
                pick(v, i, window, cx);
            }
        }
        "i" => v.close_overlay(window, cx),
        "escape" => return false,
        // Nothing under it gets a letter.
        _ => return key.chars().count() == 1,
    }
    v.palette_scroll
        .scroll_to_item(child_index(&all, v.palette_sel));
    cx.notify();
    true
}

/// Where item `sel` is among the list's children, which have headings.
fn child_index(items: &[Item], sel: usize) -> usize {
    let mut groups: Vec<Group> = items.iter().take(sel + 1).map(|i| i.kind.group()).collect();
    let own = groups.last().copied();
    // The first of a group brings its heading along.
    let first = sel == 0 || groups.get(sel - 1).copied() != own;
    groups.dedup();
    (sel + groups.len()).saturating_sub(usize::from(first))
}

fn heading(g: Group) -> &'static str {
    match g {
        Group::Blocked => "Waiting for you",
        Group::Review => "Ready to look at",
        Group::Info => "Good to know",
    }
}

fn dot(k: Kind) -> Dot {
    match k {
        Kind::GoalFailed | Kind::ChatFailed => Dot::Red,
        k if k.group() == Group::Blocked => Dot::Needs,
        k if k.group() == Group::Review => Dot::Done,
        _ => Dot::Paused,
    }
}

/// What it says under the name, without repeating what the link does.
fn words(i: &Item) -> String {
    match i.kind {
        Kind::PrReady => "The pull request is ready".into(),
        _ => away::said(i),
    }
}

pub fn render(v: &MainView, vp: Size<Pixels>, cx: &mut Context<MainView>) -> AnyElement {
    let all = items(&v.model);
    let sel = v.palette_sel.min(all.len().saturating_sub(1));
    let chats = all.iter().any(|i| i.chat_id.is_some());
    let mut list = div()
        .id("inbox-list")
        .max_h(vp.height * 0.62)
        .overflow_y_scroll()
        .track_scroll(&v.palette_scroll)
        .px(px(8.))
        .pb(px(8.))
        .flex()
        .flex_col();
    let mut last = None;
    for (ix, i) in all.iter().enumerate() {
        let group = i.kind.group();
        if last.replace(group) != Some(group) {
            list = list.child(
                text(heading(group), 12., DIM)
                    .font_weight(FontWeight::MEDIUM)
                    .flex_none()
                    .px(px(12.))
                    .pt(px(if ix == 0 { 4. } else { 14. }))
                    .pb(px(4.)),
            );
        }
        let item = i.clone();
        list = list.child(
            away::row(("inbox", ix), dot(i.kind), false)
                .when(ix == sel, |d| d.bg(mellifer_ui::selected()))
                .child(away::lines(&i.title, &words(i), &i.place, false, 2))
                .child(
                    text(span(i.age_secs), 12., DIM)
                        .flex_none()
                        .line_height(px(20.))
                        .whitespace_nowrap(),
                )
                .on_mouse_move(cx.listener(move |v, _, _, cx| {
                    if v.palette_sel != ix {
                        v.palette_sel = ix;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                    pick(v, &item, window, cx);
                })),
        );
    }
    if all.is_empty() {
        list = list.child(
            div()
                .py(px(44.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .child(text("Nothing needs you", 15., INK).font_weight(FontWeight::MEDIUM))
                .child(text(
                    "Answers you haven’t read and goals that wait show up here.",
                    13.,
                    MUTE,
                )),
        );
    }
    let w = px(620.).min(vp.width - px(32.));
    let sheet = mellifer_ui::float()
        .id("inbox")
        .absolute()
        .left((vp.width - w) / 2.)
        .top(vp.height * 0.13)
        .w(w)
        .overflow_hidden()
        .flex()
        .flex_col()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .h(px(52.))
                .pl(px(20.))
                .pr(px(12.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .child(
                    text("Inbox", 17., INK)
                        .font_family(display())
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(div().flex_1())
                .when(chats, |d| {
                    d.child(
                        div()
                            .id("inbox-read")
                            .h(px(28.))
                            .px(px(10.))
                            .rounded(rd(7.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(mellifer_ui::hover()))
                            .active(|s| s.bg(mellifer_ui::pressed()))
                            .child(text("Mark chats read", 13., INK2))
                            .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                                away::see_all(v);
                                cx.notify();
                            })),
                    )
                })
                .child(kbd("Esc")),
        )
        .child(div().h(px(1.)).bg(c(FLOAT_LINE)).mb(px(8.)))
        .child(list);
    let sheet = motion::pop(sheet, "inbox-in", 16.);
    motion::fade(scrim(vp, cx).child(sheet), "scrim-in").into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::attention::NextStep;

    fn item(kind: Kind, reason: &str) -> Item {
        Item {
            kind,
            place: "shop".into(),
            crew_id: None,
            goal_id: 0,
            chat_id: Some(1),
            title: "x".into(),
            reason: reason.into(),
            age_secs: 0,
            next: NextStep::ReadChat { chat_id: 1 },
        }
    }

    #[test]
    fn scrolling_counts_the_headings() {
        let all = [
            Kind::ChatAsks,
            Kind::ChatFailed,
            Kind::ChatDone,
            Kind::ChatDone,
        ]
        .map(|k| item(k, ""));
        let at: Vec<usize> = (0..4).map(|i| child_index(&all, i)).collect();
        // Children: heading, 0, 1, heading, 2, 3.
        assert_eq!(at, [0, 2, 3, 5]);
        assert_eq!(child_index(&[], 0), 0);
    }

    #[test]
    fn words_start_like_a_sentence() {
        assert_eq!(
            words(&item(Kind::ChatFailed, "failed: no space")),
            "Failed: no space"
        );
        assert_eq!(words(&item(Kind::ChatDone, "")), "Finished");
        assert_eq!(
            words(&item(Kind::PrReady, "PR ready: https://x")),
            "The pull request is ready"
        );
    }
}
