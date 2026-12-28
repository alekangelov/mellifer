//! The session view's Terminal tab: a real terminal. `alacritty_terminal`
//! keeps the grid and parses the output, `portable-pty` runs the user's own
//! login shell in the run's worktree. Demo mode feeds the prototype's static
//! lines into the same grid, so both draw with the same painter.
//!
//! One pane per session key, kept until the app quits. Dropping a pane sends
//! the shell SIGHUP (portable-pty's `kill`) and closes the PTY.
//!
//! A shell on a box is different: it runs under a holder there and is reached
//! through `melliferd box-link`, which connects again by itself. Dropping its
//! pane leaves it running; [`Terms::close`] ends it. Its id is kept with the
//! tabs, so the next start of the app goes on with the same shell.
//!
//! On Windows the shell is PowerShell in a ConPTY. Its pipe stays open after
//! the shell ends, so [`TermPane::exited`] asks the process as well.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::prefs;
use crate::schemes::{self, Scheme};
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as Cell, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::Match;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, CursorStyle, NamedColor, Processor, Rgb};
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Font, FontFeatures, FontWeight, Hsla, IntoElement,
    Keystroke, PathBuilder, Pixels, ScrollDelta, Styled, TextAlign, TextRun, Window, canvas, fill,
    font, outline, point, size,
};
use mellifer_keep::{frame, link};
use mellifer_ui::px;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// `.term`: 13px mono on 18px lines unless the user says otherwise, padding
/// 12/16. This is what [`CellSize::new`] starts from; nothing else may use it.
fn sizes() -> (f32, f32) {
    let font = prefs::TERM_SIZE.num() as f32;
    (font, (font * prefs::TERM_LINE.num() as f32 / 100.).round())
}

/// Counts the changes of the settings, so each terminal takes them over when
/// it is drawn next.
static SETTINGS: AtomicU64 = AtomicU64::new(1);

pub fn settings_changed() {
    SETTINGS.fetch_add(1, Ordering::SeqCst);
}

fn config() -> Config {
    let shape = match prefs::TERM_CURSOR.text().as_str() {
        "bar" => CursorShape::Beam,
        "underline" => CursorShape::Underline,
        _ => CursorShape::Block,
    };
    Config {
        scrolling_history: prefs::TERM_SCROLLBACK.text().parse().unwrap_or(10_000),
        default_cursor_style: CursorStyle {
            shape,
            blinking: false,
        },
        ..Config::default()
    }
}

pub const PAD_X: f32 = 16.;
pub const PAD_Y: f32 = 12.;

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

/// One cell as it is drawn, in window pixels: whole device pixels after the
/// app's zoom and the display's scale. Painting, resizing, the mouse and the
/// wheel all use this one size, or a selection drifts from the text.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CellSize {
    w: f32,
    h: f32,
    /// The font size whose characters are exactly `w` wide. GPUI leaves
    /// glyphs up to a pixel off the cell width it is given, so at the plain
    /// size the letters would be spaced unevenly.
    font: f32,
}

impl CellSize {
    /// `advance` is a character's width for a font size of 1.
    fn new(advance: f32, zoom: f32, scale: f32) -> CellSize {
        let whole = |v: f32| (v * zoom * scale).round().max(1.) / scale;
        let (font, line) = sizes();
        let w = whole(font * advance);
        CellSize {
            w,
            h: whole(line),
            font: w / advance,
        }
    }

    /// The size for this window's display and the current zoom.
    fn measure(window: &Window) -> CellSize {
        let text = window.text_system();
        let id = text.resolve_font(&mono_font(FontWeight::NORMAL));
        // Measured large, so it isn't rounded.
        let advance = text
            .advance(id, gpui::px(1000.), 'm')
            .map(|s| f32::from(s.width) / 1000.)
            .ok()
            .filter(|a| *a > 0.)
            .unwrap_or(MONO_ADVANCE);
        CellSize::new(advance, mellifer_ui::zoom(), window.scale_factor())
    }

    /// The grid that fits in `w` by `h` window pixels.
    fn fit(&self, w: f32, h: f32) -> GridSize {
        // A little extra, so that an exact fit doesn't lose a cell to rounding.
        let n = |len: f32, cell: f32| (len / cell + 0.001).floor() as usize;
        GridSize {
            cols: n(w, self.w).max(2),
            rows: n(h, self.h).max(1),
        }
    }

    /// The top left of a cell, from the grid's.
    fn at(&self, col: usize, row: usize) -> gpui::Point<Pixels> {
        point(gpui::px(self.w * col as f32), gpui::px(self.h * row as f32))
    }

    /// The cell at `d` from the grid's top left, and which half of it.
    fn hit(&self, d: gpui::Point<Pixels>, size: GridSize, display_offset: usize) -> (Cell, Side) {
        grid_cell(
            f32::from(d.x) / self.w,
            f32::from(d.y) / self.h,
            size,
            display_offset,
        )
    }

    /// A wheel movement in lines.
    fn wheel_lines(&self, delta: ScrollDelta) -> f32 {
        match delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => f32::from(p.y) / self.h,
        }
    }
}

/// JetBrains Mono's character width, for before the font is measured.
const MONO_ADVANCE: f32 = 0.6;

/// Where the grid was painted last: its top left in the window, and its cells.
#[derive(Clone, Copy)]
struct Geom {
    origin: gpui::Point<Pixels>,
    cell: CellSize,
}

type Writer = Arc<Mutex<Option<Box<dyn Write + Send>>>>;

/// Answers the terminal's requests (cursor position reports and the like)
/// back into the PTY.
#[derive(Clone)]
pub struct Listener {
    writer: Writer,
    exited: Arc<AtomicBool>,
    /// What is read is a replay: its questions were answered long ago, and an
    /// answer now would be typed into the shell.
    replay: Arc<AtomicBool>,
}

impl Listener {
    fn answer(&self, s: &str) {
        if self.replay.load(Ordering::SeqCst) {
            return;
        }
        if let Some(w) = self.writer.lock().unwrap().as_mut() {
            let _ = w.write_all(s.as_bytes());
            let _ = w.flush();
        }
    }

    /// For a grid without a program.
    #[cfg(test)]
    pub fn silent() -> Listener {
        Listener {
            writer: Arc::default(),
            exited: Arc::default(),
            replay: Arc::default(),
        }
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(s) => self.answer(&s),
            // Programs ask for the background to tell dark from light.
            Event::ColorRequest(ix, reply) => {
                let hex = own_color(ix);
                let part = |s: u32| (hex >> s) as u8;
                self.answer(&reply(Rgb {
                    r: part(16),
                    g: part(8),
                    b: part(0),
                }));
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
    /// Grows with everything printed.
    pub fed: u64,
    pub marks: Marks,
}

/// What is lit in a grid: the places a search found, and the link under the
/// mouse. Lines are counted from the bottom, so they move with the history.
#[derive(Default)]
pub struct Marks {
    /// From the top.
    pub hits: Vec<Match>,
    /// The one the user is at.
    pub at: usize,
    /// How long the history was when they were found.
    history: usize,
    /// While nothing more was printed since `link_fed`.
    pub link: Option<Match>,
    link_fed: u64,
}

impl Marks {
    pub fn set_hits<T>(&mut self, hits: Vec<Match>, at: usize, term: &Term<T>) {
        self.at = at.min(hits.len().saturating_sub(1));
        self.hits = hits;
        self.history = term.history_size();
    }

    pub fn clear_hits(&mut self) {
        self.hits = Vec::new();
        self.at = 0;
    }

    pub fn set_link(&mut self, link: Option<Match>, fed: u64) {
        self.link = link;
        self.link_fed = fed;
    }

    fn moved<T>(&self, term: &Term<T>) -> i32 {
        term.history_size() as i32 - self.history as i32
    }

    /// Where the hit the user is at starts now.
    pub fn current<T>(&self, term: &Term<T>) -> Option<Cell> {
        let mut at = *self.hits.get(self.at)?.start();
        at.line -= self.moved(term);
        Some(at)
    }

    /// The hits on `line`: first and last column, and if the user is at it.
    pub fn on_row<T>(&self, line: Line, term: &Term<T>) -> Vec<(usize, usize, bool)> {
        if self.hits.is_empty() {
            return Vec::new();
        }
        let line = line + self.moved(term);
        let first = self.hits.partition_point(|h| h.end().line < line);
        let on = self.hits[first..].iter().enumerate();
        on.take_while(|(_, h)| h.start().line <= line)
            .map(|(i, h)| {
                let from = if h.start().line == line {
                    h.start().column.0
                } else {
                    0
                };
                let to = if h.end().line == line {
                    h.end().column.0
                } else {
                    usize::MAX
                };
                (from, to, first + i == self.at)
            })
            .collect()
    }
}

impl Grid {
    pub fn new(size: GridSize, listener: Listener) -> Grid {
        Grid {
            term: Term::new(config(), &size, listener),
            processor: Processor::new(),
            fed: 0,
            marks: Marks::default(),
        }
    }

    /// Scroll to the hit the user is at.
    pub fn show_hit(&mut self) {
        if let Some(mut at) = self.marks.current(&self.term) {
            at.line = at.line.max(self.term.topmost_line());
            self.term.scroll_to_point(at);
        }
    }

    /// Parse bytes from the program into the grid.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.processor.advance(&mut self.term, bytes);
        self.fed += 1;
    }

    pub fn size(&self) -> GridSize {
        GridSize {
            cols: self.term.columns(),
            rows: self.term.screen_lines(),
        }
    }

    /// The visible rows as plain text (trailing blanks trimmed).
    #[cfg(any(test, feature = "bench"))]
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

/// Rings when a terminal has something new to show.
pub static NEWS: std::sync::LazyLock<crate::live::Bell> =
    std::sync::LazyLock::new(Default::default);

/// State shared by the UI thread and the PTY reader thread.
struct Shared {
    grid: Mutex<Grid>,
    writer: Writer,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    dirty: AtomicBool,
    exited: Arc<AtomicBool>,
    replay: Arc<AtomicBool>,
    /// A shell on a box, instead of `master`.
    link: Option<Link>,
    /// Fractional wheel lines not yet scrolled.
    wheel: Mutex<f32>,
    geom: Mutex<Geom>,
    /// The [`SETTINGS`] it has.
    settings: AtomicU64,
}

impl Shared {
    /// Draw this terminal again.
    fn news(&self) {
        self.dirty.store(true, Ordering::SeqCst);
        // Tests run side by side, and this would wake the window of another.
        if !cfg!(test) {
            NEWS.ring();
        }
    }
}

impl Shared {
    /// Resize the grid and tell the program, if the size changed.
    fn resize(&self, size: GridSize) {
        let mut g = self.grid.lock().unwrap();
        if g.size() == size {
            return;
        }
        g.term.resize(size);
        // Lines wrap at other places now.
        g.fed += 1;
        // The program's answer needs the grid, so let go of it first.
        drop(g);
        if let Some(m) = self.master.lock().unwrap().as_ref() {
            let _ = m.resize(pty_size(size));
        }
        if let Some(l) = &self.link {
            l.stdin.size(size);
        }
    }

    /// Runs beside a shell that was there before, from its first output on.
    /// Once the replay is over the terminal answers questions again, and a
    /// full-screen program draws itself anew because its size changes.
    fn after_replay(&self, link: &Link) {
        let until = Instant::now() + REPLAY_MAX;
        loop {
            std::thread::sleep(Duration::from_millis(50));
            if self.exited.load(Ordering::SeqCst) {
                return;
            }
            let heard = link.now.lock().unwrap().heard;
            let quiet = heard.is_none_or(|t| t.elapsed() > REPLAY_QUIET);
            if quiet || Instant::now() > until {
                break;
            }
        }
        self.replay.store(false, Ordering::SeqCst);
        let size = || self.grid.lock().unwrap().size();
        let mut less = size();
        less.cols = less.cols.saturating_sub(1).max(1);
        link.stdin.size(less);
        // Long enough for the program to see both.
        std::thread::sleep(Duration::from_millis(120));
        link.stdin.size(size());
    }
}

/// A replay is over when nothing came for this long, or after [`REPLAY_MAX`].
const REPLAY_QUIET: Duration = Duration::from_millis(250);
const REPLAY_MAX: Duration = Duration::from_secs(4);
/// A connection that is back sooner was never gone, as far as anyone sees.
const LOST_AFTER: Duration = Duration::from_millis(700);
/// How long a closed terminal waits for its box, to end the shell there.
const HANG_MAX: Duration = Duration::from_secs(600);

/// The link's stdin: what is written goes to the shell, in [`frame`]s.
#[derive(Clone)]
struct LinkIn(Writer);

impl LinkIn {
    fn send(&self, kind: u8, data: &[u8]) {
        if let Some(w) = self.0.lock().unwrap().as_mut() {
            let _ = frame::write(w, kind, data).and_then(|()| w.flush());
        }
    }

    fn size(&self, s: GridSize) {
        let s = pty_size(s);
        let b = [s.cols.to_le_bytes(), s.rows.to_le_bytes()].concat();
        self.send(frame::SIZE, &b);
    }
}

impl Write for LinkIn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for part in buf.chunks(64 << 10) {
            self.send(frame::INPUT, part);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The `melliferd box-link` of a shell on a box.
struct Link {
    stdin: LinkIn,
    /// The shell may have been there before this pane.
    resumed: bool,
    now: Mutex<LinkNow>,
}

#[derive(Default)]
struct LinkNow {
    /// Since when the connection is gone.
    lost: Option<Instant>,
    /// The user is told about it.
    told: bool,
    /// The last output.
    heard: Option<Instant>,
    /// What the link said went wrong.
    said: String,
    end: Option<End>,
}

/// How a shell on a box ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Exited,
    /// The box was restarted, or lost it another way.
    Restarted,
    /// It never got through. Why, for the user.
    Failed(String),
    /// Mellifer's helper doesn't run on that box: only plain ssh works.
    Plain,
}

impl LinkNow {
    fn end_of(&self, code: i32, resumed: bool) -> End {
        let spoke = self.heard.is_some();
        // Without a reason, 98 is the shell's own exit code.
        let gone = self.lost.is_some() || !self.said.is_empty();
        match code {
            link::EXIT_PLAIN if !spoke => End::Plain,
            link::EXIT_GONE if gone && (spoke || resumed) => End::Restarted,
            _ if spoke || code == 0 => End::Exited,
            _ if self.said.is_empty() => {
                End::Failed(format!("The connection to the box ended (code {code})."))
            }
            _ => End::Failed(self.said.clone()),
        }
    }
}

/// One terminal: a live shell, or the demo's static lines.
pub struct TermPane {
    shared: Arc<Shared>,
    /// `None` for the demo's static lines.
    child: Option<Mutex<Box<dyn Child + Send + Sync>>>,
    pub focus: Option<gpui::FocusHandle>,
}

impl TermPane {
    fn with(size: GridSize, link: Option<Link>) -> TermPane {
        let writer: Writer = Arc::new(Mutex::new(None));
        let exited = Arc::new(AtomicBool::new(false));
        let resumed = link.as_ref().is_some_and(|l| l.resumed);
        let replay = Arc::new(AtomicBool::new(resumed));
        let listener = Listener {
            writer: writer.clone(),
            exited: exited.clone(),
            replay: replay.clone(),
        };
        TermPane {
            shared: Arc::new(Shared {
                grid: Mutex::new(Grid::new(size, listener)),
                writer,
                master: Mutex::new(None),
                dirty: AtomicBool::new(true),
                exited,
                replay,
                link,
                wheel: Mutex::new(0.),
                geom: Mutex::new(Geom {
                    origin: gpui::Point::default(),
                    cell: CellSize::new(MONO_ADVANCE, mellifer_ui::zoom(), 1.),
                }),
                settings: AtomicU64::new(SETTINGS.load(Ordering::SeqCst)),
            }),
            child: None,
            focus: None,
        }
    }

    /// A pane that only shows `ansi` (no process).
    pub fn fixed(ansi: &str, size: GridSize) -> TermPane {
        let p = TermPane::with(size, None);
        p.shared.grid.lock().unwrap().feed(ansi.as_bytes());
        p
    }

    /// The user's login shell (`$SHELL`, else their passwd entry; PowerShell
    /// on Windows) in `cwd`, which is `repo` or one of its agent worktrees.
    ///
    /// An agent wrote the worktree, and the user's prompt or editor may run
    /// git in it. So the worktree's git pointers are checked first (a
    /// tampered `.git` or `commondir` could load a config the agent wrote),
    /// and git started from this shell gets fsmonitor, hooks and the global
    /// attributes file switched off through `GIT_CONFIG_*`, which outrank
    /// every config file.
    ///
    /// Without `repo` it is the user's own folder: their shell as it is. A
    /// chat's own copy has a `port`.
    pub fn shell(
        cwd: &Path,
        repo: Option<&Path>,
        port: Option<u16>,
        size: GridSize,
    ) -> anyhow::Result<TermPane> {
        // portable-pty would quietly start in the home folder instead.
        if !cwd.is_dir() {
            anyhow::bail!("The folder {} is not there any more.", cwd.display());
        }
        if let Some(repo) = repo {
            mellifer_worktree::check_linked(repo, cwd)?;
        }
        let mut env = match repo {
            Some(_) => git_hardening_env(),
            None => Vec::new(),
        };
        env.extend(port.map(|p| ("PORT".into(), p.to_string())));
        if let Some(cmd) = crate::shells::command(&prefs::TERM_SHELL.text(), cwd, &env)? {
            return Self::spawn(cmd, size);
        }
        let mut cmd = default_shell();
        cmd.cwd(cwd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        Self::spawn(cmd, size)
    }

    /// `run`, a program and its arguments, in `cwd`. No shell comes between.
    pub fn run(
        cwd: &Path,
        port: Option<u16>,
        run: &[String],
        size: GridSize,
    ) -> anyhow::Result<TermPane> {
        if !cwd.is_dir() {
            anyhow::bail!("The folder {} is not there any more.", cwd.display());
        }
        let [bin, args @ ..] = run else {
            anyhow::bail!("There is nothing to run.");
        };
        let p = mellifer_sys::program::program(Path::new(bin))?;
        // Windows would look in the folder first, where an agent can write.
        if cfg!(windows) && !p.bin.is_absolute() {
            anyhow::bail!("{bin} is not installed on this computer.");
        }
        let mut cmd = CommandBuilder::new(p.bin);
        cmd.args(p.first);
        cmd.args(args);
        cmd.cwd(cwd);
        if let Some(p) = port {
            cmd.env("PORT", p.to_string());
        }
        Self::spawn(cmd, size)
    }

    /// A plain connection, for a box [`TermPane::linked`] doesn't work on: a
    /// shell there over the user's own `ssh` (their config, agent and
    /// known_hosts): `ssh -t <dest>`, or with `dir`,
    /// `ssh -t <dest> -- cd <dir> && exec $SHELL -l`. The destination is
    /// checked the way the daemon checks it before it reaches argv.
    /// `run` is what to start there first.
    pub fn ssh(
        dest: &str,
        dir: Option<&str>,
        port: Option<u16>,
        run: &[String],
        size: GridSize,
    ) -> anyhow::Result<TermPane> {
        let args = ssh_args(dest, dir, port, run)?;
        let mut cmd = CommandBuilder::new(ssh_bin());
        cmd.args(args);
        if let Some(home) = mellifer_sys::user_home() {
            cmd.cwd(home);
        }
        Self::spawn(cmd, size)
    }

    /// A shell on a box through `cmd`, a `melliferd box-link term …`.
    /// `resumed`: the shell may be running already.
    fn linked(mut cmd: Command, size: GridSize, resumed: bool) -> anyhow::Result<TermPane> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = mellifer_sys::quiet(&mut cmd).spawn()?;
        let (Some(to), Some(out), Some(err)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            anyhow::bail!("no pipes");
        };
        let wait = move || child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
        Self::attach(Box::new(to), out, err, wait, size, resumed)
    }

    /// The pane around a link's three pipes. `wait` gives its exit code.
    fn attach(
        to: Box<dyn Write + Send>,
        mut out: impl Read + Send + 'static,
        err: impl Read + Send + 'static,
        wait: impl FnOnce() -> i32 + Send + 'static,
        size: GridSize,
        resumed: bool,
    ) -> anyhow::Result<TermPane> {
        let stdin = LinkIn(Arc::new(Mutex::new(Some(to))));
        let link = Link {
            stdin: stdin.clone(),
            resumed,
            now: Mutex::default(),
        };
        let pane = TermPane::with(size, Some(link));
        *pane.shared.writer.lock().unwrap() = Some(Box::new(stdin));

        let thread = |name: &str| std::thread::Builder::new().name(name.into());
        let shared = pane.shared.clone();
        let notes = thread("mellifer-link-notes").spawn(move || {
            let Some(l) = &shared.link else { return };
            let mut err = BufReader::new(err);
            let mut line = Vec::new();
            while matches!(err.read_until(b'\n', &mut line), Ok(1..)) {
                let t = String::from_utf8_lossy(&line);
                let mut now = l.now.lock().unwrap();
                match t.trim() {
                    link::LOST => now.lost = Some(Instant::now()),
                    link::BACK => now.lost = None,
                    "" => {}
                    // From ssh or the box. The last line says why.
                    t => now.said = mellifer_core::remote::printable(t, 400),
                }
                line.clear();
            }
        })?;
        let shared = pane.shared.clone();
        thread("mellifer-link").spawn(move || {
            let Some(l) = &shared.link else { return };
            let mut buf = [0u8; 16 * 1024];
            while let Ok(n @ 1..) = out.read(&mut buf) {
                shared.grid.lock().unwrap().feed(&buf[..n]);
                shared.news();
                let before = l.now.lock().unwrap().heard.replace(Instant::now());
                if before.is_none() && resumed {
                    let shared = shared.clone();
                    std::thread::spawn(move || {
                        if let Some(l) = &shared.link {
                            shared.after_replay(l);
                        }
                    });
                }
            }
            let code = wait();
            let _ = notes.join();
            let mut now = l.now.lock().unwrap();
            now.end = Some(now.end_of(code, resumed));
            drop(now);
            shared.exited.store(true, Ordering::SeqCst);
            shared.news();
        })?;
        Ok(pane)
    }

    /// How a shell on a box ended. `None` while it runs, and for others.
    pub fn end(&self) -> Option<End> {
        self.shared.link.as_ref()?.now.lock().unwrap().end.clone()
    }

    /// A shell on a box, which goes on without us.
    pub fn is_held(&self) -> bool {
        self.shared.link.is_some()
    }

    fn resumed(&self) -> bool {
        self.shared.link.as_ref().is_some_and(|l| l.resumed)
    }

    /// The connection to the box is gone, for long enough to say so.
    pub fn reconnecting(&self) -> bool {
        let link = self.shared.link.as_ref();
        link.is_some_and(|l| l.now.lock().unwrap().told)
    }

    /// Close it for good. A shell on a box ends once the box can be reached.
    fn hang_up(self) {
        let Some(l) = &self.shared.link else { return };
        l.stdin.send(frame::HANG, &[]);
        // The link goes when its stdin does, so that stays open until then.
        let open = l.stdin.0.lock().unwrap().take();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let until = Instant::now() + HANG_MAX;
            while !shared.exited.load(Ordering::SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(200));
            }
            drop(open);
        });
    }

    /// Run `cmd` in a new PTY of `size`.
    pub fn spawn(mut cmd: CommandBuilder, size: GridSize) -> anyhow::Result<TermPane> {
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        // The shell inherits "ignore Ctrl-C" if whatever started us had it.
        #[cfg(windows)]
        mellifer_sys::allow_ctrl_c();
        let pair = native_pty_system().openpty(pty_size(size))?;
        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;

        let mut pane = TermPane::with(size, None);
        *pane.shared.writer.lock().unwrap() = Some(writer);
        *pane.shared.master.lock().unwrap() = Some(pair.master);
        pane.child = Some(Mutex::new(child));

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
                            shared.news();
                        }
                    }
                }
                shared.exited.store(true, Ordering::SeqCst);
                shared.news();
            })?;
        Ok(pane)
    }

    /// The program has exited (or the PTY closed).
    pub fn exited(&self) -> bool {
        if self.shared.exited.load(Ordering::SeqCst) {
            return true;
        }
        let done = self
            .child
            .as_ref()
            .is_some_and(|c| matches!(c.lock().unwrap().try_wait(), Ok(Some(_))));
        if done {
            self.shared.exited.store(true, Ordering::SeqCst);
            self.shared.dirty.store(true, Ordering::SeqCst);
        }
        done
    }

    /// The shell's process id while it runs.
    pub fn pid(&self) -> Option<u32> {
        if self.exited() {
            return None;
        }
        self.child.as_ref()?.lock().unwrap().process_id()
    }

    pub fn is_live(&self) -> bool {
        self.child.is_some() || self.is_held()
    }

    /// True once after new output arrived, the program ended, or the
    /// connection was lost or is back.
    pub fn take_dirty(&self) -> bool {
        self.exited();
        if let Some(l) = &self.shared.link {
            let mut now = l.now.lock().unwrap();
            let gone = now.lost.is_some_and(|t| t.elapsed() >= LOST_AFTER);
            let tell = gone && now.end.is_none();
            if std::mem::replace(&mut now.told, tell) != tell {
                self.shared.dirty.store(true, Ordering::SeqCst);
            }
        }
        self.shared.dirty.swap(false, Ordering::SeqCst)
    }

    #[cfg(any(test, feature = "bench"))]
    pub fn lines(&self) -> Vec<String> {
        self.shared.grid.lock().unwrap().lines()
    }

    /// The text left of the cursor on its line: a shell's prompt, or a question.
    pub fn before_cursor(&self) -> String {
        let g = self.shared.grid.lock().unwrap();
        let grid = g.term.grid();
        let at = grid.cursor.point;
        (0..at.column.0)
            .map(|c| grid[at.line][Column(c)].c)
            .collect()
    }

    /// Send bytes to the program and jump back to the live screen.
    pub fn write(&self, bytes: &[u8]) {
        if let Some(w) = self.shared.writer.lock().unwrap().as_mut() {
            let _ = w.write_all(bytes);
            let _ = w.flush();
        }
        let mut g = self.shared.grid.lock().unwrap();
        g.term.selection = None;
        g.term.scroll_display(Scroll::Bottom);
    }

    /// Look at the grid, or change what is shown of it.
    pub fn grid<R>(&self, f: impl FnOnce(&mut Grid) -> R) -> R {
        f(&mut self.shared.grid.lock().unwrap())
    }

    /// The cell at a window position; `None` beside the grid.
    pub fn cell(&self, pos: gpui::Point<Pixels>, term: &Term<Listener>) -> Option<Cell> {
        let geom = *self.shared.geom.lock().unwrap();
        let d = pos - geom.origin;
        let end = geom.cell.at(term.columns(), term.screen_lines());
        let zero = gpui::px(0.);
        let inside = d.x >= zero && d.y >= zero && d.x < end.x && d.y < end.y;
        inside.then(|| self.cell_at(pos, term).0)
    }

    /// The cell under a window position, as last painted.
    fn cell_at(&self, pos: gpui::Point<Pixels>, term: &Term<Listener>) -> (Cell, Side) {
        let geom = *self.shared.geom.lock().unwrap();
        geom.cell.hit(
            pos - geom.origin,
            GridSize {
                cols: term.columns(),
                rows: term.screen_lines(),
            },
            term.grid().display_offset(),
        )
    }

    /// Mouse down: start selecting text (two clicks take words, three lines).
    pub fn select_start(&self, pos: gpui::Point<Pixels>, clicks: usize) {
        let ty = match clicks {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let mut g = self.shared.grid.lock().unwrap();
        let (cell, side) = self.cell_at(pos, &g.term);
        g.term.selection = Some(Selection::new(ty, cell, side));
    }

    /// Mouse moved with the button down.
    pub fn select_to(&self, pos: gpui::Point<Pixels>) {
        let mut g = self.shared.grid.lock().unwrap();
        let (cell, side) = self.cell_at(pos, &g.term);
        if let Some(s) = g.term.selection.as_mut() {
            s.update(cell, side);
        }
    }

    pub fn selected(&self) -> Option<String> {
        let g = self.shared.grid.lock().unwrap();
        g.term.selection_to_string().filter(|t| !t.is_empty())
    }

    /// Take the selected text, which clears the selection.
    fn take_selection(&self) -> Option<String> {
        let t = self.selected()?;
        self.shared.grid.lock().unwrap().term.selection = None;
        Some(t)
    }

    pub fn has_selection(&self) -> bool {
        self.selected().is_some()
    }

    /// Copy the selected text. False when nothing is selected.
    pub fn copy(&self, cx: &mut App) -> bool {
        let Some(t) = self.take_selection() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(t));
        true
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
    /// app. The app's own, copying and pasting too, went before (keys.rs).
    pub fn key(&self, ks: &Keystroke) -> bool {
        let m = &ks.modifiers;
        // Meant to copy, with nothing selected. It must not interrupt.
        if m.control && m.shift && ks.key == "c" {
            return true;
        }
        if m.platform {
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
        let lines = self.shared.geom.lock().unwrap().cell.wheel_lines(delta);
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
        let live = self.is_live();
        let focus = self.focus.clone();
        canvas(
            move |bounds, window, _| {
                let cell = CellSize::measure(window);
                // Live shells follow the panel; the demo keeps its own size
                // so its lines are not rewrapped.
                if live {
                    shared.resize(cell.fit(
                        f32::from(bounds.size.width - px(PAD_X * 2.)),
                        f32::from(bounds.size.height - px(PAD_Y * 2.)),
                    ));
                }
                let geom = Geom {
                    origin: window.pixel_snap_point(bounds.origin + point(px(PAD_X), px(PAD_Y))),
                    cell,
                };
                *shared.geom.lock().unwrap() = geom;
                geom
            },
            move |bounds, geom, window, cx| {
                let scheme = schemes::now();
                window.paint_quad(fill(bounds, hsla(scheme.bg)));
                let focused = focus
                    .as_ref()
                    .is_none_or(|h| h.is_focused(window) && window.is_window_active());
                let mut g = shared2.grid.lock().unwrap();
                let now = SETTINGS.load(Ordering::SeqCst);
                if shared2.settings.swap(now, Ordering::SeqCst) != now {
                    g.term.set_options(config());
                }
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint_grid(&g, focused, &scheme, geom, window, cx)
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
        if let Some(c) = self.child.take() {
            let mut c = c.into_inner().unwrap_or_else(|p| p.into_inner());
            if !matches!(c.try_wait(), Ok(Some(_))) {
                let _ = c.kill();
            }
        }
        self.shared.writer.lock().unwrap().take();
        // Ends the link. The shell on the box goes on.
        if let Some(l) = &self.shared.link {
            l.stdin.0.lock().unwrap().take();
        }
        let master = self.shared.master.lock().unwrap().take();
        // Older Windows waits here until every program in it has gone, so
        // don't make the window wait too.
        if cfg!(windows) && master.is_some() {
            std::thread::spawn(move || drop(master));
        }
    }
}

fn ssh_bin() -> std::ffi::OsString {
    std::env::var_os("MELLIFER_SSH").unwrap_or_else(|| mellifer_sys::ssh_bin().into())
}

/// The shell to start: the user's login shell.
#[cfg(not(windows))]
fn default_shell() -> CommandBuilder {
    CommandBuilder::new_default_prog()
}

/// The shell to start: PowerShell 7 if it is installed, else the PowerShell
/// that comes with Windows.
#[cfg(windows)]
fn default_shell() -> CommandBuilder {
    let env = |k: &str| std::env::var_os(k);
    match find_powershell(env("PATH"), env("ProgramFiles"), env("SystemRoot")) {
        Some(p) => {
            let mut cmd = CommandBuilder::new(p);
            cmd.arg("-NoLogo");
            cmd
        }
        None => CommandBuilder::new_default_prog(),
    }
}

/// Always a full path: a bare name could be looked up in the worktree, which
/// an agent writes.
#[cfg(windows)]
fn find_powershell(
    path: Option<std::ffi::OsString>,
    program_files: Option<std::ffi::OsString>,
    system_root: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    let on_path = path
        .iter()
        .flat_map(std::env::split_paths)
        .map(|d| d.join("pwsh.exe"))
        .collect::<Vec<_>>();
    let installed = program_files.map(|d| Path::new(&d).join(r"PowerShell\7\pwsh.exe"));
    let system =
        system_root.map(|d| Path::new(&d).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    on_path
        .into_iter()
        .chain(installed)
        .chain(system)
        // Not `exists()`: the Store's pwsh.exe is a link that can't be opened.
        .find(|p| p.is_absolute() && std::fs::symlink_metadata(p).is_ok())
}

/// The cell at `x` columns and `y` rows from the grid's top left, clamped to
/// it, and which half of the cell that is.
fn grid_cell(x: f32, y: f32, size: GridSize, display_offset: usize) -> (Cell, Side) {
    let row = (y.max(0.) as usize).min(size.rows.saturating_sub(1));
    let col = (x.max(0.) as usize).min(size.cols.saturating_sub(1));
    let side = if x - (col as f32) < 0.5 {
        Side::Left
    } else {
        Side::Right
    };
    (
        Cell::new(Line(row as i32 - display_offset as i32), Column(col)),
        side,
    )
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
    // AltGr arrives as Ctrl+Alt on Windows, with the character it types (@, €).
    if cfg!(windows)
        && m.control
        && m.alt
        && let Some(t) = &ks.key_char
    {
        return Some(t.as_bytes().to_vec());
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

/// The terminal's own colours, not the app's.
fn hsla(hex: u32) -> Hsla {
    mellifer_ui::raw(hex).into()
}

fn mono_font(weight: FontWeight) -> Font {
    let mut f = font(mellifer_ui::term_font());
    f.fallbacks = mellifer_ui::terminal_icon_font()
        .map(|n| gpui::FontFallbacks::from_fonts(vec![n.to_string()]));
    f.features = FontFeatures::disable_ligatures();
    f.weight = weight;
    f
}

fn rgb_hex(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}

/// xterm's 256-colour table above the 16 named colours.
fn indexed(i: u8, s: &Scheme) -> u32 {
    match i {
        0..=15 => s.ansi[i as usize],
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

fn dim(hex: u32, s: &Scheme) -> u32 {
    mellifer_ui::theme::mix(hex, s.bg, 1. / 3.)
}

/// Resolve a cell colour against the terminal's palette overrides (OSC 4).
pub fn resolve(color: Color, colors: &alacritty_terminal::term::color::Colors, s: &Scheme) -> u32 {
    match color {
        Color::Spec(rgb) => rgb_hex(rgb),
        Color::Indexed(i) => colors[i as usize]
            .map(rgb_hex)
            .unwrap_or_else(|| indexed(i, s)),
        Color::Named(n) => {
            if let Some(c) = colors[n as usize] {
                return rgb_hex(c);
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => s.fg,
                NamedColor::Cursor => s.cursor,
                NamedColor::Background => s.bg,
                NamedColor::DimForeground => dim(s.fg, s),
                n if (n as usize) < 16 => s.ansi[n as usize],
                n => {
                    // Dim variants follow the named colours in order.
                    let i = n as usize - NamedColor::DimBlack as usize;
                    dim(s.ansi[i.min(7)], s)
                }
            }
        }
    }
}

/// A colour a program asks about: 256 is the text, 257 the background, 258
/// the cursor.
fn own_color(ix: usize) -> u32 {
    let named = match ix {
        0..=255 => return indexed(ix as u8, &schemes::now()),
        257 => NamedColor::Background,
        258 => NamedColor::Cursor,
        _ => NamedColor::Foreground,
    };
    resolve(Color::Named(named), &Default::default(), &schemes::now())
}

/// The kinds of line under text.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Under {
    None,
    Single,
    Double,
    Curl,
    Dots,
    Dashes,
}

impl Under {
    fn of(f: Flags) -> Under {
        if !f.intersects(Flags::ALL_UNDERLINES) {
            return Under::None;
        }
        for (flag, kind) in [
            (Flags::UNDERCURL, Under::Curl),
            (Flags::DOUBLE_UNDERLINE, Under::Double),
            (Flags::DOTTED_UNDERLINE, Under::Dots),
            (Flags::DASHED_UNDERLINE, Under::Dashes),
        ] {
            if f.contains(flag) {
                return kind;
            }
        }
        Under::Single
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: u32,
    bg: u32,
    bold: bool,
    italic: bool,
    under: Under,
    /// The colour of that line.
    line: u32,
    strike: bool,
}

/// The lines under and through `n` cells from `at`.
fn paint_lines(s: &Style, at: gpui::Point<Pixels>, n: usize, cell: CellSize, window: &mut Window) {
    let scale = window.scale_factor();
    let whole = |v: f32| (v * scale).round().max(1.) / scale;
    let thick = whole(cell.h / 18.);
    let mut bar = |x: f32, y: f32, w: f32, color: u32| {
        let from = at + point(gpui::px(x), gpui::px(y));
        let quad = Bounds::new(from, size(gpui::px(w), gpui::px(thick)));
        window.paint_quad(fill(quad, mellifer_ui::raw(color)));
    };
    let w = cell.w * n as f32;
    if s.strike {
        bar(0., whole(cell.h * 0.54), w, s.fg);
    }
    let y = whole(cell.h * 0.86);
    match s.under {
        Under::None => {}
        Under::Single => bar(0., y, w, s.line),
        Under::Double => {
            bar(0., y - thick, w, s.line);
            bar(0., y + thick, w, s.line);
        }
        Under::Dashes => {
            for i in 0..n {
                let x = cell.w * i as f32;
                bar(whole(x + cell.w * 0.2), y, whole(cell.w * 0.6), s.line);
            }
        }
        Under::Dots => {
            let dots = (w / (thick * 2.)) as usize;
            for i in 0..dots {
                bar(thick * 2. * i as f32, y, thick, s.line);
            }
        }
        Under::Curl => window.paint_underline(
            at + point(gpui::px(0.), gpui::px(y - thick)),
            gpui::px(w),
            &gpui::UnderlineStyle {
                thickness: gpui::px(thick),
                color: Some(mellifer_ui::raw(s.line).into()),
                wavy: true,
            },
        ),
    }
}

/// Behind what a search found, and behind the one the user is at.
const HIT: u32 = 0x5C4813;
const HIT_ON: u32 = 0xF2C14E;

/// Neighbouring cells drawn together.
struct Run {
    col: usize,
    cells: usize,
    text: String,
    style: Style,
    /// Takes no more cells: a wide character or a [`separator`].
    alone: bool,
}

/// The corners of a filled Powerline separator, in parts of its cell. Drawn
/// here because a font's own are not exactly as tall as the line.
fn separator(ch: char) -> Option<[(f32, f32); 3]> {
    let (tl, tr, bl, br) = ((0., 0.), (1., 0.), (0., 1.), (1., 1.));
    Some(match ch {
        '\u{e0b0}' => [tl, (1., 0.5), bl],
        '\u{e0b2}' => [tr, (0., 0.5), br],
        '\u{e0b8}' => [tl, br, bl],
        '\u{e0ba}' => [tr, br, bl],
        '\u{e0bc}' => [tl, tr, bl],
        '\u{e0be}' => [tl, tr, br],
        _ => return None,
    })
}

/// The solid parts of a block element (`█ ▄ ▌ ▛` …) in eighths of a cell, as
/// left, top, right, bottom. A font's own glyphs leave seams between cells.
fn blocks(ch: char) -> Vec<[u8; 4]> {
    let n = ch as u32;
    match n {
        0x2580 => vec![[0, 0, 8, 4]],
        // ▁ to █ grow from the bottom, ▉ to ▏ shrink to the left.
        0x2581..=0x2588 => vec![[0, 8 - (n - 0x2580) as u8, 8, 8]],
        0x2589..=0x258f => vec![[0, 0, (0x2590 - n) as u8, 8]],
        0x2590 => vec![[4, 0, 8, 8]],
        0x2594 => vec![[0, 0, 8, 1]],
        0x2595 => vec![[7, 0, 8, 8]],
        0x2596..=0x259f => {
            // Quarters: 1 top left, 2 top right, 4 bottom left, 8 bottom right.
            let on = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][(n - 0x2596) as usize];
            let all = [[0, 0, 4, 4], [4, 0, 8, 4], [0, 4, 4, 8], [4, 4, 8, 8]];
            (0..4)
                .filter(|q| on & (1 << q) != 0)
                .map(|q| all[q])
                .collect()
        }
        _ => Vec::new(),
    }
}

fn paint_grid(
    g: &Grid,
    focused: bool,
    scheme: &Scheme,
    geom: Geom,
    window: &mut Window,
    cx: &mut App,
) {
    let term = &g.term;
    let link = g.marks.link.as_ref();
    let link = link.filter(|_| g.marks.link_fed == g.fed);
    let grid = term.grid();
    let colors = term.colors();
    let off = grid.display_offset() as i32;
    let rows = term.screen_lines();
    let cols = term.columns();
    let show_cursor = off == 0 && term.mode().contains(TermMode::SHOW_CURSOR);
    let cur = term.grid().cursor.point;
    let shape = match term.cursor_style().shape {
        // Someone else has the keyboard.
        CursorShape::Block if !focused => CursorShape::HollowBlock,
        s => s,
    };
    let block = show_cursor && shape == CursorShape::Block;
    let cursor = resolve(Color::Named(NamedColor::Cursor), colors, scheme);
    let cell_size = geom.cell;
    let (cell_w, line_h) = (gpui::px(cell_size.w), gpui::px(cell_size.h));
    let selected = term.selection.as_ref().and_then(|s| s.to_range(term));

    for r in 0..rows {
        let row = &grid[Line(r as i32 - off)];
        let hits = g.marks.on_row(Line(r as i32 - off), term);
        let mut runs: Vec<Run> = Vec::new();
        for c in 0..cols {
            let cell = &row[Column(c)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let mut fg = resolve(cell.fg, colors, scheme);
            let mut bg = resolve(cell.bg, colors, scheme);
            if cell.flags.contains(Flags::DIM) {
                fg = dim(fg, scheme);
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if selected.is_some_and(|s| s.contains(Cell::new(Line(r as i32 - off), Column(c)))) {
                bg = scheme.sel;
            } else if let Some((_, _, on)) = hits.iter().find(|(a, b, _)| (*a..=*b).contains(&c)) {
                (fg, bg) = if *on {
                    (0x000000, HIT_ON)
                } else {
                    (0xFFFFFF, HIT)
                };
            }
            let mut under = Under::of(cell.flags);
            if link.is_some_and(|l| l.contains(&Cell::new(Line(r as i32 - off), Column(c)))) {
                under = Under::Single;
            }
            if block && cur.line.0 == r as i32 && cur.column.0 == c {
                fg = scheme.bg;
                bg = cursor;
            }
            let style = Style {
                fg,
                bg,
                bold: cell.flags.contains(Flags::BOLD),
                italic: cell.flags.contains(Flags::ITALIC),
                under,
                line: match cell.underline_color() {
                    Some(c) if under != Under::None => resolve(c, colors, scheme),
                    _ => fg,
                },
                strike: cell.flags.contains(Flags::STRIKEOUT),
            };
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let ch = if cell.c == '\0' || cell.c == '\t' {
                ' '
            } else {
                cell.c
            };
            // Nearly all of them are plain letters: don't look those up.
            let alone =
                wide || (ch >= '\u{2580}' && (separator(ch).is_some() || !blocks(ch).is_empty()));
            match runs.last_mut() {
                Some(run) if run.style == style && !run.alone && !alone => {
                    run.text.push(ch);
                    run.text.extend(cell.zerowidth().into_iter().flatten());
                    run.cells += 1;
                }
                _ => {
                    let mut t = ch.to_string();
                    if let Some(extra) = cell.zerowidth() {
                        t.extend(extra);
                    }
                    runs.push(Run {
                        col: c,
                        cells: if wide { 2 } else { 1 },
                        text: t,
                        style,
                        alone,
                    });
                }
            }
        }
        for run in runs {
            let Run { text, style: s, .. } = run;
            let at = geom.origin + cell_size.at(run.col, r);
            if s.bg != scheme.bg {
                window.paint_quad(fill(
                    Bounds::new(at, size(cell_w * run.cells as f32, line_h)),
                    mellifer_ui::raw(s.bg),
                ));
            }
            if s.under != Under::None || s.strike {
                paint_lines(&s, at, run.cells, cell_size, window);
            }
            if text.trim().is_empty() {
                continue;
            }
            let solid = text.chars().next().map(blocks).unwrap_or_default();
            if !solid.is_empty() {
                // On whole device pixels, so neighbours meet.
                let scale = window.scale_factor();
                let snap = |len: f32, eighths: u8| {
                    gpui::px((len * scale * f32::from(eighths) / 8.).round() / scale)
                };
                for [x0, y0, x1, y1] in solid {
                    let from = point(snap(cell_size.w, x0), snap(cell_size.h, y0));
                    let to = point(snap(cell_size.w, x1), snap(cell_size.h, y1));
                    window.paint_quad(fill(Bounds::from_corners(at + from, at + to), hsla(s.fg)));
                }
                continue;
            }
            if let Some(corners) = text.chars().next().and_then(separator) {
                let corners = corners.map(|(x, y)| at + point(cell_w * x, line_h * y));
                let mut path = PathBuilder::fill();
                path.add_polygon(&corners, true);
                if let Ok(path) = path.build() {
                    window.paint_path(path, hsla(s.fg));
                }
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
            let text_run = TextRun {
                len: text.len(),
                font: f,
                color: mellifer_ui::raw(s.fg).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            // Only a wide character makes a lone run two cells.
            let w = if run.alone {
                cell_w * run.cells as f32
            } else {
                cell_w
            };
            let shaped = window.text_system().shape_line(
                text.into(),
                gpui::px(cell_size.font),
                &[text_run],
                Some(w),
            );
            let _ = shaped.paint(at, line_h, TextAlign::Left, None, window, cx);
        }
    }
    let thin = px(2.);
    let part = match shape {
        CursorShape::Beam => Some((point(px(0.), px(0.)), size(thin, line_h))),
        CursorShape::Underline => Some((point(px(0.), line_h - thin), size(cell_w, thin))),
        _ => None,
    };
    if let Some((from, len)) = part.filter(|_| show_cursor) {
        let at = geom.origin + cell_size.at(cur.column.0, cur.line.0.max(0) as usize);
        window.paint_quad(fill(Bounds::new(at + from, len), hsla(cursor)));
    }
    if show_cursor && shape == CursorShape::HollowBlock {
        let at = geom.origin + cell_size.at(cur.column.0, cur.line.0.max(0) as usize);
        let wide = grid[cur].flags.contains(Flags::WIDE_CHAR);
        let all = size(cell_w * if wide { 2. } else { 1. }, line_h);
        let line = outline(Bounds::new(at, all), hsla(cursor), gpui::BorderStyle::Solid);
        window.paint_quad(line);
    }
}

// ---------------------------------------------------------------- panes

/// All terminals, by session key. Panes stay alive while the app runs.
#[derive(Default)]
pub struct Terms {
    panes: HashMap<String, TermPane>,
    /// Why the last shell failed to start, by key.
    pub errors: HashMap<String, String>,
    /// The shells on boxes, by key. They outlive the pane and the app.
    pub held: BTreeMap<String, Held>,
}

/// A shell a box keeps running for us. Saved with the tabs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Held {
    /// Its name on the box.
    pub id: String,
    /// The box's ssh destination.
    pub on: String,
}

impl Held {
    /// Other computers may use the same box, so the name is random.
    fn new(on: &str) -> Held {
        use std::hash::{BuildHasher, RandomState};
        let r = RandomState::new().hash_one((SystemTime::now(), std::process::id()));
        Held {
            id: format!("term-{r:016x}"),
            on: on.to_string(),
        }
    }

    /// `script` is what to run if the box doesn't have it (any more).
    fn open(&self, script: &str, size: GridSize, resumed: bool) -> anyhow::Result<TermPane> {
        let bin = crate::live::daemon_bin();
        let helpers = std::env::var_os("MELLIFER_BOX_HELPERS")
            .map_or_else(|| mellifer_keep::link::helpers_beside(&bin), PathBuf::from);
        let s = pty_size(size);
        let mut cmd = Command::new(bin);
        cmd.args(["box-link", "term"])
            .arg(helpers)
            .args([&self.id, "tail", &format!("{}x{}", s.cols, s.rows)])
            .arg(ssh_bin())
            .args(mellifer_core::remote::ssh_options_plain())
            .args([&self.on, "--", script]);
        if let Some(home) = mellifer_sys::user_home() {
            cmd.current_dir(home);
        }
        TermPane::linked(cmd, size, resumed)
    }
}

impl Terms {
    pub fn get(&self, key: &str) -> Option<&TermPane> {
        self.panes.get(key)
    }

    /// How many run on this computer and end with the app.
    pub fn live_here(&self) -> usize {
        let here = |p: &&TermPane| p.is_live() && !p.is_held();
        self.panes.values().filter(here).count()
    }

    /// The one the user types in.
    pub fn focused(&self, window: &Window) -> Option<&TermPane> {
        let has = |p: &&TermPane| p.focus.as_ref().is_some_and(|h| h.is_focused(window));
        self.panes.values().find(has)
    }

    pub fn insert(&mut self, key: String, pane: TermPane) {
        self.errors.remove(&key);
        self.panes.insert(key, pane);
    }

    /// Forget a pane whose shell ended, so that another can start.
    pub fn remove(&mut self, key: &str) {
        let Some(p) = self.panes.remove(key) else {
            return;
        };
        // One we couldn't get to may still be there.
        let there = match p.end() {
            None => p.is_held(),
            Some(End::Failed(_)) => p.resumed(),
            Some(_) => false,
        };
        if !there {
            self.held.remove(key);
        }
    }

    /// Close a terminal for good, wherever its shell runs.
    pub fn close(&mut self, key: &str) {
        self.errors.remove(key);
        let held = self.held.remove(key);
        if let Some(p) = self.panes.remove(key) {
            p.hang_up();
        } else if let Some(h) = held {
            // Not opened since the app started. If the box doesn't have it
            // either, `exit` ends by itself.
            match h.open("exit", START_SIZE, true) {
                Ok(p) => p.hang_up(),
                Err(e) => eprintln!("mellifer: couldn't end the shell on {}: {e}", h.on),
            }
        }
    }

    /// Close every shell of the session `key` (`tabs::shell_key`).
    pub fn close_all(&mut self, key: &str) {
        let all = self.panes.keys().chain(self.errors.keys());
        let own: Vec<String> = all
            .chain(self.held.keys())
            .filter(|k| session_of(k) == key)
            .cloned()
            .collect();
        for k in own {
            self.close(&k);
        }
    }

    /// The shell `key` on the box `dest`: the one it left there, or a new one
    /// in `dir`.
    pub fn open_on_box(
        &mut self,
        key: &str,
        dest: &str,
        dir: Option<&str>,
        port: Option<u16>,
        run: &[String],
    ) -> anyhow::Result<TermPane> {
        mellifer_core::remote::validate_destination(dest).map_err(|e| anyhow::anyhow!("{e}"))?;
        let old = self.held.get(key).filter(|h| h.on == dest).cloned();
        let resumed = old.is_some();
        let h = old.unwrap_or_else(|| Held::new(dest));
        let p = h.open(&login_shell(dir, port, run), START_SIZE, resumed)?;
        self.held.insert(key.to_string(), h);
        Ok(p)
    }

    /// Look at a shell on a box that ended before it began: `errors` says
    /// why. True when the box needs a plain connection instead; the pane is
    /// still there then.
    pub fn check_start(&mut self, key: &str) -> bool {
        let Some(p) = self.panes.get(key) else {
            return false;
        };
        match p.end() {
            Some(End::Plain) => true,
            Some(End::Failed(mut why)) => {
                if p.resumed() {
                    why += " Your shell may still be running there: Try again goes back to it.";
                }
                self.remove(key);
                self.errors.insert(key.to_string(), why);
                false
            }
            _ => false,
        }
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

/// The size of a shell until its pane is laid out.
pub const START_SIZE: GridSize = GridSize {
    cols: 100,
    rows: 30,
};

/// The session a pane's key belongs to (`tabs::shell_key`).
pub fn session_of(key: &str) -> &str {
    key.split_once('#').map_or(key, |(k, _)| k)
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
    let sage = rgb(mellifer_ui::theme::accent());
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
pub fn ssh_args(
    dest: &str,
    dir: Option<&str>,
    port: Option<u16>,
    run: &[String],
) -> anyhow::Result<Vec<String>> {
    mellifer_core::remote::validate_destination(dest).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut a = vec!["-t".to_string(), dest.to_string()];
    if dir.is_some_and(|d| !d.is_empty()) || !run.is_empty() {
        a.push("--".into());
        a.push(login_shell(dir, port, run));
    }
    Ok(a)
}

/// What a box runs for a terminal: the user's login shell, in `dir`. With
/// `run` that shell starts it first, as only it knows the user's `PATH`.
fn login_shell(dir: Option<&str>, port: Option<u16>, run: &[String]) -> String {
    use mellifer_core::remote::{export_port, shell_quote};
    let mut shell = "exec \"$SHELL\" -l".to_string();
    if !run.is_empty() {
        let first = format!("{}; {shell}", mellifer_core::agents::shell_line(run));
        shell = format!("exec \"$SHELL\" -lc {}", shell_quote(&first));
    }
    shell.insert_str(0, &export_port(port));
    let Some(d) = dir.filter(|d| !d.is_empty()) else {
        return shell;
    };
    let q = shell_quote(d);
    if d.starts_with('/') {
        format!("cd {q} && {shell}")
    } else {
        format!("cd \"$HOME\"/{q} && {shell}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_args_check_the_destination_and_end_options() {
        assert_eq!(
            ssh_args("me@box", None, None, &[]).unwrap(),
            vec!["-t", "me@box"]
        );
        assert_eq!(
            ssh_args(
                "ssh://me@box:2222",
                Some(".mellifer/worktrees/1-x/b"),
                None,
                &[]
            )
            .unwrap(),
            vec![
                "-t",
                "ssh://me@box:2222",
                "--",
                "cd \"$HOME\"/'.mellifer/worktrees/1-x/b' && exec \"$SHELL\" -l"
            ]
        );
        assert_eq!(
            ssh_args("box", Some("/srv/it's"), None, &[]).unwrap()[3],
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
            assert!(ssh_args(bad, None, None, &[]).is_err(), "{bad:?} accepted");
        }
        assert!(ssh_args("[fe80::1%en0]", None, None, &[]).is_ok());
    }

    #[test]
    fn a_program_on_a_box_is_quoted_twice() {
        let run = ["it's".to_string(), "$(x)".into()];
        assert_eq!(
            login_shell(None, None, &run[1..]),
            r#"exec "$SHELL" -lc ''\''$(x)'\''; exec "$SHELL" -l'"#
        );
        // It is one argument, with or without a folder.
        let args = ssh_args("box", None, None, &run).unwrap();
        assert_eq!(args.len(), 4);
        assert!(login_shell(Some("/a b"), None, &run).starts_with("cd '/a b' && exec "));
        assert_eq!(
            login_shell(Some("/a"), Some(20100), &[]),
            r#"cd '/a' && export PORT=20100; exec "$SHELL" -l"#
        );
    }

    #[test]
    fn a_program_that_is_gone_says_so() {
        let here = std::env::temp_dir();
        let run = ["mellifer-no-such-agent".to_string()];
        assert!(TermPane::run(&here, None, &[], START_SIZE).is_err());
        if cfg!(windows) {
            let e = TermPane::run(&here, None, &run, START_SIZE).err().unwrap();
            assert!(e.to_string().contains("not installed"), "{e}");
        }
    }

    fn scheme() -> Scheme {
        schemes::all().remove(0)
    }

    fn listener() -> Listener {
        Listener {
            writer: Arc::new(Mutex::new(None)),
            exited: Arc::new(AtomicBool::new(false)),
            replay: Arc::new(AtomicBool::new(false)),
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
        assert_eq!(
            resolve(cell.fg, g.term.colors(), &scheme()),
            scheme().ansi[1]
        );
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
        assert_eq!(
            resolve(row[Column(0)].fg, g.term.colors(), &scheme()),
            0xA7C9AE
        );
        assert_eq!(
            resolve(row[Column(1)].fg, g.term.colors(), &scheme()),
            0xFF0000
        );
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
        let cmd = if cfg!(windows) {
            let mut c = CommandBuilder::new("cmd.exe");
            c.args(["/c", "echo hello from the pty"]);
            c
        } else {
            let mut c = CommandBuilder::new("/bin/echo");
            c.arg("hello from the pty");
            c
        };
        let p = TermPane::spawn(cmd, GridSize { cols: 40, rows: 4 }).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while !p.lines().iter().any(|l| l.contains("hello from the pty")) {
            assert!(Instant::now() < until, "no output: {:?}", p.lines());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(p.is_live());
    }

    fn wait_for(p: &TermPane, what: &str, ok: impl Fn(&TermPane) -> bool) {
        let until = Instant::now() + Duration::from_secs(30);
        while !ok(p) {
            assert!(Instant::now() < until, "{what}: {:?}", p.lines());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The other end of a pane's pipes: what `melliferd box-link` would be.
    struct FakeLink {
        stdin: io::PipeReader,
        stdout: Option<io::PipeWriter>,
        stderr: Option<io::PipeWriter>,
        code: std::sync::mpsc::Sender<i32>,
    }

    impl FakeLink {
        fn new(resumed: bool) -> (TermPane, FakeLink) {
            let (stdin, to) = io::pipe().unwrap();
            let (out, stdout) = io::pipe().unwrap();
            let (err, stderr) = io::pipe().unwrap();
            let (code, exits) = std::sync::mpsc::channel();
            let wait = move || exits.recv().unwrap_or(-1);
            let size = GridSize { cols: 40, rows: 4 };
            let p = TermPane::attach(Box::new(to), out, err, wait, size, resumed).unwrap();
            let f = FakeLink {
                stdin,
                stdout: Some(stdout),
                stderr: Some(stderr),
                code,
            };
            (p, f)
        }

        fn print(&mut self, t: &str) {
            let out = self.stdout.as_mut().unwrap();
            out.write_all(t.as_bytes()).unwrap();
        }

        fn note(&mut self, t: &str) {
            writeln!(self.stderr.as_mut().unwrap(), "{t}").unwrap();
        }

        fn frame(&mut self) -> Option<(u8, Vec<u8>)> {
            frame::read(&mut self.stdin).unwrap()
        }

        fn exit(&mut self, code: i32) {
            self.code.send(code).unwrap();
            self.stdout = None;
            self.stderr = None;
        }
    }

    fn size_frame(cols: u16, rows: u16) -> Option<(u8, Vec<u8>)> {
        let b = [cols.to_le_bytes(), rows.to_le_bytes()].concat();
        Some((frame::SIZE, b))
    }

    #[test]
    fn a_shell_on_a_box_takes_frames() {
        let (p, mut link) = FakeLink::new(false);
        assert!(p.is_live() && !p.exited());
        // A new shell's questions are answered.
        link.print("hi\x1b[6n");
        assert_eq!(link.frame(), Some((frame::INPUT, b"\x1b[1;3R".to_vec())));
        wait_for(&p, "no output", |p| p.lines()[0] == "hi");
        p.write(b"ls\r");
        assert_eq!(link.frame(), Some((frame::INPUT, b"ls\r".to_vec())));
        p.shared.resize(GridSize { cols: 70, rows: 20 });
        assert_eq!(link.frame(), size_frame(70, 20));
        // The app quits: stdin ends, and nothing says to hang up.
        drop(p);
        assert_eq!(link.frame(), None);
    }

    #[test]
    fn a_shell_from_before_is_drawn_again_and_not_answered() {
        let (p, mut link) = FakeLink::new(true);
        link.print("old\x1b[6n");
        assert_eq!(link.frame(), size_frame(39, 4));
        assert_eq!(link.frame(), size_frame(40, 4));
        link.print("\x1b[6n");
        assert_eq!(link.frame(), Some((frame::INPUT, b"\x1b[1;4R".to_vec())));
        drop(p);
    }

    #[test]
    fn closing_for_good_hangs_up() {
        let (p, mut link) = FakeLink::new(false);
        p.hang_up();
        assert_eq!(link.frame(), Some((frame::HANG, Vec::new())));
        // The link stays until the shell has ended.
        link.exit(129);
        assert_eq!(link.frame(), None);
    }

    #[test]
    fn a_lost_connection_shows_after_a_moment() {
        let (p, mut link) = FakeLink::new(false);
        link.print("$ ");
        wait_for(&p, "no prompt", |p| p.lines()[0] == "$");
        p.take_dirty();
        let t = Instant::now();
        link.note(link::LOST);
        wait_for(&p, "not repainted", TermPane::take_dirty);
        assert!(t.elapsed() >= LOST_AFTER, "a blip shows nothing");
        assert!(p.reconnecting() && !p.exited());
        // What is typed meanwhile goes to the link, which keeps it.
        p.write(b"x");
        assert_eq!(link.frame(), Some((frame::INPUT, b"x".to_vec())));
        link.note(link::BACK);
        wait_for(&p, "not repainted", TermPane::take_dirty);
        assert!(!p.reconnecting());
    }

    #[test]
    fn how_a_shell_on_a_box_ended() {
        let end = |resumed, print: &str, note: &str, code| {
            let (p, mut link) = FakeLink::new(resumed);
            link.print(print);
            link.note(note);
            link.exit(code);
            wait_for(&p, "never ended", TermPane::exited);
            p.end().unwrap()
        };
        let gone = "the box was restarted while this was running";
        assert_eq!(end(false, "$ exit", "", 0), End::Exited);
        assert_eq!(end(false, "$ exit 98", "", 98), End::Exited);
        assert_eq!(end(false, "$ ", gone, 98), End::Restarted);
        assert_eq!(end(false, "$ ", link::LOST, 98), End::Restarted);
        assert_eq!(end(true, "", gone, 98), End::Restarted);
        assert_eq!(end(false, "", "", link::EXIT_PLAIN), End::Plain);
        let refused = "ssh: connect to host b port 22: Connection refused";
        assert_eq!(
            end(false, "", &format!("{refused}\x1b\r"), 255),
            End::Failed(refused.into())
        );
    }

    #[test]
    fn which_shells_are_kept() {
        let mut t = Terms::default();
        let ended = |t: &mut Terms, resumed, print: &str, code| {
            let (p, mut link) = FakeLink::new(resumed);
            link.print(print);
            link.exit(code);
            wait_for(&p, "never ended", TermPane::exited);
            t.held.insert("run:1".into(), Held::new("me@box"));
            t.insert("run:1".into(), p);
        };
        // Couldn't connect. The shell from before may still be there.
        ended(&mut t, true, "", 255);
        assert!(!t.check_start("run:1"));
        assert!(t.get("run:1").is_none() && t.held.contains_key("run:1"));
        assert!(t.errors["run:1"].contains("Try again"));
        // A new one that never began is not worth keeping.
        ended(&mut t, false, "", 255);
        assert!(!t.check_start("run:1") && t.held.is_empty());
        assert!(!t.errors["run:1"].contains("Try again"));
        // One that ended makes room for another.
        ended(&mut t, true, "$ exit", 0);
        assert!(!t.check_start("run:1") && t.held.contains_key("run:1"));
        t.remove("run:1");
        assert!(t.held.is_empty());
        ended(&mut t, false, "", link::EXIT_PLAIN);
        assert!(t.check_start("run:1"));
    }

    #[test]
    fn closing_a_session_closes_all_its_shells() {
        let mut t = Terms::default();
        let mut links = Vec::new();
        for key in ["run:1", "run:1#2", "run:12"] {
            let (p, link) = FakeLink::new(false);
            t.held.insert(key.into(), Held::new("me@box"));
            t.insert(key.into(), p);
            links.push(link);
        }
        t.close_all("run:1");
        assert_eq!(t.held.keys().collect::<Vec<_>>(), ["run:12"]);
        for link in &mut links[..2] {
            assert_eq!(link.frame(), Some((frame::HANG, Vec::new())));
            link.exit(129);
        }
        drop(t);
        assert_eq!(links[2].frame(), None, "the other goes on");
    }

    #[test]
    fn names_on_the_box_are_random() {
        let (a, b) = (Held::new("box"), Held::new("box"));
        assert_ne!(a.id, b.id);
        assert_eq!(a.id.len(), "term-".len() + 16);
        assert_eq!(login_shell(None, None, &[]), "exec \"$SHELL\" -l");
    }

    #[test]
    fn a_finished_program_counts_as_exited() {
        let mut cmd = CommandBuilder::new(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" });
        cmd.args([if cfg!(windows) { "/c" } else { "-c" }, "exit 0"]);
        let p = TermPane::spawn(cmd, GridSize { cols: 40, rows: 4 }).unwrap();
        wait_for(&p, "never exited", TermPane::exited);
        assert!(p.is_live());
        assert_eq!(p.pid(), None);
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let gone = std::env::temp_dir().join("mellifer-no-such-folder");
        let Err(e) = TermPane::shell(&gone, None, None, GridSize { cols: 40, rows: 4 }) else {
            panic!("started a shell somewhere else")
        };
        assert!(e.to_string().contains("not there any more"));
    }

    #[test]
    fn mouse_positions_map_to_cells() {
        let size = GridSize { cols: 10, rows: 4 };
        assert_eq!(
            grid_cell(2.2, 1.9, size, 0),
            (Cell::new(Line(1), Column(2)), Side::Left)
        );
        // Scrolled back three lines, and clamped to the grid.
        assert_eq!(
            grid_cell(99., -5., size, 3),
            (Cell::new(Line(-3), Column(9)), Side::Right)
        );
    }

    #[test]
    fn selected_text_is_taken_once() {
        let p = TermPane::fixed("hello world\r\nnext", GridSize { cols: 20, rows: 3 });
        *p.shared.geom.lock().unwrap() = Geom {
            origin: gpui::Point::default(),
            cell: CellSize {
                w: 10.,
                h: 18.,
                font: 13.,
            },
        };
        p.select_start(point(gpui::px(61.), gpui::px(5.)), 1);
        assert_eq!(p.take_selection(), None);
        p.select_start(point(gpui::px(61.), gpui::px(5.)), 1);
        p.select_to(point(gpui::px(109.), gpui::px(5.)));
        assert_eq!(p.take_selection().as_deref(), Some("world"));
        assert_eq!(p.take_selection(), None);
        p.select_start(point(gpui::px(12.), gpui::px(5.)), 2);
        assert_eq!(p.take_selection().as_deref(), Some("hello"));
    }

    /// Zooms 90, 100 and 125 on plain and scaled displays.
    fn cell_sizes() -> impl Iterator<Item = (f32, CellSize)> {
        [0.9, 1., 1.25].into_iter().flat_map(|zoom| {
            [1., 1.25, 1.5, 2.]
                .into_iter()
                .map(move |scale| (scale, CellSize::new(MONO_ADVANCE, zoom, scale)))
        })
    }

    #[test]
    fn cells_are_whole_device_pixels() {
        let wh = |zoom, scale| {
            let c = CellSize::new(MONO_ADVANCE, zoom, scale);
            (c.w, c.h)
        };
        assert_eq!(wh(1., 1.), (8., 18.));
        assert_eq!(wh(0.9, 1.), (7., 16.));
        assert_eq!(wh(1.25, 1.), (10., 23.));
        assert_eq!(wh(0.9, 2.), (7., 16.));
        for (scale, c) in cell_sizes() {
            for v in [c.w * scale, c.h * scale] {
                assert!((v - v.round()).abs() < 1e-3, "{c:?} at {scale}");
            }
            assert!((c.font * MONO_ADVANCE - c.w).abs() < 1e-3, "{c:?}");
        }
    }

    #[test]
    fn the_mouse_hits_the_cell_that_was_painted() {
        let size = GridSize {
            cols: 240,
            rows: 80,
        };
        for (_, c) in cell_sizes() {
            let part = |x: f32, y: f32| point(gpui::px(c.w * x), gpui::px(c.h * y));
            for (col, row) in [(0, 0), (1, 1), (79, 23), (239, 79)] {
                let cell = Cell::new(Line(row as i32), Column(col));
                let at = c.at(col, row);
                assert_eq!(c.hit(at + part(0.1, 0.1), size, 0), (cell, Side::Left));
                assert_eq!(c.hit(at + part(0.9, 0.9), size, 0), (cell, Side::Right));
            }
        }
    }

    #[test]
    fn resize_and_wheel_use_the_painted_cell() {
        for (_, c) in cell_sizes() {
            let size = GridSize {
                cols: 101,
                rows: 47,
            };
            let end = c.at(size.cols, size.rows);
            let (w, h) = (f32::from(end.x), f32::from(end.y));
            assert_eq!(c.fit(w, h), size, "{c:?}");
            assert_eq!(
                c.fit(w - 0.5, h - 0.5),
                GridSize {
                    cols: 100,
                    rows: 46
                }
            );
            let three = ScrollDelta::Pixels(c.at(0, 3));
            assert!((c.wheel_lines(three) - 3.).abs() < 1e-3);
        }
    }

    #[test]
    fn a_wheel_turn_scrolls_by_painted_lines() {
        for (_, cell) in cell_sizes() {
            let p = TermPane::fixed("1\r\n2\r\n3\r\n4\r\n5", GridSize { cols: 5, rows: 2 });
            p.shared.geom.lock().unwrap().cell = cell;
            // Half a line is kept until the rest of it comes.
            let part = |n: f32| ScrollDelta::Pixels(point(gpui::px(0.), gpui::px(cell.h * n)));
            p.wheel(part(0.5));
            assert_eq!(p.lines(), ["4", "5"]);
            p.wheel(part(0.75));
            assert_eq!(p.lines(), ["3", "4"]);
        }
    }

    #[test]
    fn blocks_cover_the_right_part_of_the_cell() {
        assert_eq!(blocks('█'), [[0, 0, 8, 8]]);
        assert_eq!(blocks('▄'), [[0, 4, 8, 8]]);
        assert_eq!(blocks('▀'), [[0, 0, 8, 4]]);
        assert_eq!(blocks('▌'), [[0, 0, 4, 8]]);
        assert_eq!(blocks('▏'), [[0, 0, 1, 8]]);
        assert_eq!(blocks('▘'), [[0, 0, 4, 4]]);
        assert_eq!(blocks('▗'), [[4, 4, 8, 8]]);
        // ▛ is everything but the bottom right, ▟ all but the top left.
        assert_eq!(blocks('▛'), [[0, 0, 4, 4], [4, 0, 8, 4], [0, 4, 4, 8]]);
        assert_eq!(blocks('▟'), [[4, 0, 8, 4], [0, 4, 4, 8], [4, 4, 8, 8]]);
        assert!(blocks('a').is_empty() && blocks('░').is_empty());
    }

    #[test]
    fn separators_reach_every_edge_of_the_cell() {
        for ch in "\u{e0b0}\u{e0b2}\u{e0b8}\u{e0ba}\u{e0bc}\u{e0be}".chars() {
            let c = separator(ch).unwrap();
            for edge in [0., 1.] {
                assert!(c.iter().any(|p| p.0 == edge), "{ch:?}");
                assert!(c.iter().any(|p| p.1 == edge), "{ch:?}");
            }
        }
        assert_eq!(separator('\u{e0b1}'), None);
        assert_eq!(separator('a'), None);
    }

    #[cfg(windows)]
    #[test]
    fn altgr_types_its_character() {
        let mut k = ks("q", Some("@"), true);
        k.modifiers.alt = true;
        assert_eq!(key_bytes(&k, false).unwrap(), b"@");
        k.key_char = None;
        assert_eq!(key_bytes(&k, false).unwrap(), vec![0x1b, 0x11]);
    }

    /// The real thing on Windows: PowerShell in a folder, typed keys, paste,
    /// resize, Ctrl-C and exit.
    #[cfg(windows)]
    #[test]
    fn powershell_is_usable() {
        let dir = std::env::temp_dir().join(format!("mellifer-term-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cmd = default_shell();
        assert!(cmd.get_argv()[0].to_string_lossy().contains(':'));
        // Not the user's profile: it can print anything.
        cmd.arg("-NoProfile");
        // A short prompt: for a moment after a resize PowerShell still draws
        // where its line was before, which shows if a line above wraps now
        // (docs/LESSONS.md). With the folder in it, its length decides that.
        cmd.args(["-NoExit", "-Command", "function prompt { 'ready> ' }"]);
        cmd.cwd(&dir);
        let p = TermPane::spawn(
            cmd,
            GridSize {
                cols: 100,
                rows: 30,
            },
        )
        .unwrap();
        let has = |t: &'static str| move |p: &TermPane| p.lines().iter().any(|l| l.contains(t));
        let is = |t: &'static str| move |p: &TermPane| p.lines().iter().any(|l| l == t);
        let enter = || p.write(&key_bytes(&ks("enter", None, false), false).unwrap());
        let type_in = |t: &str| {
            for c in t.chars() {
                let mut k = ks("a", None, false);
                k.key = c.to_string();
                k.key_char = Some(c.to_string());
                p.write(&key_bytes(&k, false).unwrap());
            }
            enter();
        };
        wait_for(&p, "no prompt", has("ready>"));
        assert!(p.pid().is_some());

        type_in("'a'+'b'+(6*7)");
        wait_for(&p, "typed keys", is("ab42"));

        p.paste("'pas'+'ted'");
        enter();
        wait_for(&p, "paste", is("pasted"));

        let ready = |p: &TermPane| {
            let l = p.lines();
            l.iter()
                .rfind(|l| !l.is_empty())
                .is_some_and(|l| l.ends_with('>'))
        };
        wait_for(&p, "prompt", ready);
        p.shared.resize(GridSize { cols: 70, rows: 20 });
        type_in("'w='+[Console]::WindowWidth");
        wait_for(&p, "resize", is("w=70"));

        type_in("'sta'+'rted'; Start-Sleep 600");
        wait_for(&p, "sleep", is("started"));
        p.write(&key_bytes(&ks("c", None, true), false).unwrap());
        // The console drops keys typed while it handles the Ctrl-C.
        wait_for(&p, "Ctrl-C", ready);
        type_in("'af'+'ter'");
        wait_for(&p, "after Ctrl-C", is("after"));
        assert!(!p.exited());

        type_in("exit");
        wait_for(&p, "exit", TermPane::exited);
        drop(p);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
