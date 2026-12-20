//! The boxes page. Reference: docs/screenshots/prototype-boxes.png.
//!
//! Demo: the prototype's fleet (`FLEET`, the "this computer" panel, the
//! attached rented boxes and the internal price table). Live: one box, this
//! Mac, from the daemon's `status`.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, SharedString, StatefulInteractiveElement, Styled, canvas, div,
    point, prelude::FluentBuilder, px,
};
use mellifer_core::RunStatus;
use mellifer_protocol::StatusResult;
use mellifer_ui::{BtnKind, button, button_sm, c, color::*, hsla, mono_text, text};

use super::{empty, kpi, kpis, lab, rank, say, toggle, top};
use crate::toast;
use crate::view::MainView;

/// The "this computer" border (`.pcp`).
const PCP_BORDER: u32 = 0x3A4A3E;
/// `.att` row background.
const ATT_BG: u32 = 0x151514;
const SLEEP_DOT: u32 = 0x5A5A55;

pub struct State {
    /// Demo: which crews run on this Mac (`PCON`).
    pcon: [bool; 3],
    /// Demo: "When this Mac sleeps" choice (`PCRULE`), index into `RULES`.
    rule: usize,
    /// Demo: local-only mode.
    local: bool,
    /// Demo: own boxes the user put to sleep, by fleet index.
    asleep: Vec<usize>,
    /// Demo: folders added with "+ Allow a folder".
    folders: usize,
    /// Demo: when "Sync now" last ran ("today, 14:05").
    synced: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            pcon: [true, false, false],
            rule: 2,
            local: false,
            asleep: Vec::new(),
            folders: 0,
            synced: None,
        }
    }
}

const RULES: [(&str, &str); 3] = [
    (
        "Keep it awake while a crew has work",
        "Like caffeinate. The lid can close, the Mac stays on.",
    ),
    (
        "Wait for it",
        "Work pauses. Wake-on-LAN or opening the lid resumes it.",
    ),
    (
        "Overflow to a rented box",
        "Moves to gpu-box from the last checkpoint, then comes back.",
    ),
];

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if v.model.demo {
        return render_demo(v, cx);
    }
    match &v.model.live {
        Some(s) => render_live(s),
        None => page()
            .child(top("Boxes", None, div()))
            .child(empty(
                "Waiting for melliferd",
                v.model
                    .offline
                    .clone()
                    .unwrap_or_else(|| "The daemon hasn't answered yet.".into()),
            ))
            .into_any_element(),
    }
}

fn page() -> Div {
    div().flex_1().min_h_0().flex().flex_col()
}

// ------------------------------------------------------------------ live

/// What the boxes page shows for this Mac, from `status`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LiveBox {
    pub title: String,
    pub sub: String,
    pub awake: bool,
    /// (crew name, repo shown under it)
    pub crews: Vec<(String, String)>,
    pub running_runs: usize,
    pub agents_running: u32,
    pub queued: u32,
}

pub(crate) fn live_box(s: &StatusResult) -> LiveBox {
    let home = std::env::var("HOME").unwrap_or_default();
    let crews = s
        .crews
        .iter()
        .map(|cv| {
            let repo = cv.crew.repo.display().to_string();
            let repo = match repo.strip_prefix(&home) {
                Some(rest) if !home.is_empty() => format!("~{rest}"),
                _ => repo,
            };
            (format!("{} crew", cv.crew.name), repo)
        })
        .collect();
    let running_runs = s
        .crews
        .iter()
        .flat_map(|cv| cv.goals.iter())
        .flat_map(|g| g.runs.iter())
        .filter(|r| r.status == RunStatus::Running)
        .count();
    LiveBox {
        title: format!("{} · this computer", s.hostname),
        sub: format!("melliferd {} · local socket ·", s.version),
        awake: s.keeping_awake,
        crews,
        running_runs,
        agents_running: s.running,
        queued: s.queued,
    }
}

fn render_live(s: &StatusResult) -> AnyElement {
    let b = live_box(s);
    let right = div()
        .flex()
        .gap(px(8.))
        .child(button(BtnKind::Default).child("Connect your own"))
        .child(button(BtnKind::Primary).child("Rent a box"));

    let mut crews = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(lab("Crews that run here"));
    if b.crews.is_empty() {
        crews = crews
            .child(text("No crews yet. Add one with mellifer crew add.", 13., MUTE).mt(px(8.)));
    }
    for (name, repo) in &b.crews {
        crews = crews.child(prm(name.clone(), repo.clone(), toggle(true)));
    }

    let sleeps = div()
        .w(px(400.))
        .flex_none()
        .flex()
        .flex_col()
        .child(lab("When this Mac sleeps"))
        .child(radio_row(
            RULES[0].0,
            "Like caffeinate, while on AC power. A closed lid still sleeps without an external display.",
            true,
        ));

    let panel = div()
        .bg(c(RAI))
        .rounded(px(14.))
        .border_1()
        .border_color(c(PCP_BORDER))
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(pc_icon())
                .child(
                    div().flex().flex_col().child(h4(b.title.clone())).child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(text(b.sub.clone(), 13., MUTE))
                            .child(if b.awake {
                                text("awake", 13., SAGE)
                            } else {
                                text("asleep allowed", 13., DIM)
                            }),
                    ),
                ),
        )
        .child(div().flex().gap(px(22.)).child(crews).child(sleeps));

    let body = rank("boxes-rank")
        .child(panel)
        .child(kpis(vec![
            kpi(
                "Running now",
                b.running_runs.to_string(),
                Some("runs on this Mac".into()),
            ),
            kpi(
                "Agents running",
                b.agents_running.to_string(),
                Some(format!("{} queued", b.queued).into()),
            ),
            kpi("Rented boxes", "—", Some("not in this build".into())),
            kpi("Your own boxes", "1", Some("this Mac".into())),
        ]))
        .child(div().py(px(40.)).flex().child(empty(
            "Rented and remote boxes are not in this build",
            "Every crew runs on this Mac for now.",
        )));

    page()
        .child(top("Boxes", Some("1 box · this Mac".into()), right))
        .child(body)
        .into_any_element()
}

// ------------------------------------------------------------------ demo

#[derive(Clone, Copy, PartialEq)]
enum Src {
    Own,
    Rented,
}

struct FleetBox {
    n: &'static str,
    src: Src,
    /// Second line under the name.
    where_: &'static str,
    size: &'static str,
    /// Status latency ("41 ms").
    ms: &'static str,
    agents: usize,
    teams: &'static str,
    /// Monthly price in euros (rented) and its SKU.
    month: Option<(u64, &'static str)>,
}

const FLEET: [FleetBox; 4] = [
    FleetBox {
        n: "alek-mac",
        src: Src::Own,
        where_: "This computer · outbound tunnel, no open ports · sleeps when you close the lid",
        size: "MacBook Pro M3 Max · 14 cores · 36 GB",
        ms: "41 ms",
        agents: 0,
        teams: "Platform",
        month: None,
    },
    FleetBox {
        n: "gpu-box",
        src: Src::Rented,
        where_: "Mellifer · Frankfurt · runs 24/7",
        size: "RTX PRO 6000 Blackwell 96 GB · 20 cores · 128 GB",
        ms: "41 ms",
        agents: 6,
        teams: "Platform, Web, ML",
        month: Some((1299, "GEX63")),
    },
    FleetBox {
        n: "build-box",
        src: Src::Own,
        where_: "Your own · WireGuard · sleeps never",
        size: "16 vCPU · 64 GB",
        ms: "63 ms",
        agents: 2,
        teams: "ML",
        month: None,
    },
    FleetBox {
        n: "web-box",
        src: Src::Rented,
        where_: "Mellifer · Amsterdam · runs 24/7",
        size: "8 vCPU · 16 GB · 160 GB NVMe",
        ms: "41 ms",
        agents: 0,
        teams: "Web",
        month: Some((22, "CX43")),
    },
];

/// (tier, server, specs, provider €/month, setup fee €)
const PRICES: [(&str, &str, &str, f64, u64); 18] = [
    ("Work Plus", "CX33", "4 vCPU · 8 GB · 80 GB NVMe", 8.99, 0),
    ("Work Pro", "CX43", "8 vCPU · 16 GB · 160 GB NVMe", 16.49, 0),
    (
        "Work Max",
        "CX53",
        "16 vCPU · 32 GB · 320 GB NVMe",
        29.99,
        0,
    ),
    (
        "Dev Plus",
        "CCX23",
        "4 dedicated vCPU · 16 GB · 160 GB NVMe",
        86.49,
        0,
    ),
    (
        "Dev Pro",
        "CCX33",
        "8 dedicated vCPU · 32 GB · 240 GB NVMe",
        138.99,
        0,
    ),
    (
        "Dev Max",
        "CCX43",
        "16 dedicated vCPU · 64 GB · 360 GB NVMe",
        276.49,
        0,
    ),
    (
        "Big Plus",
        "AX102",
        "Ryzen 9 7950X3D · 16 cores · 128 GB DDR5 ECC · 2× 1.92 TB NVMe",
        259.,
        129,
    ),
    (
        "Big Pro",
        "AX162",
        "EPYC 9454P · 48 cores · 128 GB DDR5 ECC · 2× 1.92 TB NVMe",
        614.,
        304,
    ),
    (
        "Big Max",
        "AX162-256",
        "EPYC 9454P · 48 cores · 256 GB DDR5 ECC · 2× 1.92 TB NVMe",
        764.,
        304,
    ),
    (
        "Game Plus",
        "GEX45",
        "RTX PRO 4000 Blackwell 24 GB · 14 cores · 64 GB",
        214.,
        209,
    ),
    (
        "Game Pro",
        "GEX63",
        "RTX PRO 6000 Blackwell 96 GB · 20 cores · 128 GB",
        999.,
        999,
    ),
    (
        "Game Max",
        "GEX131",
        "RTX PRO 6000 Blackwell 96 GB · 24 cores · 256 GB",
        1499.,
        1499,
    ),
    (
        "GPU Plus",
        "GEX45",
        "RTX PRO 4000 Blackwell 24 GB · 14 cores · 64 GB",
        214.,
        209,
    ),
    (
        "GPU Pro",
        "GEX63",
        "RTX PRO 6000 Blackwell 96 GB · 20 cores · 128 GB",
        999.,
        999,
    ),
    (
        "GPU Max",
        "GEX131",
        "RTX PRO 6000 Blackwell 96 GB · 24 cores · 256 GB",
        1499.,
        1499,
    ),
    ("Mac Plus", "M4-S", "Mac mini M4 · 16 GB · 256 GB", 149., 0),
    ("Mac Pro", "M4-M", "Mac mini M4 · 32 GB · 1 TB", 199., 0),
    (
        "Mac Max",
        "M4-XL",
        "Mac mini M4 Pro · 64 GB · 2 TB",
        335.,
        0,
    ),
];

const MARKUP: f64 = 30.;

/// Provider monthly price plus markup, rounded up to the next euro.
fn month_price(cost: f64) -> u64 {
    (cost * (1. + MARKUP / 100.) - 1e-9).ceil() as u64
}

/// 1299 -> "1,299"
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn render_demo(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.boxes;
    let rented: u64 = FLEET.iter().filter_map(|b| b.month.map(|m| m.0)).sum();
    let n_rented = FLEET.iter().filter(|b| b.src == Src::Rented).count();
    let n_own = FLEET.len() - n_rented;
    let asleep = st.asleep.len();
    let pc_awake = !st.asleep.contains(&0);

    let right = div()
        .flex()
        .gap(px(8.))
        .child(button(BtnKind::Default).child("Connect your own"))
        .child(button(BtnKind::Primary).child("Rent a box"));
    let sub = format!(
        "{} boxes · {} rented from Mellifer · €{} a month",
        FLEET.len(),
        n_rented,
        thousands(rented)
    );

    let body = rank("boxes-rank")
        .child(this_computer(st, pc_awake, cx))
        .child(kpis(vec![
            kpi(
                "Running now",
                (FLEET.len() - asleep).to_string(),
                Some(format!("{asleep} asleep, ready in about 20 s").into()),
            ),
            kpi("Agents running", "2", Some("of 12 slots".into())),
            kpi(
                "Rented boxes",
                format!("€{}", thousands(rented)),
                Some("per month, renews on 1 Jan".into()),
            ),
            kpi(
                "Your own boxes",
                n_own.to_string(),
                Some("free on every plan".into()),
            ),
        ]))
        .child(fleet_table(st, cx))
        .child(
            text(
                "Rented boxes run on Mellifer's managed network, so there's nothing to set up. Your own boxes need Tailscale or WireGuard, and they're free on every plan. Prices are examples for this prototype.",
                13.5,
                MUTE,
            ),
        )
        .child(price_panel(st, cx));

    page()
        .child(top("Boxes", Some(sub.into()), right))
        .child(body)
        .into_any_element()
}

/// `.panel h4`: 15px semibold.
fn h4(t: impl Into<SharedString>) -> Div {
    text(t, 15., INK).font_weight(FontWeight::SEMIBOLD)
}

/// `.pcic`: 40px sage tile with a laptop drawn in strokes.
fn pc_icon() -> Div {
    div()
        .size(px(40.))
        .flex_none()
        .rounded(px(10.))
        .bg(c(SAGEB))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(2.5))
        .child(
            div()
                .w(px(15.))
                .h(px(10.))
                .rounded(px(1.5))
                .border(px(1.5))
                .border_color(c(SAGE)),
        )
        .child(div().w(px(19.)).h(px(1.5)).rounded_full().bg(c(SAGE)))
}

/// `.prm`: a setting row with a title, a small line and a control.
fn prm(t: impl Into<SharedString>, small: impl Into<SharedString>, ctl: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(11.))
        .border_b_1()
        .border_color(c(LINE))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(text(t, 14., INK))
                .child(text(small, 12.5, MUTE)),
        )
        .child(ctl)
}

/// `.pcr .rd`: a radio dot.
fn radio(on: bool) -> Div {
    let d = div().size(px(16.)).flex_none().mt(px(2.)).rounded_full();
    if on {
        d.border(px(5.)).border_color(c(INK))
    } else {
        d.border(px(1.5)).border_color(c(LINE2))
    }
}

/// `.pcr`: a radio choice with a title and a dim line.
fn radio_row(t: &'static str, small: &'static str, on: bool) -> Div {
    div().flex().gap(px(10.)).py(px(8.)).child(radio(on)).child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(text(t, 14., INK))
            .child(text(small, 12.5, DIM)),
    )
}

fn this_computer(st: &State, awake: bool, cx: &mut Context<MainView>) -> Div {
    // Crews that run here.
    let mut crews = div()
        .w(px(297.))
        .flex_none()
        .flex()
        .flex_col()
        .child(lab("Crews that run here"));
    for (ix, t) in ["Platform", "Web", "ML"].iter().enumerate() {
        let on = st.pcon[ix];
        let t: &'static str = t;
        crews = crews.child(prm(
            format!("{t} crew"),
            if on {
                "Tries this Mac first, then its other boxes"
            } else {
                "Uses its cloud boxes only"
            },
            div()
                .id(("bx-pcon", ix))
                .cursor_pointer()
                .child(toggle(on))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let on = !this.pages.boxes.pcon[ix];
                    this.pages.boxes.pcon[ix] = on;
                    let msg = if on {
                        "now runs on this Mac first"
                    } else {
                        "no longer runs on this Mac"
                    };
                    toast::push(this, format!("{t} crew {msg}"));
                    cx.notify();
                })),
        ));
    }

    // When this Mac sleeps.
    let mut sleeps = div()
        .w(px(356.))
        .flex_none()
        .flex()
        .flex_col()
        .child(lab("When this Mac sleeps"));
    for (ix, (t, d)) in RULES.iter().enumerate() {
        sleeps = sleeps.child(
            div()
                .id(("bx-rule", ix))
                .cursor_pointer()
                .child(radio_row(t, d, st.rule == ix))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pages.boxes.rule = ix;
                    cx.notify();
                })),
        );
    }

    // Privacy.
    let privacy =
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(lab("Privacy"))
            .child(prm(
                "Local-only mode",
                "The crew lead runs on this Mac too. Only chat messages leave it.",
                div()
                    .id("bx-local")
                    .cursor_pointer()
                    .child(toggle(st.local))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let on = !this.pages.boxes.local;
                        this.pages.boxes.local = on;
                        toast::push(
                            this,
                            if on {
                                "Local-only mode on: the crew lead now runs on this Mac"
                            } else {
                                "Local-only mode off"
                            },
                        );
                        cx.notify();
                    })),
            ))
            .child(lab("What bots can read").mt(px(12.)))
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .flex_col()
                    .child(text("Their own worktrees", 13., INK2).line_height(px(22.)))
                    .child(text("~/code/acme (read only)", 13., INK2).line_height(px(22.)))
                    .children((0..st.folders).map(|_| {
                        text("~/Documents/specs (read only)", 13., INK2).line_height(px(22.))
                    }))
                    .child(
                        text(
                            "Nothing else on your disk. Keys stay in the broker.",
                            13.,
                            DIM,
                        )
                        .line_height(px(22.)),
                    ),
            )
            .child(
                div()
                    .id("bx-fold")
                    .mt(px(6.))
                    .cursor_pointer()
                    .child(text("+ Allow a folder", 13., MUTE).font_weight(FontWeight::MEDIUM))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.pages.boxes.folders += 1;
                        cx.notify();
                    })),
            );

    // Extra power attached to this Mac.
    let mut attached = div()
        .flex()
        .flex_col()
        .child(lab("Extra power attached to this Mac").mb(px(8.)));
    let rented: Vec<&FleetBox> = FLEET.iter().filter(|b| b.src == Src::Rented).collect();
    for (i, b) in rented.iter().enumerate() {
        let ports = if i == 0 {
            ":3000, :5432 → localhost"
        } else {
            ":5173 → localhost"
        };
        attached = attached.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .py(px(9.))
                .px(px(12.))
                .mb(px(6.))
                .rounded(px(10.))
                .bg(c(ATT_BG))
                .child(div().size(px(8.)).rounded_full().bg(c(SAGE)))
                .child(mono_text(b.n, 14., INK).font_weight(FontWeight::SEMIBOLD))
                .child(text(b.size, 12.5, MUTE))
                .child(mono_text(format!("tunnel {} ms", 18 + i * 9), 12., MUTE))
                .child(mono_text(format!("~/boxes/{}", b.n), 12., MUTE))
                .child(mono_text(ports, 12., MUTE))
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .gap(px(6.))
                        .child(say(
                            button_sm(BtnKind::Default).child("Terminal"),
                            ("bx-term", i),
                            format!("Opened a terminal on {} in your local Terminal app", b.n),
                            cx,
                        ))
                        .child(say(
                            button_sm(BtnKind::Ghost).child("Open in Finder"),
                            ("bx-fin", i),
                            format!("Opened ~/boxes/{} in Finder", b.n),
                            cx,
                        )),
                ),
        );
    }
    attached = attached.child(
        text(
            "Each rented box connects to this Mac through an encrypted tunnel. Its files show up under ~/boxes, its ports forward to localhost, and your agents and crews can use its CPU and GPU as if it were part of this Mac.",
            12.5,
            MUTE,
        )
        .mt(px(6.)),
    );

    div()
        .bg(c(RAI))
        .rounded(px(14.))
        .border_1()
        .border_color(c(PCP_BORDER))
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(pc_icon())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(h4("alek-mac · this computer"))
                        .child(
                            div()
                                .flex()
                                .gap(px(4.))
                                .child(text(
                                    "melliferd 0.4.2 · connected through an outbound tunnel, so no ports are open ·",
                                    13.,
                                    MUTE,
                                ))
                                .child(if awake {
                                    text("awake", 13., SAGE)
                                } else {
                                    text("asleep", 13., DIM)
                                }),
                        ),
                )
                .child(
                    div().ml_auto().child(
                        button_sm(BtnKind::Default)
                            .id("bx-pc-sleep")
                            .cursor_pointer()
                            .child(if awake {
                                "Close the lid (preview)"
                            } else {
                                "Wake it"
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                pc_sleep(this);
                                cx.notify();
                            })),
                    ),
                ),
        )
        .child(
            div()
                .flex()
                .gap(px(22.))
                .child(crews)
                .child(sleeps)
                .child(privacy),
        )
        .child(attached)
}

/// "Close the lid (preview)" / "Wake it" for this Mac (`pcSleep`).
fn pc_sleep(v: &mut MainView) {
    let st = &mut v.pages.boxes;
    let msg = if let Some(p) = st.asleep.iter().position(|x| *x == 0) {
        st.asleep.remove(p);
        "alek-mac is awake and back in the pool"
    } else if st.rule == 0 && st.pcon.iter().any(|on| *on) {
        "Kept awake: a crew still has work on this Mac. It sleeps when the work is done."
    } else {
        st.asleep.push(0);
        if st.rule == 2 {
            "Your Mac is asleep. Crew work overflows to gpu-box."
        } else {
            "Your Mac is asleep. Crew work waits for it."
        }
    };
    toast::push(v, msg);
}

/// `.flt` column widths: 1.5fr 1.3fr .9fr .8fr 1fr .9fr 36px at 1000px.
const FW: [f32; 6] = [206., 179., 124., 110., 137., 124.];

fn flt_row() -> Div {
    div().flex().items_center().gap(px(14.))
}

fn fleet_table(st: &State, cx: &mut Context<MainView>) -> Div {
    let head = |t: &'static str, w: f32| text(t, 13., MUTE).w(px(w)).flex_none();
    let mut t = div().flex().flex_col().gap(px(8.)).child(
        flt_row()
            .px(px(16.))
            .pb(px(2.))
            .child(head("Box", FW[0]))
            .child(head("Size", FW[1]))
            .child(head("Status", FW[2]))
            .child(head("Agents", FW[3]))
            .child(head("Teams", FW[4]))
            .child(head("This month", FW[5]).flex().justify_end())
            .child(div().w(px(36.))),
    );
    for (ix, b) in FLEET.iter().enumerate() {
        let sleeping = st.asleep.contains(&ix);
        let own = b.src == Src::Own;
        let badge = div()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(c(LINE2))
            .when(own, |d| d.border_dashed())
            .child(
                text(
                    if own { "Your own" } else { "Rented" },
                    12.,
                    if own { MUTE } else { INK2 },
                )
                .line_height(px(15.)),
            );
        let status = if sleeping {
            "Asleep".to_string()
        } else {
            format!("Running · {}", b.ms)
        };
        let month: Div = match b.month {
            Some((eur, sku)) => div()
                .flex()
                .flex_col()
                .items_end()
                .child(mono_text(format!("€{}", thousands(eur)), 13.5, INK))
                .child(mono_text(format!("per month · {sku}"), 12.5, MUTE).mt(px(3.))),
            None => div()
                .flex()
                .justify_end()
                .child(mono_text("free", 13.5, DIM)),
        };
        let action = if own {
            div()
                .id(("bx-sleep", ix))
                .size(px(32.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|d| d.bg(c(HI)))
                .map(|d| {
                    if sleeping {
                        d.child(mellifer_ui::icon("chevron-right", 16., MUTE))
                    } else {
                        d.gap(px(3.))
                            .child(div().w(px(3.)).h(px(11.)).rounded(px(1.)).bg(c(MUTE)))
                            .child(div().w(px(3.)).h(px(11.)).rounded(px(1.)).bg(c(MUTE)))
                    }
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let a = &mut this.pages.boxes.asleep;
                    let n = FLEET[ix].n;
                    let msg = if let Some(p) = a.iter().position(|x| *x == ix) {
                        a.remove(p);
                        format!("{n} is waking up. Ready in about 20 s.")
                    } else {
                        a.push(ix);
                        format!("{n} is asleep. Worktrees are kept.")
                    };
                    toast::push(this, msg);
                    cx.notify();
                }))
                .into_any_element()
        } else {
            div().size(px(32.)).into_any_element()
        };
        t = t.child(
            flt_row()
                .py(px(14.))
                .px(px(16.))
                .border_1()
                .border_color(c(LINE))
                .rounded(px(13.))
                .bg(c(RAI))
                .child(
                    div()
                        .w(px(FW[0]))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(9.))
                                .child(mono_text(b.n, 14.5, INK).font_weight(FontWeight::SEMIBOLD))
                                .child(badge),
                        )
                        .child(text(b.where_, 12.5, MUTE).mt(px(3.))),
                )
                .child(text(b.size, 13.5, INK2).w(px(FW[1])).flex_none())
                .child(
                    div()
                        .w(px(FW[2]))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(ecg(sleeping))
                        .child(text(status, 12.5, MUTE)),
                )
                .child(
                    mono_text(
                        format!("{} agent{}", b.agents, if b.agents == 1 { "" } else { "s" }),
                        13.5,
                        INK,
                    )
                    .w(px(FW[3]))
                    .flex_none(),
                )
                .child(text(b.teams, 13., INK2).w(px(FW[4])).flex_none())
                .child(month.w(px(FW[5])).flex_none())
                .child(action),
        );
    }
    t
}

/// `canvas.ecg`: a heartbeat line, 110×26, drawn once (the prototype animates it).
fn ecg(sleeping: bool) -> impl IntoElement {
    let col = if sleeping { SLEEP_DOT } else { SAGE };
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let per = if sleeping { 6.0_f32 } else { 1.2 };
            let t = 1.0_f32;
            let mut pb = PathBuilder::stroke(px(1.4));
            for i in 0..=110 {
                let tt = t - (110 - i) as f32 / 55.;
                let ph = ((tt % per) + per) % per / per;
                let pi = std::f32::consts::PI;
                let y = if ph < 0.04 {
                    -2. * (ph / 0.04 * pi).sin()
                } else if ph < 0.07 {
                    3.
                } else if ph < 0.11 {
                    -(if sleeping { 3. } else { 10. }) * ((ph - 0.07) / 0.04 * pi).sin()
                } else if ph < 0.15 {
                    4. * ((ph - 0.11) / 0.04 * pi).sin()
                } else if ph > 0.3 && ph < 0.4 {
                    -2. * ((ph - 0.3) / 0.1 * pi).sin()
                } else {
                    0.
                };
                let p = point(b.origin.x + px(i as f32), b.origin.y + px(13. + y));
                if i == 0 {
                    pb.move_to(p);
                } else {
                    pb.line_to(p);
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, hsla(col));
            }
        },
    )
    .w(px(110.))
    .h(px(26.))
}

/// The internal "Box prices" panel.
fn price_panel(st: &State, cx: &mut Context<MainView>) -> Div {
    let synced = st.synced.clone().unwrap_or_else(|| "19 Dec, 23:35".into());
    let cell = |t: String, w: Option<f32>, color: u32, monospace: bool, right: bool| {
        let d = if monospace {
            mono_text(t, 13.5, color)
        } else {
            text(t, 13.5, color)
        };
        let d = match w {
            Some(w) => d.w(px(w)).flex_none(),
            None => d.flex_1().min_w_0(),
        };
        if right { d.flex().justify_end() } else { d }
    };
    const W: [f32; 6] = [96., 110., 110., 100., 96., 110.];
    let head = div()
        .flex()
        .items_center()
        .gap(px(16.))
        .px(px(8.))
        .py(px(11.))
        .child(text("Tier", 12.5, DIM).w(px(W[0])).flex_none())
        .child(text("Server", 12.5, DIM).w(px(W[1])).flex_none())
        .child(text("Specs", 12.5, DIM).flex_1().min_w_0())
        .child(
            text("Our cost / mo", 12.5, DIM)
                .w(px(W[2]))
                .flex_none()
                .flex()
                .justify_end(),
        )
        .child(
            text("Price / mo", 12.5, DIM)
                .w(px(W[3]))
                .flex_none()
                .flex()
                .justify_end(),
        )
        .child(
            text("Setup fee", 12.5, DIM)
                .w(px(W[4]))
                .flex_none()
                .flex()
                .justify_end(),
        )
        .child(
            text("Margin / mo", 12.5, DIM)
                .w(px(W[5]))
                .flex_none()
                .flex()
                .justify_end(),
        );
    let mut table = div().flex().flex_col().child(head);
    for (tier, sku, specs, cost, setup) in PRICES {
        let price = month_price(cost);
        let big = sku == "AX162-256";
        let server = if big {
            div()
                .w(px(W[1]))
                .flex_none()
                .flex()
                .gap(px(5.))
                .child(mono_text("AX162", 13.5, INK2))
                .child(mono_text("+128 GB", 13.5, AMB))
        } else {
            mono_text(sku, 13.5, INK2).w(px(W[1])).flex_none()
        };
        let cost_cell = div()
            .w(px(W[2]))
            .flex_none()
            .flex()
            .justify_end()
            .gap(px(4.))
            .child(mono_text(format!("€{cost:.2}"), 13.5, MUTE))
            .when(big, |d| d.child(mono_text("est.", 13.5, DIM)));
        table = table.child(
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .px(px(8.))
                .py(px(11.))
                .border_t_1()
                .border_color(c(LINE))
                .child(
                    text(tier, 13.5, INK)
                        .font_weight(FontWeight::MEDIUM)
                        .w(px(W[0]))
                        .flex_none(),
                )
                .child(server)
                .child(cell(specs.into(), None, INK2, false, false).text_size(px(13.)))
                .child(cost_cell)
                .child(cell(
                    format!("€{}", thousands(price)),
                    Some(W[3]),
                    INK,
                    true,
                    true,
                ))
                .child(cell(
                    if setup > 0 {
                        format!("€{}", thousands(setup))
                    } else {
                        "none".into()
                    },
                    Some(W[4]),
                    MUTE,
                    true,
                    true,
                ))
                .child(cell(
                    format!("€{:.2}", price as f64 - cost),
                    Some(W[5]),
                    SAGE,
                    true,
                    true,
                )),
        );
    }

    let slider = div()
        .w(px(180.))
        .h(px(4.))
        .rounded_full()
        .bg(c(LINE2))
        .relative()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(px(18.))
                .rounded_full()
                .bg(c(INK)),
        )
        .child(
            div()
                .absolute()
                .left(px(11.))
                .top(px(-5.))
                .size(px(14.))
                .rounded_full()
                .bg(c(INK)),
        );

    div()
        .bg(c(RAI))
        .rounded(px(14.))
        .border_1()
        .border_color(c(LINE))
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .mb(px(4.))
                .child(h4("Box prices"))
                .child(
                    text("Internal · only admins of Mellifer see this", 12.5, MUTE)
                        .ml_auto(),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(14.))
                .mt(px(8.))
                .mb(px(14.))
                .child(
                    div()
                        .flex()
                        .gap(px(4.))
                        .child(text("Source:", 13.5, INK2))
                        .child(text("Hetzner list prices", 13.5, INK).font_weight(FontWeight::SEMIBOLD))
                        .child(text(format!("· synced {synced}"), 13.5, INK2)),
                )
                .child(
                    button_sm(BtnKind::Default)
                        .id("bx-hz-sync")
                        .cursor_pointer()
                        .child("Sync now")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            let now = jiff::Zoned::now().strftime("%H:%M").to_string();
                            this.pages.boxes.synced = Some(format!("today, {now}"));
                            toast::push(
                                this,
                                "Hetzner prices synced. Nothing changed since the last sync.",
                            );
                            cx.notify();
                        })),
                )
                .child(text("Markup", 13.5, INK2).ml_auto())
                .child(slider)
                .child(
                    mono_text(format!("{MARKUP:.0}%"), 13.5, INK)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(48.)),
                ),
        )
        .child(table)
        .child(
            text(
                "Monthly price = provider monthly price + markup, rounded up to the next euro. A rented box runs 24/7, so there is no utilisation risk: we rent it from Hetzner the day you rent it from us. GPU setup fees are passed through at cost. Mac tiers come from Scaleway. Hetzner list prices exclude VAT. Big Max is an estimate: Hetzner lists the AX162 from €614 with 128 GB, and the price of the 256 GB upgrade is only shown when you configure an order.",
                12.5,
                DIM,
            )
            .mt(px(10.)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Agent, Crew, Goal, GoalStatus, Run, RunKind};
    use mellifer_protocol::{CrewView, GoalView};

    fn run(id: i64, status: RunStatus) -> Run {
        Run {
            id,
            crew_id: 1,
            goal_id: Some(1),
            kind: RunKind::Worker,
            agent: Agent::Claude,
            title: "t".into(),
            prompt: "p".into(),
            status,
            session_id: None,
            worktree: None,
            branch: None,
            cost_usd: 0.1,
            result_text: None,
            denials: serde_json::Value::Null,
            error: None,
            attempt: 1,
            created_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    fn status() -> StatusResult {
        StatusResult {
            version: "0.1.0".into(),
            pid: 1,
            hostname: "mac".into(),
            crews: vec![CrewView {
                crew: Crew {
                    id: 1,
                    name: "stats".into(),
                    repo: "/tmp/stats".into(),
                    test_cmd: None,
                    checkin_minutes: 240,
                    max_parallel: 2,
                    default_budget_usd: 5.,
                    model: None,
                    created_at: 0,
                },
                goals: vec![GoalView {
                    goal: Goal {
                        id: 1,
                        crew_id: 1,
                        text: "g".into(),
                        done_when: None,
                        budget_usd: 5.,
                        spent_usd: 0.3,
                        status: GoalStatus::Running,
                        plan_summary: None,
                        branch: None,
                        pr_url: None,
                        note: None,
                        created_at: 0,
                        updated_at: 0,
                    },
                    runs: vec![
                        run(1, RunStatus::Succeeded),
                        run(2, RunStatus::Running),
                        run(3, RunStatus::Running),
                    ],
                }],
            }],
            running: 2,
            queued: 1,
            needs_you: 0,
            today_usd: 0.3,
            keeping_awake: true,
        }
    }

    #[test]
    fn live_box_is_this_mac() {
        let b = live_box(&status());
        assert_eq!(b.title, "mac · this computer");
        assert_eq!(b.sub, "melliferd 0.1.0 · local socket ·");
        assert!(b.awake);
        assert_eq!(b.running_runs, 2);
        assert_eq!(b.crews, vec![("stats crew".into(), "/tmp/stats".into())]);
    }

    #[test]
    fn prices_add_markup_and_round_up() {
        assert_eq!(month_price(999.), 1299);
        assert_eq!(month_price(16.49), 22);
        assert_eq!(thousands(1321), "1,321");
        assert_eq!(thousands(22), "22");
    }
}
