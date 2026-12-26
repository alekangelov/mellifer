//! Movement: how things arrive. What keeps moving while an agent works is
//! in [`crate::fx`], which has the one clock for it.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use gpui::{Animation, AnimationElement, AnimationExt, ElementId, IntoElement, Styled};

use crate::px;

/// Time between frames of the effects that run as long as an agent works.
pub const FRAME: Duration = Duration::from_millis(33);

static STILL: AtomicBool = AtomicBool::new(false);

/// "Reduce motion": the effects stand still.
pub fn set_still(on: bool) {
    STILL.store(on, Relaxed);
}

pub fn still() -> bool {
    STILL.load(Relaxed)
}

/// The prototype's `--out`, about cubic-bezier(.16,1,.3,1).
pub fn ease_out(k: f32) -> f32 {
    if k >= 1. {
        1.
    } else {
        1. - 2f32.powf(-10. * k.max(0.))
    }
}

/// Fade `el` in while it moves up `dy` px to its place, after `delay` ms. It
/// plays once for each `id`; the layout around it doesn't move.
pub fn rise<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
    delay: u64,
    dy: f32,
) -> AnimationElement<E> {
    const RUN: f32 = 420.;
    let wait = delay as f32;
    let total = wait + RUN;
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(total as u64)),
        move |el, k| {
            let k = ((k * total - wait) / RUN).clamp(0., 1.);
            // Text is readable before it has quite arrived.
            el.opacity((k * 2.2).min(1.))
                .top(px(dy * (1. - ease_out(k))))
        },
    )
}

/// Like [`rise`], for something placed with `left`/`top`: a sheet or a menu.
pub fn pop<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
    dy: f32,
) -> AnimationElement<E> {
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(260)),
        move |el, k| {
            el.opacity((k * 2.5).min(1.))
                .mt(px(dy * (1. - ease_out(k))))
        },
    )
}

/// Fade `el` in where it is.
pub fn fade<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    el.with_animation(id, Animation::new(Duration::from_millis(180)), |el, k| {
        el.opacity(k)
    })
}

/// Move `now` towards `to` for `dt` seconds, faster for a higher `rate`. The
/// same at any frame rate.
pub fn approach(now: f32, to: f32, rate: f32, dt: f32) -> f32 {
    to + (now - to) * (-rate * dt).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approach_does_not_depend_on_the_frame_rate() {
        let one = approach(0., 100., 12., 0.1);
        let ten = (0..10).fold(0., |x, _| approach(x, 100., 12., 0.01));
        assert!((one - ten).abs() < 0.01, "{one} {ten}");
        assert!(one < 100.);
    }

    #[test]
    fn ease_out_ends_where_it_should() {
        assert_eq!(ease_out(0.), 0.);
        assert_eq!(ease_out(1.), 1.);
        assert!(ease_out(0.3) > 0.8);
    }
}
