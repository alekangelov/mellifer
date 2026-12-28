//! The app's settings, one row each in [`ALL`]. A row says what a setting is
//! called, what it may be and what it is until the user changes it; the
//! settings page, its search, "Reset" and the file all work from the rows. To
//! add one: a `Def`, a place in [`ALL`], and code that asks it.
//!
//! They are saved in `app-settings.json` in Mellifer's folder, only what was
//! changed. The user can edit that file while the app runs: [`poll`] takes it
//! over when it is saved. A file that can't be read changes nothing and is
//! not written over; a value that makes no sense is left out, and a key we
//! don't know (from a newer version) stays where it is.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, RwLock};
use std::time::SystemTime;

use serde_json::{Map, Value, json};

pub const FILE: &str = "app-settings.json";

/// The part of the settings page a setting is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    General,
    Looks,
    Terminal,
    Layout,
    Chats,
}

#[derive(Debug, Clone, Copy)]
pub enum Kind {
    /// On or off, and which at first.
    Bool(bool),
    /// One of these: as saved, as shown. Then the one at first.
    Choice(&'static [(&'static str, &'static str)], usize),
    /// From, to, step, at first, unit.
    Num(i64, i64, i64, i64, &'static str),
    /// A text that passes the check, and the one at first.
    Text(fn(&str) -> bool, &'static str),
    /// Which of these are left out: as saved, as shown. None at first.
    Hidden(&'static [(&'static str, &'static str)]),
}

pub struct Def {
    /// Its name in the file. Never change one.
    pub key: &'static str,
    pub group: Group,
    pub title: &'static str,
    pub about: &'static str,
    /// More words the search finds it by.
    pub words: &'static str,
    pub kind: Kind,
}

const fn def(
    key: &'static str,
    group: Group,
    title: &'static str,
    about: &'static str,
    words: &'static str,
    kind: Kind,
) -> Def {
    Def {
        key,
        group,
        title,
        about,
        words,
        kind,
    }
}

fn any(s: &str) -> bool {
    s.len() < 200 && !s.chars().any(char::is_control)
}

/// Any agent: it may come back once it is installed again.
fn agent(s: &str) -> bool {
    mellifer_core::Agent::parse(s).is_some()
}

fn colour(s: &str) -> bool {
    mellifer_ui::theme::parse_hex(s).is_some()
}

/// A model or effort ends up on a command line.
fn option(s: &str) -> bool {
    s.is_empty()
        || mellifer_core::session::ChatOptions {
            model: Some(s.into()),
            ..Default::default()
        }
        .check()
        .is_ok()
}

use Group::*;
use Kind::*;

// ------------------------------------------------------------ the settings

pub static LAUNCH: Def = def(
    "open_on_launch",
    General,
    "Open at start",
    "The page you see when you start the app.",
    "launch startup page",
    Choice(
        &[
            ("session", "Chats"),
            ("board", "Board"),
            ("project", "Project view"),
            ("goal", "Goals"),
            ("tasks", "Tasks"),
            ("review", "Review"),
            ("boxes", "Boxes"),
            ("usage", "Usage"),
        ],
        0,
    ),
);
pub static CLOSE: Def = def(
    "close_button",
    General,
    "Closing the window",
    "What runs in the background goes on either way.",
    "tray quit exit notification area dock hide",
    Choice(
        &[("hide", "Keeps the app ready"), ("quit", "Quits the app")],
        0,
    ),
);
pub static AUTOSTART: Def = def(
    "start_with_computer",
    General,
    "Start with Windows",
    "Opens Mellifer when you sign in.",
    "autostart boot login startup",
    Bool(false),
);
pub static LOOK: Def = def(
    "look_for_updates",
    General,
    "Look for new versions",
    "Once a day, and gets one that is there. It sends nothing about you.",
    "update upgrade version release download automatic",
    Bool(true),
);
pub static INSTALL: Def = def(
    "install_updates",
    General,
    "Install new versions",
    "Mellifer closes and opens again for it. Chats go on.",
    "update upgrade version automatic restart",
    Choice(
        &[
            ("click", "When I click"),
            ("quiet", "When I’m away and nobody is at work"),
        ],
        0,
    ),
);

pub static BACKGROUND: Def = def(
    "background",
    Looks,
    "Theme",
    "",
    "background dark light colour color black paper mode",
    Text(any, "Black"),
);
pub static ACCENT: Def = def(
    "accent",
    Looks,
    "Accent",
    "Pick one, or type any colour.",
    "highlight colour color honey",
    Text(colour, "#F5A524"),
);
pub static EFFECTS: Def = def(
    "effects",
    Looks,
    "Light effects",
    "The comb and the bees around the message box. They show what an agent is doing.",
    "glow aurora animation shimmer",
    Choice(&[("off", "Off"), ("calm", "Calm"), ("full", "Full")], 2),
);
pub static REDUCE_MOTION: Def = def(
    "reduce_motion",
    Looks,
    "Reduce motion",
    "Nothing slides, fades or runs around, in the chat or anywhere else.",
    "animation accessibility",
    Bool(false),
);
pub static ZOOM: Def = def(
    "zoom",
    Looks,
    "Size",
    "Makes everything in the window larger or smaller.",
    "zoom scale larger smaller",
    Num(70, 175, 5, 90, "%"),
);
pub static UI_FONT: Def = def(
    "interface_font",
    Looks,
    "Interface font",
    "",
    "typeface family inter sans",
    Text(any, ""),
);
pub static UI_TEXT: Def = def(
    "interface_text_size",
    Looks,
    "Interface text",
    "The size of text, not of buttons and pictures.",
    "font size larger smaller",
    Num(85, 125, 5, 100, "%"),
);
pub static CODE_FONT: Def = def(
    "code_font",
    Looks,
    "Code font",
    "In chats, files and changes.",
    "typeface family monospace jetbrains",
    Text(any, ""),
);
pub static CODE_TEXT: Def = def(
    "code_text_size",
    Looks,
    "Code text",
    "",
    "font size larger smaller monospace",
    Num(80, 140, 5, 100, "%"),
);
pub static DENSITY: Def = def(
    "density",
    Looks,
    "Spacing",
    "Compact fits more rows in lists and chats.",
    "density compact comfortable rows",
    Choice(&[("comfortable", "Comfortable"), ("compact", "Compact")], 0),
);
pub static CORNERS: Def = def(
    "corners",
    Looks,
    "Corners",
    "",
    "roundness round square radius",
    Choice(
        &[
            ("square", "Square"),
            ("slight", "Slight"),
            ("normal", "Normal"),
            ("round", "Round"),
        ],
        2,
    ),
);
pub static CHAT_WIDTH: Def = def(
    "chat_width",
    Looks,
    "Chat width",
    "How wide messages and the message box get.",
    "column narrow wide full",
    Choice(
        &[
            ("narrow", "Narrow"),
            ("normal", "Normal"),
            ("wide", "Wide"),
            ("full", "Full"),
        ],
        1,
    ),
);

pub static TERM_SCHEME: Def = def(
    "terminal_colours",
    Terminal,
    "Colours",
    "",
    "color scheme theme dracula solarized nord gruvbox iterm windows terminal import",
    Text(any, "Mellifer"),
);
pub static TERM_FONT: Def = def(
    "terminal_font",
    Terminal,
    "Font",
    "",
    "typeface family monospace nerd",
    Text(any, ""),
);
pub static TERM_SIZE: Def = def(
    "terminal_font_size",
    Terminal,
    "Font size",
    "",
    "text larger smaller",
    Num(9, 24, 1, 13, " px"),
);
pub static TERM_LINE: Def = def(
    "terminal_line_height",
    Terminal,
    "Line height",
    "",
    "spacing leading",
    Num(100, 200, 10, 140, "%"),
);
pub static TERM_CURSOR: Def = def(
    "terminal_cursor",
    Terminal,
    "Cursor",
    "A program can still show its own.",
    "caret block bar underline shape",
    Choice(
        &[
            ("block", "Block"),
            ("bar", "Bar"),
            ("underline", "Underline"),
        ],
        0,
    ),
);
pub static TERM_SCROLLBACK: Def = def(
    "terminal_scrollback",
    Terminal,
    "Lines kept",
    "How far back you can scroll. More lines take more memory.",
    "scrollback history buffer",
    Choice(
        &[
            ("1000", "1,000"),
            ("10000", "10,000"),
            ("50000", "50,000"),
            ("100000", "100,000"),
        ],
        1,
    ),
);
pub static TERM_COPY: Def = def(
    "terminal_copy_on_select",
    Terminal,
    "Copy what you select",
    "As soon as you let go of the mouse button.",
    "clipboard selection copy on select",
    Bool(false),
);
pub static TERM_SHELL: Def = def(
    "terminal_shell",
    Terminal,
    "Shell",
    "For new terminals on this PC.",
    "powershell cmd command prompt git bash wsl ubuntu",
    Text(any, ""),
);

pub static SIDEBAR_SIDE: Def = def(
    "sidebar_side",
    Layout,
    "Sidebar",
    "Which side of the window it is on.",
    "left right position",
    Choice(&[("left", "Left"), ("right", "Right")], 0),
);
pub static SIDEBAR_WIDTH: Def = def(
    "sidebar_width",
    Layout,
    "Sidebar width",
    "You can also drag its edge.",
    "narrow wide",
    Num(180, 440, 20, 248, " px"),
);
pub static SIDEBAR: Def = def(
    "sidebar",
    Layout,
    "Show the sidebar",
    "",
    "hide projects chats list",
    Bool(true),
);
pub static PANEL: Def = def(
    "panel",
    Layout,
    "Show files and changes beside a chat",
    "",
    "side panel inspector diff",
    Bool(false),
);
pub static TABS: Def = def(
    "tabs",
    Layout,
    "Tabs",
    "Compact ones show their name only while they are in front.",
    "compact full names",
    Choice(&[("full", "Full"), ("compact", "Compact")], 0),
);
pub static RAIL: Def = def(
    "rail_hidden",
    Layout,
    "Buttons at the edge",
    "Their pages stay in the search and on the keyboard.",
    "rail icons hide pages board tasks review ship boxes team usage access audit",
    Hidden(&[
        ("board", "Board"),
        ("search", "Search"),
        ("clock", "Schedules"),
        ("inbox", "Tasks"),
        ("review", "Review"),
        ("ship", "Ship"),
        ("boxes", "Boxes"),
        ("team", "Team"),
        ("usage", "Usage"),
        ("access", "Access"),
        ("audit", "Audit"),
    ]),
);
pub static STATUS: Def = def(
    "status_hidden",
    Layout,
    "Along the bottom",
    "",
    "status bar items hide cost ports working version",
    Hidden(&[
        ("bar", "The whole bar"),
        ("boxes", "Boxes"),
        ("working", "Working"),
        ("need", "Needs you"),
        ("ports", "Ports"),
        ("today", "Spent today"),
        ("service", "Version"),
    ]),
);

pub static SEND: Def = def(
    "send_with",
    Chats,
    "Send with",
    "The other one starts a new line.",
    "enter ctrl return newline key",
    Choice(&[("enter", "Enter"), ("mod_enter", MOD_ENTER)], 0),
);
const MOD_ENTER: &str = if cfg!(target_os = "macos") {
    "⌘ Enter"
} else {
    "Ctrl+Enter"
};
pub static AGENT: Def = def(
    "new_chat_agent",
    Chats,
    "Agent",
    "",
    "default claude codex new chat",
    Text(agent, "claude"),
);
pub static CLAUDE_MODEL: Def = def(
    "claude_model",
    Chats,
    "Model for Claude",
    "",
    "default opus sonnet haiku new chat",
    Text(option, ""),
);
pub static CLAUDE_EFFORT: Def = def(
    "claude_effort",
    Chats,
    "Effort for Claude",
    "",
    "default thinking new chat",
    Text(option, ""),
);
pub static CODEX_MODEL: Def = def(
    "codex_model",
    Chats,
    "Model for Codex",
    "",
    "default gpt new chat",
    Text(option, ""),
);
pub static CODEX_EFFORT: Def = def(
    "codex_effort",
    Chats,
    "Effort for Codex",
    "",
    "default reasoning new chat",
    Text(option, ""),
);
pub static MODE: Def = def(
    "new_chat_mode",
    Chats,
    "What it may do",
    "Can edit: works in the folder, and the agent decides what it asks you. Asks first: before \
     each change and command. Plan only: reads and answers. An agent that can't ask first only plans then. The phone's new chats follow this too.",
    "permission mode plan edit ask first allow new chat",
    Choice(
        &[
            ("edit", "Can edit"),
            ("ask", "Asks first"),
            ("plan", "Plan only"),
        ],
        0,
    ),
);
pub static TOOLS: Def = def(
    "tool_calls",
    Chats,
    "Tool calls",
    "Folded, several in a row are one line until you click it.",
    "fold collapse steps commands",
    Choice(&[("open", "One line each"), ("folded", "Folded")], 0),
);
pub static DIFF: Def = def(
    "changes_columns",
    Chats,
    "Changes",
    "Before and after beside each other, where there is room for both.",
    "diff review split unified side by side column",
    Choice(&[("one", "One column"), ("two", "Side by side")], 0),
);
pub static DIFF_WRAP: Def = def(
    "changes_wrap",
    Chats,
    "Wrap long lines in changes",
    "",
    "diff review",
    Bool(false),
);
pub static DIFF_SPACE: Def = def(
    "changes_ignore_space",
    Chats,
    "Leave out changes in spaces only",
    "",
    "diff review whitespace indentation ignore",
    Bool(false),
);
pub static WORKING: Def = def(
    "show_working",
    Chats,
    "Show what the agent is doing",
    "The line at the end of the chat while it works.",
    "thinking progress working line",
    Bool(true),
);
pub static NOTIFY: Def = def(
    "notifications",
    General,
    "Notifications",
    "When an answer ends or something needs you while you are in another window. A click opens it.",
    "toast desktop alert unread bell away",
    Bool(true),
);

pub static COST: Def = def(
    "show_cost",
    Chats,
    "Show what chats cost",
    "Budgets of crews are always shown.",
    "dollars money price spent usage",
    Bool(true),
);

/// Every setting, in the order of the settings page.
pub static ALL: &[&Def] = &[
    &LAUNCH,
    &CLOSE,
    &AUTOSTART,
    &NOTIFY,
    &LOOK,
    &INSTALL,
    &BACKGROUND,
    &ACCENT,
    &UI_FONT,
    &UI_TEXT,
    &CODE_FONT,
    &CODE_TEXT,
    &ZOOM,
    &DENSITY,
    &CORNERS,
    &CHAT_WIDTH,
    &EFFECTS,
    &REDUCE_MOTION,
    &TERM_SCHEME,
    &TERM_FONT,
    &TERM_SIZE,
    &TERM_LINE,
    &TERM_CURSOR,
    &TERM_SCROLLBACK,
    &TERM_COPY,
    &TERM_SHELL,
    &SIDEBAR_SIDE,
    &SIDEBAR_WIDTH,
    &SIDEBAR,
    &PANEL,
    &TABS,
    &RAIL,
    &STATUS,
    &AGENT,
    &CLAUDE_MODEL,
    &CLAUDE_EFFORT,
    &CODEX_MODEL,
    &CODEX_EFFORT,
    &MODE,
    &SEND,
    &TOOLS,
    &DIFF,
    &DIFF_WRAP,
    &DIFF_SPACE,
    &WORKING,
    &COST,
];

/// Themes the user made or imported.
pub const THEMES: &str = "themes";
/// Terminal colours the user imported.
pub const SCHEMES: &str = "terminal_schemes";

// ------------------------------------------------------------ their values

impl Kind {
    fn start(&self) -> Value {
        match self {
            Bool(b) => json!(b),
            Choice(all, ix) => json!(all[*ix].0),
            Num(_, _, _, n, _) => json!(n),
            Text(_, t) => json!(t),
            Hidden(_) => json!([]),
        }
    }

    /// Can a setting of this kind be `v`?
    fn takes(&self, v: &Value) -> bool {
        match self {
            Bool(_) => v.is_boolean(),
            Choice(all, _) => all.iter().any(|(k, _)| v.as_str() == Some(k)),
            Num(from, to, ..) => v.as_i64().is_some_and(|n| (*from..=*to).contains(&n)),
            Text(ok, _) => v.as_str().is_some_and(ok),
            // A name we don't know hides nothing.
            Hidden(_) => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
        }
    }
}

impl Def {
    /// Is it on this kind of computer?
    pub fn here(&self) -> bool {
        cfg!(windows)
            || !matches!(
                self.key,
                "start_with_computer" | "terminal_shell" | "notifications"
            )
    }

    pub fn value(&self) -> Value {
        let s = NOW.read().unwrap_or_else(|p| p.into_inner());
        s.good
            .as_ref()
            .and_then(|g| g.get(self.key).cloned())
            .unwrap_or_else(|| self.kind.start())
    }

    pub fn on(&self) -> bool {
        self.value().as_bool().unwrap_or(false)
    }

    pub fn text(&self) -> String {
        self.value().as_str().unwrap_or_default().to_string()
    }

    pub fn num(&self) -> i64 {
        self.value().as_i64().unwrap_or_default()
    }

    /// Which of a choice is picked.
    pub fn index(&self) -> usize {
        let v = self.value();
        match self.kind {
            Choice(all, ix) => all
                .iter()
                .position(|(k, _)| v.as_str() == Some(k))
                .unwrap_or(ix),
            _ => 0,
        }
    }

    pub fn is(&self, name: &str) -> bool {
        self.value().as_str() == Some(name)
    }

    /// Does the list say to leave `name` out?
    pub fn hides(&self, name: &str) -> bool {
        self.value()
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x == name))
    }

    pub fn changed(&self) -> bool {
        self.value() != self.kind.start()
    }

    /// Found by `q`, in lower case?
    pub fn matches(&self, q: &str) -> bool {
        let choices: String = match self.kind {
            Choice(all, _) | Hidden(all) => all.iter().map(|(_, l)| format!("{l} ")).collect(),
            _ => String::new(),
        };
        let all = format!("{} {} {} {choices}", self.title, self.about, self.words).to_lowercase();
        q.split_whitespace().all(|w| all.contains(w))
    }
}

/// What the file holds.
#[derive(Default)]
struct Store {
    /// All of it, also what we don't know or can't use.
    raw: Map<String, Value>,
    /// What we use.
    good: Option<HashMap<&'static str, Value>>,
}

static NOW: LazyLock<RwLock<Store>> = LazyLock::new(RwLock::default);

/// The settings a file with `raw` gives, and those that make no sense: they
/// stay what they were.
fn take(raw: Map<String, Value>, was: &Store) -> (Store, Vec<&'static Def>) {
    let mut good = HashMap::new();
    let mut bad = Vec::new();
    for d in ALL {
        match raw.get(d.key) {
            Some(v) if d.kind.takes(v) => {
                good.insert(d.key, v.clone());
            }
            Some(_) => {
                bad.push(*d);
                if let Some(v) = was.good.as_ref().and_then(|g| g.get(d.key)) {
                    good.insert(d.key, v.clone());
                }
            }
            None => {}
        }
    }
    let good = Some(good);
    (Store { raw, good }, bad)
}

fn parse(t: &str) -> Result<Map<String, Value>, String> {
    // Notepad may put a mark at the start.
    let t = t.trim_start_matches('\u{feff}');
    if t.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(t) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err("Your settings file must start with { and end with }.".into()),
        Err(e) => Err(format!(
            "Your settings file has a mistake in line {}.",
            e.line()
        )),
    }
}

// ------------------------------------------------------------ the file

#[derive(Default)]
struct Disk {
    /// None in the demo, which saves nothing.
    path: Option<PathBuf>,
    /// The file as we last read or wrote it.
    seen: Option<(SystemTime, u64)>,
    broken: Option<String>,
    /// It couldn't be read at all (another program has it open): try again.
    again: bool,
}

static DISK: Mutex<Option<Disk>> = Mutex::new(None);

fn disk() -> MutexGuard<'static, Option<Disk>> {
    DISK.lock().unwrap_or_else(|p| p.into_inner())
}

fn stamp(p: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// What [`poll`] found in the file.
#[derive(Default, Debug, PartialEq)]
pub struct News {
    /// Something to draw anew.
    pub changed: bool,
    /// What to tell the user, and whether it is about a mistake.
    pub say: Option<(String, bool)>,
}

impl Disk {
    fn poll(&mut self) -> News {
        let Some(p) = &self.path else {
            return News::default();
        };
        let now = stamp(p);
        if now == self.seen && !self.again {
            return News::default();
        }
        self.seen = now;
        let tried = std::mem::take(&mut self.again);
        let read = match std::fs::read_to_string(p) {
            Ok(t) => parse(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(e) => {
                self.again = true;
                if tried {
                    // It was said already.
                    return News::default();
                }
                Err(format!("Your settings file can't be read: {e}."))
            }
        };
        match read {
            Ok(raw) => {
                self.broken = None;
                let mut s = NOW.write().unwrap_or_else(|p| p.into_inner());
                let (new, bad) = take(raw, &s);
                let changed = new.good != s.good || new.raw != s.raw;
                *s = new;
                drop(s);
                if changed && bad.is_empty() {
                    self.keep();
                }
                let say = if let Some(d) = bad.first() {
                    let more = match bad.len() {
                        1 => String::new(),
                        n => format!(" and {} more", n - 1),
                    };
                    Some((
                        format!(
                            "“{}”{more} in your settings file makes no sense, so it stays as it was.",
                            d.key
                        ),
                        true,
                    ))
                } else {
                    changed.then(|| ("Settings updated from the file".to_string(), false))
                };
                News { changed, say }
            }
            Err(e) => {
                let say = format!("{e} Your settings stay as they were.");
                self.broken = Some(e);
                News {
                    changed: true,
                    say: Some((say, true)),
                }
            }
        }
    }

    fn write(&mut self) -> std::io::Result<()> {
        let Some(p) = &self.path else { return Ok(()) };
        let text = {
            let s = NOW.read().unwrap_or_else(|p| p.into_inner());
            format!("{:#}\n", Value::Object(s.raw.clone()))
        };
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        // In one step, so a crash leaves the old file.
        let tmp = p.with_extension("json.new");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, p)?;
        self.seen = stamp(p);
        self.keep();
        Ok(())
    }

    /// Where the last settings without a mistake are.
    fn last(&self) -> Option<PathBuf> {
        Some(self.path.as_ref()?.with_extension("last.json"))
    }

    /// Remember what is in use, for a start with a broken file. Going without
    /// is no trouble.
    fn keep(&self) {
        if let Some(p) = self.last() {
            let s = NOW.read().unwrap_or_else(|p| p.into_inner());
            let _ = std::fs::write(p, Value::Object(s.raw.clone()).to_string());
        }
    }
}

/// Read the settings of this Mellifer. Says so when the file is broken.
pub fn open(path: PathBuf) -> Option<String> {
    let mut d = Disk {
        path: Some(path),
        ..Disk::default()
    };
    d.poll();
    let broken = d.broken.clone();
    if broken.is_some()
        && let Some(t) = d.last().and_then(|p| std::fs::read_to_string(p).ok())
        && let Ok(raw) = parse(&t)
    {
        let mut s = NOW.write().unwrap_or_else(|p| p.into_inner());
        let (new, _) = take(raw, &s);
        *s = new;
    }
    *disk() = Some(d);
    broken.map(|e| format!("{e} Mellifer uses the settings from before."))
}

/// Has the user saved the file? Asks the disk for its time only.
pub fn poll() -> News {
    disk().as_mut().map(Disk::poll).unwrap_or_default()
}

/// Why the file can't be used.
pub fn broken() -> Option<String> {
    disk().as_ref()?.broken.clone()
}

/// Change the file's content with `f`, and save it. What the user wrote in it
/// meanwhile comes first.
fn edit(f: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
    let mut lock = disk();
    let d = lock.get_or_insert_with(Disk::default);
    d.poll();
    if let Some(e) = &d.broken {
        return Err(format!("{e} Nothing was saved."));
    }
    let before = {
        let mut s = NOW.write().unwrap_or_else(|p| p.into_inner());
        let mut raw = s.raw.clone();
        f(&mut raw);
        let (new, _) = take(raw, &s);
        std::mem::replace(&mut *s, new)
    };
    d.write().map_err(|e| {
        *NOW.write().unwrap_or_else(|p| p.into_inner()) = before;
        format!("Couldn't save your settings: {e}")
    })
}

/// Set `d`, and save it.
pub fn set(d: &Def, v: Value) -> Result<(), String> {
    if !d.kind.takes(&v) {
        return Err(format!("{} can't be {v}.", d.title));
    }
    edit(|m| {
        if v == d.kind.start() {
            m.remove(d.key);
        } else {
            m.insert(d.key.into(), v);
        }
    })
}

/// Set these back to how they were at first.
pub fn reset(defs: &[&Def]) -> Result<(), String> {
    edit(|m| {
        for d in defs {
            m.remove(d.key);
        }
    })
}

/// Something of the file that is no setting with a row of its own.
pub fn raw(key: &str) -> Option<Value> {
    let s = NOW.read().unwrap_or_else(|p| p.into_inner());
    s.raw.get(key).cloned()
}

pub fn set_raw(key: &str, v: Value) -> Result<(), String> {
    edit(|m| {
        m.insert(key.into(), v);
    })
}

/// Write every setting into the file, so all of them can be edited there.
/// Gives its path.
pub fn spell_out() -> Result<PathBuf, String> {
    // A broken file is opened as it is: the user wants to mend it.
    if broken().is_none() {
        edit(|m| {
            for d in ALL.iter().filter(|d| d.here()) {
                m.entry(d.key).or_insert_with(|| d.kind.start());
            }
        })?;
    }
    disk()
        .as_ref()
        .and_then(|d| d.path.clone())
        .ok_or_else(|| "The demo has no settings file".into())
}

/// Put a broken file aside and save the settings in use as a new one. Gives
/// the name of the old one.
pub fn start_over() -> Result<String, String> {
    let mut lock = disk();
    let Some(d) = lock.as_mut() else {
        return Err("There is no settings file".into());
    };
    let Some(p) = d.path.clone() else {
        return Err("There is no settings file".into());
    };
    let aside = p.with_extension("broken.json");
    let say = |e: std::io::Error| format!("Couldn't put the file aside: {e}");
    std::fs::rename(&p, &aside).map_err(say)?;
    d.broken = None;
    d.write().map_err(say)?;
    Ok(aside
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_sound() {
        let mut keys: Vec<_> = ALL.iter().map(|d| d.key).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), ALL.len());
        for d in ALL {
            assert!(d.kind.takes(&d.kind.start()), "{}", d.key);
            assert!(!d.kind.takes(&Value::Null), "{}", d.key);
            assert!(d.matches(&d.title.to_lowercase()));
            if let Num(from, to, step, at, _) = d.kind {
                assert!(from < to && step > 0 && (from..=to).contains(&at));
            }
        }
        assert!(CORNERS.matches("round corners"));
        assert!(TERM_SHELL.matches("wsl"));
        assert!(!TERM_SHELL.matches("accent"));
    }

    #[test]
    fn a_file_of_the_first_version_still_works() {
        let old = r##"{"accent": "#4C9AFF", "background": "Midnight", "open_on_launch": "boxes",
            "panel": true, "reduce_motion": true, "zoom": 100}"##;
        let (s, bad) = take(parse(old).unwrap(), &Store::default());
        assert!(bad.is_empty());
        let g = s.good.unwrap();
        assert_eq!(g["accent"], "#4C9AFF");
        assert_eq!(g["zoom"], 100);
        assert_eq!(g.len(), 6);
    }

    #[test]
    fn what_makes_no_sense_stays_as_it_was() {
        let (was, _) = take(parse(r#"{"zoom": 110}"#).unwrap(), &Store::default());
        let new = r#"{"zoom": 9000, "sidebar": "yes", "corners": "wavy", "later": [1]}"#;
        let (s, bad) = take(parse(new).unwrap(), &was);
        let bad: Vec<_> = bad.iter().map(|d| d.key).collect();
        assert_eq!(bad, ["zoom", "corners", "sidebar"]);
        // Kept in the file, not used.
        assert_eq!(s.raw["zoom"], 9000);
        assert_eq!(s.raw["later"], json!([1]));
        let g = s.good.unwrap();
        assert_eq!(g["zoom"], 110);
        assert!(!g.contains_key("sidebar"));
    }

    #[test]
    fn mistakes_name_their_line() {
        assert!(parse("").unwrap().is_empty());
        assert!(parse("\u{feff}{\"a\": 1}").is_ok());
        assert!(parse("[]").is_err());
        let e = parse("{\n  \"zoom\": 90,\n  \"accent\": \n}").unwrap_err();
        assert!(e.contains("line 4"), "{e}");
    }

    // One test: the settings are shared by the whole process.
    #[test]
    fn the_file_and_the_app_follow_each_other() {
        let dir = std::env::temp_dir().join(format!("mellifer-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("sub").join(FILE);
        let read = || parse(&std::fs::read_to_string(&p).unwrap()).unwrap();
        // The disk's clock is coarse; another length counts too.
        let save = |t: &str| std::fs::write(&p, t).unwrap();

        assert_eq!(open(p.clone()), None);
        assert_eq!((TABS.index(), COST.on(), ZOOM.num()), (0, true, 90));
        set(&TABS, json!("compact")).unwrap();
        assert!(TABS.is("compact") && TABS.changed());
        assert_eq!(poll(), News::default());
        assert!(set(&TABS, json!("huge")).is_err());

        // The user writes in the file, with something from a newer version.
        save(r#"{"tabs": "compact", "show_cost": false, "from_later": {"a": 1}}"#);
        let n = poll();
        assert!(n.changed && !n.say.unwrap().1);
        assert!(!COST.on());
        // What is saved from the app keeps it.
        save(r#"{"tabs": "compact", "show_cost": false, "from_later": {"a": 2}, "zoom": 100}"#);
        set(&RAIL, json!(["ship"])).unwrap();
        assert!(RAIL.hides("ship") && !RAIL.hides("boxes"));
        assert_eq!(ZOOM.num(), 100);
        assert_eq!(read()["from_later"]["a"], 2);
        // Back to the start means out of the file.
        reset(&[&TABS, &COST]).unwrap();
        assert!(COST.on() && !read().contains_key("tabs"));

        // A broken file changes nothing and is not written over.
        save("{\"zoom\": 150,");
        let n = poll();
        let (say, wrong) = n.say.unwrap();
        assert!(wrong && say.contains("line 1") && say.contains("stay as they were"));
        assert_eq!(ZOOM.num(), 100);
        assert!(
            set(&ZOOM, json!(120))
                .unwrap_err()
                .contains("Nothing was saved")
        );
        assert_eq!(ZOOM.num(), 100);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"zoom\": 150,");
        // Mended.
        save("{\"zoom\": 150}  ");
        assert!(poll().changed && broken().is_none());
        assert_eq!(ZOOM.num(), 150);
        // Or started over.
        save("nonsense");
        poll();
        assert!(broken().is_some());
        // The app started again meanwhile: still the settings from before.
        *NOW.write().unwrap() = Store::default();
        assert!(open(p.clone()).unwrap().contains("from before"));
        assert_eq!(ZOOM.num(), 150);
        assert_eq!(start_over().unwrap(), "app-settings.broken.json");
        assert_eq!(read()["zoom"], 150);
        assert!(broken().is_none());

        spell_out().unwrap();
        assert_eq!(read()["corners"], "normal");
        assert!(!CORNERS.changed());
        reset(ALL).unwrap();
        *disk() = None;
        *NOW.write().unwrap() = Store::default();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
