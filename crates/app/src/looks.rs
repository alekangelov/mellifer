//! Puts the settings to work: colours, fonts, sizes and the terminal. And the
//! themes the user makes, also as a file to pass on.

use gpui::{Context, Pixels};
use mellifer_core::SessionKind;
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_ui::theme::{self, Base, Look, parse_hex};
use mellifer_ui::{fx, px};
use serde_json::{Value, json};

use crate::view::MainView;
use crate::{prefs, schemes};

/// Theme files end in this.
pub const ENDING: &str = "mellifer-theme.json";

/// A theme of the user's.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub name: String,
    pub base: Base,
    pub accent: u32,
}

pub fn hex(col: u32) -> String {
    format!("#{col:06X}")
}

impl Theme {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "background": hex(self.base.bg),
            "surface": hex(self.base.rai),
            "text": hex(self.base.ink),
            "accent": hex(self.accent),
        })
    }

    fn from_json(v: &Value) -> Option<Theme> {
        let col = |k: &str| v[k].as_str().and_then(parse_hex);
        Some(Theme {
            name: schemes::name_of(v["name"].as_str()?)?,
            base: Base::made(col("background")?, col("surface")?, col("text")?),
            accent: col("accent")?,
        })
    }

    /// A theme file.
    pub fn import(text: &str) -> Result<Theme, String> {
        serde_json::from_str(&schemes::plain_json(text))
            .ok()
            .and_then(|v| Theme::from_json(&v))
            .ok_or_else(|| "That isn't a Mellifer theme.".into())
    }

    pub fn export(&self) -> String {
        format!("{:#}\n", self.to_json())
    }

    /// A file name for it that every system takes.
    pub fn file_name(&self) -> String {
        let n: String = self
            .name
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect();
        format!("{}.{ENDING}", n.trim_matches('-').to_lowercase())
    }
}

/// The user's own themes.
pub fn mine() -> Vec<Theme> {
    let saved = prefs::raw(prefs::THEMES);
    let saved = saved.as_ref().and_then(Value::as_array);
    saved
        .into_iter()
        .flatten()
        .filter_map(Theme::from_json)
        .collect()
}

pub fn is_preset(name: &str) -> bool {
    theme::presets().iter().any(|p| p.0 == name)
}

/// `name`, or `name 2` and so on while `taken` says it is.
pub fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let more = (2..).map(|n| format!("{name} {n}"));
    std::iter::once(name.to_string())
        .chain(more)
        .find(|n| !taken(n))
        .unwrap_or_default()
}

fn save_mine(all: &[Theme]) -> Result<(), String> {
    let all: Vec<Value> = all.iter().map(Theme::to_json).collect();
    prefs::set_raw(prefs::THEMES, json!(all))
}

/// Keep `t` and wear it. `instead` is the name of the one it was made from.
pub fn keep(mut t: Theme, instead: Option<&str>) -> Result<(), String> {
    let mut all = mine();
    let at = instead.and_then(|n| all.iter().position(|x| x.name == n));
    let others = |n: &str| {
        let mut rest = all.iter().enumerate().filter(|(i, _)| Some(*i) != at);
        is_preset(n) || rest.any(|(_, x)| x.name == n)
    };
    t.name = free_name(&t.name, others);
    match at {
        Some(i) => all[i] = t.clone(),
        None => all.push(t.clone()),
    }
    save_mine(&all)?;
    pick(&t.name)
}

pub fn remove(name: &str) -> Result<(), String> {
    let mut all = mine();
    all.retain(|t| t.name != name);
    save_mine(&all)?;
    if prefs::BACKGROUND.is(name) {
        prefs::reset(&[&prefs::BACKGROUND])?;
    }
    Ok(())
}

/// Wear the theme called `name`. One of the user's brings its accent.
pub fn pick(name: &str) -> Result<(), String> {
    prefs::set(&prefs::BACKGROUND, json!(name))?;
    match mine().iter().find(|t| t.name == name) {
        Some(t) if !is_preset(name) => prefs::set(&prefs::ACCENT, json!(hex(t.accent))),
        _ => Ok(()),
    }
}

/// The colours the settings say.
pub fn wanted() -> Look {
    let name = prefs::BACKGROUND.text();
    let base = theme::presets()
        .iter()
        .find(|p| p.0 == name)
        .map(|p| p.1)
        .or_else(|| mine().into_iter().find(|t| t.name == name).map(|t| t.base))
        .unwrap_or(theme::BLACK);
    let accent = parse_hex(&prefs::ACCENT.text()).unwrap_or(theme::ACCENTS[0].1);
    Look { accent, base }
}

/// Draw everything as the settings say, from the next frame on.
pub fn wear(cx: &mut gpui::App) {
    let some = |d: &prefs::Def| Some(d.text()).filter(|t| !t.is_empty());
    mellifer_ui::set_fonts(
        some(&prefs::UI_FONT).as_deref(),
        some(&prefs::CODE_FONT).as_deref(),
        some(&prefs::TERM_FONT).as_deref(),
    );
    mellifer_ui::set_zoom(prefs::ZOOM.num() as u32);
    mellifer_ui::set_scales(
        [0, 50, 100, 170][prefs::CORNERS.index()],
        [100, 86][prefs::DENSITY.index()],
        prefs::UI_TEXT.num() as u32,
        prefs::CODE_TEXT.num() as u32,
    );
    fx::set_strength(prefs::EFFECTS.index() as u8);
    theme::set_look(wanted());
    schemes::wear(&prefs::TERM_SCHEME.text());
    crate::term::settings_changed();
    crate::theme(cx);
    cx.refresh_windows();
}

/// `t`, "Shop · $0.12", without what it cost if the user doesn't want that.
pub fn cost(t: &str) -> String {
    match prefs::COST.on() {
        true => t.to_string(),
        false => without_cost(t),
    }
}

fn without_cost(t: &str) -> String {
    let left: Vec<&str> = t.split(" · ").filter(|p| !p.starts_with('$')).collect();
    match left.is_empty() {
        true => "Finished".into(),
        false => left.join(" · "),
    }
}

/// How wide a chat gets.
pub fn chat_width() -> Pixels {
    px([560., 640., 860., 4000.][prefs::CHAT_WIDTH.index()])
}

/// What a new chat with `kind` starts with.
pub fn chat_options(kind: SessionKind) -> ChatOptions {
    let (model, effort) = match kind {
        SessionKind::Claude => (Some(&prefs::CLAUDE_MODEL), Some(&prefs::CLAUDE_EFFORT)),
        SessionKind::Codex => (Some(&prefs::CODEX_MODEL), Some(&prefs::CODEX_EFFORT)),
        SessionKind::Terminal => return ChatOptions::default(),
        SessionKind::Other(_) => (None, None),
    };
    let some = |d: Option<&prefs::Def>| Some(d?.text()).filter(|t| !t.is_empty());
    let plans = kind.agent().is_none_or(|a| a.can().plan || !a.can().known);
    ChatOptions {
        model: some(model),
        effort: some(effort),
        mode: match ChatMode::parse(&prefs::MODE.text()).unwrap_or_default() {
            ChatMode::Plan if !plans => ChatMode::Edit,
            m => m,
        },
    }
}

pub fn chat_agent() -> SessionKind {
    mellifer_core::Agent::parse(&prefs::AGENT.text())
        .unwrap_or_default()
        .into()
}

impl MainView {
    /// After settings changed: draw and behave as they say now.
    pub(crate) fn follow_settings(&mut self, cx: &mut Context<Self>) {
        wear(cx);
        cx.notify();
    }

    /// Watch the settings file for what the user writes in it.
    pub(crate) fn watch_settings(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(700))
                    .await;
                let was = prefs::AGENT.text();
                let start = prefs::AUTOSTART.on();
                let news = prefs::poll();
                if !news.changed && news.say.is_none() {
                    // Dropping the view ends this.
                    if this.upgrade().is_none() {
                        break;
                    }
                    continue;
                }
                let alive = this.update(cx, |this, cx| {
                    if was != prefs::AGENT.text() {
                        this.chat_agent = chat_agent();
                    }
                    if start != prefs::AUTOSTART.on() {
                        crate::pages::settings::autostart(this);
                    }
                    match news.say {
                        Some((t, true)) => crate::toast::error(this, t),
                        Some((t, false)) => crate::toast::push(this, t),
                        None => {}
                    }
                    this.follow_settings(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_file_goes_out_and_comes_in() {
        let t = Theme {
            name: "Späte Sonne / 2".into(),
            base: Base::made(0x101820, 0x1A2430, 0xF0E9D8),
            accent: 0xFF8800,
        };
        assert_eq!(Theme::import(&t.export()).unwrap(), t);
        assert_eq!(t.file_name(), format!("späte-sonne---2.{ENDING}"));
        for bad in [
            "",
            "[]",
            r##"{"name": "x", "background": "#000"}"##,
            r##"{"name": " ", "background": "#000", "surface": "#111", "text": "#fff", "accent": "#fa0"}"##,
        ] {
            assert!(Theme::import(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn costs_can_be_left_out() {
        assert_eq!(without_cost("shop · $0.12"), "shop");
        assert_eq!(without_cost("$0.12"), "Finished");
        assert_eq!(
            without_cost("Hit the turn limit · $1"),
            "Hit the turn limit"
        );
    }

    #[test]
    fn names_are_used_once() {
        let taken = ["Black", "Black 2"];
        assert_eq!(free_name("Black", |n| taken.contains(&n)), "Black 3");
        assert_eq!(free_name("Mine", |n| taken.contains(&n)), "Mine");
        assert!(is_preset("Black") && !is_preset("Mine"));
    }

    #[test]
    fn new_chats_ask_for_nothing_unless_told() {
        for k in [SessionKind::Claude, SessionKind::Codex] {
            assert_eq!(chat_options(k), ChatOptions::default());
        }
    }
}
