//! The session view's Terminal tab: a real terminal. `alacritty_terminal`
//! keeps the grid and parses the output, `portable-pty` runs the user's own
//! login shell in the run's worktree. Demo mode feeds the prototype's static
//! lines into the same grid, so both draw with the same painter.
//!
//! One pane per session key, kept until the app quits. Dropping a pane sends
//! the shell SIGHUP (portable-pty's `kill`) and closes the PTY.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb};
use gpui::{
    App, Bounds, ContentMask, Font, FontWeight, Hsla, IntoElement, Keystroke, Pixels, ScrollDelta,
    Styled, TextAlign, TextRun, Window, canvas, fill, font, point, px, size,
};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// `.term`: 14px mono, line-height 1.75, padding 24/28, #0E0E0D on #D6D6D0.
pub const FONT_SIZE: f32 = 14.;
pub const LINE_H: f32 = 24.5;
pub const PAD_X: f32 = 28.;
pub const PAD_Y: f32 = 24.;
pub const BG: u32 = 0x0E0E0D;
pub const FG: u32 = 0xD6D6D0;

/// The 16 ANSI colours, tuned to the prototype's palette (sage, red, ink).
const ANSI: [u32; 16] = [
    0x1A1A19, 0xE59C90, 0xA7C9AE, 0xE8C27A, 0x8FB3D9, 0xC8A2C8, 0x8CC7C1, 0xD4D4CE, // normal
    0x6A6A65, 0xEBB3AA, 0xC6DECB, 0xF0D49A, 0xA9C7E8, 0xDCBDDC, 0xA8DAD4, 0xF2F2EE, // bright
];

// ---------------------------------------------------------------- core

/// Size of the grid, for `Term::new` / `Term::resize`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

type Writer = Arc<Mutex<Option<Box<dyn Write + Send>>>>;

/// Answers the terminal's requests (cursor position reports and the like)
/// back into the PTY.
#[derive(Clone)]
pub struct Listener {
    writer: Writer,
    exited: Arc<AtomicBool>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(s) => {
                if let Some(w) = self.writer.lock().unwrap().as_mut() {
                    let _ = w.write_all(s.as_bytes());
                    let _ = w.flush();
                }
            }
            Event::Exit | Event::ChildExit(_) => self.exited.store(true, Ordering::SeqCst),
            _ => {}
        }
    }
}

/// The grid plus its parser.
pub struct Grid {
    pub term: Term<Listener>,
    processor: Processor,
}

impl Grid {
    pub fn new(size: GridSize, listener: Listener) -> Grid {
        Grid {
            term: Term::new(Config::default(), &size, listener),
            processor: Processor::new(),
        }
    }

    /// Parse bytes from the program into the grid.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.processor.advance(&mut self.term, bytes);
    }

    pub fn size(&self) -> GridSize {
        GridSize {
            cols: self.term.columns(),
            rows: self.term.screen_lines(),
        }
    }

    /// The visible rows as plain text (trailing blanks trimmed).
    #[cfg(test)]
    pub fn lines(&self) -> Vec<String> {
        let grid = self.term.grid();
        let off = grid.display_offset() as i32;
        (0..self.term.screen_lines() as i32)
            .map(|r| {
                let row = &grid[Line(r - off)];
                let mut s = String::new();
                for c in 0..self.term.columns() {
                    let cell = &row[Column(c)];
                    if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        s.push(cell.c);
                    }
                }
                s.trim_end().to_string()
            })
            .collect()
    }
}

/// State shared by the UI thread and the PTY reader thread.
struct Shared {
    grid: Mutex<Grid>,
    writer: Writer,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    dirty: AtomicBool,
    exited: Arc<AtomicBool>,
    /// Fractional wheel lines not yet scrolled.
    wheel: Mutex<f32>,
}

/// One terminal: a live shell, or the demo's static lines.
pub struct TermPane {
    shared: Arc<Shared>,
    child: Option<Box<dyn Child + Send + Sync>>,
    pub focus: Option<gpui::FocusHandle>,
}

impl TermPane {
    fn with(size: GridSize) -> TermPane {
        let writer: Writer = Arc::new(Mutex::new(None));
        let exited = Arc::new(AtomicBool::new(false));
        let listener = Listener {
            writer: writer.clone(),
            exited: exited.clone(),
        };
        TermPane {
            shared: Arc::new(Shared {
                grid: Mutex::new(Grid::new(size, listener)),
                writer,
                master: Mutex::new(None),
                dirty: AtomicBool::new(true),
                exited,
                wheel: Mutex::new(0.),
            }),
            child: None,
            focus: None,
        }
    }

    /// A pane that only shows `ansi` (no process).
    pub fn fixed(ansi: &str, size: GridSize) -> TermPane {
        let p = TermPane::with(size);
        p.shared.grid.lock().unwrap().feed(ansi.as_bytes());
        p
    }

    /// The user's login shell (`$SHELL`, else their passwd entry) in `cwd`,
    /// which is `repo` or one of its agent worktrees.
    ///
    /// An agent wrote the worktree, and the user's prompt or editor may run
    /// git in it. So the worktree's git pointers are checked first (a
    /// tampered `.git` or `commondir` could load a config the agent wrote),
    /// and git started from this shell gets fsmonitor, hooks and the global
    /// attributes file switched off through `GIT_CONFIG_*`, which outrank
    /// every config file.
    pub fn shell(cwd: &Path, repo: Option<&Path>, size: GridSize) -> anyhow::Result<TermPane> {
        if let Some(repo) = repo {
            mellifer_worktree::check_linked(repo, cwd)?;
        }
        let mut cmd = CommandBuilder::new_default_prog();
        cmd.cwd(cwd);
        for (k, v) in git_hardening_env() {
            cmd.env(k, v);
        }
        Self::spawn(cmd, size)
    }

    /// A shell on a box over the user's own `ssh` (their config, agent and
    /// known_hosts): `ssh -t <dest>`, or with `dir`,
    /// `ssh -t <dest> -- cd <dir> && exec $SHELL -l`. The destination is
    /// checked the way the daemon checks it before it reaches argv.
    pub fn ssh(dest: &str, dir: Option<&str>, size: GridSize) -> anyhow::Result<TermPane> {
        let args = ssh_args(dest, dir)?;
        let bin = std::env::var_os("MELLIFER_SSH").unwrap_or_else(|| "ssh".into());
        let mut cmd = CommandBuilder::new(bin);
        cmd.args(args);
        if let Some(home) = std::env::var_os("HOME") {
            cmd.cwd(home);
        }
        Self::spawn(cmd, size)
    }

    /// Run `cmd` in a new PTY of `size`.
    pub fn spawn(mut cmd: CommandBuilder, size: GridSize) -> anyhow::Result<TermPane> {
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        let pair = native_pty_system().openpty(pty_size(size))?;
        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;

        let mut pane = TermPane::with(size);
        *pane.shared.writer.lock().unwrap() = Some(writer);
        *pane.shared.master.lock().unwrap() = Some(pair.master);
        pane.child = Some(child);

        let shared = pane.shared.clone();
        std::thread::Builder::new()
            .name("mellifer-pty".into())
            .spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            shared.grid.lock().unwrap().feed(&buf[..n]);
                            shared.dirty.store(true, Ordering::SeqCst);
                        }
                    }
                }
                shared.exited.store(true, Ordering::SeqCst);
                shared.dirty.store(true, Ordering::SeqCst);
            })?;
        Ok(pane)
    }

    /// The program has exited (or the PTY closed).
    pub fn exited(&self) -> bool {
        self.shared.exited.load(Ordering::SeqCst)
    }

    pub fn is_live(&self) -> bool {
        self.child.is_some()
    }

    /// True once after new output arrived.
    pub fn take_dirty(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn lines(&self) -> Vec<String> {
        self.shared.grid.lock().unwrap().lines()
    }

    /// Send bytes to the program and jump back to the live screen.
    pub fn write(&self, bytes: &[u8]) {
        if let Some(w) = self.shared.writer.lock().unwrap().as_mut() {
            let _ = w.write_all(bytes);
            let _ = w.flush();
        }
        self.shared
            .grid
            .lock()
            .unwrap()
            .term
            .scroll_display(Scroll::Bottom);
    }

    /// Paste text, bracketed if the program asked for it.
    pub fn paste(&self, text: &str) {
        let bracketed = self
            .shared
            .grid
            .lock()
            .unwrap()
            .term
            .mode()
            .contains(TermMode::BRACKETED_PASTE);
        self.write(&paste_bytes(text, bracketed));
    }

    /// Handle a key press. Returns false for keys the terminal leaves to the
    /// app (⌘ shortcuts other than paste).
    pub fn key(&self, ks: &Keystroke, cx: &mut App) -> bool {
        if ks.modifiers.platform {
            if ks.key == "v" {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.paste(&t);
                }
                return true;
            }
            return false;
        }
        let app_cursor = self
            .shared
            .grid
            .lock()
            .unwrap()
            .term
            .mode()
            .contains(TermMode::APP_CURSOR);
        match key_bytes(ks, app_cursor) {
            Some(b) => {
                self.write(&b);
                true
            }
            None => false,
        }
    }

    /// Mouse wheel: scroll the history, or send arrows to full-screen
    /// programs (less, vim) that use the alternate screen.
    pub fn wheel(&self, delta: ScrollDelta) {
        let lines = match delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => f32::from(p.y) / LINE_H,
        };
        let n = {
            let mut acc = self.shared.wheel.lock().unwrap();
            *acc += lines;
            let n = acc.trunc() as i32;
            *acc -= n as f32;
            n
        };
        if n == 0 {
            return;
        }
        let mut g = self.shared.grid.lock().unwrap();
        if g.term.mode().contains(TermMode::ALT_SCREEN) {
            let app = g.term.mode().contains(TermMode::APP_CURSOR);
            drop(g);
            let arrow = match (n > 0, app) {
                (true, false) => "\x1b[A",
                (true, true) => "\x1bOA",
                (false, false) => "\x1b[B",
                (false, true) => "\x1bOB",
            };
            if let Some(w) = self.shared.writer.lock().unwrap().as_mut() {
                let _ = w.write_all(arrow.repeat(n.unsigned_abs() as usize).as_bytes());
                let _ = w.flush();
            }
        } else {
            g.term.scroll_display(Scroll::Delta(n));
        }
        self.shared.dirty.store(true, Ordering::SeqCst);
    }

    /// The painted grid. Fills its parent; the grid follows its size.
    pub fn element(&self) -> impl IntoElement + use<> {
        let shared = self.shared.clone();
        let shared2 = self.shared.clone();
        let live = self.child.is_some();
        canvas(
            move |bounds, window, _| {
                let font = mono_font(FontWeight::NORMAL);
                let id = window.text_system().resolve_font(&font);
                let cell_w = window
                    .text_system()
                    .advance(id, px(FONT_SIZE), 'm')
                    .map(|s| s.width)
                    .unwrap_or(px(FONT_SIZE * 0.6));
                // Live shells follow the panel; the demo keeps its own size
                // so its lines are not rewrapped.
                if live {
                    let w = f32::from(bounds.size.width) - PAD_X * 2.;
                    let h = f32::from(bounds.size.height) - PAD_Y * 2.;
                    let size = GridSize {
                        cols: ((w / f32::from(cell_w)).floor() as usize).max(2),
                        rows: ((h / LINE_H).floor() as usize).max(1),
                    };
                    let mut g = shared.grid.lock().unwrap();
                    if g.size() != size {
                        g.term.resize(size);
                        drop(g);
                        if let Some(m) = shared.master.lock().unwrap().as_ref() {
                            let _ = m.resize(pty_size(size));
                        }
                    }
                }
                cell_w
            },
            move |bounds, cell_w, window, cx| {
                window.paint_quad(fill(bounds, hsla(BG)));
                let origin = bounds.origin + point(px(PAD_X), px(PAD_Y));
                let g = shared2.grid.lock().unwrap();
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint_grid(&g.term, origin, cell_w, window, cx)
                });
            },
        )
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
    }
}

impl Drop for TermPane {
    fn drop(&mut self) {
        // portable-pty's kill is SIGHUP on unix: the shell hangs up like a
        // closed terminal window. Then close our end of the PTY.
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
        }
        self.shared.writer.lock().unwrap().take();
        self.shared.master.lock().unwrap().take();
    }
}

/// Pasted text with every control character but tab and newlines removed
/// (ESC, C1 controls such as CSI U+009B, DEL), so a paste can never smuggle
/// an end-of-paste marker or any other escape sequence. Newlines become CR.
pub fn sanitize_paste(text: &str) -> String {
    text.replace("\r\n", "\r")
        .chars()
        .filter_map(|ch| match ch {
            '\n' | '\r' => Some('\r'),
            '\t' => Some('\t'),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// The bytes a paste sends: sanitized, and bracketed when asked for.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let clean = sanitize_paste(text);
    if bracketed {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.into_bytes()
    }
}

fn pty_size(s: GridSize) -> PtySize {
    PtySize {
        rows: s.rows.clamp(1, u16::MAX as usize) as u16,
        cols: s.cols.clamp(1, u16::MAX as usize) as u16,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Bytes for a key press, xterm style.
pub fn key_bytes(ks: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = &ks.modifiers;
    let arrow = |c: char| {
        if m.shift || m.alt || m.control {
            let n = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
            format!("\x1b[1;{n}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let fixed: Option<&[u8]> = match ks.key.as_str() {
        "enter" => Some(b"\r"),
        "backspace" => Some(if m.alt { b"\x1b\x7f" } else { b"\x7f" }),
        "tab" => Some(if m.shift { b"\x1b[Z" } else { b"\t" }),
        "escape" => Some(b"\x1b"),
        "home" => Some(b"\x1b[H"),
        "end" => Some(b"\x1b[F"),
        "pageup" => Some(b"\x1b[5~"),
        "pagedown" => Some(b"\x1b[6~"),
        "delete" => Some(b"\x1b[3~"),
        "insert" => Some(b"\x1b[2~"),
        _ => None,
    };
    if let Some(b) = fixed {
        return Some(b.to_vec());
    }
    match ks.key.as_str() {
        "up" => return Some(arrow('A')),
        "down" => return Some(arrow('B')),
        "right" => return Some(arrow('C')),
        "left" => return Some(arrow('D')),
        _ => {}
    }
    if let Some(n) = ks.key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        let s = match n {
            1 => "\x1bOP",
            2 => "\x1bOQ",
            3 => "\x1bOR",
            4 => "\x1bOS",
            5 => "\x1b[15~",
            6 => "\x1b[17~",
            7 => "\x1b[18~",
            8 => "\x1b[19~",
            9 => "\x1b[20~",
            10 => "\x1b[21~",
            11 => "\x1b[23~",
            12 => "\x1b[24~",
            _ => return None,
        };
        return Some(s.as_bytes().to_vec());
    }
    if m.control {
        let k = if ks.key == "space" {
            " "
        } else {
            ks.key.as_str()
        };
        let mut ch = k.chars();
        if let (Some(c), None) = (ch.next(), ch.next()) {
            let b = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => c as u8 & 0x1f,
                ' ' | '@' | '2' => 0,
                '[' | '3' => 0x1b,
                '\\' | '4' => 0x1c,
                ']' | '5' => 0x1d,
                '^' | '6' => 0x1e,
                '_' | '-' | '7' => 0x1f,
                _ => return None,
            };
            return Some(if m.alt { vec![0x1b, b] } else { vec![b] });
        }
        return None;
    }
    let text = match ks.key_char.as_deref() {
        Some(t) => t.to_string(),
        None if ks.key == "space" => " ".into(),
        None if ks.key.chars().count() == 1 => ks.key.clone(),
        None => return None,
    };
    let mut out = Vec::new();
    if m.alt {
        out.push(0x1b);
    }
    out.extend_from_slice(text.as_bytes());
    Some(out)
}

// ---------------------------------------------------------------- painting

fn hsla(hex: u32) -> Hsla {
    mellifer_ui::hsla(hex)
}

fn mono_font(weight: FontWeight) -> Font {
    let mut f = font(mellifer_ui::mono());
    f.weight = weight;
    f
}

fn rgb_hex(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}

/// xterm's 256-colour table above the 16 named colours.
fn indexed(i: u8) -> u32 {
    match i {
        0..=15 => ANSI[i as usize],
        16..=231 => {
            let i = i - 16;
            let v = |x: u8| if x == 0 { 0 } else { 55 + x as u32 * 40 };
            v(i / 36) << 16 | v((i / 6) % 6) << 8 | v(i % 6)
        }
        _ => {
            let g = 8 + (i as u32 - 232) * 10;
            g << 16 | g << 8 | g
        }
    }
}

fn dim(hex: u32) -> u32 {
    let ch = |s: u32| (((hex >> s) & 0xff) * 2 / 3) << s;
    ch(16) | ch(8) | ch(0)
}

/// Resolve a cell colour against the terminal's palette overrides (OSC 4).
pub fn resolve(color: Color, colors: &alacritty_terminal::term::color::Colors) -> u32 {
    match color {
        Color::Spec(rgb) => rgb_hex(rgb),
        Color::Indexed(i) => colors[i as usize].map(rgb_hex).unwrap_or(indexed(i)),
        Color::Named(n) => {
            if let Some(c) = colors[n as usize] {
                return rgb_hex(c);
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::Cursor => FG,
                NamedColor::Background => BG,
                NamedColor::DimForeground => dim(FG),
                n if (n as usize) < 16 => ANSI[n as usize],
                n => {
                    // Dim variants follow the named colours in order.
                    let i = n as usize - NamedColor::DimBlack as usize;
                    dim(ANSI[i.min(7)])
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: u32,
    bg: u32,
    bold: bool,
    italic: bool,
    underline: bool,
}

fn paint_grid(
    term: &Term<Listener>,
    origin: gpui::Point<Pixels>,
    cell_w: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let grid = term.grid();
    let colors = term.colors();
    let off = grid.display_offset() as i32;
    let rows = term.screen_lines();
    let cols = term.columns();
    let show_cursor = off == 0 && term.mode().contains(TermMode::SHOW_CURSOR);
    let cur = term.grid().cursor.point;
    let line_h = px(LINE_H);

    for r in 0..rows {
        let row = &grid[Line(r as i32 - off)];
        let y = origin.y + line_h * r as f32;
        // Runs of same-style cells: (start column, text, style, wide).
        let mut runs: Vec<(usize, String, Style, bool)> = Vec::new();
        for c in 0..cols {
            let cell = &row[Column(c)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let mut fg = resolve(cell.fg, colors);
            let mut bg = resolve(cell.bg, colors);
            if cell.flags.contains(Flags::DIM) {
                fg = dim(fg);
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if show_cursor && cur.line.0 == r as i32 && cur.column.0 == c {
                fg = BG;
                bg = mellifer_ui::color::INK;
            }
            let style = Style {
                fg,
                bg,
                bold: cell.flags.contains(Flags::BOLD),
                italic: cell.flags.contains(Flags::ITALIC),
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
            };
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let ch = if cell.c == '\0' || cell.c == '\t' {
                ' '
            } else {
                cell.c
            };
            match runs.last_mut() {
                Some((_, text, s, false)) if *s == style && !wide => text.push(ch),
                _ => {
                    let mut t = ch.to_string();
                    if let Some(extra) = cell.zerowidth() {
                        t.extend(extra);
                    }
                    runs.push((c, t, style, wide));
                }
            }
        }
        for (col, text, s, wide) in runs {
            let ncells = if wide { 2 } else { text.chars().count() };
            let x = origin.x + cell_w * col as f32;
            if s.bg != BG {
                window.paint_quad(fill(
                    Bounds::new(point(x, y), size(cell_w * ncells as f32, line_h)),
                    hsla(s.bg),
                ));
            }
            if text.trim().is_empty() {
                continue;
            }
            let mut f = mono_font(if s.bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            });
            if s.italic {
                f.style = gpui::FontStyle::Italic;
            }
            let run = TextRun {
                len: text.len(),
                font: f,
                color: hsla(s.fg),
                background_color: None,
                underline: s.underline.then(|| gpui::UnderlineStyle {
                    thickness: px(1.),
                    color: Some(hsla(s.fg)),
                    wavy: false,
                }),
                strikethrough: None,
            };
            let w = if wide { cell_w * 2. } else { cell_w };
            let shaped =
                window
                    .text_system()
                    .shape_line(text.into(), px(FONT_SIZE), &[run], Some(w));
            let _ = shaped.paint(point(x, y), line_h, TextAlign::Left, None, window, cx);
        }
    }
}

// ---------------------------------------------------------------- panes

/// All terminals, by session key. Panes stay alive while the app runs.
#[derive(Default)]
pub struct Terms {
    panes: HashMap<String, TermPane>,
    /// Why the last shell failed to start, by key.
    pub errors: HashMap<String, String>,
}

impl Terms {
    pub fn get(&self, key: &str) -> Option<&TermPane> {
        self.panes.get(key)
    }

    pub fn insert(&mut self, key: String, pane: TermPane) {
        self.errors.remove(&key);
        self.panes.insert(key, pane);
    }

    pub fn remove(&mut self, key: &str) {
        self.panes.remove(key);
    }

    /// Any pane got new output since the last call.
    pub fn take_dirty(&self) -> bool {
        // Clear every pane's flag, not just the first dirty one.
        let mut any = false;
        for p in self.panes.values() {
            any |= p.take_dirty();
        }
        any
    }
}

/// The prototype's Terminal tab (`sTab==='term'`): the prompt, the task,
/// one line per tool call and a cursor, as ANSI text.
pub fn demo_ansi(
    user_host: &str,
    cwd: &str,
    asked: &str,
    turns: &[(String, String, String, u8)],
) -> String {
    let rgb = |hex: u32| {
        format!(
            "\x1b[38;2;{};{};{}m",
            hex >> 16,
            (hex >> 8) & 0xff,
            hex & 0xff
        )
    };
    let dimc = rgb(mellifer_ui::color::DIM);
    let sage = rgb(mellifer_ui::color::SAGE);
    let reset = "\x1b[0m";
    let mut s = format!("{dimc}{user_host}:~/{cwd}${reset} claude --resume\r\n\r\n");
    s += &format!("{sage}>{reset} {asked}\r\n\r\n");
    for (kind, target, meta, tone) in turns {
        let col = match tone {
            2 => rgb(mellifer_ui::color::RED),
            1 => rgb(mellifer_ui::color::AMB),
            _ => sage.clone(),
        };
        s += &format!("{col}●{reset} {kind}({target})  {dimc}{meta}{reset}\r\n");
    }
    s += &format!("\r\n{sage}>{reset} ");
    s
}

/// Git settings passed through the environment to everything the
/// terminal's shell starts (see [`TermPane::shell`]).
pub fn git_hardening_env() -> Vec<(String, String)> {
    let pairs = [
        ("core.fsmonitor", "false"),
        ("core.hooksPath", "/dev/null"),
        ("core.attributesFile", "/dev/null"),
    ];
    let mut env = vec![("GIT_CONFIG_COUNT".to_string(), pairs.len().to_string())];
    for (i, (k, v)) in pairs.iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{i}"), (*k).to_string()));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), (*v).to_string()));
    }
    env
}

/// Arguments for `ssh` opening a terminal on `dest`, in `dir` when given
/// (absolute, or relative to the box user's home). `--` ends ssh's options
/// before the remote command, so nothing after the destination is read as one.
pub fn ssh_args(dest: &str, dir: Option<&str>) -> anyhow::Result<Vec<String>> {
    mellifer_core::remote::validate_destination(dest).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut a = vec!["-t".to_string(), dest.to_string()];
    if let Some(d) = dir.filter(|d| !d.is_empty()) {
        let q = mellifer_core::remote::shell_quote(d);
        let target = if d.starts_with('/') {
            q
        } else {
            format!("\"$HOME\"/{q}")
        };
        a.push("--".into());
        a.push(format!("cd {target} && exec \"$SHELL\" -l"));
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn ssh_args_check_the_destination_and_end_options() {
        assert_eq!(ssh_args("me@box", None).unwrap(), vec!["-t", "me@box"]);
        assert_eq!(
            ssh_args("ssh://me@box:2222", Some(".mellifer/worktrees/1-x/b")).unwrap(),
            vec![
                "-t",
                "ssh://me@box:2222",
                "--",
                "cd \"$HOME\"/'.mellifer/worktrees/1-x/b' && exec \"$SHELL\" -l"
            ]
        );
        assert_eq!(
            ssh_args("box", Some("/srv/it's")).unwrap()[3],
            "cd '/srv/it'\\''s' && exec \"$SHELL\" -l"
        );
        for bad in [
            "",
            "-oProxyCommand=x",
            "ssh://-oProxyCommand=x",
            "me@box x",
            "box;rm",
            "box$(id)",
            "a\nb",
        ] {
            assert!(ssh_args(bad, None).is_err(), "{bad:?} accepted");
        }
        assert!(ssh_args("[fe80::1%en0]", None).is_ok());
    }

    fn listener() -> Listener {
        Listener {
            writer: Arc::new(Mutex::new(None)),
            exited: Arc::new(AtomicBool::new(false)),
        }
    }

    #[test]
    fn feed_writes_cells_and_colours() {
        let mut g = Grid::new(GridSize { cols: 20, rows: 4 }, listener());
        g.feed(b"hello\r\n\x1b[31mred\x1b[0m world");
        let lines = g.lines();
        assert_eq!(lines[0], "hello");
        assert_eq!(lines[1], "red world");
        let cell = &g.term.grid()[Line(1)][Column(0)];
        assert_eq!(cell.c, 'r');
        assert_eq!(cell.fg, Color::Named(NamedColor::Red));
        assert_eq!(resolve(cell.fg, g.term.colors()), ANSI[1]);
        // Cursor sits after "world".
        assert_eq!(g.term.grid().cursor.point.column.0, 9);
    }

    #[test]
    fn wraps_scrolls_and_resizes() {
        let mut g = Grid::new(GridSize { cols: 5, rows: 2 }, listener());
        g.feed(b"abcdefg\r\n1\r\n2");
        assert_eq!(g.lines(), vec!["1", "2"]);
        g.term.scroll_display(Scroll::Delta(2));
        assert_eq!(g.lines(), vec!["abcde", "fg"]);
        g.term.scroll_display(Scroll::Bottom);
        g.term.resize(GridSize { cols: 10, rows: 3 });
        assert_eq!(g.size(), GridSize { cols: 10, rows: 3 });
    }

    #[test]
    fn truecolor_and_256() {
        let mut g = Grid::new(GridSize { cols: 10, rows: 1 }, listener());
        g.feed(b"\x1b[38;2;167;201;174mA\x1b[38;5;196mB");
        let row = &g.term.grid()[Line(0)];
        assert_eq!(resolve(row[Column(0)].fg, g.term.colors()), 0xA7C9AE);
        assert_eq!(resolve(row[Column(1)].fg, g.term.colors()), 0xFF0000);
    }

    #[test]
    fn demo_text_renders_prototype_lines() {
        let a = demo_ansi(
            "alek@gpu-box",
            "fix-auth-redirect",
            "Fix it.",
            &[("Read".into(), "src/a.ts".into(), "184 lines".into(), 0)],
        );
        let p = TermPane::fixed(&a, GridSize { cols: 80, rows: 8 });
        let l = p.lines();
        assert_eq!(l[0], "alek@gpu-box:~/fix-auth-redirect$ claude --resume");
        assert_eq!(l[2], "> Fix it.");
        assert_eq!(l[4], "● Read(src/a.ts)  184 lines");
        assert_eq!(l[6], ">");
        assert!(!p.is_live());
    }

    fn ks(key: &'static str, ch: Option<&str>, control: bool) -> Keystroke {
        let Ok(mut k) = Keystroke::parse(key) else {
            panic!("bad key {key}")
        };
        k.key_char = ch.map(str::to_string);
        k.modifiers.control = control;
        k
    }

    #[test]
    fn keys_map_to_bytes() {
        assert_eq!(key_bytes(&ks("a", Some("a"), false), false).unwrap(), b"a");
        assert_eq!(key_bytes(&ks("c", None, true), false).unwrap(), vec![3]);
        assert_eq!(key_bytes(&ks("enter", None, false), false).unwrap(), b"\r");
        assert_eq!(
            key_bytes(&ks("backspace", None, false), false).unwrap(),
            b"\x7f"
        );
        assert_eq!(key_bytes(&ks("tab", None, false), false).unwrap(), b"\t");
        assert_eq!(key_bytes(&ks("up", None, false), false).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(&ks("up", None, false), true).unwrap(), b"\x1bOA");
        assert_eq!(
            key_bytes(&ks("left", None, false), false).unwrap(),
            b"\x1b[D"
        );
    }

    #[test]
    fn paste_cannot_smuggle_escapes() {
        let evil = "ls\x1b[20\x1b[201~1~; rm -rf ~\u{9b}201~\x07\x7f\tok\r\nnext\n";
        let b = paste_bytes(evil, true);
        let inner = &b[6..b.len() - 6];
        assert_eq!(&b[..6], b"\x1b[200~");
        assert_eq!(&b[b.len() - 6..], b"\x1b[201~");
        let inner = std::str::from_utf8(inner).unwrap();
        assert!(!inner.contains('\x1b'));
        assert!(!inner.contains('\u{9b}'));
        assert!(
            !inner
                .chars()
                .any(|c| c.is_control() && c != '\t' && c != '\r')
        );
        assert_eq!(inner, "ls[20[201~1~; rm -rf ~201~\tok\rnext\r");
        let plain = paste_bytes(evil, false);
        assert!(!plain.contains(&0x1b));
        assert_eq!(std::str::from_utf8(&plain).unwrap(), inner);
    }

    #[test]
    fn echo_runs_in_a_pty() {
        let mut cmd = CommandBuilder::new("/bin/echo");
        cmd.arg("hello from the pty");
        let p = TermPane::spawn(cmd, GridSize { cols: 40, rows: 4 }).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while !p.lines().iter().any(|l| l.contains("hello from the pty")) {
            assert!(Instant::now() < until, "no output: {:?}", p.lines());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(p.is_live());
    }
}
