//! The few shapes everything here is made of. Each is drawn once into GPUI's
//! atlas and from then on is one tinted sprite, moved, turned and scaled by
//! the GPU. So a comb of 400 cells is one draw call.

use std::cell::Cell;

use gpui::{
    App, Bounds, Hsla, Pixels, Point, ScaledPixels, TransformationMatrix, Window, point, px,
    radians, size,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// A hexagon that stands on a corner, as large as it gets in its square.
    Hex,
    /// Its outline.
    Line,
    /// A soft round light.
    Glow,
}

/// Soft shapes that lie under the message box and over the feed. Their
/// pixels come from `light`; without it these stand in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Light {
    /// A wide round one.
    Pool,
    /// A hexagon that is in focus, as large as its square.
    Hex,
    /// Half as large as its square, out of focus.
    Cell,
    /// The same, further away.
    Far,
    Bee,
}

impl Light {
    /// Its name, its stand-in, and how many pixels of the screen it is made
    /// for.
    fn source(self) -> (&'static str, &'static str, f32) {
        match self {
            Light::Pool => ("under/pool", GLOW, 128.),
            Light::Hex => ("under/hex", HEX, 32.),
            Light::Cell => ("under/cell", GLOW, 48.),
            Light::Far => ("under/far", GLOW, 48.),
            Light::Bee => ("under/bee", GLOW, 48.),
        }
    }
}

const HEX: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M50 2 91.6 26V74L50 98 8.4 74V26Z" fill="black"/></svg>"#;
const LINE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M50 6.6 87.6 28.3V71.7L50 93.4 12.4 71.7V28.3Z" fill="none" stroke="black" stroke-width="8"/></svg>"#;
const GLOW: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs><radialGradient id="g"><stop offset="0" stop-opacity="1"/><stop offset=".2" stop-opacity=".72"/><stop offset=".45" stop-opacity=".3"/><stop offset=".7" stop-opacity=".08"/><stop offset="1" stop-opacity="0"/></radialGradient></defs><circle cx="50" cy="50" r="50" fill="url(#g)"/></svg>"#;

impl Shape {
    fn source(self) -> (&'static str, &'static str) {
        match self {
            Shape::Hex => ("fx/hex", HEX),
            Shape::Line => ("fx/line", LINE),
            Shape::Glow => ("fx/glow", GLOW),
        }
    }
}

thread_local! {
    static DRAWN: Cell<usize> = const { Cell::new(0) };
}

/// Sprites drawn since the last call.
pub(crate) fn drawn() -> usize {
    DRAWN.take()
}

/// `shape` in a square of `d` px with its middle at `mid`, made `scale` as
/// large and turned by `turn`. Shapes are kept for each `d`, so change
/// `scale` for what grows.
#[allow(clippy::too_many_arguments)]
pub(crate) fn put(
    shape: Shape,
    mid: Point<Pixels>,
    d: f32,
    scale: f32,
    turn: f32,
    color: Hsla,
    window: &mut Window,
    cx: &App,
) {
    if color.a < 0.004 || scale < 0.02 || d < 0.5 {
        return;
    }
    let s = window.scale_factor();
    // GPUI puts a sprite on whole pixels; what is left over moves it, so slow
    // things glide.
    let dev = (d * s).round().max(1.);
    let corner = |v: Pixels| (f32::from(v) * s - dev / 2.).round();
    let (x, y) = (corner(mid.x), corner(mid.y));
    let (cx0, cy0) = (x + dev / 2., y + dev / 2.);
    let still = turn == 0. && scale == 1.;
    let at = |x: f32, y: f32| point(ScaledPixels::from(x), ScaledPixels::from(y));
    let to = if still {
        TransformationMatrix::unit()
    } else {
        TransformationMatrix::unit()
            .translate(at(f32::from(mid.x) * s, f32::from(mid.y) * s))
            .rotate(radians(turn))
            .scale(size(scale, scale))
            .translate(at(-cx0, -cy0))
    };
    let b = Bounds::new(point(px(x / s), px(y / s)), size(px(dev / s), px(dev / s)));
    let (name, svg) = shape.source();
    DRAWN.set(DRAWN.get() + 1);
    let _ = window.paint_svg(b, name.into(), Some(svg.as_bytes()), to, color, cx);
}

/// `light` with its middle at `mid`, stretched to `wide` and `high` px.
pub(crate) fn shed(
    light: Light,
    mid: Point<Pixels>,
    (wide, high): (f32, f32),
    turn: f32,
    color: Hsla,
    window: &mut Window,
    cx: &App,
) {
    if color.a < 0.004 || wide < 0.5 || high < 0.5 {
        return;
    }
    let s = window.scale_factor();
    let (name, svg, dev) = light.source();
    let (x, y) = (f32::from(mid.x) * s, f32::from(mid.y) * s);
    let (left, top) = ((x - dev / 2.).round(), (y - dev / 2.).round());
    let at = |x: f32, y: f32| point(ScaledPixels::from(x), ScaledPixels::from(y));
    let to = TransformationMatrix::unit()
        .translate(at(x, y))
        .rotate(radians(turn))
        .scale(size(wide * s / dev, high * s / dev))
        .translate(at(-left - dev / 2., -top - dev / 2.));
    let b = Bounds::new(
        point(px(left / s), px(top / s)),
        size(px(dev / s), px(dev / s)),
    );
    DRAWN.set(DRAWN.get() + 1);
    let _ = window.paint_svg(b, name.into(), Some(svg.as_bytes()), to, color, cx);
}
