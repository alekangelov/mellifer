//! The swarm page: scouts sent at one goal on a honeycomb, and their
//! findings ranked by confidence. Reference:
//! docs/screenshots/prototype-swarm.png (`#v-swarm`, `swDraw()` and
//! `renderFinds()` in docs/prototype.html).
//!
//! Mellifer has no swarms yet, so live mode says so. The demo draws the
//! comb as the reference capture shows it: three scouts have found
//! something and are reporting back, two are still exploring.

use gpui::{
    AnyElement, App, Bounds, Context, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, Pixels, SharedString, StatefulInteractiveElement, Styled,
    TextAlign, TextRun, Window, canvas, div, fill, font, point, prelude::FluentBuilder, px,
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
    /// Has reported a finding.
    found: bool,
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
        found: true,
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
        found: true,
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
        found: true,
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
        found: false,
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
        found: false,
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
/// scout line it sits on.
fn glow(x: f32, y: f32, w: f32, h: f32, r: f32, hover: Option<usize>) -> f32 {
    let (cx, cy) = (w / 2., h / 2.);
    let mut v = 0.035;
    for (i, s) in SCOUTS.iter().enumerate() {
        let (tx, ty) = tip(s, w, h);
        let k = match hover {
            Some(hv) if hv == i => 2.,
            Some(_) => 0.45,
            None => 1.,
        };
        let (vx, vy) = (tx - cx, ty - cy);
        let l2 = (vx * vx + vy * vy).max(1.);
        let u = (((x - cx) * vx + (y - cy) * vy) / l2).clamp(0., 1.);
        let d = (x - cx - u * vx).hypot(y - cy - u * vy);
        v += (1. - d / (r * 1.3)).max(0.) * (0.04 + s.conf * 0.12) * k;
    }
    v.min(0.55)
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

fn paint_comb(bounds: Bounds<Pixels>, hover: Option<usize>, window: &mut Window, cx: &mut App) {
    let o = bounds.origin;
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (cx0, cy0) = (w / 2., h / 2.);
    let r = 18.;
    let (dx, dy) = (r * 3f32.sqrt(), r * 1.5);

    // The comb.
    let mut row = -1;
    while (row as f32) * dy < h + r {
        let mut col = -1;
        while (col as f32) * dx < w + r {
            let x = col as f32 * dx + if row % 2 != 0 { dx / 2. } else { 0. };
            let y = row as f32 * dy;
            if let Some(p) = hex_path(x, y, r - 1.5, o, PathBuilder::fill()) {
                window.paint_path(p, hsl(SAGE, glow(x, y, w, h, r, hover)));
            }
            col += 1;
        }
        row += 1;
    }
    round_corners(window, o, w, h, PANEL_R);

    // Scout lines, labels and scouts.
    for (i, s) in SCOUTS.iter().enumerate() {
        let (tx, ty) = tip(s, w, h);
        let lit = hover == Some(i);
        let alpha = if hover.is_some() && !lit { 0.35 } else { 1. };
        let mut b = PathBuilder::stroke(px(1. + s.conf * 2.5 + if lit { 1.5 } else { 0. }));
        if !lit {
            b = b.dash_array(&[px(3.), px(5.)]);
        }
        b.move_to(point(o.x + px(cx0), o.y + px(cy0)));
        b.line_to(point(o.x + px(tx), o.y + px(ty)));
        if let Ok(p) = b.build() {
            let line = if lit {
                0xE4F0E6
            } else if s.found {
                0x8A8A85
            } else {
                0x55554F
            };
            window.paint_path(p, hsl(line, alpha));
        }
        let right = tx > w * 0.62;
        let at = if right {
            point(o.x + px(tx - 14.), o.y + px(ty - 12.))
        } else {
            point(o.x + px(tx + 14.), o.y + px(ty + 5.))
        };
        let align = if right {
            TextAlign::Right
        } else {
            TextAlign::Left
        };
        let fg = if lit { INK } else { 0xC4C4BE };
        label(window, cx, s.lab, mono(), hsl(fg, alpha), at, align);
        circle(
            window,
            o,
            tx,
            ty,
            4.,
            hsl(if s.found { SAGE } else { MUTE }, alpha),
        );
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
        point(o.x + px(cx0), o.y + px(cy0 + 4.)),
        TextAlign::Center,
    );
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

/// `.fr`: one finding (or a scout still exploring).
fn finding(
    s: &Scout,
    ix: usize,
    rank: Option<usize>,
    lit: bool,
    cx: &mut Context<MainView>,
) -> gpui::Stateful<gpui::Div> {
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
        .child(if s.found {
            pill_tone("Reporting back…", Tone::Amb).flex_none()
        } else {
            pill_tone("Exploring", Tone::Mute).flex_none()
        });
    let body = if s.found {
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
                    .child(div().h_full().w(relative(s.conf)).bg(c(DOT_PAUSED))),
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
            .child(
                div()
                    .size(px(11.))
                    .rounded_full()
                    .border(px(1.5))
                    .border_color(c(BORDER_STRONG)),
            )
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
        .border_color(if lit {
            c(LINE2)
        } else {
            gpui::transparent_black().into()
        })
        .when(!s.found, |d| d.opacity(0.55))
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
    let hover = v.pages.swarm.hover;
    let mut order: Vec<(usize, &Scout)> = SCOUTS.iter().enumerate().collect();
    order.sort_by(|(_, a), (_, b)| b.found.cmp(&a.found).then(b.conf.total_cmp(&a.conf)));
    let spent: f64 = SCOUTS.iter().filter(|s| s.found).map(|s| s.cost).sum();
    let mut rank = 0;
    let finds: Vec<_> = order
        .iter()
        .map(|(ix, s)| {
            let r = s.found.then(|| {
                rank += 1;
                rank
            });
            finding(s, *ix, r, hover == Some(*ix), cx)
        })
        .collect();
    let comb = div().flex_1().min_w_0().p(px(16.)).flex().child(
        div()
            .flex_1()
            .relative()
            .bg(c(SEG))
            .rounded(px(14.))
            .overflow_hidden()
            .child(canvas(|_, _, _| (), move |b, _, w, cx| paint_comb(b, hover, w, cx)).size_full())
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
    let lead = div()
        .flex_none()
        .rounded(px(14.))
        .py(px(16.))
        .px(px(18.))
        .bg(c(RAI))
        .border_1()
        .border_color(c(LINE))
        .child(div().flex().child(pill_tone("Exploring", Tone::Mute)))
        .child(
            text("Waiting for the first finding…", 17., INK)
                .mt(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(23.)),
        )
        .child(
            div().mt(px(14.)).flex().child(
                button(BtnKind::Primary)
                    .opacity(0.4)
                    .child("Stop the rest, send to review"),
            ),
        );
    let aside = super::ctx("swarm-finds", 400.)
        .gap(px(14.))
        .child(lead)
        .child(
            div()
                .flex()
                .child(lab("Findings, ranked by confidence"))
                .child(div().flex_1())
                .child(mono_text(format!("${spent:.2} spent"), 13., MUTE)),
        )
        .child(div().flex().flex_col().gap(px(8.)).children(finds));
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(top(
            "Make checkout 2× faster",
            Some("checkout-perf · 5 scouts · exploring".into()),
            button_sm(BtnKind::Default).child("Replay"),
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
        let on = glow((300. + tx) / 2., (300. + ty) / 2., w, h, 18., None);
        assert!(on > glow(10., 590., w, h, 18., None));
        assert!(glow((300. + tx) / 2., (300. + ty) / 2., w, h, 18., Some(0)) > on);
        assert!(on <= 0.55);
    }
}
