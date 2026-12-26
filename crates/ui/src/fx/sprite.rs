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
    /// A bee that flies up.
    Bee,
    /// A soft round light.
    Glow,
}

const HEX: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M50 2 91.6 26V74L50 98 8.4 74V26Z" fill="black"/></svg>"#;
const LINE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M50 6.6 87.6 28.3V71.7L50 93.4 12.4 71.7V28.3Z" fill="none" stroke="black" stroke-width="8"/></svg>"#;
const BEE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><g fill="black"><ellipse cx="25" cy="47" rx="23" ry="11" transform="rotate(28 25 47)" opacity=".5"/><ellipse cx="75" cy="47" rx="23" ry="11" transform="rotate(-28 75 47)" opacity=".5"/><path d="M50 12 66 24V37H34V24Z"/><path d="M34 43H66V56H34Z"/><path d="M34 62H66V72L50 90 34 72Z"/></g></svg>"#;
const GLOW: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs><radialGradient id="g"><stop offset="0" stop-opacity="1"/><stop offset=".2" stop-opacity=".72"/><stop offset=".45" stop-opacity=".3"/><stop offset=".7" stop-opacity=".08"/><stop offset="1" stop-opacity="0"/></radialGradient></defs><circle cx="50" cy="50" r="50" fill="url(#g)"/></svg>"#;

impl Shape {
    fn source(self) -> (&'static str, &'static str) {
        match self {
            Shape::Hex => ("fx/hex", HEX),
            Shape::Line => ("fx/line", LINE),
            Shape::Bee => ("fx/bee", BEE),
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
