//! The swarm page: scouts sent at one goal on a honeycomb, and their
//! findings ranked by confidence. Reference:
//! docs/screenshots/prototype-swarm.png (`#v-swarm`, `swDraw()` and
//! `renderFinds()` in docs/prototype.html).
//!
//! Mellifer has no swarms yet, so live mode says so. The demo plays the
//! prototype's run: scouts fly out along their lines, the comb lights up
//! under them, finders fly back to the goal and dance, and the best lead
//! takes followers. `State::t` is the run's clock; `MainView`'s timer moves
//! it only while this page is visible, and "Reduce motion" shows the end.

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, PathBuilder, Pixels, SharedString, StatefulInteractiveElement,
    Styled, TextAlign, TextRun, Window, canvas, div, fill, font, point, prelude::FluentBuilder, px,
    relative,
};
use mellifer_ui::{
    BtnKind, SANS, Tone, button, button_sm, c, ca, color::*, mono, mono_text, pill_tone, text,
};

use super::{empty, lab, top};
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// The finding under the mouse; its scout is lit on the comb.
    hover: Option<usize>,
    /// Seconds since the swarm started (`swT0`). Replay sets it back to 0.
    t: f32,
}

/// When every scout has reported and danced; with "Reduce motion" the page
/// shows this moment and doesn't animate.
const END: f32 = 7.;

/// The swarm moves for as long as the page is open (finders keep circling
/// their tips), unless motion is reduced.
pub fn frame_interval(_st: &State, reduce_motion: bool) -> Option<std::time::Duration> {
    (!reduce_motion).then_some(super::FRAME)
}

pub fn tick(st: &mut State, dt: f32) {
    // Keep the clock bounded; nothing changes after the dances but the
    // wiggle, which only needs a running phase.
    st.t += dt;
    if st.t > 600. {
        st.t -= 300.;
    }
}

/// The clock the page draws: the end state when motion is reduced.
fn clock(st: &State, reduce_motion: bool) -> f32 {
    if reduce_motion { END } else { st.t }
}

/// Has scout `i` reported by `t` (`swFound`)?
fn found(i: usize, t: f32) -> bool {
    t > SCOUTS[i].t
}

/// Has scout `i` flown back and danced (`s.danced`, 1.1 s after finding)?
fn danced(i: usize, t: f32) -> bool {
    t > SCOUTS[i].t + 1.1
}

/// The leading scout: the most confident one that has danced, at 50% or
/// more (`swLead`).
fn lead(t: f32) -> Option<usize> {
    (0..SCOUTS.len())
        .filter(|&i| danced(i, t) && SCOUTS[i].conf >= 0.5)
        .max_by(|&a, &b| SCOUTS[a].conf.total_cmp(&SCOUTS[b].conf))
}

/// One scout (`SW` in the prototype).
struct Scout {
    lab: &'static str,
    title: &'static str,
    /// Degrees clockwise from straight up.
    ang: f32,
    /// Length as a share of the comb's shorter side.
    len: f32,
    conf: f32,
    cost: f64,
    fol: u32,
    d: &'static str,
    /// Seconds after the start when it reports a finding.
    t: f32,
}

const SCOUTS: [Scout; 5] = [
    Scout {
        lab: "cart.ts · line items",
        title: "Memoize price per line item",
        ang: -60.,
        len: 0.42,
        conf: 0.9,
        cost: 1.9,
        fol: 3,
        d: "Line items re-price the whole cart on every change. Memoizing per item takes p95 from 412 to 188 ms with 41/41 tests passing.",
        t: 3.2,
    },
    Scout {
        lab: "db/queries.ts · N+1",
        title: "Batch per-line price queries",
        ang: 20.,
        len: 0.38,
        conf: 0.7,
        cost: 0.8,
        fol: 1,
        d: "One query per cart line. Batching saves 60 ms on its own, and the winner folds it in.",
        t: 2.2,
    },
    Scout {
        lab: "tax.ts · rate lookup",
        title: "Cache the tax rate lookup",
        ang: 120.,
        len: 0.33,
        conf: 0.35,
        cost: 0.4,
        fol: 0,
        d: "The lookup is already cheap. Dead end, checkpointed so nobody tries it again.",
        t: 1.4,
    },
    Scout {
        lab: "images · CDN",
        title: "Move images to a CDN",
        ang: 165.,
        len: 0.3,
        conf: 0.15,
        cost: 0.2,
        fol: 0,
        d: "Images are not on the checkout path. Stopped.",
        t: 5.,
    },
    Scout {
        lab: "bundle size",
        title: "Shrink the bundle",
        ang: -115.,
        len: 0.36,
        conf: 0.1,
        cost: 0.1,
        fol: 0,
        d: "Load time −4%, no change to p95. Stopped.",
        t: 5.6,
    },
];

fn hsl(hex: u32, a: f32) -> Hsla {
    ca(hex, a).into()
}

/// Where a scout's line ends, relative to the comb's origin.
fn tip(s: &Scout, w: f32, h: f32) -> (f32, f32) {
    let a = (s.ang - 90.).to_radians();
    let l = s.len * w.min(h) * 1.05;
    (w / 2. + l * a.cos(), h / 2. + l * a.sin())
}

/// How strongly the hex at (x, y) glows: a base plus a share for every
/// scout line it sits on, as far as the lines have grown (`prog`).
fn glow(x: f32, y: f32, f: &Frame) -> f32 {
    let (w, h, r) = (f.w, f.h, 18.);
    let (cx, cy) = (w / 2., h / 2.);
    let mut v = 0.035;
    for (i, s) in SCOUTS.iter().enumerate() {
        let (tx, ty) = tip(s, w, h);
        let k = if f.lead == Some(i) { 2.2 } else { 1. }
            * match f.hover {
                Some(hv) if hv == i => 2.,
                Some(_) => 0.45,
                None => 1.,
            };
        let (vx, vy) = ((tx - cx) * f.prog, (ty - cy) * f.prog);
        let l2 = (vx * vx + vy * vy).max(1.);
        let u = (((x - cx) * vx + (y - cy) * vy) / l2).clamp(0., 1.);
        let d = (x - cx - u * vx).hypot(y - cy - u * vy);
        v += (1. - d / (r * 1.3)).max(0.) * (0.04 + s.conf * 0.12) * k;
    }
    v.min(0.55)
}

/// What one frame of the comb needs to know.
#[derive(Clone, Copy)]
struct Frame {
    w: f32,
    h: f32,
    /// Seconds since the start.
    t: f32,
    /// How far the scout lines have grown, 0..1 over the first 1.2 s.
    prog: f32,
    hover: Option<usize>,
    lead: Option<usize>,
}

impl Frame {
    fn new(w: f32, h: f32, t: f32, hover: Option<usize>) -> Self {
        Frame {
            w,
            h,
            t,
            prog: (t / 1.2).min(1.),
            hover,
            lead: lead(t),
        }
    }
}

/// Where scout `i` is at this frame (`swDraw`): flying out along its line,
/// wandering at its tip, flying back to dance at the goal, then home.
fn scout_at(i: usize, f: &Frame) -> (f32, f32) {
    let s = &SCOUTS[i];
    let (cx, cy) = (f.w / 2., f.h / 2.);
    let (tx, ty) = tip(s, f.w, f.h);
    let life = f.t - 1.2;
    if life < 0. {
        return (cx + (tx - cx) * f.prog, cy + (ty - cy) * f.prog);
    }
    if !found(i, f.t) {
        return (
            tx + (life * 9. + s.ang).sin() * 4.,
            ty + (life * 7. + s.ang).cos() * 3.,
        );
    }
    let since = f.t - s.t;
    if since < 0.8 {
        let k = since / 0.8;
        (tx + (cx - tx) * k, ty + (cy - ty) * k)
    } else if since < 2.2 {
        let a = (since - 0.8) * 5.;
        (cx + a.sin() * 20., cy + (2. * a).sin() * 9.)
    } else {
        let k = ((since - 2.2) / 0.8).min(1.);
        if k >= 1. {
            (tx + (life * 5.).sin() * 2., ty)
        } else {
            (cx + (tx - cx) * k, cy + (ty - cy) * k)
        }
    }
}

fn hex_path(x: f32, y: f32, r: f32, o: gpui::Point<Pixels>, b: PathBuilder) -> Option<gpui::Path> {
    let mut b = b;
    for k in 0..6 {
        let a = std::f32::consts::PI / 6. + k as f32 * std::f32::consts::PI / 3.;
        let p = point(o.x + px(x + r * a.cos()), o.y + px(y + r * a.sin()));
        if k == 0 {
            b.move_to(p);
        } else {
            b.line_to(p);
        }
    }
    b.close();
    b.build().ok()
}

fn circle(window: &mut Window, o: gpui::Point<Pixels>, x: f32, y: f32, r: f32, color: Hsla) {
    let bounds = Bounds::new(
        point(o.x + px(x - r), o.y + px(y - r)),
        gpui::size(px(2. * r), px(2. * r)),
    );
    window.paint_quad(fill(bounds, color).corner_radii(px(r)));
}

fn label(
    window: &mut Window,
    cx: &mut App,
    s: &str,
    family: &'static str,
    color: Hsla,
    at: gpui::Point<Pixels>,
    align: TextAlign,
) {
    let run = TextRun {
        len: s.len(),
        font: font(family),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(SharedString::from(s.to_string()), px(13.), &[run], None);
    let x = match align {
        TextAlign::Right => at.x - line.width,
        TextAlign::Center => at.x - line.width / 2.,
        TextAlign::Left => at.x,
    };
    // `at` is the baseline, as in canvas `fillText`.
    let _ = line.paint(
        point(x, at.y - px(13.)),
        px(17.),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn paint_comb(bounds: Bounds<Pixels>, f: Frame, window: &mut Window, cx: &mut App) {
    let o = bounds.origin;
    let (w, h) = (f.w, f.h);
    let (cx0, cy0) = (w / 2., h / 2.);
    let r = 18.;
    let (dx, dy) = (r * 3f32.sqrt(), r * 1.5);
    let at = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));

    // The comb.
    let mut row = -1;
    while (row as f32) * dy < h + r {
        let mut col = -1;
        while (col as f32) * dx < w + r {
            let x = col as f32 * dx + if row % 2 != 0 { dx / 2. } else { 0. };
            let y = row as f32 * dy;
            if let Some(p) = hex_path(x, y, r - 1.5, o, PathBuilder::fill()) {
                window.paint_path(p, hsl(SAGE, glow(x, y, &f)));
            }
            col += 1;
        }
        row += 1;
    }
    round_corners(window, o, w, h, PANEL_R);

    // Scout lines, labels and scouts.
    for (i, s) in SCOUTS.iter().enumerate() {
        let (tx, ty) = tip(s, w, h);
        let lit = f.hover == Some(i);
        let leads = f.lead == Some(i);
        let done = found(i, f.t);
        let alpha = if f.hover.is_some() && !lit { 0.35 } else { 1. };
        let width = 1. + s.conf * if leads { 4. } else { 2.5 } + if lit { 1.5 } else { 0. };
        let mut b = PathBuilder::stroke(px(width));
        if !lit && !leads {
            b = b.dash_array(&[px(3.), px(5.)]);
        }
        b.move_to(at(cx0, cy0));
        b.line_to(at(cx0 + (tx - cx0) * f.prog, cy0 + (ty - cy0) * f.prog));
        if let Ok(p) = b.build() {
            let line = if lit {
                0xE4F0E6
            } else if leads {
                SAGE
            } else if done {
                0x8A8A85
            } else {
                0x55554F
            };
            window.paint_path(p, hsl(line, alpha));
        }
        if f.prog >= 1. {
            let right = tx > w * 0.62;
            let pos = if right {
                at(tx - 14., ty - 12.)
            } else {
                at(tx + 14., ty + 5.)
            };
            let align = if right {
                TextAlign::Right
            } else {
                TextAlign::Left
            };
            let fg = if lit || leads { INK } else { 0xC4C4BE };
            label(window, cx, s.lab, mono(), hsl(fg, alpha), pos, align);
        }
        let (bx, by) = scout_at(i, &f);
        let ball = if leads {
            0xE4F0E6
        } else if done {
            SAGE
        } else {
            MUTE
        };
        circle(
            window,
            o,
            bx,
            by,
            if leads { 5.5 } else { 4. },
            hsl(ball, alpha),
        );
        if leads {
            ring(
                window,
                o,
                tx,
                ty,
                9. + (f.t * 4.).sin() * 2.5,
                hsl(SAGE, 0.55 * alpha),
            );
        }
    }

    // Followers stream out along the lead's line.
    if let Some(l) = f.lead {
        let s = &SCOUTS[l];
        let (tx, ty) = tip(s, w, h);
        for i in 0..s.fol {
            let k = (f.t * 0.35 + i as f32 / s.fol as f32).fract();
            circle(
                window,
                o,
                cx0 + (tx - cx0) * k,
                cy0 + (ty - cy0) * k,
                3.5,
                hsl(0xE4F0E6, 0.9),
            );
        }
    }

    // The goal.
    if let Some(p) = hex_path(cx0, cy0, 26., o, PathBuilder::fill()) {
        window.paint_path(p, hsl(0x1B1B1A, 1.));
    }
    if let Some(p) = hex_path(cx0, cy0, 26., o, PathBuilder::stroke(px(1.))) {
        window.paint_path(p, hsl(0x3E5244, 1.));
    }
    label(
        window,
        cx,
        "goal",
        SANS,
        hsl(INK, 1.),
        at(cx0, cy0 + 4.),
        TextAlign::Center,
    );
}

/// A 1.2px circle outline (the lead's pulse).
fn ring(window: &mut Window, o: gpui::Point<Pixels>, x: f32, y: f32, r: f32, color: Hsla) {
    let at = |deg: f32| {
        let t = deg.to_radians();
        point(o.x + px(x + r * t.cos()), o.y + px(y + r * t.sin()))
    };
    let mut b = PathBuilder::stroke(px(1.2));
    b.move_to(at(0.));
    b.arc_to(point(px(r), px(r)), px(0.), false, true, at(180.));
    b.arc_to(point(px(r), px(r)), px(0.), false, true, at(360.));
    if let Ok(p) = b.build() {
        window.paint_path(p, color);
    }
}

/// Radius of the comb's panel (`border-radius:14px`).
const PANEL_R: f32 = 14.;

/// GPUI clips children to a square box, so the comb would paint into the
/// panel's rounded corners. Cover each corner outside the arc with the
/// card's own colour (`--pan`), as `overflow:hidden` does in the prototype.
fn round_corners(window: &mut Window, o: gpui::Point<Pixels>, w: f32, h: f32, r: f32) {
    // Cubic Bézier constant for a quarter circle.
    let k = r * (1. - 0.552_284_8);
    // (corner, unit step towards the inside along x and y)
    for (cx0, cy0, sx, sy) in [
        (0., 0., 1., 1.),
        (w, 0., -1., 1.),
        (0., h, 1., -1.),
        (w, h, -1., -1.),
    ] {
        let at = |x: f32, y: f32| point(o.x + px(cx0 + sx * x), o.y + px(cy0 + sy * y));
        let mut b = PathBuilder::fill();
        b.move_to(at(0., 0.));
        b.line_to(at(r, 0.));
        b.cubic_bezier_to(at(0., r), at(k, 0.), at(0., k));
        b.close();
        if let Ok(p) = b.build() {
            window.paint_path(p, hsl(PAN, 1.));
        }
    }
}

/// The pill on a finding (`renderFinds`).
fn find_state(i: usize, t: f32, lead: Option<usize>) -> (&'static str, Tone) {
    let s = &SCOUTS[i];
    if lead == Some(i) {
        ("Leading", Tone::Sage)
    } else if !found(i, t) {
        ("Exploring", Tone::Mute)
    } else if !danced(i, t) {
        ("Reporting back…", Tone::Amb)
    } else if s.conf < 0.3 {
        ("Stopped", Tone::Mute)
    } else if i == 1 && lead == Some(0) {
        ("Folded into the lead", Tone::Mute)
    } else if s.conf < 0.5 {
        ("Dead end", Tone::Mute)
    } else {
        ("Reported", Tone::Mute)
    }
}

/// `.fr`: one finding (or a scout still exploring).
fn finding(
    ix: usize,
    rank: Option<usize>,
    t: f32,
    lead: Option<usize>,
    lit: bool,
    cx: &mut Context<MainView>,
) -> gpui::Stateful<gpui::Div> {
    let s = &SCOUTS[ix];
    let is_found = found(ix, t);
    let win = lead == Some(ix);
    let (state, tone) = find_state(ix, t, lead);
    let head = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            mono_text(rank.map(|r| format!("#{r}")).unwrap_or_default(), 12.5, DIM)
                .w(px(20.))
                .flex_none(),
        )
        .child(
            text(s.title, 14.5, INK)
                .font_weight(FontWeight::MEDIUM)
                .flex_1()
                .min_w_0()
                .line_height(px(21.)),
        )
        .child(pill_tone(state, tone).flex_none());
    let body = if is_found {
        div()
            .child(
                text(s.d, 13.5, INK2)
                    .mt(px(6.))
                    .mb(px(8.))
                    .ml(px(30.))
                    .line_height(px(20.)),
            )
            .child(
                div()
                    .ml(px(30.))
                    .h(px(6.))
                    .rounded(px(4.))
                    .bg(c(HI))
                    .overflow_hidden()
                    .child(div().h_full().w(relative(s.conf)).bg(c(if win {
                        SAGE
                    } else {
                        DOT_PAUSED
                    }))),
            )
            .child(
                mono_text(
                    format!(
                        "confidence {}% · ${:.2}{}",
                        (s.conf * 100.).round(),
                        s.cost,
                        if s.fol > 0 {
                            format!(" · {} following", s.fol)
                        } else {
                            String::new()
                        }
                    ),
                    12.5,
                    MUTE,
                )
                .mt(px(6.))
                .ml(px(30.)),
            )
    } else {
        div()
            .mt(px(6.))
            .ml(px(30.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(super::spin(11., t / 0.8))
            .child(mono_text(s.lab, 12.5, MUTE))
    };
    div()
        .id(("swarm-find", ix))
        .flex_none()
        .rounded(px(12.))
        .py(px(12.))
        .px(px(14.))
        .bg(c(RAI))
        .border_1()
        .border_color(if win {
            c(0x3E5244)
        } else if lit {
            c(LINE2)
        } else {
            gpui::transparent_black().into()
        })
        .when(!is_found, |d| d.opacity(0.55))
        .on_hover(cx.listener(move |this, on: &bool, _, cx| {
            let h = &mut this.pages.swarm.hover;
            if *on {
                *h = Some(ix);
            } else if *h == Some(ix) {
                *h = None;
            }
            cx.notify();
        }))
        .child(head)
        .child(body)
}

fn demo(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.swarm;
    let hover = st.hover;
    let t = clock(st, v.pages.settings.reduce_motion());
    let leader = lead(t);
    let mut order: Vec<usize> = (0..SCOUTS.len()).collect();
    order.sort_by(|&a, &b| {
        found(b, t)
            .cmp(&found(a, t))
            .then(SCOUTS[b].conf.total_cmp(&SCOUTS[a].conf))
    });
    let spent: f64 = (0..SCOUTS.len())
        .filter(|&i| found(i, t))
        .map(|i| SCOUTS[i].cost)
        // An empty float sum is -0.0, which prints as "$-0.00".
        .fold(0.0, |a, b| a + b);
    let mut rank = 0;
    let finds: Vec<_> = order
        .iter()
        .map(|&ix| {
            let r = found(ix, t).then(|| {
                rank += 1;
                rank
            });
            finding(ix, r, t, leader, hover == Some(ix), cx)
        })
        .collect();
    let comb = div().flex_1().min_w_0().p(px(16.)).flex().child(
        div()
            .flex_1()
            .relative()
            .bg(c(SEG))
            .rounded(px(14.))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        let f = Frame::new(
                            f32::from(b.size.width),
                            f32::from(b.size.height),
                            t,
                            hover,
                        );
                        paint_comb(b, f, w, cx)
                    },
                )
                .size_full(),
            )
            .child(
                text(
                    "Each scout explores one part of the code. Thicker lines mean more confidence. A scout that finds something flies back and dances, and the others follow the best lead.",
                    13.5,
                    MUTE,
                )
                .absolute()
                .left(px(18.))
                .right(px(18.))
                .bottom(px(14.)),
            ),
    );
    let (lead_pill, lead_title, lead_meta) = match leader {
        Some(l) => (
            pill_tone("Leading", Tone::Sage),
            SCOUTS[l].title,
            if l == 0 {
                "p95 412 → 188 ms · 41/41 tests · +88 −31"
            } else {
                "Batching saves 60 ms so far"
            },
        ),
        None => (
            pill_tone("Exploring", Tone::Mute),
            "Waiting for the first finding…",
            "",
        ),
    };
    let lead_box = div()
        .flex_none()
        .rounded(px(14.))
        .py(px(16.))
        .px(px(18.))
        .border_1()
        .map(|d| {
            if leader.is_some() {
                d.border_color(c(0x3E5244)).bg(gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(c(0x18211B), 0.),
                    gpui::linear_color_stop(c(RAI), 1.),
                ))
            } else {
                d.border_color(c(LINE)).bg(c(RAI))
            }
        })
        .child(div().flex().child(lead_pill))
        .child(
            text(lead_title, 17., INK)
                .mt(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(23.)),
        )
        .when(!lead_meta.is_empty(), |d| {
            d.child(text(lead_meta, 13.5, INK2).mt(px(6.)))
        })
        .child(
            div().mt(px(14.)).flex().child(
                button(BtnKind::Primary)
                    .id("swarm-lead")
                    .when(leader.is_none(), |b| b.opacity(0.4))
                    .when(leader.is_some(), |b| {
                        b.cursor_pointer()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                crate::toast::push(
                                    this,
                                    "Stopped the other scouts and sent the lead to Review",
                                );
                                cx.notify();
                            }))
                    })
                    .child("Stop the rest, send to review"),
            ),
        );
    let aside = super::ctx("swarm-finds", 400.)
        .gap(px(14.))
        .child(lead_box)
        .child(
            div()
                .flex()
                .child(lab("Findings, ranked by confidence"))
                .child(div().flex_1())
                .child(mono_text(format!("${spent:.2} spent"), 13., MUTE)),
        )
        .child(div().flex().flex_col().gap(px(8.)).children(finds));
    let sub = match leader {
        Some(l) => format!(
            "checkout-perf · 5 scouts · {} following s{}",
            SCOUTS[l].fol,
            l + 1
        ),
        None => "checkout-perf · 5 scouts · exploring".to_string(),
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(top(
            "Make checkout 2× faster",
            Some(sub.into()),
            button_sm(BtnKind::Default)
                .id("swarm-replay")
                .cursor_pointer()
                .child("Replay")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.pages.swarm.t = 0.;
                    this.pages.swarm.hover = None;
                    cx.notify();
                })),
        ))
        .child(super::sbody().child(comb).child(aside))
        .into_any_element()
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if v.model.demo {
        return demo(v, cx);
    }
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(top("Swarm", None, div()))
        .child(empty(
            "No swarm running",
            "Swarms send several scouts at one goal and keep the best lead. Not in this build yet.",
        ))
        .into_any_element()
}

pub fn crumb(v: &MainView) -> SharedString {
    if v.model.demo {
        return "checkout-perf".into();
    }
    let Some(st) = v.model.live.as_deref() else {
        return SharedString::default();
    };
    let sel = v.model.selected.as_deref();
    match sel {
        Some(s) if s.starts_with("crew:") || s.starts_with("run:") => {
            super::project::pick_crew(st, sel, None)
                .map(|cv| cv.crew.name.clone().into())
                .unwrap_or_default()
        }
        _ => SharedString::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tips_match_the_prototype() {
        // `swTip`: angle measured from straight up, clockwise.
        let s = &SCOUTS[1];
        let (x, y) = tip(s, 600., 400.);
        let l = 0.38 * 400. * 1.05;
        assert!((x - (300. + l * (-70f32).to_radians().cos())).abs() < 0.01);
        assert!(y < 200.);
    }

    #[test]
    fn glow_is_brighter_on_a_scout_line() {
        let (w, h) = (600., 600.);
        let (tx, ty) = tip(&SCOUTS[0], w, h);
        let (mx, my) = ((300. + tx) / 2., (300. + ty) / 2.);
        let on = glow(mx, my, &Frame::new(w, h, 2., None));
        assert!(on > glow(10., 590., &Frame::new(w, h, 2., None)));
        assert!(glow(mx, my, &Frame::new(w, h, 2., Some(0))) > on);
        assert!(on <= 0.55);
        // Before the lines grow there is nothing to light.
        assert!(glow(mx, my, &Frame::new(w, h, 0., None)) < on);
    }

    #[test]
    fn the_run_plays_like_the_prototype() {
        // Nobody has found anything at first.
        assert_eq!(lead(0.5), None);
        assert_eq!(find_state(0, 0.5, None).0, "Exploring");
        // tax.ts reports at 1.4 s, but at 35% it never leads.
        assert_eq!(find_state(2, 1.6, lead(1.6)).0, "Reporting back…");
        assert_eq!(find_state(2, 3., lead(3.)).0, "Dead end");
        // The N+1 fix dances at 3.3 s and leads until line items beat it.
        assert_eq!(lead(3.5), Some(1));
        assert_eq!(lead(4.5), Some(0));
        assert_eq!(find_state(1, 4.5, lead(4.5)).0, "Folded into the lead");
        assert_eq!(find_state(4, END, lead(END)).0, "Stopped");
        assert!((0..SCOUTS.len()).all(|i| danced(i, END)));
    }

    #[test]
    fn scouts_fly_out_then_home() {
        let f = Frame::new(600., 400., 0., None);
        assert_eq!(scout_at(0, &f), (300., 200.));
        // Dancing at the goal 1 s after finding.
        let f = Frame::new(600., 400., SCOUTS[0].t + 1., None);
        let (x, y) = scout_at(0, &f);
        assert!((x - 300.).abs() <= 20. && (y - 200.).abs() <= 9.);
    }
}
