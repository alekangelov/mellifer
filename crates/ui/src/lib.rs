//! Design tokens and shared GPUI pieces, matching `docs/prototype.html`
//! (see `docs/MOCKUP.md`). Every colour, size and radius here comes from the
//! prototype's CSS; change them there first.

pub mod fx;
pub mod glass;
pub mod motion;
pub mod theme;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, RwLock, RwLockReadGuard};

use gpui::{
    AnyElement, BoxShadow, Div, FontWeight, Hsla, IntoElement, ParentElement, Pixels, Rgba,
    SharedString, Styled, Svg, div, point, prelude::FluentBuilder, rgb, rgba, svg,
};

/// Per cent; the whole app is drawn at this size.
static ZOOM: AtomicU32 = AtomicU32::new(100);

/// How much larger than designed everything is drawn (1 is as designed).
pub fn zoom() -> f32 {
    ZOOM.load(Ordering::Relaxed) as f32 / 100.
}

pub fn set_zoom(percent: u32) {
    ZOOM.store(percent, Ordering::Relaxed);
}

/// A size from the design, at the current zoom. What was measured from the
/// window (bounds, the mouse) is real already: `gpui::px` is for that.
pub fn px(size: f32) -> Pixels {
    gpui::px(size * zoom())
}

/// The user's own scales, in per cent: corners, rows, text and code.
static ROUND: AtomicU32 = AtomicU32::new(100);
static DENSE: AtomicU32 = AtomicU32::new(100);
static TEXT: AtomicU32 = AtomicU32::new(100);
static CODE: AtomicU32 = AtomicU32::new(100);

fn part(of: &AtomicU32, size: f32) -> f32 {
    size * of.load(Ordering::Relaxed) as f32 / 100.
}

/// How round corners are, how tall rows and gaps, how large text and code.
pub fn set_scales(round: u32, dense: u32, text: u32, code: u32) {
    ROUND.store(round, Ordering::Relaxed);
    DENSE.store(dense, Ordering::Relaxed);
    TEXT.store(text, Ordering::Relaxed);
    CODE.store(code, Ordering::Relaxed);
}

/// The radius of a corner.
pub fn rd(size: f32) -> Pixels {
    px(part(&ROUND, size))
}

/// The height of a row in a list, or the space between rows.
pub fn dn(size: f32) -> Pixels {
    px(part(&DENSE, size))
}

/// The size or line height of text.
pub fn ts(size: f32) -> Pixels {
    px(part(&TEXT, size))
}

/// The size or line height of code.
pub fn cs(size: f32) -> Pixels {
    px(part(&CODE, size))
}

/// Colours by role, with their values in the default theme (`:root` in the
/// prototype). `c`, `ca` and `hsla` draw them in the user's theme (`theme`),
/// which tells the surfaces apart by value: no two may be the same.
pub mod color {
    pub const BG: u32 = 0x000000;
    pub const PAN: u32 = 0x000000;
    pub const RAI: u32 = 0x0D0D0D;
    pub const HI: u32 = 0x1B1B1B;
    pub const LINE: u32 = 0x1A1A1A;
    pub const LINE2: u32 = 0x282828;
    pub const INK: u32 = 0xF2F2F2;
    pub const INK2: u32 = 0xD0D0D0;
    pub const MUTE: u32 = 0x9A9A9A;
    /// The prototype's #808080, lifted until it can be read on a lit row too.
    pub const DIM: u32 = 0x868686;
    /// Healthy or done, whatever the accent is, and its background.
    pub const GOOD: u32 = 0x6CC58C;
    pub const GOODB: u32 = 0x15241A;
    /// The accent (`--sage`): what works, what is chosen. The user picks it,
    /// so these values are only names for `theme::resolve`.
    pub const SAGE: u32 = 0xA7C9AE;
    /// Its background, and its shades from dark to light.
    pub const SAGEB: u32 = 0x1E2A21;
    pub const SAGE_DEEP: u32 = 0x18211B;
    pub const SAGE_RING: u32 = 0x2E3B31;
    pub const SAGE_LINE: u32 = 0x3E5244;
    pub const SAGE_HI: u32 = 0xE4F0E6;
    /// Added lines and passed checks: green whatever the accent is.
    pub const GREEN: u32 = 0x3DD68C;
    pub const GREEN_INK: u32 = 0xA9EDCB;
    pub const AMB: u32 = 0xF2F2F2;
    pub const AMBB: u32 = 0x181818;
    pub const RED: u32 = 0xE59C90;
    pub const REDB: u32 = 0x2C1A17;
    // One-off surfaces used by single components.
    pub const HOVER: u32 = 0x0F0F0F;
    /// Menus and sheets, and the toast.
    pub const POP: u32 = 0x0E0E0E;
    pub const TOAST: u32 = 0x131313;
    pub const INSP: u32 = 0x000000;
    pub const KBD: u32 = 0x000000;
    pub const SEG: u32 = 0x000000;
    pub const WELL: u32 = 0x000000;
    pub const BORDER_STRONG: u32 = 0x494949;
    pub const BORDER_HOLD: u32 = 0x535353;
    pub const AVATAR: u32 = 0x1F1F1F;
    pub const DOT_PAUSED: u32 = 0x585858;
    /// Menus, the palette, toasts: whatever floats over the page.
    pub const FLOAT: u32 = 0x161616;
    pub const FLOAT_LINE: u32 = 0x333333;
    pub const CARD_TOP: u32 = 0x0F0F0F;
    /// Claude's own colour, for its mark only.
    pub const AGENT_CLAUDE: u32 = 0xD97757;
    pub const AGENT_CLAUDE_BG: u32 = 0x3A2A22;
    pub const AGENT_CLAUDE_FG: u32 = 0xF0C8B4;
}

const SANS: &str = "Inter";
/// Inter drawn for large sizes: titles and big numbers.
const DISPLAY: &str = "Inter Display";
const MONO_WANTED: &str = "JetBrains Mono";
const MONO_FALLBACK: &str = if cfg!(windows) { "Consolas" } else { "Menlo" };

/// The faces in use.
struct Faces {
    all: Vec<SharedString>,
    sans: &'static str,
    mono: &'static str,
    term: &'static str,
}

static FACES: RwLock<Faces> = RwLock::new(Faces {
    all: Vec::new(),
    sans: SANS,
    mono: MONO_FALLBACK,
    term: MONO_FALLBACK,
});

fn faces() -> RwLockReadGuard<'static, Faces> {
    FACES.read().unwrap_or_else(|p| p.into_inner())
}

/// Remember the fonts this computer has, and start with the app's own.
pub fn init_fonts(available: &[SharedString]) {
    let _ = ICON_FONT.set(icon_font(available));
    FACES.write().unwrap_or_else(|p| p.into_inner()).all = available.to_vec();
    set_fonts(None, None, None);
}

/// The fonts [`init_fonts`] was told of.
pub fn fonts() -> Vec<SharedString> {
    faces().all.clone()
}

/// Use these families for the interface, for code and for terminals. The
/// app's own stand in for one that is `None` or not installed; a terminal
/// follows the code font.
pub fn set_fonts(sans: Option<&str>, mono: Option<&str>, term: Option<&str>) {
    let mut f = FACES.write().unwrap_or_else(|p| p.into_inner());
    let has = |n: &str| f.all.iter().any(|x| x.as_ref() == n);
    let find = |n: Option<&str>| n.filter(|n| has(n)).map(kept);
    let own = if has(MONO_WANTED) {
        MONO_WANTED
    } else {
        MONO_FALLBACK
    };
    let mono = find(mono).unwrap_or(own);
    let (sans, term) = (find(sans).unwrap_or(SANS), find(term).unwrap_or(mono));
    (f.sans, f.mono, f.term) = (sans, mono, term);
}

/// `name` for as long as the app runs. Each is kept once.
fn kept(name: &str) -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(n) = names.iter().find(|n| **n == name) {
        return n;
    }
    let n: &'static str = Box::leak(name.into());
    names.push(n);
    n
}

static ICON_FONT: OnceLock<Option<String>> = OnceLock::new();

/// An installed Nerd Font, for the icons shell prompts print in a terminal.
pub fn terminal_icon_font() -> Option<&'static str> {
    ICON_FONT.get()?.as_deref()
}

fn icon_font(available: &[SharedString]) -> Option<String> {
    let find = |end: &str| available.iter().find(|f| f.ends_with(end));
    find("Nerd Font Mono")
        .or_else(|| find("Nerd Font"))
        .or_else(|| find(" NF"))
        .map(|f| f.to_string())
}

/// The interface's family: Inter unless the user picked another.
pub fn sans() -> &'static str {
    faces().sans
}

/// [`sans`] for titles and big numbers.
pub fn display() -> &'static str {
    match faces().sans {
        SANS => DISPLAY,
        own => own,
    }
}

/// The monospace family: JetBrains Mono unless the user picked another.
pub fn mono() -> &'static str {
    faces().mono
}

/// The family in terminals.
pub fn term_font() -> &'static str {
    faces().term
}

/// The black of a shadow, which needs less strength on a light background.
pub fn shade(alpha: f32) -> Hsla {
    let k = if theme::is_light() { 0.3 } else { 1. };
    gpui::hsla(0., 0., 0., alpha * k)
}

/// A role of [`color`], or any other `0xRRGGBB`, in the user's theme.
pub fn c(hex: u32) -> Rgba {
    rgb(theme::resolve(hex))
}

/// `hex` exactly, for colours that aren't ours: a terminal's, a swatch's.
pub fn raw(hex: u32) -> Rgba {
    rgb(hex)
}

/// `hex` at `alpha` (0..=1).
pub fn ca(hex: u32, alpha: f32) -> Rgba {
    rgba((theme::resolve(hex) << 8) | ((alpha.clamp(0.0, 1.0) * 255.0).round() as u32))
}

pub fn hsla(hex: u32) -> Hsla {
    c(hex).into()
}

/// Wording is written for a Mac, like the prototype; elsewhere it names this
/// kind of computer instead.
fn here(s: SharedString) -> SharedString {
    if cfg!(target_os = "macos") || !(s.contains("his Mac")) {
        return s;
    }
    let this = mellifer_sys::THIS_MACHINE;
    s.replace("this Mac", this)
        .replace("This Mac", &this.replacen('t', "T", 1))
        .into()
}

/// The command palette's shortcut.
pub const PALETTE_KEY: &str = if cfg!(target_os = "macos") {
    "⌘K"
} else {
    "Ctrl K"
};

/// The app has six text sizes, each with its line height. Callers name the
/// size the prototype has; it is drawn at the nearest of these.
fn step(size: f32) -> (f32, f32) {
    match size {
        s if s < 11.3 => (11., 14.),
        s if s <= 12. => (12., 16.),
        s if s <= 14. => (13., 20.),
        s if s <= 16. => (15., 24.),
        s if s <= 21. => (20., 26.),
        _ => (28., 32.),
    }
}

/// Text in the UI face.
pub fn text(s: impl Into<SharedString>, size: f32, color: u32) -> Div {
    let (size, line) = step(size);
    div()
        .font_family(if size >= 20. { display() } else { sans() })
        .text_size(ts(size))
        .line_height(ts(line))
        .text_color(c(color))
        .child(here(s.into()))
}

/// Text a machine wrote or reads: paths, commands, code. It looks larger than
/// the UI face, so it is drawn a size smaller.
pub fn mono_text(s: impl Into<SharedString>, size: f32, color: u32) -> Div {
    let (size, line) = step(size);
    div()
        .font_family(mono())
        .text_size(cs((size - 1.).max(11.)))
        .line_height(cs(line))
        .text_color(c(color))
        .child(here(s.into()))
}

/// Laid over a row or button under the mouse; it shows on any background.
pub fn hover() -> Rgba {
    ca(color::INK, 0.06)
}

/// The row that is picked.
pub fn selected() -> Rgba {
    ca(color::INK, 0.10)
}

/// While the mouse button is down.
pub fn pressed() -> Rgba {
    ca(color::INK, 0.14)
}

/// A surface that floats over the page: a menu, the palette, a toast.
pub fn float() -> Div {
    div()
        .child(fx::cover())
        .child(glass::pane(px(12.)).top_0().left_0().right_0().bottom_0())
        .bg(ca(color::FLOAT, 0.8))
        .border_1()
        .border_color(c(color::FLOAT_LINE))
        .rounded(rd(12.))
        .shadow(vec![BoxShadow {
            color: shade(0.7),
            offset: point(px(0.), px(16.)),
            blur_radius: px(48.),
            spread_radius: px(0.),
            inset: false,
        }])
}

/// A stroke icon from `assets/icons/<name>.svg`, drawn in `color`.
pub fn icon(name: &str, size: f32, color: u32) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(c(color))
}

/// A key cap: 18px tall, an outline only.
pub fn kbd(label: impl Into<SharedString>) -> Div {
    kbd_colored(label, color::KBD, color::LINE2, color::DIM)
}

pub fn kbd_colored(label: impl Into<SharedString>, bg: u32, border: u32, fg: u32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(18.))
        .px(px(5.))
        .rounded(rd(4.))
        .bg(c(bg))
        .border_1()
        .border_color(c(border))
        .font_family(sans())
        .font_weight(FontWeight::MEDIUM)
        .text_size(ts(11.))
        .line_height(ts(12.))
        .text_color(c(fg))
        .whitespace_nowrap()
        .child(label.into())
}

/// How a session is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    Working,
    Needs,
    Red,
    Done,
    Paused,
}

/// A cell of the comb, 10px high.
pub fn dot(kind: Dot) -> AnyElement {
    fx::cell(kind).into_any_element()
}

/// Small rounded label (`.pill.p-amb`).
pub fn pill(label: impl Into<SharedString>) -> Div {
    div()
        .px(px(8.))
        .py(px(2.))
        .rounded(rd(6.))
        .bg(c(color::AMBB))
        .font_family(sans())
        .text_size(ts(12.))
        .line_height(ts(17.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(color::AMB))
        .whitespace_nowrap()
        .child(label.into())
}

/// Mono chip with a hairline border (`.tag`).
pub fn tag(label: impl Into<SharedString>) -> Div {
    div()
        .px(px(8.))
        .py(px(1.))
        .rounded(rd(6.))
        .bg(c(color::RAI))
        .border_1()
        .border_color(c(color::LINE))
        .font_family(mono())
        .text_size(ts(11.))
        .line_height(ts(17.))
        .text_color(c(color::MUTE))
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(label.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Default,
    Ghost,
    Hold,
    /// `.btn.pri`: ink background, dark text.
    Primary,
}

/// A small button: 28px high.
pub fn button_sm(kind: BtnKind) -> Div {
    button(kind).h(px(28.)).px(px(10.))
}

/// Colour of a `.pill`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Sage,
    Amb,
    Red,
    Mute,
}

/// `.pill.p-sage` / `.p-amb` / `.p-red` / `.p-mute`.
pub fn pill_tone(label: impl Into<SharedString>, tone: Tone) -> Div {
    let (fg, bg) = match tone {
        Tone::Sage => (color::GOOD, color::GOODB),
        Tone::Amb => (color::AMB, color::AMBB),
        Tone::Red => (color::RED, color::REDB),
        Tone::Mute => (color::MUTE, color::RAI),
    };
    pill(label).text_color(c(fg)).bg(c(bg))
}

/// A button: 32px high, 13px medium.
pub fn button(kind: BtnKind) -> Div {
    let b = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(32.))
        .px(px(12.))
        .rounded(rd(8.))
        .border_1()
        .font_family(sans())
        .text_size(ts(13.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap();
    match kind {
        BtnKind::Default => b
            .bg(c(color::RAI))
            .border_color(c(color::LINE2))
            .text_color(c(color::INK)),
        BtnKind::Ghost => b
            .border_color(gpui::transparent_black())
            .text_color(c(color::MUTE)),
        BtnKind::Hold => b
            .bg(c(color::AMBB))
            .border_color(c(color::BORDER_HOLD))
            .text_color(c(color::INK)),
        BtnKind::Primary => b
            .bg(c(color::INK))
            .border_color(c(color::INK))
            .text_color(c(0x000000)),
    }
}

/// Circle avatar with initials.
pub fn avatar(initial: impl Into<SharedString>, size: f32, live: bool) -> Div {
    div()
        .size(px(size))
        .rounded_full()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .font_family(sans())
        .text_size(ts(if size < 26. { 11. } else { 12. }))
        .font_weight(FontWeight::SEMIBOLD)
        .when(live, |d| {
            d.bg(c(color::SAGE))
                .text_color(c(color::WELL))
                .border_2()
                .border_color(c(color::BG))
        })
        .when(!live, |d| d.bg(c(color::AVATAR)).text_color(c(color::INK)))
        .child(initial.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_colours() {
        let a = ca(0xF1F1F1, 0.18);
        assert!((a.a - 46.0 / 255.0).abs() < 1e-3);
        assert!((a.r - 241.0 / 255.0).abs() < 1e-3);
    }

    #[test]
    fn mono_falls_back() {
        // Before init the fallback is used; init picks JetBrains Mono when present.
        init_fonts(&["JetBrains Mono".into()]);
        assert_eq!(mono(), "JetBrains Mono");
        // A font that is gone is not asked for.
        let all = ["JetBrains Mono", "Georgia", "Courier"].map(SharedString::from);
        init_fonts(&all);
        set_fonts(Some("Georgia"), Some("Gone"), Some("Courier"));
        assert_eq!((sans(), display()), ("Georgia", "Georgia"));
        assert_eq!((mono(), term_font()), ("JetBrains Mono", "Courier"));
        set_fonts(None, None, None);
        assert_eq!((sans(), display()), ("Inter", "Inter Display"));
        assert_eq!(term_font(), "JetBrains Mono");
    }
}
