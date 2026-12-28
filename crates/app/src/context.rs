//! Menus: the right-click ones, drawn at the mouse by `MainView`, and what is
//! behind the ones a button opens (`inspect::row_menu`, `menu_up`). One is open
//! at a time. The mouse and the arrow keys move the same highlight. What has no
//! right-click menu of its own gets `general`; text boxes keep the one they
//! come with (`own_menu`).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, SharedString, Styled, Window, div,
};
use mellifer_core::{Agent, Id, SessionKind, SessionState};
use mellifer_protocol::method;
use serde_json::json;

use crate::model::{Change, FeedItem, FileKind, FileRow, FilesSrc};
use crate::overlay::Overlay;
use crate::pages::Page;
use crate::projects::session_id;
use crate::view::MainView;

/// `pages.menu` while a right-click menu is open, so whatever closes the
/// other menus (Esc, another page) closes this one too.
const ID: &str = "context";

type Run = Rc<dyn Fn(&mut MainView, &mut Window, &mut Context<MainView>)>;

/// What stands before a menu item or a palette row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Icon(&'static str),
    Agent(Agent),
}

impl Mark {
    pub fn of(kind: SessionKind) -> Self {
        kind.agent().map_or(Self::Icon("terminal"), Self::Agent)
    }

    pub fn draw(self, color: u32) -> AnyElement {
        match self {
            Self::Icon(i) => mellifer_ui::icon(i, 14., color).into_any_element(),
            Self::Agent(a) => crate::view::agent_mark(a)
                .text_color(mellifer_ui::c(color))
                .into_any_element(),
        }
    }
}

pub struct Item {
    pub label: SharedString,
    pub mark: Option<Mark>,
    /// Its shortcut, from `keys.rs`.
    pub keys: SharedString,
    pub note: SharedString,
    /// Takes something away: red under the highlight.
    pub danger: bool,
    /// A line above it.
    pub sep: bool,
    /// The choice in use now.
    pub picked: bool,
    /// On a menu's first item: the key of the sidebar row the menu is about.
    row: Option<String>,
    run: Run,
}

impl Item {
    pub fn icon(mut self, name: &'static str) -> Self {
        self.mark = Some(Mark::Icon(name));
        self
    }

    fn mark(mut self, mark: Mark) -> Self {
        self.mark = Some(mark);
        self
    }

    pub fn keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.keys = keys.into();
        self
    }

    /// Words under its label.
    pub fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.note = note.into();
        self
    }

    /// Goes last, on its own.
    fn danger(mut self) -> Self {
        self.danger = true;
        self.sep = true;
        self
    }

    /// Starts a new group.
    pub fn sep(mut self) -> Self {
        self.sep = true;
        self
    }

    pub fn picked(mut self, on: bool) -> Self {
        self.picked = on;
        self
    }
}

pub struct Menu {
    /// Its id in `pages.menu`. If that says something else, it is closed.
    id: SharedString,
    at: Point<Pixels>,
    pub items: Vec<Item>,
    /// The highlighted item.
    pub hot: Option<usize>,
}

impl Menu {
    fn new(id: SharedString, at: Point<Pixels>, items: Vec<Item>) -> Self {
        // A menu of choices starts at the one in use.
        let hot = items.iter().position(|i| i.picked);
        Self { id, at, items, hot }
    }

    /// Up or down one item, round the ends.
    fn step(&mut self, down: bool) {
        let n = self.items.len().max(1);
        self.hot = Some(match (self.hot, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
    }
}

pub fn item(
    label: impl Into<SharedString>,
    run: impl Fn(&mut MainView, &mut Window, &mut Context<MainView>) + 'static,
) -> Item {
    Item {
        label: label.into(),
        mark: None,
        keys: SharedString::default(),
        note: SharedString::default(),
        danger: false,
        sep: false,
        picked: false,
        row: None,
        run: Rc::new(run),
    }
}

/// The menu on screen.
pub fn current(v: &MainView) -> Option<&Menu> {
    let menu = v.pages.context.as_ref()?;
    (v.pages.menu.as_ref() == Some(&menu.id)).then_some(menu)
}

/// Is the open menu about the sidebar row `key`? That row stays lit.
pub fn lit(v: &MainView, key: &str) -> bool {
    current(v)
        .and_then(|m| m.items.first()?.row.as_deref())
        .is_some_and(|k| k == key)
}

/// A click on the button of menu `id`: open it, or close it again.
pub fn toggle(v: &mut MainView, id: SharedString, items: Vec<Item>, cx: &mut Context<MainView>) {
    if v.pages.menu.as_ref() == Some(&id) {
        v.pages.menu = None;
    } else {
        v.pages.menu = Some(id.clone());
        v.pages.context = Some(Menu::new(id, Point::default(), items));
    }
    cx.notify();
}

/// Close the menu and do what item `ix` says.
pub fn run(v: &mut MainView, ix: usize, window: &mut Window, cx: &mut Context<MainView>) {
    v.pages.menu = None;
    let menu = v.pages.context.take();
    if let Some(i) = menu.as_ref().and_then(|m| m.items.get(ix)) {
        (i.run)(v, window, cx);
    }
    cx.notify();
}

/// The keys of an open menu, of the palette and of a terminal's search box
/// come first: text boxes and terminals would take the arrows, Enter and Home
/// for themselves. Then those of `keys.rs`.
pub fn take_keys(cx: &mut Context<MainView>) {
    let view = cx.weak_entity();
    cx.intercept_keystrokes(move |ev, window, cx| {
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        let plain = !(m.control || m.alt || m.shift || m.platform);
        let used = view.update(cx, |v, cx| {
            (plain
                && (key(v, &ks.key, window, cx)
                    || crate::inbox::key(v, &ks.key, window, cx)
                    || crate::pages::search::key(v, &ks.key, cx)
                    || crate::overlay::key(v, &ks.key, cx)))
                || crate::term_find::key(v, ks, window, cx)
                || crate::keys::press(v, ks, window, cx)
        });
        if used.unwrap_or(false) {
            cx.stop_propagation();
        }
    })
    .detach();
}

fn key(v: &mut MainView, key: &str, window: &mut Window, cx: &mut Context<MainView>) -> bool {
    if current(v).is_none() {
        return false;
    }
    let Some(menu) = v.pages.context.as_mut() else {
        return false;
    };
    match key {
        "down" => menu.step(true),
        "up" => menu.step(false),
        "escape" => v.pages.menu = None,
        "enter" => {
            if let Some(ix) = menu.hot {
                run(v, ix, window, cx);
            }
        }
        _ => return false,
    }
    cx.notify();
    true
}

/// Puts `text` on the clipboard.
pub fn copy(label: &'static str, text: impl Into<String>) -> Item {
    let text = text.into();
    item(label, move |v, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        crate::toast::push(v, "Copied");
        cx.notify();
    })
    .icon("copy")
}

pub fn reveal(path: PathBuf) -> Item {
    let label = if cfg!(windows) {
        "Show in Explorer"
    } else if cfg!(target_os = "macos") {
        "Show in Finder"
    } else {
        "Show in the file manager"
    };
    item(label, move |v, _, cx| {
        if path.exists() {
            cx.reveal_path(&path);
        } else {
            crate::toast::error(v, "It isn't there any more");
            cx.notify();
        }
    })
    .icon("reveal")
}

pub trait RightClick: InteractiveElement + Sized {
    /// Open a menu on right click. `items` is asked at that moment.
    fn menu(
        self,
        cx: &mut Context<MainView>,
        items: impl Fn(&MainView) -> Vec<Item> + 'static,
    ) -> Self {
        self.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |v, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                open(v, ev.position, items(v), cx);
            }),
        )
    }

    /// The menu of one entry of a conversation. It starts with the text
    /// selected in the window, if there is any.
    /// `ix` is its place in the feed.
    fn message_menu(self, cx: &mut Context<MainView>, ix: usize, entry: &FeedItem) -> Self {
        let entry = entry.clone();
        self.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let mut items = message(v, &entry);
                items.extend(v.row_menu_items(ix));
                let picked = gpui_base::TextSelection::selected_text(window, cx);
                if !picked.is_empty() {
                    items.insert(0, copy("Copy", picked));
                }
                open(v, ev.position, items, cx);
            }),
        )
    }

    /// For what is around a text box, which brings its own menu.
    fn own_menu(self) -> Self {
        self.on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
    }
}

impl<T: InteractiveElement> RightClick for T {}

fn open(v: &mut MainView, at: Point<Pixels>, items: Vec<Item>, cx: &mut Context<MainView>) {
    if items.is_empty() {
        return;
    }
    v.pages.menu = Some(ID.into());
    v.pages.context = Some(Menu::new(ID.into(), at, items));
    cx.notify();
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> Option<impl IntoElement + use<>> {
    let menu = current(v).filter(|m| m.id == ID)?;
    Some(
        div()
            .absolute()
            .left(menu.at.x)
            .top(menu.at.y)
            .child(crate::inspect::catcher(cx))
            .child(crate::inspect::floating(v, Anchor::TopLeft, WIDTH, cx)),
    )
}

/// A menu that a key opened, under the top of the window.
pub fn open_at_top(v: &mut MainView, items: Vec<Item>, cx: &mut Context<MainView>) {
    let at = gpui::point(mellifer_ui::px(360.), mellifer_ui::px(96.));
    open(v, at, items, cx);
}

/// Under a button near the right edge, so it opens to the left.
pub fn open_left_of(
    v: &mut MainView,
    at: Point<Pixels>,
    items: Vec<Item>,
    cx: &mut Context<MainView>,
) {
    let x = (at.x - mellifer_ui::px(WIDTH)).max(mellifer_ui::px(8.));
    open(v, gpui::point(x, at.y + mellifer_ui::px(12.)), items, cx);
}

/// How wide a menu is.
pub const WIDTH: f32 = 220.;

/// Say which sidebar row a menu is about.
fn about(mut items: Vec<Item>, key: Option<String>) -> Vec<Item> {
    if let Some(i) = items.first_mut() {
        i.row = key;
    }
    items
}

/// Anywhere without a menu of its own.
pub fn general(v: &MainView) -> Vec<Item> {
    if v.overlay != Overlay::None {
        return Vec::new();
    }
    vec![
        item("New chat", |v, window, cx| v.new_chat(window, cx))
            .icon("sessions")
            .keys(v.keys.show("chat.new")),
        item("New terminal", |v, window, cx| {
            v.new_terminal_here(window, cx)
        })
        .icon("terminal")
        .keys(v.keys.show("terminal.new")),
        item("Open a folder", |v, window, cx| {
            v.open_folder(None, None, window, cx)
        })
        .icon("folder"),
        item("Search or run…", |v, window, cx| {
            v.open_overlay("palette", window, cx)
        })
        .icon("search")
        .keys(v.keys.show("palette"))
        .sep(),
        item("Keyboard shortcuts", |v, window, cx| {
            v.open_overlay("help", window, cx)
        })
        .icon("keyboard")
        .keys(v.keys.show("help")),
        item("Settings", |v, _, cx| v.go(Page::Settings, cx))
            .icon("settings")
            .keys(v.keys.show("settings")),
    ]
}

/// A computer in the sidebar. `key` opens its page.
pub fn machine(key: Option<String>, name: String) -> Vec<Item> {
    let on = key
        .as_deref()
        .and_then(|k| k.strip_prefix("box:"))
        .map(str::to_string);
    let row = key.clone();
    let mut out = Vec::new();
    if let Some(k) = key {
        out.push(item("Open", move |v, _, cx| v.open_row(k.clone(), cx)).icon("open"));
    }
    out.push(
        item("Open a folder here", move |v, window, cx| {
            v.open_folder(on.clone(), None, window, cx)
        })
        .icon("folder"),
    );
    let fold = name.clone();
    out.push(
        item("Fold or unfold", move |v, _, cx| {
            if !v.folded.remove(&fold) {
                v.folded.insert(fold.clone());
            }
            cx.notify();
        })
        .icon("chevron-down")
        .sep(),
    );
    out.push(copy("Copy name", name));
    about(out, row)
}

/// A project in the sidebar. A crew has no id, only a key.
pub fn project(v: &MainView, id: Option<Id>, key: Option<String>, name: String) -> Vec<Item> {
    let row = key.clone();
    let mut out = Vec::new();
    if let Some(k) = key {
        out.push(item("Open", move |v, _, cx| v.open_row(k.clone(), cx)).icon("open"));
    }
    let Some(id) = id else {
        out.push(copy("Copy name", name).sep());
        return about(out, row);
    };
    let place = v.place_in(id);
    let (on, off) = v.agents_at(&place);
    for a in on.iter().take(MOST_AGENTS) {
        let agent = a.agent.id;
        let what = if a.agent.can.chat { " chat" } else { "" };
        out.push(
            item(
                // "New GitHub Copilot CLI chat" is too long for a menu.
                format!("New {}{what}", a.agent.name.trim_end_matches(" CLI")),
                move |v, window, cx| {
                    v.start_with(id, agent, window, cx);
                },
            )
            .mark(Mark::Agent(agent)),
        );
    }
    // A box nobody asked yet may have others too.
    let asked = v.agents.was_asked(&v.place_in(id));
    if on.len() > MOST_AGENTS || !off.is_empty() || !asked {
        out.push(
            item("More agents…", move |v, window, cx| {
                v.more_agents(id, window, cx);
            })
            .icon("plus"),
        );
    }
    out.push(
        item("New terminal", move |v, _, cx| {
            v.new_terminal_beside(id, None, cx)
        })
        .icon("terminal"),
    );
    out.push(
        item("Project settings", move |v, window, cx| {
            crate::library_sheets::project(v, id, window, cx)
        })
        .icon("settings")
        .sep(),
    );
    let found = v
        .model
        .fleet
        .as_ref()
        .and_then(|f| f.projects.iter().find(|p| p.project.id == id));
    if let Some(p) = found {
        let path = PathBuf::from(&p.project.path);
        out.push(copy("Copy path", path.display().to_string()).sep());
        if p.project.box_name.is_none() {
            out.push(reveal(path));
        }
    }
    out.push(
        item("Remove from the list", move |v, _, cx| {
            v.remove_project(id, cx)
        })
        .icon("close")
        .danger(),
    );
    about(out, row)
}

/// A menu lists this many agents, the last used first.
const MOST_AGENTS: usize = 5;

/// A chat, terminal or crew run, in the sidebar or as the open tab.
pub fn session(v: &MainView, key: &str, name: &str, tab: bool) -> Vec<Item> {
    let mut out = Vec::new();
    let k = key.to_string();
    if !tab {
        out.push(item("Open", move |v, _, cx| v.open_row(k.clone(), cx)).icon("open"));
    }
    let found = session_id(key).and_then(|id| {
        let f = v.model.fleet.as_ref()?;
        f.projects.iter().find_map(|p| {
            let s = p.sessions.iter().find(|s| s.id == id)?;
            Some((id, p.project.id, s))
        })
    });
    // The menu of the open tab isn't about a sidebar row.
    let row = (!tab).then(|| key.to_string());
    let Some((id, project, s)) = found else {
        out.push(copy("Copy name", name).sep());
        return about(out, row);
    };
    if s.state == SessionState::Working {
        out.push(
            item("Stop", move |v, _, cx| {
                v.act(
                    method::SESSION_STOP,
                    json!({"id": id}),
                    "session",
                    |_| Some("Stopping".into()),
                    cx,
                );
            })
            .icon("stop"),
        );
    }
    if s.kind.is_chat() {
        out.extend(places(v, id, project));
    }
    if s.copy.as_ref().is_some_and(|c| c.is_ready()) {
        out.push(
            item("New terminal in its copy", move |v, _, cx| {
                v.new_terminal_beside(project, Some(id), cx)
            })
            .icon("terminal"),
        );
    }
    // `name` can be cut short to fit a tab.
    let old = s.title.clone();
    out.push(
        item("Rename", move |v, window, cx| {
            crate::forms::ask(v, crate::projects::Ask::Rename { id }, &old, window, cx)
        })
        .icon("pencil")
        .sep(),
    );
    out.push(copy("Copy name", s.title.clone()));
    if s.kind.is_chat() {
        out.push(item("Export as Markdown", move |v, _, cx| v.export_chat(id, cx)).icon("file"));
    }
    let k = key.to_string();
    out.push(
        item(
            if key.starts_with("term:") {
                "Close terminal"
            } else {
                "Delete chat"
            },
            move |v, _, cx| v.remove_session(k.clone(), project, cx),
        )
        .icon("trash")
        .danger(),
    );
    about(out, row)
}

/// Where the chat on screen can go on.
pub fn places_here(v: &MainView) -> Vec<Item> {
    let Some((p, Some(s))) = v.model.cur_project() else {
        return Vec::new();
    };
    if !s.kind.is_chat() {
        return Vec::new();
    }
    places(v, s.id, p.project.id)
}

/// Where a chat can go on, with its folder's work.
fn places(v: &MainView, id: Id, project: Id) -> Vec<Item> {
    let Some(f) = &v.model.fleet else {
        return Vec::new();
    };
    let on = f
        .projects
        .iter()
        .find(|p| p.project.id == project)
        .and_then(|p| p.project.box_name.clone());
    let to = |label: String, name: Option<String>| {
        item(label, move |v: &mut MainView, _, cx| {
            v.act(
                method::SESSION_MOVE,
                json!({"id": id, "box": name}),
                "session",
                |_| None,
                cx,
            );
        })
    };
    let mut out = Vec::new();
    if on.is_some() {
        out.push(to("Bring to this computer".into(), None).icon("import"));
    }
    for b in f.boxes.iter().filter(|b| !b.installing()) {
        let name = &b.view.name;
        if on.as_ref() != Some(name) {
            out.push(to(format!("Send to {name}"), Some(name.clone())).icon("server"));
        }
    }
    if let Some(first) = out.first_mut() {
        first.sep = true;
    }
    out
}

/// One entry of a conversation.
fn message(v: &MainView, entry: &FeedItem) -> Vec<Item> {
    let one = match entry {
        FeedItem::Tool { target, .. } => copy("Copy command or path", target.clone()),
        FeedItem::User(t)
        | FeedItem::Prose(t)
        | FeedItem::System(t)
        | FeedItem::End { text: t, .. } => copy("Copy message", t.clone()),
        FeedItem::Files(p) => copy("Copy path", p.join("\n")),
    };
    let feed = v.model.session.as_ref().map(|s| s.feed.as_slice());
    vec![
        one,
        copy("Copy conversation", transcript(feed.unwrap_or_default())),
    ]
}

fn transcript(feed: &[FeedItem]) -> String {
    feed.iter()
        .map(|i| match i {
            FeedItem::User(t) => format!("> {}", t.replace('\n', "\n> ")),
            FeedItem::Prose(t) | FeedItem::System(t) | FeedItem::End { text: t, .. } => {
                t.to_string()
            }
            FeedItem::Tool { name, target, .. } => format!("[{name}] {target}"),
            FeedItem::Files(p) => format!("> [{}]", p.join(", ")),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `path` in `dir`, spelled as this system does.
fn on_disk(dir: &Path, path: &str) -> PathBuf {
    path.split('/').fold(dir.to_path_buf(), |d, p| d.join(p))
}

/// Copying and showing a file of the folder or branch `src`.
pub fn paths(src: Option<&FilesSrc>, path: &str) -> Vec<Item> {
    let mut out = Vec::new();
    if let Some(FilesSrc::Dir { dir, .. }) = src {
        let full = on_disk(dir, path);
        out.push(copy("Copy path", full.display().to_string()));
        out.push(copy("Copy relative path", path));
        out.push(reveal(full));
    } else if let Some(FilesSrc::Box { dir, .. }) = src {
        let full = format!("{}/{path}", dir.trim_end_matches('/'));
        out.push(copy("Copy path", full));
        out.push(copy("Copy relative path", path));
    } else {
        out.push(copy("Copy path", path));
    }
    out
}

/// For a file on a box: bring it here.
pub fn download(src: Option<&FilesSrc>, path: &str) -> Option<Item> {
    let Some(FilesSrc::Box { project, name, .. }) = src else {
        return None;
    };
    let (project, name, path) = (*project, name.clone(), path.to_string());
    let get = move |v: &mut MainView, _: &mut Window, cx: &mut Context<MainView>| {
        crate::transfers::download(v, project, name.clone(), &path, cx)
    };
    Some(item("Download", get).icon("download"))
}

/// A row of the Files panel.
pub fn file(v: &MainView, f: &FileRow) -> Vec<Item> {
    let tree = v.model.tree.as_deref();
    let mut out = Vec::new();
    if let FileKind::Dir { open } = f.kind {
        let path = f.path.clone();
        let label = if open { "Fold" } else { "Unfold" };
        out.push(
            item(label, move |v, _, cx| {
                v.insp.open.insert(path.clone(), !open);
                v.refresh_files();
                cx.notify();
            })
            .icon(if open {
                "chevron-right"
            } else {
                "chevron-down"
            }),
        );
    } else {
        let change = tree.and_then(|t| t.changed.iter().find(|c| c.path == f.path));
        out = opens(&f.path, change);
        if change.is_none_or(|c| c.mark != 'D') {
            out.extend(download(tree.map(|t| &t.src), &f.path));
        }
    }
    out.extend(group(paths(tree.map(|t| &t.src), &f.path)));
    out
}

/// A row of the Changes panel.
pub fn change(v: &MainView, ch: &Change) -> Vec<Item> {
    let mut out = opens(&ch.path, Some(ch));
    if ch.mark != 'D' {
        out.extend(download(v.model.tree.as_deref().map(|t| &t.src), &ch.path));
    }
    out.extend(group(paths(
        v.model.tree.as_deref().map(|t| &t.src),
        &ch.path,
    )));
    out
}

/// `items` as a group of their own.
fn group(mut items: Vec<Item>) -> Vec<Item> {
    if let Some(i) = items.first_mut() {
        i.sep = true;
    }
    items
}

fn opens(path: &str, change: Option<&Change>) -> Vec<Item> {
    let mut out = Vec::new();
    // There is nothing left to edit in a deleted file.
    if change.is_none_or(|c| c.mark != 'D') {
        let p = path.to_string();
        out.push(
            item("Open", move |v, window, cx| {
                crate::editor::open(v, &p, window, cx)
            })
            .icon("file"),
        );
    }
    if change.is_some() {
        let p = path.to_string();
        out.push(
            item("Show changes", move |v, _, cx| {
                crate::inspect::open_diff(v, &p, cx)
            })
            .icon("diff"),
        );
        let p = path.to_string();
        out.push(
            item("Read in Changes", move |v, _, cx| {
                crate::pages::changes::open_at(v, &p, cx)
            })
            .icon("review"),
        );
    }
    out
}

/// The terminal `key`.
pub fn terminal(v: &MainView, key: &str) -> Vec<Item> {
    let Some(p) = v.stabs.terms.get(key).filter(|p| p.is_live()) else {
        return general(v);
    };
    let mut out = Vec::new();
    if p.has_selection() {
        let k = key.to_string();
        out.push(
            item("Copy", move |v, _, cx| {
                if let Some(p) = v.stabs.terms.get(&k) {
                    p.copy(cx);
                }
                cx.notify();
            })
            .icon("copy")
            .keys(v.keys.show("term.copy")),
        );
    }
    let k = key.to_string();
    if p.exited() {
        out.push(
            item("Start again", move |v, _, cx| {
                v.stabs.terms.remove(&k);
                cx.notify();
            })
            .icon("reload"),
        );
    } else {
        out.push(
            item("Paste", move |v, window, cx| {
                if let Some(h) = v.stabs.terms.get(&k).and_then(|p| p.focus.clone()) {
                    window.focus(&h, cx);
                }
                crate::term_find::paste(v, &k, cx);
            })
            .icon("paste")
            .keys(v.keys.show("term.paste")),
        );
        // Closing its tab leaves it running on the box. One in the sidebar is
        // closed there.
        if p.is_held() && !key.starts_with("term:") {
            let k = key.to_string();
            out.push(
                item("Close terminal", move |v, _, cx| v.end_terminal(&k, cx))
                    .icon("trash")
                    .danger(),
            );
        }
    }
    if crate::tabs::front_key(v).as_deref() == Some(key) {
        out.push(
            item("Find", crate::term_find::find_open)
                .icon("search")
                .keys(v.keys.show("term.find")),
        );
    }
    out.push(
        item("New terminal", |v, window, cx| {
            v.new_terminal_here(window, cx)
        })
        .icon("terminal")
        .keys(v.keys.show("terminal.new"))
        .sep(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.label.as_ref()).collect()
    }

    #[test]
    fn the_highlight_goes_round() {
        let three = || (0..3).map(|i| item(format!("{i}"), |_, _, _| {}));
        let mut m = Menu::new(ID.into(), Point::default(), three().collect());
        assert_eq!(m.hot, None);
        m.step(false);
        assert_eq!(m.hot, Some(2));
        m.step(true);
        assert_eq!(m.hot, Some(0));
        m.step(true);
        assert_eq!(m.hot, Some(1));
        // A menu of choices starts at the one in use.
        let items = three().enumerate().map(|(i, x)| x.picked(i == 1)).collect();
        assert_eq!(Menu::new(ID.into(), Point::default(), items).hot, Some(1));
    }

    #[test]
    fn a_deleted_file_only_shows_its_changes() {
        let ch = |mark| Change {
            path: "src/a.rs".into(),
            mark,
            lines: None,
            untracked: false,
        };
        assert_eq!(
            labels(&opens("src/a.rs", Some(&ch('D')))),
            ["Show changes", "Read in Changes"]
        );
        assert_eq!(
            labels(&opens("src/a.rs", Some(&ch('M')))),
            ["Open", "Show changes", "Read in Changes"]
        );
        assert_eq!(labels(&opens("src/a.rs", None)), ["Open"]);
    }

    #[test]
    fn a_branch_has_no_folder_to_show() {
        let repo = PathBuf::from("r");
        let branch = FilesSrc::Branch {
            repo: repo.clone(),
            branch: "b".into(),
        };
        assert_eq!(labels(&paths(Some(&branch), "a/b")), ["Copy path"]);
        let dir = FilesSrc::Dir {
            dir: repo.clone(),
            repo,
        };
        assert_eq!(labels(&paths(Some(&dir), "a/b")).len(), 3);
        assert_eq!(
            on_disk(Path::new("r"), "a/b"),
            Path::new("r").join("a").join("b")
        );
    }

    #[test]
    fn a_copied_conversation_reads_in_order() {
        let feed = [
            FeedItem::User("one\ntwo".into()),
            FeedItem::Tool {
                state: crate::model::ToolState::Ok,
                name: "Read".into(),
                target: "a.rs".into(),
                meta: "".into(),
            },
            FeedItem::Prose("done".into()),
        ];
        assert_eq!(transcript(&feed), "> one\n> two\n\n[Read] a.rs\n\ndone");
    }
}
