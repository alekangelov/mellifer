//! Tool calls in a row as one line (Settings › Chats › Tool calls), and the
//! edge of the sidebar that sets its width.

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_ui::{c, color::*, dn, icon, px, rd, text};
use serde_json::json;

use crate::model::{FeedItem, ToolState};
use crate::prefs;
use crate::view::{MainView, clipped};

/// The tool calls in a row that `ix` is one of: from, to. `None` for one by
/// itself, which is one line already.
fn run(feed: &[FeedItem], ix: usize) -> Option<(usize, usize)> {
    let tool = |i: &usize| matches!(feed.get(*i), Some(FeedItem::Tool { .. }));
    if !tool(&ix) {
        return None;
    }
    let from = (0..=ix).rev().take_while(tool).last()?;
    let to = (ix..feed.len()).take_while(tool).last()? + 1;
    (to - from > 1).then_some((from, to))
}

/// "Read, Bash": each tool once, in the order they came.
fn names(calls: &[FeedItem]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for it in calls {
        if let FeedItem::Tool { name, .. } = it
            && !out.contains(&name.as_str())
        {
            out.push(name);
        }
    }
    out.join(", ")
}

fn failed(calls: &[FeedItem]) -> usize {
    let bad = |i: &&FeedItem| {
        matches!(
            i,
            FeedItem::Tool {
                state: ToolState::Failed,
                ..
            }
        )
    };
    calls.iter().filter(bad).count()
}

/// What to draw for tool call `ix` of a chat.
pub struct Fold {
    /// The line for all of them, at the first one.
    pub head: Option<AnyElement>,
    /// The call itself is not drawn.
    pub shut: bool,
}

pub fn at(v: &MainView, feed: &[FeedItem], ix: usize, cx: &mut Context<MainView>) -> Option<Fold> {
    if !prefs::TOOLS.is("folded") {
        return None;
    }
    let (from, to) = run(feed, ix)?;
    let key = (v.model.selected.clone().unwrap_or_default(), from);
    let shut = !v.pages.settings.unfolded.contains(&key);
    if ix > from {
        return Some(Fold { head: None, shut });
    }
    let calls = &feed[from..to];
    let bad = failed(calls);
    // While one runs, say which; the end of the feed shows it too.
    let now = calls.iter().find_map(|i| match i {
        FeedItem::Tool {
            state: ToolState::Running,
            name,
            target,
            ..
        } => Some(format!("{name} {target}")),
        _ => None,
    });
    let head = div()
        .id(("steps", from))
        .h(dn(28.))
        .px(px(16.))
        .rounded(rd(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .child(div().w(px(14.)).flex().justify_center().child(icon(
            if shut {
                "chevron-right"
            } else {
                "chevron-down"
            },
            11.,
            MUTE,
        )))
        .child(
            text(format!("{} steps", calls.len()), 13., INK2)
                .font_weight(FontWeight::MEDIUM)
                .flex_none(),
        )
        .child(clipped(text(now.unwrap_or_else(|| names(calls)), 13., MUTE)).flex_1())
        .when(bad > 0, |d| {
            d.child(text(format!("{bad} failed"), 12., RED).flex_none())
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let open = &mut this.pages.settings.unfolded;
            if !open.remove(&key) {
                open.insert(key.clone());
            }
            cx.notify();
        }))
        .into_any_element();
    Some(Fold {
        head: Some(head),
        shut,
    })
}

// ------------------------------------------------------- the sidebar's edge

/// The sidebar's width, also while its edge is dragged.
pub fn sidebar_width(v: &MainView) -> f32 {
    v.pages
        .settings
        .edge
        .unwrap_or(prefs::SIDEBAR_WIDTH.num() as f32)
}

pub fn on_right() -> bool {
    prefs::SIDEBAR_SIDE.is("right")
}

/// The width the mouse at `x` of `all` asks for, all in design sizes.
fn width_at(x: f32, all: f32, right: bool) -> f32 {
    let w = if right {
        all - x
    } else {
        x - crate::view::RAIL_W
    };
    w.clamp(180., 440.).round()
}

/// A strip along the edge, wider than its line to be easy to grab. It stays
/// inside the sidebar: what is next to it would lie on top.
pub fn edge(cx: &mut Context<MainView>) -> impl IntoElement + use<> {
    div()
        .id("sidebar-edge")
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(5.))
        .map(|d| match on_right() {
            true => d.left_0(),
            false => d.right_0(),
        })
        .cursor_col_resize()
        .occlude()
        .hover(|s| s.bg(c(LINE2)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                if ev.click_count > 1 {
                    if let Err(e) = prefs::reset(&[&prefs::SIDEBAR_WIDTH]) {
                        crate::toast::error(this, e);
                    }
                } else {
                    this.pages.settings.edge = Some(sidebar_width(this));
                }
                cx.notify();
            }),
        )
}

/// While the edge is dragged: takes the mouse wherever it goes.
pub fn dragging(v: &MainView, cx: &mut Context<MainView>) -> Option<impl IntoElement + use<>> {
    v.pages.settings.edge?;
    Some(
        div()
            .id("edge-drag")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .cursor_col_resize()
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, window, cx| {
                if ev.pressed_button != Some(MouseButton::Left) {
                    return drop_edge(this, cx);
                }
                let z = mellifer_ui::zoom();
                let all = f32::from(window.viewport_size().width) / z;
                let w = width_at(f32::from(ev.position.x) / z, all, on_right());
                this.pages.settings.edge = Some(w);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| drop_edge(this, cx)),
            ),
    )
}

fn drop_edge(v: &mut MainView, cx: &mut Context<MainView>) {
    if let Some(w) = v.pages.settings.edge.take()
        && let Err(e) = prefs::set(&prefs::SIDEBAR_WIDTH, json!(w as i64))
    {
        crate::toast::error(v, e);
    }
    cx.notify();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, state: ToolState) -> FeedItem {
        FeedItem::Tool {
            state,
            name: name.into(),
            target: "".into(),
            meta: "".into(),
        }
    }

    #[test]
    fn tool_calls_in_a_row_belong_together() {
        let feed = [
            FeedItem::User("go".into()),
            tool("Read", ToolState::Ok),
            tool("Bash", ToolState::Failed),
            tool("Read", ToolState::Ok),
            FeedItem::Prose("so".into()),
            tool("Edit", ToolState::Ok),
        ];
        assert_eq!(run(&feed, 0), None);
        for ix in 1..4 {
            assert_eq!(run(&feed, ix), Some((1, 4)));
        }
        assert_eq!(run(&feed, 5), None);
        assert_eq!(run(&feed, 9), None);
        assert_eq!(names(&feed[1..4]), "Read, Bash");
        assert_eq!(failed(&feed[1..4]), 1);
    }

    #[test]
    fn the_edge_follows_the_mouse_within_reason() {
        assert_eq!(width_at(348., 1400., false), 300.);
        assert_eq!(width_at(1100., 1400., true), 300.);
        assert_eq!(width_at(0., 1400., false), 180.);
        assert_eq!(width_at(0., 1400., true), 440.);
    }
}
