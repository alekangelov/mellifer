//! Design tokens and shared GPUI pieces, matching `docs/prototype.html`
//! (see `docs/MOCKUP.md`). Every colour, size and radius here comes from the
//! prototype's CSS; change them there first.

use std::sync::OnceLock;

use gpui::{
    AnyElement, Div, FontWeight, Hsla, IntoElement, ParentElement, Rgba, SharedString, Styled, Svg,
    div, prelude::FluentBuilder, px, rgb, rgba, svg,
};

/// Colours of the default theme (`:root` in the prototype).
pub mod color {
    pub const BG: u32 = 0x0B0B0A;
    pub const PAN: u32 = 0x131312;
    pub const RAI: u32 = 0x1A1A19;
    pub const HI: u32 = 0x232321;
    pub const LINE: u32 = 0x262624;
    pub const LINE2: u32 = 0x323230;
    pub const INK: u32 = 0xF2F2EE;
    pub const INK2: u32 = 0xD4D4CE;
    pub const MUTE: u32 = 0xA8A8A2;
    pub const DIM: u32 = 0x8F8F89;
    pub const SAGE: u32 = 0xA7C9AE;
    pub const SAGEB: u32 = 0x1E2A21;
    pub const AMB: u32 = 0xF2F2EE;
    pub const AMBB: u32 = 0x242422;
    pub const RED: u32 = 0xE59C90;
    pub const REDB: u32 = 0x2C1A17;
    // One-off surfaces used by single components.
    pub const HOVER: u32 = 0x171716;
    pub const INSP: u32 = 0x111110;
    pub const KBD: u32 = 0x0E0E0D;
    pub const SEG: u32 = 0x0F0F0E;
    pub const WELL: u32 = 0x121211;
    pub const BORDER_STRONG: u32 = 0x4A4A46;
    pub const BORDER_HOLD: u32 = 0x55554F;
    pub const AVATAR: u32 = 0x2A2A28;
    pub const DOT_PAUSED: u32 = 0x5A5A55;
    pub const CARD_TOP: u32 = 0x1D1D1B;
    pub const AGENT_CLAUDE_BG: u32 = 0x3A2A22;
    pub const AGENT_CLAUDE_FG: u32 = 0xF0C8B4;
}

pub const SANS: &str = "Inter";
const MONO_WANTED: &str = "JetBrains Mono";
const MONO_FALLBACK: &str = "Menlo";

static MONO: OnceLock<&'static str> = OnceLock::new();

/// Pick the monospace family once, from the fonts this Mac has.
pub fn init_fonts(available: &[SharedString]) {
    let has = available.iter().any(|f| f.as_ref() == MONO_WANTED);
    let _ = MONO.set(if has { MONO_WANTED } else { MONO_FALLBACK });
}

/// The monospace family: JetBrains Mono when installed, else Menlo.
pub fn mono() -> &'static str {
    MONO.get().copied().unwrap_or(MONO_FALLBACK)
}

pub fn c(hex: u32) -> Rgba {
    rgb(hex)
}

/// `hex` at `alpha` (0..=1).
pub fn ca(hex: u32, alpha: f32) -> Rgba {
    rgba((hex << 8) | ((alpha.clamp(0.0, 1.0) * 255.0).round() as u32))
}

pub fn hsla(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Text in the UI face at `size` px with the prototype's 1.5 line height.
pub fn text(s: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .font_family(SANS)
        .text_size(px(size))
        .line_height(px((size * 1.5).round()))
        .text_color(c(color))
        .child(s.into())
}

/// Text in the monospace face.
pub fn mono_text(s: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .font_family(mono())
        .text_size(px(size))
        .line_height(px((size * 1.5).round()))
        .text_color(c(color))
        .child(s.into())
}

/// A stroke icon from `assets/icons/<name>.svg`, drawn in `color`.
pub fn icon(name: &str, size: f32, color: u32) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(c(color))
}

/// `<kbd>`: 12px mono, 20px tall, bordered.
pub fn kbd(label: impl Into<SharedString>) -> Div {
    kbd_colored(label, color::KBD, color::LINE2, color::MUTE)
}

pub fn kbd_colored(label: impl Into<SharedString>, bg: u32, border: u32, fg: u32) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(20.))
        .px(px(6.))
        .rounded(px(5.))
        .bg(c(bg))
        .border_1()
        .border_color(c(border))
        .font_family(mono())
        .text_size(px(12.))
        .line_height(px(12.))
        .text_color(c(fg))
        .whitespace_nowrap()
        .child(label.into())
}

/// Session status dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    Working,
    Needs,
    Red,
    Done,
    Paused,
}

pub fn dot(kind: Dot) -> AnyElement {
    let d = div().size(px(8.)).rounded_full().flex_none();
    match kind {
        Dot::Working => d.bg(c(color::SAGE)).into_any_element(),
        Dot::Red => d.bg(c(color::RED)).into_any_element(),
        Dot::Paused => d.bg(c(color::DOT_PAUSED)).into_any_element(),
        Dot::Done => d
            .border(px(1.6))
            .border_color(c(color::SAGE))
            .into_any_element(),
        // A 3px halo at 18% ink, like `box-shadow: 0 0 0 3px`.
        Dot::Needs => div()
            .size(px(14.))
            .m(px(-3.))
            .rounded_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .bg(ca(color::INK, 0.18))
            .child(div().size(px(8.)).rounded_full().bg(c(color::AMB)))
            .into_any_element(),
    }
}

/// Small rounded label (`.pill.p-amb`).
pub fn pill(label: impl Into<SharedString>) -> Div {
    div()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(c(color::AMBB))
        .font_family(SANS)
        .text_size(px(12.))
        .line_height(px(17.))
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
        .rounded(px(6.))
        .bg(c(color::RAI))
        .border_1()
        .border_color(c(color::LINE))
        .font_family(mono())
        .text_size(px(12.5))
        .line_height(px(17.))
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

/// `.btn.sm`: 30px high, 13px text.
pub fn button_sm(kind: BtnKind) -> Div {
    button(kind).h(px(30.)).px(px(11.)).text_size(px(13.))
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
        Tone::Sage => (color::SAGE, color::SAGEB),
        Tone::Amb => (color::AMB, color::AMBB),
        Tone::Red => (color::RED, color::REDB),
        Tone::Mute => (color::MUTE, color::RAI),
    };
    pill(label).text_color(c(fg)).bg(c(bg))
}

/// `.btn`: 36px, radius 9, 14px medium.
pub fn button(kind: BtnKind) -> Div {
    let b = div()
        .flex()
        .items_center()
        .gap(px(9.))
        .h(px(36.))
        .px(px(14.))
        .rounded(px(9.))
        .border_1()
        .font_family(SANS)
        .text_size(px(14.))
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
            .text_color(c(0x121211)),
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
        .font_family(SANS)
        .text_size(px(if size < 26. { 11. } else { 12. }))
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
        let a = ca(0xF2F2EE, 0.18);
        assert!((a.a - 46.0 / 255.0).abs() < 1e-3);
        assert!((a.r - 242.0 / 255.0).abs() < 1e-3);
    }

    #[test]
    fn mono_falls_back() {
        // Before init the fallback is used; init picks JetBrains Mono when present.
        init_fonts(&["JetBrains Mono".into()]);
        assert_eq!(mono(), "JetBrains Mono");
    }
}
