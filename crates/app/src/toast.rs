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
    BoxShadow, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, hsla, point,
    prelude::FluentBuilder, px,
};
use mellifer_ui::{c, color::*, text};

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
    born: Instant,
    /// Seconds on screen before it starts to fade out.
    stay: f32,
}

/// The toast on screen, if any. Kept on `MainView`.
#[derive(Default)]
pub struct Toasts {
    cur: Option<Toast>,
    /// Bumped by every push, so a timer for an older toast stops.
    seq: u64,
    /// The `seq` a running timer is serving.
    timer: Cell<u64>,
}

impl Toasts {
    /// The text on screen (for tests and checks).
    #[allow(dead_code)]
    pub fn text(&self) -> Option<&str> {
        self.cur.as_ref().map(|t| t.text.as_ref())
    }

    fn show(&mut self, text: SharedString, action: Option<(SharedString, Action)>) {
        self.seq += 1;
        let stay = if action.is_some() { LONG } else { SHORT };
        self.cur = Some(Toast {
            text,
            action,
            born: Instant::now(),
            stay,
        });
    }
}

/// Show `text` (replacing any toast on screen). The caller notifies.
pub fn push(v: &mut MainView, text: impl Into<SharedString>) {
    v.toasts.show(text.into(), None);
}

/// Show `text` with an "Undo" button that runs `undo`.
pub fn push_undo(v: &mut MainView, text: impl Into<SharedString>, undo: Action) {
    v.toasts.show(text.into(), Some(("Undo".into(), undo)));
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
    let card = div()
        .id(("toast", seq as usize))
        .flex()
        .items_center()
        .gap(px(14.))
        .pl(px(16.))
        .pr(px(12.))
        .py(px(10.))
        .rounded(px(11.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(0x20201E))
        .shadow(vec![BoxShadow {
            color: hsla(0., 0., 0., 0.45),
            offset: point(px(0.), px(16.)),
            blur_radius: px(40.),
            spread_radius: px(0.),
            inset: false,
        }])
        .opacity(opacity)
        .occlude()
        .child(text(t.text.clone(), 14., INK2).whitespace_nowrap())
        .when_some(t.action.clone(), |d, (label, act)| {
            d.child(
                div()
                    .id("toast-u")
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(7.))
                    .bg(c(HI))
                    .cursor_pointer()
                    .child(text(label, 14., INK).font_weight(FontWeight::MEDIUM))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        act(this);
                        this.toasts.cur = None;
                        cx.notify();
                    })),
            )
        });
    let vp = window.viewport_size();
    div()
        .absolute()
        .left(px(0.))
        .w(vp.width)
        .bottom(px(22. - lift))
        .flex()
        .justify_center()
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
}
