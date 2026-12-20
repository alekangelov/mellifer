//! The boxes page. Reference: docs/screenshots/prototype-boxes.png.
//!
//! Demo: the prototype's fleet (`FLEET`, the "this computer" panel, the
//! attached rented boxes and the internal price table). Live: this Mac and
//! the daemon's boxes (reached over the user's own ssh), with connect, rent,
//! check, forward, terminal and remove/release.

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, PathBuilder, SharedString, StatefulInteractiveElement, Styled,
    Window, canvas, div, point, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use mellifer_core::{RunStatus, remote};
use mellifer_protocol::{BoxHealth, BoxView, StatusResult, method};
use mellifer_ui::{
    BtnKind, Tone, button, button_sm, c, color::*, hsla, mono_text, pill_tone, text,
};
use serde_json::{Value, json};

use super::{empty, kpi, kpis, lab, rank, say, text_box, toggle, top};
use crate::live::{Command, box_method};
use crate::model::{Fleet, Reply};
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
    /// Live: the "Connect your own" form is open.
    pub(crate) connect_open: bool,
    /// Live: why the connect form's input was refused before sending.
    pub(crate) connect_err: Option<String>,
    /// Live: the "Rent a box" panel is open.
    rent_open: bool,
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
            rent_open: false,
            rent_loc: None,
            rent_pick: None,
            rent_confirm: false,
            rent_name: None,
            rent_key: DEFAULT_PUBKEY.into(),
            rent_err: None,
            fwd_open: None,
            confirm_rm: None,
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

/// The text boxes of the live forms (made in `pages::Inputs::new`).
pub struct Inputs {
    /// Connect your own: box name.
    pub name: Entity<InputState>,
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
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("build-box"));
        let dest = cx.new(|cx| {
            InputState::new(window, cx).placeholder("user@host, an ssh alias or ssh://host:22")
        });
        let port = cx.new(|cx| InputState::new(window, cx).placeholder("3000 or 3000:8080"));
        let rent_name = cx.new(|cx| InputState::new(window, cx).placeholder("cloud-box"));
        let rent_key = cx.new(|cx| InputState::new(window, cx).default_value(DEFAULT_PUBKEY));
        for s in [&name, &dest] {
            cx.subscribe_in(s, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    connect(this, window, cx);
                }
            })
            .detach();
        }
        cx.subscribe_in(&port, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev
                && let Some(b) = this.pages.boxes.fwd_open.clone()
            {
                forward(this, &b, window, cx);
            }
        })
        .detach();
        Inputs {
            name,
            dest,
            port,
            rent_name,
            rent_key,
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &Entity<InputState>> {
        [
            &self.name,
            &self.dest,
            &self.port,
            &self.rent_name,
            &self.rent_key,
        ]
        .into_iter()
    }
}

const DEFAULT_PUBKEY: &str = "~/.ssh/id_ed25519.pub";

/// Tags of the answers in `Model::replies`.
const T_ADD: &str = "box.add";
const T_PRICES: &str = "box.prices";
const T_RENT: &str = "box.rent";

fn tag(kind: &str, name: &str) -> String {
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
    match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if !home.is_empty() => format!("{home}/{rest}"),
        _ => p.to_string(),
    }
}

/// Send a box command; its answer shows up under `tag`.
fn rpc(v: &mut MainView, tag: &str, method: &str, params: Value) {
    v.model.replies.insert(tag.to_string(), Reply::Pending);
    v.backend.send(Command::Rpc {
        tag: tag.to_string(),
        method: method.to_string(),
        params,
    });
}

fn reply<'a>(v: &'a MainView, tag: &str) -> Option<&'a Reply> {
    v.model.replies.get(tag)
}

fn pending(v: &MainView, tag: &str) -> bool {
    matches!(reply(v, tag), Some(Reply::Pending))
}

fn input_value(s: &Entity<InputState>, cx: &App) -> String {
    s.read(cx).value().trim().to_string()
}

/// "Connect your own": check the name and destination here, then `box.add`.
fn connect(v: &mut MainView, _window: &mut Window, cx: &mut Context<MainView>) {
    let name = input_value(&v.inputs.bx.name, cx);
    let dest = input_value(&v.inputs.bx.dest, cx);
    let st = &mut v.pages.boxes;
    st.connect_err = None;
    if let Err(e) = remote::validate_box_name(&name) {
        st.connect_err = Some(e.to_string());
    } else if let Err(e) = remote::validate_destination(&dest) {
        st.connect_err = Some(e.to_string());
    }
    if v.pages.boxes.connect_err.is_some() {
        cx.notify();
        return;
    }
    rpc(
        v,
        T_ADD,
        method::BOX_ADD,
        json!({"name": name, "destination": dest}),
    );
    cx.notify();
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
            v.model.replies.insert(
                t,
                Reply::Err(format!("{raw:?} is not a port: use 3000 or 3000:8080")),
            );
        }
    }
    cx.notify();
}

fn render_live(v: &MainView, s: &StatusResult, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.boxes;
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

    let right = div()
        .flex()
        .gap(px(8.))
        .child(
            button(BtnKind::Default)
                .id("bx-connect")
                .cursor_pointer()
                .child("Connect your own")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    let st = &mut this.pages.boxes;
                    st.connect_open = !st.connect_open;
                    st.rent_open = false;
                    if st.connect_open {
                        this.inputs.bx.name.update(cx, |s, cx| s.focus(window, cx));
                    }
                    cx.notify();
                })),
        )
        .child(
            button(BtnKind::Primary)
                .id("bx-rent")
                .cursor_pointer()
                .child("Rent a box")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let st = &mut this.pages.boxes;
                    st.rent_open = !st.rent_open;
                    st.connect_open = false;
                    st.rent_confirm = false;
                    if st.rent_open && !matches!(reply(this, T_PRICES), Some(Reply::Ok(_))) {
                        rpc(this, T_PRICES, box_method::PRICES, json!({}));
                    }
                    cx.notify();
                })),
        );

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
    for ((name, repo), cv) in b.crews.iter().zip(&s.crews) {
        let placing = fleet
            .crew_boxes
            .get(&cv.crew.id)
            .filter(|cb| cb.run_mode != remote::RunMode::Local && !cb.boxes.is_empty())
            .map(|cb| format!(" · workers {} → {}", cb.run_mode, cb.boxes.join(", ")))
            .unwrap_or_default();
        crews = crews.child(prm(name.clone(), format!("{repo}{placing}"), toggle(true)));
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
        .flex_none()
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

    let mut body = rank("boxes-rank");
    if st.connect_open {
        body = body.child(connect_panel(v, cx));
    }
    if st.rent_open {
        body = body.child(rent_panel(v, cx));
    }
    body = body.child(panel).child(kpis(vec![
        kpi(
            "Running now",
            b.running_runs.to_string(),
            Some(format!("{on_mac} on this Mac · {on_boxes} on boxes").into()),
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
                "this Mac".into()
            } else {
                format!("this Mac + {n_own} over ssh").into()
            }),
        ),
    ]));
    if fleet.boxes.is_empty() {
        body = body.child(div().py(px(40.)).flex().child(empty(
            "No boxes yet",
            "Connect a machine you can ssh into, or rent one on your own Hetzner account. Until then every crew runs on this Mac.",
        )));
    } else {
        body = body.child(live_table(v, &fleet, cx));
    }
    body = body.child(text(
        "Boxes are reached with your own ssh: no open ports on this Mac and nothing extra on the box. Code moves with git over ssh; merges, proof and pull requests stay on this Mac. Sign in to claude or codex on a box yourself, once.",
        13.5,
        MUTE,
    ));

    let total = fleet.boxes.len() + 1;
    let sub = if fleet.boxes.is_empty() {
        "1 box · this Mac".to_string()
    } else {
        format!("{total} boxes · this Mac + {} over ssh", fleet.boxes.len())
    };
    page()
        .child(top("Boxes", Some(sub.into()), right))
        .child(body)
        .into_any_element()
}

/// The panel card used by the live forms.
fn form_card() -> Div {
    div()
        .flex_none()
        .bg(c(RAI))
        .rounded(px(14.))
        .border_1()
        .border_color(c(LINE))
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .gap(px(10.))
}

fn err_text(e: impl Into<SharedString>) -> Div {
    text(e, 13., RED).line_height(px(19.))
}

/// One line about a check: tools and versions, or why it failed.
fn check_line(view: &BoxView) -> (String, bool) {
    match &view.check {
        None => ("Not checked yet.".into(), false),
        Some(c) if !c.reachable => (
            c.error
                .clone()
                .unwrap_or_else(|| "ssh could not reach it.".into()),
            false,
        ),
        Some(c) => {
            let v = |n: &str, x: &Option<String>| match x {
                Some(x) => format!("{n} {}", short_version(x)),
                None => format!("no {n}"),
            };
            let mut s = format!(
                "{} · {} · {}",
                v("git", &c.git),
                v("claude", &c.claude),
                v("codex", &c.codex)
            );
            if let Some(ms) = c.latency_ms {
                s.push_str(&format!(" · {ms} ms"));
            }
            if let Some(e) = &c.error {
                s.push_str(&format!(" · {e}"));
            }
            (s, c.healthy())
        }
    }
}

/// "Connect your own": name + ssh destination → `box.add`, then the check.
/// Also used by Settings › Boxes.
pub(crate) fn connect_panel(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.boxes;
    let busy = pending(v, T_ADD);
    let mut card = form_card()
        .child(h4("Connect your own box"))
        .child(text(
            "Any machine this Mac can reach with ssh: a Linux server, a desktop under the desk, another Mac. Mellifer runs your own ssh with your config and agent, and never reads your keys.",
            13.,
            MUTE,
        ).line_height(px(19.)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(text_box(v, &v.inputs.bx.name).w(px(180.)).flex_none())
                .child(text_box(v, &v.inputs.bx.dest).flex_1().min_w_0())
                .child(
                    button(BtnKind::Primary)
                        .id("bx-add-go")
                        .cursor_pointer()
                        .child(if busy { "Checking…" } else { "Connect" })
                        .when(!busy, |b| {
                            b.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                connect(this, window, cx)
                            }))
                        }),
                ),
        )
        .child(text(
            "Name: lowercase letters, digits and -. Destination: what you'd type after ssh. The check runs ssh, git --version and claude --version on the box.",
            12.5,
            DIM,
        ));
    if let Some(e) = &st.connect_err {
        card = card.child(err_text(e.clone()));
    }
    match reply(v, T_ADD) {
        Some(Reply::Err(e)) => card = card.child(err_text(e.clone())),
        Some(Reply::Ok(val)) => {
            if let Ok(view) = serde_json::from_value::<BoxView>(val.clone()) {
                let (line, ok) = check_line(&view);
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(pill_tone(
                            if ok { "healthy" } else { "failing" },
                            if ok { Tone::Sage } else { Tone::Red },
                        ))
                        .child(mono_text(view.name.clone(), 13., INK))
                        .child(text(line, 13., if ok { MUTE } else { RED })),
                );
                if view.check.as_ref().is_some_and(|c| c.claude.is_none()) {
                    card = card.child(text(
                        format!(
                            "Install claude on the box and sign in there once: ssh {} then run claude.",
                            view.destination
                        ),
                        12.5,
                        DIM,
                    ));
                }
            }
        }
        _ => {}
    }
    card
}

/// "Rent a box": prices → pick → confirm the exact monthly price → `box.rent`.
fn rent_panel(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.boxes;
    let mut card = form_card().child(
        div()
            .flex()
            .items_center()
            .child(h4("Rent a box on your Hetzner account"))
            .child(
                text(
                    "melliferd uses your own HCLOUD_TOKEN. You can release it here any time.",
                    12.5,
                    MUTE,
                )
                .ml_auto(),
            ),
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
                let state = fleet
                    .find(&name)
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
                    .unwrap_or_else(|| "waiting for melliferd…".into());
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
                        div().flex().child(
                            button_sm(BtnKind::Default)
                                .id("bx-rent-done")
                                .cursor_pointer()
                                .child("Done")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.backend.clear_reply(T_RENT);
                                    this.model.replies.remove(T_RENT);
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
            return card.child(err_text(e.clone())).child(
                div().flex().child(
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
                .rounded(px(7.))
                .border_1()
                .border_color(c(if on { BORDER_STRONG } else { LINE2 }))
                .when(on, |d| d.bg(c(HI)))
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
                .rounded(px(8.))
                .cursor_pointer()
                .when(on, |d| d.bg(c(HI)))
                .when(!on, |d| d.hover(|s| s.bg(c(HOVER))))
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
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let name = this.inputs.bx.rent_name.read(cx).value().trim().to_string();
                        let key = this.inputs.bx.rent_key.read(cx).value().trim().to_string();
                        let st = &mut this.pages.boxes;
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
                    })),
            ),
    )
    .when_some(st.rent_err.clone(), |d, e| d.child(err_text(e)))
}

/// Live fleet table column widths: box, status, agents, tools, forwards.
const LW: [f32; 5] = [230., 150., 80., 250., 170.];

fn live_table(v: &MainView, fleet: &Fleet, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.boxes;
    let head = |t: &'static str, w: f32| text(t, 13., MUTE).w(px(w)).flex_none();
    let mut t = div().flex_none().flex().flex_col().gap(px(8.)).child(
        flt_row()
            .px(px(16.))
            .pb(px(2.))
            .child(head("Box", LW[0]))
            .child(head("Status", LW[1]))
            .child(head("Agents", LW[2]))
            .child(head("Tools", LW[3]))
            .child(head("Forwards", LW[4])),
    );
    for (ix, fb) in fleet.boxes.iter().enumerate() {
        let b = &fb.view;
        let name = b.name.clone();
        let healthy = b.health == BoxHealth::Ok && !fb.installing();
        let (label, tone) = if fb.installing() {
            ("installing", Tone::Amb)
        } else {
            match b.health {
                BoxHealth::Ok => ("healthy", Tone::Sage),
                BoxHealth::Failing => ("failing", Tone::Red),
                BoxHealth::Unknown => ("unchecked", Tone::Mute),
            }
        };
        let own = !fb.rented();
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
        let tools: Div = match &b.check {
            Some(ch) if ch.reachable => {
                let line = |n: &'static str, x: &Option<String>| {
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(mono_text(n, 12.5, MUTE).w(px(48.)).flex_none())
                        .child(match x {
                            Some(x) => mono_text(short_version(x), 12.5, INK2),
                            None => mono_text("missing", 12.5, RED),
                        })
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(line("git", &ch.git))
                    .child(line("claude", &ch.claude))
                    .child(line("codex", &ch.codex))
            }
            Some(ch) => text(
                ch.error.clone().unwrap_or_else(|| "unreachable".into()),
                12.5,
                RED,
            ),
            None => text("not checked yet", 12.5, DIM),
        };
        let mut fwd = div().flex().flex_col().gap(px(3.));
        if b.forwards.is_empty() {
            fwd = fwd.child(mono_text("none", 12.5, DIM));
        }
        for (fi, f) in b.forwards.iter().enumerate() {
            let n2 = name.clone();
            let local = f.local_port;
            fwd = fwd.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(mono_text(
                        format!(":{} → localhost:{}", f.remote_port, f.local_port),
                        12.5,
                        INK2,
                    ))
                    .child(
                        div()
                            .id(SharedString::from(format!("bx-unfwd-{ix}-{fi}")))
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

        let status = div()
            .w(px(LW[1]))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(ecg(!healthy))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(pill_tone(label, tone))
                    .when_some(b.latency_ms.filter(|_| healthy), |d, ms| {
                        d.child(mono_text(format!("{ms} ms"), 12.5, MUTE))
                    }),
            );

        let top_line = flt_row()
            .items_start()
            .child(
                div()
                    .w(px(LW[0]))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .child(
                                mono_text(name.clone(), 14.5, INK)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(badge),
                    )
                    .child(
                        mono_text(b.destination.clone(), 12.5, MUTE)
                            .mt(px(3.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    ),
            )
            .child(status)
            .child(
                mono_text(
                    format!(
                        "{} agent{}",
                        b.running,
                        if b.running == 1 { "" } else { "s" }
                    ),
                    13.5,
                    INK,
                )
                .w(px(LW[2]))
                .flex_none(),
            )
            .child(tools.w(px(LW[3])).flex_none())
            .child(fwd.w(px(LW[4])).flex_none());

        // Actions.
        let checking = pending(v, &tag("check", &name));
        let n_check = name.clone();
        let n_fwd = name.clone();
        let n_term = name.clone();
        let d_term = b.destination.clone();
        let n_rm = name.clone();
        let release = fb.hetzner_id.is_some();
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                button_sm(BtnKind::Default)
                    .id(SharedString::from(format!("bx-check-{ix}")))
                    .cursor_pointer()
                    .child(if checking { "Checking…" } else { "Check" })
                    .when(!checking, |d| {
                        d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            rpc(
                                this,
                                &tag("check", &n_check),
                                method::BOX_CHECK,
                                json!({"name": n_check}),
                            );
                            cx.notify();
                        }))
                    }),
            )
            .child(
                button_sm(BtnKind::Default)
                    .id(SharedString::from(format!("bx-fwd-{ix}")))
                    .cursor_pointer()
                    .child("Forward a port")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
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
                    .id(SharedString::from(format!("bx-term-{ix}")))
                    .cursor_pointer()
                    .child("Terminal")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        crate::tabs::open_box_terminal(this, &n_term, &d_term, cx);
                    })),
            )
            .child(
                button_sm(BtnKind::Ghost)
                    .id(SharedString::from(format!("bx-rm-{ix}")))
                    .cursor_pointer()
                    .child(if release { "Release" } else { "Remove" })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.pages.boxes.confirm_rm = Some(n_rm.clone());
                        cx.notify();
                    })),
            );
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
            .rounded(px(13.))
            .bg(c(RAI))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(top_line)
            .child(actions);

        for kind in ["check", "forward", "remove"] {
            if let Some(Reply::Err(e)) = reply(v, &tag(kind, &name)) {
                row = row.child(err_text(e.clone()));
            }
        }
        if st.confirm_rm.as_deref() == Some(name.as_str()) {
            let n_yes = name.clone();
            let msg = if release {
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
                    .rounded(px(9.))
                    .bg(c(REDB))
                    .child(text(msg, 13., INK).flex_1().min_w_0())
                    .child(
                        button_sm(BtnKind::Default)
                            .id(SharedString::from(format!("bx-rm-yes-{ix}")))
                            .cursor_pointer()
                            .text_color(c(RED))
                            .child(if release { "Release" } else { "Remove" })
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
