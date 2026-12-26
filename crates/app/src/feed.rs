//! The conversation as a list that builds only the messages on screen, however
//! long the chat is. What it knows about the others is their height.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Entity, InteractiveElement, IntoElement,
    ListAlignment, ListState, ParentElement, Pixels, Point, SharedString,
    StatefulInteractiveElement, Styled, div,
};
use gpui_component::text::TextViewState;
use mellifer_ui::{BtnKind, button, color::*, dn, motion, px, text};

use crate::context::RightClick;
use crate::model::FeedItem;
use crate::pages;
use crate::view::{MainView, decision_card, feed_item, retry, space};

/// Built above and below what is on screen, so a flick of the wheel finds it.
const MORE: f32 = 800.;
/// What a message counts for in the scroll range until it was on screen.
const GUESS: f32 = 48.;
/// Parsed messages that are kept, and how many of them around the one drawn
/// last stay when there are more.
const KEEP: usize = 300;
const NEAR: usize = 60;
/// Longer texts are parsed beside the window's thread, so their height is not
/// known in the first frame.
const PARSED_LATER: usize = 4 * 1024;

/// The list of one pane: how far it is scrolled, and what it holds.
#[derive(Clone)]
pub struct Feed {
    list: ListState,
    held: Rc<RefCell<Held>>,
    /// When the user asked for the end.
    asked: Rc<Cell<Option<Instant>>>,
}

struct Text {
    said: SharedString,
    ready: SharedString,
    state: Entity<TextViewState>,
    /// It has had its height once.
    parsed: bool,
}

#[derive(Default)]
struct Held {
    /// Which chat, and everything that changes how tall messages are.
    of: String,
    items: Arc<Vec<FeedItem>>,
    /// Tool calls up to and with each message.
    tools: Vec<usize>,
    /// The first message of the last ones to arrive, and when.
    fresh: Option<(usize, Instant)>,
    texts: HashMap<usize, Text>,
}

impl Default for Feed {
    fn default() -> Feed {
        let list = ListState::new(1, ListAlignment::Top, px(MORE));
        let held = Rc::<RefCell<Held>>::default();
        let h = held.clone();
        list.set_item_measurement_readiness(move |ix, cx| {
            let mut h = h.borrow_mut();
            h.texts.get_mut(&ix).is_none_or(|t| {
                t.parsed |= t.ready.len() <= PARSED_LATER || !t.state.read(cx).is_parsing();
                t.parsed
            })
        });
        let feed = Feed {
            list,
            held,
            asked: Default::default(),
        };
        feed.scroll_to_bottom();
        feed
    }
}

/// Messages of `a` that are not the same in `b`.
fn changed(a: &[FeedItem], b: &[FeedItem]) -> Vec<usize> {
    let both = a.iter().zip(b).enumerate();
    both.filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect()
}

impl Feed {
    /// How far it is scrolled, below zero.
    pub fn offset(&self) -> Point<Pixels> {
        self.list.scroll_px_offset_for_scrollbar()
    }

    pub fn max_offset(&self) -> Point<Pixels> {
        self.list.max_offset_for_scrollbar()
    }

    pub fn set_offset(&self, to: Point<Pixels>) {
        self.list.set_offset_from_scrollbar(to);
    }

    /// Go to message `ix`.
    fn show(&self, ix: usize) {
        self.list.scroll_to(gpui::ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        });
    }

    pub fn scroll_to_bottom(&self) {
        self.list.scroll_to_end();
    }

    /// Go to the end because the user asked. What is there may never have been
    /// on screen and gets its height a few frames later, so it is held a while.
    pub fn go_to_end(&self) {
        self.asked.set(Some(Instant::now()));
        self.scroll_to_bottom();
    }

    /// The user asked for the end a moment ago, and it moved away since.
    pub fn missed_end(&self) -> bool {
        const HOLD: Duration = Duration::from_millis(400);
        self.asked.get().is_some_and(|at| at.elapsed() < HOLD)
            && self.max_offset().y + self.offset().y > px(1.)
    }

    /// Take what the chat says now. The list has one entry more than the chat:
    /// what stands below the last message.
    fn hold(&self, of: String, items: &Arc<Vec<FeedItem>>) {
        let mut h = self.held.borrow_mut();
        if h.of == of && Arc::ptr_eq(&h.items, items) {
            return;
        }
        let same_chat = h.of.split('\n').next() == of.split('\n').next();
        let (was, now) = (h.items.len(), items.len());
        if h.of != of || now < was {
            let end = self.max_offset().y + self.offset().y < px(NEAR as f32);
            let at = self.list.logical_scroll_top();
            self.list.reset_with_uniform_height(now + 1, px(GUESS));
            match same_chat && !end {
                true => self.list.scroll_to(at),
                false => self.list.scroll_to_end(),
            }
            h.texts.clear();
            h.fresh = None;
        } else {
            let top = self.list.logical_scroll_top().item_ix;
            for ix in changed(&h.items, items) {
                // Those on screen are measured for each frame. The one the list
                // hangs on must keep its place in it.
                if ix != top {
                    self.list.remeasure_items(ix..ix + 1);
                }
            }
            if now > was {
                self.list.splice(was..was, now - was);
                h.fresh = Some((was, Instant::now()));
            }
        }
        h.tools.clear();
        let mut n = 0;
        for it in items.iter() {
            n += usize::from(matches!(it, FeedItem::Tool { .. }));
            h.tools.push(n);
        }
        h.of = of;
        h.items = items.clone();
    }

    /// Message `ix`, parsed. Kept while it is near, so scrolling back and
    /// forth doesn't read it again.
    fn text(
        &self,
        ix: usize,
        t: &SharedString,
        cx: &mut Context<MainView>,
    ) -> Entity<TextViewState> {
        let mut h = self.held.borrow_mut();
        if h.texts.len() > KEEP {
            h.texts.retain(|i, _| i.abs_diff(ix) < NEAR);
        }
        if let Some(x) = h.texts.get_mut(&ix) {
            if x.said != *t {
                x.said = t.clone();
                x.ready = crate::markdown::prepare(t).into();
                let ready = x.ready.clone();
                x.state.update(cx, |s, cx| s.set_text(&ready, cx));
            }
            return x.state.clone();
        }
        let ready: SharedString = crate::markdown::prepare(t).into();
        let state = cx.new(|cx| TextViewState::markdown(&ready, cx));
        let new = Text {
            said: t.clone(),
            ready,
            state: state.clone(),
            parsed: false,
        };
        h.texts.insert(ix, new);
        state
    }

    fn is_fresh(&self, ix: usize) -> bool {
        const RISE: Duration = Duration::from_millis(1500);
        let h = self.held.borrow();
        h.fresh
            .is_some_and(|(n, at)| ix >= n && at.elapsed() < RISE)
    }
}

impl MainView {
    /// The messages and what stands below them, for the loaded pane.
    pub(crate) fn feed(&self, items: &Arc<Vec<FeedItem>>, cx: &mut Context<Self>) -> AnyElement {
        let pane = self.pane_id();
        let key = self.model.selected.as_deref().unwrap_or_default();
        // Anything here makes the heights of messages not on screen wrong.
        let of = format!(
            "{key}\n{:?} {:?} {:?} {} {}",
            crate::looks::chat_width(),
            mellifer_ui::ts(100.),
            (dn(100.), mellifer_ui::cs(100.)),
            crate::prefs::TOOLS.index(),
            self.pages.settings.unfolded.len(),
        );
        self.feed_scroll.hold(of, items);
        if let Some(ix) = self.model.session.as_ref().and_then(|s| self.jump_first(s)) {
            self.feed_scroll.show(ix);
        }
        let view = cx.weak_entity();
        let rows = gpui::list(self.feed_scroll.list.clone(), move |ix, _, cx| {
            let row = view.update(cx, |v, cx| v.in_pane(pane, |v| v.feed_row(ix, cx)));
            row.ok()
                .flatten()
                .unwrap_or_else(|| div().into_any_element())
        });
        rows.size_full().into_any_element()
    }

    /// Entry `ix` of the list, with the width and the space around it.
    fn feed_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let feed = self.feed_scroll.clone();
        let items = feed.held.borrow().items.clone();
        let col = match items.get(ix) {
            Some(it) => self.feed_message(&items, ix, it, cx),
            None => self.below_feed(&items, cx),
        };
        let mut row = div().w_full().flex().flex_col().px(px(24.));
        if ix == 0 {
            row = row.pt(px(24.));
        }
        if ix >= items.len() {
            row = row.pb(px(self.feed_end()));
        }
        row.child(col.w_full().max_w(crate::looks::chat_width()).mx_auto())
            .into_any_element()
    }

    fn feed_message(
        &self,
        items: &[FeedItem],
        ix: usize,
        item: &FeedItem,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let pane = self.pane_id();
        let key = self.model.selected.clone().unwrap_or_default();
        let mut col = div().flex().flex_col();
        let gap = dn(space(ix.checked_sub(1).map(|i| &items[i]), item));
        let fresh = self.feed_scroll.is_fresh(ix);
        let arrive = |el: AnyElement| match fresh {
            true => self.arrive(&key, ix, el),
            false => el,
        };
        let mut gap = Some(gap);
        if let Some(f) = crate::fold::at(self, items, ix, cx) {
            if let Some(head) = f.head {
                let head = div().mt(gap.take().unwrap_or_default()).child(head);
                col = col.child(arrive(head.into_any_element()));
            }
            if f.shut {
                return col;
            }
            // The line for all of them stands above the first.
            gap = gap.or_else(|| Some(dn(space(Some(item), item))));
        }
        let row = div().mt(gap.unwrap_or_default()).message_menu(cx, ix, item);
        let last = ix + 1 == items.len();
        let el = match item {
            // Every tool call is a checkpoint in History: open it there.
            FeedItem::Tool { .. } if !self.model.demo => {
                let n = self.feed_scroll.held.borrow().tools[ix];
                div()
                    .id(("tool", n))
                    .cursor_pointer()
                    .child(row.child(feed_item(item)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.stabs.hist_sel = Some(n);
                        this.set_tab(crate::tabs::TAB_HISTORY, cx);
                    }))
                    .into_any_element()
            }
            FeedItem::Prose(t) => {
                // Each frame of the fade draws the whole window again: fine for
                // two answers at once, not for six.
                let fade = !self.pages.settings.reduce_motion() && self.writing <= 2;
                let state = self.feed_scroll.text(ix, t, cx);
                let id = SharedString::from(format!("said:{pane}:{key}:{ix}"));
                row.px(px(16.))
                    .child(
                        div()
                            .id(id)
                            .child(crate::markdown::parsed(&state, t, fade, cx)),
                    )
                    .into_any_element()
            }
            FeedItem::End { stopped, .. } if !self.model.demo => {
                let s = self.model.session.as_ref();
                let again = match s {
                    Some(s) if last && *stopped => self.after_stop(s, cx),
                    _ => Vec::new(),
                };
                let more = s.and_then(|s| self.answer_actions(s, ix, cx));
                row.flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(feed_item(item))
                    .children(more)
                    .children(again)
                    .into_any_element()
            }
            _ => row.child(feed_item(item)).into_any_element(),
        };
        let el = match self.model.session.as_ref() {
            Some(s) => self.jump_row(&key, ix, s, el),
            None => el,
        };
        col.child(arrive(el))
    }

    /// Below the last message: what waits for the user, what the agent does, or
    /// why there is nothing.
    fn below_feed(&self, items: &[FeedItem], cx: &mut Context<Self>) -> gpui::Div {
        let pane = self.pane_id();
        let key = self.model.selected.clone().unwrap_or_default();
        let machine = self.model.cur_box();
        let mut col = div().flex().flex_col();
        let decision = self
            .model
            .session
            .as_ref()
            .and_then(|s| s.decision.as_ref());
        if let Some(d) = decision {
            let card = div().child(decision_card(d));
            col = col.child(motion::rise(card, ("decision-in", pane as usize), 60, 14.));
        }
        let needs = if self.model.demo {
            Vec::new()
        } else {
            crate::inspect::need_cards(self, cx)
        };
        let quiet = items.is_empty() && decision.is_none() && needs.is_empty();
        col = col.children(needs.into_iter().enumerate().map(|(i, n)| {
            let id = SharedString::from(format!("need:{pane}:{key}:{i}"));
            motion::rise(div().child(n), id, 60, 14.)
        }));
        col = col.children(self.working_line());
        if let Some(b) = machine {
            return col.child(crate::inspect::machine(self, b, cx));
        }
        if !self.model.demo && self.model.live.is_none() {
            let why = self.model.trouble.clone();
            let retry = why.is_some().then(|| retry(cx));
            return col.child(
                div()
                    .pt(px(110.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(18.))
                    .child(pages::empty(
                        if why.is_some() {
                            "Mellifer’s background service isn’t answering"
                        } else {
                            "Starting up"
                        },
                        why.unwrap_or_else(|| {
                            "It runs your crews in the background and is starting now.".into()
                        }),
                    ))
                    .children(retry),
            );
        }
        // An open chat may still be being read.
        if self.model.cur_project().is_some() || !quiet || self.want.is_some() {
            return col;
        }
        let goal = (!self.model.demo).then(|| {
            button(BtnKind::Primary)
                .id("quiet-goal")
                .cursor_pointer()
                .child("New goal")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    crate::forms::new_goal(this, window, cx);
                }))
        });
        col.child(
            div()
                .pt(px(120.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(16.))
                .child(text(
                    "Pick a session, or give your crew a goal below.",
                    14.5,
                    DIM,
                ))
                .children(goal),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(n: usize) -> Arc<Vec<FeedItem>> {
        let one = |i| FeedItem::Prose(format!("message {i}").into());
        Arc::new((0..n).map(one).collect())
    }

    #[test]
    fn only_what_changed_is_measured_again() {
        let (a, mut b) = (said(4), said(6));
        assert!(changed(&a, &b).is_empty());
        Arc::make_mut(&mut b)[2] = FeedItem::Prose("other".into());
        assert_eq!(changed(&a, &b), [2]);
    }

    #[test]
    fn a_new_message_leaves_the_others_in_place() {
        let f = Feed::default();
        f.hold("a\n1".into(), &said(5000));
        assert_eq!(f.list.item_count(), 5001);
        assert!(!f.is_fresh(4999), "a chat that is opened doesn't rise");
        let at = gpui::ListOffset {
            item_ix: 70,
            offset_in_item: px(3.),
        };
        f.list.scroll_to(at);
        f.hold("a\n1".into(), &said(5001));
        assert_eq!(f.list.item_count(), 5002);
        assert_eq!(f.list.logical_scroll_top(), at);
        assert!(f.is_fresh(5000) && !f.is_fresh(4999));
        // Another chat starts at its end.
        f.hold("b\n1".into(), &said(3));
        assert_eq!(f.list.item_count(), 4);
        assert!(f.list.logical_scroll_top().item_ix >= 3);
    }
}
