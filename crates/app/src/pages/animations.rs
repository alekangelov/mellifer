//! Demo only (`--demo --page animations`): every movement of
//! `mellifer_ui::fx` side by side, one box that goes through all of them, and
//! twenty agents at once. All of it is sample data.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_ui::fx::{self, Mood, Scene, Tool};
use mellifer_ui::{c, ca, color::*, px, rd, text};

use crate::view::MainView;

/// The box at the top goes on after two of these.
const TICK: f32 = 1.5;

#[derive(Default)]
pub struct State {
    t: f32,
}

impl State {
    fn step(&self) -> usize {
        (self.t / (2. * TICK) + 0.001) as usize
    }
}

pub fn frame_interval() -> Option<Duration> {
    Some(Duration::from_secs_f32(TICK))
}

pub fn tick(st: &mut State, dt: f32) {
    st.t += dt;
}

const STATES: [(&str, Mood, usize); 16] = [
    ("Thinking or planning", Mood::Dream, 0),
    ("Writing the answer", Mood::Write, 0),
    ("Working", Mood::Work(Tool::Any), 0),
    ("Running a command", Mood::Work(Tool::Run), 0),
    ("Editing files", Mood::Work(Tool::Edit), 0),
    ("Reading files", Mood::Work(Tool::Read), 0),
    ("Searching", Mood::Work(Tool::Search), 0),
    ("One helper out", Mood::Dream, 1),
    ("Several at once", Mood::Swarm, 6),
    ("Needs you", Mood::Needs, 0),
    ("Waiting for the usage limit", Mood::Sleep, 0),
    ("Connection gone, work goes on", Mood::Away, 0),
    ("Moving to a box", Mood::Move { back: false }, 0),
    ("Moving back", Mood::Move { back: true }, 0),
    ("Done", Mood::Done, 0),
    ("Failed", Mood::Failed, 0),
];

/// What the box at the top goes through.
const STORY: [(&str, Mood, usize); 17] = [
    ("Thinking", Mood::Dream, 0),
    ("Reading src/checkout.rs", Mood::Work(Tool::Read), 0),
    ("Searching for total_cents", Mood::Work(Tool::Search), 0),
    ("A helper leaves", Mood::Work(Tool::Any), 1),
    ("4 helpers at work", Mood::Swarm, 4),
    ("20 helpers at work", Mood::Swarm, 20),
    ("They come home", Mood::Dream, 0),
    ("Editing src/checkout.rs", Mood::Work(Tool::Edit), 0),
    ("Running cargo test", Mood::Work(Tool::Run), 0),
    ("Moving to hz1", Mood::Move { back: false }, 0),
    ("Connection lost. Claude works on over there", Mood::Away, 0),
    ("Writing", Mood::Write, 0),
    ("Done", Mood::Done, 0),
    ("Claude is working", Mood::Work(Tool::Any), 0),
    ("Needs you", Mood::Needs, 0),
    ("Asleep until the usage limit resets", Mood::Sleep, 0),
    ("Stopped", Mood::Stopped, 0),
];

const TOOLS: [Tool; 5] = [Tool::Run, Tool::Read, Tool::Search, Tool::Edit, Tool::Any];

fn scene(mood: Mood, helpers: usize) -> Scene {
    let bee = |i: usize| (fx::key(("sample", i)), TOOLS[i % TOOLS.len()]);
    Scene {
        mood,
        bees: (0..helpers).map(bee).collect(),
    }
}

/// A message box `w` px wide with room for its comb.
fn stage(id: usize, w: f32, high: f32, s: Scene) -> Div {
    div()
        .relative()
        .w_full()
        .pt(px(high))
        .pb(px(16.))
        .child(
            fx::stage(("gallery", id), s)
                .top_0()
                .left_0()
                .right_0()
                .bottom_0(),
        )
        .child(
            div()
                .relative()
                .mx_auto()
                .w(px(w))
                .h(px(if w > 400. { 84. } else { 44. }))
                .rounded(rd(12.))
                .bg(ca(RAI, 0.74))
                .border_1()
                .border_color(c(LINE2))
                .px(px(16.))
                .py(px(12.))
                .child(text("Message Claude", 13., DIM))
                .child(fx::edge(
                    ("gallery", id),
                    f32::from(rd(12.)) / mellifer_ui::zoom(),
                )),
        )
}

fn line(id: usize, mood: Mood, n: usize, what: &str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(11.))
        .child(fx::comb(("gallery", id), mood, n, 22., 1.))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .when(mood.moves(), |d| {
                    d.child(fx::shimmer(("gallery", id), what.to_string(), 14.))
                })
                .when(!mood.moves(), |d| {
                    d.child(text(what.to_string(), 14., MUTE).whitespace_nowrap())
                }),
        )
}

fn tile(ix: usize, step: usize) -> Div {
    let (name, mood, n) = STATES[ix];
    // What ends has to begin first.
    let now = match mood {
        Mood::Done | Mood::Failed if step.is_multiple_of(2) => Mood::Work(Tool::Any),
        m => m,
    };
    div()
        .w(px(330.))
        .flex_none()
        .rounded(rd(14.))
        .border_1()
        .border_color(c(LINE))
        .overflow_hidden()
        .child(stage(ix, 216., 84., scene(now, n)))
        .child(
            div()
                .px(px(16.))
                .pb(px(14.))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(line(ix, now, n, name).flex_1().min_w_0())
                .child(fx::mark(("gallery", ix), now, n, 10.))
                .child(fx::ring(("gallery", ix), now, n, 22.)),
        )
}

fn head(t: &str) -> Div {
    text(t.to_string(), 15., INK)
        .font_weight(FontWeight::SEMIBOLD)
        .mt(px(28.))
        .mb(px(12.))
}

pub fn render(v: &MainView, _: &mut Context<MainView>) -> AnyElement {
    let step = v.pages.animations.step();
    let (what, mood, n) = STORY[step % STORY.len()];
    let twenty = (0..20).map(|i| {
        let mood = match i % 7 {
            0 => Mood::Dream,
            1 => Mood::Write,
            _ => Mood::Work(TOOLS[i % TOOLS.len()]),
        };
        div()
            .w(px(156.))
            .h(px(28.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(fx::mark(("twenty", i), mood, 0, 10.))
            .child(text(format!("Helper {}", i + 1), 13., INK2))
    });
    div()
        .id("animations")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(
            div()
                .w(px(1026.))
                .mx_auto()
                .pb(px(40.))
                .child(stage(100, 697., 128., scene(mood, n)))
                .child(
                    div()
                        .w(px(697.))
                        .mx_auto()
                        .pl(px(14.))
                        .child(line(100, mood, n, what)),
                )
                .child(head("Every state"))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(18.))
                        .children((0..STATES.len()).map(|ix| tile(ix, step))),
                )
                .child(head("Twenty at work"))
                .child(stage(101, 697., 110., scene(Mood::Swarm, 20)))
                .child(div().flex().flex_wrap().gap_x(px(18.)).children(twenty)),
        )
        .into_any_element()
}
