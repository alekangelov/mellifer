//! Every key of the app, in one table. [`ALL`] says what a key does, where
//! it works and what it is called; the same rows bind the keys, fill the
//! shortcuts sheet, Settings › Keyboard shortcuts and the palette. To add
//! one, add a line to [`ALL`].
//!
//! The user can change any of them (`pages/shortcuts.rs`). What they changed
//! is in `keys.json` in Mellifer's folder, by the command's `id`.
//!
//! [`press`] gets a key before anything else on screen does, so where a key
//! works is decided here, by [`Chord::reaches`]: a letter by itself only while
//! nobody types, and what a shell or a text box needs stays with it.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{Context, Focusable, Keystroke, Window};
use mellifer_core::SessionKind;
use mellifer_protocol::agents::Means;

use crate::context::{open_at_top, places_here};
use crate::layout::Zone;
use crate::overlay::Overlay;
use crate::pages::changes::{self, Do};
use crate::pages::settings::{toggle_panel, zoom_by};
use crate::pages::{Page, shortcuts};
use crate::term_find;
use crate::view::MainView;

/// Where a command's keys work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Any,
    /// Also while a sheet or the palette is open.
    Over,
    /// Typing in a terminal. It goes before the shell and the other commands.
    Terminal,
    /// A file is open in front.
    File,
    /// The Review page.
    Review,
    /// Reading what an agent changed.
    Changes,
}

type Run = fn(&mut MainView, &mut Window, &mut Context<MainView>);

pub struct Cmd {
    /// What `keys.json` calls it. Never change one.
    pub id: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    /// Its keys: `"mod+k, mod+shift+p"`. `mod` is ⌘ on a Mac, else Ctrl. Two
    /// after each other are pressed one by one: `"g c"`.
    keys: &'static str,
    pub icon: &'static str,
    /// More words the palette finds it by.
    pub words: &'static str,
    when: When,
    /// Can it be done now? The palette leaves it out otherwise, and the key
    /// goes to what has the keyboard.
    ready: fn(&MainView) -> bool,
    /// Without a crew there is nothing it could show.
    crew: bool,
    pub palette: bool,
    pub run: Run,
}

/// A command. Its keys work wherever they can, see [`Chord::reaches`].
const fn cmd(
    id: &'static str,
    group: &'static str,
    label: &'static str,
    keys: &'static str,
    run: Run,
) -> Cmd {
    Cmd {
        id,
        group,
        label,
        keys,
        icon: "keyboard",
        words: "",
        when: When::Any,
        ready: |_| true,
        crew: false,
        palette: true,
        run,
    }
}

impl Cmd {
    const fn when(mut self, when: When) -> Self {
        self.when = when;
        self
    }

    const fn ready(mut self, ready: fn(&MainView) -> bool) -> Self {
        self.ready = ready;
        self
    }

    const fn icon(mut self, icon: &'static str) -> Self {
        self.icon = icon;
        self
    }

    const fn words(mut self, words: &'static str) -> Self {
        self.words = words;
        self
    }

    const fn crew(mut self) -> Self {
        self.crew = true;
        self
    }

    /// Not in the palette: it has it another way, or it makes no sense there.
    const fn unlisted(mut self) -> Self {
        self.palette = false;
        self
    }

    /// Is it something this user has? Crew pages are hidden without a crew.
    pub fn shown(&self, v: &MainView) -> bool {
        !self.crew || !v.crewless()
    }

    pub fn can_run(&self, v: &MainView) -> bool {
        self.shown(v) && (self.ready)(v)
    }
}

const GENERAL: &str = "Everywhere";
const CHATS: &str = "Chats";
const PANES: &str = "Tabs and panes";
const TERM: &str = "In a terminal";
const FILES: &str = "In an open file";
const GO: &str = "Go to";
const REVIEW: &str = "Review";
const CHANGES: &str = "Reading changes";

const MAC: bool = cfg!(target_os = "macos");
const COPY: &str = if MAC {
    "mod+c"
} else if cfg!(windows) {
    // Like Windows' own terminal: it still interrupts with nothing selected.
    "ctrl+c, ctrl+shift+c"
} else {
    "ctrl+shift+c"
};
const PASTE: &str = if MAC {
    "mod+v"
} else {
    "ctrl+v, ctrl+shift+v, shift+insert"
};

/// Yes, yes from now on, no. On a Mac Option alone types letters.
const ASK: [&str; 3] = if MAC {
    ["mod+alt+y", "mod+alt+a", "mod+alt+n"]
} else {
    ["alt+y", "alt+a", "alt+n"]
};

/// The table. Default keys may not clash; a test looks.
#[rustfmt::skip]
pub const ALL: &[Cmd] = &[
    cmd("palette", GENERAL, "Search and run", "mod+k, mod+shift+p", toggle_palette).when(When::Over).unlisted(),
    cmd("help", GENERAL, "Keyboard shortcuts", "?", toggle_help).when(When::Over).words("keys help").unlisted(),
    cmd("settings", GENERAL, "Settings", "mod+comma, g comma", |v, _, cx| v.go(Page::Settings, cx)).icon("settings").unlisted(),
    cmd("zoom.in", GENERAL, "Larger", "mod+=, mod+shift+=", |v, _, cx| zoom_by(v, 1, cx)).when(When::Over).words("zoom in bigger text size"),
    cmd("zoom.out", GENERAL, "Smaller", "mod+-, mod+shift+-", |v, _, cx| zoom_by(v, -1, cx)).when(When::Over).words("zoom out text size"),
    cmd("zoom.reset", GENERAL, "Usual size", "mod+0", |v, _, cx| zoom_by(v, 0, cx)).when(When::Over).words("zoom reset text size"),
    cmd("sidebar", GENERAL, "Show or hide the sidebar", "mod+b", toggle_sidebar).ready(live).icon("panel-right"),
    cmd("panel", GENERAL, "Show or hide files and changes", "mod+shift+e", |v, _, cx| toggle_panel(v, cx)).ready(|v| live(v) && v.panel_optional()).icon("sidebar-right").words("side panel inspector diff"),
    cmd("folder.open", GENERAL, "Open a folder", "mod+o", |v, w, cx| v.open_folder(None, None, w, cx)).ready(live).icon("folder").words("project directory").unlisted(),

    cmd("chat.search", CHATS, "Search in all chats", "mod+shift+f", crate::pages::search::open).ready(live).icon("search").words("find text history"),
    cmd("chat.earlier", CHATS, "Earlier chats of Claude and Codex", "g e", |v, _, cx| crate::pages::earlier::open(v, None, cx)).ready(live).icon("clock").words("history import old sessions resume bring in take out"),
    cmd("start", GENERAL, "Getting started", "g n", |v, _, cx| v.go(Page::Start, cx)).ready(live).icon("checklist").words("install sign in agents find projects sample import first steps welcome"),
    cmd("chat.new", CHATS, "New chat", "c, mod+n", new_chat).icon("sessions").unlisted(),
    cmd("chat.write", CHATS, "Write a message", "mod+l, mod+shift+l", write).ready(live).icon("pencil").words("focus message box composer"),
    cmd("chat.stop", CHATS, "Stop the answer", "mod+.", stop).ready(|v| working(v).is_some()).icon("stop").words("cancel interrupt agent"),
    cmd("ask.once", CHATS, "Allow once what the agent asks", ASK[0], |v, _, cx| v.answer_by_key(Means::Once, cx)).ready(asked).icon("check").words("permission yes approve accept question"),
    cmd("ask.always", CHATS, "Allow it for this chat", ASK[1], |v, _, cx| v.answer_by_key(Means::Always, cx)).ready(asked).icon("check").words("permission yes approve always question"),
    cmd("ask.no", CHATS, "Don't allow what the agent asks", ASK[2], |v, _, cx| v.answer_by_key(Means::No, cx)).ready(asked).icon("close").words("permission no deny reject question"),
    cmd("chat.next", CHATS, "Next chat", "alt+down", |v, w, cx| step_chat(v, 1, w, cx)).icon("chevron-down"),
    cmd("chat.prev", CHATS, "Previous chat", "alt+up", |v, w, cx| step_chat(v, -1, w, cx)).icon("chevron-up"),
    cmd("inbox", CHATS, "Inbox: all that needs you", "i, mod+shift+i", crate::inbox::open).when(When::Over).ready(live).icon("inbox").words("unread notifications waiting"),
    cmd("chat.need", CHATS, "Next one that needs you", "n, mod+shift+n", |v, _, cx| v.next_need(cx)).unlisted(),
    cmd("chat.send_to", CHATS, "Send this chat to a box", "mod+shift+b", |v, _, cx| open_at_top(v, places_here(v), cx)).ready(|v| !places_here(v).is_empty()).icon("server").words("move bring back computer ssh"),
    cmd("terminal.new", CHATS, "New terminal", "mod+shift+t", |v, w, cx| v.new_terminal_here(w, cx)).ready(live).icon("terminal").unlisted(),

    cmd("tab.new", PANES, "New tab", "mod+t", |v, w, cx| v.new_tab(w, cx)).ready(on_session).icon("plus"),
    cmd("tab.close", PANES, "Close the tab", "mod+w, mod+shift+w", close).ready(on_session).icon("close"),
    cmd("tab.next", PANES, "Next tab", "ctrl+tab", |v, w, cx| v.step_tab(1, w, cx)).ready(on_session).icon("chevron-right"),
    cmd("tab.prev", PANES, "Previous tab", "ctrl+shift+tab", |v, w, cx| v.step_tab(-1, w, cx)).ready(on_session).icon("back"),
    cmd("tab.nth", PANES, "Go to a tab by its place", "mod+1-9", |v, w, cx| v.nth_tab(v.keys.digit, w, cx)).ready(on_session).unlisted(),
    cmd("split.right", PANES, "Split right", "mod+\\, mod+shift+d", |v, _, cx| v.split_pane(Zone::Right, cx)).ready(on_session).icon("split").words("pane divide"),
    cmd("split.down", PANES, "Split down", "mod+shift+\\", |v, _, cx| v.split_pane(Zone::Bottom, cx)).ready(on_session).icon("split-down").words("pane divide"),
    cmd("pane.left", PANES, "Pane to the left", "mod+alt+left", |v, w, cx| v.step_pane(Zone::Left, w, cx)).ready(on_session).icon("split").words("focus"),
    cmd("pane.right", PANES, "Pane to the right", "mod+alt+right", |v, w, cx| v.step_pane(Zone::Right, w, cx)).ready(on_session).icon("split").words("focus"),
    cmd("pane.up", PANES, "Pane above", "mod+alt+up", |v, w, cx| v.step_pane(Zone::Top, w, cx)).ready(on_session).icon("split-down").words("focus"),
    cmd("pane.down", PANES, "Pane below", "mod+alt+down", |v, w, cx| v.step_pane(Zone::Bottom, w, cx)).ready(on_session).icon("split-down").words("focus"),

    cmd("term.find", TERM, "Find in the terminal", "mod+f", term_find::find_open).when(When::Terminal).ready(term_find::terminal_in_front).icon("search").words("search scrollback"),
    cmd("term.copy", TERM, "Copy what is selected", COPY, term_find::term_copy).when(When::Terminal).ready(term_find::terminal_selected).unlisted(),
    cmd("term.paste", TERM, "Paste", PASTE, term_find::term_paste).when(When::Terminal).ready(term_find::terminal_in_front).unlisted(),
    cmd("term.up", TERM, "Scroll up a page", "shift+pageup", |v, _, cx| term_find::term_page(v, true, cx)).when(When::Terminal).ready(term_find::terminal_in_front).unlisted(),
    cmd("term.down", TERM, "Scroll down a page", "shift+pagedown", |v, _, cx| term_find::term_page(v, false, cx)).when(When::Terminal).ready(term_find::terminal_in_front).unlisted(),

    cmd("file.save", FILES, "Save", "mod+s", |v, w, cx| editor_key(v, "s", w, cx)).when(When::File).ready(crate::editor::visible).icon("check").words("file write"),

    cmd("changes.open", CHANGES, "Read the changes", "d, mod+shift+g", |v, _, cx| changes::open(v, cx)).ready(changes::here).icon("diff").words("diff review files lines what it changed"),
    cmd("changes.beside", CHANGES, "Read the changes beside the chat", "shift+d", |v, _, cx| changes::open_beside(v, cx)).ready(changes::here).icon("diff").words("diff review pane split"),
    cmd("changes.ship", CHANGES, "Commit, push and open a pull request", "shift+p", changes::open_ship).ready(changes::here).icon("arrow-up").words("pull request pr github push ship merge"),
    cmd("changes.next", CHANGES, "Next part", "j", |v, w, cx| changes::press(v, Do::Next, w, cx)).when(When::Changes).unlisted(),
    cmd("changes.prev", CHANGES, "Previous part", "k", |v, w, cx| changes::press(v, Do::Prev, w, cx)).when(When::Changes).unlisted(),
    cmd("changes.next_file", CHANGES, "Next file", "shift+j", |v, w, cx| changes::press(v, Do::NextFile, w, cx)).when(When::Changes).unlisted(),
    cmd("changes.prev_file", CHANGES, "Previous file", "shift+k", |v, w, cx| changes::press(v, Do::PrevFile, w, cx)).when(When::Changes).unlisted(),
    cmd("changes.seen", CHANGES, "Read, on to the next part", "space", |v, w, cx| changes::press(v, Do::Seen, w, cx)).when(When::Changes).icon("check").words("seen viewed done"),
    cmd("changes.comment", CHANGES, "Comment on this part", "m", |v, w, cx| changes::press(v, Do::Comment, w, cx)).when(When::Changes).icon("pencil").words("remark note"),
    cmd("changes.send", CHANGES, "Send the comments", "shift+s", |v, w, cx| changes::press(v, Do::Send, w, cx)).when(When::Changes).icon("arrow-up").words("agent submit review"),
    cmd("changes.undo", CHANGES, "Take back this part", "u", |v, w, cx| changes::press(v, Do::Undo, w, cx)).when(When::Changes).icon("back").words("undo revert discard hunk"),
    cmd("changes.undo_file", CHANGES, "Take back this file", "shift+u", |v, w, cx| changes::press(v, Do::UndoFile, w, cx)).when(When::Changes).icon("back").words("undo revert discard"),
    cmd("changes.why", CHANGES, "Why: the step that wrote it", "y", |v, w, cx| changes::press(v, Do::Why, w, cx)).when(When::Changes).icon("sessions").words("reason chat jump"),
    cmd("changes.more", CHANGES, "Show more lines around it", "e", |v, w, cx| changes::press(v, Do::Unfold, w, cx)).when(When::Changes).unlisted(),
    cmd("changes.file", CHANGES, "Open this file", "o", |v, w, cx| changes::press(v, Do::OpenFile, w, cx)).when(When::Changes).icon("file").words("editor"),
    cmd("changes.two", CHANGES, "One column or side by side", "t", |v, w, cx| changes::press(v, Do::Two, w, cx)).when(When::Changes).icon("split").words("split unified diff columns"),
    cmd("changes.wrap", CHANGES, "Wrap long lines", "w", |v, w, cx| changes::press(v, Do::Wrap, w, cx)).when(When::Changes).words("diff"),
    cmd("changes.down", CHANGES, "Scroll down", "down", |v, w, cx| changes::press(v, Do::Down, w, cx)).when(When::Changes).unlisted(),
    cmd("changes.up", CHANGES, "Scroll up", "up", |v, w, cx| changes::press(v, Do::Up, w, cx)).when(When::Changes).unlisted(),
    cmd("changes.page_down", CHANGES, "Scroll down a page", "pagedown", |v, w, cx| changes::press(v, Do::PageDown, w, cx)).when(When::Changes).unlisted(),
    cmd("changes.page_up", CHANGES, "Scroll up a page", "pageup", |v, w, cx| changes::press(v, Do::PageUp, w, cx)).when(When::Changes).unlisted(),

    cmd("go.session", GO, "Sessions", "g c", |v, _, cx| v.go(Page::Session, cx)).icon("sessions").unlisted(),
    cmd("go.board", GO, "Board", "g k", |v, _, cx| v.go(Page::Board, cx)).ready(live).icon("board").words("kanban lanes overview all chats goals"),
    cmd("go.boxes", GO, "Boxes", "g b", |v, _, cx| v.go(Page::Boxes, cx)).icon("boxes").unlisted(),
    cmd("go.usage", GO, "Usage", "g u", |v, _, cx| v.go(Page::Usage, cx)).icon("usage").unlisted(),
    cmd("go.prompts", GO, "Prompts", "g m", |v, _, cx| v.go(Page::Prompts, cx)).ready(live).icon("pencil").words("saved templates"),
    cmd("go.schedules", GO, "Schedules", "g h", |v, _, cx| v.go(Page::Schedules, cx)).ready(live).icon("clock").words("repeat every day cron timer"),
    cmd("go.team", GO, "Crews", "g t", |v, _, cx| v.go(Page::Team, cx)).icon("team").unlisted(),
    cmd("go.project", GO, "Project view", "g p", |v, _, cx| v.go(Page::Project, cx)).crew().icon("layers").unlisted(),
    cmd("go.goals", GO, "Goals", "g o", |v, _, cx| v.go(Page::Goal, cx)).crew().icon("checklist").unlisted(),
    cmd("go.swarm", GO, "Swarm", "g w", |v, _, cx| v.go(Page::Swarm, cx)).crew().icon("swarm").unlisted(),
    cmd("go.tasks", GO, "Tasks", "g i", |v, _, cx| v.go(Page::Tasks, cx)).crew().icon("inbox").unlisted(),
    cmd("go.review", GO, "Review", "g r", |v, _, cx| v.go(Page::Review, cx)).crew().icon("review").unlisted(),
    cmd("go.ship", GO, "Ship", "g s", |v, _, cx| v.go(Page::Ship, cx)).crew().icon("ship").unlisted(),
    cmd("go.access", GO, "Access", "g a", |v, _, cx| v.go(Page::Access, cx)).crew().icon("access").unlisted(),
    cmd("go.audit", GO, "Audit log", "g l", |v, _, cx| v.go(Page::Audit, cx)).crew().icon("audit").unlisted(),
    cmd("go.view", GO, "Next agent view", "v", next_view).ready(|v| v.page.is_agent_view()).crew().unlisted(),

    cmd("review.prev", REVIEW, "Previous goal", "left", |v, _, cx| review_key(v, "left", cx)).when(When::Review).crew().unlisted(),
    cmd("review.next", REVIEW, "Next goal", "right", |v, _, cx| review_key(v, "right", cx)).when(When::Review).crew().unlisted(),
    cmd("review.open", REVIEW, "Open every change", "up", |v, _, cx| review_key(v, "up", cx)).when(When::Review).crew().unlisted(),
    cmd("review.up", REVIEW, "Previous file", "k", |v, _, cx| review_key(v, "k", cx)).when(When::Review).crew().unlisted(),
    cmd("review.down", REVIEW, "Next file", "j, down", |v, _, cx| review_key(v, "j", cx)).when(When::Review).crew().unlisted(),
];

/// Keys that belong to what is on screen and stay as they are: the message
/// box's (composer_ui.rs) and Esc. Label and keys. `by_enter`: Enter sends,
/// a choice in Settings.
pub fn fixed(by_enter: bool) -> Vec<(&'static str, &'static str)> {
    let mut all = if by_enter {
        vec![
            ("Send", "enter"),
            ("New line", "shift+enter"),
            ("Stop the answer and send", "mod+enter"),
        ]
    } else {
        vec![("Send", "mod+enter"), ("New line", "enter")]
    };
    all.extend([
        ("Plan or edit", "shift+tab"),
        ("Bring back what you sent", "up"),
        ("Mention a file", "@"),
        ("Commands and skills", "/"),
        ("Close, or leave a text box", "escape"),
    ]);
    all
}

pub fn find(id: &str) -> Option<&'static Cmd> {
    ALL.iter().find(|c| c.id == id)
}

// ------------------------------------------------------------ what they do

fn live(v: &MainView) -> bool {
    !v.model.demo
}

fn on_session(v: &MainView) -> bool {
    v.page == Page::Session
}

/// The agent on screen waits for a yes or no.
fn asked(v: &MainView) -> bool {
    on_session(v) && v.question().is_some()
}

/// The chat on screen while its agent answers.
fn working(v: &MainView) -> Option<i64> {
    v.chat_target().filter(|t| t.working)?.chat
}

fn stop(v: &mut MainView, _: &mut Window, cx: &mut Context<MainView>) {
    if let Some(id) = working(v) {
        v.stop_chat(id, cx);
    }
}

fn write(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    v.go(Page::Session, cx);
    v.focus_input(window, cx);
}

fn new_chat(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if v.model.demo {
        crate::forms::new_agent(v, None, window, cx);
    } else {
        v.new_chat(window, cx);
    }
}

fn toggle_sidebar(v: &mut MainView, _: &mut Window, cx: &mut Context<MainView>) {
    v.pages.settings.flip_sidebar();
    cx.notify();
}

fn toggle_palette(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if v.overlay == Overlay::Palette {
        v.close_overlay(window, cx);
    } else {
        v.open_palette(window, cx);
    }
}

fn toggle_help(v: &mut MainView, _: &mut Window, cx: &mut Context<MainView>) {
    v.overlay = match v.overlay {
        Overlay::Help => Overlay::None,
        Overlay::None => Overlay::Help,
        o => o,
    };
    cx.notify();
}

fn next_view(v: &mut MainView, _: &mut Window, cx: &mut Context<MainView>) {
    let views = Page::AGENT_VIEWS;
    let i = views.iter().position(|(_, p)| *p == v.page).unwrap_or(0);
    v.go(views[(i + 1) % views.len()].1, cx);
}

/// Hand Ctrl/⌘ with `key` to the open file.
fn editor_key(v: &mut MainView, key: &str, window: &mut Window, cx: &mut Context<MainView>) {
    let mut ks = Keystroke {
        key: key.into(),
        ..Keystroke::default()
    };
    if MAC {
        ks.modifiers.platform = true;
    } else {
        ks.modifiers.control = true;
    }
    crate::editor::on_key(v, &ks, window, cx);
}

/// The file in front, else the tab.
fn close(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if crate::editor::visible(v) {
        editor_key(v, "w", window, cx);
    } else {
        v.close_front(window, cx);
    }
}

fn review_key(v: &mut MainView, key: &str, cx: &mut Context<MainView>) {
    crate::pages::review::on_key(v, key, cx);
}

/// The chat or terminal after the one on screen, as the sidebar lists them.
fn step_chat(v: &mut MainView, by: isize, window: &mut Window, cx: &mut Context<MainView>) {
    let hides = |k: &str| v.toasts.removals.hides(k);
    let projects = v.model.boxes.iter().flat_map(|b| &b.projects);
    let all: Vec<&String> = projects
        .filter(|p| !p.key.as_deref().is_some_and(hides))
        .flat_map(|p| &p.sessions)
        .map(|s| &s.key)
        .filter(|k| !hides(k))
        .collect();
    let Some(key) = beside(&all, v.model.selected.as_ref(), by).cloned() else {
        return;
    };
    let typed = matches!(typing(v, window, cx), Typing::Message | Typing::Terminal);
    v.go(Page::Session, cx);
    v.select(key, cx);
    v.keep_typing(typed, window, cx);
}

fn beside<'a>(all: &[&'a String], on: Option<&String>, by: isize) -> Option<&'a String> {
    let n = all.len() as isize;
    let at = on.and_then(|k| all.iter().position(|x| *x == k));
    let to = match at {
        Some(i) => i as isize + by,
        None if by > 0 => 0,
        None => -1,
    };
    (n > 0).then(|| all[to.rem_euclid(n) as usize])
}

// ------------------------------------------------------------------ chords

/// A key with its modifiers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// ⌘ or the Windows key.
    pub cmd: bool,
    pub key: String,
}

/// What has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typing {
    No,
    /// The message box.
    Message,
    Text,
    Terminal,
}

/// Every digit but 0, as one key.
pub const DIGITS: &str = "1-9";

impl Chord {
    pub fn parse(s: &str) -> Option<Chord> {
        let mut c = Chord::default();
        let mut parts = s.trim().split('+').peekable();
        while let Some(p) = parts.next() {
            match p {
                _ if parts.peek().is_none() => {
                    c.key = if p == "comma" {
                        ",".into()
                    } else {
                        p.to_lowercase()
                    };
                }
                "mod" if MAC => c.cmd = true,
                "mod" | "ctrl" => c.ctrl = true,
                "alt" => c.alt = true,
                "shift" => c.shift = true,
                "cmd" => c.cmd = true,
                _ => return None,
            }
        }
        (!c.key.is_empty()).then_some(c)
    }

    /// `None` for a character typed with AltGr, which arrives as Ctrl+Alt.
    pub fn of(ks: &Keystroke) -> Option<Chord> {
        let m = &ks.modifiers;
        let typed = ks.key_char.as_deref().filter(|t| {
            let mut all = t.chars();
            all.next().is_some_and(|c| !c.is_control() && c != ' ') && all.next().is_none()
        });
        if cfg!(windows) && m.control && m.alt && typed.is_some() {
            return None;
        }
        let mut c = Chord {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
            cmd: m.platform,
            key: ks.key.to_lowercase(),
        };
        if let Some(t) = typed.filter(|_| c.bare()) {
            // What was typed, so `?` is `?` on every keyboard.
            c.key = t.to_lowercase();
            c.shift &= t.chars().all(char::is_alphabetic);
            return Some(c);
        }
        // Some keyboards name the shifted character.
        for (from, to) in [("|", "\\"), ("+", "="), ("_", "-")] {
            if c.key == from {
                c.key = to.into();
            }
        }
        (!c.key.is_empty()).then_some(c)
    }

    /// As in `keys.json`, which [`Chord::parse`] reads.
    pub fn save(&self) -> String {
        let mut s = String::new();
        for (on, name) in [
            (self.cmd, if MAC { "mod+" } else { "cmd+" }),
            (self.ctrl, if MAC { "ctrl+" } else { "mod+" }),
            (self.alt, "alt+"),
            (self.shift, "shift+"),
        ] {
            if on {
                s += name;
            }
        }
        s + if self.key == "," { "comma" } else { &self.key }
    }

    /// As on a key cap: `Ctrl Shift T`, `⇧⌘T`.
    pub fn show(&self) -> String {
        let key = match self.key.as_str() {
            "up" => "↑".into(),
            "down" => "↓".into(),
            "left" => "←".into(),
            "right" => "→".into(),
            "escape" => "Esc".into(),
            "pageup" => "PgUp".into(),
            "pagedown" => "PgDn".into(),
            "=" => "+".into(),
            k => {
                let mut all = k.chars();
                let first = all.next().into_iter().flat_map(char::to_uppercase);
                first.chain(all).collect::<String>()
            }
        };
        let mods = if MAC {
            [
                (self.ctrl, "⌃"),
                (self.alt, "⌥"),
                (self.shift, "⇧"),
                (self.cmd, "⌘"),
            ]
        } else {
            [
                (self.ctrl, "Ctrl "),
                (self.cmd, "Win "),
                (self.alt, "Alt "),
                (self.shift, "Shift "),
            ]
        };
        let mods = mods.into_iter().filter(|(on, _)| *on).map(|(_, m)| m);
        mods.collect::<String>() + &key
    }

    fn fits(&self, pressed: &Chord) -> bool {
        if self.key != DIGITS {
            return self == pressed;
        }
        let mods = |c: &Chord| (c.ctrl, c.alt, c.shift, c.cmd);
        mods(self) == mods(pressed) && matches!(pressed.key.as_bytes(), [b'1'..=b'9'])
    }

    /// Without Ctrl, Alt or ⌘.
    pub fn bare(&self) -> bool {
        !(self.ctrl || self.alt || self.cmd)
    }

    pub fn types(&self) -> bool {
        self.bare() && (self.key.chars().count() == 1 || self.key == "space")
    }

    /// The shell, or the program in it, has a use for this one.
    fn is_the_shells(&self) -> bool {
        let k = self.key.as_str();
        match (self.ctrl, self.alt) {
            _ if self.cmd => false,
            (false, false) => true,
            (true, true) => false,
            // Alt with a letter is a shell's Meta; with ← → it goes by words.
            (false, true) => !matches!(k, "up" | "down" | "tab"),
            (true, false) => {
                let control = matches!(
                    k.as_bytes(),
                    [b'a'..=b'z' | b'[' | b']' | b'\\' | b'^' | b'@' | b'/']
                );
                let moves = matches!(
                    k,
                    "space"
                        | "left"
                        | "right"
                        | "up"
                        | "down"
                        | "home"
                        | "end"
                        | "backspace"
                        | "delete"
                        | "enter"
                );
                moves || (control && !self.shift)
            }
        }
    }

    /// Every text box has a use for this one.
    fn is_the_texts(&self) -> bool {
        let main = if MAC { self.cmd } else { self.ctrl };
        match self.key.as_str() {
            // Ctrl+Tab changes tabs.
            "tab" => !self.ctrl,
            "enter" | "backspace" | "delete" | "home" | "end" | "escape" => true,
            "left" | "right" => !(self.alt && (self.ctrl || self.cmd)),
            "up" | "down" => !self.alt,
            // F1 to F12 type nothing.
            k if self.bare() => !(k.len() > 1 && k.starts_with('f')),
            "a" | "c" | "v" | "x" | "y" | "z" => main && !self.alt,
            _ => false,
        }
    }

    /// Is it ours while the user does `t`?
    fn reaches(&self, t: Typing) -> bool {
        match t {
            Typing::No => true,
            Typing::Message | Typing::Text => !self.is_the_texts(),
            Typing::Terminal => !self.is_the_shells(),
        }
    }
}

/// Keys pressed one after the other.
pub type Keys = Vec<Chord>;

pub fn parse_keys(s: &str) -> Option<Keys> {
    let all: Option<Keys> = s.split_whitespace().map(Chord::parse).collect();
    all.filter(|k| !k.is_empty())
}

pub fn show_keys(k: &[Chord]) -> String {
    k.iter().map(Chord::show).collect::<Vec<_>>().join(" ")
}

fn save_keys(k: &[Chord]) -> String {
    k.iter().map(Chord::save).collect::<Vec<_>>().join(" ")
}

fn defaults(c: &Cmd) -> Vec<Keys> {
    c.keys.split(", ").filter_map(parse_keys).collect()
}

// -------------------------------------------------------------- the user's

/// How long the second key of two may take.
pub const NEXT_KEY: Duration = Duration::from_millis(900);
pub const FILE: &str = "keys.json";

pub struct State {
    /// By command, what the user changed. Ids this version doesn't know stay
    /// in it, so an older one doesn't lose them.
    changed: BTreeMap<String, Vec<String>>,
    /// The keys of each command, in the order of [`ALL`].
    bound: Vec<Vec<Keys>>,
    /// The first key of two, and when it was pressed.
    pending: Option<(Chord, Instant)>,
    /// The number of a [`DIGITS`] key.
    pub digit: usize,
    /// Settings waits for new keys.
    pub capture: Option<shortcuts::Capture>,
}

impl Default for State {
    fn default() -> State {
        State::new(BTreeMap::new())
    }
}

impl State {
    fn new(changed: BTreeMap<String, Vec<String>>) -> State {
        let bound = ALL
            .iter()
            .map(|c| match changed.get(c.id) {
                Some(k) => k.iter().filter_map(|k| parse_keys(k)).collect(),
                None => defaults(c),
            })
            .collect();
        State {
            changed,
            bound,
            pending: None,
            digit: 0,
            capture: None,
        }
    }

    pub fn load(demo: bool) -> State {
        if demo {
            return State::default();
        }
        State::read(&mellifer_protocol::home_dir().join(FILE))
    }

    fn read(path: &Path) -> State {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        State::new(serde_json::from_str(&text).unwrap_or_default())
    }

    fn write(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(path, format!("{:#}\n", serde_json::json!(self.changed)))
    }

    /// Keep them for the next start. The demo keeps nothing.
    pub fn save(&self, demo: bool) -> std::io::Result<()> {
        if demo {
            return Ok(());
        }
        self.write(&mellifer_protocol::home_dir().join(FILE))
    }

    pub fn of(&self, id: &str) -> &[Keys] {
        let ix = ALL.iter().position(|c| c.id == id);
        ix.map_or(&[], |i| &self.bound[i])
    }

    /// One of the keys of `id`, for a menu or the palette: one that works
    /// while typing if there is any. Empty without keys.
    pub fn show(&self, id: &str) -> String {
        let all = self.of(id);
        let best = all.iter().find(|k| !k[0].bare()).or(all.first());
        best.map(|k| show_keys(k)).unwrap_or_default()
    }

    pub fn is_changed(&self, id: &str) -> bool {
        self.changed.contains_key(id)
    }

    pub fn any_changed(&self) -> bool {
        ALL.iter().any(|c| self.is_changed(c.id))
    }

    /// Give `id` the keys `to`.
    pub fn set(&mut self, id: &str, to: Vec<Keys>) {
        let Some(c) = find(id) else { return };
        if to == defaults(c) {
            self.changed.remove(id);
        } else {
            let to = to.iter().map(|k| save_keys(k)).collect();
            self.changed.insert(id.into(), to);
        }
        *self = State::new(std::mem::take(&mut self.changed));
    }

    /// Back to the defaults. Another command may have those keys by now: it
    /// loses them.
    pub fn reset(&mut self, id: &str) {
        let Some(c) = find(id) else { return };
        let keys = defaults(c);
        for k in &keys {
            for other in self.clashes(id, k) {
                self.take(other.id, k);
            }
        }
        self.set(id, keys);
    }

    /// All back to the defaults. Returns what was, for Undo.
    pub fn reset_all(&mut self) -> State {
        let mut left = self.changed.clone();
        left.retain(|id, _| find(id).is_none());
        std::mem::replace(self, State::new(left))
    }

    /// Take the keys that clash with `k` away from `id`.
    pub fn take(&mut self, id: &str, k: &[Chord]) {
        let left = self.of(id).iter().filter(|x| !clash(x, k)).cloned();
        let left = left.collect();
        self.set(id, left);
    }

    /// The other commands `k` would run too, or that could no longer be
    /// reached because of it.
    pub fn clashes(&self, id: &str, k: &[Chord]) -> Vec<&'static Cmd> {
        let when = find(id).map_or(When::Any, |c| c.when);
        let all = ALL.iter().zip(&self.bound);
        all.filter(|(c, _)| c.id != id && meet(when, c.when))
            .filter(|(_, keys)| keys.iter().any(|x| clash(x, k)))
            .map(|(c, _)| c)
            .collect()
    }
}

/// Can keys for `a` and `b` be wanted at the same time?
fn meet(a: When, b: When) -> bool {
    use When::*;
    a == b || matches!(a, Any | Over) || matches!(b, Any | Over)
}

/// The same keys, or one is the start of the other.
fn clash(a: &[Chord], b: &[Chord]) -> bool {
    a.iter()
        .zip(b)
        .all(|(a, b)| a.fits(b) || b.fits(a) || a == b)
}

/// Why `k` can't be the keys of `id`.
pub fn refused(id: &str, k: &[Chord]) -> Option<&'static str> {
    let first = k.first()?;
    let when = find(id)?.when;
    if id == "tab.nth" {
        let fine = k.len() == 1 && first.key == DIGITS && !first.bare();
        return (!fine).then_some("Press a number, with Ctrl or Alt");
    }
    if first.key == "escape" || (first.bare() && matches!(first.key.as_str(), "enter" | "tab")) {
        return Some("Forms and menus need this key");
    }
    if when == When::Terminal {
        let typed = first.types();
        return typed.then_some("You couldn’t type that in a terminal any more");
    }
    (!first.bare() && first.is_the_texts()).then_some("Text boxes need this key")
}

// ---------------------------------------------------------------- pressing

fn typing(v: &MainView, window: &Window, cx: &gpui::App) -> Typing {
    if v.stabs.terms.focused(window).is_some() {
        Typing::Terminal
    } else if v.focus.is_focused(window) || window.focused(cx).is_none() {
        Typing::No
    } else if v.input.focus_handle(cx).is_focused(window) {
        Typing::Message
    } else {
        Typing::Text
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Meaning {
    /// The command at this place in [`ALL`].
    Run(usize),
    /// The start of longer keys.
    Wait,
    Nothing,
}

/// What `seq` means while the user does `t`. `now`: can the command be used
/// at this moment?
fn meaning(s: &State, seq: &[Chord], t: Typing, now: impl Fn(&Cmd) -> bool) -> Meaning {
    let mut wait = false;
    // A place's own commands go before those that work anywhere.
    for own in [true, false] {
        for (ix, c) in ALL.iter().enumerate() {
            let ours = c.when == When::Terminal || seq[0].reaches(t);
            if own == matches!(c.when, When::Any | When::Over) || !ours {
                continue;
            }
            for k in &s.bound[ix] {
                let starts = k.len() >= seq.len() && k.iter().zip(seq).all(|(k, p)| k.fits(p));
                // Last: it may have to look further.
                if !starts || !now(c) {
                    continue;
                }
                if k.len() == seq.len() {
                    return Meaning::Run(ix);
                }
                wait = true;
            }
        }
    }
    if wait {
        Meaning::Wait
    } else {
        Meaning::Nothing
    }
}

/// A key was pressed. True if it was one of ours.
pub fn press(
    v: &mut MainView,
    ks: &Keystroke,
    window: &mut Window,
    cx: &mut Context<MainView>,
) -> bool {
    let Some(ch) = Chord::of(ks) else {
        return false;
    };
    if v.keys.capture.is_some() {
        if v.page == Page::Settings && v.overlay == Overlay::None {
            shortcuts::pressed(v, ch, cx);
            return true;
        }
        v.keys.capture = None;
    }
    let t = typing(v, window, cx);
    let now = |c: &Cmd| {
        let place = match c.when {
            When::Over => true,
            _ if v.overlay != Overlay::None => false,
            When::Any | When::File => true,
            When::Terminal => t == Typing::Terminal,
            When::Review => v.page == Page::Review && t == Typing::No,
            When::Changes => t == Typing::No && changes::front(v).is_some(),
        };
        place && c.can_run(v)
    };
    let first = v.keys.pending.as_ref();
    let first = first.filter(|(_, at)| at.elapsed() < NEXT_KEY);
    let mut found = Meaning::Nothing;
    if let Some((first, _)) = first {
        found = meaning(&v.keys, &[first.clone(), ch.clone()], t, now);
    }
    if found == Meaning::Nothing {
        found = meaning(&v.keys, std::slice::from_ref(&ch), t, now);
    }
    v.keys.pending = None;
    match found {
        Meaning::Nothing => return false,
        Meaning::Wait => v.keys.pending = Some((ch, Instant::now())),
        Meaning::Run(ix) => {
            v.keys.digit = ch.key.parse().unwrap_or_default();
            (ALL[ix].run)(v, window, cx);
        }
    }
    true
}

/// The key that starts a `kind`: a chat's starts one with the `last` used
/// agent.
pub fn for_new(s: &State, kind: SessionKind, last: SessionKind) -> String {
    match kind {
        SessionKind::Terminal => s.show("terminal.new"),
        k if k == last => s.show("chat.new"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(s: &str) -> Chord {
        Chord::parse(s).unwrap()
    }

    fn keys(s: &str) -> Keys {
        parse_keys(s).unwrap()
    }

    fn pressed(key: &str, typed: Option<&str>, mods: &str) -> Option<Chord> {
        let mut ks = Keystroke {
            key: key.into(),
            key_char: typed.map(str::to_string),
            ..Keystroke::default()
        };
        ks.modifiers.control = mods.contains('c');
        ks.modifiers.alt = mods.contains('a');
        ks.modifiers.shift = mods.contains('s');
        Chord::of(&ks)
    }

    fn runs(s: &State, seq: &str, t: Typing) -> Option<&'static str> {
        let place = |c: &Cmd| match c.when {
            When::Terminal => t == Typing::Terminal,
            When::File | When::Review | When::Changes => false,
            _ => true,
        };
        match meaning(s, &keys(seq), t, place) {
            Meaning::Run(ix) => Some(ALL[ix].id),
            _ => None,
        }
    }

    #[test]
    fn every_command_has_its_own_keys() {
        let s = State::default();
        let mut ids: Vec<_> = ALL.iter().map(|c| c.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), ALL.len(), "two commands with one id");
        for (c, bound) in ALL.iter().zip(&s.bound) {
            assert_eq!(bound.len(), c.keys.split(", ").count(), "{}", c.id);
            for k in bound {
                let other: Vec<_> = s.clashes(c.id, k).iter().map(|c| c.id).collect();
                assert!(other.is_empty(), "{} and {other:?}: {}", c.id, show_keys(k));
                assert_eq!(refused(c.id, k), None, "{}", c.id);
                assert_eq!(parse_keys(&save_keys(k)).as_ref(), Some(k), "{}", c.id);
            }
        }
        for (label, k) in [fixed(true), fixed(false)].concat() {
            assert!(parse_keys(k).is_some(), "{label}");
        }
    }

    /// What the lists show is what works: each key of the table runs its own
    /// command.
    #[test]
    fn every_key_in_the_table_works() {
        let s = State::default();
        for (ix, c) in ALL.iter().enumerate() {
            let t = match c.when {
                When::Terminal => Typing::Terminal,
                _ => Typing::No,
            };
            for k in &s.bound[ix] {
                let press = |k: &Chord| Chord {
                    key: k.key.replace(DIGITS, "4"),
                    ..k.clone()
                };
                let k: Keys = k.iter().map(press).collect();
                let place = |x: &Cmd| meet(x.when, c.when);
                assert_eq!(meaning(&s, &k, t, place), Meaning::Run(ix), "{}", c.id);
                if k.len() > 1 {
                    assert_eq!(meaning(&s, &k[..1], t, place), Meaning::Wait, "{}", c.id);
                }
            }
        }
    }

    #[test]
    fn a_shell_and_a_text_box_keep_their_own_keys() {
        let s = State::default();
        assert_eq!(runs(&s, "n", Typing::No), Some("chat.need"));
        for t in [Typing::Message, Typing::Text, Typing::Terminal] {
            assert_eq!(runs(&s, "n", t), None);
            assert_eq!(runs(&s, "g c", t), None);
            assert_eq!(runs(&s, "alt+down", t), Some("chat.next"));
            assert_eq!(runs(&s, "mod+shift+p", t), Some("palette"));
            assert_eq!(runs(&s, "mod+3", t), Some("tab.nth"));
        }
        assert_eq!(runs(&s, "mod+n", Typing::Message), Some("chat.new"));
        assert_eq!(runs(&s, "mod+f", Typing::Terminal), Some("term.find"));
        if !MAC {
            // Clear, a word back, to the end of the line, quit, a letter back.
            for k in ["ctrl+l", "ctrl+w", "ctrl+k", "ctrl+\\", "ctrl+b"] {
                assert_eq!(runs(&s, k, Typing::Terminal), None, "{k}");
            }
            for k in ["ctrl+c", "ctrl+a", "ctrl+left", "enter"] {
                assert!(!ch(k).reaches(Typing::Message), "{k}");
            }
        }
    }

    #[test]
    fn what_was_pressed() {
        assert_eq!(pressed("/", Some("?"), "s"), Some(ch("?")));
        assert_eq!(pressed("g", Some("g"), ""), Some(ch("g")));
        assert_eq!(pressed("t", None, "cs"), Some(ch("ctrl+shift+t")));
        assert_eq!(pressed("|", None, "cs"), Some(ch("ctrl+shift+\\")));
        assert_eq!(pressed("space", Some(" "), ""), Some(ch("space")));
        #[cfg(windows)]
        assert_eq!(pressed("q", Some("@"), "ca"), None, "AltGr types");
        assert_eq!(pressed("left", None, "ca"), Some(ch("ctrl+alt+left")));
    }

    #[test]
    fn keys_can_be_changed_and_come_back() {
        let mut s = State::default();
        let k = keys("mod+shift+y");
        assert!(s.clashes("chat.new", &k).is_empty());
        s.set("chat.new", vec![k]);
        assert_eq!(runs(&s, "mod+shift+y", Typing::No), Some("chat.new"));
        assert_eq!(runs(&s, "c", Typing::No), None);
        // Someone else's: it can be taken from them.
        let theirs = keys("mod+t");
        assert_eq!(s.clashes("chat.new", &theirs)[0].id, "tab.new");
        s.take("tab.new", &theirs);
        s.set("chat.new", vec![theirs]);
        assert!(s.of("tab.new").is_empty());
        assert_eq!(runs(&s, "mod+t", Typing::No), Some("chat.new"));
        // The default is back, and with it the clash is gone.
        s.reset("tab.new");
        assert_eq!(runs(&s, "mod+t", Typing::No), Some("tab.new"));
        assert!(s.of("chat.new").is_empty());
        let before = s.reset_all();
        assert!(!s.any_changed() && before.any_changed());
        // Setting the default is no change.
        s.set("chat.new", vec![keys("c"), keys("mod+n")]);
        assert!(!s.is_changed("chat.new"));
    }

    #[test]
    fn the_start_of_longer_keys_clashes() {
        let s = State::default();
        assert!(s.clashes("chat.new", &keys("g")).len() > 5);
        assert_eq!(s.clashes("chat.new", &keys("mod+4"))[0].id, "tab.nth");
    }

    #[test]
    fn some_keys_are_refused() {
        for k in ["escape", "enter", "mod+c", "mod+left"] {
            assert!(refused("chat.new", &keys(k)).is_some(), "{k}");
        }
        assert!(refused("term.find", &keys("f")).is_some());
        assert!(refused("tab.nth", &keys("mod+x")).is_some());
        assert_eq!(refused("tab.nth", &keys("alt+1-9")), None);
        assert_eq!(refused("chat.new", &keys("f5")), None);
    }

    #[test]
    fn changes_are_saved() {
        let dir = std::env::temp_dir().join(format!("mellifer-keys-{}", std::process::id()));
        let file = dir.join(FILE);
        let mut s = State::read(&file);
        assert!(!s.any_changed());
        s.set("settings", vec![keys("g comma"), keys("f2")]);
        s.set("help", vec![]);
        s.write(&file).unwrap();
        let again = State::read(&file);
        assert_eq!(again.of("settings"), [keys("g comma"), keys("f2")]);
        assert!(again.of("help").is_empty() && again.is_changed("help"));
        // Nonsense in the file leaves the defaults.
        std::fs::write(&file, "nope").unwrap();
        assert!(!State::read(&file).any_changed());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn chats_go_round() {
        let all = ["a", "b", "c"].map(String::from);
        let all: Vec<&String> = all.iter().collect();
        let to = |on: Option<&str>, by| beside(&all, on.map(String::from).as_ref(), by).unwrap();
        assert_eq!(to(Some("c"), 1), "a");
        assert_eq!(to(Some("a"), -1), "c");
        assert_eq!(to(None, 1), "a");
        assert_eq!(to(Some("gone"), -1), "c");
        assert_eq!(beside(&[], None, 1), None);
    }

    #[test]
    fn caps() {
        assert_eq!(show_keys(&keys("g comma")), "G ,");
        if !MAC {
            assert_eq!(show_keys(&keys("mod+shift+t")), "Ctrl Shift T");
            assert_eq!(show_keys(&keys("alt+up")), "Alt ↑");
            assert_eq!(show_keys(&keys("shift+pageup")), "Shift PgUp");
        }
    }
}
