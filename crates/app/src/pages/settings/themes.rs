//! Settings › Looks: the themes on offer, making one's own, and themes as
//! files.

use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, PathPromptOptions, Rgba, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder,
};
use gpui_component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_component::input::{InputEvent, InputState};
use mellifer_ui::{
    BtnKind, Dot, c,
    color::*,
    dot, icon, px, raw, rd, text,
    theme::{self, ACCENTS, Base, Look, parse_hex},
};
use serde_json::json;

use super::btn_sm;
use super::rows::{change, done};
use crate::looks::{self, Theme, hex};
use crate::view::MainView;
use crate::{prefs, toast};

/// A theme being made.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    /// The user's theme it changes; `None` for a new one.
    from: Option<String>,
    /// Background, surfaces, text, accent.
    cols: [u32; 4],
}

impl Edit {
    fn look(&self) -> Look {
        let [bg, rai, ink, accent] = self.cols;
        Look {
            accent,
            base: Base::made(bg, rai, ink),
        }
    }
}

const PARTS: [(&str, &str); 4] = [
    ("Background", "Behind everything"),
    ("Surfaces", "Boxes, menus, code"),
    ("Text", "Greys are mixed from it"),
    ("Accent", "What is chosen or works"),
];

pub struct Inputs {
    name: Entity<InputState>,
    cols: [Entity<InputState>; 4],
    pick: [Entity<ColorPickerState>; 4],
}

impl Inputs {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Inputs {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let cols = PARTS.map(|_| cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB")));
        let pick = PARTS.map(|_| cx.new(|cx| ColorPickerState::new(window, cx)));
        for (ix, i) in cols.iter().enumerate() {
            cx.subscribe_in(i, window, move |v, state, ev: &InputEvent, window, cx| {
                if !matches!(ev, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    return;
                }
                let t = state.read(cx).value().to_string();
                // Three digits may still become six.
                let whole = t.trim().trim_start_matches('#').len() == 6;
                let done = matches!(ev, InputEvent::PressEnter { .. });
                if let Some(col) = parse_hex(&t).filter(|_| whole || done) {
                    set(v, ix, col, false, window, cx);
                }
            })
            .detach();
        }
        for (ix, p) in pick.iter().enumerate() {
            cx.subscribe_in(p, window, move |v, _, ev: &ColorPickerEvent, window, cx| {
                let ColorPickerEvent::Change(Some(col)) = ev else {
                    return;
                };
                set(v, ix, to_hex(Rgba::from(*col)), true, window, cx);
            })
            .detach();
        }
        Inputs { name, cols, pick }
    }

    pub fn all(&self) -> impl Iterator<Item = &Entity<InputState>> {
        std::iter::once(&self.name).chain(&self.cols)
    }
}

fn to_hex(col: Rgba) -> u32 {
    let ch = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    ch(col.r) << 16 | ch(col.g) << 8 | ch(col.b)
}

/// Give part `ix` of the theme being made a colour. Its text box and its
/// picker follow each other.
fn set(
    v: &mut MainView,
    ix: usize,
    col: u32,
    picked: bool,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let Some(e) = &mut v.pages.settings.theme_edit else {
        return;
    };
    if e.cols[ix] == col {
        return;
    }
    e.cols[ix] = col;
    if picked {
        let i = v.inputs.theme.cols[ix].clone();
        i.update(cx, |s, cx| s.set_value(hex(col), window, cx));
    } else {
        let p = v.inputs.theme.pick[ix].clone();
        p.update(cx, |s, cx| s.set_value(raw(col), window, cx));
    }
    cx.notify();
}

/// Start making a theme from the one in use.
fn edit(v: &mut MainView, from: Option<String>, window: &mut Window, cx: &mut Context<MainView>) {
    let l = theme::look();
    let cols = [l.base.bg, l.base.rai, l.base.ink, l.accent];
    let name = from.clone().unwrap_or_else(|| {
        let mine = looks::mine();
        looks::free_name("My theme", |n| mine.iter().any(|t| t.name == n))
    });
    v.pages.settings.theme_edit = Some(Edit { from, cols });
    let i = &v.inputs.theme;
    let (field, texts, picks) = (i.name.clone(), i.cols.clone(), i.pick.clone());
    field.update(cx, |s, cx| s.set_value(name, window, cx));
    for ((t, p), col) in texts.iter().zip(&picks).zip(cols) {
        t.update(cx, |s, cx| s.set_value(hex(col), window, cx));
        p.update(cx, |s, cx| s.set_value(raw(col), window, cx));
    }
    cx.notify();
}

fn keep(v: &mut MainView, cx: &mut Context<MainView>) {
    let Some(e) = v.pages.settings.theme_edit.clone() else {
        return;
    };
    let name = v.inputs.theme.name.read(cx).value().to_string();
    let Some(name) = crate::schemes::name_of(&name) else {
        toast::error(v, "Give your theme a name");
        cx.notify();
        return;
    };
    let l = e.look();
    let t = Theme {
        name,
        base: l.base,
        accent: l.accent,
    };
    let r = looks::keep(t, e.from.as_deref());
    if r.is_ok() {
        v.pages.settings.theme_edit = None;
    }
    done(v, r, cx);
}

// ------------------------------------------------------------ files

/// Ask for a file, read it and give its name (without the ending) and text to
/// `f`, whose answer is shown.
pub fn pick_file(
    window: &mut Window,
    cx: &mut Context<MainView>,
    f: impl FnOnce(&str, &str) -> Result<String, String> + 'static,
) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Import".into()),
    });
    cx.spawn_in(window, async move |this, cx| {
        let r = match picked.await {
            Ok(Ok(Some(p))) => match p.into_iter().next() {
                Some(p) => read(&p).and_then(|t| {
                    let stem = p.file_stem().unwrap_or_default().to_string_lossy();
                    f(&stem, &t)
                }),
                None => return,
            },
            Ok(Err(e)) => Err(format!("Couldn't open the file dialog: {e}")),
            _ => return,
        };
        let _ = this.update(cx, |v, cx| {
            match r {
                Ok(said) => toast::push(v, said),
                Err(e) => toast::error(v, e),
            }
            v.follow_settings(cx);
        });
    })
    .detach();
}

fn read(p: &std::path::Path) -> Result<String, String> {
    const MOST: u64 = 2_000_000;
    let say = |e: std::io::Error| format!("Couldn't read that file: {e}");
    if std::fs::metadata(p).map_err(say)?.len() > MOST {
        return Err("That file is too large for colours.".into());
    }
    std::fs::read_to_string(p).map_err(say)
}

fn export(window: &mut Window, cx: &mut Context<MainView>) {
    let l = looks::wanted();
    let t = Theme {
        name: prefs::BACKGROUND.text(),
        base: l.base,
        accent: l.accent,
    };
    let dir = mellifer_sys::user_home().unwrap_or_default();
    let to = cx.prompt_for_new_path(&dir, Some(&t.file_name()));
    cx.spawn_in(window, async move |this, cx| {
        let r = match to.await {
            Ok(Ok(Some(p))) => std::fs::write(&p, t.export())
                .map(|()| format!("Saved {}", mellifer_sys::tilde(&p)))
                .map_err(|e| format!("Couldn't save the theme: {e}")),
            Ok(Err(e)) => Err(format!("Couldn't open the file dialog: {e}")),
            _ => return,
        };
        let _ = this.update(cx, |v, cx| {
            match r {
                Ok(said) => toast::push(v, said),
                Err(e) => toast::error(v, e),
            }
            cx.notify();
        });
    })
    .detach();
}

// ------------------------------------------------------------ drawing

/// A theme to pick: its colours and name.
fn card(
    ix: usize,
    name: &str,
    base: &Base,
    accent: u32,
    on: bool,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let pick = name.to_string();
    let [bg, rai, line] = base.swatches();
    div()
        .id(("theme", ix))
        .w(px(116.))
        .p(px(4.))
        .rounded(rd(10.))
        .border_1()
        .border_color(c(if on { SAGE } else { LINE2 }))
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .child(
            div()
                .h(px(48.))
                .rounded(rd(6.))
                .border_1()
                .border_color(raw(line))
                .bg(raw(bg))
                .overflow_hidden()
                .flex()
                .child(div().w(px(26.)).h_full().bg(raw(rai)))
                .child(
                    div()
                        .flex_1()
                        .px(px(8.))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(5.))
                        .child(div().h(px(4.)).w(px(46.)).rounded(rd(2.)).bg(raw(base.ink)))
                        .child(div().h(px(4.)).w(px(30.)).rounded(rd(2.)).bg(raw(line)))
                        .child(div().h(px(4.)).w(px(18.)).rounded(rd(2.)).bg(raw(accent))),
                ),
        )
        .child(
            crate::view::clipped(text(name.to_string(), 12., if on { INK } else { MUTE }))
                .mt(px(3.))
                .text_center(),
        )
        .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
            v.pages.settings.theme_edit = None;
            let r = looks::pick(&pick);
            done(v, r, cx);
            super::show_accent(v, window, cx);
        }))
        .into_any_element()
}

pub fn picker(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let now = prefs::BACKGROUND.text();
    let accent = theme::look().accent;
    let group = |title: &'static str, cards: Vec<AnyElement>| {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(text(title, 12., DIM))
            .child(div().flex().flex_wrap().gap(px(8.)).children(cards))
    };
    let (mut dark, mut light) = (Vec::new(), Vec::new());
    for (ix, (name, base)) in theme::presets().iter().enumerate() {
        let el = card(ix, name, base, accent, now == *name, cx);
        match base.is_light() {
            true => light.push(el),
            false => dark.push(el),
        }
    }
    let mine = looks::mine();
    let own = mine.iter().any(|t| t.name == now);
    let yours: Vec<AnyElement> = mine
        .iter()
        .enumerate()
        .map(|(ix, t)| card(100 + ix, &t.name, &t.base, t.accent, now == t.name, cx))
        .collect();
    let button =
        |id: &'static str, label: &str| btn_sm(BtnKind::Default, label).id(id).cursor_pointer();
    let editing = v.pages.settings.theme_edit.is_some();
    let buttons = div()
        .flex()
        .gap(px(8.))
        .child(
            button("theme-new", "Make your own")
                .on_click(cx.listener(|v, _: &ClickEvent, window, cx| edit(v, None, window, cx))),
        )
        .when(own, |d| {
            let (from, gone) = (now.clone(), now.clone());
            d.child(button("theme-edit", "Edit").on_click(cx.listener(
                move |v, _: &ClickEvent, window, cx| edit(v, Some(from.clone()), window, cx),
            )))
            .child(button("theme-delete", "Delete").on_click(cx.listener(
                move |v, _: &ClickEvent, _, cx| {
                    let r = looks::remove(&gone);
                    done(v, r, cx);
                },
            )))
        })
        .child(button("theme-import", "Import").on_click(cx.listener(
            |_, _: &ClickEvent, window, cx| {
                pick_file(window, cx, |_, t| {
                    let t = Theme::import(t)?;
                    let said = format!("Imported {}", t.name);
                    looks::keep(t, None).map(|()| said)
                });
            },
        )))
        .child(
            button("theme-export", "Export")
                .on_click(cx.listener(|_, _: &ClickEvent, window, cx| export(window, cx))),
        );
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(group("Dark", dark))
        .child(group("Light", light))
        .when(!yours.is_empty(), |d| d.child(group("Yours", yours)))
        .when(!editing, |d| d.child(buttons))
        .children(
            v.pages
                .settings
                .theme_edit
                .as_ref()
                .map(|e| editor(v, e, cx)),
        )
        .into_any_element()
}

fn editor(v: &MainView, e: &Edit, cx: &mut Context<MainView>) -> Div {
    let look = e.look();
    let mut left = div()
        .w(px(300.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(crate::pages::text_box(v, &v.inputs.theme.name).h(px(30.)));
    for (ix, (title, about)) in PARTS.into_iter().enumerate() {
        left = left.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(text(title, 13., INK).font_weight(FontWeight::MEDIUM))
                        .child(text(about, 12., MUTE)),
                )
                .child(ColorPicker::new(&v.inputs.theme.pick[ix]).accessibility_label(title))
                .child(
                    crate::pages::text_box(v, &v.inputs.theme.cols[ix])
                        .w(px(92.))
                        .h(px(30.))
                        .flex_none(),
                ),
        );
    }
    let trouble = theme::trouble(&look);
    div()
        .p(px(14.))
        .rounded(rd(12.))
        .border_1()
        .border_color(c(LINE2))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(div().flex().gap(px(18.)).child(left).child(preview(&look)))
        .children(trouble.map(|t| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon("info", 14., RED))
                .child(text(t, 13., RED))
        }))
        .child(
            div()
                .flex()
                .gap(px(8.))
                .child(
                    btn_sm(BtnKind::Primary, "Save and use")
                        .id("theme-save")
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _: &ClickEvent, window, cx| {
                            keep(v, cx);
                            super::show_accent(v, window, cx);
                        })),
                )
                .child(
                    btn_sm(BtnKind::Ghost, "Cancel")
                        .id("theme-cancel")
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                            v.pages.settings.theme_edit = None;
                            cx.notify();
                        })),
                ),
        )
}

/// A small Mellifer in the colours of `look`.
fn preview(look: &Look) -> Div {
    let p = theme::Palette::new(*look);
    let col = |role: u32| raw(p.resolve(role));
    let t = |s: &'static str, size: f32, role: u32| {
        text(s, size, INK).text_color(col(role)).whitespace_nowrap()
    };
    let mut side = div()
        .w(px(118.))
        .flex_none()
        .border_r_1()
        .border_color(col(LINE))
        .p(px(8.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .overflow_hidden();
    for (ix, name) in ["Fix the login", "Write tests", "Release notes"]
        .into_iter()
        .enumerate()
    {
        side = side.child(
            div()
                .h(px(24.))
                .px(px(7.))
                .rounded(rd(6.))
                .flex()
                .items_center()
                .when(ix == 0, |d| d.bg(col(HI)))
                .child(t(name, 12., if ix == 0 { INK } else { INK2 })),
        );
    }
    side = side
        .child(div().flex_1())
        .child(t("3 chats · today", 11., DIM));
    let main = div()
        .flex_1()
        .min_w_0()
        .p(px(12.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div().flex().justify_end().child(
                div()
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(rd(9.))
                    .bg(col(HI))
                    .child(t("Why does it fail?", 13., INK)),
            ),
        )
        .child(t("The token had expired.", 13., INK2))
        .child(
            div()
                .flex()
                .gap(px(7.))
                .child(t("✓", 12., GOOD))
                .child(t("Bash", 12., INK2))
                .child(t("cargo test", 12., MUTE)),
        )
        .child(
            div()
                .flex()
                .gap(px(8.))
                .child(t("+ 12", 12., GREEN))
                .child(t("− 3", 12., RED))
                .child(t("src/login.rs", 12., SAGE)),
        )
        .child(div().flex_1())
        .child(
            div()
                .h(px(34.))
                .rounded(rd(9.))
                .bg(col(RAI))
                .border_1()
                .border_color(col(LINE2))
                .pl(px(10.))
                .pr(px(5.))
                .flex()
                .items_center()
                .child(t("Message Claude", 12., DIM).flex_1())
                .child(
                    div()
                        .px(px(9.))
                        .h(px(22.))
                        .rounded(rd(6.))
                        .bg(col(INK))
                        .flex()
                        .items_center()
                        .child(t("Send", 12., BG)),
                ),
        );
    div()
        .flex_1()
        .min_w_0()
        .h(px(236.))
        .rounded(rd(10.))
        .border_1()
        .border_color(col(LINE2))
        .bg(col(BG))
        .overflow_hidden()
        .flex()
        .child(side)
        .child(main)
}

/// The accents on offer, and a box for any other.
pub fn accents(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let now = theme::look().accent;
    let mut dots = div().flex().items_center().gap(px(2.));
    for (ix, (name, col)) in ACCENTS.iter().enumerate() {
        let (name, col) = (*name, *col);
        dots = dots.child(
            div()
                .id(("accent", ix))
                .size(px(28.))
                .rounded_full()
                .border_2()
                .border_color(if now == col {
                    c(INK)
                } else {
                    gpui::transparent_black().into()
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .tooltip(crate::view::tip(name))
                .child(
                    div()
                        .size(px(18.))
                        .rounded_full()
                        .bg(raw(col))
                        .hover(|s| s.opacity(0.8)),
                )
                .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                    change(v, &prefs::ACCENT, json!(hex(col)), cx);
                    super::show_accent(v, window, cx);
                })),
        );
    }
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .child(dot(Dot::Working))
        .child(dots)
        .child(
            crate::pages::text_box(v, &v.inputs.accent)
                .w(px(100.))
                .h(px(30.))
                .flex_none(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_go_through_the_picker_unchanged() {
        for col in [0x000000, 0xF5A524, 0x131316, 0xFFFFFF, 0x4C9AFF] {
            assert_eq!(to_hex(raw(col)), col);
            // The picker keeps them as hue, saturation, lightness.
            let there: gpui::Hsla = raw(col).into();
            assert_eq!(to_hex(Rgba::from(there)), col);
        }
    }
}
