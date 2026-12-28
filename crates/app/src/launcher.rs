//! A project with no chat picked: the message box in the middle of the pane,
//! under a comb of the project's own chats and terminals.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ParentElement, PathBuilder, Rgba, StatefulInteractiveElement, Styled, canvas, div,
    point, prelude::FluentBuilder,
};
use mellifer_core::{Session, SessionKind, SessionState};
use mellifer_protocol::ProjectView;
use mellifer_ui::{c, color::*, dn, fx, icon, mono_text, px, rd, text};

use crate::context::RightClick;
use crate::model::SessionView;
use crate::projects::session_key;
use crate::view::{MainView, agent_mark, clipped, tip};

/// The comb's cells from the middle out: one, then rings of six and twelve,
/// as steps along the two axes of a hex grid.
pub(crate) const CELLS: [(i32, i32); 19] = [
    (0, 0),
    (0, -1),
    (1, -1),
    (1, 0),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (0, -2),
    (1, -2),
    (2, -2),
    (2, -1),
    (2, 0),
    (1, 1),
    (0, 2),
    (-1, 2),
    (-2, 2),
    (-2, 1),
    (-2, 0),
    (-1, -1),
];
/// Middle to corner of a cell.
pub(crate) const RADIUS: f32 = 15.;
/// Middle to middle, along a row and between rows.
pub(crate) const STEP: (f32, f32) = (30., 26.);
const COMB: (f32, f32) = (150., 134.);

pub(crate) fn cell_at((q, r): (i32, i32)) -> (f32, f32) {
    (
        COMB.0 / 2. + (q as f32 + r as f32 / 2.) * STEP.0,
        COMB.1 / 2. + r as f32 * STEP.1,
    )
}

/// A cell of the comb: a hexagon that stands on a corner.
fn hex(fill: Option<u32>, line: u32) -> impl IntoElement {
    hex_of(RADIUS, fill, line)
}

/// [`hex`], `radius` from its middle to a corner, in the middle of its element.
pub(crate) fn hex_of(radius: f32, fill: Option<u32>, line: u32) -> impl IntoElement {
    drawn(radius, fill.map(c), c(line))
}

/// [`hex_of`] in colours of its own.
pub(crate) fn cell(radius: f32, fill: Rgba, line: Rgba) -> impl IntoElement {
    drawn(radius, Some(fill), line)
}

fn drawn(radius: f32, fill: Option<Rgba>, line: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let mid = b.center();
            let path = |mut p: PathBuilder| {
                for i in 0..6 {
                    let a = (60. * i as f32 - 90.).to_radians();
                    let at = mid + point(px(radius * a.cos()), px(radius * a.sin()));
                    if i == 0 { p.move_to(at) } else { p.line_to(at) }
                }
                p.close();
                p.build().ok()
            };
            if let Some(f) = fill
                && let Some(p) = path(PathBuilder::fill())
            {
                window.paint_path(p, f);
            }
            if let Some(p) = path(PathBuilder::stroke(px(1.))) {
                window.paint_path(p, line);
            }
        },
    )
    .absolute()
    .size_full()
}

fn mark(kind: SessionKind) -> AnyElement {
    match kind.agent() {
        Some(a) => agent_mark(a).into_any_element(),
        None => icon("terminal", 12., MUTE).into_any_element(),
    }
}

/// `sessions`, newest first, in the comb of project `id`.
fn comb(v: &MainView, id: i64, sessions: &[&Session], cx: &mut Context<MainView>) -> Div {
    let still = v.pages.settings.reduce_motion();
    let mut all = div().relative().w(px(COMB.0)).h(px(COMB.1)).flex_none();
    for (ix, at) in CELLS.into_iter().enumerate() {
        let (x, y) = cell_at(at);
        let cell = div()
            .absolute()
            .left(px(x - STEP.0 / 2.))
            .top(px(y - RADIUS))
            .w(px(STEP.0))
            .h(px(RADIUS * 2.))
            .flex()
            .items_center()
            .justify_center();
        let cell = match sessions.get(ix) {
            // Fades outwards.
            None => cell
                .child(hex(None, if ix < 7 { LINE2 } else { HI }))
                .into_any_element(),
            Some(s) => {
                let key = session_key(s.id, s.kind);
                let fleet = v.model.fleet.as_deref();
                let dot = fleet.map_or(crate::live::chat_dot(s.state), |f| f.dot(s));
                let look = v.model.look(&key, dot);
                let ring = look
                    .0
                    .moves()
                    .then(|| fx::ring(("comb", id, &key), look.0, look.1, RADIUS * 2.).absolute());
                let line = match s.state {
                    // The ring goes where the line is.
                    SessionState::Working => HI,
                    SessionState::Failed => RED,
                    SessionState::Idle => BORDER_STRONG,
                };
                let (menu, name) = (key.clone(), s.title.clone());
                let title = gpui::SharedString::from(s.title.clone());
                cell.id(("cell", ix))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.75))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(title.clone()).build(window, cx)
                    })
                    .menu(cx, move |v| crate::context::session(v, &menu, &name, false))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        v.open_row(key.clone(), cx);
                    }))
                    .child(hex(Some(HI), line))
                    .children(ring)
                    .child(mark(s.kind))
                    .into_any_element()
            }
        };
        if still {
            all = all.child(cell);
            continue;
        }
        // From the middle out, once for each opening.
        let (wait, len) = (15. * ix as f32, 160.);
        let total = wait + len;
        all = all.child(div().child(cell).with_animation(
            gpui::SharedString::from(format!("comb-{id}-{ix}")),
            Animation::new(Duration::from_millis(total as u64)),
            move |d, t| d.opacity(((t * total - wait) / len).clamp(0., 1.)),
        ));
    }
    all
}

/// "now", "5m", "3h", "2d".
fn ago(at: i64, now: i64) -> String {
    match (now - at).max(0) {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// `path` with the home folder as `~`.
fn short(path: &str, home: Option<&str>) -> String {
    match home.and_then(|h| path.strip_prefix(h)) {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => path.to_string(),
    }
}

fn row(id: impl Into<gpui::ElementId>) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(dn(28.))
        .px(px(16.))
        .rounded(rd(6.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .active(|s| s.bg(mellifer_ui::pressed()))
}

fn lead(e: impl IntoElement) -> Div {
    div()
        .w(px(16.))
        .flex()
        .flex_none()
        .justify_center()
        .child(e)
}

/// The pane: `p` with nothing picked in it.
pub fn render(v: &MainView, p: &ProjectView, s: &SessionView, cx: &mut Context<MainView>) -> Div {
    let mut sessions: Vec<&Session> = p.sessions.iter().collect();
    // Not what was just deleted and can still be undone.
    sessions.retain(|s| !v.toasts.removals.hides(&session_key(s.id, s.kind)));
    sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    let id = p.project.id;
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"));
    let name = p.project.name.clone();
    let path = short(&p.project.path, home.ok().as_deref());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();

    let mut below = div()
        .w_full()
        .max_w(crate::looks::chat_width())
        .mx_auto()
        .flex()
        .flex_col()
        .child(v.command_row(id, cx));
    for s in sessions
        .iter()
        .filter(|s| s.kind != SessionKind::Terminal)
        .take(3)
    {
        let key = session_key(s.id, s.kind);
        let (menu, name) = (key.clone(), s.title.clone());
        below = below.child(
            row(("recent", s.id as usize))
                .menu(cx, move |v| crate::context::session(v, &menu, &name, false))
                .child(lead(mark(s.kind)))
                .child(clipped(text(s.title.clone(), 13., INK2)).flex_1())
                .child(text(ago(s.updated_at, now), 12., DIM).flex_none())
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    v.open_row(key.clone(), cx);
                })),
        );
    }
    let earlier = crate::pages::earlier::count(v, Some(id));
    below = below
        .when(earlier > 0, |d| {
            let n = match earlier {
                1 => "1 earlier chat".to_string(),
                n => format!("{n} earlier chats"),
            };
            d.child(
                row("project-earlier")
                    .child(lead(icon("clock", 13., MUTE)))
                    .child(text(n, 13., MUTE))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        crate::pages::earlier::open(v, Some(id), cx);
                    })),
            )
        })
        .child(
            row("project-term")
                .child(lead(icon("terminal", 13., MUTE)))
                .child(text("New terminal", 13., MUTE))
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    v.new_terminal(id, cx);
                })),
        );

    div()
        .size_full()
        .flex()
        .flex_col()
        // A little above the middle, where the eye rests.
        .child(div().flex_grow(2.).min_h(px(16.)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .items_center()
                .child(comb(v, id, &sessions, cx))
                .child(
                    text(name, 20., INK)
                        .font_weight(FontWeight::SEMIBOLD)
                        .mt(px(20.)),
                )
                .when(!path.is_empty(), |d| {
                    let full = p.project.path.clone();
                    d.child(
                        mono_text(path, 13., DIM)
                            .id("project-path")
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(INK2)))
                            .tooltip(tip("Copy the path"))
                            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    full.clone(),
                                ));
                                crate::toast::push(v, "Copied");
                                cx.notify();
                            })),
                    )
                }),
        )
        .child(div().h(px(20.)).flex_none())
        .child(v.render_composer(s, cx))
        .child(div().px(px(24.)).flex_none().child(below))
        .child(div().flex_grow(3.).min_h(px(8.)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_all_different_and_inside() {
        for (i, a) in CELLS.iter().enumerate() {
            assert!(!CELLS[..i].contains(a));
            let (x, y) = cell_at(*a);
            assert!(x >= STEP.0 / 2. && x <= COMB.0 - STEP.0 / 2., "{a:?} {x}");
            assert!(y >= RADIUS && y <= COMB.1 - RADIUS, "{a:?} {y}");
        }
    }

    #[test]
    fn times_and_paths_are_short() {
        assert_eq!(ago(100, 130), "now");
        assert_eq!(ago(0, 7200), "2h");
        assert_eq!(ago(500, 0), "now");
        assert_eq!(short("/home/a/x", Some("/home/a")), "~/x");
        assert_eq!(short("/home/ab/x", Some("/home/a")), "/home/ab/x");
        assert_eq!(short("/srv", None), "/srv");
    }
}
