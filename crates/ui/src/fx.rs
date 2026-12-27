//! What the app shows while agents work. All of it is one family: a comb of
//! hexagons, bees, honey and light on black. Each [`Mood`] has a movement of
//! its own, told apart by shape and pace before colour.
//!
//! GPUI 0.3 takes no shaders of our own. So the comb is the screen: `field`
//! works out what each hexagon does as a function of place and time, and
//! `sprite` hands them to the GPU in one draw call. `layer` says where, and
//! how one state turns into the next.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

use gpui::{
    App, Bounds, Canvas, Div, Hsla, ParentElement, Pixels, SharedString, Styled, Window, canvas,
    font,
};

use crate::{Dot, color, hsla, px, sans, text, theme, ts};

mod field;
mod layer;
pub(crate) mod light;
mod marks;
mod sprite;

pub use layer::{Layer, begin, part};

use layer::{Slot, What, leave};

static STRENGTH: AtomicU8 = AtomicU8::new(2);

/// How strong the light effects are: 0 off, 1 calm, 2 full. What tells that an
/// agent works (the comb, a session's mark) stays.
pub fn set_strength(n: u8) {
    STRENGTH.store(n.min(2), Relaxed);
}

pub fn strength() -> u8 {
    STRENGTH.load(Relaxed)
}

/// What an agent's work looks like. They differ in small ways.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Tool {
    /// Something, or something unknown.
    #[default]
    Any,
    Run,
    Edit,
    Read,
    Search,
}

/// What is going on, as movement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Mood {
    #[default]
    Idle,
    /// Thinking and planning.
    Dream,
    /// Writing the answer.
    Write,
    Work(Tool),
    /// Several at once.
    Swarm,
    /// It waits for the user.
    Needs,
    /// It waits for a usage limit.
    Sleep,
    /// The connection to its box is gone; it works on there.
    Away,
    /// On its way to a box, or back.
    Move {
        back: bool,
    },
    Done,
    Failed,
    Stopped,
}

impl Mood {
    /// Does its mark move for as long as it lasts?
    pub fn moves(self) -> bool {
        !matches!(self, Mood::Idle | Mood::Done | Mood::Failed | Mood::Stopped)
    }

    /// An agent is busy, whatever with.
    pub fn is_work(self) -> bool {
        matches!(
            self,
            Mood::Dream | Mood::Write | Mood::Work(_) | Mood::Swarm | Mood::Away
        )
    }
}

impl From<Dot> for Mood {
    fn from(d: Dot) -> Mood {
        match d {
            Dot::Working => Mood::Work(Tool::Any),
            Dot::Needs => Mood::Needs,
            Dot::Red => Mood::Failed,
            Dot::Done => Mood::Done,
            Dot::Paused => Mood::Stopped,
        }
    }
}

/// A mood, and the helpers at work in it: a number that is always the same
/// for the same helper, and what it does.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub mood: Mood,
    pub bees: Vec<(u64, Tool)>,
}

/// The number for something with a name.
pub fn key(of: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    of.hash(&mut h);
    h.finish()
}

/// Dreams are a little redder than work.
const DUSK: f32 = -0.024;

/// The accent, `turn` around the colour wheel.
fn tint(turn: f32, alpha: f32) -> Hsla {
    let mut h = hsla(color::SAGE);
    h.h = (h.h + turn).rem_euclid(1.);
    h.a = alpha;
    h
}

/// The accent, `k` (0..=1) of the way to its lightest shade.
fn hot(k: f32) -> Hsla {
    let hi = theme::resolve(color::SAGE_HI);
    crate::raw(theme::mix(theme::resolve(color::SAGE), hi, k)).into()
}

/// An empty element that says where `what` goes.
fn slot(key: u64, level: f32, what: What) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |at, (), window, cx| leave_at(key, level, what, at, window, cx),
    )
}

/// The mark for what a session does: a cell, `d` px high. `n` is how many
/// helpers are at work. A mark that keeps its `id` turns smoothly from one
/// mood into the next.
pub fn mark(id: impl Hash, mood: Mood, n: usize, d: f32) -> Canvas<()> {
    let what = What::Mark {
        mood,
        n,
        hollow: false,
    };
    slot(key(("mark", id)), 1., what).size(px(d)).flex_none()
}

/// [`mark`] as an edge around something `d` px high.
pub fn ring(id: impl Hash, mood: Mood, n: usize, d: f32) -> Canvas<()> {
    let what = What::Mark {
        mood,
        n,
        hollow: true,
    };
    slot(key(("ring", id)), 1., what).size(px(d)).flex_none()
}

/// The mark for how a session is doing, where nothing more is known.
pub(crate) fn cell(kind: Dot) -> Canvas<()> {
    let mood = Mood::from(kind);
    canvas(
        |_, _, _| (),
        move |at, (), window, cx| {
            if mood.moves() {
                let what = What::Mark {
                    mood,
                    n: 0,
                    hollow: false,
                };
                leave_at(key(("dot", mood)), 1., what, at, window, cx);
            } else {
                let d = at.size.height.into();
                marks::mark(mood, 0, false, at.center(), d, 0., 1., window, cx);
            }
        },
    )
    .size(px(10.))
    .flex_none()
}

/// Seven cells of honeycomb that do what `mood` is like, at `level` (0..=1).
pub fn comb(id: impl Hash, mood: Mood, n: usize, d: f32, level: f32) -> Canvas<()> {
    slot(key(("comb", id)), level, What::Comb { mood, n })
        .size(px(d))
        .flex_none()
}

/// The comb around a box, for the room it may use: behind the box, and as
/// large as the light may reach. Give the box itself an [`edge`] with the
/// same `id`.
pub fn stage(id: impl Hash, scene: Scene) -> Canvas<()> {
    let key = key(("stage", id));
    canvas(
        |_, _, _| (),
        move |at, (), window, cx| {
            crate::glass::under(at, window, cx);
            leave_at(key, 1., What::Stage(scene), at, window, cx);
        },
    )
    .absolute()
}

/// The edge of the box with corners of `round` that a [`stage`] is around.
/// Lay it over the box, of the same size; it takes no clicks.
pub fn edge(id: impl Hash, round: f32) -> Canvas<()> {
    slot(key(("stage", id)), 1., What::Edge { round })
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
}

/// Leave a [`mark`] in the middle of `at`, from inside a canvas.
pub fn mark_at(
    id: impl Hash,
    mood: Mood,
    n: usize,
    at: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let what = What::Mark {
        mood,
        n,
        hollow: false,
    };
    leave_at(key(("mark", id)), 1., what, at, window, cx);
}

/// Agents on their way between the middle of `at` and where each one works,
/// given as parts of its size. From inside a canvas.
pub fn trips_at(
    id: impl Hash,
    to: Vec<(u64, (f32, f32), Mood)>,
    at: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    leave_at(key(("trips", id)), 1., What::Trips(to), at, window, cx);
}

fn leave_at(
    key: u64,
    level: f32,
    what: What,
    at: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let slot = Slot {
        key,
        what,
        at,
        seen: window.content_mask().bounds,
        level,
    };
    leave(slot, window, cx);
}

/// The first child of something that floats over the window: what is below it
/// isn't drawn on top of it.
pub fn cover() -> Canvas<()> {
    canvas(|_, _, _| (), |at, (), window, _| layer::cover(at, window))
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
}

/// What is left in the feed for the layer gets softer down `at` too. From
/// there to `end` the message box hides it; what is further down is not of
/// this pane.
pub(crate) fn haze(
    at: Bounds<Pixels>,
    end: Pixels,
    most: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    leave_at(0, 1., What::Haze { most, end }, at, window, cx);
}

/// One line of text with light running over its letters.
pub fn shimmer(id: impl Hash, s: impl Into<SharedString>, size: f32) -> Div {
    let s: SharedString = s.into();
    let line = text(s.clone(), size, color::MUTE);
    let what = What::Shine {
        text: s,
        font: font(sans()),
        size: ts(crate::step(size).0),
    };
    line.relative().whitespace_nowrap().child(
        slot(key(("shine", id)), 1., what)
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
    )
}

/// The time since `at` (unix seconds). It counts by itself.
pub fn since(id: impl Hash, at: i64, size: f32, color: u32) -> Canvas<()> {
    let (size, line) = crate::step(size);
    let what = What::Since {
        at,
        font: font(sans()),
        size: ts(size),
        color: hsla(color),
    };
    slot(key(("since", id)), 1., what)
        .w(ts(size * 5.))
        .h(ts(line))
        .flex_none()
}
