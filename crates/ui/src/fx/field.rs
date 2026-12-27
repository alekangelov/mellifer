//! What each cell of the comb around the message box does, as a function of
//! place and time: the "shaders" of the app, with one hexagon for a pixel.
//! Nothing here knows about GPUI, or remembers a frame.

use std::f32::consts::TAU;

use super::{Mood, Tool};

/// A cell of the comb around a box, measured from the middle of the box's top
/// edge in the design's pixels, `y` upwards.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Place {
    pub x: f32,
    pub y: f32,
    /// Row and column; row 0 is the first above the box.
    pub row: i32,
    pub col: i32,
    /// 0..1, different for each cell and always the same.
    pub seed: f32,
    /// 0..=1: the comb gets lost in the dark away from the box.
    pub fade: f32,
}

/// How a cell looks.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Cell {
    /// 0..=1.
    pub light: f32,
    /// 0..=1 of its place.
    pub size: f32,
    /// 0..=1: from the accent to nearly white.
    pub hot: f32,
}

/// Middle to middle, along a row and between rows.
pub(crate) const STEP: (f32, f32) = (17., 14.75);

pub(crate) fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let k = ((x - a) / (b - a)).clamp(0., 1.);
    k * k * (3. - 2. * k)
}

fn bump(d: f32, wide: f32) -> f32 {
    let k = d / wide;
    if k.abs() > 3. { 0. } else { (-k * k).exp() }
}

/// 0..1 for any three numbers.
pub(crate) fn hash(a: i32, b: i32, c: i32) -> f32 {
    let mut h = (a as u32)
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add((b as u32).wrapping_mul(0x85EB_CA77))
        .wrapping_add((c as u32).wrapping_mul(0xC2B2_AE3D));
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) >> 8) as f32 / 16_777_216.
}

/// Steps from one cell of a comb to another.
fn steps(p: &Place, x: f32, row: i32) -> f32 {
    let dr = (p.row - row).abs() as f32;
    let dx = (p.x - x).abs() / STEP.0;
    dr + (dx - dr / 2.).max(0.)
}

/// What the cells need to know beside their place.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    pub t: f32,
    /// Seconds in this mood.
    pub age: f32,
    /// Half the box's width.
    pub half: f32,
}

/// One line of writing takes this long.
const LINE: f32 = 1.7;
/// One pass of the reader over the page.
pub(crate) const PASS: f32 = 2.6;
/// From one look around to the next.
const PING: f32 = 2.1;
/// One trip of a chat that moves.
const TRIP: f32 = 2.5;
/// A breath of one that sleeps.
const BREATH: f32 = 5.2;

/// Where the writing is, -1..1 of the box.
pub(crate) fn pen(t: f32) -> f32 {
    -1. + 2. * (t / LINE).fract()
}

/// Where the reading is, a little past both ends of the box.
pub(crate) fn reader(t: f32) -> f32 {
    let k = (t / PASS).fract();
    -1.15 + 2.3 * (k * 0.6 + 0.4 * smooth(0., 1., k))
}

/// Where the look around starts, and how long ago it did.
pub(crate) fn ping(t: f32) -> (f32, f32) {
    let n = (t / PING).floor();
    (hash(n as i32, 7, 1) * 1.3 - 0.65, t - n * PING)
}

/// Where what moves is, from before one end to past the other.
pub(crate) fn traveller(t: f32, back: bool) -> f32 {
    let k = (t / TRIP).fract();
    let x = -1.3 + 2.6 * smooth(0., 1., k);
    if back { -x } else { x }
}

pub(crate) fn breath(t: f32) -> f32 {
    // In faster than out, like someone who sleeps.
    let k = (t / BREATH).fract();
    if k < 0.4 {
        smooth(0., 0.4, k)
    } else {
        1. - smooth(0.4, 1., k)
    }
}

/// Seconds between edits.
const EVERY: f32 = 0.44;

/// Where edit `n` back from now is, and how long ago it was made.
pub(crate) fn edit(t: f32, n: i32, half: f32) -> (f32, i32, f32) {
    let at = (t / EVERY).floor() as i32 - n;
    let x = (hash(at, 3, 5) * 1.8 - 0.9) * half;
    (x, (hash(at, 9, 2) * 4.) as i32, t - at as f32 * EVERY)
}

pub(crate) fn cell(mood: Mood, p: &Place, f: &Frame) -> Cell {
    let c = raw(mood, p, f);
    Cell {
        light: c.light.clamp(0., 1.),
        size: c.size.clamp(0., 1.),
        hot: c.hot.clamp(0., 1.),
    }
}

fn raw(mood: Mood, p: &Place, f: &Frame) -> Cell {
    let Frame { t, age, half } = *f;
    let lit = |light: f32, size: f32, hot: f32| Cell { light, size, hot };
    let inside = p.x.abs() < half + STEP.0;
    match mood {
        Mood::Idle => Cell::default(),
        // Clouds that drift and fold into each other, a few cells that
        // glint, and one thought that wanders through.
        Mood::Dream => {
            let (x, y) = (p.x, p.y);
            let warp = 2.1 * (y * 0.021 - t * 0.31 + (x * 0.004 + t * 0.11).sin()).sin();
            let a = (x * 0.0105 + t * 0.42 + warp).sin();
            let b = (x * 0.017 - t * 0.28 + y * 0.034 + 1.8 * (x * 0.006 + t * 0.19).sin()).sin();
            let cloud = smooth(-0.15, 1.6, a + b);
            let glint = (t * 0.45 + p.seed * TAU).sin().max(0.).powi(28);
            let (wx, wy) = (
                half * (0.72 * (t * 0.23).sin() + 0.2 * (t * 0.59 + 1.).sin()),
                40. + 30. * (t * 0.37 + 0.6).sin(),
            );
            let thought = bump((x - wx).hypot(y - wy), 27.);
            lit(
                0.5 * cloud + 0.55 * glint + 0.8 * thought,
                0.34 + 0.5 * cloud + 0.4 * thought,
                0.55 * thought + 0.5 * glint,
            )
        }
        // Words, line by line, from the left; lines written move up.
        Mood::Write => {
            let line = (t / LINE).floor() as i32 - p.row;
            if p.row < 0 || p.row > 4 || !inside {
                return Cell::default();
            }
            let cols = (half / STEP.0).floor();
            let c = p.x / STEP.0 + cols;
            let long = 2.
                * cols
                * if p.row == 0 {
                    1.
                } else {
                    0.62 + 0.38 * hash(line, 1, 1)
                };
            let gap = hash(line, (c * 0.999) as i32, 3) < 0.2;
            let head = (pen(t) + 1.) / 2. * 2. * cols;
            let old = 0.62f32.powi(p.row);
            if c > long || (p.row == 0 && c > head) {
                return lit(0., 0.2, 0.);
            }
            let near = if p.row == 0 {
                (-(head - c) / 3.2).exp()
            } else {
                0.
            };
            if gap && near < 0.3 {
                return lit(0., 0.2, 0.);
            }
            lit(0.62 * old + 0.38 * near, 0.7 + 0.3 * near, near)
        }
        // Lights that run along the rows, one row left, the next one right.
        Mood::Work(Tool::Any) => {
            let row = p.row.rem_euclid(8);
            let way = if row % 2 == 0 { 1. } else { -1. };
            let span = 2. * (half + 150.);
            let speed = 230. + 90. * hash(row, 4, 4);
            let mut light: f32 = 0.;
            for n in 0..2 {
                let from = hash(row, n, 8) * span * 0.35 + n as f32 * span * 0.5;
                let head = (t * speed + from).rem_euclid(span) - span / 2.;
                let behind = head - way * p.x;
                if (-STEP.0 * 0.6..150.).contains(&behind) {
                    light = light.max((-behind.max(0.) / 46.).exp());
                }
            }
            lit(0.95 * light, 0.42 + 0.55 * light, (light - 0.62) * 2.2)
        }
        // A command: arrowheads that drive outwards from the middle.
        Mood::Work(Tool::Run) => {
            let out = (p.x.abs() + p.row.unsigned_abs() as f32 * STEP.0 * 1.1) / 118.;
            let k = (out - t * 1.25).rem_euclid(1.);
            let light = (-k * 5.).exp() + 0.5 * smooth(0.93, 1., k);
            let far = 1. - smooth(half * 0.5, half + 120., p.x.abs());
            let light = light * (0.35 + 0.65 * far);
            lit(0.95 * light, 0.35 + 0.65 * light, (light - 0.6) * 1.6)
        }
        // An edit: a few cells in a row are set at once, here and there.
        Mood::Work(Tool::Edit) => {
            let mut best = lit(0., 0.2, 0.);
            for n in 0..8 {
                let (x, row, since) = edit(t, n, half);
                let long = 2.5 + 3. * hash(n - (t / EVERY).floor() as i32, 2, 2);
                let d = (p.x - x) / STEP.0;
                if p.row != row || d < 0. || d > long * smooth(0., 0.3, since) + 0.5 {
                    continue;
                }
                let new = (-since / 0.35).exp();
                let light = (1. - smooth(1.4, 3.4, since)) * (0.6 + 0.4 * new);
                if light > best.light {
                    best = lit(light, 0.62 + 0.38 * new, new);
                }
            }
            best
        }
        // A page that stands still, and an eye that passes over it.
        Mood::Work(Tool::Read) => {
            if !inside || p.row < 0 {
                return Cell::default();
            }
            let word = hash(p.row, p.col, 6) > 0.24 && p.row < 5;
            let d = p.x - reader(t) * half;
            let eye = bump(d, 15.);
            let read = if d < 0. { (d / 95.).exp() } else { 0. };
            let page = if word { 0.15 + 0.5 * read } else { 0. };
            lit(page + 0.9 * eye, 0.5 + 0.5 * eye.max(read * 0.5), eye)
        }
        // Rings that go out from here and there, and what they find.
        Mood::Work(Tool::Search) => {
            let (cx, since) = ping(t);
            let d = (p.x - cx * half).hypot(p.y - 14.);
            let r = since * 185.;
            let gone = 1. - smooth(PING * 0.55, PING, since);
            let ring = bump(d - r, 13.) * gone;
            let hit = if p.seed > 0.93 && r > d {
                (-(r - d) / 210.).exp()
            } else {
                0.
            };
            lit(0.06 + 0.8 * ring + hit, 0.32 + 0.4 * ring + 0.68 * hit, hit)
        }
        // The bees do the rest: this is the comb they fly over.
        Mood::Swarm => {
            let v = (p.seed * TAU + t * 0.9).sin() * (p.x * 0.012 - t * 0.5).sin();
            lit((0.02 + 0.13 * v).max(0.), 0.55, 0.)
        }
        // A beacon over the middle of the box, and rings that leave it.
        Mood::Needs => {
            let d = steps(p, 0., 2);
            let slow = 0.5 - 0.5 * (t * TAU / 2.8).cos();
            if d <= 1.4 {
                return lit(0.8 + 0.2 * slow, 1., 1.);
            }
            let k = (t / 2.8).fract();
            let ring = bump(d - 1.5 - k * 19., 1.) * (1. - k);
            lit(0.09 + 0.75 * ring, 0.45 + 0.5 * ring, ring)
        }
        // Low and small, up and down with its breath.
        Mood::Sleep => {
            let b = breath(t);
            let far = (p.x / (half * (0.7 + 0.2 * b))).hypot(p.y / (34. + 46. * b));
            let hill = 1. - smooth(0.35, 1., far);
            lit(hill * (0.28 + 0.5 * b), 0.26 + 0.36 * b * hill, 0.)
        }
        // Two halves with nothing between: calls from here die at the gap,
        // over there the work goes on.
        Mood::Away => {
            let x = p.x / half;
            if x.abs() < 0.2 {
                return Cell::default();
            }
            if x > 0. {
                let other = Place { x: p.x * 2., ..*p };
                let c = cell(Mood::Work(Tool::Any), &other, f);
                return lit(0.12 + 0.75 * c.light, c.size, c.hot);
            }
            let k = (t / 2.2).fract();
            let head = -1.2 + smooth(0., 0.8, k);
            let call = bump((x - head) * half, 20.) * (1. - smooth(0.65, 0.95, k));
            lit(0.1 + 0.65 * call, 0.4 + 0.3 * call, 0.)
        }
        // Seven cells that go over to the other side together.
        Mood::Move { back } => {
            let way = if back { -1. } else { 1. };
            let x = traveller(t, back) * half;
            let pack = 1. - smooth(1.2, 1.7, steps(p, x, 2));
            let behind = (x - p.x) * way;
            let row = (p.row - 2).abs();
            let trail = if behind > 0. && row <= 1 {
                (-behind / 80.).exp() * if row == 0 { 0.6 } else { 0.38 }
            } else {
                0.
            };
            lit(pack.max(trail).max(0.05), 0.4 + 0.6 * pack, 0.8 * pack)
        }
        // One wave out from the middle; what it lights cools down.
        Mood::Done => {
            let d = p.x.hypot(p.y * 1.6);
            let front = age * 760. - d;
            if front < 0. {
                return lit(0., 0.3, 0.);
            }
            let wave = (-front / 70.).exp();
            let warm = 0.55 * (-front / 420.).exp() * (1. - smooth(0.9, 1.5, age));
            lit(wave.max(warm), 0.55 + 0.45 * wave, wave * 0.9)
        }
        // The light runs down out of the comb.
        Mood::Failed | Mood::Stopped => {
            let level = 78. - age * 95. - 12. * p.seed;
            let k = smooth(-6., 10., level - p.y) * (1. - smooth(0.6, 1.2, age));
            lit(0.4 * k, 0.5, 0.)
        }
    }
}

/// The light on the edge of the box at one point of it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Rim {
    /// -1..1 across the box.
    pub x: f32,
    /// -1 at the top, 1 at the bottom.
    pub y: f32,
    /// 0..1 around, clockwise from the middle of the top.
    pub u: f32,
    /// Around the whole box, in the design's pixels.
    pub len: f32,
}

/// How bright the edge is there, 0..=1. `n` helpers are at work.
pub(crate) fn rim(mood: Mood, p: &Rim, f: &Frame, n: usize) -> f32 {
    raw_rim(mood, p, f, n).clamp(0., 1.)
}

fn raw_rim(mood: Mood, p: &Rim, f: &Frame, n: usize) -> f32 {
    let Frame { t, age, half } = *f;
    // How far behind a light at `head` that goes round clockwise, 0..1.
    let behind = |head: f32| (head - p.u).rem_euclid(1.);
    let ahead = |head: f32| (p.u - head).rem_euclid(1.);
    let top = p.y < -0.9;
    match mood {
        Mood::Idle => 0.,
        Mood::Dream => {
            let near = |c: f32| {
                let d = (p.u - c).rem_euclid(1.);
                bump(d.min(1. - d), 0.1)
            };
            0.07 + 0.5 * near(t * 0.03) + 0.4 * near(0.55 - t * 0.021)
        }
        Mood::Write => {
            let d = (pen(t) - p.x) * half;
            if top && d >= 0. {
                0.12 + 0.88 * (-d / 90.).exp()
            } else {
                0.1
            }
        }
        Mood::Work(Tool::Any) => {
            let tail = 250. / p.len;
            let k = |head: f32| (1. - behind(head) / tail).max(0.).powi(2);
            let head = t / 4.2;
            0.05 + k(head).max(k(head + 0.5))
        }
        Mood::Work(Tool::Run) => {
            // Out from the middle of the top, both ways, to meet below.
            let m = p.u.min(1. - p.u) * 2.;
            let k = |head: f32| {
                let d = (head - m).rem_euclid(1.);
                (1. - d / 0.24).max(0.).powi(2)
            };
            0.05 + k(t * 0.62).max(k(t * 0.62 + 0.5)) * (1. - 0.6 * m)
        }
        Mood::Work(Tool::Edit) => {
            let (x, _, since) = edit(t, 0, half);
            let on = bump(p.x * half - x - 25., 42.) * (-since / 0.3).exp();
            0.12 + if top { 0.88 * on } else { 0. }
        }
        Mood::Work(Tool::Read) => {
            let d = (p.x - reader(t)) * half;
            0.08 + 0.92 * bump(d, 20.)
        }
        Mood::Work(Tool::Search) => {
            let (cx, since) = ping(t);
            let d = ((p.x - cx) * half).hypot((p.y + 1.) * 50.);
            0.08 + 0.75 * bump(d - since * 185., 24.) * (1. - smooth(1., PING, since))
        }
        Mood::Swarm => {
            // Short ones, both ways, more of them the more are at work.
            let lights = (3 + n / 2).min(12);
            let tail = 74. / p.len;
            let mut k: f32 = 0.05;
            for i in 0..lights {
                let speed = 0.13 + 0.09 * hash(i as i32, 1, 4);
                let head = t * speed + hash(i as i32, 2, 4);
                let d = if i % 2 == 0 {
                    behind(head)
                } else {
                    ahead(-head)
                };
                k = k.max((1. - d / tail).max(0.).powi(2));
            }
            k
        }
        Mood::Needs => 0.82 - 0.18 * (t * TAU / 2.8).cos(),
        Mood::Sleep => 0.05 + 0.24 * breath(t),
        Mood::Away => {
            if p.x.abs() < 0.2 {
                return 0.;
            }
            let dash = (p.u * p.len / 13.).fract() < 0.5;
            let head = t / 3.4;
            let there = if p.x > 0. {
                (1. - behind(head) / 0.16).max(0.).powi(2)
            } else {
                0.
            };
            if dash { 0.34 + 0.66 * there } else { 0. }
        }
        Mood::Move { back } => {
            let way = if back { -1. } else { 1. };
            let d = (traveller(t, back) - p.x) * way * half;
            0.06 + if d >= 0. {
                0.94 * (-d / 85.).exp()
            } else {
                0.94 * bump(d, 14.)
            }
        }
        Mood::Done => {
            // Closes the edge from the top to the bottom, then lets go.
            let m = p.u.min(1. - p.u) * 2.;
            let on = smooth(0., 0.08, age * 1.7 - m);
            on * (1. - smooth(0.75, 1.5, age))
        }
        Mood::Failed => 0.85 * (1. - smooth(0.3, 1.2, age)),
        Mood::Stopped => 0.35 * (1. - smooth(0.1, 0.7, age)),
    }
}

/// Where helper `id` flies, in halves of the box and in pixels above it.
/// `swarm` goes from 0 (alone: wide, slow rounds) to 1 (one of many).
pub(crate) fn flight(id: u64, t: f32, swarm: f32) -> (f32, f32) {
    let (a, b) = ((id & 0xFFFF) as i32, (id >> 16 & 0xFFFF) as i32);
    let r = |n: i32| hash(a, b, n);
    let phase = r(1) * TAU;
    let alone = (
        0.52 * (t * 0.62 + phase).sin(),
        42. + 19. * (t * 1.24 + phase * 2.).sin(),
    );
    let (wide, high) = (0.24 + 0.2 * r(2), 0.5 + 0.35 * r(3));
    let many = (
        // They keep to a place of their own and drift together.
        1.45 * (r(4) - 0.5)
            + wide * (t * (0.55 + 0.5 * r(5)) + phase).sin()
            + 0.045 * (t * (2.1 + r(6)) + phase).sin()
            + 0.12 * (t * 0.31).sin(),
        46. + 34. * high * (t * (0.8 + 0.7 * r(7)) + r(8) * TAU).sin()
            + 5. * (t * 2.9 + phase).sin(),
    );
    let mix = |a: f32, b: f32| a + (b - a) * swarm;
    (
        mix(alone.0, many.0).clamp(-1.12, 1.12),
        mix(alone.1, many.1).max(13.),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const ALL: [Mood; 17] = [
        Mood::Idle,
        Mood::Dream,
        Mood::Write,
        Mood::Work(Tool::Any),
        Mood::Work(Tool::Run),
        Mood::Work(Tool::Edit),
        Mood::Work(Tool::Read),
        Mood::Work(Tool::Search),
        Mood::Swarm,
        Mood::Needs,
        Mood::Sleep,
        Mood::Away,
        Mood::Move { back: false },
        Mood::Move { back: true },
        Mood::Done,
        Mood::Failed,
        Mood::Stopped,
    ];

    fn places() -> Vec<Place> {
        let mut v = Vec::new();
        for row in -3..6 {
            for col in -24..=24 {
                v.push(Place {
                    x: (col as f32 + (row & 1) as f32 / 2.) * STEP.0,
                    y: 10. + row as f32 * STEP.1,
                    row,
                    col,
                    seed: hash(row, col, 0),
                    fade: 1.,
                });
            }
        }
        v
    }

    fn at(t: f32) -> Frame {
        Frame {
            t,
            age: t,
            half: 288.,
        }
    }

    #[test]
    fn everything_stays_in_range() {
        for mood in ALL {
            for i in 0..60 {
                let f = at(i as f32 * 0.37);
                for p in places() {
                    let c = cell(mood, &p, &f);
                    assert!(
                        c.light.is_finite() && (0. ..=1.).contains(&c.light),
                        "{mood:?} {c:?}"
                    );
                    assert!((0. ..=1.).contains(&c.size), "{mood:?} {c:?}");
                }
                for u in 0..100 {
                    let u = u as f32 / 100.;
                    let p = Rim {
                        x: (u * TAU).sin(),
                        y: -(u * TAU).cos(),
                        u,
                        len: 1360.,
                    };
                    let v = rim(mood, &p, &f, 20);
                    assert!((0. ..=1.).contains(&v), "{mood:?} {v}");
                }
            }
        }
    }

    /// Standing still, each state has a picture of its own.
    #[test]
    fn no_two_states_look_alike() {
        let shot = |m: Mood| -> Vec<f32> {
            let t = super::super::layer::still_at(m);
            places()
                .iter()
                .map(|p| cell(m, p, &Frame { age: 0.35, ..at(t) }).light.min(1.))
                .collect()
        };
        let all: Vec<_> = ALL
            .iter()
            .filter(|m| **m != Mood::Stopped)
            .map(|m| (m, shot(*m)))
            .collect();
        for (i, (a, x)) in all.iter().enumerate() {
            for (b, y) in &all[..i] {
                let d: f32 = x.iter().zip(y).map(|(a, b)| (a - b).abs()).sum();
                assert!(d / x.len() as f32 > 0.03, "{a:?} and {b:?}: {d}");
            }
        }
    }

    /// Never more than three times a second from dark to bright.
    #[test]
    fn nothing_flashes() {
        for mood in ALL {
            for p in places().iter().step_by(5) {
                let mut ups = Vec::new();
                let mut dark = true;
                for i in 0..1200 {
                    let t = i as f32 / 120.;
                    let v = cell(mood, p, &at(t)).light;
                    if dark && v > 0.55 {
                        ups.push(t);
                        dark = false;
                    } else if v < 0.15 {
                        dark = true;
                    }
                }
                for w in ups.windows(4) {
                    assert!(w[3] - w[0] >= 1., "{mood:?} at {} {}: {w:?}", p.x, p.row);
                }
            }
        }
    }

    #[test]
    fn helpers_stay_near_the_box() {
        for id in 0..40u64 {
            for i in 0..200 {
                for s in [0., 0.5, 1.] {
                    let (x, y) = flight(id * 0x9E37_79B9, i as f32 * 0.31, s);
                    assert!(x.abs() <= 1.12 && (13. ..=100.).contains(&y), "{x} {y}");
                }
            }
        }
    }
}
