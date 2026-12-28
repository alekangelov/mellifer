//! The box's side: the holder, and what a connection runs to reach it.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use rustix::termios::Winsize;

use crate::frame;

/// A terminal's log is cut into pieces this long, and only the last
/// [`KEEP`] stay. An agent's log is kept whole.
const PIECE: u64 = 4 << 20;
const KEEP: usize = 2;
/// What a terminal opened anew shows of what was said before.
const TAIL: u64 = 256 << 10;
/// Logs nobody came back for.
const FORGET: Duration = Duration::from_secs(14 * 24 * 3600);
/// Next to `held`: a mark for each command that is over, or is never to begin.
/// Without one, and without its folder, a command was never here. That is how
/// the other side may send one again. `link::end_script` writes them too.
const OVER: &str = "../over";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// `~/.mellifer/held`
fn root() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    let dir = Path::new(&home).join(".mellifer/held");
    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    Ok(dir)
}

/// Ids name folders.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// ------------------------------------------------------------------ the log

/// `log.<position of its first byte>`, oldest first.
fn pieces(dir: &Path) -> io::Result<Vec<(u64, PathBuf)>> {
    let mut v = Vec::new();
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        let at = p.file_name().and_then(|n| n.to_str());
        if let Some(at) = at.and_then(|n| n.strip_prefix("log.")?.parse().ok()) {
            v.push((at, p));
        }
    }
    v.sort();
    Ok(v)
}

fn piece_name(at: u64) -> String {
    format!("log.{at}")
}

struct Log {
    dir: PathBuf,
    file: File,
    start: u64,
    end: u64,
    rolls: bool,
}

impl Log {
    fn piece(dir: &Path, at: u64) -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join(piece_name(at)))
    }

    fn new(dir: &Path, rolls: bool) -> io::Result<Log> {
        Ok(Log {
            dir: dir.to_path_buf(),
            file: Self::piece(dir, 0)?,
            start: 0,
            end: 0,
            rolls,
        })
    }

    fn add(&mut self, kind: u8, data: &[u8]) -> io::Result<()> {
        if self.rolls && self.end - self.start > PIECE {
            self.file = Self::piece(&self.dir, self.end)?;
            self.start = self.end;
            for (_, old) in pieces(&self.dir)?.iter().rev().skip(KEEP) {
                let _ = fs::remove_file(old);
            }
        }
        if let Err(e) = frame::write(&mut self.file, kind, data) {
            // Half a frame would hide all that follows.
            let _ = self.file.set_len(self.end - self.start);
            return Err(e);
        }
        self.end += frame::HEAD + data.len() as u64;
        Ok(())
    }
}

/// Reads the log over its pieces, whole frames only.
struct Reader {
    dir: PathBuf,
    file: File,
    start: u64,
    at: u64,
}

impl Reader {
    /// From the first frame at or after `from`; `None` for the last [`TAIL`].
    fn open(dir: &Path, from: Option<u64>) -> io::Result<Reader> {
        let all = pieces(dir)?;
        let Some((last, p)) = all.last() else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let end = last + fs::metadata(p)?.len();
        let want = from.unwrap_or_else(|| end.saturating_sub(TAIL));
        // The piece that has it, or the oldest left.
        let (start, path) = all
            .iter()
            .rev()
            .find(|(at, _)| *at <= want)
            .unwrap_or(&all[0]);
        let mut r = Reader {
            dir: dir.to_path_buf(),
            file: File::open(path)?,
            start: *start,
            at: *start,
        };
        // Frames can only be found from the start of a piece.
        while r.at < want && r.next()?.is_some() {}
        Ok(r)
    }

    /// The next frame, or `None` while there is no whole one yet.
    fn next(&mut self) -> io::Result<Option<(u8, Vec<u8>)>> {
        loop {
            self.file.seek(SeekFrom::Start(self.at - self.start))?;
            match frame::read(&mut self.file) {
                Ok(Some((k, d))) => {
                    self.at += frame::HEAD + d.len() as u64;
                    return Ok(Some((k, d)));
                }
                // Being written right now.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
                Ok(None) => {}
            }
            match File::open(self.dir.join(piece_name(self.at))) {
                Ok(f) if self.at != self.start => {
                    self.file = f;
                    self.start = self.at;
                }
                _ => return Ok(None),
            }
        }
    }
}

// --------------------------------------------------------------- the holder

/// What to type, in order; `None` closes it.
type Typed = std::sync::mpsc::Sender<Option<Vec<u8>>>;

/// How a connection reaches the command.
#[derive(Clone)]
struct Target {
    typed: Typed,
    tty: Option<Arc<File>>,
    pid: u32,
}

struct Held {
    log: Log,
    /// Connections that want to hear when the log grows.
    listeners: Vec<UnixStream>,
    /// Input bytes taken so far.
    got: u64,
}

impl Held {
    /// Tell everyone there is more to read, and how much input arrived.
    fn tell(&mut self) {
        let got = self.got.to_le_bytes();
        use rustix::net::{SendFlags, send};
        // Without waiting: a connection can be dead and not know it yet.
        let how = SendFlags::DONTWAIT;
        // A Mac doesn't have this. A Rust program ignores SIGPIPE anyway.
        #[cfg(not(target_vendor = "apple"))]
        let how = how | SendFlags::NOSIGNAL;
        self.listeners.retain(|s| match send(s, &got, how) {
            Ok(n) => n == got.len(),
            // Full: it has plenty of news to wake up to.
            Err(e) => e == rustix::io::Errno::AGAIN,
        });
    }

    fn say(&mut self, kind: u8, data: &[u8]) {
        if let Err(e) = self.log.add(kind, data) {
            // A full disk: the agent goes on, what it says is lost.
            eprintln!("mellifer-box: {e}");
        }
        self.tell();
    }
}

/// `hold <dir> <cols>x<rows>|- -- <command…>`: started by [`run`], detached.
fn hold(dir: &Path, size: Option<Winsize>, cmd: &[String]) -> io::Result<()> {
    // Away from the connection's session, or it ends with it.
    rustix::process::setsid()?;
    std::env::set_current_dir(dir)?;
    let mut c = Command::new(std::env::current_exe()?);
    c.arg("start")
        .arg(if size.is_some() { "tty" } else { "-" })
        .arg("--")
        .args(cmd)
        .current_dir(std::env::var_os("HOME").unwrap_or_else(|| "/".into()));
    // Before the command: without them nobody could ever reach it.
    let log = Log::new(dir, size.is_some())?;
    // A relative name: socket paths have a short limit, homes don't.
    let listener = UnixListener::bind("sock")?;
    let mut out: Vec<(u8, Box<dyn Read + Send>)> = Vec::new();
    let mut tty = None;
    let (mut child, input): (_, Option<Box<dyn Write + Send>>) = match size {
        Some(size) => {
            use rustix::fs::{Mode, OFlags};
            use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
            let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
            rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
            grantpt(&master)?;
            unlockpt(&master)?;
            rustix::termios::tcsetwinsize(&master, size)?;
            let slave: OwnedFd = rustix::fs::open(
                ptsname(&master, Vec::new())?,
                OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            c.stdin(slave.try_clone()?)
                .stdout(slave.try_clone()?)
                .stderr(slave)
                .env("TERM", "xterm-256color")
                .env("COLORTERM", "truecolor");
            let child = c.spawn()?;
            let master = File::from(master);
            out.push((frame::OUT, Box::new(master.try_clone()?)));
            tty = Some(Arc::new(master.try_clone()?));
            (child, Some(Box::new(master)))
        }
        None => {
            c.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = c.spawn()?;
            if let Some(o) = child.stdout.take() {
                out.push((frame::OUT, Box::new(o)));
            }
            if let Some(e) = child.stderr.take() {
                out.push((frame::ERR, Box::new(e)));
            }
            let i = child.stdin.take();
            (child, i.map(|i| Box::new(i) as _))
        }
    };
    // It holds our copies of the terminal's other end.
    drop(c);

    let held = Arc::new(Mutex::new(Held {
        log,
        listeners: Vec::new(),
        got: 0,
    }));
    // On its own: a command that doesn't read must stop neither its output
    // nor the end of it.
    let (typed, to_type) = std::sync::mpsc::channel::<Option<Vec<u8>>>();
    std::thread::spawn(move || {
        let mut input = input;
        for t in to_type {
            let ok = match (t, &mut input) {
                (Some(b), Some(i)) => i.write_all(&b).and_then(|()| i.flush()).is_ok(),
                _ => false,
            };
            if !ok {
                input = None;
            }
        }
    });
    let command = Target {
        typed,
        tty,
        pid: child.id(),
    };
    {
        let held = held.clone();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let (held, command) = (held.clone(), command.clone());
                std::thread::spawn(move || drop(serve(&held, &command, s)));
            }
        });
    }
    let readers: Vec<_> = out
        .into_iter()
        .map(|(kind, mut r)| {
            let held = held.clone();
            std::thread::spawn(move || {
                let mut buf = vec![0; 64 << 10];
                loop {
                    match r.read(&mut buf) {
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        // A terminal nobody has open any more reads as EIO.
                        Ok(0) | Err(_) => return,
                        Ok(n) => lock(&held).say(kind, &buf[..n]),
                    }
                }
            })
        })
        .collect();
    let code = child.wait()?;
    // What it said last. Something it left running can hold the pipe open
    // for ever, so only for a moment.
    let until = Instant::now() + Duration::from_secs(2);
    while readers.iter().any(|r| !r.is_finished()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let code = code
        .code()
        .unwrap_or_else(|| 128 + code.signal().unwrap_or(0));
    let mut h = lock(&held);
    // Without it the end would look like a restart of the box: wait for room.
    for _ in 0..600 {
        if h.log.add(frame::EXIT, &code.to_le_bytes()).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    h.tell();
    let _ = fs::remove_file("sock");
    // The lock is kept until the process ends: nothing may follow the end.
    std::process::exit(0);
}

/// One connection: what it wants typed, and its place in the list of those
/// to wake.
fn serve(held: &Mutex<Held>, command: &Target, mut s: UnixStream) -> io::Result<()> {
    let waker = s.try_clone()?;
    {
        let mut h = lock(held);
        h.listeners.push(waker);
        h.tell();
    }
    while let Some((kind, data)) = frame::read(&mut s)? {
        match kind {
            frame::INPUT => {
                let (Some(at), Some(bytes)) = (frame::u64_at(&data, 0), data.get(8..)) else {
                    continue;
                };
                // Held to the end, so the count and the bytes agree.
                let mut h = lock(held);
                // Sent again after a break: only what is new.
                let have = h.got.saturating_sub(at) as usize;
                if at > h.got || have >= bytes.len() {
                    continue;
                }
                let new = &bytes[have..];
                let _ = command.typed.send(Some(new.to_vec()));
                h.got += new.len() as u64;
                h.tell();
            }
            // The end of a pipe. A terminal has none.
            frame::END if command.tty.is_none() => {
                if frame::u64_at(&data, 0) == Some(lock(held).got) {
                    let _ = command.typed.send(None);
                }
            }
            frame::HANG => {
                // Its own group: `start` made it a session.
                if let Some(p) = rustix::process::Pid::from_raw(command.pid as i32) {
                    let _ = rustix::process::kill_process_group(p, rustix::process::Signal::HUP);
                }
            }
            frame::SIZE if data.len() == 4 => {
                if let Some(t) = &command.tty {
                    let n = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]);
                    let _ = rustix::termios::tcsetwinsize(t.as_fd(), winsize(n(0), n(2)));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn winsize(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// `start tty|- -- <command…>`: the last step before the command, already in
/// its own process. Its own session, and with a terminal the one in charge.
fn start(tty: bool, cmd: &[String]) -> io::Result<()> {
    rustix::process::setsid()?;
    if tty {
        rustix::process::ioctl_tiocsctty(io::stdin())?;
    }
    let (bin, args) = cmd
        .split_first()
        .ok_or_else(|| io::Error::other("no command"))?;
    Err(Command::new(bin).args(args).exec())
}

// ------------------------------------------------------------ a connection

struct Run {
    id: String,
    /// `None`: the end of what there is (a terminal opened anew).
    from: Option<u64>,
    size: Option<Winsize>,
    /// Empty: only if it is there already.
    cmd: Vec<String>,
}

fn say(out: &Mutex<io::Stdout>, kind: u8, data: &[u8]) -> io::Result<()> {
    let mut o = lock(out);
    frame::write(&mut *o, kind, data)?;
    o.flush()
}

/// Start `r.cmd` under `r.id` unless it was started before, then copy what it
/// says to stdout and what comes on stdin to it.
fn run(r: &Run) -> io::Result<()> {
    let out = Arc::new(Mutex::new(io::stdout()));
    lock(&out).write_all(frame::HELLO)?;
    let root = root()?;
    let dir = root.join(&r.id);
    let mut holder = None;
    match DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return say(&out, frame::GONE, e.to_string().as_bytes()),
        // Looked for after the folder is there: whoever marks it looks for
        // the folder after that, so one of the two sees the other.
        Ok(()) if r.cmd.is_empty() || is_over(&root, &r.id) => {
            let _ = fs::remove_dir(&dir);
            let why = match is_over(&root, &r.id) {
                true => frame::OVER,
                false => frame::NEVER,
            };
            return say(&out, frame::GONE, why);
        }
        Ok(()) => {
            forget_old(&root);
            let size = r
                .size
                .map_or("-".into(), |s| format!("{}x{}", s.ws_col, s.ws_row));
            let started = std::env::current_exe().and_then(|me| {
                Command::new(me)
                    .arg("hold")
                    .arg(&dir)
                    .arg(size)
                    .arg("--")
                    .args(&r.cmd)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(File::create(dir.join("notes"))?)
                    .spawn()
            });
            match started {
                Ok(c) => holder = Some(c),
                Err(e) => {
                    let _ = fs::remove_dir_all(&dir);
                    return say(&out, frame::GONE, e.to_string().as_bytes());
                }
            }
        }
    }
    std::env::set_current_dir(&dir)?;
    // A moment to get going: longer while there isn't even a log, on a box
    // that is busy.
    let mut sock = None;
    for n in 0..2000 {
        sock = UnixStream::connect("sock").ok();
        let died = holder
            .as_mut()
            .is_some_and(|h| h.try_wait().is_ok_and(|s| s.is_some()));
        let log = n >= 200 && pieces(&dir).is_ok_and(|p| !p.is_empty());
        if sock.is_some() || died || log || ended(&dir) {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let Ok(mut log) = Reader::open(&dir, r.from) else {
        // It never got as far as a log: the next try may start over.
        let why = fs::read_to_string(dir.join("notes")).unwrap_or_default();
        let _ = fs::remove_dir_all(&dir);
        return say(&out, frame::GONE, why.as_bytes());
    };

    // Input and pings, until the connection ends. Then so do we.
    let mut to = sock.as_ref().map(UnixStream::try_clone).transpose()?;
    {
        let (out, dir) = (out.clone(), dir.clone());
        std::thread::spawn(move || {
            let mut stdin = io::stdin().lock();
            while let Ok(Some((k, d))) = frame::read(&mut stdin) {
                match k {
                    frame::PING if say(&out, frame::PONG, &d).is_err() => break,
                    frame::PING => {}
                    frame::DONE => {
                        forget(&dir);
                        break;
                    }
                    // Its end is in the log, so an error here is no news.
                    _ => drop(to.as_mut().map(|to| frame::write(to, k, &d))),
                }
            }
            std::process::exit(0);
        });
    }
    let mut wait = |got: &mut u64| {
        let mut b = [0; 8];
        let more = sock.as_mut().is_some_and(|s| s.read_exact(&mut b).is_ok());
        if more {
            *got = u64::from_le_bytes(b);
        }
        more
    };
    let here = |at: u64, got: u64| [at.to_le_bytes(), got.to_le_bytes()].concat();
    let mut got = 0;
    let mut alive = wait(&mut got);
    let mut told = got;
    say(&out, frame::HERE, &here(log.at, got))?;
    loop {
        while let Some((k, d)) = log.next()? {
            say(&out, k, &d)?;
            if k == frame::EXIT {
                // The other side says when it has it all.
                std::thread::sleep(Duration::from_secs(20));
                return Ok(());
            }
        }
        if got != told {
            told = got;
            say(&out, frame::HERE, &here(log.at, got))?;
        }
        if !alive {
            // Everything was read after the holder went, and no end was in it.
            return say(&out, frame::GONE, &[]);
        }
        alive = wait(&mut got);
    }
}

/// Its end is in the log.
fn ended(dir: &Path) -> bool {
    let Ok(all) = pieces(dir) else { return false };
    let Some((_, last)) = all.last() else {
        return false;
    };
    let mut b = [0; 9];
    File::open(last)
        .and_then(|mut f| {
            f.seek(SeekFrom::End(-9))?;
            f.read_exact(&mut b)
        })
        .is_ok()
        && b[..5] == [frame::EXIT, 4, 0, 0, 0]
}

fn is_over(root: &Path, id: &str) -> bool {
    root.join(OVER).join(id).exists()
}

/// Before anything of it goes.
fn mark_over(dir: &Path) -> io::Result<()> {
    let (Some(root), Some(id)) = (dir.parent(), dir.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let over = root.join(OVER);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&over)?;
    File::create(over.join(id)).map(drop)
}

/// Only what has ended: a running one keeps its log.
fn forget(dir: &Path) {
    if ended(dir) && mark_over(dir).is_ok() {
        let _ = fs::remove_dir_all(dir);
    }
}

/// Is its holder there? One that a restart of the box took doesn't answer.
fn answers(dir: &Path) -> bool {
    // By a short name: a socket's path has a length limit.
    let back = std::env::current_dir();
    let there = std::env::set_current_dir(dir).is_ok() && UnixStream::connect("sock").is_ok();
    if let Ok(b) = back {
        let _ = std::env::set_current_dir(b);
    }
    there
}

fn forget_old(root: &Path) {
    let old = |p: &Path| {
        let newest = pieces(p).ok()?.last()?.1.metadata().ok()?.modified().ok()?;
        Some(SystemTime::now().duration_since(newest).ok()? > FORGET)
    };
    for e in fs::read_dir(root.join(OVER))
        .into_iter()
        .flatten()
        .flatten()
    {
        let at = e.metadata().and_then(|m| m.modified()).ok();
        let age = at.and_then(|t| SystemTime::now().duration_since(t).ok());
        if age.is_some_and(|a| a > FORGET) {
            let _ = fs::remove_file(e.path());
        }
    }
    for e in fs::read_dir(root).into_iter().flatten().flatten() {
        let p = e.path();
        if old(&p) == Some(true) && (ended(&p) || !answers(&p)) {
            let _ = fs::remove_dir_all(&p);
        }
    }
}

/// `list`: a line for each: its id, a tab, `running`, `ended` or `gone`.
fn list() -> io::Result<()> {
    for e in fs::read_dir(root()?)? {
        let p = e?.path();
        let Some(id) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let state = match () {
            () if ended(&p) => "ended",
            () if answers(&p) => "running",
            () => "gone",
        };
        println!("{id}\t{state}");
    }
    Ok(())
}

fn size(s: &str) -> Option<Winsize> {
    let (c, r) = s.split_once('x')?;
    Some(winsize(c.parse().ok()?, r.parse().ok()?))
}

pub fn main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Before anything looks for `--`: that can be the name of a file.
    if let Some(("files", rest)) = args.split_first().map(|(a, r)| (a.as_str(), r)) {
        // It says what is wrong in its answer.
        return i32::from(crate::files::main(rest).is_err());
    }
    if let Some(("review", rest)) = args.split_first().map(|(a, r)| (a.as_str(), r)) {
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        crate::review::main(&rest);
        return 0;
    }
    let cut = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let cmd = args.get(cut + 1..).unwrap_or_default();
    let head: Vec<&str> = args[..cut].iter().map(String::as_str).collect();
    let r = match head[..] {
        ["run", id, from, sz] if valid_id(id) => run(&Run {
            id: id.into(),
            from: from.parse().ok(),
            size: size(sz),
            cmd: cmd.to_vec(),
        }),
        ["hold", dir, sz] => hold(Path::new(dir), size(sz), cmd),
        ["start", tty] => start(tty == "tty", cmd),
        ["list"] => list(),
        ["carry", ref rest @ ..] => crate::carry::main(rest).map_err(io::Error::other),
        _ => {
            eprintln!("mellifer-box is started by Mellifer");
            return 2;
        }
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("mellifer-box: {e}");
            1
        }
    }
}
