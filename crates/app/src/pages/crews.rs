//! What the pages about crews show until there is a crew: what one does and
//! how to set it up. Tasks, Review, Ship, Team, Access and Audit all open it
//! (`Page::needs_crew`).

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_ui::{BtnKind, button_sm, color::*, icon, px, text};

use super::{para, rank, top};
use crate::launcher::{CELLS, RADIUS, STEP, cell_at, hex_of};
use crate::view::MainView;

const STEPS: [&str; 3] = [
    "Pick a folder that is a git repo",
    "Write the goal. A lead agent splits it into tasks",
    "Review the result and open a pull request",
];

/// Middle to corner of a cell here; the launcher's are smaller.
const CELL: f32 = 26.;
/// The pull request's cell, on the outer ring beside two workers.
const PULL: (i32, i32) = (2, -1);

/// The left and top of a cell in [`diagram`], and how wide one is.
fn place(at: (i32, i32)) -> (f32, f32, f32) {
    let k = CELL / RADIUS;
    let ((x, y), (mx, my)) = (cell_at(at), cell_at((0, 0)));
    // One worker to the left of the lead, and one row above it.
    ((x - mx + STEP.0) * k, (y - my + STEP.1) * k, STEP.0 * k)
}

/// A crew as a piece of comb: the lead, its workers around it and the pull
/// request they end in. It explains; nothing in it is running or clickable.
fn diagram() -> Div {
    // The lead and the ring around it.
    let cells = CELLS[..7].iter().copied().chain([PULL]).map(|at| {
        let (x, y, w) = place(at);
        let (fill, line) = match at {
            (0, 0) => (Some(LINE2), MUTE),
            PULL => (None, DIM),
            _ => (Some(RAI), FLOAT_LINE),
        };
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(CELL * 2.))
            .flex()
            .items_center()
            .justify_center()
            .child(hex_of(CELL, fill, line))
            .when(at == (0, 0), |d| d.child(text("Lead", 12., INK)))
            .when(at == PULL, |d| d.child(icon("branch", 14., MUTE)))
    });
    let (px_, py_, w) = place(PULL);
    let bottom = place((0, 1)).1 + CELL * 2.;
    div()
        .relative()
        .flex_none()
        .w(px(px_ + w + 100.))
        .h(px(bottom + 24.))
        .children(cells)
        .child(
            text("Pull request", 12., MUTE)
                .absolute()
                .left(px(px_ + w + 8.))
                .top(px(py_ + CELL - 8.))
                .whitespace_nowrap(),
        )
        .child(
            // Under the two workers of the last row.
            text("Workers", 12., MUTE)
                .absolute()
                .left_0()
                .top(px(bottom + 8.))
                .w(px(w * 3.))
                .text_center(),
        )
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let steps = STEPS.iter().enumerate().map(|(ix, s)| {
        div()
            .flex()
            .child(para(format!("{}", ix + 1), DIM).w(px(24.)).flex_none())
            .child(para(*s, MUTE).flex_1().min_w_0())
    });
    let chat = button_sm(BtnKind::Ghost)
        .id("crews-chat")
        .cursor_pointer()
        .hover(|d| d.bg(mellifer_ui::hover()))
        .active(|d| d.bg(mellifer_ui::pressed()))
        .child("Just chat")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.new_chat(window, cx)));
    let body = div()
        .w_full()
        .max_w(px(560.))
        .flex()
        .flex_col()
        .flex_none()
        .child(diagram())
        .child(
            text(
                "Give a repo a goal and let several agents work on it",
                20.,
                INK,
            )
            .mt(px(24.))
            .font_weight(FontWeight::SEMIBOLD),
        )
        .child(
            div()
                .mt(px(16.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(steps),
        )
        .child(
            div()
                .mt(px(24.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(v.first_crew_button(cx))
                .child(chat),
        );
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(top("Crews", None, div()))
        .child(rank("crews").child(body))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_diagram_has_one_lead_with_six_workers_and_starts_at_its_edge() {
        let cells = &CELLS[..7];
        assert_eq!(cells[0], (0, 0));
        let (x, y, w) = place((0, 0));
        for at in &cells[1..] {
            let (cx, cy, _) = place(*at);
            let far = ((cx - x).powi(2) + (cy - y).powi(2)).sqrt();
            assert!((far - w).abs() < 1., "{at:?} doesn't touch the lead");
        }
        let left = cells.iter().map(|at| place(*at).0).fold(f32::MAX, f32::min);
        let top = cells.iter().map(|at| place(*at).1).fold(f32::MAX, f32::min);
        assert!(left.abs() < 0.01 && top.abs() < 0.01);
        assert!(!cells.contains(&PULL) && CELLS.contains(&PULL));
    }
}
