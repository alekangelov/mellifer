//! A row on the settings page for each setting of `prefs.rs`: its control,
//! what it does now, and "Reset" once it was changed.

use std::rc::Rc;
use std::sync::OnceLock;

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_core::SessionKind;
use mellifer_ui::{BtnKind, c, color::*, icon, px, raw, rd, text};
use serde_json::{Value, json};

use super::themes;
use super::{CTL_H, btn_sm, h2, h3, lead2, scard, size_buttons};
use crate::pages::{dropdown_owned, tnum, toggle};
use crate::prefs::{self, Def, Group, Kind};
use crate::view::MainView;
use crate::{looks, schemes, shells, toast};

/// Say what went wrong, or put the settings to work.
pub(super) fn done(v: &mut MainView, r: Result<(), String>, cx: &mut Context<MainView>) {
    if let Err(e) = r {
        toast::error(v, e);
    }
    v.follow_settings(cx);
}

/// Set `d` from its control.
pub(super) fn change(v: &mut MainView, d: &'static Def, to: Value, cx: &mut Context<MainView>) {
    let was = d.value();
    let mut r = prefs::set(d, to);
    if r.is_ok() && d.key == prefs::AUTOSTART.key && was != d.value() {
        r = super::autostart_now();
        if r.is_err() {
            let _ = prefs::set(d, was);
        }
    }
    after(v, &[d], cx);
    done(v, r, cx);
}

fn reset(v: &mut MainView, defs: &[&'static Def], cx: &mut Context<MainView>) {
    let start = prefs::AUTOSTART.on();
    let mut r = prefs::reset(defs);
    if r.is_ok() && start != prefs::AUTOSTART.on() {
        r = super::autostart_now();
    }
    after(v, defs, cx);
    done(v, r, cx);
}

/// What the window holds of its own.
fn after(v: &mut MainView, defs: &[&Def], cx: &mut Context<MainView>) {
    let has = |d: &Def| defs.iter().any(|x| x.key == d.key);
    if has(&prefs::AGENT) {
        v.chat_agent = looks::chat_agent();
    }
    let new = [
        &prefs::MODE,
        &prefs::CLAUDE_MODEL,
        &prefs::CLAUDE_EFFORT,
        &prefs::CODEX_MODEL,
        &prefs::CODEX_EFFORT,
    ];
    if new.into_iter().any(has) {
        v.comp.forget_fresh();
    }
    cx.notify();
}

// ------------------------------------------------------------ controls

/// One of a few, side by side.
fn choice(d: &'static Def, all: &'static [(&str, &str)], cx: &mut Context<MainView>) -> AnyElement {
    let on = d.index();
    let mut s = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(rd(8.))
        .bg(c(SEG))
        .border_1()
        .border_color(c(LINE2));
    for (ix, (key, label)) in all.iter().enumerate() {
        let sel = ix == on;
        s = s.child(
            div()
                .id((d.key, ix))
                .h(px(24.))
                .px(px(10.))
                .rounded(rd(6.))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(sel, |d| d.bg(mellifer_ui::selected()))
                .when(!sel, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                .child(
                    text(*label, 13., if sel { INK } else { MUTE })
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap(),
                )
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    change(v, d, json!(key), cx);
                })),
        );
    }
    s.into_any_element()
}

/// The next stop from `now` in steps of `step`.
fn next(now: i64, step: i64, up: bool, (from, to): (i64, i64)) -> i64 {
    let at = (now - from).div_euclid(step);
    let on = (now - from) % step == 0;
    let n = match (up, on) {
        (true, _) => at + 1,
        (false, true) => at - 1,
        (false, false) => at,
    };
    (from + n * step).clamp(from, to)
}

/// `−  100%  +`
fn number(d: &'static Def, cx: &mut Context<MainView>) -> AnyElement {
    let Kind::Num(from, to, step, _, unit) = d.kind else {
        return div().into_any_element();
    };
    let now = d.num();
    let b = |up: bool, cx: &mut Context<MainView>| {
        let to = next(now, step, up, (from, to));
        div()
            .id((d.key, usize::from(up)))
            .w(px(28.))
            .h_full()
            .rounded(rd(7.))
            .flex()
            .items_center()
            .justify_center()
            .when(to != now, |e| {
                e.cursor_pointer()
                    .hover(|s| s.bg(mellifer_ui::hover()))
                    .active(|s| s.bg(mellifer_ui::pressed()))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        change(v, d, json!(to), cx);
                    }))
            })
            .child(text(
                if up { "+" } else { "−" },
                13.,
                if to == now { DOT_PAUSED } else { INK2 },
            ))
    };
    div()
        .h(px(CTL_H))
        .rounded(rd(8.))
        .border_1()
        .border_color(c(LINE2))
        .flex()
        .flex_none()
        .items_center()
        .child(b(false, cx))
        .child(
            text(format!("{now}{unit}"), 13., INK2)
                .font_features(tnum())
                .w(px(56.))
                .text_center(),
        )
        .child(b(true, cx))
        .into_any_element()
}

/// Which of several are shown: the marked ones are.
fn names(d: &'static Def, all: &'static [(&str, &str)], cx: &mut Context<MainView>) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_wrap()
        .justify_end()
        .gap(px(6.))
        .max_w(px(430.));
    for (ix, (key, label)) in all.iter().enumerate() {
        let on = !d.hides(key);
        row = row.child(
            div()
                .id((d.key, ix))
                .h(px(26.))
                .pl(px(8.))
                .pr(px(10.))
                .rounded(rd(7.))
                .border_1()
                .border_color(c(if on { BORDER_STRONG } else { LINE2 }))
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(
                    div()
                        .w(px(11.))
                        .children(on.then(|| icon("check", 11., SAGE))),
                )
                .child(text(*label, 13., if on { INK } else { MUTE }))
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    let mut hidden: Vec<Value> = d.value().as_array().cloned().unwrap_or_default();
                    let n = hidden.len();
                    hidden.retain(|x| x != key);
                    if hidden.len() == n {
                        hidden.push(json!(key));
                    }
                    change(v, d, json!(hidden), cx);
                })),
        );
    }
    row.into_any_element()
}

/// A list of (as saved, as shown). What is saved but not in it stays in sight.
fn list(
    v: &MainView,
    d: &'static Def,
    mut all: Vec<(String, String)>,
    gone: &str,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let now = d.text();
    let on = all.iter().position(|a| a.0 == now).unwrap_or_else(|| {
        all.push((now.clone(), format!("{now}{gone}")));
        all.len() - 1
    });
    let labels = all.iter().map(|a| a.1.clone().into()).collect();
    let keys: Rc<Vec<String>> = Rc::new(all.into_iter().map(|a| a.0).collect());
    dropdown_owned(
        d.key,
        labels,
        on,
        (240., CTL_H),
        v,
        cx,
        Rc::new(move |v: &mut MainView, i| v.pages.settings.picked = Some((d, keys[i].clone()))),
    )
    .into_any_element()
}

/// Families whose letters are all as wide as each other, found out once.
static MONO: OnceLock<Vec<String>> = OnceLock::new();

pub(super) fn find_mono(cx: &mut Context<MainView>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let ts = cx.text_system().clone();
        cx.spawn(async move |this, cx| {
            // A few at a time: each has to be opened, on this thread.
            let mut found = Vec::new();
            for f in mellifer_ui::fonts() {
                if hidden_font(&f) {
                    continue;
                }
                let id = ts.resolve_font(&gpui::font(f.clone()));
                let w = |ch| {
                    let s = ts.advance(id, gpui::px(100.), ch).ok()?;
                    Some(f32::from(s.width))
                };
                if let (Some(a), Some(b), Some(m)) = (w('i'), w('W'), w('.'))
                    && a > 0.
                    && (a - b).abs() < 0.5
                    && (a - m).abs() < 0.5
                {
                    found.push(f.to_string());
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1))
                    .await;
            }
            let _ = MONO.set(found);
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    });
}

/// Fonts for upright Asian text and the system's own aren't for picking.
fn hidden_font(f: &str) -> bool {
    f.starts_with(['@', '.']) || f.is_empty()
}

fn fonts(own: &str, mono: bool) -> Vec<(String, String)> {
    let mut all: Vec<String> = if mono {
        MONO.get().cloned().unwrap_or_default()
    } else {
        let all = mellifer_ui::fonts();
        let all = all.iter().filter(|f| !hidden_font(f));
        all.map(|f| f.to_string()).collect()
    };
    all.sort_by_key(|f| f.to_lowercase());
    all.dedup();
    std::iter::once((String::new(), own.to_string()))
        .chain(all.into_iter().map(|f| (f.clone(), f)))
        .collect()
}

fn effort_label(e: &str) -> String {
    match e {
        "xhigh" => "Extra high".into(),
        _ => {
            let mut c = e.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

/// The models or efforts an agent offers, once it said so.
fn offered(v: &MainView, d: &Def) -> Vec<(String, String)> {
    let claude = d.key.starts_with("claude");
    let (kind, model) = match claude {
        true => (SessionKind::Claude, &prefs::CLAUDE_MODEL),
        false => (SessionKind::Codex, &prefs::CODEX_MODEL),
    };
    let mut out = vec![(String::new(), "The agent's default".to_string())];
    let Some(o) = v.any_offers(kind) else {
        return out;
    };
    if d.key.ends_with("model") {
        let named = o.models.iter().filter(|m| !m.id.is_empty());
        out.extend(named.map(|m| (m.id.clone(), m.name.clone())));
    } else {
        let model = model.text();
        let m = o.models.iter().find(|m| m.id == model);
        let m = m.or(o.models.first());
        out.extend(
            m.into_iter()
                .flat_map(|m| &m.efforts)
                .map(|e| (e.clone(), effort_label(e))),
        );
    }
    out
}

fn control(v: &MainView, d: &'static Def, cx: &mut Context<MainView>) -> AnyElement {
    match d.key {
        "zoom" => return size_buttons(cx).into_any_element(),
        "accent" => return themes::accents(v, cx).into_any_element(),
        "interface_font" => return list(v, d, fonts("Inter", false), " (not here)", cx),
        "code_font" => return list(v, d, fonts("JetBrains Mono", true), " (not here)", cx),
        "terminal_font" => {
            return list(v, d, fonts("Same as code", true), " (not here)", cx);
        }
        "terminal_shell" => return list(v, d, shells::all(), " (not here)", cx),
        "new_chat_agent" => {
            let on = crate::agents::able("", |c| c.chat);
            let all = on.into_iter();
            let all = all.map(|a| (a.as_str().into(), crate::agents::label(a).into()));
            return list(v, d, all.collect(), " (not here)", cx);
        }
        "claude_model" | "claude_effort" | "codex_model" | "codex_effort" => {
            return list(v, d, offered(v, d), "", cx);
        }
        _ => {}
    }
    match d.kind {
        Kind::Bool(_) => div()
            .id(d.key)
            .flex_none()
            .cursor_pointer()
            .child(toggle(d.on()))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                change(v, d, json!(!d.on()), cx);
            }))
            .into_any_element(),
        Kind::Choice(all, _) => choice(d, all, cx),
        Kind::Num(..) => number(d, cx),
        Kind::Hidden(all) => names(d, all, cx),
        Kind::Text(..) => div().into_any_element(),
    }
}

// ------------------------------------------------------------ rows

/// Title, what it does, its control. "Reset" is there once it was changed.
pub(super) fn row(v: &MainView, d: &'static Def, cx: &mut Context<MainView>) -> Div {
    let whole = match d.key {
        "background" => Some(themes::picker(v, cx)),
        "terminal_colours" => Some(schemes_picker(cx)),
        _ => None,
    };
    let title = text(d.title, 13., INK).font_weight(FontWeight::MEDIUM);
    let changed = d.changed().then(|| {
        div()
            .id((d.key, 99usize))
            .px(px(5.))
            .rounded(rd(5.))
            .cursor_pointer()
            .hover(|s| s.bg(mellifer_ui::hover()))
            .child(text("Reset", 12., MUTE))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| reset(v, &[d], cx)))
    });
    let head = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(title)
        .children(changed);
    if let Some(w) = whole {
        return div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .py(px(12.))
            .child(head)
            .child(w);
    }
    let ctl = control(v, d, cx);
    div()
        .flex()
        .items_center()
        .gap(px(24.))
        .py(mellifer_ui::dn(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(head)
                .when(!d.about.is_empty(), |e| {
                    e.child(text(d.about, 12., MUTE).line_height(px(18.)))
                }),
        )
        .child(ctl)
}

/// Name and picture of each terminal scheme, and "Import".
fn schemes_picker(cx: &mut Context<MainView>) -> AnyElement {
    let now = prefs::TERM_SCHEME.text();
    let mine: Vec<String> = schemes::imported().into_iter().map(|s| s.name).collect();
    let mut all = div().flex().flex_wrap().gap(px(8.));
    for (ix, s) in schemes::all().into_iter().enumerate() {
        let on = s.name == now;
        let name = s.name.clone();
        let mut dots = div().flex().gap(px(3.));
        for col in &s.ansi[1..7] {
            dots = dots.child(div().size(px(9.)).rounded(rd(2.)).bg(raw(*col)));
        }
        let own = mine.contains(&s.name);
        let gone = s.name.clone();
        all = all.child(
            div()
                .id(("scheme", ix))
                .group("scheme")
                .w(px(148.))
                .p(px(4.))
                .rounded(rd(10.))
                .border_1()
                .border_color(c(if on { SAGE } else { LINE2 }))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(
                    div()
                        .h(px(44.))
                        .px(px(9.))
                        .rounded(rd(6.))
                        .bg(raw(s.bg))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(5.))
                        .child(
                            div()
                                .font_family(mellifer_ui::term_font())
                                .text_size(px(12.))
                                .line_height(px(14.))
                                .text_color(raw(s.fg))
                                .child("~ $ git log"),
                        )
                        .child(dots),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(4.))
                        .pt(px(3.))
                        .child(
                            crate::view::clipped(text(
                                s.name.clone(),
                                12.,
                                if on { INK } else { MUTE },
                            ))
                            .flex_1(),
                        )
                        .when(own, |d| {
                            d.child(
                                div()
                                    .id("gone")
                                    .tooltip(crate::view::tip("Remove"))
                                    .child(icon("close", 10., MUTE))
                                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        let r = drop_scheme(&gone);
                                        done(v, r, cx);
                                    })),
                            )
                        }),
                )
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    change(v, &prefs::TERM_SCHEME, json!(name), cx);
                })),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(all)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    btn_sm(BtnKind::Default, "Import colours")
                        .id("scheme-import")
                        .cursor_pointer()
                        .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                            themes::pick_file(window, cx, |file, t| {
                                let found = schemes::import(file, t)?;
                                add_schemes(found)
                            });
                        })),
                )
                .child(text(
                    "A Windows Terminal scheme or settings file, or an iTerm colour file.",
                    12.,
                    MUTE,
                )),
        )
        .into_any_element()
}

/// Keep imported schemes and use the first of them. One with a name we have
/// takes its place.
fn add_schemes(found: Vec<schemes::Scheme>) -> Result<String, String> {
    let mut all = schemes::imported();
    all.retain(|s| found.iter().all(|f| f.name != s.name));
    let first = found.first().map(|s| s.name.clone()).unwrap_or_default();
    let n = found.len();
    all.extend(found);
    save_schemes(&all)?;
    prefs::set(&prefs::TERM_SCHEME, json!(first))?;
    Ok(match n {
        1 => format!("Imported {first}"),
        n => format!("Imported {n} colour schemes"),
    })
}

fn save_schemes(all: &[schemes::Scheme]) -> Result<(), String> {
    let all: Vec<Value> = all.iter().map(|s| s.to_json()).collect();
    prefs::set_raw(prefs::SCHEMES, json!(all))
}

fn drop_scheme(name: &str) -> Result<(), String> {
    let mut all = schemes::imported();
    all.retain(|s| s.name != name);
    save_schemes(&all)?;
    match prefs::TERM_SCHEME.is(name) {
        true => prefs::reset(&[&prefs::TERM_SCHEME]),
        false => Ok(()),
    }
}

// ------------------------------------------------------------ sections

/// The cards of a section: a heading, and its rows.
type Card = (&'static str, &'static [&'static Def]);

static GENERAL: &[Card] = &[
    (
        "",
        &[
            &prefs::LAUNCH,
            &prefs::CLOSE,
            &prefs::AUTOSTART,
            &prefs::NOTIFY,
        ],
    ),
    (UPDATES, &[&prefs::LOOK, &prefs::INSTALL]),
];
/// This card also says how the updates are.
const UPDATES: &str = "Updates";
static LOOKS: &[Card] = &[
    ("", &[&prefs::BACKGROUND, &prefs::ACCENT]),
    (
        "Text",
        &[
            &prefs::UI_FONT,
            &prefs::UI_TEXT,
            &prefs::CODE_FONT,
            &prefs::CODE_TEXT,
        ],
    ),
    (
        "Size and shape",
        &[
            &prefs::ZOOM,
            &prefs::DENSITY,
            &prefs::CORNERS,
            &prefs::CHAT_WIDTH,
        ],
    ),
    ("Motion", &[&prefs::EFFECTS, &prefs::REDUCE_MOTION]),
];
static TERMINAL: &[Card] = &[
    ("", &[&prefs::TERM_SCHEME]),
    (
        "Text",
        &[
            &prefs::TERM_FONT,
            &prefs::TERM_SIZE,
            &prefs::TERM_LINE,
            &prefs::TERM_CURSOR,
        ],
    ),
    (
        "Behaviour",
        &[
            &prefs::TERM_SHELL,
            &prefs::TERM_COPY,
            &prefs::TERM_SCROLLBACK,
        ],
    ),
];
static LAYOUT: &[Card] = &[
    (
        "Sidebar",
        &[&prefs::SIDEBAR, &prefs::SIDEBAR_SIDE, &prefs::SIDEBAR_WIDTH],
    ),
    ("Around the chat", &[&prefs::TABS, &prefs::PANEL]),
    ("What is shown", &[&prefs::RAIL, &prefs::STATUS]),
];
static CHATS: &[Card] = &[
    (
        "New chats",
        &[
            &prefs::AGENT,
            &prefs::CLAUDE_MODEL,
            &prefs::CLAUDE_EFFORT,
            &prefs::CODEX_MODEL,
            &prefs::CODEX_EFFORT,
            &prefs::MODE,
        ],
    ),
    (
        "In a chat",
        &[&prefs::SEND, &prefs::TOOLS, &prefs::WORKING, &prefs::COST],
    ),
    (
        "Changes",
        &[&prefs::DIFF, &prefs::DIFF_WRAP, &prefs::DIFF_SPACE],
    ),
];

fn cards(g: Group) -> &'static [Card] {
    match g {
        Group::General => GENERAL,
        Group::Looks => LOOKS,
        Group::Terminal => TERMINAL,
        Group::Layout => LAYOUT,
        Group::Chats => CHATS,
    }
}

/// The section of a group, all of it from [`prefs::ALL`].
pub(super) fn section(
    v: &MainView,
    g: Group,
    title: &'static str,
    lead: &'static str,
    cx: &mut Context<MainView>,
) -> Div {
    let changed: Vec<&'static Def> = prefs::ALL
        .iter()
        .copied()
        .filter(|d| d.group == g && d.here() && d.changed())
        .collect();
    let mut out = div().flex().flex_col().child(
        div()
            .flex()
            .items_start()
            .child(div().flex_1().child(h2(title)).child(lead2(lead)))
            .when(!changed.is_empty(), |d| {
                d.child(
                    btn_sm(BtnKind::Ghost, "Reset all of these")
                        .id("reset-group")
                        .cursor_pointer()
                        .hover(|s| s.bg(mellifer_ui::hover()))
                        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                            reset(v, &changed, cx);
                        })),
                )
            }),
    );
    for (title, defs) in cards(g) {
        if !title.is_empty() {
            out = out.child(h3(*title));
        }
        let mut rows: Vec<Div> = defs
            .iter()
            .filter(|d| d.here())
            .map(|d| row(v, d, cx))
            .collect();
        if *title == UPDATES {
            rows.insert(0, crate::updates::row(v, cx));
            rows.extend(crate::updates::more(v, cx));
        }
        out = out.child(scard(rows));
    }
    out
}

/// The settings that match the search.
pub(super) fn found(q: &str) -> Vec<&'static Def> {
    let all = prefs::ALL.iter().copied();
    all.filter(|d| d.here() && d.matches(q)).collect()
}

pub(super) fn results(v: &MainView, defs: &[&'static Def], cx: &mut Context<MainView>) -> Div {
    let mut out = div().flex().flex_col();
    for (g, name) in [
        (Group::General, "General"),
        (Group::Looks, "Looks"),
        (Group::Terminal, "Terminal"),
        (Group::Layout, "Layout"),
        (Group::Chats, "Chats"),
    ] {
        let rows: Vec<Div> = defs
            .iter()
            .filter(|d| d.group == g)
            .map(|d| row(v, d, cx))
            .collect();
        if !rows.is_empty() {
            out = out.child(h3(SharedString::from(name))).child(scard(rows));
        }
    }
    out
}

/// Above every section while the settings file has a mistake.
pub(super) fn broken(cx: &mut Context<MainView>) -> Option<Div> {
    let why = prefs::broken()?;
    Some(
        div()
            .mb(px(18.))
            .px(px(16.))
            .py(px(12.))
            .rounded(rd(12.))
            .bg(c(REDB))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(text(why, 13., INK).font_weight(FontWeight::MEDIUM))
                    .child(text(
                        "Mellifer goes on with the settings it had. Changes here can't be saved until it is mended.",
                        12.,
                        INK2,
                    )),
            )
            .child(
                btn_sm(BtnKind::Default, "Open file")
                    .id("broken-open")
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| open_file(v, cx))),
            )
            .child(
                btn_sm(BtnKind::Default, "Start a new file")
                    .id("broken-new")
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                        match prefs::start_over() {
                            Ok(old) => toast::push(v, format!("The old one is kept as {old}")),
                            Err(e) => toast::error(v, e),
                        }
                        cx.notify();
                    })),
            ),
    )
}

/// All settings as text, in the user's editor.
pub(super) fn open_file(v: &mut MainView, cx: &mut Context<MainView>) {
    match prefs::spell_out() {
        Ok(p) => cx.open_with_system(&p),
        Err(e) => toast::error(v, e),
    }
    cx.notify();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_has_a_row() {
        let groups = [
            Group::General,
            Group::Looks,
            Group::Terminal,
            Group::Layout,
            Group::Chats,
        ];
        let mut shown: Vec<&str> = Vec::new();
        for g in groups {
            for d in cards(g).iter().flat_map(|c| c.1) {
                assert_eq!(d.group, g, "{}", d.key);
                shown.push(d.key);
            }
        }
        shown.sort();
        let mut all: Vec<&str> = prefs::ALL.iter().map(|d| d.key).collect();
        all.sort();
        assert_eq!(shown, all);
    }

    #[test]
    fn numbers_step_to_round_values() {
        assert_eq!(next(248, 20, true, (180, 440)), 260);
        assert_eq!(next(248, 20, false, (180, 440)), 240);
        assert_eq!(next(260, 20, false, (180, 440)), 240);
        assert_eq!(next(440, 20, true, (180, 440)), 440);
        assert_eq!(next(9, 1, false, (9, 24)), 9);
    }

    #[test]
    fn the_search_finds_single_settings() {
        let keys = |q: &str| -> Vec<&str> { found(q).iter().map(|d| d.key).collect() };
        assert_eq!(keys("scrollback"), ["terminal_scrollback"]);
        assert_eq!(keys("cost"), ["status_hidden", "show_cost"]);
        assert!(keys("font").len() >= 4);
        assert!(keys("zzz").is_empty());
    }

    #[test]
    fn efforts_read_well() {
        assert_eq!(effort_label("low"), "Low");
        assert_eq!(effort_label("xhigh"), "Extra high");
    }
}
