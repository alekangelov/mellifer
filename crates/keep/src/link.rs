//! This side: started instead of `ssh`, and never notices a broken
//! connection aloud.
//!
//! `melliferd box-link <mode> <helpers> <id> <from> <size> <ssh> [options…]
//! <destination> -- <script>` runs `sh -c <script>` on the box, once, and
//! copies its output here. When the connection goes, it dials again and asks
//! for the bytes it doesn't have yet.
//!
//! Modes: `run` for agents (stdin, stdout and exit code are the command's;
//! `{"type":"mellifer_link","state":…}` lines tell of the connection),
//! `talk` for agents that are answered while they run (the same, but their
//! input only ends with [`TALK_END`]: when who talks to them is killed, they
//! wait for the next one) and `term` for terminals (stdin takes [`frame`]s, stderr tells of the
//! connection). The end of a terminal's stdin leaves the shell running;
//! [`frame::HANG`] ends it.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use crate::frame;

/// What the box answers when it has no helper yet, before `uname -sm`.
const NEED: &str = "mellifer-need ";
/// Quiet for this long: ask whether anyone is there.
const PING_EVERY: Duration = Duration::from_secs(5);
/// No answer for this long: the connection is dead, whatever ssh thinks.
const DEAD: Duration = Duration::from_secs(12);
/// How long the box's first word may take. A login can wait for a name server
/// or a slow start-up file, and ssh itself finds out within 45 s that nobody
/// is there, and says why: this is for the one that never does. Putting the
/// helper on the box is a call of its own, see [`INSTALL`].
const FIRST_WORD: Duration = Duration::from_secs(60);
/// How long the helper may take to get there: a megabyte or two over a bad line.
const INSTALL: Duration = Duration::from_secs(300);
/// The same for a word that is said in passing ([`until_connected`]).
const IN_PASSING: Duration = Duration::from_secs(60);
/// Input goes in pieces, so a ping gets between them.
const CHUNK: usize = 64 << 10;

/// The exit code when the box lost the command (it was restarted).
pub const EXIT_GONE: i32 = 98;
/// The exit code of a terminal's link when the helper doesn't run on the box:
/// a real `ssh -t` does better there than pipes can.
pub const EXIT_PLAIN: i32 = 97;
/// Why it ended with [`EXIT_GONE`]. It may have done something in these.
pub const RESTARTED: &str = "the box was restarted while this was running";
pub const OVER: &str = "this ended while nobody was connected to the box";
/// In this one it certainly never began.
pub const NEVER: &str = "the box never got this";
/// ssh's own exit code when it could not connect.
pub const EXIT_SSH: i32 = 255;

/// The last byte of a `talk`'s input. JSON never holds it.
pub const TALK_END: u8 = 4;

/// The stderr lines of a terminal's link.
pub const LOST: &str = "mellifer-link: lost";
pub const BACK: &str = "mellifer-link: back";

/// For `sh` on a box: end what runs there as `id`, and see to it that it never
/// begins if it didn't yet. Exit code 3: it goes on all the same.
pub fn end_script(id: &str) -> String {
    let id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c))
        .collect();
    // The agent's number is in its first line. It may be another program's by
    // now: only one whose parent holds `id` is told.
    format!(
        r#"umask 077; m="$HOME/.mellifer"; d="$m/held/{id}"
mkdir -p "$m/over" && : > "$m/over/{id}" || exit 4
[ -d "$d" ] || exit 0
n=0
while [ $n -lt 60 ]; do
p=$(head -c 4096 "$d/log.0" 2>/dev/null | LC_ALL=C tr -c 'a-z0-9 -' '\n' |
sed -n 's/^.*mellifer-pid \([0-9][0-9]*\).*/\1/p' | head -n 1)
if [ -n "$p" ]; then
q=$(sed -n 's/^PPid:[^0-9]*//p' "/proc/$p/status" 2>/dev/null)
cat "/proc/${{q:-none}}/cmdline" 2>/dev/null | tr '\000' ' ' | grep -q -- "/held/{id} " || exit 0
[ -z "$told" ] || [ $n -eq 30 ] && kill -INT "$p" 2>/dev/null
told=y
elif [ $n -ge 25 ]; then exit 0
fi
n=$((n+1)); sleep 0.2 2>/dev/null || sleep 1
done
exit 3"#
    )
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Where the helpers for boxes are: `box/` next to the program.
pub fn helper_dir() -> PathBuf {
    std::env::var_os("MELLIFER_BOX_HELPERS").map_or_else(
        || {
            let me = std::env::current_exe().unwrap_or_default();
            helpers_beside(&me)
        },
        PathBuf::from,
    )
}

/// The same for another program of ours. In a Mac app only programs of the
/// Mac may lie beside programs, so they are among its resources.
pub fn helpers_beside(program: &Path) -> PathBuf {
    match program.parent() {
        Some(d) if d.ends_with("Contents/MacOS") => d.with_file_name("Resources").join("box"),
        _ => program.with_file_name("box"),
    }
}

/// The helper file for what `uname -sm` said.
fn helper_for(dir: &Path, uname: &str) -> Option<PathBuf> {
    let arch = match uname.split_whitespace().collect::<Vec<_>>()[..] {
        ["Linux", "x86_64" | "amd64"] => "x86_64",
        ["Linux", "aarch64" | "arm64"] => "aarch64",
        _ => return None,
    };
    Some(dir.join(format!("mellifer-box-{arch}"))).filter(|p| p.is_file())
}

/// Names the helpers by what is in them: another build is another file on the
/// box, and what runs under the old one is left alone.
///
/// Every call to a box needs it, so it is remembered while the files are the
/// same.
fn version(dir: &Path) -> String {
    type Seen = Option<(u64, SystemTime)>;
    static LAST: Mutex<Option<(PathBuf, [Seen; 2], String)>> = Mutex::new(None);
    let files = ["x86_64", "aarch64"].map(|a| dir.join(format!("mellifer-box-{a}")));
    let seen = files.each_ref().map(|f| {
        let m = std::fs::metadata(f).ok()?;
        Some((m.len(), m.modified().ok()?))
    });
    if let Some((d, s, v)) = &*lock(&LAST)
        && d == dir
        && *s == seen
    {
        return v.clone();
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for f in &files {
        for b in std::fs::read(f).unwrap_or_default() {
            h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }
    let v = format!("{h:016x}");
    *lock(&LAST) = Some((dir.into(), seen, v.clone()));
    v
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

struct Spec {
    term: bool,
    talk: bool,
    helpers: PathBuf,
    id: String,
    from: String,
    size: String,
    ssh: String,
    /// Options, then the destination.
    to: Vec<String>,
    script: String,
}

impl Spec {
    fn parse(args: &[String]) -> Option<Spec> {
        let cut = args.iter().position(|a| a == "--")?;
        let [mode, helpers, id, from, size, ssh, to @ ..] = &args[..cut] else {
            return None;
        };
        let word = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        let [script] = &args[cut + 1..] else {
            return None;
        };
        if to.is_empty() || ![id, from, size].into_iter().all(|s| word(s)) {
            return None;
        }
        Some(Spec {
            term: mode == "term",
            talk: mode == "talk",
            helpers: helpers.into(),
            id: id.clone(),
            from: from.clone(),
            size: size.clone(),
            ssh: ssh.clone(),
            to: to.to_vec(),
            script: script.clone(),
        })
    }

    fn ssh(&self, extra: &[&str], remote: &str) -> Command {
        let mut c = Command::new(&self.ssh);
        c.args(extra)
            // Behind our own pings, for the time before the first answer.
            .args([
                "-o",
                "ServerAliveInterval=10",
                "-o",
                "ServerAliveCountMax=3",
            ])
            .args(&self.to)
            .arg("--")
            .arg(remote);
        mellifer_sys::quiet(&mut c);
        c
    }

    fn bin(&self, version: &str) -> String {
        format!("$HOME/.mellifer/bin/mellifer-box-{version}")
    }

    /// Whatever the login shell is, `sh` reads it.
    fn attach(&self, version: &str, from: &str) -> String {
        let script = format!(
            "b=\"{}\"; if [ -x \"$b\" ]; then exec \"$b\" run {} {from} {}{}; fi; \
             printf '\\n{NEED}%s\\n' \"$(uname -sm)\"; exit 99",
            self.bin(version),
            self.id,
            self.size,
            // Without a script: only if it runs already.
            match &self.script[..] {
                "" => String::new(),
                s => format!(" -- sh -c {}", quote(s)),
            },
        );
        format!("sh -c {}", quote(&script))
    }

    /// Put the helper on the box. It appears under its name only whole.
    fn install(&self, version: &str, file: &Path) -> io::Result<()> {
        let bytes = std::fs::read(file)?;
        let script = format!(
            "umask 077; b=\"{}\"; mkdir -p \"$HOME/.mellifer/bin\" && cat > \"$b.$$\" && \
             [ \"$(wc -c < \"$b.$$\")\" -eq {} ] && chmod 700 \"$b.$$\" && mv \"$b.$$\" \"$b\" || \
             {{ rm -f \"$b.$$\"; exit 1; }}",
            self.bin(version),
            bytes.len(),
        );
        let mut c = self
            .ssh(&[], &format!("sh -c {}", quote(&script)))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let (to, said) = (c.stdin.take(), c.stderr.take().map(listen));
        let ssh = Arc::new(Stop::default());
        ssh.has(c);
        let _in_time = ssh.stop_after(INSTALL);
        if let Some(mut i) = to {
            // ssh says why it ended early.
            let _ = i.write_all(&bytes);
        }
        if ssh.wait() == 0 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
        let said = said.map(|s| lock(&s).trim().to_string());
        let why = match ssh.asked() {
            true => "it took too long".into(),
            false => said.unwrap_or_default(),
        };
        Err(io::Error::other(format!(
            "couldn't put Mellifer's helper on the box: {why}"
        )))
    }
}

/// `mellifer-box args…` for the box: where to, the helper's version, and what
/// to run there. It ends with [`NEED`] when the helper isn't there yet.
fn one_call(helpers: &Path, ssh: &[String], args: &[&str]) -> Option<(Spec, String, String)> {
    let [bin, to @ ..] = ssh else { return None };
    let s = Spec {
        term: false,
        talk: false,
        helpers: helpers.into(),
        id: String::new(),
        from: String::new(),
        size: String::new(),
        ssh: bin.clone(),
        to: to.to_vec(),
        script: String::new(),
    };
    let version = version(helpers);
    let words: String = args.iter().map(|a| format!(" {}", quote(a))).collect();
    let script = format!(
        "b=\"{}\"; [ -x \"$b\" ] || {{ echo \"{NEED}$(uname -sm)\" >&2; exit 99; }}; \
         exec \"$b\"{words}",
        s.bin(&version)
    );
    let remote = format!("sh -c {}", quote(&script));
    Some((s, version, remote))
}

/// Run `mellifer-box args…` on the box and wait for it, putting the helper
/// there first if need be. `ssh` is the program, then options and destination.
/// Returns what it printed, unless that went to the file `stdout`.
pub fn call(
    helpers: &Path,
    ssh: &[String],
    args: &[&str],
    stdin: Option<&Path>,
    stdout: Option<&Path>,
) -> Result<String, String> {
    let (s, version, remote) = one_call(helpers, ssh, args).ok_or("no ssh")?;
    let text = |e: io::Error| e.to_string();
    for first in [true, false] {
        let input = match stdin {
            Some(p) => std::fs::File::open(p).map_err(text)?.into(),
            None => Stdio::null(),
        };
        let output = match stdout {
            Some(p) => std::fs::File::create(p).map_err(text)?.into(),
            None => Stdio::piped(),
        };
        let out = s
            .ssh(&[], &remote)
            .stdin(input)
            .stdout(output)
            .stderr(Stdio::piped())
            .spawn()
            .and_then(finish)
            .map_err(text)?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        match err.lines().find_map(|l| l.strip_prefix(NEED)) {
            Some(uname) if first => {
                let file = helper_for(helpers, uname)
                    .ok_or_else(|| format!("Mellifer has no helper for {}", uname.trim()))?;
                s.install(&version, &file).map_err(text)?;
            }
            _ => {
                let last = err.trim().lines().last().unwrap_or("it ended early");
                return Err(last.trim_start_matches("mellifer-box: ").to_string());
            }
        }
    }
    Err("couldn't put Mellifer's helper on the box".into())
}

/// Why [`talk`] got no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The connection didn't come up, or went in the middle. Trying again may
    /// help.
    Cut(String),
    /// The box answered, and this is what is wrong.
    Said(String),
    /// Mellifer's helper doesn't run on that box.
    NoHelper(String),
}

/// Ends a [`talk`] from another thread.
#[derive(Debug, Default)]
pub struct Stop {
    ssh: Mutex<Option<Child>>,
    asked: std::sync::atomic::AtomicBool,
}

impl Stop {
    pub fn stop(&self) {
        self.asked.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(c) = lock(&self.ssh).as_mut() {
            let _ = c.kill();
        }
    }

    pub fn asked(&self) -> bool {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn has(&self, ssh: Child) {
        *lock(&self.ssh) = Some(ssh);
        if self.asked() {
            self.stop();
        }
    }

    /// [`Stop::stop`] after `most`, unless what this gives back is dropped
    /// before.
    fn stop_after(self: &Arc<Self>, most: Duration) -> Sender<()> {
        let (in_time, wait) = channel();
        let s = self.clone();
        std::thread::spawn(move || {
            if wait.recv_timeout(most) == Err(RecvTimeoutError::Timeout) {
                s.stop();
            }
        });
        in_time
    }

    /// Until it ended: its exit code. It can be stopped meanwhile.
    fn wait(&self) -> i32 {
        loop {
            match lock(&self.ssh).as_mut().map(Child::try_wait) {
                Some(Ok(Some(s))) => return s.code().unwrap_or(EXIT_SSH),
                Some(Ok(None)) => {}
                _ => return EXIT_SSH,
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Like [`call`], for more than a few words: `with` gets the command's input
/// and output while it runs. An error of [`io::ErrorKind::Other`] from it is
/// the box's own word (see [`crate::files::Reply`]).
pub fn talk<T>(
    helpers: &Path,
    ssh: &[String],
    args: &[&str],
    stop: &Stop,
    mut with: impl FnMut(ChildStdin, ChildStdout) -> io::Result<T>,
) -> Result<T, Trouble> {
    let (s, version, remote) =
        one_call(helpers, ssh, args).ok_or_else(|| Trouble::Said("no ssh".into()))?;
    let cut = |e: io::Error| Trouble::Cut(e.to_string());
    for first in [true, false] {
        let mut ssh = s
            .ssh(&["-T"], &remote)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Trouble::Said(format!("ssh doesn't start: {e}")))?;
        let (Some(to), Some(from), Some(err)) =
            (ssh.stdin.take(), ssh.stdout.take(), ssh.stderr.take())
        else {
            return Err(Trouble::Said("no pipes".into()));
        };
        let said = listen(err);
        stop.has(ssh);
        let r = with(to, from);
        let mut ssh = lock(&stop.ssh).take();
        let code = match (&r, &mut ssh) {
            (Ok(_), Some(ssh)) => {
                // It has said all there is to say.
                let _ = ssh.kill();
                let _ = ssh.wait();
                0
            }
            (Err(_), Some(ssh)) => ended(ssh),
            _ => EXIT_SSH,
        };
        let why = match r {
            Ok(v) => return Ok(v),
            Err(e) if e.kind() == io::ErrorKind::Other => {
                return Err(Trouble::Said(e.to_string()));
            }
            Err(e) => e,
        };
        // Its last words may still be on the way.
        std::thread::sleep(Duration::from_millis(20));
        let said = lock(&said).trim().to_string();
        if let Some(uname) = said.lines().find_map(|l| l.strip_prefix(NEED)) {
            if !first {
                return Err(Trouble::Said("the helper didn't stay on the box".into()));
            }
            let file = helper_for(helpers, uname)
                .ok_or_else(|| Trouble::NoHelper(uname.trim().to_string()))?;
            s.install(&version, &file).map_err(cut)?;
            continue;
        }
        let last = said.lines().last().unwrap_or_default().to_string();
        return Err(match code {
            // There, but the box won't run it (a home without exec).
            126 | 127 => Trouble::NoHelper(last),
            _ if last.is_empty() => cut(why),
            _ => Trouble::Cut(last),
        });
    }
    Err(Trouble::Said("the helper can't be put on the box".into()))
}

/// The exit code of an ssh whose answer broke off. One that hangs is ended.
fn ended(ssh: &mut Child) -> i32 {
    for _ in 0..100 {
        match ssh.try_wait() {
            Ok(Some(s)) => return s.code().unwrap_or(EXIT_SSH),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    let _ = ssh.kill();
    let _ = ssh.wait();
    EXIT_SSH
}

/// What was typed or piped in and the box doesn't have yet.
#[derive(Default)]
struct Input {
    /// Position of `kept`'s first byte.
    at: u64,
    kept: Vec<u8>,
    ended: bool,
    size: Option<Vec<u8>>,
    hang: bool,
    /// A terminal: others can type into it too.
    shared: bool,
    /// Frames for the connection there is now.
    to: Option<Sender<(u8, Vec<u8>)>>,
}

impl Input {
    fn send(&self, kind: u8, data: Vec<u8>) {
        if let Some(to) = &self.to {
            let _ = to.send((kind, data));
        }
    }

    fn send_bytes(&self, at: u64, bytes: &[u8]) {
        for (n, part) in bytes.chunks(CHUNK).enumerate() {
            let at = at + (n * CHUNK) as u64;
            self.send(frame::INPUT, [&at.to_le_bytes(), part].concat());
        }
    }

    fn end_at(&self) -> u64 {
        self.at + self.kept.len() as u64
    }

    fn add(&mut self, bytes: &[u8]) {
        self.send_bytes(self.end_at(), bytes);
        self.kept.extend_from_slice(bytes);
    }

    /// The box has everything before `got`.
    fn taken(&mut self, got: u64) {
        let n = got.saturating_sub(self.at).min(self.kept.len() as u64);
        self.kept.drain(..n as usize);
        self.at += n;
        // Another window may have typed too. An agent's input is one text from
        // its start, and the box leaves out what it has.
        if self.shared && got > self.at {
            self.at = got;
        }
    }

    /// To a new connection: all it may have missed.
    fn again(&self) {
        if let Some(s) = &self.size {
            self.send(frame::SIZE, s.clone());
        }
        self.send_bytes(self.at, &self.kept);
        if self.ended {
            self.send(frame::END, self.end_at().to_le_bytes().to_vec());
        }
        if self.hang {
            self.send(frame::HANG, Vec::new());
        }
    }
}

fn read_input(term: bool, talk: bool, input: &Mutex<Input>) {
    let mut stdin = io::stdin().lock();
    if term {
        while let Ok(Some((k, d))) = frame::read(&mut stdin) {
            let mut i = lock(input);
            match k {
                frame::INPUT => i.add(&d),
                frame::SIZE => {
                    i.send(k, d.clone());
                    i.size = Some(d);
                }
                frame::HANG => {
                    i.hang = true;
                    i.send(k, d);
                }
                _ => {}
            }
        }
        // Nobody looks any more. The shell stays; let what is under way out.
        std::thread::sleep(Duration::from_millis(300));
        std::process::exit(0);
    }
    let mut buf = vec![0; CHUNK];
    loop {
        match stdin.read(&mut buf) {
            Ok(n) if talk && buf[..n].contains(&TALK_END) => {
                let end = buf[..n].iter().position(|b| *b == TALK_END);
                lock(input).add(&buf[..end.unwrap_or(n)]);
                break;
            }
            Ok(n) if n > 0 => lock(input).add(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // Nobody is there to talk to it. What it does goes on, and our
            // ssh doesn't: one that hangs would stay for ever.
            _ if talk => {
                if let Some(ssh) = lock(&NOW).take() {
                    ssh.stop();
                }
                std::process::exit(0)
            }
            _ => break,
        }
    }
    let mut i = lock(input);
    i.ended = true;
    i.send(frame::END, i.end_at().to_le_bytes().to_vec());
}

/// The ssh of the last try to connect.
static NOW: Mutex<Option<Arc<Stop>>> = Mutex::new(None);

/// How a try to connect went.
enum Dial {
    Up(Conn),
    /// ssh said nothing for too long. The box may have the command or not.
    Silent,
    /// The box is not one the helper runs on.
    Plain,
    /// ssh ended; what it said, and its exit code.
    Failed(String, i32),
}

struct Conn {
    ssh: Arc<Stop>,
    frames: Receiver<(u8, Vec<u8>)>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        // Only our ssh. The box's side ends with it, the holder doesn't.
        self.ssh.stop();
        self.ssh.wait();
    }
}

/// [`FIRST_WORD`], or less for a test.
fn first_word() -> Duration {
    let ms = std::env::var("MELLIFER_FIRST_WORD_MS").ok();
    ms.and_then(|ms| ms.parse().ok())
        .map_or(FIRST_WORD, Duration::from_millis)
}

/// The most a command on a box may answer. A box can say anything, and what
/// is read here is the memory of the service that runs all agents.
const MAX_ANSWER: u64 = 32 << 20;

/// Like [`Child::wait_with_output`], with an end: a box that says more than
/// [`MAX_ANSWER`] is hung up on. Of stderr the start is kept.
pub fn finish(c: Child) -> io::Result<std::process::Output> {
    finish_at(c, MAX_ANSWER)
}

fn finish_at(mut c: Child, max: u64) -> io::Result<std::process::Output> {
    drop(c.stdin.take());
    let said = c.stderr.take().map(|mut r| {
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let _ = (&mut r).take(MAX_ERR).read_to_end(&mut all);
            // Read on, or it waits for us for ever.
            let _ = io::copy(&mut r, &mut io::sink());
            all
        })
    });
    let mut stdout = Vec::new();
    if let Some(r) = c.stdout.take() {
        let read = r.take(max + 1).read_to_end(&mut stdout);
        if read.is_err() || stdout.len() as u64 > max {
            let _ = c.kill();
            let _ = c.wait();
            read?;
            return Err(io::Error::other("the box said more than it may"));
        }
    }
    let status = c.wait()?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr: said.and_then(|t| t.join().ok()).unwrap_or_default(),
    })
}

const MAX_ERR: u64 = 1 << 20;

/// Keeps the end of what ssh says on stderr.
fn listen(mut r: impl Read + Send + 'static) -> Arc<Mutex<String>> {
    let said = Arc::new(Mutex::new(String::new()));
    let s = said.clone();
    std::thread::spawn(move || {
        let mut b = [0; 1024];
        while let Ok(n @ 1..) = r.read(&mut b) {
            let mut s = lock(&s);
            if s.len() < 8 << 10 {
                s.push_str(&String::from_utf8_lossy(&b[..n]));
            }
        }
    });
    said
}

fn dial(s: &Spec, version: &str, from: &str, input: &Mutex<Input>) -> io::Result<Dial> {
    for may_install in [true, false] {
        let mut ssh = s
            // Not over a shared connection that may be dead already.
            .ssh(&["-T", "-o", "ControlPath=none"], &s.attach(version, from))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (Some(mut out), Some(mut inp), Some(err)) =
            (ssh.stdout.take(), ssh.stdin.take(), ssh.stderr.take())
        else {
            return Err(io::Error::other("no pipes"));
        };
        let said = listen(err);
        let stop = Arc::new(Stop::default());
        stop.has(ssh);
        *lock(&NOW) = Some(stop.clone());
        let mut other = Vec::new();
        let in_time = stop.stop_after(first_word());
        let hello = frame::find_hello(&mut out, &mut other);
        drop(in_time);
        if stop.asked() {
            stop.wait();
            return Ok(Dial::Silent);
        }
        if hello.is_err() {
            stop.stop();
            stop.wait();
        }
        if hello? {
            let (to, wanted) = channel::<(u8, Vec<u8>)>();
            std::thread::spawn(move || {
                for (k, d) in wanted {
                    if frame::write(&mut inp, k, &d)
                        .and_then(|()| inp.flush())
                        .is_err()
                    {
                        return;
                    }
                }
            });
            lock(input).to = Some(to);
            let (tell, frames) = channel();
            std::thread::spawn(move || {
                while let Ok(Some(f)) = frame::read(&mut out) {
                    if tell.send(f).is_err() {
                        return;
                    }
                }
            });
            return Ok(Dial::Up(Conn { ssh: stop, frames }));
        }
        drop(inp);
        let code = lock(&stop.ssh).as_mut().map_or(EXIT_SSH, ended);
        std::thread::sleep(Duration::from_millis(20));
        let other = String::from_utf8_lossy(&other).into_owned();
        let need = other.lines().find_map(|l| l.strip_prefix(NEED));
        match need.map(|uname| helper_for(&s.helpers, uname)) {
            Some(Some(file)) if may_install => s.install(version, &file)?,
            Some(_) => return Ok(Dial::Plain),
            // There, but the box won't run it (a home without exec).
            None if code == 126 || code == 127 => return Ok(Dial::Plain),
            None => return Ok(Dial::Failed(lock(&said).trim().to_string(), code)),
        }
    }
    Ok(Dial::Plain)
}

/// An agent without the helper: one connection, and it ends with it.
fn plain(s: &Spec, input: &Arc<Mutex<Input>>) -> io::Result<i32> {
    let script = format!("sh -c {}", quote(&s.script));
    let mut c = s.ssh(&["-T"], &script);
    let mut c = c.stdin(Stdio::piped()).spawn()?;
    let Some(mut to) = c.stdin.take() else {
        return Err(io::Error::other("no pipe"));
    };
    let (tx, rx) = channel::<(u8, Vec<u8>)>();
    {
        let mut i = lock(input);
        i.to = Some(tx);
        i.again();
    }
    std::thread::spawn(move || {
        for (k, d) in rx {
            let ok = match k {
                frame::INPUT => to.write_all(&d[8..]).and_then(|()| to.flush()),
                frame::END | frame::HANG => break,
                _ => Ok(()),
            };
            if ok.is_err() {
                break;
            }
        }
    });
    Ok(c.wait()?.code().unwrap_or(EXIT_SSH))
}

struct Teller {
    term: bool,
    /// A line of output is not finished: ours would land inside it.
    mid_line: bool,
    lost: bool,
    /// The box has it: from the first connection on, or from before.
    taken: bool,
}

impl Teller {
    /// The box has the command: it isn't sent a second time from here on.
    fn taken(&mut self) {
        if !std::mem::replace(&mut self.taken, true) && !self.term {
            self.say("taken");
        }
    }

    fn say(&self, state: &str) {
        let mut o = io::stdout();
        let _ = writeln!(o, r#"{{"type":"mellifer_link","state":"{state}"}}"#);
        let _ = o.flush();
    }

    fn state(&mut self, lost: bool) {
        if self.lost == lost || (!self.term && self.mid_line) {
            return;
        }
        self.lost = lost;
        if self.term {
            eprintln!("{}", if lost { LOST } else { BACK });
        } else {
            self.say(match lost {
                true if self.taken => "lost",
                // Nothing of it got there, as far as is known.
                true => "unsent",
                false => "back",
            });
        }
    }
}

fn wait_before(tries: u32) -> Duration {
    Duration::from_millis(match tries {
        0 => 0,
        1 => 500,
        2 => 1500,
        3 => 3000,
        4 => 6000,
        _ => 15_000,
    })
}

/// Sleep, but not on after this computer slept: then it is time to dial.
fn rest(d: Duration) {
    let until = SystemTime::now() + d;
    while SystemTime::now() < until {
        std::thread::sleep(Duration::from_millis(100).min(d));
    }
}

/// Whether what ssh said is about the way to the box, which can be there again
/// the next moment, and not about who may in.
fn may_pass(why: &str) -> bool {
    [
        "Connection refused",
        "Connection reset",
        "Connection closed",
        "Connection timed out",
        "Connection abort",
        "Operation timed out",
        "Broken pipe",
        "No route to host",
        "Network is unreachable",
        "Network is down",
        "Host is down",
        "not responding",
        "Could not resolve hostname",
        "banner exchange",
        "kex_exchange_identification",
        "Unknown error",
    ]
    .iter()
    .any(|w| why.contains(w))
}

fn keep(s: &Spec) -> io::Result<i32> {
    let version = version(&s.helpers);
    let input = Arc::new(Mutex::new(Input {
        shared: s.term,
        ..Input::default()
    }));
    {
        let (input, term, talk) = (input.clone(), s.term, s.talk);
        std::thread::spawn(move || read_input(term, talk, &input));
    }
    let mut stdout = io::stdout();
    let mut tell = Teller {
        term: s.term,
        mid_line: false,
        lost: false,
        taken: s.script.is_empty(),
    };
    // Where we are in the log, once the box said.
    let mut at: Option<u64> = s.from.parse().ok();
    // It ran before, so it is worth waiting for.
    let mut known = s.script.is_empty() || at.is_some_and(|a| a > 0);
    let mut tries = 0;
    loop {
        rest(wait_before(tries));
        tries += 1;
        let from = at.map_or_else(|| s.from.clone(), |a| a.to_string());
        let conn = match dial(s, &version, &from, &input) {
            Ok(Dial::Up(c)) => {
                // It may run from here on, whatever happens to this connection.
                known = true;
                c
            }
            Ok(Dial::Plain) if !known && s.term => return Ok(EXIT_PLAIN),
            Ok(Dial::Plain) if !known => return plain(s, &input),
            Ok(Dial::Plain) => {
                eprintln!("{OVER}");
                return Ok(EXIT_GONE);
            }
            // Asked again under the same name, which the box takes only once.
            Ok(Dial::Silent) => {
                known = true;
                tell.state(true);
                continue;
            }
            // A chat's message waits here. A crew goes on elsewhere, and a
            // terminal says what is wrong.
            Ok(Dial::Failed(why, code))
                if !known && s.talk && code == EXIT_SSH && may_pass(&why) =>
            {
                tell.state(true);
                continue;
            }
            Ok(Dial::Failed(why, code)) if !known => {
                eprintln!("{why}");
                return Ok(code);
            }
            Ok(Dial::Failed(why, _)) => {
                tell.state(true);
                // Signed out: asking faster only fills the box's log.
                if why.contains("Permission denied") {
                    rest(Duration::from_secs(45));
                }
                continue;
            }
            Err(e) if !known => return Err(e),
            Err(_) => {
                tell.state(true);
                continue;
            }
        };
        let mut heard = Instant::now();
        let mut fresh = true;
        loop {
            let before = SystemTime::now();
            let wait = if fresh { DEAD } else { PING_EVERY };
            let (k, d) = match conn.frames.recv_timeout(wait) {
                Ok(f) => f,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    let slept = before.elapsed().is_ok_and(|e| e > wait * 2);
                    if slept || heard.elapsed() > DEAD {
                        break;
                    }
                    lock(&input).send(frame::PING, Vec::new());
                    continue;
                }
            };
            heard = Instant::now();
            match k {
                frame::HERE => {
                    let (Some(pos), Some(got)) = (frame::u64_at(&d, 0), frame::u64_at(&d, 1))
                    else {
                        continue;
                    };
                    let mut i = lock(&input);
                    i.taken(got);
                    if fresh {
                        fresh = false;
                        tries = 0;
                        at = Some(pos);
                        i.again();
                        drop(i);
                        tell.taken();
                        tell.state(false);
                    }
                }
                frame::OUT | frame::ERR | frame::EXIT => {
                    if k == frame::EXIT {
                        lock(&input).send(frame::DONE, Vec::new());
                        std::thread::sleep(Duration::from_millis(150));
                        let code = d.try_into().map(i32::from_le_bytes);
                        return Ok(code.unwrap_or(1));
                    }
                    if k == frame::OUT {
                        stdout.write_all(&d)?;
                        stdout.flush()?;
                        tell.mid_line = d.last() != Some(&b'\n');
                    } else {
                        io::stderr().write_all(&d)?;
                    }
                    at = at.map(|a| a + frame::HEAD + d.len() as u64);
                }
                frame::GONE => {
                    let why = String::from_utf8_lossy(&d);
                    let why = match &d[..] {
                        frame::NEVER => NEVER,
                        frame::OVER => OVER,
                        _ if why.trim().is_empty() => RESTARTED,
                        _ => why.trim(),
                    };
                    eprintln!("{why}");
                    return Ok(EXIT_GONE);
                }
                _ => {}
            }
        }
        lock(&input).to = None;
        drop(conn);
        tell.state(true);
    }
}

/// Run `ssh args…` in the background, again and again while there is no
/// connection: a stop asked for on the train is still a stop.
pub fn until_connected(ssh: PathBuf, args: Vec<String>) {
    std::thread::spawn(move || {
        // About a day.
        for n in 0..6000 {
            let mut c = Command::new(&ssh);
            c.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let Ok(c) = mellifer_sys::quiet(&mut c).spawn() else {
                return;
            };
            let ssh = Arc::new(Stop::default());
            ssh.has(c);
            let _in_time = ssh.stop_after(IN_PASSING);
            let code = ssh.wait();
            if code != EXIT_SSH && !ssh.asked() {
                return;
            }
            rest(wait_before(n + 1));
        }
    });
}

/// `args` after `box-link`. Returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let Some(s) = Spec::parse(args) else {
        eprintln!("box-link is started by Mellifer");
        return 2;
    };
    keep(&s).unwrap_or_else(|e| {
        eprintln!("{e}");
        1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_that_says_too_much_is_hung_up_on() {
        let git = || {
            Command::new("git")
                .arg("--version")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        };
        let all = finish(git()).unwrap();
        assert!(all.status.success() && all.stdout.starts_with(b"git version"));
        let e = finish_at(git(), 5).unwrap_err();
        assert!(e.to_string().contains("more than it may"), "{e}");
    }

    #[test]
    fn another_helper_is_another_version() {
        let dir = tempfile::tempdir().unwrap();
        let none = version(dir.path());
        std::fs::write(dir.path().join("mellifer-box-x86_64"), "one").unwrap();
        let one = version(dir.path());
        assert_ne!(none, one);
        assert_eq!(one, version(dir.path()));
        std::fs::write(dir.path().join("mellifer-box-x86_64"), "three").unwrap();
        assert_ne!(one, version(dir.path()));
    }

    #[test]
    fn input_is_sent_again_from_what_the_box_has() {
        let (to, sent) = channel();
        let mut i = Input {
            to: Some(to),
            ..Default::default()
        };
        // Started again: the box has more than was said here so far.
        let mut again = Input::default();
        again.add(b"init");
        again.taken(30);
        assert_eq!(again.end_at(), 4);
        again.shared = true;
        again.taken(30);
        assert_eq!(again.end_at(), 30);
        i.add(b"hello ");
        i.add(b"world");
        i.taken(8);
        assert_eq!((i.at, &i.kept[..]), (8, &b"rld"[..]));
        i.ended = true;
        assert_eq!(sent.try_iter().count(), 2);
        i.again();
        let sent: Vec<_> = sent.try_iter().collect();
        assert_eq!(sent[0].1, [&8u64.to_le_bytes()[..], b"rld"].concat());
        assert_eq!(sent[1], (frame::END, 11u64.to_le_bytes().to_vec()));
    }

    #[test]
    fn helpers_are_for_linux() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("mellifer-box-x86_64"), b"x").unwrap();
        assert!(helper_for(d.path(), "Linux x86_64").is_some());
        assert!(helper_for(d.path(), "Linux aarch64").is_none(), "no file");
        assert!(helper_for(d.path(), "Darwin arm64").is_none());
        let v = version(d.path());
        let mut f = std::fs::File::create(d.path().join("mellifer-box-x86_64")).unwrap();
        f.write_all(b"y").unwrap();
        // The clock of the disk may not have moved since the first one.
        let later = SystemTime::now() + Duration::from_secs(1);
        f.set_modified(later).unwrap();
        assert_ne!(v, version(d.path()));
    }

    #[test]
    fn arguments() {
        let a = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let s = Spec::parse(&a("run /h chat-1 0 - ssh -o X=y me@box -- ls")).unwrap();
        assert!(!s.term);
        assert_eq!(s.to, ["-o", "X=y", "me@box"]);
        assert_eq!(s.script, "ls");
        assert!(Spec::parse(&a("run /h a;b 0 - ssh box -- ls")).is_none());
        assert!(Spec::parse(&a("run /h a 0 - ssh -- ls")).is_none());
    }
}
