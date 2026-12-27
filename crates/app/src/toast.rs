//! `.toast`: the one-line message at the bottom centre of the window that
//! confirms an action ("Approved · …", "Invite sent to …"). Like the
//! prototype's `toast()`, a new toast replaces the one on screen; it slides
//! up and fades in (.35s), stays 3.2 s (7 s with an Undo), then fades out.
//!
//! `push` needs no context so page callbacks without one (dropdown picks)
//! can use it; `render` starts the timer that animates and dismisses it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use mellifer_core::Id;
use mellifer_ui::{c, color::*, px, rd, text};

use crate::view::MainView;

/// What the toast's button does (`.toast .u`, "Undo").
pub type Action = Rc<dyn Fn(&mut MainView)>;

const IN: f32 = 0.35;
const OUT: f32 = 0.25;
const SHORT: f32 = 3.2;
const LONG: f32 = 7.0;

struct Toast {
    text: SharedString,
    action: Option<(SharedString, Action)>,
    /// A page on this computer that the button opens.
    opens: Option<String>,
    born: Instant,
    /// Seconds on screen before it starts to fade out.
    stay: f32,
    /// Something failed: a red dot, and room for a long message.
    bad: bool,
}

/// The toast on screen, if any. Kept on `MainView`.
#[derive(Default)]
pub struct Toasts {
    cur: Option<Toast>,
    /// Bumped by every push, so a timer for an older toast stops.
    seq: u64,
    /// The `seq` a running timer is serving.
    timer: Cell<u64>,
    /// Chats, terminals and projects on their way out. They have timers of
    /// their own: a newer toast doesn't touch them.
    pub removals: Removals,
}

/// How long Undo works: as long as its toast can be seen.
pub const UNDO: Duration = Duration::from_millis(((LONG + OUT) * 1000.) as u64);

/// What a removal is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gone {
    /// `made` tells it from a newer session: the daemon uses ids again.
    Session { made: i64 },
    /// The sessions it had when it was removed.
    Project { sessions: Vec<Id> },
}

/// Something the user deleted. It is hidden at once, the daemon hears of it
/// when Undo is over, and it stays hidden until the daemon's list lacks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    pub seq: u64,
    /// Its sidebar key first, then the keys of what goes with it.
    pub keys: Vec<String>,
    pub id: Id,
    pub name: String,
    pub what: Gone,
    /// Undo is over.
    due: bool,
}

/// Nothing here is saved: quitting before Undo is over keeps the chat.
#[derive(Default)]
pub struct Removals {
    list: Vec<Removal>,
    seq: u64,
}

impl Removals {
    /// Hide `keys`. Returns the new removal's number.
    pub fn add(&mut self, keys: Vec<String>, id: Id, name: String, what: Gone) -> u64 {
        self.seq += 1;
        self.list.push(Removal {
            seq: self.seq,
            keys,
            id,
            name,
            what,
            due: false,
        });
        self.seq
    }

    /// Is this row waiting for deletion?
    pub fn hides(&self, key: &str) -> bool {
        self.list.iter().any(|r| r.keys.iter().any(|k| k == key))
    }

    /// The removals that can still be undone.
    pub fn undoable(&self) -> Vec<u64> {
        let open = self.list.iter().filter(|r| !r.due);
        open.map(|r| r.seq).collect()
    }

    /// Bring it back, unless it is too late.
    pub fn undo(&mut self, seq: u64) -> bool {
        let n = self.list.len();
        self.list.retain(|r| r.seq != seq || r.due);
        self.list.len() < n
    }

    /// End the time to undo it. Only the first call gets the removal, so it
    /// is carried out once.
    pub fn take_due(&mut self, seq: u64) -> Option<Removal> {
        let r = self.list.iter_mut().find(|r| r.seq == seq && !r.due)?;
        r.due = true;
        Some(r.clone())
    }

    /// The daemon is done with it, or refused.
    pub fn end(&mut self, seq: u64) {
        self.list.retain(|r| r.seq != seq);
    }
}

impl Toasts {
    /// The text on screen (for tests and checks).
    #[allow(dead_code)]
    pub fn text(&self) -> Option<&str> {
        self.cur.as_ref().map(|t| t.text.as_ref())
    }

    /// Is there one with a button on screen?
    pub fn asks(&self) -> bool {
        self.cur.as_ref().is_some_and(|t| t.action.is_some())
    }

    fn show(&mut self, text: SharedString, action: Option<(SharedString, Action)>) {
        self.seq += 1;
        let stay = if action.is_some() { LONG } else { SHORT };
        self.cur = Some(Toast {
            text,
            action,
            opens: None,
            born: Instant::now(),
            stay,
            bad: false,
        });
    }

    fn show_error(&mut self, text: SharedString) {
        self.show(text, None);
        if let Some(t) = &mut self.cur {
            t.bad = true;
            t.stay = LONG;
        }
    }
}

/// Show `text` (replacing any toast on screen). The caller notifies.
pub fn push(v: &mut MainView, text: impl Into<SharedString>) {
    v.toasts.show(text.into(), None);
}

/// Say that something failed. It stays longer than [`push`], wraps, and a
/// click puts it away.
pub fn error(v: &mut MainView, text: impl Into<SharedString>) {
    v.toasts.show_error(text.into());
}

/// Show `text` with an "Undo" button that runs `undo`.
pub fn push_undo(v: &mut MainView, text: impl Into<SharedString>, undo: Action) {
    v.toasts.show(text.into(), Some(("Undo".into(), undo)));
}

/// [`push_undo`] with another word on its button.
pub fn push_act(v: &mut MainView, text: impl Into<SharedString>, label: &'static str, act: Action) {
    v.toasts.show(text.into(), Some((label.into(), act)));
}

/// Show `text` with an "Open" button for `url`, a page on this computer.
pub fn push_open(v: &mut MainView, text: impl Into<SharedString>, url: String) {
    let open: (SharedString, Action) = ("Open".into(), Rc::new(|_| {}));
    v.toasts.show(text.into(), Some(open));
    if let Some(t) = &mut v.toasts.cur {
        t.opens = Some(url);
    }
}

/// Start the timer that animates and then removes the current toast.
fn ensure_timer(v: &MainView, cx: &mut Context<MainView>) {
    let t = &v.toasts;
    if t.cur.is_none() || t.timer.get() == t.seq {
        return;
    }
    let seq = t.seq;
    t.timer.set(seq);
    cx.spawn(async move |this, cx| {
        loop {
            let wait = this.update(cx, |this, cx| {
                let t = &mut this.toasts;
                if t.seq != seq {
                    return None;
                }
                let cur = t.cur.as_ref()?;
                let e = cur.born.elapsed().as_secs_f32();
                let rm = this.pages.settings.reduce_motion();
                cx.notify();
                if e < IN && !rm {
                    Some(crate::pages::FRAME)
                } else if e < cur.stay {
                    Some(Duration::from_secs_f32(cur.stay - e))
                } else if e < cur.stay + OUT && !rm {
                    Some(crate::pages::FRAME)
                } else {
                    t.cur = None;
                    None
                }
            });
            match wait {
                Ok(Some(d)) => cx.background_executor().timer(d).await,
                _ => break,
            }
        }
    })
    .detach();
}

/// The toast, drawn over everything at the bottom centre of the window.
pub fn render(v: &MainView, window: &mut Window, cx: &mut Context<MainView>) -> impl IntoElement {
    ensure_timer(v, cx);
    let Some(t) = v.toasts.cur.as_ref() else {
        return div();
    };
    let rm = v.pages.settings.reduce_motion();
    let e = t.born.elapsed().as_secs_f32();
    // The timer wakes it; while it moves, every frame counts.
    if !rm && (e < IN || (e > t.stay && e < t.stay + OUT)) {
        window.request_animation_frame();
    }
    // translate(-50%, 16px) → 0 and opacity 0 → 1, then back out.
    let k = if rm {
        1.
    } else if e < IN {
        crate::pages::ease_out(e / IN)
    } else if e > t.stay {
        1. - ((e - t.stay) / OUT).clamp(0., 1.)
    } else {
        1.
    };
    let opacity = if rm {
        1.
    } else if e < IN {
        (e / 0.25).min(1.)
    } else {
        k
    };
    let lift = if e > t.stay { 0. } else { 16. * (1. - k) };
    let seq = v.toasts.seq;
    let card = mellifer_ui::float()
        .id(("toast", seq as usize))
        .flex()
        .items_center()
        .gap(px(12.))
        .pl(px(16.))
        .pr(px(if t.action.is_some() { 6. } else { 16. }))
        .py(px(if t.action.is_some() { 6. } else { 10. }))
        .opacity(opacity)
        .occlude()
        .map(|d| {
            if !t.bad {
                return d.child(text(t.text.clone(), 13., INK2).whitespace_nowrap());
            }
            d.cursor_pointer()
                .child(div().size(px(8.)).rounded_full().bg(c(RED)).flex_none())
                .child(text(t.text.clone(), 13., INK).max_w(px(640.)))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.toasts.cur = None;
                    cx.notify();
                }))
        })
        .when_some(t.action.clone(), |d, (label, act)| {
            d.child(
                div()
                    .id("toast-u")
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(rd(8.))
                    .bg(mellifer_ui::selected())
                    .hover(|d| d.bg(mellifer_ui::pressed()))
                    .cursor_pointer()
                    .child(text(label, 13., INK).font_weight(FontWeight::MEDIUM))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        act(this);
                        if let Some(u) = this.toasts.cur.take().and_then(|t| t.opens) {
                            crate::tabs::open_local_url(&u, cx);
                        }
                        cx.notify();
                    })),
            )
        });
    let vp = window.viewport_size();
    // "Put back" must not lie on "Send" or "Commit".
    let over = if crate::pages::changes::front(v).is_some() {
        40.
    } else {
        0.
    };
    div()
        .absolute()
        .left(px(0.))
        .w(vp.width)
        // In the corner, over the status bar: the message box stays free.
        .bottom(px(36. + over - lift))
        .pr(px(16.))
        .flex()
        .justify_end()
        .child(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_toast_replaces_the_old_one() {
        let mut t = Toasts::default();
        t.show("one".into(), None);
        t.show("two".into(), Some(("Undo".into(), Rc::new(|_| {}))));
        assert_eq!(t.text(), Some("two"));
        assert_eq!(t.seq, 2);
        assert_eq!(t.cur.as_ref().map(|c| c.stay), Some(LONG));
    }

    fn chat(r: &mut Removals, id: Id) -> u64 {
        let what = Gone::Session { made: 0 };
        r.add(vec![format!("chat:{id}")], id, format!("c{id}"), what)
    }

    #[test]
    fn a_deleted_chat_can_be_brought_back_until_it_is_due() {
        let mut r = Removals::default();
        let a = chat(&mut r, 1);
        assert!(r.hides("chat:1") && !r.hides("chat:2"));
        assert!(r.undo(a));
        assert!(!r.hides("chat:1"));
        assert_eq!(r.take_due(a), None, "its timer finds nothing to delete");

        let b = chat(&mut r, 1);
        assert_eq!(r.take_due(b).map(|r| r.id), Some(1));
        assert_eq!(r.take_due(b), None, "it is sent once");
        assert!(!r.undo(b), "too late");
        assert!(r.hides("chat:1"), "hidden until the daemon's list lacks it");
        r.end(b);
        assert!(!r.hides("chat:1"));
    }

    #[test]
    fn another_toast_does_not_lose_a_removal() {
        let mut t = Toasts::default();
        let a = chat(&mut t.removals, 1);
        t.show("Deleted".into(), Some(("Undo".into(), Rc::new(|_| {}))));
        t.show("Copied".into(), None);
        assert_eq!(t.removals.undoable(), [a]);
        assert!(t.removals.take_due(a).is_some());
        // A second one is on its own.
        let b = chat(&mut t.removals, 2);
        assert_eq!(t.removals.undoable(), [b]);
        assert!(t.removals.undo(b) && t.removals.hides("chat:1"));
    }

    #[test]
    fn a_project_hides_its_chats() {
        let mut r = Removals::default();
        let keys = vec!["project:1".into(), "chat:2".into(), "term:3".into()];
        let what = Gone::Project {
            sessions: vec![2, 3],
        };
        let a = r.add(keys, 1, "shop".into(), what);
        assert!(r.hides("project:1") && r.hides("chat:2") && r.hides("term:3"));
        r.undo(a);
        assert!(!r.hides("chat:2"));
    }

    #[test]
    fn errors_stay_longer() {
        let mut t = Toasts::default();
        t.show_error("no route to host".into());
        let c = t.cur.as_ref().unwrap();
        assert!(c.bad && c.stay == LONG);
        t.show("fine".into(), None);
        assert!(!t.cur.as_ref().unwrap().bad);
    }
}
