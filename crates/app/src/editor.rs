//! The file editor: the session view's Editor tab, which is there while files
//! are open. A click in the inspector's Files opens one.
//!
//! Agents write in the same folders, so a file is compared with what was read
//! before it is saved, and the one on screen is read again every moment: it
//! follows the disk while it has no edits, and asks when it has. An agent can
//! also put a link in its worktree that leads somewhere else; such a file is
//! neither read nor written (`locate`).

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, Entity, Focusable, InteractiveElement,
    IntoElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder,
};
use gpui_component::input::{Editor, EditorState, InputEvent, TabSize};
use gpui_component::tooltip::Tooltip;
use mellifer_protocol::files::{FileRead, FileSaved};
use mellifer_ui::{BtnKind, button_sm, c, color::*, cs, icon, mono, mono_text, px, rd, text};

use crate::box_files::{self, shown};
use crate::context::RightClick;
use crate::model::FilesSrc;
use crate::pages::Page;
use crate::view::MainView;

/// The session tab the editor is in, after Conversation … History.
pub const TAB_EDITOR: usize = 4;
/// Larger files are not opened.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const RECHECK: Duration = Duration::from_millis(1500);
/// How often a look under way is checked.
const LOOK: Duration = Duration::from_millis(100);

// ------------------------------------------------------------------- disk

/// A file as it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Disk {
    raw: Vec<u8>,
    /// Without the byte order mark, and with `\n` when every line had `\r\n`.
    pub(crate) text: String,
    bom: bool,
    crlf: bool,
    /// What a box calls this version of the file.
    version: String,
}

const BOM: &str = "\u{feff}";

fn decode(raw: Vec<u8>) -> Result<Disk, String> {
    if raw.contains(&0) {
        return Err("it is a binary file".into());
    }
    let all = std::str::from_utf8(&raw).map_err(|_| "it is not UTF-8 text".to_string())?;
    let body = all.strip_prefix(BOM).unwrap_or(all);
    let crlf = body.contains('\n')
        && body.matches("\r\n").count() == body.matches('\n').count()
        && body.matches('\r').count() == body.matches('\n').count();
    let text = if crlf {
        body.replace("\r\n", "\n")
    } else {
        body.to_string()
    };
    let bom = body.len() != all.len();
    Ok(Disk {
        raw,
        text,
        bom,
        crlf,
        version: String::new(),
    })
}

/// `text` as bytes, with the line endings and mark the file had.
fn encode(text: &str, bom: bool, crlf: bool) -> Vec<u8> {
    let mut s = String::with_capacity(text.len() + 3);
    if bom {
        s.push_str(BOM);
    }
    if crlf {
        // Pasted text may bring its own.
        s.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    } else {
        s.push_str(text);
    }
    s.into_bytes()
}

/// Where `path` is on disk. An error when it isn't a plain file inside `dir`.
fn locate(dir: &Path, path: &str) -> Result<PathBuf, String> {
    let rel = Path::new(path);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("its path leads out of the folder".into());
    }
    let full = dir.join(rel);
    let meta = std::fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("it is a link or a folder, not a plain file".into());
    }
    let real = std::fs::canonicalize(&full).map_err(|e| e.to_string())?;
    let root = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
    if !real.starts_with(&root) {
        return Err("a link leads it out of the folder".into());
    }
    Ok(full)
}

fn read_raw(dir: &Path, path: &str) -> Result<Vec<u8>, String> {
    let full = locate(dir, path)?;
    let mut raw = Vec::new();
    std::fs::File::open(full)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut raw))
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > MAX_BYTES {
        return Err("it is larger than 2 MB".into());
    }
    Ok(raw)
}

pub(crate) fn load(src: &FilesSrc, path: &str) -> Result<Disk, String> {
    match src {
        FilesSrc::Dir { dir, .. } => decode(read_raw(dir, path)?),
        FilesSrc::Branch { repo, branch } => {
            let raw = crate::changes::branch_file(repo, branch, path)
                .ok_or("git could not read it from the branch")?;
            if raw.len() as u64 > MAX_BYTES {
                return Err("it is larger than 2 MB".into());
            }
            decode(raw)
        }
        FilesSrc::Box { project, .. } => match box_files::read(*project, path, None, 0)? {
            FileRead::Text { version, text } => on_box(version, text),
            _ => Err("it isn't there any more".into()),
        },
    }
}

fn on_box(version: String, text: String) -> Result<Disk, String> {
    let mut d = decode(text.into_bytes())?;
    d.version = version;
    Ok(d)
}

/// What a look at a file found.
enum Now {
    Same,
    Raw(Vec<u8>, String),
    Gone,
    Unknown,
}

/// Look at the file. On a box this waits for another version than `seen`.
fn look(src: &FilesSrc, path: &str, seen: &str) -> Now {
    match src {
        FilesSrc::Dir { dir, .. } => match read_raw(dir, path) {
            Ok(raw) => Now::Raw(raw, String::new()),
            Err(_) if is_gone(dir, path) => Now::Gone,
            Err(_) => Now::Unknown,
        },
        FilesSrc::Branch { .. } => Now::Same,
        FilesSrc::Box { project, .. } => {
            match box_files::read(*project, path, Some(seen), box_files::WAIT) {
                Ok(FileRead::Text { version, text }) => Now::Raw(text.into_bytes(), version),
                Ok(FileRead::Same) => Now::Same,
                Ok(FileRead::Gone) => Now::Gone,
                Err(_) => Now::Unknown,
            }
        }
    }
}

/// Write `new` where `path` is; `expect` as for [`save_file`]. Returns what a
/// box calls the new version.
fn store(
    src: &FilesSrc,
    path: &str,
    expect: Option<&Disk>,
    new: &[u8],
) -> Result<String, SaveError> {
    match src {
        FilesSrc::Dir { dir, .. } => {
            save_file(dir, path, expect.map(|d| &d.raw[..]), new).map(|()| String::new())
        }
        FilesSrc::Branch { .. } => Err(SaveError::Failed("it is on a branch".into())),
        FilesSrc::Box { project, .. } => {
            let text = String::from_utf8_lossy(new);
            let expect = expect.map(|d| &d.version[..]);
            match box_files::save(*project, path, &text, expect) {
                Ok(FileSaved::Saved { version }) => Ok(version),
                Ok(FileSaved::Changed) => Err(SaveError::Changed),
                Ok(FileSaved::Gone) => Err(SaveError::Gone),
                Err(e) => Err(SaveError::Failed(e)),
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SaveError {
    /// The file is not what was read any more.
    Changed,
    Gone,
    Failed(String),
}

/// Write `new`. With `expect`, only over a file that still holds it.
fn save_file(dir: &Path, path: &str, expect: Option<&[u8]>, new: &[u8]) -> Result<(), SaveError> {
    if is_gone(dir, path) {
        return Err(SaveError::Gone);
    }
    let full = locate(dir, path).map_err(SaveError::Failed)?;
    if let Some(old) = expect
        && std::fs::read(&full).map_err(|e| SaveError::Failed(e.to_string()))? != old
    {
        return Err(SaveError::Changed);
    }
    // In place, so the file keeps its permissions.
    std::fs::write(&full, new).map_err(|e| SaveError::Failed(e.to_string()))
}

fn is_gone(dir: &Path, path: &str) -> bool {
    std::fs::symlink_metadata(dir.join(path))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// The grammar for a file name; "text" has none.
pub(crate) fn language(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name {
        "Makefile" | "makefile" | "GNUmakefile" => return "make",
        "Cargo.lock" => return "toml",
        "Gemfile" | "Rakefile" => return "ruby",
        ".bashrc" | ".zshrc" | ".profile" => return "bash",
        _ => {}
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref().unwrap_or_default() {
        "rs" => "rust",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "py" | "pyi" => "python",
        "go" => "go",
        "rb" => "ruby",
        "java" => "java",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "css" | "scss" => "css",
        "html" | "htm" => "html",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yml" | "yaml" => "yaml",
        "md" | "mdx" => "markdown",
        "sh" | "bash" | "zsh" => "bash",
        "mk" => "make",
        "diff" | "patch" => "diff",
        _ => "text",
    }
}

/// What Tab inserts: what the file's first indented line starts with.
fn indent(text: &str, lang: &str) -> TabSize {
    let spaces = |n| TabSize {
        tab_size: n,
        hard_tabs: false,
    };
    for l in text.lines().take(2000) {
        if l.starts_with('\t') {
            return TabSize {
                tab_size: 4,
                hard_tabs: true,
            };
        }
        let n = l.len() - l.trim_start_matches(' ').len();
        // One space is the ` *` of a comment.
        if matches!(n, 2 | 4 | 8) && !l.trim().is_empty() {
            return spaces(n);
        }
    }
    match lang {
        "go" | "make" => TabSize {
            tab_size: 4,
            hard_tabs: true,
        },
        "rust" | "python" | "java" | "c" | "cpp" => spaces(4),
        _ => spaces(2),
    }
}

// ------------------------------------------------------------------ state

struct OpenFile {
    id: u64,
    src: FilesSrc,
    path: String,
    disk: Disk,
    state: Entity<EditorState>,
    lang: &'static str,
    dirty: bool,
    saving: bool,
    /// The disk has something else than what is being edited.
    clash: Option<Clash>,
    /// Asked to close with unsaved edits.
    closing: bool,
    /// Bumped by every save and reload: an older read of the disk is void.
    rev: u64,
    /// The version a box said it has, which may not be the one here.
    seen: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clash {
    Changed,
    Gone,
}

impl OpenFile {
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// The worktree's folder, or the branch.
    fn root(&self) -> String {
        match &self.src {
            FilesSrc::Dir { dir, .. } => dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            FilesSrc::Branch { .. } | FilesSrc::Box { .. } => crate::live::files_root(&self.src),
        }
    }

    fn dir(&self) -> Option<&PathBuf> {
        match &self.src {
            FilesSrc::Dir { dir, .. } => Some(dir),
            FilesSrc::Branch { .. } | FilesSrc::Box { .. } => None,
        }
    }

    fn editable(&self) -> bool {
        !matches!(self.src, FilesSrc::Branch { .. })
    }

    /// Where the file is, after "changed".
    fn place(&self) -> String {
        match &self.src {
            FilesSrc::Box { name, .. } => format!("on {name}"),
            _ => "on disk".into(),
        }
    }
}

/// The open files. They stay open when another session is picked, so edits
/// are never out of sight.
#[derive(Default)]
pub struct Files {
    open: Vec<OpenFile>,
    /// Id of the file on screen.
    cur: u64,
    next: u64,
    watching: bool,
    /// Quit was asked for once with unsaved edits.
    quit_asked: bool,
}

impl Files {
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    pub fn unsaved(&self) -> usize {
        self.open.iter().filter(|f| f.dirty).count()
    }

    fn at(&self, id: u64) -> Option<&OpenFile> {
        self.open.iter().find(|f| f.id == id)
    }

    fn at_mut(&mut self, id: u64) -> Option<&mut OpenFile> {
        self.open.iter_mut().find(|f| f.id == id)
    }
}

/// Some pane shows the editor.
fn on_screen(v: &MainView) -> bool {
    v.tab_visible(TAB_EDITOR) && !v.files.is_empty()
}

/// The user is in the editor (the loaded pane, see panes.rs).
pub fn visible(v: &MainView) -> bool {
    v.page == Page::Session && v.tab == TAB_EDITOR && !v.files.is_empty()
}

/// Whether the app may quit. With unsaved edits it shows them the first time.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn may_quit(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) -> bool {
    let n = v.files.unsaved();
    if n == 0 || v.files.quit_asked {
        return true;
    }
    v.files.quit_asked = true;
    if let Some(id) = v.files.open.iter().find(|f| f.dirty).map(|f| f.id) {
        v.go(Page::Session, cx);
        show(v, id, window, cx);
    }
    crate::toast::error(
        v,
        format!(
            "{n} file{} with unsaved edits. Save, or quit again to lose them.",
            if n == 1 { "" } else { "s" }
        ),
    );
    false
}

// ---------------------------------------------------------------- actions

/// Open `path` of the tree in the inspector.
pub fn open(v: &mut MainView, path: &str, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(src) = v.model.tree.as_deref().map(|t| t.src.clone()) else {
        return;
    };
    if let Some(id) = already(v, &src, path) {
        return show(v, id, window, cx);
    }
    let path = path.to_string();
    let from = v.model.selected.clone();
    cx.spawn_in(window, async move |this, cx| {
        let (s, p) = (src.clone(), path.clone());
        let read = cx
            .background_executor()
            .spawn(async move { load(&s, &p) })
            .await;
        let _ = this.update_in(cx, |this, window, cx| {
            // Another session was picked meanwhile.
            if this.model.selected != from {
                return;
            }
            // A double click asks twice.
            if let Some(id) = already(this, &src, &path) {
                return show(this, id, window, cx);
            }
            match read {
                Ok(disk) => add(this, src, path, disk, window, cx),
                Err(e) => {
                    crate::toast::error(this, format!("Can't open {}: {e}", shown(&path)));
                    cx.notify();
                }
            }
        });
    })
    .detach();
}

fn already(v: &MainView, src: &FilesSrc, path: &str) -> Option<u64> {
    let mut all = v.files.open.iter();
    all.find(|f| f.src == *src && f.path == path).map(|f| f.id)
}

fn add(
    v: &mut MainView,
    src: FilesSrc,
    path: String,
    disk: Disk,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    v.files.next += 1;
    let id = v.files.next;
    let lang = language(&path);
    let state = cx.new(|cx| {
        EditorState::new(window, cx)
            .language(lang)
            .tab_size(indent(&disk.text, lang))
            .soft_wrap(false)
            .default_value(disk.text.clone())
    });
    cx.subscribe(&state, move |this, state, ev: &InputEvent, cx| {
        if let InputEvent::Change = ev
            && let Some(f) = this.files.at_mut(id)
        {
            f.dirty = *state.read(cx).text() != *f.disk.text;
            f.closing &= f.dirty;
            this.files.quit_asked = false;
            cx.notify();
        }
    })
    .detach();
    // The line and column in the bar.
    cx.observe(&state, |_, _, cx| cx.notify()).detach();
    v.files.open.push(OpenFile {
        id,
        src,
        path,
        seen: disk.version.clone(),
        disk,
        state,
        lang,
        dirty: false,
        saving: false,
        clash: None,
        closing: false,
        rev: 0,
    });
    show(v, id, window, cx);
}

fn show(v: &mut MainView, id: u64, window: &mut Window, cx: &mut Context<MainView>) {
    v.files.cur = id;
    v.set_tab(TAB_EDITOR, cx);
    focus(v, window, cx);
    watch(v, cx);
}

/// Put the caret in the file on screen.
pub fn focus(v: &MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if let Some(f) = v.files.at(v.files.cur) {
        f.state.update(cx, |s, cx| s.focus(window, cx));
    }
}

/// Save the file. `force` writes over what somebody else wrote.
fn save(
    v: &mut MainView,
    id: u64,
    force: bool,
    close: bool,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let Some(f) = v.files.at_mut(id) else { return };
    if !f.editable() || f.saving || !(f.dirty || force) {
        return;
    }
    f.saving = true;
    f.rev += 1;
    let text = f.state.read(cx).value().to_string();
    let new = encode(&text, f.disk.bom, f.disk.crlf);
    let expect = (!force).then(|| f.disk.clone());
    let (src, path) = (f.src.clone(), f.path.clone());
    // A click on a button took the keyboard from the text.
    if v.files.cur == id && visible(v) {
        focus(v, window, cx);
    }
    cx.notify();
    cx.spawn_in(window, async move |this, cx| {
        let (done, new) = cx
            .background_executor()
            .spawn(async move {
                let done = store(&src, &path, expect.as_ref(), &new);
                (done, new)
            })
            .await;
        let _ = this.update_in(cx, |this, window, cx| {
            let Some(f) = this.files.at_mut(id) else {
                return;
            };
            f.saving = false;
            match done {
                Ok(version) => {
                    f.seen = version.clone();
                    f.disk.version = version;
                    f.disk.raw = new;
                    f.disk.text = text;
                    f.clash = None;
                    f.closing = false;
                    // Typing went on while it was written.
                    f.dirty = *f.state.read(cx).text() != *f.disk.text;
                    if close && !f.dirty {
                        drop_file(this, id, window, cx);
                    }
                }
                Err(SaveError::Changed) => {
                    f.closing = false;
                    f.clash = Some(Clash::Changed);
                }
                Err(SaveError::Gone) => {
                    f.closing = false;
                    f.clash = Some(Clash::Gone);
                }
                Err(SaveError::Failed(e)) => {
                    let m = format!("Couldn't save {}: {e}", shown(&f.path));
                    crate::toast::error(this, m);
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// Close the file, or ask first when it has unsaved edits.
fn close(v: &mut MainView, id: u64, window: &mut Window, cx: &mut Context<MainView>) {
    match v.files.at_mut(id) {
        Some(f) if f.dirty || f.saving => {
            f.closing = f.dirty;
            show(v, id, window, cx);
        }
        Some(_) => drop_file(v, id, window, cx),
        None => {}
    }
}

fn drop_file(v: &mut MainView, id: u64, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(ix) = v.files.open.iter().position(|f| f.id == id) else {
        return;
    };
    v.files.open.remove(ix);
    if v.files.cur == id
        && let Some(f) = v.files.open.get(ix).or(v.files.open.last())
    {
        v.files.cur = f.id;
    }
    if v.files.is_empty() {
        v.close_editor(cx);
        v.focus_page(window, cx);
    } else if visible(v) {
        focus(v, window, cx);
    }
    cx.notify();
}

/// Take what is on disk and forget the edits.
fn reload(v: &mut MainView, id: u64, disk: Disk, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(f) = v.files.at_mut(id) else { return };
    f.rev += 1;
    f.dirty = false;
    f.closing = false;
    f.clash = None;
    f.seen = disk.version.clone();
    f.disk = disk;
    let text = f.disk.text.clone();
    f.state.update(cx, |s, cx| {
        let (at, scroll) = (s.cursor_position(), s.scroll_offset());
        let focused = s.focus_handle(cx).is_focused(window);
        s.set_value(text, window, cx);
        // Setting the caret takes the focus, so only with it.
        if focused {
            s.set_cursor_position(at, window, cx);
        }
        s.set_scroll_offset(scroll, cx);
    });
    cx.notify();
}

fn reload_now(v: &mut MainView, id: u64, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(f) = v.files.at(id) else { return };
    let (rev, src, path) = (f.rev, f.src.clone(), f.path.clone());
    focus(v, window, cx);
    cx.spawn_in(window, async move |this, cx| {
        let read = cx
            .background_executor()
            .spawn(async move { load(&src, &path) });
        let read = read.await;
        let _ = this.update_in(cx, |this, window, cx| {
            let Some(f) = this.files.at(id).filter(|f| f.rev == rev) else {
                return;
            };
            match read {
                Ok(d) => reload(this, id, d, window, cx),
                Err(e) => {
                    let m = format!("Can't read {}: {e}", shown(&f.path));
                    crate::toast::error(this, m);
                    cx.notify();
                }
            }
        });
    })
    .detach();
}

/// Follow the file on screen while the editor is visible.
fn watch(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.files.watching {
        return;
    }
    v.files.watching = true;
    let Some(window) = cx.active_window().or(cx.windows().first().copied()) else {
        v.files.watching = false;
        return;
    };
    cx.spawn(async move |this, cx| {
        loop {
            let job = this.update(cx, |this, _| {
                if !on_screen(this) {
                    this.files.watching = false;
                    return None;
                }
                let f = this.files.at(this.files.cur)?;
                Some((f.id, f.rev, f.src.clone(), f.path.clone(), f.seen.clone()))
            });
            let Ok(job) = job else { break };
            let Some((id, rev, src, path, seen)) = job else {
                let _ = this.update(cx, |this, _| this.files.watching = false);
                break;
            };
            if !matches!(src, FilesSrc::Branch { .. }) {
                let found = Arc::new(Mutex::new(None));
                let slot = found.clone();
                let job = cx.background_executor().spawn(async move {
                    let now = look(&src, &path, &seen);
                    *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(now);
                });
                // A box answers late when nothing changes. Another file on
                // screen, or a save, doesn't wait for that.
                let now = loop {
                    cx.background_executor().timer(LOOK).await;
                    let now = found.lock().unwrap_or_else(|p| p.into_inner()).take();
                    let still = this.update(cx, |this, _| {
                        let f = this.files.at(this.files.cur);
                        on_screen(this) && f.is_some_and(|f| f.id == id && f.rev == rev)
                    });
                    match still {
                        Ok(true) if now.is_none() => {}
                        _ => break now,
                    }
                };
                job.detach();
                let Some(now) = now else { continue };
                let r = window.update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| settle(this, id, rev, now, window, cx))
                });
                if r.is_err() {
                    break;
                }
            }
            cx.background_executor().timer(RECHECK).await;
        }
    })
    .detach();
}

/// Act on what the disk has now.
fn settle(
    v: &mut MainView,
    id: u64,
    rev: u64,
    now: Now,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let Some(f) = v.files.at_mut(id) else { return };
    if f.rev != rev || f.saving {
        return;
    }
    let clash = match now {
        Now::Raw(raw, version) if raw == f.disk.raw => {
            f.disk.version = version.clone();
            f.seen = version;
            None
        }
        Now::Raw(raw, version) => {
            f.seen = version.clone();
            match decode(raw) {
                // Somebody wrote just what is being edited, or there is
                // nothing to lose.
                Ok(mut d) if !f.dirty || *f.state.read(cx).text() == *d.text => {
                    d.version = version;
                    return reload(v, id, d, window, cx);
                }
                _ => Some(Clash::Changed),
            }
        }
        Now::Gone => {
            f.seen = "gone".into();
            Some(Clash::Gone)
        }
        // Locked for a moment, replaced by something that isn't text, or the
        // box is away.
        Now::Same | Now::Unknown => f.clash,
    };
    if f.clash != clash {
        f.clash = clash;
        cx.notify();
    }
}

/// Keys of the editor; `true` when it was one.
pub fn on_key(
    v: &mut MainView,
    ks: &gpui::Keystroke,
    window: &mut Window,
    cx: &mut Context<MainView>,
) -> bool {
    let m = &ks.modifiers;
    let command = if cfg!(target_os = "macos") {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    };
    if !visible(v) || !command || m.alt || m.shift {
        return false;
    }
    let id = v.files.cur;
    match ks.key.as_str() {
        "s" => save(v, id, false, false, window, cx),
        "w" => close(v, id, window, cx),
        _ => return false,
    }
    true
}

// ------------------------------------------------------------------- view

fn act(
    id: &'static str,
    kind: BtnKind,
    label: &'static str,
    cx: &mut Context<MainView>,
    f: impl Fn(&mut MainView, &mut Window, &mut Context<MainView>) + 'static,
) -> Stateful<Div> {
    button_sm(kind)
        .id(id)
        .flex_none()
        .cursor_pointer()
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| f(this, window, cx)))
}

fn file_tab(v: &MainView, f: &OpenFile, cx: &mut Context<MainView>) -> Stateful<Div> {
    let (id, on) = (f.id, f.id == v.files.cur);
    let same_name = v.files.open.iter().filter(|o| o.name() == f.name()).count() > 1;
    let full: SharedString = format!("{} / {}", f.root(), shown(&f.path)).into();
    // Enough to tell two files with one name apart.
    let hint = match f.path.rsplit_once('/') {
        Some((folder, _)) => folder.rsplit('/').next().unwrap_or(folder).to_string(),
        None => f.root(),
    };
    div()
        .id(("ed-tab", id as usize))
        .flex_none()
        .h(px(30.))
        .pl(px(11.))
        .pr(px(5.))
        .rounded(rd(8.))
        .flex()
        .items_center()
        .gap(px(7.))
        .cursor_pointer()
        .map(|d| {
            if on {
                d.bg(c(HI))
            } else {
                d.hover(|s| s.bg(c(RAI)))
            }
        })
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
        .child(mono_text(shown(f.name()), 12.5, if on { INK } else { MUTE }).whitespace_nowrap())
        .when(same_name, |d| {
            d.child(mono_text(hint, 11.5, DIM).whitespace_nowrap())
        })
        .when(f.dirty, |d| {
            d.child(div().size(px(7.)).flex_none().rounded_full().bg(c(INK2)))
        })
        .child(
            div()
                .id(("ed-close", id as usize))
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(rd(5.))
                .hover(|s| s.bg(c(LINE2)))
                .child(icon("close", 11., DIM))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    close(this, id, window, cx);
                })),
        )
        .menu(cx, move |v| {
            let mut out = vec![crate::context::item("Close", move |v, window, cx| {
                close(v, id, window, cx)
            })];
            if let Some(f) = v.files.at(id) {
                out.extend(crate::context::download(Some(&f.src), &f.path));
                out.extend(crate::context::paths(Some(&f.src), &f.path));
            }
            out
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| show(this, id, window, cx)))
}

/// A question about the file, with its answers.
fn ask(why: String, buttons: Vec<Stateful<Div>>) -> Div {
    div()
        .flex_none()
        .px(px(16.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .bg(c(RAI))
        .border_b_1()
        .border_color(c(LINE))
        .child(text(why, 13.5, INK2).flex_1().min_w_0())
        .children(buttons)
}

fn question(f: &OpenFile, cx: &mut Context<MainView>) -> Option<Div> {
    let (id, name, place) = (f.id, shown(f.name()), f.place());
    if f.closing {
        return Some(ask(
            format!("{name} has edits that aren't saved."),
            vec![
                act(
                    "ed-keep",
                    BtnKind::Ghost,
                    "Keep editing",
                    cx,
                    move |v, w, cx| {
                        if let Some(f) = v.files.at_mut(id) {
                            f.closing = false;
                        }
                        focus(v, w, cx);
                        cx.notify();
                    },
                ),
                act(
                    "ed-drop",
                    BtnKind::Default,
                    "Discard",
                    cx,
                    move |v, w, cx| drop_file(v, id, w, cx),
                ),
                act(
                    "ed-sc",
                    BtnKind::Primary,
                    "Save and close",
                    cx,
                    move |v, w, cx| save(v, id, false, true, w, cx),
                ),
            ],
        ));
    }
    match f.clash? {
        Clash::Changed => Some(ask(
            format!("{name} changed {place} while you were editing it."),
            vec![
                act(
                    "ed-load",
                    BtnKind::Default,
                    "Load theirs",
                    cx,
                    move |v, w, cx| reload_now(v, id, w, cx),
                ),
                act(
                    "ed-over",
                    BtnKind::Default,
                    "Overwrite with mine",
                    cx,
                    move |v, w, cx| save(v, id, true, false, w, cx),
                ),
            ],
        )),
        Clash::Gone => Some(ask(
            format!("{name} isn't {place} any more. This is the last text it had here."),
            vec![act(
                "ed-gone",
                BtnKind::Default,
                "Close",
                cx,
                move |v, w, cx| close(v, id, w, cx),
            )],
        )),
    }
}

/// The Editor tab's body, left of the inspector.
pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let Some(f) = v.files.at(v.files.cur) else {
        return div().flex_1().into_any_element();
    };
    let id = f.id;
    let at = f.state.read(cx).cursor_position();
    let tree = v.model.tree.as_deref().filter(|t| t.src == f.src);
    let changed = tree.is_some_and(|t| t.changed.iter().any(|ch| ch.path == f.path));
    let tabs: Vec<_> = v.files.open.iter().map(|o| file_tab(v, o, cx)).collect();
    let path = f.path.clone();
    let bar = div()
        .flex_none()
        .h(px(42.))
        .pl(px(16.))
        .pr(px(12.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            mono_text(format!("{} / {}", f.root(), shown(&f.path)), 12.5, MUTE)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
        .child(mono_text(format!("{}:{}", at.line + 1, at.character + 1), 12., DIM).flex_none())
        .when(f.lang != "text", |d| {
            d.child(mono_text(f.lang, 12., DIM).flex_none())
        })
        .when(!f.editable(), |d| {
            d.child(mono_text("read only", 12., DIM).flex_none())
        })
        .when(changed, |d| {
            d.child(act(
                "ed-diff",
                BtnKind::Ghost,
                "Changes",
                cx,
                move |v, _, cx| crate::inspect::open_diff(v, &path, cx),
            ))
        })
        .when(f.dir().is_some(), |d| {
            d.child(act(
                "ed-show",
                BtnKind::Ghost,
                "Show in folder",
                cx,
                move |v, _, cx| {
                    if let Some(f) = v.files.at(id)
                        && let Some(dir) = f.dir()
                    {
                        cx.reveal_path(&f.path.split('/').fold(dir.clone(), |d, p| d.join(p)));
                    }
                },
            ))
        })
        .when(f.dirty || f.saving, |d| {
            let label = if f.saving { "Saving…" } else { "Save" };
            d.child(act(
                "ed-save",
                BtnKind::Primary,
                label,
                cx,
                move |v, w, cx| save(v, id, false, false, w, cx),
            ))
        });
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(
            div()
                .id("ed-tabs")
                .flex_none()
                .h(px(42.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(4.))
                .overflow_x_scroll()
                .border_b_1()
                .border_color(c(LINE))
                .children(tabs),
        )
        .child(bar)
        .children(question(f, cx))
        .child(
            div()
                .id(("ed", id as usize))
                .own_menu()
                .flex_1()
                .min_h_0()
                .child(
                    Editor::new(&f.state)
                        .appearance(false)
                        .bordered(false)
                        .readonly(!f.editable())
                        .h(gpui::relative(1.))
                        .font_family(mono())
                        .text_size(cs(13.)),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mellifer-ed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src")).unwrap();
        d
    }

    #[test]
    fn unedited_files_keep_every_byte() {
        for s in [
            "",
            "a",
            "a\nb\n",
            "a\r\nb\r\n",
            "a\r\nb\n",
            "a\rb\r\n",
            "\u{feff}a\r\nb",
            "\r\r\n",
        ] {
            let d = decode(s.as_bytes().to_vec()).unwrap();
            assert_eq!(encode(&d.text, d.bom, d.crlf), s.as_bytes(), "{s:?}");
        }
        assert_eq!(decode(b"a\r\nb\r\n".to_vec()).unwrap().text, "a\nb\n");
        assert_eq!(encode("x\ny\r\n", false, true), b"x\r\ny\r\n");
        assert!(decode(vec![1, 0, 2]).is_err());
        assert!(decode(vec![0xff, 0xfe, b'a']).is_err());
    }

    #[test]
    fn saving_never_loses_what_somebody_else_wrote() {
        let d = folder("save");
        let f = d.join("src/a.txt");
        std::fs::write(&f, "one").unwrap();
        assert_eq!(save_file(&d, "src/a.txt", Some(b"one"), b"two"), Ok(()));
        std::fs::write(&f, "agent").unwrap();
        assert_eq!(
            save_file(&d, "src/a.txt", Some(b"two"), b"mine"),
            Err(SaveError::Changed)
        );
        assert_eq!(std::fs::read(&f).unwrap(), b"agent");
        assert_eq!(save_file(&d, "src/a.txt", None, b"mine"), Ok(()));
        assert_eq!(std::fs::read(&f).unwrap(), b"mine");
        std::fs::remove_file(&f).unwrap();
        assert_eq!(save_file(&d, "src/a.txt", None, b"x"), Err(SaveError::Gone));
        assert!(!f.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_plain_files_inside_the_folder() {
        let d = folder("in");
        std::fs::write(d.join("src/a.txt"), "a").unwrap();
        assert!(locate(&d, "src/a.txt").is_ok());
        assert!(locate(&d, "src").is_err());
        assert!(locate(&d.join("src"), "../src/a.txt").is_err());
        assert!(locate(&d, "nope").is_err());
        std::fs::write(d.join("big"), vec![b'a'; MAX_BYTES as usize + 1]).unwrap();
        assert!(read_raw(&d, "big").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        use std::os::unix::fs::symlink;
        let (d, out) = (folder("ln"), folder("ln-out"));
        std::fs::write(out.join("secret"), "s").unwrap();
        symlink(out.join("secret"), d.join("file")).unwrap();
        symlink(&out, d.join("dir")).unwrap();
        assert!(locate(&d, "file").is_err());
        assert!(locate(&d, "dir/secret").is_err());
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn languages_and_indents() {
        assert_eq!(language("src/a.rs"), "rust");
        assert_eq!(language("a/Makefile"), "make");
        assert_eq!(language("X.JSON"), "json");
        assert_eq!(language("LICENSE"), "text");
        assert!(indent("a\n\tb", "rust").hard_tabs);
        assert_eq!(indent("/*\n * x\n */\n  a", "rust").tab_size, 2);
        assert_eq!(indent("", "rust").tab_size, 4);
    }

    /// Every language named here has its grammar compiled in.
    #[test]
    fn grammars_are_there() {
        use gpui_component::highlighter::LanguageRegistry;
        let have = LanguageRegistry::singleton().languages();
        for f in [
            "a.rs", "a.js", "a.ts", "a.tsx", "a.py", "a.go", "a.rb", "a.java", "a.c", "a.cpp",
            "a.css", "a.html", "a.json", "a.toml", "a.yml", "a.md", "a.sh", "a.mk", "a.diff",
        ] {
            let l = language(f);
            assert!(have.iter().any(|h| h.as_ref() == l), "{l} in {have:?}");
        }
    }
}
