//! Where the effects are drawn: one layer over the whole window.
//!
//! What moves would redraw everything 60 times a second if it sat in the
//! window's own view. So it only leaves a [`Slot`] there: where it is, and
//! what it shows. The [`Layer`] over the window reads the slots and paints
//! them, and it alone is asked for the next frame; the window below is
//! replayed. Nothing asks for one while nothing moves, or while the window
//! can't be seen.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    App, Bounds, ContentMask, Context, Entity, Font, Hsla, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, Pixels, Point, Render, SharedString, Styled, TextAlign, TextRun,
    Window, canvas, div, point, px, size,
};

use super::field::{self, Cell, Frame, Place, Rim, STEP, smooth};
use super::sprite::{self, Shape, put};
use super::{Mood, Scene, Tool, hot, marks, strength, tint};
use crate::{color, hsla, motion, theme, zoom};

/// What to draw in a slot.
#[derive(Debug, Clone)]
pub(crate) enum What {
    Mark {
        mood: Mood,
        n: usize,
        hollow: bool,
    },
    Comb {
        mood: Mood,
        n: usize,
    },
    /// The room for the comb around a box; the [`What::Edge`] with the same
    /// key says where that is.
    Stage(Scene),
    Edge {
        round: f32,
    },
    /// Light that runs over a line of text.
    Shine {
        text: SharedString,
        font: Font,
        size: Pixels,
    },
    /// The time since then, in unix seconds.
    Since {
        at: i64,
        font: Font,
        size: Pixels,
        color: Hsla,
    },
    /// Agents on their way between a middle and where each one works, as
    /// parts of the slot's size.
    Trips(Vec<(u64, (f32, f32), Mood)>),
}

#[derive(Debug, Clone)]
pub(crate) struct Slot {
    pub key: u64,
    pub what: What,
    pub at: Bounds<Pixels>,
    pub seen: Bounds<Pixels>,
    pub level: f32,
}

#[derive(Default)]
struct Board {
    slots: Vec<Slot>,
    /// What floats over the window, and how many slots were left before it:
    /// it hides those.
    covers: Vec<(Bounds<Pixels>, usize)>,
    /// Something lies over the window: draw below it, standing still.
    frozen: bool,
}

thread_local! {
    static BOARD: RefCell<Board> = RefCell::default();
    static STATE: RefCell<State> = RefCell::default();
}

/// The window is about to be drawn anew. `frozen` while something covers it.
pub fn begin(frozen: bool) {
    BOARD.with_borrow_mut(|b| {
        b.slots.clear();
        b.covers.clear();
        b.frozen = frozen;
    });
}

pub(crate) fn cover(at: Bounds<Pixels>) {
    BOARD.with_borrow_mut(|b| {
        let below = b.slots.len();
        b.covers.push((at, below));
    });
}

/// Leave `slot` for the layer. What is scrolled away isn't there at all.
pub(crate) fn leave(slot: Slot, window: &mut Window, cx: &mut App) {
    let b = slot.at.intersect(&slot.seen);
    if b.size.width <= px(0.) || b.size.height <= px(0.) {
        return;
    }
    let pair = matches!(slot.what, What::Stage(_));
    let frozen = BOARD.with_borrow_mut(|b| {
        b.slots.push(slot.clone());
        b.frozen
    });
    if frozen && !pair {
        STATE.with_borrow_mut(|s| s.paint(&slot, window, cx));
    }
}

/// How soon the next frame is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Pace {
    Still,
    /// Once a second.
    Tick,
    /// Small marks.
    Calm,
    Smooth,
}

#[derive(Default)]
struct State {
    /// Seconds that effects have moved for; it stands while they do.
    clock: f32,
    dt: f32,
    last: Option<Instant>,
    frame: u64,
    marks: HashMap<u64, Mark>,
    stages: HashMap<u64, Stage>,
}

struct Mark {
    mood: Mood,
    /// What it was before, and since when it isn't.
    from: Option<(Mood, f32)>,
    frame: u64,
}

/// A mark changes into another in this time.
const TURN: f32 = 0.32;
/// Forgotten when it wasn't drawn for this many frames.
const KEEP: u64 = 240;

impl State {
    fn advance(&mut self) {
        let now = Instant::now();
        let dt = self
            .last
            .replace(now)
            .map_or(0., |l| (now - l).as_secs_f32());
        // After a pause it goes on where it was.
        self.dt = if dt > 0.4 { 0.016 } else { dt };
        if motion::still() {
            self.dt = 0.;
        }
        let pace = if strength() == 1 { 0.65 } else { 1. };
        self.clock += self.dt * pace;
        self.frame += 1;
        let f = self.frame;
        self.marks.retain(|_, m| f - m.frame < KEEP);
        self.stages.retain(|_, s| f - s.frame < KEEP);
    }

    fn paint(&mut self, slot: &Slot, window: &mut Window, cx: &mut App) -> Pace {
        let seen = ContentMask { bounds: slot.seen };
        window.with_content_mask(Some(seen), |window| {
            window.paint_layer(|window| self.paint_in(slot, window, cx))
        })
    }

    fn paint_in(&mut self, slot: &Slot, window: &mut Window, cx: &mut App) -> Pace {
        let still = motion::still();
        let mid = slot.at.center();
        let d = f32::from(slot.at.size.height);
        match &slot.what {
            What::Mark { mood, n, hollow } => {
                let (moving, parts) = self.turn(slot.key, *mood);
                for (m, k) in parts.into_iter().flatten() {
                    let t = if still { still_at(m) } else { self.clock };
                    marks::mark(m, *n, *hollow, mid, d, t, k * slot.level, window, cx);
                }
                moving
            }
            What::Comb { mood, n } => {
                let (moving, parts) = self.turn(slot.key, *mood);
                for (m, k) in parts.into_iter().flatten() {
                    let t = if still { still_at(m) } else { self.clock };
                    marks::comb(m, *n, mid, d, t, k * slot.level, window, cx);
                }
                moving
            }
            What::Shine { text, font, size } => {
                if still || strength() == 0 {
                    return Pace::Still;
                }
                shine(slot, text, font, *size, self.clock, window, cx);
                Pace::Calm
            }
            What::Since {
                at,
                font,
                size,
                color,
            } => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                let now = now.map_or(*at, |d| d.as_secs() as i64);
                let text = SharedString::from(clock(now - at));
                let run = TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: color.opacity(slot.level),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                write(slot, text, *size, &[run], window, cx);
                Pace::Tick
            }
            What::Trips(trips) => {
                let mut pace = Pace::Still;
                for (key, to, mood) in trips {
                    let to = point(
                        slot.at.origin.x + slot.at.size.width * to.0,
                        slot.at.origin.y + slot.at.size.height * to.1,
                    );
                    if mood.is_work() && strength() > 0 {
                        trip(*key, mid, to, self.clock, still, window, cx);
                        if !still {
                            pace = Pace::Smooth;
                        }
                    }
                }
                pace
            }
            What::Edge { round } => {
                let area = BOARD.with_borrow(|b| {
                    let mut all = b.slots.iter().rev();
                    all.find_map(|s| match &s.what {
                        What::Stage(scene) if s.key == slot.key => Some((s.at, scene.clone())),
                        _ => None,
                    })
                });
                let Some((area, scene)) = area else {
                    return Pace::Still;
                };
                let covers = BOARD.with_borrow(|b| {
                    let all = b.covers.iter().map(|(c, _)| *c);
                    all.filter(|c| c.intersects(&area)).collect()
                });
                let stage = self
                    .stages
                    .entry(slot.key)
                    .or_insert_with(|| Stage::new(&scene, self.clock));
                stage.frame = self.frame;
                stage.look(&scene, self.clock);
                let room = Room {
                    area,
                    edge: slot.at,
                    round: *round,
                    zoom: zoom(),
                };
                stage.place(room, covers);
                stage.step(self.clock, self.dt, still);
                stage.draw(slot.level, self.clock, window, cx);
                if still || !stage.moves() {
                    Pace::Still
                } else if stage.slow() {
                    Pace::Calm
                } else {
                    Pace::Smooth
                }
            }
            What::Stage(_) => Pace::Still,
        }
    }

    /// What a mark shows now: one mood, or two while one turns into another.
    fn turn(&mut self, key: u64, mood: Mood) -> (Pace, [Option<(Mood, f32)>; 2]) {
        let now = self.clock;
        let m = self.marks.entry(key).or_insert(Mark {
            mood,
            from: None,
            frame: 0,
        });
        m.frame = self.frame;
        if m.mood != mood {
            m.from = Some((m.mood, now));
            m.mood = mood;
        }
        let k = m.from.map_or(1., |(_, at)| (now - at) / TURN);
        if k >= 1. || motion::still() {
            m.from = None;
        }
        let pace = if motion::still() || (!mood.moves() && m.from.is_none()) {
            Pace::Still
        } else {
            Pace::Calm
        };
        let k = smooth(0., 1., k);
        let old = m.from.map(|(m, _)| (m, 1. - k));
        (
            pace,
            [old, Some((mood, if old.is_some() { k } else { 1. }))],
        )
    }
}

/// The moment a state stands at under "Reduce motion": the one that shows
/// best what it is.
pub(crate) fn still_at(m: Mood) -> f32 {
    match m {
        Mood::Write => 1.7 * 5. + 1.05,
        Mood::Work(Tool::Read) => 1.5,
        Mood::Work(Tool::Search) => 2.1 * 4. + 0.8,
        Mood::Work(Tool::Edit) => 7.3,
        Mood::Needs => 2.8 * 0.5,
        Mood::Sleep => 5.2 * 0.4,
        Mood::Away => 2.2 * 3. + 0.75,
        // On its way in the comb and in the small marks, which go faster.
        Mood::Move { .. } => 2.5 * 1.62,
        _ => 11.6,
    }
}

/// Letters that light up as a band of light passes over them.
fn shine(
    slot: &Slot,
    text: &SharedString,
    font: &Font,
    size: Pixels,
    t: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let n = text.chars().count() as f32;
    let at = (t / (1.2 + n / 45.)).rem_euclid(1.) * (n + 16.) - 8.;
    let ink = hsla(color::INK);
    let mut runs: Vec<TextRun> = Vec::new();
    let mut add = |len: usize, a: f32| {
        // Letters the band doesn't touch are one run.
        let color = ink.opacity(a);
        match runs.last_mut() {
            Some(r) if r.color == color => r.len += len,
            _ => runs.push(TextRun {
                len,
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }),
        }
    };
    for (i, ch) in text.chars().enumerate() {
        let d = (i as f32 - at) / 4.;
        add(
            ch.len_utf8(),
            if d.abs() < 2.2 {
                (-d * d).exp() * slot.level
            } else {
                0.
            },
        );
    }
    write(slot, text.clone(), size, &runs, window, cx);
}

/// `0:14`, `12:03`, `1:02:03`.
fn clock(s: i64) -> String {
    let s = s.max(0);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// One line of text from the left of `slot`.
fn write(
    slot: &Slot,
    text: SharedString,
    size: Pixels,
    runs: &[TextRun],
    window: &mut Window,
    cx: &mut App,
) {
    let line = window.text_system().shape_line(text, size, runs, None);
    let _ = line.paint(
        slot.at.origin,
        slot.at.size.height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// A bee between the middle and where its agent works, there and back.
fn trip(
    key: u64,
    from: Point<Pixels>,
    to: Point<Pixels>,
    t: f32,
    still: bool,
    window: &mut Window,
    cx: &App,
) {
    let z = zoom();
    let a = field::hash(key as i32, 1, 1);
    let long = 5.4 + 2. * a;
    let k = if still { 0.2 } else { (t / long + a).fract() };
    let (dx, dy) = (f32::from(to.x - from.x), f32::from(to.y - from.y));
    let far = dx.hypot(dy).max(1.);
    let place = |k: f32| {
        // Out on one side of the line, back on the other.
        let s = if k < 0.5 { k * 2. } else { 2. - k * 2. };
        let side = if k < 0.5 { 1. } else { -1. };
        let s = smooth(0., 1., s);
        let bow = side * 0.11 * far * (s * std::f32::consts::PI).sin();
        (dx * s - dy / far * bow, dy * s + dx / far * bow)
    };
    let (p, q) = (place(k), place((k + 0.012).fract()));
    let turn = (q.0 - p.0).atan2(-(q.1 - p.1));
    let at = |p: (f32, f32)| point(from.x + px(p.0), from.y + px(p.1));
    put(
        Shape::Glow,
        at(p),
        52. * z,
        1.,
        0.,
        tint(0., 0.34),
        window,
        cx,
    );
    if !still {
        for i in 1..=5 {
            let i = i as f32;
            let p = at(place((k - 0.011 * i).rem_euclid(1.)));
            put(
                Shape::Hex,
                p,
                6. * z,
                1. - 0.12 * i,
                0.,
                tint(0., 0.55 - 0.09 * i),
                window,
                cx,
            );
        }
    }
    put(Shape::Bee, at(p), 16. * z, 1., turn, hot(0.85), window, cx);
}

/// Where a stage is.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Room {
    area: Bounds<Pixels>,
    edge: Bounds<Pixels>,
    round: f32,
    zoom: f32,
}

struct Bee {
    id: u64,
    /// When it left, and when it turned home.
    out: f32,
    home: Option<f32>,
    x: f32,
    y: f32,
    turn: f32,
}

/// Out of the comb, and into it.
const SPLIT: f32 = 0.5;
const OUT: f32 = 1.35;
const HOME: f32 = 0.95;
/// More than this many bees are not told apart.
const MOST: usize = 40;

/// The comb around one message box, and what is alive in it.
struct Stage {
    mood: Mood,
    since: f32,
    level: f32,
    swarm: f32,
    /// How white, red, grey and dusky the light is.
    tone: [f32; 4],
    bees: Vec<Bee>,
    room: Option<(Room, Vec<Bounds<Pixels>>)>,
    places: Vec<Place>,
    cells: Vec<Cell>,
    rims: Vec<(Rim, Piece)>,
    rim: Vec<f32>,
    fresh: bool,
    frame: u64,
}

/// A piece of a box's edge, in the design's pixels from its corner.
#[derive(Debug, Clone, Copy)]
enum Piece {
    /// Its middle and its size.
    Side((f32, f32), (f32, f32)),
    /// Part of a round corner, from here to there.
    Arc((f32, f32), (f32, f32)),
}

fn tone(m: Mood) -> [f32; 4] {
    match m {
        Mood::Needs => [1., 0., 0., 0.],
        Mood::Failed => [0., 1., 0., 0.],
        Mood::Stopped => [0., 0., 1., 0.],
        Mood::Sleep => [0., 0., 0.45, 0.6],
        Mood::Dream => [0., 0., 0., 1.],
        _ => [0.; 4],
    }
}

/// How long a mood that ends goes on for.
fn ends(m: Mood) -> Option<f32> {
    match m {
        Mood::Idle => Some(0.),
        Mood::Done => Some(1.55),
        Mood::Failed => Some(1.2),
        Mood::Stopped => Some(0.9),
        _ => None,
    }
}

impl Stage {
    fn new(scene: &Scene, now: f32) -> Stage {
        // What had ended before it was looked at doesn't end again.
        let mood = match scene.mood {
            m if ends(m).is_some() => Mood::Idle,
            m => m,
        };
        Stage {
            mood,
            since: now - 20.,
            level: 0.,
            swarm: if scene.bees.len() > 1 { 1. } else { 0. },
            tone: tone(mood),
            bees: scene
                .bees
                .iter()
                .map(|b| Bee::new(b.0, now - 20.))
                .collect(),
            room: None,
            places: Vec::new(),
            cells: Vec::new(),
            rims: Vec::new(),
            rim: Vec::new(),
            fresh: true,
            frame: 0,
        }
    }

    /// Nothing in it goes fast enough to need every frame of the display.
    fn slow(&self) -> bool {
        matches!(self.mood, Mood::Sleep | Mood::Needs) && self.bees.is_empty()
    }

    /// Take in what is going on now.
    fn look(&mut self, scene: &Scene, now: f32) {
        let quiet = ends(self.mood).is_some();
        if scene.mood != self.mood && !(quiet && ends(scene.mood).is_some()) {
            self.mood = scene.mood;
            self.since = now;
        }
        let ids = &scene.bees[..scene.bees.len().min(MOST)];
        // Many that end at once come in one after the other.
        let mut last = 0.;
        let mut late = 0.;
        for (id, _) in ids {
            match self.bees.iter_mut().find(|b| b.id == *id) {
                Some(b) => b.home = None,
                None => {
                    // One after the other out of the comb.
                    self.bees.push(Bee::new(*id, now + late));
                    late += 0.11;
                }
            }
        }
        for b in &mut self.bees {
            if b.home.is_none() && !ids.iter().any(|(id, _)| *id == b.id) {
                b.home = Some(now + last);
                last = (last + 0.09_f32).min(0.9);
            }
        }
        self.bees
            .retain(|b| b.home.is_none_or(|at| now - at < HOME + 0.7));
    }

    fn age(&self, now: f32) -> f32 {
        now - self.since
    }

    /// Lay out the cells, when the box or what lies over it moved.
    fn place(&mut self, room: Room, covers: Vec<Bounds<Pixels>>) {
        if self
            .room
            .as_ref()
            .is_some_and(|(r, c)| *r == room && *c == covers)
        {
            return;
        }
        let old: HashMap<(i32, i32), Cell> = self
            .places
            .iter()
            .zip(&self.cells)
            .map(|(p, c)| ((p.row, p.col), *c))
            .collect();
        let z = room.zoom;
        let (area, edge) = (room.area, room.edge);
        let half = f32::from(edge.size.width) / 2. / z;
        let high = f32::from(edge.size.height) / z;
        let up = f32::from(edge.top() - area.top()) / z;
        let down = f32::from(area.bottom() - edge.top()) / z;
        let left = f32::from(edge.center().x - area.left()) / z;
        let right = f32::from(area.right() - edge.center().x) / z;
        self.places.clear();
        let rows = -((down / STEP.1) as i32)..=((up / STEP.1) as i32);
        let cols = ((half + REACH.0) / STEP.0) as i32 + 1;
        for row in rows {
            for col in -cols..=cols {
                let x = (col as f32 + row.rem_euclid(2) as f32 / 2.) * STEP.0;
                let y = 10.5 + row as f32 * STEP.1;
                let r = STEP.0 / 2.;
                let shown = y + r < up && -y + r < down && r - x < left && x + r < right;
                let below = -y > high;
                // Behind the box there is nothing to see.
                let behind = x.abs() < half + r + 1. && y < r && -y < high + r;
                if !shown || behind {
                    continue;
                }
                let dx = (x.abs() - half).max(0.) / REACH.0;
                let dy = if below { -y - high } else { y.max(0.) } / REACH.1;
                // Beside the box it gets lost towards the bottom.
                let low = 1. - 0.92 * smooth(0., high + 8., -y);
                let fade = low * (1. - smooth(0.1, 1., dx.hypot(dy)));
                let at = point(edge.center().x + px(x * z), edge.top() - px(y * z));
                let covered = covers.iter().any(|c| c.dilate(px(r * z)).contains(&at));
                if fade < 0.02 || covered {
                    continue;
                }
                self.places.push(Place {
                    x,
                    y,
                    row,
                    col,
                    seed: field::hash(row, col, 0),
                    fade,
                });
            }
        }
        self.cells = self
            .places
            .iter()
            .map(|p| old.get(&(p.row, p.col)).copied().unwrap_or_default())
            .collect();
        self.rims = rims(half * 2., high, room.round);
        self.rim.resize(self.rims.len(), 0.);
        self.room = Some((room, covers));
    }

    fn half(&self) -> f32 {
        self.room
            .as_ref()
            .map_or(1., |(r, _)| f32::from(r.edge.size.width) / 2. / r.zoom)
    }

    /// Move everything `dt` on towards what the mood asks for. Nothing jumps:
    /// a cell goes from what it shows to what it should show.
    fn step(&mut self, now: f32, dt: f32, still: bool) {
        let age = self.age(now);
        let over = ends(self.mood).is_some_and(|e| age > e);
        let half = self.half();
        let to = if over && self.bees.is_empty() { 0. } else { 1. };
        let jump = still || std::mem::take(&mut self.fresh);
        // Towards `to`, at `rate`.
        let ease = |now: f32, to: f32, rate: f32| {
            if jump {
                to
            } else {
                motion::approach(now, to, rate, dt)
            }
        };
        self.level = if still {
            to
        } else {
            motion::approach(self.level, to, 5., dt)
        };
        let out = self.bees.iter().filter(|b| b.home.is_none()).count();
        self.swarm = ease(self.swarm, if out > 1 { 1. } else { 0. }, 1.8);
        let want = tone(self.mood);
        for (t, w) in self.tone.iter_mut().zip(want) {
            *t = ease(*t, w, 6.);
        }
        if still {
            // Bees sit where they work.
            self.bees.retain(|b| b.home.is_none());
        }
        for b in &mut self.bees {
            b.fly(now, half, self.swarm, still);
        }

        let f = Frame {
            t: if still { still_at(self.mood) } else { now },
            age: if still { 0.4 } else { age },
            half,
        };
        // Those that light up the comb right now.
        let lights: Vec<(f32, f32, f32)> = self
            .bees
            .iter()
            .filter(|b| now > b.out)
            .map(|b| (b.x, b.y, if b.home.is_some() { 0.45 } else { 0.8 }))
            .collect();
        let rings: Vec<(f32, f32)> = self
            .bees
            .iter()
            .filter_map(|b| {
                let came = b.home.map(|h| now - h - HOME);
                match came {
                    Some(a) if a > 0. => Some((a, 0.45)),
                    None if (0. ..0.9).contains(&(now - b.out)) => Some((now - b.out, 0.8)),
                    _ => None,
                }
            })
            .filter(|_| !still)
            .collect();
        for (p, c) in self.places.iter().zip(&mut self.cells) {
            let mut want = if over {
                Cell::default()
            } else {
                field::cell(self.mood, p, &f)
            };
            for (x, y, k) in &lights {
                let (dx, dy) = (p.x - x, p.y - y);
                if dx.abs() < 40. && dy.abs() < 40. {
                    let near = (-(dx * dx + dy * dy) / 230.).exp() * k;
                    want.light = want.light.max(near);
                    want.size = want.size.max(0.4 + 0.6 * near);
                }
            }
            for (a, k) in &rings {
                let d = (p.x.hypot(p.y) - a * 270.) / 15.;
                if d.abs() < 2.5 {
                    let v = (-d * d).exp() * (1. - a / 0.9).max(0.) * k;
                    want.light = want.light.max(v);
                    want.size = want.size.max(0.4 + 0.6 * v);
                }
            }
            if jump {
                *c = want;
                continue;
            }
            // A new mood spreads from the middle, and settles in.
            let here = age - p.x.abs() / 1100.;
            if here < 0. {
                continue;
            }
            let settle = 0.35 + 0.65 * smooth(0., 0.45, here);
            let rate = settle * if want.light > c.light { 24. } else { 9. };
            let k = 1. - (-rate * dt).exp();
            c.light += (want.light - c.light) * k;
            c.size += (want.size - c.size) * k;
            c.hot += (want.hot - c.hot) * k;
        }
        for ((p, _), v) in self.rims.iter().zip(&mut self.rim) {
            let want = if over {
                0.
            } else {
                field::rim(self.mood, p, &f, out)
            };
            *v = ease(*v, want, if want > *v { 34. } else { 13. });
        }
    }

    fn moves(&self) -> bool {
        ends(self.mood).is_none() || self.level > 0.008 || !self.bees.is_empty()
    }

    fn color(&self, turn: f32) -> Hsla {
        let [ink, red, grey, dusk] = self.tone;
        let mut c = hsla_mix(
            tint(turn + super::DUSK * dusk, 1.),
            hsla(color::DOT_PAUSED),
            grey,
        );
        c = hsla_mix(c, hsla(color::RED), red);
        hsla_mix(c, hsla(color::INK), ink)
    }

    fn draw(&self, level: f32, now: f32, window: &mut Window, cx: &App) {
        let strong = [0., 0.5, 1.][strength() as usize];
        let level = self.level * level * strong;
        let Some((room, _)) = self.room.as_ref().filter(|_| level > 0.004) else {
            return;
        };
        let z = room.zoom;
        let top = point(room.edge.center().x, room.edge.top());
        let at = |x: f32, y: f32| point(top.x + px(x * z), top.y - px(y * z));
        let base = self.color(0.);
        let high = hsla_mix(self.color(0.), hsla(color::SAGE_HI), 1. - self.tone[0]);
        // The same light is stronger on black than on white.
        let on = if theme::is_light() { 0.8 } else { 1. };

        // Its glow, from the light in each part of the comb.
        const PART: f32 = 62.;
        let mut parts: HashMap<i32, (f32, f32)> = HashMap::new();
        for (p, c) in self.places.iter().zip(&self.cells) {
            let v = c.light * p.fade;
            let e = parts.entry((p.x / PART).round() as i32).or_default();
            *e = (e.0 + v, e.1 + v * p.y);
        }
        let (area, edge) = (room.area, room.edge);
        let around = [
            Bounds::from_corners(area.origin, point(area.right(), edge.top())),
            Bounds::from_corners(
                point(area.left(), edge.top()),
                point(edge.left(), area.bottom()),
            ),
            Bounds::from_corners(point(edge.right(), edge.top()), area.bottom_right()),
        ];
        for (i, (sum, y)) in parts {
            if sum < 0.2 {
                continue;
            }
            let x = i as f32 * PART;
            let a = (sum * 0.022).min(0.2) * level * on;
            let mid = at(x, y / sum);
            let draw = |window: &mut Window| {
                put(
                    Shape::Glow,
                    mid,
                    210. * z,
                    1.,
                    0.,
                    base.opacity(a),
                    window,
                    cx,
                );
            };
            // Nothing lights up the box from within.
            let reach = 105. * z;
            let touches =
                |b: &Bounds<Pixels>| b.dilate(px(reach)).contains(&mid) && b.size.width > px(0.);
            for bounds in around.into_iter().filter(touches) {
                window.with_content_mask(Some(ContentMask { bounds }), draw);
            }
        }

        let warm: Vec<Hsla> = (0..=8)
            .map(|i| hsla_mix(base, high, i as f32 / 8.))
            .collect();
        let line = base.opacity(1.);
        let d = STEP.0 * 0.98 * z;
        for (p, c) in self.places.iter().zip(&self.cells) {
            let fade = p.fade * level;
            let mid = at(p.x, p.y);
            // The empty comb is always there, faintly.
            let empty = (0.11 + 0.12 * c.light) * fade * on;
            put(Shape::Line, mid, d, 1., 0., line.opacity(empty), window, cx);
            let a = (c.light * 0.92).min(1.) * fade * on;
            if a > 0.01 {
                let hot = warm[(c.hot.clamp(0., 1.) * 8.) as usize];
                let big = 0.2 + 0.72 * c.size.min(1.);
                put(Shape::Hex, mid, d, big, 0., hot.opacity(a), window, cx);
            }
        }

        self.draw_rim(room, level, base, high, window, cx);
        for b in &self.bees {
            b.draw(&at, z, now, level, window, cx);
        }
    }

    fn draw_rim(
        &self,
        room: &Room,
        level: f32,
        base: Hsla,
        high: Hsla,
        window: &mut Window,
        cx: &App,
    ) {
        let z = room.zoom;
        let o = room.edge.origin;
        let at = |p: (f32, f32)| point(o.x + px(p.0 * z), o.y + px(p.1 * z));
        let r = px((room.round - 0.5) * z);
        // An edge that is lit all around needs less.
        let glow = 0.19 - 0.08 * self.tone[0];
        let mut far = 0.;
        for ((_, piece), v) in self.rims.iter().zip(&self.rim) {
            let (mid, long) = match piece {
                Piece::Side(mid, size) => (at(*mid), size.0.max(size.1)),
                Piece::Arc(a, _) => (at(*a), 5.),
            };
            far += long;
            let a = v * level;
            if a < 0.012 {
                continue;
            }
            let c = hsla_mix(base, high, (v - 0.72).max(0.) * 2.6).opacity(a.min(1.));
            match piece {
                // Plain rectangles: the cheapest thing there is to draw.
                Piece::Side(_, wh) => {
                    let wh = size(px(wh.0 * z), px(wh.1 * z));
                    window.paint_quad(gpui::fill(Bounds::centered_at(mid, wh), c));
                }
                Piece::Arc(from, to) => {
                    let mut p = PathBuilder::stroke(px(WIDE * z));
                    p.move_to(at(*from));
                    p.arc_to(point(r, r), px(0.), false, true, at(*to));
                    if let Ok(p) = p.build() {
                        window.paint_path(p, c);
                    }
                }
            }
            if far > 26. {
                far = 0.;
                if *v > 0.2 {
                    let c = base.opacity(glow * a);
                    put(Shape::Glow, mid, 66. * z, 1., 0., c, window, cx);
                }
            }
        }
    }
}

/// How far the comb reaches beside the box and above it.
const REACH: (f32, f32) = (190., 92.);

fn hsla_mix(a: Hsla, b: Hsla, k: f32) -> Hsla {
    if k <= 0.003 {
        return a;
    }
    let (x, y) = (gpui::Rgba::from(a), gpui::Rgba::from(b));
    let m = |a: f32, b: f32| a + (b - a) * k.min(1.);
    gpui::Rgba {
        r: m(x.r, y.r),
        g: m(x.g, y.g),
        b: m(x.b, y.b),
        a: m(x.a, y.a),
    }
    .into()
}

impl Bee {
    fn new(id: u64, out: f32) -> Bee {
        Bee {
            id,
            out,
            home: None,
            x: 0.,
            y: 6.,
            turn: 0.,
        }
    }

    fn fly(&mut self, now: f32, half: f32, swarm: f32, still: bool) {
        let t = if still { 40. } else { now };
        let (x, y) = field::flight(self.id, t, swarm);
        let mut k = if still {
            1.
        } else {
            smooth(SPLIT * 0.6, OUT, now - self.out)
        };
        if let Some(h) = self.home {
            k *= 1. - smooth(0., HOME, now - h);
        }
        let split = smooth(0., SPLIT, now - self.out) * (1. - k);
        let was = (self.x, self.y);
        let side = (field::hash(self.id as i32, 3, 3) - 0.5) * 60.;
        let bow = (k * std::f32::consts::PI).sin();
        self.x = x * half * k + side * bow;
        self.y = 6. + 20. * split + (y - 6.) * k + 12. * bow;
        let (dx, dy) = (self.x - was.0, self.y - was.1);
        if dx.hypot(dy) > 0.05 {
            let to = dx.atan2(dy);
            // The short way round.
            let d = (to - self.turn + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                - std::f32::consts::PI;
            self.turn += d * 0.18;
        }
        if still {
            self.turn = side / 60.;
        }
    }

    fn draw(
        &self,
        at: &impl Fn(f32, f32) -> Point<Pixels>,
        z: f32,
        now: f32,
        level: f32,
        window: &mut Window,
        cx: &App,
    ) {
        let still = motion::still();
        let a = if still { 9. } else { now - self.out };
        if a < 0. {
            return;
        }
        // The cell it comes from swells and becomes two.
        if a < SPLIT * 1.5 {
            let k = a / (SPLIT * 1.5);
            let c = hot(0.5).opacity((1. - smooth(0.55, 1., k)) * level);
            let big = 0.55 + 0.45 * smooth(0., 0.25, k) - 0.35 * smooth(0.45, 1., k);
            put(Shape::Hex, at(0., 8.), 27. * z, big, 0., c, window, cx);
        }
        let gone = self.home.map_or(0., |h| smooth(HOME * 0.8, HOME, now - h));
        let k = level * (1. - gone);
        let mid = at(self.x, self.y);
        put(
            Shape::Glow,
            mid,
            50. * z,
            1.,
            0.,
            tint(0., 0.36 * k),
            window,
            cx,
        );
        let bee = smooth(SPLIT * 0.7, SPLIT * 1.4, a);
        if bee < 1. {
            let c = hot(0.7).opacity((1. - bee) * k);
            put(Shape::Hex, mid, 21. * z, 1. - 0.3 * bee, 0., c, window, cx);
        }
        put(
            Shape::Bee,
            mid,
            17. * z,
            1.,
            self.turn,
            hot(0.85).opacity(bee * k),
            window,
            cx,
        );
    }
}

/// How wide the light on an edge is.
const WIDE: f32 = 1.5;

/// The pieces of a box's edge, clockwise from where its top side starts, and
/// what the light there depends on.
fn rims(w: f32, h: f32, r: f32) -> Vec<(Rim, Piece)> {
    const LONG: f32 = 5.;
    let r = r.min(w / 2.).min(h / 2.).max(0.);
    let len = edge_len(w, h, r);
    let rim = |s: f32| {
        let (x, y) = on_edge(s, w, h, r);
        Rim {
            x: 2. * x / w - 1.,
            y: 2. * y / h - 1.,
            u: ((s - (w / 2. - r)) / len).rem_euclid(1.),
            len,
        }
    };
    // Its middle is on the line of the border, which is 1 px wide.
    let inside = |s: f32| {
        let (x, y) = on_edge(s, w, h, r);
        let k = |v: f32, max: f32| 0.5 + v / max * (max - 1.);
        (k(x, w), k(y, h))
    };
    let mut out = Vec::new();
    let sides = [w - 2. * r, h - 2. * r, w - 2. * r, h - 2. * r];
    let arc = std::f32::consts::TAU * r / 4.;
    let mut s = 0.;
    for (n, side) in sides.into_iter().enumerate() {
        let many = (side / LONG).ceil().max(1.);
        let long = side / many;
        for i in 0..many as usize {
            let mid = s + (i as f32 + 0.5) * long;
            let wh = if n % 2 == 0 {
                (long, WIDE)
            } else {
                (WIDE, long)
            };
            out.push((rim(mid), Piece::Side(inside(mid), wh)));
        }
        s += side;
        for i in 0..3 {
            if r < 1. {
                break;
            }
            let from = s + i as f32 * arc / 3.;
            let to = from + arc / 3.;
            out.push((rim(from + arc / 6.), Piece::Arc(inside(from), inside(to))));
        }
        s += arc;
    }
    out
}

fn edge_len(w: f32, h: f32, r: f32) -> f32 {
    2. * (w - 2. * r) + 2. * (h - 2. * r) + std::f32::consts::TAU * r
}

/// The point `s` px along the edge of a box with round corners, clockwise
/// from where the top side starts.
fn on_edge(s: f32, w: f32, h: f32, r: f32) -> (f32, f32) {
    use std::f32::consts::TAU;
    let (iw, ih, arc) = (w - 2. * r, h - 2. * r, TAU * r / 4.);
    let mut s = s.rem_euclid(edge_len(w, h, r));
    // Each side, then the corner after it: length, start, direction, centre.
    let sides = [
        (iw, (r, 0.), (1., 0.), (w - r, r)),
        (ih, (w, r), (0., 1.), (w - r, h - r)),
        (iw, (w - r, h), (-1., 0.), (r, h - r)),
        (ih, (0., h - r), (0., -1.), (r, r)),
    ];
    for (n, (len, from, dir, mid)) in sides.into_iter().enumerate() {
        if s <= len {
            return (from.0 + dir.0 * s, from.1 + dir.1 * s);
        }
        s -= len;
        if s <= arc {
            let a = (n as f32 - 1.) * TAU / 4. + s / r;
            return (mid.0 + r * a.cos(), mid.1 + r * a.sin());
        }
        s -= arc;
    }
    (r, 0.)
}

/// The view over the window that draws what moves. Put it after everything
/// it may lie over.
#[derive(Default)]
pub struct Layer {
    waiting: bool,
    stats: Stats,
}

/// What the layer cost, told with `MELLIFER_FX_STATS=1`.
#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    frames: u32,
    sprites: usize,
    took: Duration,
    worst: Duration,
}

impl Stats {
    fn add(&mut self, took: Duration) {
        static ON: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(|| std::env::var_os("MELLIFER_FX_STATS").is_some());
        let sprites = sprite::drawn();
        if !*ON {
            return;
        }
        self.frames += 1;
        self.sprites += sprites;
        self.took += took;
        self.worst = self.worst.max(took);
        let since = *self.since.get_or_insert_with(Instant::now);
        if since.elapsed() < Duration::from_secs(1) {
            return;
        }
        let n = self.frames.max(1);
        eprintln!(
            "effects: {n} frames, {} µs each, {} µs at most, {} sprites",
            (self.took / n).as_micros(),
            self.worst.as_micros(),
            self.sprites / n as usize,
        );
        *self = Stats::default();
    }
}

impl Layer {
    fn paint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let slots = BOARD.with_borrow(|b| {
            if b.frozen {
                Vec::new()
            } else {
                let hidden = |i: usize, s: &Slot| {
                    // The comb goes around what floats over it.
                    !matches!(s.what, What::Edge { .. } | What::Stage(_))
                        && b.covers
                            .iter()
                            .any(|(c, below)| i < *below && c.intersects(&s.at))
                };
                let all = b.slots.iter().enumerate();
                all.filter(|(i, s)| !hidden(*i, s))
                    .map(|(_, s)| s.clone())
                    .collect()
            }
        });
        if slots.is_empty() {
            return;
        }
        let start = Instant::now();
        let mut pace = Pace::Still;
        STATE.with_borrow_mut(|s| {
            s.advance();
            for slot in &slots {
                pace = pace.max(s.paint(slot, window, cx));
            }
        });
        self.stats.add(start.elapsed());
        if pace != Pace::Still {
            self.ask(pace, window, cx);
        }
    }

    fn ask(&mut self, pace: Pace, window: &Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.waiting, true) {
            return;
        }
        if pace == Pace::Tick {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                this.update(cx, |l, cx| {
                    l.waiting = false;
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }
        let every = if pace == Pace::Smooth && strength() > 1 {
            Duration::from_millis(15)
        } else {
            motion::FRAME
        };
        again(cx.entity(), Instant::now() + every, window);
    }
}

/// Draw `layer` at the first frame after `at`. The window hands out none
/// while it can't be seen, so this waits as long as that takes.
fn again(layer: Entity<Layer>, at: Instant, window: &Window) {
    window.on_next_frame(move |window, cx| {
        if Instant::now() < at {
            again(layer, at, window);
            return;
        }
        layer.update(cx, |l, cx| {
            l.waiting = false;
            cx.notify();
        });
    });
}

impl Render for Layer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        div().id("fx").absolute().size_full().child(
            canvas(
                |_, _, _| (),
                move |_, (), window, cx| this.update(cx, |l, cx| l.paint(window, cx)),
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_edge_is_walked_without_jumps() {
        for (w, h, r) in [(697., 104., 14.), (40., 300., 14.), (28., 28., 14.)] {
            let mut last = on_edge(0., w, h, r);
            for i in 1..=(edge_len(w, h, r) as usize + 3) {
                let p = on_edge(i as f32, w, h, r);
                let gap = (p.0 - last.0).hypot(p.1 - last.1);
                assert!(gap <= 1.01, "jump of {gap} at {i}");
                assert!(p.0 >= -0.01 && p.0 <= w + 0.01 && p.1 >= -0.01 && p.1 <= h + 0.01);
                last = p;
            }
        }
        // The middle of the top is where counting starts.
        let all = rims(600., 100., 12.);
        let top = all.iter().min_by(|a, b| a.0.u.total_cmp(&b.0.u)).unwrap();
        assert!(top.0.x.abs() < 0.03 && top.0.y < -0.9);
    }

    fn room() -> Room {
        let b =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        Room {
            area: b(0., 0., 1000., 260.),
            edge: b(200., 130., 600., 100.),
            round: 12.,
            zoom: 1.,
        }
    }

    fn scene(mood: Mood, bees: usize) -> Scene {
        Scene {
            mood,
            bees: (0..bees as u64).map(|i| (i, Tool::Any)).collect(),
        }
    }

    /// `s` shown for `secs`; the largest step any cell made in one frame.
    fn play(s: &mut Stage, now: &mut f32, scene: &Scene, secs: f32) -> f32 {
        let mut most: f32 = 0.;
        for _ in 0..(secs * 60.) as usize {
            *now += 1. / 60.;
            let was: Vec<f32> = s.cells.iter().map(|c| c.light).collect();
            s.look(scene, *now);
            s.place(room(), Vec::new());
            s.step(*now, 1. / 60., false);
            for (a, b) in was.iter().zip(&s.cells) {
                most = most.max((a - b.light).abs());
            }
        }
        most
    }

    #[test]
    fn states_turn_into_each_other_without_a_jump() {
        let moods = [
            Mood::Dream,
            Mood::Write,
            Mood::Work(Tool::Run),
            Mood::Needs,
            Mood::Sleep,
            Mood::Away,
            Mood::Done,
        ];
        let mut now = 0.;
        let mut s = Stage::new(&scene(Mood::Dream, 0), now);
        play(&mut s, &mut now, &scene(Mood::Dream, 0), 0.1);
        for m in moods {
            let most = play(&mut s, &mut now, &scene(m, 0), 2.);
            assert!(most < 0.45, "{m:?} jumps by {most}");
        }
        // What is done comes to rest, and asks for nothing more.
        play(&mut s, &mut now, &scene(Mood::Done, 0), 3.);
        assert!(!s.moves() && s.level < 0.01);
    }

    #[test]
    fn elapsed_time_reads_like_a_clock() {
        let all = [-5, 14, 723, 3723].map(clock);
        assert_eq!(all, ["0:00", "0:14", "12:03", "1:02:03"]);
    }

    #[test]
    fn what_ended_before_it_was_opened_stays_dark() {
        let mut now = 5.;
        let mut s = Stage::new(&scene(Mood::Done, 0), now);
        play(&mut s, &mut now, &scene(Mood::Done, 0), 0.5);
        assert!(!s.moves());
        assert!(s.cells.iter().all(|c| c.light < 0.01));
    }

    #[test]
    fn a_move_that_stands_still_is_on_its_way() {
        let t = still_at(Mood::Move { back: false });
        for long in [1.5, 2.5] {
            let k = (t / long).fract();
            assert!((0.5..0.8).contains(&k), "{k} of {long}");
        }
    }

    #[test]
    fn bees_leave_from_the_box_and_come_home() {
        let mut now = 0.;
        let mut s = Stage::new(&scene(Mood::Write, 0), now);
        play(&mut s, &mut now, &scene(Mood::Write, 0), 0.5);
        play(&mut s, &mut now, &scene(Mood::Swarm, 3), 0.1);
        assert_eq!(s.bees.len(), 3);
        assert!(s.bees[0].x.abs() < 5. && s.bees[0].y < 30.);
        play(&mut s, &mut now, &scene(Mood::Swarm, 3), 4.);
        assert!(s.swarm > 0.95);
        play(&mut s, &mut now, &scene(Mood::Write, 1), 0.2);
        assert_eq!(s.bees.iter().filter(|b| b.home.is_some()).count(), 2);
        play(&mut s, &mut now, &scene(Mood::Write, 1), 3.);
        assert_eq!(s.bees.len(), 1);
        // Hundreds are drawn as many.
        play(&mut s, &mut now, &scene(Mood::Swarm, 300), 0.1);
        assert!(s.bees.len() <= MOST + 1);
    }

    #[test]
    fn nothing_is_drawn_behind_the_box_or_what_covers_it() {
        let mut s = Stage::new(&scene(Mood::Dream, 0), 0.);
        s.place(room(), Vec::new());
        let all = s.places.len();
        assert!((200..700).contains(&all), "{all}");
        assert!(
            !s.places
                .iter()
                .any(|p| p.x.abs() < 300. && p.y < 0. && p.y > -100.)
        );
        let over = Bounds::new(point(px(400.), px(60.)), size(px(200.), px(60.)));
        s.place(room(), vec![over]);
        assert!(s.places.len() < all);
    }
}
