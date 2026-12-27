//! The small ones: one cell that tells what a session does, and the comb of
//! seven in front of the working line. Told apart by shape and pace first.

use std::f32::consts::{PI, TAU};

use std::cell::Cell;

use gpui::{
    App, Bounds, ContentMask, Hsla, Path, PathBuilder, Pixels, Point, Window, point, px, size,
};

use super::field::{breath, hash, smooth};
use super::sprite::{Shape, put};
use super::{Mood, Tool, hot, tint};
use crate::{color, hsla};

thread_local! {
    /// How strong bent lines are. They can't be blurred, so they go out where
    /// all else gets soft.
    pub(super) static BENT: Cell<f32> = const { Cell::new(1.) };
}

/// Corner `i` of a hexagon with a corner at the top, clockwise from there.
fn corner(mid: Point<Pixels>, r: f32, i: usize) -> Point<Pixels> {
    let a = TAU * (i as f32 / 6. - 0.25);
    point(mid.x + px(r * a.cos()), mid.y + px(r * a.sin()))
}

/// The outline of a hexagon from `from` to `from + len`, counted in sides.
fn run(mid: Point<Pixels>, r: f32, from: f32, len: f32, width: f32) -> Option<Path> {
    let at = |s: f32| {
        let (i, k) = (s.floor(), s.fract());
        let (a, b) = (corner(mid, r, i as usize), corner(mid, r, i as usize + 1));
        point(a.x + (b.x - a.x) * k, a.y + (b.y - a.y) * k)
    };
    let mut p = PathBuilder::stroke(px(width));
    p.move_to(at(from));
    let mut s = from.floor() + 1.;
    while s < from + len {
        p.line_to(at(s));
        s += 1.;
    }
    p.line_to(at(from + len));
    p.build().ok()
}

fn by(mid: Point<Pixels>, x: f32, y: f32) -> Point<Pixels> {
    point(mid.x + px(x), mid.y + px(y))
}

/// The mark of `mood`, `d` px high, at `alpha`. `n` helpers are at work.
/// `hollow` leaves the middle free for something else.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mark(
    mood: Mood,
    n: usize,
    hollow: bool,
    mid: Point<Pixels>,
    d: f32,
    t: f32,
    alpha: f32,
    window: &mut Window,
    cx: &App,
) {
    let a = |c: Hsla, k: f32| c.opacity(k.clamp(0., 1.) * alpha);
    let acc = tint(0., 1.);
    let ink = hsla(color::INK);
    let grey = hsla(color::DOT_PAUSED);
    let r = d / 2.;
    let light = |from: f32, len: f32, k: f32, window: &mut Window| {
        let w = (d * 0.13).max(1.4);
        if let Some(p) = run(mid, r * 0.88, from.rem_euclid(6.), len, w) {
            window.paint_path(p, a(acc, k * BENT.get()));
        }
    };
    let hex = |at: Point<Pixels>, k: f32, c: Hsla, window: &mut Window| {
        put(Shape::Hex, at, d, k, 0., c, window, cx);
    };
    match mood {
        Mood::Idle | Mood::Done => {
            let c = if mood == Mood::Idle { grey } else { acc };
            put(Shape::Line, mid, d, 1., 0., a(c, 1.), window, cx);
        }
        Mood::Failed if hollow => {
            put(
                Shape::Line,
                mid,
                d,
                1.,
                0.,
                a(hsla(color::RED), 1.),
                window,
                cx,
            );
        }
        Mood::Failed => hex(mid, 0.9, a(hsla(color::RED), 1.), window),
        Mood::Stopped if hollow => put(Shape::Line, mid, d, 1., 0., a(grey, 1.), window, cx),
        Mood::Stopped => hex(mid, 0.9, a(grey, 1.), window),
        // A small light that drifts about inside.
        Mood::Dream => {
            let b = 0.5 + 0.5 * (t * 0.9).sin();
            if !hollow {
                let (x, y) = ((t * 1.1).sin(), (t * 0.7 + 1.).cos());
                let at = by(mid, r * 0.3 * x, r * 0.3 * y);
                hex(at, 0.42 + 0.12 * b, a(hot(0.35), 0.95), window);
            }
            let k = if hollow { 0.35 + 0.65 * b } else { 0.45 };
            put(
                Shape::Line,
                mid,
                d,
                1.,
                0.,
                a(tint(super::DUSK, 1.), k),
                window,
                cx,
            );
        }
        // Honey that fills the cell.
        Mood::Write => {
            put(Shape::Line, mid, d, 1., 0., a(acc, 0.55), window, cx);
            let k = (t / 1.7).fract();
            let (full, out) = (smooth(0., 0.8, k), 1. - smooth(0.86, 1., k));
            let h = d * full;
            let part = Bounds::new(point(mid.x - px(r), mid.y + px(r - h)), size(px(d), px(h)));
            window.with_content_mask(Some(ContentMask { bounds: part }), |window| {
                if hollow {
                    put(Shape::Line, mid, d, 1., 0., a(acc, out), window, cx);
                } else {
                    put(Shape::Hex, mid, d, 0.8, 0., a(acc, out), window, cx);
                }
            });
        }
        Mood::Work(tool) => {
            put(Shape::Line, mid, d, 1., 0., a(acc, 0.35), window, cx);
            let at = t / 1.2 * 6.;
            match tool {
                Tool::Run => {
                    light(at * 1.15, 1.2, 1., window);
                    light(at * 1.15 + 3., 1.2, 1., window);
                }
                _ => light(at, 2., 1., window),
            }
            if hollow {
                return;
            }
            let mut core = |scale: f32, k: f32, at: Point<Pixels>| {
                put(Shape::Hex, at, d, scale, 0., a(acc, k), window, cx);
            };
            match tool {
                Tool::Any | Tool::Run => core(0.4, 0.55 + 0.4 * (t * 3.5).sin(), mid),
                // Set, and set again.
                Tool::Edit => {
                    let k = (t / 0.9).fract();
                    core(0.55 - 0.25 * smooth(0., 0.5, k), 1. - 0.6 * k, mid);
                }
                // An eye that goes from side to side.
                Tool::Read => core(0.34, 0.95, by(mid, r * 0.36 * (t * 2.6).sin(), 0.)),
                Tool::Search => {
                    let k = (t / 1.4).fract();
                    put(
                        Shape::Line,
                        mid,
                        d,
                        0.2 + 0.6 * k,
                        0.,
                        a(acc, 1. - k),
                        window,
                        cx,
                    );
                }
            }
        }
        // As many as there are, up to six, around the one they come from.
        Mood::Swarm => {
            if hollow {
                put(Shape::Line, mid, d, 1., 0., a(acc, 0.5), window, cx);
            } else {
                put(Shape::Hex, mid, d, 0.36, 0., a(acc, 0.9), window, cx);
            }
            let many = n.clamp(2, 6);
            for i in 0..many {
                let (h, i) = (hash(i as i32, 5, 5), i as f32);
                let turn = t * (1.5 + 0.5 * h) + TAU * i / many as f32;
                let far = r * if hollow {
                    1.
                } else {
                    0.78 + 0.16 * (t * 2.1 + i * 2.).sin()
                };
                let at = by(mid, far * turn.cos(), far * turn.sin());
                let k = if hollow { 0.2 } else { 0.27 };
                put(Shape::Hex, at, d, k, 0., a(hot(0.55), 1.), window, cx);
            }
        }
        // The only one that is white and whole.
        Mood::Needs => {
            let k = (t / 2.8).fract();
            if hollow {
                put(Shape::Line, mid, d, 1., 0., a(ink, 1.), window, cx);
            } else {
                hex(mid, 0.92, a(ink, 1.), window);
            }
            put(
                Shape::Line,
                mid,
                d * 1.7,
                0.56 + 0.44 * k,
                0.,
                a(ink, 0.55 * (1. - k)),
                window,
                cx,
            );
        }
        Mood::Sleep => {
            let b = breath(t);
            put(
                Shape::Line,
                mid,
                d,
                1.,
                0.,
                a(acc, 0.28 + 0.2 * b),
                window,
                cx,
            );
            if !hollow {
                hex(mid, 0.22 + 0.3 * b, a(acc, 0.35 + 0.35 * b), window);
            }
        }
        // An edge with a piece missing; what is inside goes on.
        Mood::Away => {
            light(1.5, 3., 0.75, window);
            light(5., 1., 0.4, window);
            if !hollow {
                let k = 0.5 + 0.5 * (t * 2.4).sin();
                put(
                    Shape::Hex,
                    mid,
                    d,
                    0.4,
                    0.,
                    a(acc, 0.4 + 0.55 * k),
                    window,
                    cx,
                );
            }
        }
        Mood::Move { back } => {
            let k = (t / 1.5).fract();
            let way = if back { -1. } else { 1. };
            for i in 0..3 {
                let k = smooth(0., 1., k - i as f32 * 0.09);
                let shown = (k * PI).sin() * (1. - i as f32 * 0.32);
                let at = by(mid, way * r * (2. * k - 1.) * 0.95, 0.);
                hex(at, 0.55 - 0.1 * i as f32, a(hot(0.3), shown), window);
            }
            if hollow {
                put(Shape::Line, mid, d, 1., 0., a(acc, 0.5), window, cx);
            }
        }
    }
}

/// Seven cells in `d` px: six around one, clockwise from the right, the
/// middle last.
fn seven(i: usize) -> (f32, f32) {
    if i == 6 {
        return (0., 0.);
    }
    let a = TAU * i as f32 / 6.;
    (a.cos(), a.sin())
}

/// What cell `i` of the seven does: light, size and heat.
fn seven_at(mood: Mood, i: usize, t: f32) -> (f32, f32, f32) {
    let (x, y) = seven(i);
    let h = hash(i as i32, 1, 9);
    match mood {
        Mood::Idle | Mood::Stopped | Mood::Failed => (0.6, 0.8, 0.),
        Mood::Done => (0.95, 1., 0.),
        Mood::Dream => {
            let v = 0.5 + 0.5 * (t * (0.7 + 0.5 * h) + h * TAU).sin();
            (0.2 + 0.7 * v * v, 0.4 + 0.6 * v, 0.4 * v)
        }
        // Row by row, as one reads.
        Mood::Write => {
            const ORDER: [f32; 7] = [4., 6., 5., 2., 0., 1., 3.];
            let k = (t / 1.7).fract() * 9.;
            let on = smooth(0., 0.7, k - ORDER[i]) * (1. - smooth(8., 9., k));
            (
                0.14 + 0.8 * on,
                0.5 + 0.5 * on,
                on * (1. - (k - ORDER[i]) / 2.).max(0.),
            )
        }
        Mood::Work(Tool::Any) => {
            let k = if i == 6 {
                return (0.4 + 0.25 * (t * 3.2).sin(), 0.8, 0.);
            } else {
                1. - (t * 0.85 - i as f32 / 6.).rem_euclid(1.)
            };
            (0.14 + 0.86 * k * k, 0.7 + 0.3 * k, (k - 0.7) * 1.5)
        }
        // Out from the middle, over and over.
        Mood::Work(Tool::Run) => {
            let k = (t * 1.25 - if i == 6 { 0. } else { 0.3 }).rem_euclid(1.);
            let v = (-k * 3.2).exp();
            (0.14 + 0.86 * v, 0.6 + 0.4 * v, v * 0.6)
        }
        Mood::Work(Tool::Edit) => {
            let n = (t / 0.55).floor() as i32;
            let mut v: f32 = 0.;
            for back in 0..4 {
                if (hash(n - back, 4, 1) * 7.) as usize == i {
                    v = v.max((-(t - (n - back) as f32 * 0.55) / 0.7).exp());
                }
            }
            (0.16 + 0.84 * v, 0.6 + 0.4 * v, v * 0.7)
        }
        Mood::Work(Tool::Read) => {
            let d = x - 1.25 * (t * 2.1).sin();
            let v = (-d * d * 3.5).exp();
            (0.16 + 0.84 * v, 0.65 + 0.35 * v, v * 0.6)
        }
        Mood::Work(Tool::Search) => {
            let k = (t / 1.5).fract() * 2.2;
            let d = if i == 6 { 0. } else { 1. };
            let v = (-(k - d) * (k - d) * 6.).exp();
            let hit = if (hash((t / 1.5) as i32, 3, 3) * 6.) as usize == i {
                smooth(1., 1.2, k) * (1. - smooth(1.8, 2.2, k))
            } else {
                0.
            };
            (
                0.14 + (0.5 * v).max(hit * 0.86),
                0.5 + 0.5 * hit.max(v * 0.4),
                hit,
            )
        }
        Mood::Swarm => (0.3 + 0.12 * (t * 1.3 + h * TAU).sin(), 0.62, 0.),
        Mood::Needs => {
            let v = 0.5 - 0.5 * (t * TAU / 2.8).cos();
            if i == 6 {
                (1., 1., 1.)
            } else {
                (0.25 + 0.6 * v, 0.7 + 0.3 * v, 0.)
            }
        }
        Mood::Sleep => {
            let b = breath(t - 0.25 * if i == 6 { 0. } else { 1. });
            (0.2 + 0.35 * b, 0.3 + 0.32 * b, 0.)
        }
        Mood::Away => {
            if x > 0.1 {
                let v = 0.5 + 0.5 * (t * 3. + y * 1.6).sin();
                (0.45 + 0.5 * v, 0.9, 0.)
            } else if x < -0.1 {
                (0.22, 0.5, 0.)
            } else {
                (0., 0.3, 0.)
            }
        }
        Mood::Move { back } => {
            let k = (t / 1.5).fract() * 4.4 - 2.2;
            let d = x * if back { -1. } else { 1. } - k;
            let v = if d > 0. {
                (-d * d * 9.).exp()
            } else {
                (d * 1.3).exp()
            };
            (0.1 + 0.9 * v, 0.55 + 0.45 * v, v * v * 0.6)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn comb(
    mood: Mood,
    n: usize,
    mid: Point<Pixels>,
    d: f32,
    t: f32,
    alpha: f32,
    window: &mut Window,
    cx: &App,
) {
    let step = d / 3.;
    let base = match mood {
        Mood::Needs => hsla(color::INK),
        Mood::Failed => hsla(color::RED),
        Mood::Idle | Mood::Stopped => hsla(color::DOT_PAUSED),
        Mood::Dream => tint(super::DUSK, 1.),
        _ => tint(0., 1.),
    };
    for i in 0..7 {
        let (x, y) = seven(i);
        let (light, big, heat) = seven_at(mood, i, t);
        let c = if heat > 0.05 && mood != Mood::Needs {
            hot(heat.min(1.))
        } else {
            base
        };
        let at = by(mid, x * step, y * step);
        let c = c.opacity(light.clamp(0., 1.) * alpha);
        put(Shape::Hex, at, step * 1.1, big, 0., c, window, cx);
    }
    if mood == Mood::Swarm {
        for i in 0..n.clamp(2, 7) {
            let h = hash(i as i32, 2, 9);
            let turn = t * (1.1 + 0.9 * h) + h * TAU + i as f32;
            let far = step * (0.75 + 0.55 * (t * (1.3 + h) + i as f32).sin());
            let at = by(mid, far * turn.cos(), far * turn.sin());
            put(
                Shape::Hex,
                at,
                step * 0.62,
                1.,
                0.,
                hot(0.8).opacity(alpha),
                window,
                cx,
            );
        }
    }
}
