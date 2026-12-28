//! The boxes page. Reference: docs/screenshots/prototype-boxes.png.
//!
//! Demo: the prototype's fleet (`FLEET`, the "this computer" panel, the
//! attached rented boxes and the internal price table). Live: this Mac and
//! the daemon's boxes (reached over the user's own ssh), with connect, rent,
//! check, forward, terminal and remove/release.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, PathBuilder, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, point, prelude::FluentBuilder,
};
use gpui_component::input::{InputEvent, InputState};
use mellifer_core::ports::is_web;
use mellifer_core::probe::BoxFacts;
use mellifer_core::{BoxCheck, Id, RunStatus, remote};
use mellifer_protocol::{BoxHealth, CrewBoxes, StatusResult, method};
use mellifer_ui::{
    BtnKind, Tone, button, button_sm, c, color::*, hsla, mono_text, pill_tone, px, rd, text, ts,
};
use serde_json::{Value, json};

use super::tasks::waiting;
use super::{Page, kpi, kpis, lab, para, rank, say, text_box, toggle, top};
use crate::context::RightClick;
use crate::live::{Command, box_method};
use crate::model::{self, Fleet, Reply};
use crate::toast;
use crate::view::MainView;

/// The "this computer" border (`.pcp`).
const PCP_BORDER: u32 = 0x2A2A2A;
/// `.att` row background.
const ATT_BG: u32 = 0x070707;
const SLEEP_DOT: u32 = 0x585858;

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
    /// Live: the "Connect your own" form is open.
    pub(crate) connect_open: bool,
    /// Live: why the typed address was refused.
    pub(crate) connect_err: Option<String>,
    /// Live: the connection check on screen.
    pub(super) going: Option<super::connect::Going>,
    /// Live: how many checks were started.
    pub(super) checks: u64,
    /// Live: when the boxes were last asked how busy they are.
    looked: Option<Instant>,
    /// Live: the "Rent a box" panel is open.
    pub(super) rent_open: bool,
    /// Live: chosen location chip.
    rent_loc: Option<String>,
    /// Live: chosen (server type, location).
    rent_pick: Option<(String, String)>,
    /// Live: showing the price confirmation.
    rent_confirm: bool,
    /// Live: the name and key confirmed for renting.
    rent_name: Option<String>,
    rent_key: String,
    rent_err: Option<String>,
    /// Live: the box whose port-forward input is open.
    fwd_open: Option<String>,
    /// Live: the box waiting for remove/release confirmation.
    confirm_rm: Option<String>,
    /// Live: the box whose details are open.
    detail: Option<String>,
    /// Live: the home the user may stop using, before they said so.
    pub(crate) home_ending: Option<String>,
    /// Live: and the one that was asked to end.
    pub(crate) home_asked: Option<String>,
    /// Live: input refused before sending, as (reply tag, why). Kept here
    /// because `Model::replies` is replaced on every status poll.
    refused: Option<(String, String)>,
    /// The page's scroll position, so an opened form is brought into view.
    scroll: ScrollHandle,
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
            connect_open: false,
            connect_err: None,
            going: None,
            checks: 0,
            looked: None,
            rent_open: false,
            rent_loc: None,
            rent_pick: None,
            rent_confirm: false,
            rent_name: None,
            rent_key: DEFAULT_PUBKEY.into(),
            rent_err: None,
            fwd_open: None,
            confirm_rm: None,
            detail: None,
            home_ending: None,
            home_asked: None,
            refused: None,
            scroll: ScrollHandle::new(),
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
    match v.model.live.clone() {
        Some(s) => render_live(v, &s, cx),
        None => page()
            .child(top("Boxes", None, div()))
            .child(waiting(v, cx))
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
    let crews = s
        .crews
        .iter()
        .map(|cv| {
            let repo = mellifer_sys::tilde(&cv.crew.repo);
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
        sub: format!("Mellifer's background service {} ·", s.version),
        awake: s.keeping_awake,
        crews,
        running_runs,
        agents_running: s.running,
        queued: s.queued,
    }
}

/// The text boxes of the live forms (made in `pages::Inputs::new`).
pub struct Inputs {
    /// Connect your own: ssh destination.
    pub dest: Entity<InputState>,
    /// Forward a port: `remote[:local]`.
    pub port: Entity<InputState>,
    /// Rent a box: name.
    pub rent_name: Entity<InputState>,
    /// Rent a box: public key path.
    pub rent_key: Entity<InputState>,
}

impl Inputs {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Inputs {
        let dest = cx.new(|cx| InputState::new(window, cx).placeholder("user@host"));
        let port = cx.new(|cx| InputState::new(window, cx).placeholder("3000 or 3000:8080"));
        let rent_name = cx.new(|cx| InputState::new(window, cx).placeholder("cloud-box"));
        let rent_key = cx.new(|cx| InputState::new(window, cx).default_value(DEFAULT_PUBKEY));
        cx.subscribe_in(&dest, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                super::connect::start_typed(this, cx);
            }
        })
        .detach();
        cx.subscribe_in(&port, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev
                && let Some(b) = this.pages.boxes.fwd_open.clone()
            {
                forward(this, &b, window, cx);
            }
        })
        .detach();
        for s in [&rent_name, &rent_key] {
            cx.subscribe_in(s, window, |this, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    rent_next(this, cx);
                }
            })
            .detach();
        }
        Inputs {
            dest,
            port,
            rent_name,
            rent_key,
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &Entity<InputState>> {
        [&self.dest, &self.port, &self.rent_name, &self.rent_key].into_iter()
    }
}

const DEFAULT_PUBKEY: &str = "~/.ssh/id_ed25519.pub";

/// Tags of the answers in `Model::replies`.
const T_PRICES: &str = "box.prices";
const T_RENT: &str = "box.rent";

pub(crate) fn tag(kind: &str, name: &str) -> String {
    format!("{kind}:{name}")
}

/// One server type at one location, from `box.prices`. Parsed leniently so
/// a daemon that adds or drops a field doesn't break the list.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Offer {
    pub server_type: String,
    pub description: String,
    pub cores: f64,
    pub memory_gb: f64,
    pub disk_gb: f64,
    pub location: String,
    /// What Hetzner charges per month, before VAT.
    pub hetzner_net_eur: f64,
    /// What the user pays per month.
    pub price_eur: f64,
}

/// The offers in a `box.prices` answer (a list, or `{offers: [...]}`).
pub(crate) fn parse_offers(v: &Value) -> Vec<Offer> {
    let list = v
        .as_array()
        .or_else(|| v["offers"].as_array())
        .cloned()
        .unwrap_or_default();
    list.into_iter()
        .filter_map(|o| serde_json::from_value::<Offer>(o).ok())
        .filter(|o| !o.server_type.is_empty())
        .collect()
}

/// Distinct locations, in the order they first appear.
pub(crate) fn locations(offers: &[Offer]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for o in offers {
        if !out.contains(&o.location) {
            out.push(o.location.clone());
        }
    }
    out
}

/// `€4.51`, or `€12` for whole euros.
pub(crate) fn eur(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("€{}", thousands(v.round() as u64))
    } else {
        format!("€{v:.2}")
    }
}

/// `git version 2.43.0` → `2.43.0`; `2.1.353 (Claude Code)` → `2.1.353`.
pub(crate) fn short_version(s: &str) -> String {
    s.split_whitespace()
        .find(|w| w.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(s)
        .trim_end_matches(',')
        .to_string()
}

/// `3000` → (3000, None); `3000:8080` → (3000, Some(8080)).
pub(crate) fn parse_port(s: &str) -> Option<(u16, Option<u16>)> {
    let s = s.trim().trim_start_matches(':');
    match s.split_once(':') {
        Some((r, l)) => {
            let r: u16 = r.trim().parse().ok().filter(|p| *p > 0)?;
            let l: u16 = l.trim().parse().ok().filter(|p| *p > 0)?;
            Some((r, Some(l)))
        }
        None => Some((s.parse().ok().filter(|p: &u16| *p > 0)?, None)),
    }
}

/// `~/x` → `$HOME/x`, so the daemon gets an absolute path.
fn expand_home(p: &str) -> String {
    mellifer_sys::expand_home(p).to_string_lossy().into_owned()
}

/// Send a box command; its answer shows up under `tag`.
pub(crate) fn rpc(v: &mut MainView, tag: &str, method: &str, params: Value) {
    if v.pages.boxes.refused.as_ref().is_some_and(|r| r.0 == tag) {
        v.pages.boxes.refused = None;
    }
    v.model.replies.insert(tag.to_string(), Reply::Pending);
    v.backend.send(Command::Rpc {
        tag: tag.to_string(),
        method: method.to_string(),
        params,
    });
}

pub(super) fn reply<'a>(v: &'a MainView, tag: &str) -> Option<&'a Reply> {
    v.model.replies.get(tag)
}

pub(super) fn forget(v: &mut MainView, tag: &str) {
    v.backend.clear_reply(tag);
    v.model.replies.remove(tag);
}

/// Why the last action under `tag` failed, or was refused before sending.
pub(crate) fn failure(v: &MainView, tag: &str) -> Option<String> {
    if let Some((t, e)) = &v.pages.boxes.refused
        && t == tag
    {
        return Some(e.clone());
    }
    match reply(v, tag) {
        Some(Reply::Err(e)) => Some(e.clone()),
        _ => None,
    }
}

pub(crate) fn pending(v: &MainView, tag: &str) -> bool {
    matches!(reply(v, tag), Some(Reply::Pending))
}

pub(super) fn input_value(s: &Entity<InputState>, cx: &App) -> String {
    s.read(cx).value().trim().to_string()
}

/// Open the "Connect your own" form at the top of the page. The cursor is in
/// the address box, for a machine that isn't in the list.
pub(crate) fn open_connect(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    super::connect::ask_hosts(v);
    let st = &mut v.pages.boxes;
    st.going = None;
    st.connect_err = None;
    st.connect_open = true;
    st.rent_open = false;
    st.scroll.set_offset(point(px(0.), px(0.)));
    v.inputs.bx.dest.update(cx, |s, cx| {
        s.set_value("", window, cx);
        s.focus(window, cx);
    });
    cx.notify();
}

/// Close the connect and rent forms and give the window its shortcuts back.
pub(super) fn close_forms(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let st = &mut v.pages.boxes;
    st.connect_open = false;
    st.rent_open = false;
    // A check that still runs adds the box when it is done.
    st.going.take_if(|g| !g.in_card);
    v.close_overlay(window, cx);
}

/// Open the "Rent a box" panel at the top of the page and load prices.
fn open_rent(v: &mut MainView, cx: &mut Context<MainView>) {
    let st = &mut v.pages.boxes;
    st.rent_open = true;
    st.connect_open = false;
    st.rent_confirm = false;
    st.rent_err = None;
    st.scroll.set_offset(point(px(0.), px(0.)));
    if !matches!(reply(v, T_PRICES), Some(Reply::Ok(_) | Reply::Pending)) {
        rpc(v, T_PRICES, box_method::PRICES, json!({}));
    }
    cx.notify();
}

/// "Continue" in the rent panel: check the choices, then ask to confirm.
fn rent_next(v: &mut MainView, cx: &mut Context<MainView>) {
    let name = input_value(&v.inputs.bx.rent_name, cx);
    let key = input_value(&v.inputs.bx.rent_key, cx);
    // An old failure belongs to the last try.
    if matches!(reply(v, T_RENT), Some(Reply::Err(_))) {
        forget(v, T_RENT);
    }
    let st = &mut v.pages.boxes;
    st.rent_err = None;
    if st.rent_pick.is_none() {
        st.rent_err = Some("Pick a server type first.".into());
    } else if let Err(e) = remote::validate_box_name(&name) {
        st.rent_err = Some(e.to_string());
    } else if key.is_empty() {
        st.rent_err = Some("Give the public key the box should accept.".into());
    } else {
        st.rent_name = Some(name);
        st.rent_key = key;
        st.rent_confirm = true;
    }
    cx.notify();
}

/// Show crew `name`'s chat.
pub(super) fn open_crew(v: &mut MainView, name: &str, cx: &mut Context<MainView>) {
    v.go(Page::Session, cx);
    v.select(format!("crew:{name}"), cx);
}

// Where a crew's workers run, as `crew.update` takes it.

/// Whether the crew's workers may run on this computer.
fn runs_here(cb: &CrewBoxes) -> bool {
    cb.run_mode != remote::RunMode::Box || cb.boxes.is_empty()
}

/// Whether the crew places workers on box `name`.
fn uses_box(cb: &CrewBoxes, name: &str) -> bool {
    cb.run_mode != remote::RunMode::Local && cb.boxes.iter().any(|b| b == name)
}

/// The crew's switch in "Crews that run here". Turning it off needs a box to
/// send the work to: the crew's own, else every one in `healthy`.
fn flip_here(cb: &CrewBoxes, healthy: &[String]) -> Option<CrewBoxes> {
    let (run_mode, boxes) = if !runs_here(cb) {
        (remote::RunMode::Overflow, cb.boxes.clone())
    } else if !cb.boxes.is_empty() {
        (remote::RunMode::Box, cb.boxes.clone())
    } else if !healthy.is_empty() {
        (remote::RunMode::Box, healthy.to_vec())
    } else {
        return None;
    };
    Some(CrewBoxes { boxes, run_mode })
}

/// Let the crew use box `name`, or stop it. Without boxes it runs here only.
fn flip_box(cb: &CrewBoxes, name: &str) -> CrewBoxes {
    if uses_box(cb, name) {
        let boxes: Vec<String> = cb.boxes.iter().filter(|b| *b != name).cloned().collect();
        let run_mode = if boxes.is_empty() {
            remote::RunMode::Local
        } else {
            cb.run_mode
        };
        return CrewBoxes { boxes, run_mode };
    }
    // A crew that is local only starts with just this box.
    let (mut boxes, run_mode) = match cb.run_mode {
        remote::RunMode::Local => (Vec::new(), remote::RunMode::Overflow),
        m => (cb.boxes.clone(), m),
    };
    boxes.push(name.to_string());
    CrewBoxes { boxes, run_mode }
}

/// "First this PC, then gpu-box".
fn placement(cb: &CrewBoxes) -> String {
    let here = mellifer_sys::THIS_MACHINE;
    match cb.run_mode {
        _ if cb.boxes.is_empty() => format!("Only on {here}"),
        remote::RunMode::Local => format!("Only on {here}"),
        remote::RunMode::Overflow => format!("First {here}, then {}", cb.boxes.join(", ")),
        remote::RunMode::Box => format!("Only on {}", cb.boxes.join(", ")),
    }
}

fn place_crew(v: &mut MainView, crew: &str, to: &CrewBoxes) {
    rpc(
        v,
        &tag("crew", crew),
        method::CREW_UPDATE,
        json!({"name": crew, "boxes": to.boxes, "run_mode": to.run_mode}),
    );
}

/// "just now", "5 min ago", "3 h ago", "2 days ago".
pub(crate) fn ago(at: i64, now: i64) -> String {
    match (now - at).max(0) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s if s < 172_800 => "1 day ago".into(),
        s => format!("{} days ago", s / 86_400),
    }
}

fn forward(v: &mut MainView, name: &str, window: &mut Window, cx: &mut Context<MainView>) {
    let raw = input_value(&v.inputs.bx.port, cx);
    let t = tag("forward", name);
    match parse_port(&raw) {
        Some((remote, local)) => {
            rpc(
                v,
                &t,
                method::BOX_FORWARD,
                json!({"name": name, "remote_port": remote, "local_port": local}),
            );
            v.inputs
                .bx
                .port
                .update(cx, |s, cx| s.set_value("", window, cx));
            v.pages.boxes.fwd_open = None;
        }
        None => {
            v.pages.boxes.refused =
                Some((t, format!("{raw:?} is not a port: use 3000 or 3000:8080")));
        }
    }
    cx.notify();
}

fn render_live(v: &MainView, s: &StatusResult, cx: &mut Context<MainView>) -> AnyElement {
    if let Some(home) = crate::home::here() {
        return page()
            .child(top("Boxes", None, div()))
            .child(rank("boxes-rank").child(para(crate::home::no_boxes(home), MUTE)))
            .into_any_element();
    }
    let st = &v.pages.boxes;
    let here = mellifer_sys::THIS_MACHINE;
    let b = live_box(s);
    let fleet = v.model.fleet.clone().unwrap_or_default();
    let n_rented = fleet.boxes.iter().filter(|b| b.rented()).count();
    let n_own = fleet.boxes.len() - n_rented;
    let on_mac = s
        .crews
        .iter()
        .flat_map(|cv| cv.goals.iter())
        .flat_map(|g| g.runs.iter())
        .filter(|r| r.status == RunStatus::Running && !fleet.run_boxes.contains_key(&r.id))
        .count();
    let on_boxes = b.running_runs - on_mac.min(b.running_runs);

    // An open form has the white button.
    let form_open = st.connect_open || st.rent_open || st.fwd_open.is_some();
    let right = div()
        .flex()
        .gap(px(8.))
        .child(
            button_sm(if form_open {
                BtnKind::Default
            } else {
                BtnKind::Primary
            })
            .id("bx-connect")
            .cursor_pointer()
            .when(st.connect_open, |d| d.border_color(c(BORDER_HOLD)))
            .child("Connect your own")
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                if this.pages.boxes.connect_open {
                    close_forms(this, window, cx);
                } else {
                    open_connect(this, window, cx);
                }
            })),
        )
        .child(
            button_sm(BtnKind::Default)
                .id("bx-rent")
                .when(st.rent_open, |d| d.border_color(c(BORDER_HOLD)))
                .cursor_pointer()
                .child("Rent a box")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    if this.pages.boxes.rent_open {
                        close_forms(this, window, cx);
                    } else {
                        open_rent(this, cx);
                    }
                })),
        );

    let mut crews = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(lab("Crews that run here"));
    let healthy: Vec<String> = fleet
        .boxes
        .iter()
        .filter(|b| b.view.health == BoxHealth::Ok && !b.installing())
        .map(|b| b.view.name.clone())
        .collect();
    for (ix, ((title, repo), cv)) in b.crews.iter().zip(&s.crews).enumerate() {
        let crew = cv.crew.name.clone();
        let cb = fleet
            .crew_boxes
            .get(&cv.crew.id)
            .cloned()
            .unwrap_or_default();
        let t = tag("crew", &crew);
        let busy = pending(v, &t);
        let next = flip_here(&cb, &healthy);
        let crew2 = crew.clone();
        // With no other box to run on there is nothing to switch.
        let ctl = if fleet.boxes.is_empty() && runs_here(&cb) {
            pill_tone("runs here", Tone::Mute).into_any_element()
        } else {
            div()
                .id(("bx-here", ix))
                .cursor_pointer()
                .when(busy, |d| d.opacity(0.5))
                .child(toggle(runs_here(&cb)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let t = tag("crew", &crew2);
                    if pending(this, &t) {
                        return;
                    }
                    match &next {
                        Some(to) => place_crew(this, &crew2, to),
                        None => {
                            this.pages.boxes.refused = Some((
                                t,
                                "No healthy box to run on instead. Check or connect one first."
                                    .into(),
                            ));
                        }
                    }
                    cx.notify();
                }))
                .into_any_element()
        };
        crews = crews
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(11.))
                    .border_b_1()
                    .border_color(c(LINE))
                    .child(
                        div()
                            .id(("bx-crew", ix))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .cursor_pointer()
                            .hover(|d| d.opacity(0.8))
                            .child(text(title.clone(), 14., INK))
                            .child(text(format!("{} · {repo}", placement(&cb)), 12.5, MUTE))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                open_crew(this, &crew, cx);
                            })),
                    )
                    .child(ctl),
            )
            .when_some(failure(v, &t), |d, e| d.child(err_text(e).mt(px(6.))));
    }

    // The daemon always does this and has no setting for it, so it is shown
    // as a fact rather than as a choice.
    let sleeps = div()
        .w(px(400.))
        .flex_none()
        .flex()
        .flex_col()
        .child(lab(format!("When {here} sleeps")))
        .child(prm(
            "Kept awake while a crew has work",
            "Only when plugged in. Closing the lid can still put it to sleep.",
            if b.awake {
                pill_tone("on now", Tone::Sage)
            } else {
                pill_tone("off now", Tone::Mute)
            },
        ));

    let panel = div()
        .flex_none()
        .bg(c(RAI))
        .rounded(rd(14.))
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
                                text("awake", 13., GOOD)
                            } else {
                                text("this PC may sleep", 13., DIM)
                            }),
                    ),
                ),
        )
        // Without crews this computer has nothing to place or stay awake for.
        .when(!b.crews.is_empty(), |d| {
            d.child(div().flex().gap(px(22.)).child(crews).child(sleeps))
        });

    let mut body = rank("boxes-rank").track_scroll(&st.scroll);
    if st.connect_open {
        body = body.child(super::connect::connect_panel(v, cx));
    }
    if st.rent_open {
        body = body.child(rent_panel(v, cx));
    }
    body = body.child(panel);
    if fleet.boxes.is_empty() {
        // Both buttons are in the header.
        body = body.child(para("Add a machine you can ssh into, or rent one.", MUTE));
        return page()
            .child(top("Boxes", None, right))
            .child(body)
            .into_any_element();
    }
    body = body.children(kpis(vec![
        kpi(
            "Running now",
            b.running_runs.to_string(),
            Some(format!("{on_mac} on {here} · {on_boxes} on boxes").into()),
        ),
        kpi(
            "Agents running",
            b.agents_running.to_string(),
            Some(format!("{} queued", b.queued).into()),
        ),
        kpi(
            "Rented boxes",
            n_rented.to_string(),
            Some("on your Hetzner account".into()),
        ),
        kpi(
            "Your own boxes",
            (n_own + 1).to_string(),
            Some(if n_own == 0 {
                here.into()
            } else {
                format!("{here} + {n_own} over ssh").into()
            }),
        ),
    ]));
    body = body.children(crate::home::panel(v, &fleet, cx));
    body = body.child(live_table(v, s, &fleet, cx));
    body = body.child(text(
        format!("Mellifer reaches your boxes with your own ssh. What a box serves opens on {here} only, never to your network. You sign in to Claude and Codex on a box yourself; Mellifer never sees those sign-ins."),
        13.5,
        MUTE,
    ));

    let n = fleet.boxes.len();
    let sub = format!("{} boxes · {here} + {n} over ssh", n + 1);
    page()
        .child(top("Boxes", Some(sub.into()), right))
        .child(body)
        .into_any_element()
}

/// `box.prices` failed because there is no Hetzner API token.
fn needs_token(e: &str) -> bool {
    e.contains("HCLOUD_TOKEN")
}

/// The panel card used by the live forms.
pub(super) fn form_card() -> Div {
    div()
        .flex_none()
        .bg(c(RAI))
        .rounded(rd(14.))
        .border_1()
        // Brighter than the cards around it: this is what you just opened.
        .border_color(c(BORDER_HOLD))
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .gap(px(10.))
}

/// "Close" at the right of an open form's title.
pub(super) fn close_button(id: &'static str, cx: &mut Context<MainView>) -> gpui::Stateful<Div> {
    button_sm(BtnKind::Ghost)
        .id(id)
        .cursor_pointer()
        .hover(|d| d.bg(mellifer_ui::hover()))
        .child("Close")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| close_forms(this, window, cx)))
}

/// Escape closes the form it was typed in.
pub(super) fn on_escape(d: Div, cx: &mut Context<MainView>) -> Div {
    d.on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
        if ev.keystroke.key == "escape" {
            close_forms(this, window, cx);
            cx.stop_propagation();
        }
    }))
}

pub(crate) fn err_text(e: impl Into<SharedString>) -> Div {
    text(e, 13., RED).line_height(ts(19.))
}

/// "Rent a box": prices → pick → confirm the exact monthly price → `box.rent`.
fn rent_panel(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.boxes;
    let mut card = on_escape(form_card(), cx).child(
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(h4("Rent a box on your Hetzner account"))
            .child(
                text(
                    "Billed by Hetzner to you. You can release it here any time.",
                    12.5,
                    MUTE,
                )
                .ml_auto(),
            )
            .child(close_button("bx-rent-x", cx)),
    );

    // After renting: follow the new box in the status.
    if let Some(r) = reply(v, T_RENT) {
        let name = st.rent_name.clone().unwrap_or_default();
        match r {
            Reply::Pending => {
                return card.child(text(format!("Renting {name} from Hetzner…"), 13.5, INK2));
            }
            Reply::Err(e) => {
                card = card.child(err_text(e.clone()));
            }
            Reply::Ok(_) => {
                let fleet = v.model.fleet.clone().unwrap_or_default();
                let found = fleet.find(&name);
                // It can take a terminal once it has an address.
                let dest = found
                    .filter(|b| !b.installing() && !b.view.destination.is_empty())
                    .map(|b| b.view.destination.clone());
                let state = found
                    .map(|b| match b.provision.as_deref() {
                        Some("renting") => "renting the server…".to_string(),
                        Some("installing") => {
                            "installing git, claude and codex (a few minutes)…".to_string()
                        }
                        Some("failed") => "setup failed; see the box's check below".to_string(),
                        Some("ready") | None => match b.view.health {
                            BoxHealth::Ok => "ready".to_string(),
                            _ => b.meta(),
                        },
                        Some(o) => o.to_string(),
                    })
                    .unwrap_or_else(|| "waiting for Mellifer's background service…".into());
                return card
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(mono_text(name.clone(), 14., INK).font_weight(FontWeight::SEMIBOLD))
                            .child(text(state, 13.5, INK2)),
                    )
                    .child(text(
                        "When it's ready, sign in once on the box: open its Terminal and run claude.",
                        12.5,
                        DIM,
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .when_some(dest, |d, dest| {
                                d.child(
                                    button_sm(BtnKind::Primary)
                                        .id("bx-rent-term")
                                        .cursor_pointer()
                                        .child("Open a terminal")
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                crate::tabs::open_box_terminal(
                                                    this, &name, &dest, cx,
                                                );
                                            },
                                        )),
                                )
                            })
                            .child(
                            button_sm(BtnKind::Default)
                                .id("bx-rent-done")
                                .cursor_pointer()
                                .child("Done")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    forget(this, T_RENT);
                                    let st = &mut this.pages.boxes;
                                    st.rent_open = false;
                                    st.rent_confirm = false;
                                    st.rent_pick = None;
                                    cx.notify();
                                })),
                        ),
                    );
            }
        }
    }

    let offers = match reply(v, T_PRICES) {
        None | Some(Reply::Pending) => {
            return card.child(text("Loading prices from Hetzner…", 13.5, MUTE));
        }
        Some(Reply::Err(e)) => {
            let no_token = needs_token(e);
            let why = if no_token {
                text(
                    "Renting needs an API token from your own Hetzner project. In the Hetzner console open Security › API tokens and create one with Read & Write. Save it as a file named hcloud-token (no .txt) in the Mellifer folder, then try again.",
                    13.5,
                    INK2,
                )
                .line_height(ts(20.))
            } else {
                err_text(e.clone())
            };
            return card.child(why).child(
                div()
                    .flex()
                    .gap(px(8.))
                    .when(no_token, |d| {
                        d.child(
                            button_sm(BtnKind::Default)
                                .id("bx-hz-console")
                                .cursor_pointer()
                                .child("Open Hetzner console")
                                .on_click(|_: &ClickEvent, _, cx| {
                                    cx.open_url("https://console.hetzner.cloud/")
                                }),
                        )
                        .child(
                            button_sm(BtnKind::Default)
                                .id("bx-hz-folder")
                                .cursor_pointer()
                                .child("Open the Mellifer folder")
                                .on_click(|_: &ClickEvent, _, cx| {
                                    cx.open_with_system(&mellifer_protocol::home_dir())
                                }),
                        )
                    })
                    .child(
                        button_sm(BtnKind::Default)
                            .id("bx-prices-retry")
                            .cursor_pointer()
                            .child("Try again")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                rpc(this, T_PRICES, box_method::PRICES, json!({}));
                                cx.notify();
                            })),
                    ),
            );
        }
        Some(Reply::Ok(val)) => parse_offers(val),
    };
    if offers.is_empty() {
        return card.child(text("Hetzner returned no server types.", 13.5, MUTE));
    }
    let locs = locations(&offers);
    let loc = st
        .rent_loc
        .clone()
        .filter(|l| locs.contains(l))
        .unwrap_or_else(|| locs[0].clone());
    let picked = st
        .rent_pick
        .as_ref()
        .and_then(|(t, l)| {
            offers
                .iter()
                .find(|o| &o.server_type == t && &o.location == l)
        })
        .cloned();

    if st.rent_confirm
        && let Some(o) = &picked
    {
        let name = st.rent_name.clone().unwrap_or_default();
        let price = o.price_eur;
        return card
            .child(
                text(
                    format!(
                        "Rent {} in {} as {name} for {} a month with VAT?",
                        o.server_type,
                        o.location,
                        eur(price)
                    ),
                    15.,
                    INK,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(text(
                format!(
                    "Hetzner bills your own account ({} before VAT), by the hour until you release the box. {}",
                    eur(o.hetzner_net_eur),
                    o.description
                ),
                13.,
                MUTE,
            ))
            .when_some(st.rent_err.clone(), |d, e| d.child(err_text(e)))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button(BtnKind::Primary)
                            .id("bx-rent-go")
                            .cursor_pointer()
                            .child(format!("Rent for {} a month", eur(price)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let st = &this.pages.boxes;
                                let Some((t, l)) = st.rent_pick.clone() else {
                                    return;
                                };
                                let name = st.rent_name.clone().unwrap_or_default();
                                let key = expand_home(&st.rent_key);
                                rpc(
                                    this,
                                    T_RENT,
                                    box_method::RENT,
                                    json!({
                                        "name": name,
                                        "server_type": t,
                                        "location": l,
                                        "pubkey_path": key,
                                        "confirm_price_eur": price,
                                    }),
                                );
                                cx.notify();
                            })),
                    )
                    .child(
                        button(BtnKind::Ghost)
                            .id("bx-rent-back")
                            .cursor_pointer()
                            .child("Back")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.pages.boxes.rent_confirm = false;
                                cx.notify();
                            })),
                    ),
            );
    }

    // Location chips.
    let mut chips = div()
        .flex()
        .flex_wrap()
        .gap(px(6.))
        .items_center()
        .child(lab("Location").mr(px(6.)));
    for (ix, l) in locs.iter().enumerate() {
        let on = *l == loc;
        let l2 = l.clone();
        chips = chips.child(
            div()
                .id(("bx-loc", ix))
                .h(px(28.))
                .px(px(10.))
                .rounded(rd(7.))
                .border_1()
                .border_color(c(if on { BORDER_STRONG } else { LINE2 }))
                .when(on, |d| d.bg(mellifer_ui::selected()))
                .flex()
                .items_center()
                .cursor_pointer()
                .child(mono_text(l.clone(), 12.5, if on { INK } else { MUTE }))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pages.boxes.rent_loc = Some(l2.clone());
                    cx.notify();
                })),
        );
    }
    card = card.child(chips);

    // Server types at that location.
    let mut list = div().flex().flex_col();
    for (ix, o) in offers.iter().filter(|o| o.location == loc).enumerate() {
        let on = picked
            .as_ref()
            .is_some_and(|p| p.server_type == o.server_type && p.location == o.location);
        let pick = (o.server_type.clone(), o.location.clone());
        list = list.child(
            div()
                .id(("bx-offer", ix))
                .flex()
                .items_center()
                .gap(px(14.))
                .px(px(10.))
                .py(px(9.))
                .rounded(rd(8.))
                .cursor_pointer()
                .when(on, |d| d.bg(mellifer_ui::selected()))
                .when(!on, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                .child(radio(on))
                .child(
                    mono_text(o.server_type.clone(), 13.5, INK)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(80.))
                        .flex_none(),
                )
                .child(
                    text(
                        format!(
                            "{} vCPU · {} GB · {} GB disk",
                            o.cores, o.memory_gb, o.disk_gb
                        ),
                        13.,
                        INK2,
                    )
                    .w(px(220.))
                    .flex_none(),
                )
                .child(
                    text(o.description.clone(), 12.5, MUTE)
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis(),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_end()
                        .child(mono_text(
                            format!("{} / month incl. VAT", eur(o.price_eur)),
                            13.5,
                            INK,
                        ))
                        .child(mono_text(
                            format!("Hetzner {} net", eur(o.hetzner_net_eur)),
                            11.5,
                            DIM,
                        )),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pages.boxes.rent_pick = Some(pick.clone());
                    cx.notify();
                })),
        );
    }
    card = card.child(list);

    card.child(
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(lab("Name"))
            .child(text_box(v, &v.inputs.bx.rent_name).w(px(180.)).flex_none())
            .child(lab("Public key"))
            .child(text_box(v, &v.inputs.bx.rent_key).flex_1().min_w_0())
            .child(
                button(BtnKind::Primary)
                    .id("bx-rent-next")
                    .cursor_pointer()
                    .child("Continue")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| rent_next(this, cx))),
            ),
    )
    .when_some(st.rent_err.clone(), |d, e| d.child(err_text(e)))
}

/// Width of a card's ports.
const PORTS_W: f32 = 230.;

/// How often the boxes are asked how busy they are while the page is shown.
const LOOK: Duration = Duration::from_secs(10);

/// When the page wants to ask again; `None` with nothing to ask.
pub(super) fn frame_interval(v: &MainView) -> Option<Duration> {
    let any = v.model.fleet.as_ref().is_some_and(|f| !f.boxes.is_empty());
    let since = v.pages.boxes.looked.map_or(LOOK, |t| t.elapsed());
    any.then(|| LOOK.saturating_sub(since).max(Duration::from_millis(50)))
}

/// Ask every box how busy it is, unless it is still answering.
pub(super) fn look(v: &mut MainView) {
    let st = &mut v.pages.boxes;
    if st.looked.is_some_and(|t| t.elapsed() < LOOK) {
        return;
    }
    st.looked = Some(Instant::now());
    let fleet = v.model.fleet.clone().unwrap_or_default();
    for fb in &fleet.boxes {
        let name = &fb.view.name;
        let checking = v.pages.boxes.going.as_ref();
        let busy = checking.is_some_and(|g| g.is(name) && g.running());
        let t = tag("facts", name);
        if !fb.view.destination.is_empty() && !fb.installing() && !busy && !pending(v, &t) {
            rpc(v, &t, method::BOX_FACTS, json!({"name": name}));
        }
    }
}

/// What a box's state is called, and its color.
fn state_of(fb: &model::FleetBox) -> (&'static str, u32) {
    match fb.provision.as_deref() {
        Some("renting") => return ("Renting", INK2),
        Some("installing") => return ("Setting up", INK2),
        Some("failed") => return ("Setup failed", RED),
        _ => {}
    }
    match &fb.view.check {
        None => ("Not checked yet", DIM),
        Some(ch) if !ch.reachable => ("Can't connect", RED),
        Some(ch) if ch.ready() => ("Ready", GOOD),
        Some(_) => ("Needs setup", INK),
    }
}

/// `503 GB`, `1.2 GB`.
fn gb(kb: u64) -> String {
    let n = kb as f64 / (1024. * 1024.);
    if n < 9.95 {
        format!("{n:.1} GB")
    } else {
        format!("{n:.0} GB")
    }
}

/// What a box is, for its card: label, value, and whether it is a worry.
/// What the box didn't say is left out.
fn facts(f: &BoxFacts) -> Vec<(&'static str, String, bool)> {
    let mut out = Vec::new();
    let system: Vec<&str> = [&f.system, &f.arch]
        .into_iter()
        .filter_map(|x| x.as_deref())
        .collect();
    if !system.is_empty() {
        out.push(("System", system.join(" · "), false));
    }
    if let Some(n) = f.cores {
        let mut s = format!("{n} core{}", if n == 1 { "" } else { "s" });
        if let Some(l) = f.load {
            s.push_str(&format!(" · {:.0}% busy", l / n as f32 * 100.));
        }
        out.push(("Processor", s, false));
    }
    if let Some(all) = f.memory_kb {
        let s = match f.memory_free_kb {
            Some(free) => format!("{} free of {}", gb(free), gb(all)),
            None => gb(all),
        };
        out.push(("Memory", s, false));
    }
    if let Some(free) = f.disk_free_kb {
        let s = match f.disk_kb {
            Some(all) => format!("{} free of {}", gb(free), gb(all)),
            None => format!("{} free", gb(free)),
        };
        out.push(("Disk", s, free < 2 * 1024 * 1024));
    }
    out
}

/// `Claude 2.1.0 · No Codex`.
fn tools(ch: &BoxCheck) -> String {
    let claude = ch.claude_found.as_ref().or(ch.claude.as_ref());
    [("Claude", claude), ("Codex", ch.codex.as_ref())]
        .map(|(n, x)| match x {
            Some(x) => format!("{n} {}", short_version(x)),
            None => format!("No {n}"),
        })
        .join(" · ")
}

fn live_table(v: &MainView, s: &StatusResult, fleet: &Fleet, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.boxes;
    let mut t = div().flex_none().flex().flex_col().gap(px(8.));
    for (ix, fb) in fleet.boxes.iter().enumerate() {
        let b = &fb.view;
        let name = b.name.clone();
        // Being created, or failed before it got an address: no ssh yet.
        let no_ssh = b.destination.is_empty();
        let mut fwd = div().flex().flex_col().gap(px(3.));
        for (fi, f) in b.forwards.iter().enumerate() {
            let n2 = name.clone();
            let local = f.local_port;
            let (f1, f2) = (f.clone(), f.clone());
            let what = match (&f.project, &f.command) {
                (None, None) => format!("port {}", f.remote_port),
                (None, Some(c)) => c.clone(),
                _ => f.label(),
            };
            let line = |t: String, color: u32, mono: bool| {
                if mono {
                    mono_text(t, 12.5, color)
                } else {
                    text(t, 12.5, color)
                }
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
            };
            fwd = fwd.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id(SharedString::from(format!("bx-open-{ix}-{fi}")))
                            .flex_1()
                            .min_w_0()
                            .px(px(5.))
                            .rounded(rd(5.))
                            .menu(cx, move |_| crate::inspect::port_menu(&f1))
                            .child(line(what, INK2, false))
                            .child(line(f.short_address(), MUTE, true))
                            .when(is_web(f.remote_port, f.command.as_deref()), |d| {
                                d.cursor_pointer()
                                    .hover(|d| d.bg(mellifer_ui::hover()))
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        crate::inspect::open_port(&f2, cx);
                                    })
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("bx-unfwd-{ix}-{fi}")))
                            .px(px(5.))
                            .rounded(rd(5.))
                            .hover(|d| d.bg(mellifer_ui::hover()))
                            .cursor_pointer()
                            .child(mono_text("×", 13., MUTE))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                rpc(
                                    this,
                                    &tag("forward", &n2),
                                    method::BOX_UNFORWARD,
                                    json!({"name": n2, "local_port": local}),
                                );
                                cx.notify();
                            })),
                    ),
            );
        }

        let open = st.detail.as_deref() == Some(name.as_str());
        let n_open = name.clone();
        let flip = std::rc::Rc::new(cx.listener(
            move |this: &mut MainView, _: &ClickEvent, _, cx| {
                let d = &mut this.pages.boxes.detail;
                *d = if d.as_deref() == Some(n_open.as_str()) {
                    None
                } else {
                    Some(n_open.clone())
                };
                cx.notify();
            },
        ));
        let flip2 = flip.clone();
        let (label, tone) = state_of(fb);
        let up = b.check.as_ref().is_some_and(|ch| ch.reachable);
        let address = if no_ssh {
            "no address yet".to_string()
        } else {
            b.destination.clone()
        };
        let title = div()
            .h(px(28.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(mellifer_ui::icon("server", 14., MUTE))
            .child(text(name.clone(), 13., INK).font_weight(FontWeight::MEDIUM))
            .when(address != name, |d| d.child(mono_text(address, 13., DIM)))
            .child(text(label, 13., tone))
            .when_some(b.latency_ms.filter(|_| up), |d, ms| {
                d.child(text(format!("{ms} ms"), 13., DIM).font_features(super::tnum()))
            })
            .when(fb.rented(), |d| d.child(text("Rented", 13., DIM)));
        let mut cells = Vec::new();
        if let Some(ch) = b.check.as_ref().filter(|ch| ch.reachable) {
            cells = ch.facts.as_ref().map(facts).unwrap_or_default();
            cells.push(("Tools", tools(ch), false));
            let running = match b.running {
                0 => "Nothing".to_string(),
                1 => "1 agent".to_string(),
                n => format!("{n} agents"),
            };
            cells.push(("Running", running, false));
        }
        let cells =
            cells.into_iter().map(|(k, val, bad)| {
                div().flex().flex_col().child(text(k, 12., DIM)).child(
                    text(val, 13., if bad { RED } else { INK2 }).font_features(super::tnum()),
                )
            });
        // Everything but the forwards (which have their own clicks) opens
        // the box's details.
        let summary = div()
            .id(("bx-row", ix))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .cursor_pointer()
            .on_click(move |ev, window, cx| flip(ev, window, cx))
            .child(title)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(24.))
                    .gap_y(px(8.))
                    .children(cells),
            );
        let top_line = div()
            .flex()
            .items_start()
            .gap(px(20.))
            .child(summary)
            .when(!b.forwards.is_empty(), |d| {
                d.child(fwd.w(px(PORTS_W)).flex_none())
            })
            .child(
                div()
                    .id(("bx-more", ix))
                    .ml_auto()
                    .size(px(28.))
                    .flex_none()
                    .rounded(rd(7.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|d| d.bg(mellifer_ui::hover()))
                    .child(mellifer_ui::icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        14.,
                        MUTE,
                    ))
                    .on_click(move |ev, window, cx| flip2(ev, window, cx)),
            );

        // Actions.
        let going = st.going.as_ref().filter(|g| g.in_card && g.is(&name));
        let checking = going.is_some_and(|g| g.running());
        let n_check = name.clone();
        let n_fwd = name.clone();
        let n_term = name.clone();
        let n_auto = name.clone();
        let auto_ports = b.auto_ports;
        let d_term = b.destination.clone();
        let d_check = b.destination.clone();
        let n_rm = name.clone();
        let switching = pending(v, &tag("auto", &name));
        let removing = pending(v, &tag("remove", &name));
        let release = fb.hetzner_id.is_some() || (fb.rented() && no_ssh);
        let rm_label = match (release, fb.hetzner_id.is_some()) {
            (true, true) => "Release",
            (true, false) => "Dismiss",
            _ => "Remove",
        };
        let ssh_actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                button_sm(BtnKind::Default)
                    .id(SharedString::from(format!("bx-check-{ix}")))
                    .cursor_pointer()
                    .when(checking, |d| d.opacity(0.6))
                    .child(if checking { "Checking…" } else { "Check" })
                    .when(!checking, |d| {
                        d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            super::connect::start(this, Some(&n_check), &d_check, cx);
                        }))
                    }),
            )
            .child(
                button_sm(BtnKind::Default)
                    .id(SharedString::from(format!("bx-fwd-{ix}")))
                    .cursor_pointer()
                    .child("Forward a port")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.pages.boxes.refused = None;
                        this.inputs
                            .bx
                            .port
                            .update(cx, |s, cx| s.set_value("", window, cx));
                        let st = &mut this.pages.boxes;
                        st.fwd_open = if st.fwd_open.as_deref() == Some(n_fwd.as_str()) {
                            None
                        } else {
                            Some(n_fwd.clone())
                        };
                        if st.fwd_open.is_some() {
                            this.inputs.bx.port.update(cx, |s, cx| s.focus(window, cx));
                        }
                        cx.notify();
                    })),
            )
            .child(
                button_sm(BtnKind::Default)
                    .id(SharedString::from(format!("bx-auto-{ix}")))
                    .cursor_pointer()
                    .when(switching, |d| d.opacity(0.6))
                    .child(if auto_ports {
                        "Auto ports: on"
                    } else {
                        "Auto ports: off"
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let t = tag("auto", &n_auto);
                        if pending(this, &t) {
                            return;
                        }
                        rpc(
                            this,
                            &t,
                            method::BOX_AUTO_PORTS,
                            json!({"name": n_auto, "on": !auto_ports}),
                        );
                        cx.notify();
                    })),
            )
            .child(
                button_sm(BtnKind::Default)
                    .id(SharedString::from(format!("bx-term-{ix}")))
                    .cursor_pointer()
                    .child("Terminal")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        crate::tabs::open_box_terminal(this, &n_term, &d_term, cx);
                    })),
            );
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .when(!no_ssh, |d| d.child(ssh_actions))
            // Hetzner is still creating it: nothing to release yet.
            .when(!(no_ssh && fb.installing()), |d| {
                d.child(
                    button_sm(BtnKind::Ghost)
                        .id(SharedString::from(format!("bx-rm-{ix}")))
                        .child(match (removing, rm_label) {
                            (true, "Release") => "Releasing…",
                            (true, _) => "Removing…",
                            (false, l) => l,
                        })
                        .when(!removing, |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(mellifer_ui::hover()))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.pages.boxes.confirm_rm = Some(n_rm.clone());
                                    cx.notify();
                                }))
                        }),
                )
            });
        if st.fwd_open.as_deref() == Some(name.as_str()) {
            let n_go = name.clone();
            actions = actions
                .child(div().w(px(10.)))
                .child(text_box(v, &v.inputs.bx.port).w(px(170.)).h(px(30.)))
                .child(
                    button_sm(BtnKind::Primary)
                        .id(SharedString::from(format!("bx-fwd-go-{ix}")))
                        .cursor_pointer()
                        .child("Forward")
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            forward(this, &n_go, window, cx);
                        })),
                )
                .child(text("remote port[:local port], on localhost", 12.5, DIM));
        }

        let mut row = div()
            .flex_none()
            .py(px(14.))
            .px(px(16.))
            .border_1()
            .border_color(c(LINE))
            .rounded(rd(13.))
            .bg(c(RAI))
            .flex()
            .flex_col()
            .gap(px(10.))
            .hover(|d| d.border_color(c(LINE2)))
            .child(top_line);
        // What is wrong and its fix, or the check that is looking.
        if let Some(g) = going {
            row = row.child(super::connect::progress(v, g, cx));
        } else if let Some(ch) = b.check.as_ref().filter(|_| !fb.installing()) {
            let dest = &b.destination;
            if let Some(why) = &ch.trouble {
                row = row.child(super::connect::trouble(v, &name, dest, why, false, cx));
            } else if !ch.reachable {
                row = row.children(ch.error.clone().map(err_text));
            } else if !ch.ready() {
                row = row.child(super::connect::todo_rows(&name, dest, ch, false, cx));
            }
        }
        // The check has its own buttons.
        if going.is_none() {
            row = row.child(actions);
        }
        if open {
            row = row.child(box_detail(v, s, fleet, ix, fb, cx));
        }

        for kind in ["forward", "auto", "remove"] {
            if let Some(e) = failure(v, &tag(kind, &name)) {
                row = row.child(err_text(e));
            }
        }
        if st.confirm_rm.as_deref() == Some(name.as_str()) {
            let n_yes = name.clone();
            let msg = if release && fb.hetzner_id.is_none() {
                format!("Take {name} off the list? Mellifer has no Hetzner server recorded for it.")
            } else if release {
                format!(
                    "Release {name}? This deletes the Hetzner server and its disk, and its billing stops. Work on it that isn't fetched back is lost."
                )
            } else {
                format!(
                    "Remove {name} from Mellifer? The machine itself is untouched; crews stop placing work on it."
                )
            };
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .py(px(8.))
                    .px(px(12.))
                    .rounded(rd(9.))
                    .bg(c(REDB))
                    .child(text(msg, 13., INK).flex_1().min_w_0())
                    .child(
                        button_sm(BtnKind::Default)
                            .id(SharedString::from(format!("bx-rm-yes-{ix}")))
                            .cursor_pointer()
                            .text_color(c(RED))
                            .child(rm_label)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let t = tag("remove", &n_yes);
                                if release {
                                    rpc(
                                        this,
                                        &t,
                                        box_method::RELEASE,
                                        json!({"name": n_yes, "confirm": true}),
                                    );
                                } else {
                                    rpc(this, &t, method::BOX_REMOVE, json!({"name": n_yes}));
                                }
                                this.pages.boxes.confirm_rm = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        button_sm(BtnKind::Ghost)
                            .id(SharedString::from(format!("bx-rm-no-{ix}")))
                            .cursor_pointer()
                            .child("Cancel")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.pages.boxes.confirm_rm = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        t = t.child(row);
    }
    t
}

/// An opened box row: how it is reached, which crews may use it, and the
/// agents on it now.
fn box_detail(
    v: &MainView,
    s: &StatusResult,
    fleet: &Fleet,
    ix: usize,
    fb: &model::FleetBox,
    cx: &mut Context<MainView>,
) -> Div {
    let b = &fb.view;
    let line = |k: &'static str| {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(text(k, 13., MUTE).w(px(110.)).flex_none())
    };
    let now = jiff::Timestamp::now().as_second();
    let mut d = div()
        .flex()
        .flex_col()
        .gap(px(9.))
        .pt(px(12.))
        .border_t_1()
        .border_color(c(LINE));
    if !b.destination.is_empty() {
        let cmd = format!("ssh {}", b.destination);
        d = d.child(
            line("Reached with")
                .child(mono_text(cmd.clone(), 13., INK2))
                .child(
                    button_sm(BtnKind::Ghost)
                        .id(("bx-copy", ix))
                        .h(px(24.))
                        .cursor_pointer()
                        .hover(|d| d.bg(mellifer_ui::hover()))
                        .child("Copy")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(cmd.clone()));
                            toast::push(this, "Copied");
                            cx.notify();
                        })),
                ),
        );
    }
    d = d.child(line("Last check").child(text(
        match &b.check {
            Some(ch) => format!("{} · {}", ago(ch.at, now), state_of(fb).0),
            None => "never".to_string(),
        },
        13.,
        INK2,
    )));

    // Which crews may place workers here. Only for a box in the store.
    let mut fails = Vec::new();
    if !b.destination.is_empty() {
        let mut crews = line("Crews using it");
        if s.crews.is_empty() {
            crews = crews.child(text("No crews yet.", 13., DIM));
        }
        for (ci, cv) in s.crews.iter().enumerate() {
            let crew = cv.crew.name.clone();
            let cb = fleet
                .crew_boxes
                .get(&cv.crew.id)
                .cloned()
                .unwrap_or_default();
            let on = uses_box(&cb, &b.name);
            let to = flip_box(&cb, &b.name);
            let t = tag("crew", &crew);
            fails.extend(failure(v, &t));
            crews = crews.child(
                div()
                    .id(SharedString::from(format!("bx-use-{ix}-{ci}")))
                    .h(px(28.))
                    .px(px(10.))
                    .rounded(rd(7.))
                    .border_1()
                    .border_color(c(if on { BORDER_STRONG } else { LINE2 }))
                    .when(on, |d| d.bg(mellifer_ui::selected()))
                    .when(pending(v, &t), |d| d.opacity(0.5))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(text(
                        format!("{crew} · {}", if on { "on" } else { "off" }),
                        12.5,
                        if on { INK } else { MUTE },
                    ))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if !pending(this, &tag("crew", &crew)) {
                            place_crew(this, &crew, &to);
                        }
                        cx.notify();
                    })),
            );
        }
        d = d.child(crews);
    }
    for e in fails {
        d = d.child(err_text(e));
    }

    if !b.destination.is_empty() && fleet.homes.iter().all(|h| h.box_name != b.name) {
        d = d.child(line("Always on").child(crate::home::offer(v, &b.name, cx)));
    }

    let mut runs = line("Agents now");
    let live = runs_on(s, fleet, &b.name);
    if live.is_empty() {
        runs = runs.child(text("none", 13., DIM));
    }
    for (id, title) in live {
        runs = runs.child(
            div()
                .id(SharedString::from(format!("bx-run-{id}")))
                .h(px(28.))
                .px(px(10.))
                .rounded(rd(7.))
                .border_1()
                .border_color(c(LINE2))
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(|d| d.bg(mellifer_ui::hover()))
                .child(text(title, 12.5, INK2))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.go(Page::Session, cx);
                    this.select(format!("run:{id}"), cx);
                })),
        );
    }
    d.child(runs)
}

/// The runs going on box `name` now: id and title.
fn runs_on(s: &StatusResult, fleet: &Fleet, name: &str) -> Vec<(Id, String)> {
    s.crews
        .iter()
        .flat_map(|cv| &cv.goals)
        .flat_map(|g| &g.runs)
        .filter(|r| r.status == RunStatus::Running)
        .filter(|r| fleet.run_boxes.get(&r.id).is_some_and(|b| b == name))
        .map(|r| (r.id, r.title.clone()))
        .collect()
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
        .child(button_sm(BtnKind::Default).child("Connect your own"))
        .child(button_sm(BtnKind::Primary).child("Rent a box"));
    let sub = format!(
        "{} boxes · {} rented from Mellifer · €{} a month",
        FLEET.len(),
        n_rented,
        thousands(rented)
    );

    let body = rank("boxes-rank")
        .child(this_computer(st, pc_awake, cx))
        .children(kpis(vec![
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
pub(crate) fn h4(t: impl Into<SharedString>) -> Div {
    text(t, 15., INK).font_weight(FontWeight::SEMIBOLD)
}

/// `.pcic`: 40px sage tile with a laptop drawn in strokes.
fn pc_icon() -> Div {
    div()
        .size(px(40.))
        .flex_none()
        .rounded(rd(10.))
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
                .rounded(rd(1.5))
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
                    .child(text("Their own worktrees", 13., INK2).line_height(ts(22.)))
                    .child(text("~/code/acme (read only)", 13., INK2).line_height(ts(22.)))
                    .children((0..st.folders).map(|_| {
                        text("~/Documents/specs (read only)", 13., INK2).line_height(ts(22.))
                    }))
                    .child(
                        text(
                            "Nothing else on your disk. Keys stay in the broker.",
                            13.,
                            DIM,
                        )
                        .line_height(ts(22.)),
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
                .rounded(rd(10.))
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
        .rounded(rd(14.))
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
                                    text("awake", 13., GOOD)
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
            .rounded(rd(6.))
            .border_1()
            .border_color(c(LINE2))
            .when(own, |d| d.border_dashed())
            .child(
                text(
                    if own { "Your own" } else { "Rented" },
                    12.,
                    if own { MUTE } else { INK2 },
                )
                .line_height(ts(15.)),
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
                .rounded(rd(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|d| d.bg(mellifer_ui::hover()))
                .map(|d| {
                    if sleeping {
                        d.child(mellifer_ui::icon("chevron-right", 16., MUTE))
                    } else {
                        d.gap(px(3.))
                            .child(div().w(px(3.)).h(px(11.)).rounded(rd(1.)).bg(c(MUTE)))
                            .child(div().w(px(3.)).h(px(11.)).rounded(rd(1.)).bg(c(MUTE)))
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
                .rounded(rd(13.))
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
    let col = if sleeping { SLEEP_DOT } else { GOOD };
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
                .child(cell(specs.into(), None, INK2, false, false).text_size(ts(13.)))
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
        .rounded(rd(14.))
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
        assert_eq!(b.sub, "Mellifer's background service 0.1.0 ·");
        assert!(b.awake);
        assert_eq!(b.running_runs, 2);
        assert_eq!(b.crews, vec![("stats crew".into(), "/tmp/stats".into())]);
    }

    fn cb(run_mode: remote::RunMode, boxes: &[&str]) -> CrewBoxes {
        CrewBoxes {
            boxes: boxes.iter().map(|b| b.to_string()).collect(),
            run_mode,
        }
    }

    #[test]
    fn crew_switch_moves_work_off_and_back() {
        let here = mellifer_sys::THIS_MACHINE;
        use remote::RunMode::*;
        let all = vec!["a".to_string(), "b".to_string()];
        // Nowhere else to run: refused.
        assert_eq!(flip_here(&cb(Local, &[]), &[]), None);
        // Off: the crew's own boxes, else every healthy one.
        let off = flip_here(&cb(Local, &[]), &all).unwrap();
        assert_eq!(off, cb(Box, &["a", "b"]));
        assert!(!runs_here(&off));
        assert_eq!(
            flip_here(&cb(Overflow, &["a"]), &all),
            Some(cb(Box, &["a"]))
        );
        // Back on: here first, then the same boxes.
        assert_eq!(flip_here(&off, &[]), Some(cb(Overflow, &["a", "b"])));
        assert_eq!(
            placement(&cb(Overflow, &["a", "b"])),
            format!("First {here}, then a, b")
        );
        assert_eq!(placement(&off), "Only on a, b");
        assert_eq!(placement(&cb(Local, &["a"])), format!("Only on {here}"));
    }

    #[test]
    fn crew_chip_adds_and_removes_one_box() {
        use remote::RunMode::*;
        // A local crew doesn't pick up boxes it had listed before.
        assert_eq!(flip_box(&cb(Local, &["b"]), "a"), cb(Overflow, &["a"]));
        assert_eq!(flip_box(&cb(Box, &["b"]), "a"), cb(Box, &["b", "a"]));
        assert_eq!(flip_box(&cb(Box, &["b", "a"]), "a"), cb(Box, &["b"]));
        // Without its last box it runs here.
        assert_eq!(flip_box(&cb(Box, &["a"]), "a"), cb(Local, &[]));
    }

    #[test]
    fn runs_on_a_box_are_the_live_ones() {
        let fleet = Fleet {
            run_boxes: [(1, "a".to_string()), (2, "a".into()), (3, "b".into())].into(),
            ..Default::default()
        };
        assert_eq!(runs_on(&status(), &fleet, "a"), vec![(2, "t".to_string())]);
        assert_eq!(ago(100, 90), "just now");
        assert_eq!(ago(0, 300), "5 min ago");
        assert_eq!(ago(0, 90_000), "1 day ago");
        assert!(needs_token("Set HCLOUD_TOKEN or a file"));
    }

    #[test]
    fn offers_parse_leniently() {
        let v = serde_json::json!([
            {"server_type": "cx32", "description": "Shared vCPU", "cores": 4, "memory_gb": 8,
             "disk_gb": 80, "location": "fsn1", "hetzner_net_eur": 6.8, "price_eur": 9},
            {"server_type": "cx32", "location": "nbg1", "price_eur": 9.5},
            {"description": "no type"},
            "junk"
        ]);
        let o = parse_offers(&v);
        assert_eq!(o.len(), 2);
        assert_eq!(o[0].cores, 4.);
        assert_eq!(locations(&o), vec!["fsn1", "nbg1"]);
        assert_eq!(parse_offers(&serde_json::json!({"offers": v})).len(), 2);
        assert_eq!(eur(9.), "€9");
        assert_eq!(eur(9.5), "€9.50");
        assert_eq!(eur(1299.), "€1,299");
    }

    #[test]
    fn a_card_says_what_the_box_said() {
        let f = BoxFacts {
            system: Some("Ubuntu 24.04".into()),
            arch: Some("x86_64".into()),
            cores: Some(4),
            load: Some(1.),
            memory_kb: Some(16 * 1024 * 1024),
            memory_free_kb: Some(2 * 1024 * 1024),
            disk_free_kb: Some(1024 * 1024),
            ..Default::default()
        };
        assert_eq!(
            facts(&f),
            [
                ("System", "Ubuntu 24.04 · x86_64".to_string(), false),
                ("Processor", "4 cores · 25% busy".into(), false),
                ("Memory", "2.0 GB free of 16 GB".into(), false),
                ("Disk", "1.0 GB free".into(), true),
            ]
        );
        assert_eq!(facts(&BoxFacts::default()), []);
        let ch = BoxCheck {
            claude_found: Some("2.1.0 (Claude Code)".into()),
            ..Default::default()
        };
        assert_eq!(tools(&ch), "Claude 2.1.0 · No Codex");
    }

    #[test]
    fn ports_and_versions() {
        assert_eq!(parse_port("3000"), Some((3000, None)));
        assert_eq!(parse_port(" :3000:8080 "), Some((3000, Some(8080))));
        assert_eq!(parse_port("0"), None);
        assert_eq!(parse_port("x"), None);
        assert_eq!(parse_port("3000:"), None);
        assert_eq!(short_version("git version 2.43.0"), "2.43.0");
        assert_eq!(short_version("2.1.353 (Claude Code)"), "2.1.353");
        assert_eq!(short_version("codex-cli 0.179.0"), "0.179.0");
        assert_eq!(short_version("weird"), "weird");
    }

    #[test]
    fn prices_add_markup_and_round_up() {
        assert_eq!(month_price(999.), 1299);
        assert_eq!(month_price(16.49), 22);
        assert_eq!(thousands(1321), "1,321");
        assert_eq!(thousands(22), "22");
    }
}
