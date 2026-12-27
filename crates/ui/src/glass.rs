//! Frosted glass. GPUI 0.3 can blur neither what is behind an element nor an
//! element itself, but it hands each finished frame to the window through a
//! public trait. [`platform`] puts a thin layer there: where an element left a
//! [`fade`] or a [`pane`], what lies behind is swapped for its blurred twin.
//!
//! Nothing is drawn several times. The pixels of a glyph are blurred once for
//! each strength, when it is first needed, and kept in GPUI's own atlas. A
//! soft letter then costs what a sharp one does (`atlas`). Boxes, borders and
//! lines become GPUI's own blurred shadows (`frost`).

mod atlas;
mod blur;
mod forward;
mod frost;

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Bounds, Canvas, Pixels, Platform, Styled, TransformationMatrix, Window, canvas, size,
};

/// What `inner` opens can blur.
pub fn platform(inner: Rc<dyn Platform>) -> Rc<dyn Platform> {
    Rc::new(forward::GlassPlatform { inner })
}

/// What is behind this gets softer from the top, where it is sharp, to a blur
/// of `most`, which it has after `band` and keeps from there down. Paint it
/// after what it covers.
pub fn fade(most: Pixels, band: Pixels) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |at, (), window, cx| {
            let part = (band / at.size.height).clamp(0.01, 1.);
            leave(at, wide(most, window), (frost::FADE, part), window, cx);
            // The marks in the feed are painted later, over everything.
            let end = at.bottom();
            let at = Bounds::new(at.origin, size(at.size.width, at.size.height.min(band)));
            crate::fx::haze(at, end, most, window, cx);
        },
    )
    .absolute()
}

/// What `paint` paints gets softer down `at`, and nothing before it does.
pub(crate) fn softly(
    at: Bounds<Pixels>,
    most: Pixels,
    window: &mut Window,
    cx: &mut App,
    paint: impl FnOnce(&mut Window, &mut App),
) {
    let most = wide(most, window);
    leave(at, most, (frost::OPEN, 1.), window, cx);
    paint(window, cx);
    leave(at, most, (frost::FADE, 1.), window, cx);
}

fn wide(blur: Pixels, window: &Window) -> f32 {
    f32::from(blur) * window.scale_factor()
}

/// What is behind this is blurred by `most` everywhere.
pub fn pane(most: Pixels) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |at, (), window, cx| {
            leave(at, wide(most, window), (frost::EVEN, 1.), window, cx);
        },
    )
    .absolute()
}

/// Light that is drawn later (`fx::light`) belongs here: over what was painted
/// before this and under what is painted after it.
pub(crate) fn under(at: Bounds<Pixels>, window: &mut Window, cx: &App) {
    leave(at, 0., (frost::UNDER, 1.), window, cx);
}

/// How many frames went through since the last call, how long they took in all
/// and at most.
pub(crate) fn took() -> (u32, Duration, Duration) {
    frost::TOOK.take()
}

/// How many blurred tiles there are, their bytes, those of the pixels they are
/// made of, and those of the shapes of light. Counted from the first call on.
pub(crate) fn held() -> [usize; 4] {
    let known = frost::HELD.get().unwrap_or_default();
    frost::HELD.set(Some(known));
    known
}

/// A sprite that is never drawn. It stays in the scene of a view that is
/// replayed, and its place in the order tells what is behind.
fn leave(at: Bounds<Pixels>, most: f32, (kind, band): (f32, f32), window: &mut Window, cx: &App) {
    const NOTHING: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 9 9"/>"#;
    let to = TransformationMatrix::unit();
    let color = frost::sign(most, kind, band);
    let _ = window.paint_svg(at, atlas::MARK.into(), Some(NOTHING), to, color, cx);
}
