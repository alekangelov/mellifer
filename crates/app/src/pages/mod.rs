//! Every view of the app besides the session view, one module each, plus
//! the parts they share. Geometry and data come from docs/prototype.html;
//! the reference captures are docs/screenshots/prototype-<page>.png.
//!
//! A page module exposes:
//! - `pub struct State` (`Default`), kept in `MainView::pages`;
//! - `pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement`,
//!   which draws everything inside the main card (below the view bar for the
//!   agent views Project, Goal and Swarm).
//!
//! With `--demo` (`v.model.demo`) a page shows the prototype's data. Live,
//! it shows what `v.model.status` (the daemon's `status`) has, or an honest
//! empty state for things Mellifer doesn't do yet.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnchoredPositionMode, AnyElement, AppContext, BoxShadow, ClickEvent, Context, Div, Entity,
    FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, PathBuilder,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, anchored, canvas, deferred,
    div, hsla, point, prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use mellifer_ui::{SANS, c, color::*, icon, text};

use crate::view::MainView;

pub mod access;
pub mod audit;
pub mod boxes;
pub mod goal;
pub mod project;
pub mod review;
pub mod settings;
pub mod ship;
pub mod swarm;
pub mod tasks;
pub mod team;
pub mod usage;

/// Which view fills the main card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Session,
    Project,
    Goal,
    Swarm,
    Tasks,
    Review,
    Ship,
    Boxes,
    Team,
    Usage,
    Access,
    Audit,
    Settings,
}

impl Page {
    /// The agent views share the sessions rail icon and the view bar.
    pub fn is_agent_view(self) -> bool {
        matches!(
            self,
            Page::Session | Page::Project | Page::Goal | Page::Swarm
        )
    }

    /// Rail icons, top to bottom, and the page each one opens.
    pub const RAIL: [(&'static str, Page); 9] = [
        ("sessions", Page::Session),
        ("inbox", Page::Tasks),
        ("review", Page::Review),
        ("ship", Page::Ship),
        ("boxes", Page::Boxes),
        ("team", Page::Team),
        ("usage", Page::Usage),
        ("access", Page::Access),
        ("audit", Page::Audit),
    ];

    /// The four agent views in the view bar's segmented control.
    pub const AGENT_VIEWS: [(&'static str, Page); 4] = [
        ("Session", Page::Session),
        ("Project", Page::Project),
        ("Goal", Page::Goal),
        ("Swarm", Page::Swarm),
    ];

    /// The `G <key>` shortcut target.
    pub fn from_go_key(k: &str) -> Option<Page> {
        Some(match k {
            "c" => Page::Session,
            "p" => Page::Project,
            "o" => Page::Goal,
            "w" => Page::Swarm,
            "i" => Page::Tasks,
            "r" => Page::Review,
            "s" => Page::Ship,
            "b" => Page::Boxes,
            "t" => Page::Team,
            "u" => Page::Usage,
            "a" => Page::Access,
            "l" => Page::Audit,
            "," => Page::Settings,
            _ => return None,
        })
    }

    /// A page by its lower-case name ("review", "usage", …).
    pub fn from_name(n: &str) -> Option<Page> {
        let all = [
            Page::Session,
            Page::Project,
            Page::Goal,
            Page::Swarm,
            Page::Tasks,
            Page::Review,
            Page::Ship,
            Page::Boxes,
            Page::Team,
            Page::Usage,
            Page::Access,
            Page::Audit,
            Page::Settings,
        ];
        all.into_iter()
            .find(|p| format!("{p:?}").eq_ignore_ascii_case(n))
    }
}

/// Per-page UI state, one field per page module.
#[derive(Default)]
pub struct States {
    pub project: project::State,
    pub goal: goal::State,
    pub swarm: swarm::State,
    pub tasks: tasks::State,
    pub review: review::State,
    pub ship: ship::State,
    pub boxes: boxes::State,
    pub team: team::State,
    pub usage: usage::State,
    pub access: access::State,
    pub audit: audit::State,
    pub settings: settings::State,
    /// The dropdown whose menu is open, by its element id.
    pub menu: Option<SharedString>,
}

/// The pages' text boxes. `InputState` needs a window, so these are made in
/// `MainView::new` rather than in the `Default` page states.
pub struct Inputs {
    /// Settings › General › Workspace name (demo).
    pub name: Entity<InputState>,
    /// Settings nav search; filters the sections.
    pub search: Entity<InputState>,
    /// Team › People invite box (demo).
    pub invite: Entity<InputState>,
    /// Team › Bot orgs crew message boxes, one per demo crew.
    pub crew: [Entity<InputState>; 3],
    /// Boxes (live): connect, forward and rent forms.
    pub bx: boxes::Inputs,
    /// The New goal, New crew, New bot and Draft a pull request sheets.
    pub form: crate::forms::Inputs,
    /// The page text box that has keyboard focus, for its focus border.
    pub focused: Option<gpui::EntityId>,
}

impl Inputs {
    pub fn new(demo: bool, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let name = if demo { "Acme Labs" } else { "Mellifer" };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        let invite = cx.new(|cx| InputState::new(window, cx).placeholder("name@acme.dev"));
        let crew = ["Platform", "Web", "ML"].map(|t| {
            cx.new(|cx| InputState::new(window, cx).placeholder(format!("Message the {t} crew")))
        });
        cx.subscribe_in(&search, window, |_, _, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                cx.notify();
            }
        })
        .detach();
        // Demo: the workspace name is the sidebar's header.
        cx.subscribe_in(&name, window, |this, state, ev: &InputEvent, _, cx| {
            if !this.model.demo {
                return;
            }
            match ev {
                InputEvent::Change => {
                    let n = state.read(cx).value().trim().to_string();
                    if !n.is_empty() {
                        this.backend.set_org(&n);
                        this.model.org = n;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    crate::toast::push(this, "Saved");
                    cx.notify();
                }
                _ => {}
            }
        })
        .detach();
        // Inviting needs a backend this build doesn't have: the demo
        // clears the box and says it was sent.
        cx.subscribe_in(
            &invite,
            window,
            |this, state, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    invite_from(this, state, window, cx);
                }
            },
        )
        .detach();
        for (ix, i) in crew.iter().enumerate() {
            cx.subscribe_in(
                i,
                window,
                move |this, state, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        team::send_to_crew(this, ix, state, window, cx);
                    }
                },
            )
            .detach();
        }
        let bx = boxes::Inputs::new(window, cx);
        let form = crate::forms::Inputs::new(window, cx);
        // The focus border (`.fi:focus`).
        for i in [&name, &search, &invite]
            .into_iter()
            .chain(crew.iter())
            .chain(bx.all())
            .chain(form.all())
        {
            cx.subscribe_in(i, window, |this, state, ev: &InputEvent, _, cx| match ev {
                InputEvent::Focus => {
                    this.inputs.focused = Some(state.entity_id());
                    cx.notify();
                }
                InputEvent::Blur => {
                    if this.inputs.focused == Some(state.entity_id()) {
                        this.inputs.focused = None;
                    }
                    cx.notify();
                }
                _ => {}
            })
            .detach();
        }
        Inputs {
            name,
            search,
            invite,
            crew,
            bx,
            form,
            focused: None,
        }
    }
}

/// Demo: "Invite" (Team › People, Settings › Team & billing) with the
/// address in the invite box.
pub fn invite_from(
    v: &mut MainView,
    state: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let addr = state.read(cx).value().trim().to_string();
    if !addr.contains('@') || addr.starts_with('@') || addr.ends_with('@') {
        state.update(cx, |s, cx| s.focus(window, cx));
        return;
    }
    state.update(cx, |s, cx| s.set_value("", window, cx));
    team::invited(v, &addr);
    crate::toast::push(v, format!("Invite sent to {addr}"));
    cx.notify();
}

/// Draw `page` (anything but Session) into the main card.
pub fn render(page: Page, v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    match page {
        Page::Session => div().into_any_element(),
        Page::Project => project::render(v, cx),
        Page::Goal => goal::render(v, cx),
        Page::Swarm => swarm::render(v, cx),
        Page::Tasks => tasks::render(v, cx),
        Page::Review => review::render(v, cx),
        Page::Ship => ship::render(v, cx),
        Page::Boxes => boxes::render(v, cx),
        Page::Team => team::render(v, cx),
        Page::Usage => usage::render(v, cx),
        Page::Access => access::render(v, cx),
        Page::Audit => audit::render(v, cx),
        Page::Settings => settings::render(v, cx),
    }
}

// ------------------------------------------------------------ animation

/// How long until the visible page wants its next frame, or None when
/// nothing on it moves. `MainView` runs one timer while this is Some, so a
/// page that is hidden (or has "Reduce motion" on) costs nothing.
pub fn frame_interval(v: &MainView) -> Option<Duration> {
    if !v.model.demo || v.overlay_open() {
        return None;
    }
    let rm = v.pages.settings.reduce_motion();
    match v.page {
        Page::Swarm => swarm::frame_interval(&v.pages.swarm, rm),
        Page::Review => review::frame_interval(&v.pages.review),
        Page::Access => access::frame_interval(&v.pages.access, rm),
        Page::Team => team::frame_interval(&v.pages.team, rm),
        _ => None,
    }
}

/// Advance the visible page's animation by `dt` seconds.
pub fn tick(v: &mut MainView, dt: f32) {
    let rm = v.pages.settings.reduce_motion();
    match v.page {
        Page::Swarm => swarm::tick(&mut v.pages.swarm, dt),
        Page::Review => {
            review::tick(&mut v.pages.review, dt);
            review::flush(v);
        }
        Page::Access => access::tick(&mut v.pages.access, dt, rm),
        Page::Team => team::tick(&mut v.pages.team, dt),
        _ => {}
    }
}

/// One frame at about 30 fps.
pub const FRAME: Duration = Duration::from_millis(33);

/// CSS `ease-in-out` (quadratic), as the prototype's `travel()` uses.
pub fn ease_in_out(k: f32) -> f32 {
    let k = k.clamp(0., 1.);
    if k < 0.5 {
        2. * k * k
    } else {
        1. - (-2. * k + 2.).powi(2) / 2.
    }
}

/// `var(--out)`: a fast start that settles (cubic ease-out).
pub fn ease_out(k: f32) -> f32 {
    1. - (1. - k.clamp(0., 1.)).powi(3)
}

/// `.spin`: a dim ring with a sage quarter, turned `frac` of a full turn.
pub fn spin(size: f32, frac: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window: &mut Window, _| {
            let o = bounds.origin;
            let r = size / 2. - 1.;
            let (cx, cy) = (size / 2., size / 2.);
            let at = |deg: f32| {
                let t = (deg - 90.).to_radians();
                point(o.x + px(cx + r * t.cos()), o.y + px(cy + r * t.sin()))
            };
            let mut ring = PathBuilder::stroke(px(2.));
            ring.move_to(at(0.));
            ring.arc_to(point(px(r), px(r)), px(0.), false, true, at(180.));
            ring.arc_to(point(px(r), px(r)), px(0.), false, true, at(360.));
            if let Ok(path) = ring.build() {
                window.paint_path(path, c(0x2E3B31));
            }
            let rot = frac * 360.;
            let mut arc = PathBuilder::stroke(px(2.));
            arc.move_to(at(rot - 45.));
            arc.arc_to(point(px(r), px(r)), px(0.), false, true, at(rot + 45.));
            if let Ok(path) = arc.build() {
                window.paint_path(path, c(SAGE));
            }
        },
    )
    .size(px(size))
    .flex_none()
}

// ------------------------------------------------------------ form controls

/// `input.fi`: a 36px text box around a gpui-component `Input`. Its border
/// lightens while it has focus (`.fi:focus`).
pub fn text_box(v: &MainView, state: &Entity<InputState>) -> Div {
    let focused = v.inputs.focused == Some(state.entity_id());
    div()
        .h(px(36.))
        .px(px(12.))
        .rounded(px(9.))
        .border_1()
        .border_color(c(if focused { BORDER_HOLD } else { LINE2 }))
        .bg(c(SEG))
        .flex()
        .items_center()
        .child(
            Input::new(state)
                .appearance(false)
                .p_0()
                .h(px(21.))
                .text_size(px(14.))
                .font_family(SANS),
        )
}

/// Make `el` clickable: it shows the toast `msg` (demo actions that need a
/// backend this build doesn't have).
pub fn say(
    el: Div,
    id: impl Into<gpui::ElementId>,
    msg: impl Into<SharedString>,
    cx: &mut Context<MainView>,
) -> Stateful<Div> {
    let msg: SharedString = msg.into();
    el.id(id)
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            crate::toast::push(this, msg.clone());
            cx.notify();
        }))
}

/// Run `f` on the view after `d` (the prototype's `setTimeout` for demo
/// work that finishes a little later), then redraw.
pub fn after(cx: &mut Context<MainView>, d: Duration, f: impl FnOnce(&mut MainView) + 'static) {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(d).await;
        let _ = this.update(cx, |this, cx| {
            f(this);
            cx.notify();
        });
    })
    .detach();
}

/// What a dropdown does when an option is picked.
pub type Pick = Rc<dyn Fn(&mut MainView, usize)>;

/// A `<select>` that opens a small menu of `options` under it. `on` is the
/// chosen option; picking one calls `pick` and closes the menu. The menu is
/// deferred so it paints above the page and isn't clipped by scroll areas,
/// and a window-wide catcher under it closes it on any outside click.
pub fn dropdown(
    id: impl Into<SharedString>,
    options: &'static [&'static str],
    on: usize,
    size: (f32, f32),
    v: &MainView,
    cx: &mut Context<MainView>,
    pick: Pick,
) -> Stateful<Div> {
    let options = options.iter().map(|o| SharedString::from(*o)).collect();
    dropdown_owned(id, options, on, size, v, cx, pick)
}

/// [`dropdown`] with options made at run time (crew names, goals).
pub fn dropdown_owned(
    id: impl Into<SharedString>,
    options: Vec<SharedString>,
    on: usize,
    (w, h): (f32, f32),
    v: &MainView,
    cx: &mut Context<MainView>,
    pick: Pick,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let open = v.pages.menu.as_ref() == Some(&id);
    let toggle_id = id.clone();
    let mut wrap = div()
        .id(id.clone())
        .flex_none()
        .flex()
        .flex_col()
        .cursor_pointer()
        .child(select_box(options.get(on).cloned().unwrap_or_default(), w).h(px(h)))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let m = &mut this.pages.menu;
            *m = if m.as_ref() == Some(&toggle_id) {
                None
            } else {
                Some(toggle_id.clone())
            };
            cx.notify();
        }));
    if open {
        let catcher = div()
            .id("menu-catch")
            .size(px(8000.))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.pages.menu = None;
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let mut list = div()
            .id("menu-list")
            .mt(px(h + 4.))
            .w(px(w))
            .p(px(4.))
            .rounded(px(9.))
            .border_1()
            .border_color(c(LINE2))
            .bg(c(RAI))
            .shadow(vec![BoxShadow {
                color: hsla(0., 0., 0., 0.45),
                offset: point(px(0.), px(12.)),
                blur_radius: px(32.),
                spread_radius: px(0.),
                inset: false,
            }])
            .occlude()
            .flex()
            .flex_col();
        for (ix, label) in options.into_iter().enumerate() {
            let pick = pick.clone();
            let sel = ix == on;
            list = list.child(
                div()
                    .id(("menu-opt", ix))
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(sel, |d| d.bg(c(HI)))
                    .when(!sel, |d| d.hover(|s| s.bg(c(HOVER))))
                    .child(text(label, 14., INK).whitespace_nowrap())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pick(this, ix);
                        this.pages.menu = None;
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        wrap = wrap
            .child(
                deferred(
                    anchored()
                        .position_mode(AnchoredPositionMode::Window)
                        .position(point(px(0.), px(0.)))
                        .child(catcher),
                )
                .with_priority(1),
            )
            .child(
                deferred(anchored().snap_to_window_with_margin(px(8.)).child(list))
                    .with_priority(2),
            );
    }
    wrap
}

/// The view bar's left text for an agent view (`.vbar #vctx`).
pub fn crumb(page: Page, v: &MainView) -> SharedString {
    match page {
        Page::Project => project::crumb(v),
        Page::Goal => goal::crumb(v),
        Page::Swarm => swarm::crumb(v),
        _ => SharedString::default(),
    }
}

// ------------------------------------------------------------ shared parts

/// Empty space that moves the window (the app draws its own title bar).
/// Double-click zooms, like a native title bar.
pub fn drag_space() -> Div {
    div().flex_1().h_full().min_w(px(8.)).on_mouse_down(
        MouseButton::Left,
        |e, window: &mut Window, _| {
            if e.click_count >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        },
    )
}

/// `.top`: 64px header with an `h1`, a muted subtitle and right-hand
/// controls. The space between them drags the window.
pub fn top(
    title: impl Into<SharedString>,
    sub: Option<SharedString>,
    right: impl IntoElement,
) -> Div {
    div()
        .h(px(64.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(24.))
        .border_b_1()
        .border_color(c(LINE))
        .child(h1(title))
        .when_some(sub, |d, s| d.child(text(s, 14., MUTE).whitespace_nowrap()))
        .child(drag_space())
        .child(div().flex().items_center().gap(px(8.)).child(right))
}

/// `.top h1`: 20px semibold.
pub fn h1(t: impl Into<SharedString>) -> Div {
    text(t, 20., INK)
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
}

/// `.lab`: 13px muted medium label.
pub fn lab(t: impl Into<SharedString>) -> Div {
    text(t, 13., MUTE).font_weight(FontWeight::MEDIUM)
}

/// `.rank`: the scrolling page body (padding 26/30/40, gap 18).
pub fn rank(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .pt(px(26.))
        .px(px(30.))
        .pb(px(40.))
        .flex()
        .flex_col()
        .gap(px(18.))
}

/// `.sbody`: a row filling the rest of the card.
pub fn sbody() -> Div {
    div().flex_1().min_h_0().flex()
}

/// `.ctx`: right-hand aside, `width` wide, padding 24/22, gap 22.
pub fn ctx(id: &'static str, width: f32) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(width))
        .flex_none()
        .h_full()
        .border_l_1()
        .border_color(c(LINE))
        .overflow_y_scroll()
        .py(px(24.))
        .px(px(22.))
        .flex()
        .flex_col()
        .gap(px(22.))
}

/// `.kpi`: raised tile with a label, a big number and an optional line.
pub fn kpi(k: impl Into<SharedString>, v: impl Into<SharedString>, s: Option<SharedString>) -> Div {
    div()
        .flex_1()
        .flex_basis(px(0.))
        .min_w_0()
        .bg(c(RAI))
        .rounded(px(14.))
        .border_1()
        .border_color(gpui::transparent_black())
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .child(text(k, 13.5, MUTE))
        .child(
            text(v, 28., INK)
                .mt(px(4.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .when_some(s, |d, s| d.child(text(s, 13., MUTE).mt(px(2.))))
}

/// `.kpis`: a row of equal tiles, gap 12.
pub fn kpis(tiles: Vec<Div>) -> Div {
    div().flex().gap(px(12.)).children(tiles)
}

/// `.seg` with plain labels; `on` is highlighted. Clicking item `i` calls
/// `pick(view, i)`.
pub fn seg(
    id: &'static str,
    items: &[&'static str],
    on: usize,
    h: f32,
    cx: &mut Context<MainView>,
    pick: fn(&mut MainView, usize),
) -> Div {
    let mut s = div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(9.))
        .bg(c(SEG))
        .border_1()
        .border_color(c(LINE2));
    for (ix, label) in items.iter().enumerate() {
        let is_on = ix == on;
        s = s.child(
            div()
                .id((id, ix))
                .h(px(h))
                .px(px(12.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(is_on, |d| d.bg(c(HI)))
                .child(
                    text(*label, 14., if is_on { INK } else { MUTE })
                        .font_weight(FontWeight::MEDIUM),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    pick(this, ix);
                    cx.notify();
                })),
        );
    }
    s
}

/// `.tog`: 38×22 switch.
pub fn toggle(on: bool) -> Div {
    div()
        .w(px(38.))
        .h(px(22.))
        .flex_none()
        .rounded_full()
        .p(px(3.))
        .flex()
        .items_center()
        .bg(c(if on { INK } else { LINE2 }))
        .when(on, |d| d.justify_end())
        .child(
            div()
                .size(px(16.))
                .rounded_full()
                .bg(c(if on { 0x121211 } else { DIM })),
        )
}

/// A closed `<select>`: bordered box with the value and a chevron.
pub fn select_box(value: impl Into<SharedString>, w: f32) -> Div {
    div()
        .w(px(w))
        .h(px(36.))
        .flex_none()
        .px(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(SEG))
        .flex()
        .items_center()
        .child(text(value, 14., INK).flex_1().whitespace_nowrap())
        .child(icon("chevron-down", 12., INK2))
}

/// A centred message for a page with nothing to show yet.
pub fn empty(title: impl Into<SharedString>, body: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(text(title, 17., INK).font_weight(FontWeight::SEMIBOLD))
        .child(
            text(body, 14., MUTE)
                .max_w(px(460.))
                .text_center()
                .line_height(px(22.)),
        )
}

/// `$1.23`
pub fn usd(v: f64) -> String {
    format!("${v:.2}")
}

/// Local "HH:MM" for a unix timestamp.
pub fn hhmm(ts: i64) -> String {
    jiff::Timestamp::from_second(ts)
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// True for a plain `https://host/...` link: no other scheme, no spaces or
/// control characters, no credentials. PR URLs come from `gh` output, and
/// the OS opener would also launch `file:` and custom-scheme handlers.
pub fn is_web_url(u: &str) -> bool {
    let Some(rest) = u.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.contains('@') && u.chars().all(|c| c.is_ascii_graphic())
}

/// Open `u` in the browser if it passes [`is_web_url`]; ignore it otherwise.
pub fn open_web_url(u: &str, cx: &mut gpui::App) {
    if is_web_url(u) {
        cx.open_url(u);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_https_links_open() {
        assert!(is_web_url("https://github.com/acme/api/pull/12"));
        assert!(!is_web_url("http://github.com/acme/api/pull/12"));
        assert!(!is_web_url("file:///etc/passwd"));
        assert!(!is_web_url("vscode://x"));
        assert!(!is_web_url("https://user:pw@evil.example/x"));
        assert!(!is_web_url("https://github.com/a b"));
        assert!(!is_web_url("https:///x"));
    }
}
