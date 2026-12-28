//! Do the tests notice when a change is missing? Runs a project's test command
//! twice in a copy: with the change, and with the code from before under the
//! new tests. If they pass both times, they prove nothing about the change.
//!
//! The copy has what git has, and `node_modules`. The user's folder is only
//! read. The command runs in the sandbox the caller gives, or not at all.

use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::carry::{Git, Temp};
use crate::edit::{Edit, Entry, blob, differ, names, splice};
use crate::snap;

type Result<T> = std::result::Result<T, String>;

/// For one of the two runs.
pub const LIMIT: Duration = Duration::from_secs(15 * 60);
/// How much of the end of the output is kept.
const KEPT: usize = 16 << 10;
/// Installed packages up to here are copied.
const MAX_DEPS: u64 = 2 << 30;
const MAX_DEP_FILES: usize = 150_000;
const PREFIX: &str = "mellifer-proof-";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The end of what a command prints.
#[derive(Debug, Clone, Default)]
pub(crate) struct Said(Arc<Mutex<VecDeque<u8>>>, Arc<AtomicUsize>);

impl Said {
    /// [`Said::last`] of a command that ended. On a busy machine its words
    /// arrive later than its end. Something it left running can keep the pipe
    /// open, so this waits two seconds at most.
    pub fn at_end(&self, n: usize) -> String {
        let enough = Instant::now() + Duration::from_secs(2);
        while self.is_open() && Instant::now() < enough {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.last(n)
    }

    /// Whether something still runs that could print.
    pub fn is_open(&self) -> bool {
        self.1.load(Ordering::Acquire) > 0
    }

    pub fn last(&self, n: usize) -> String {
        let all = lock(&self.0);
        let from = all.len().saturating_sub(n);
        let bytes: Vec<u8> = all.iter().skip(from).copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn listen(&self, mut from: impl Read + Send + 'static) {
        let (all, open) = (self.0.clone(), self.1.clone());
        open.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let mut buf = [0; 8192];
            while let Ok(n) = from.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut all = lock(&all);
                all.extend(&buf[..n]);
                let over = all.len().saturating_sub(KEPT);
                all.drain(..over);
            }
            open.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

/// Read what `child` prints, so that it never waits for us.
pub(crate) fn collect(child: &mut Child) -> Said {
    let said = Said::default();
    if let Some(o) = child.stdout.take() {
        said.listen(o);
    }
    if let Some(e) = child.stderr.take() {
        said.listen(e);
    }
    said
}

/// What to find out.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    pub old: String,
    pub new: String,
    /// The changes that are not tests: without them it runs the second time.
    pub code: Vec<Edit>,
    pub command: String,
}

/// How far it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub with_change: Option<bool>,
    pub without_change: Option<bool>,
    pub output: String,
    /// What it comes to, for the user.
    pub verdict: String,
}

pub const NOTHING: &str = "The tests also pass without the change, so they prove nothing about it.";
pub const NOTICED: &str = "The tests pass with the change and fail without it.";
pub const BROKEN: &str = "The tests fail in the copy even with the change, so they can't say \
                          anything about it.";
pub const NOT_STARTED: &str = "The tests pass with the change. Without it they could not start, \
                               because something they need is missing. So nobody can tell \
                               whether they would notice a mistake.";
pub const UNSURE: &str = "The tests pass with the change, and the command fails without it. Its \
                          output doesn't show whether a test failed or the tests could not \
                          start. Look at the output.";
pub const STOPPED: &str = "Stopped.";

/// A number over 0, `test` or `tests` perhaps, and that they failed.
fn counts(line: &str) -> bool {
    let words: Vec<&str> = line
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let some = |w: Option<&&str>| w.is_some_and(|w| w.parse::<u32>().is_ok_and(|n| n > 0));
    // `Failures: 1`, `Failed: 1`, `failures=1`.
    let low = line.to_lowercase();
    let after = |w: &str| {
        low.match_indices(w).any(|(i, _)| {
            let rest = low[i + w.len()..].trim_start();
            let n = rest.strip_prefix([':', '=']).map(str::trim_start);
            n.is_some_and(|n| n.starts_with(|c: char| ('1'..='9').contains(&c)))
        })
    };
    if after("failures") || after("failed") {
        return true;
    }
    words.iter().enumerate().any(|(i, w)| {
        let before = |n: usize| i.checked_sub(n).and_then(|i| words.get(i));
        match &w.to_lowercase()[..] {
            // `1 failed`, `1 test failed`.
            "failed" | "failing" | "failure" | "failures" => {
                some(before(1))
                    || (before(1).is_some_and(|w| w.starts_with("test")) && some(before(2)))
            }
            // `# fail 1`
            "fail" => i == 0 && words.len() == 2 && some(words.get(1)),
            _ => false,
        }
    })
}

/// What the end of a failing command says: did a test fail? `None` when that
/// isn't clear.
fn failed(code: Option<i32>, said: &str) -> Option<bool> {
    const MISSING: [&str; 27] = [
        "could not compile",
        "error[e",
        "compilation error",
        "compilation failed",
        "error ts",
        "syntaxerror",
        "cannot find module",
        "cannot find package",
        "module_not_found",
        "modulenotfounderror",
        "importerror",
        "no module named",
        "test suite failed to run",
        "error during collection",
        "errors during collection",
        "[build failed]",
        "[setup failed]",
        "failed to load config",
        "could not resolve",
        "failed to resolve",
        "no such file or directory",
        "enoent",
        "command not found",
        "is not recognized as an internal or external command",
        "can't open",
        "cannot open",
        "no tests found",
    ];
    let low = said.to_lowercase();
    let missing = MISSING.iter().any(|m| low.contains(m)) || matches!(code, Some(97 | 126 | 127));
    let one = said.lines().any(|l| {
        let l = l.trim();
        // A file whose tests never ran counts as failed there.
        let files = l.starts_with("Test Suites") || l.starts_with("Test Files");
        !files && (l.starts_with("--- FAIL: ") || l.starts_with("not ok ") || counts(l))
    });
    match (one, missing) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        // A test can fail because its helper is missing.
        _ => None,
    }
}

/// Did a test compare something and find it wrong? One that breaks because a
/// file isn't there, a new setting say, is counted as failed as well.
fn compared(said: &str) -> bool {
    let low = said.to_lowercase();
    let any = |all: &[&str]| all.iter().any(|w| low.contains(w));
    low.contains("assert")
        || (low.contains("expected")
            && any(&["received", "actual", "but was", "got", "to be", "to equal"]))
}

/// The files of `edits` that aren't there without them.
fn new_files(g: &Git, prefix: &str, ask: &Ask) -> Result<Vec<String>> {
    let all = differ(g, &ask.old, &ask.new)?;
    let names = names(&all, prefix, &ask.code).unwrap_or_default();
    let new = names
        .iter()
        .filter(|n| n.was.is_none() && !all[&n.path].0.there());
    Ok(new
        .map(|n| String::from_utf8_lossy(&n.path).into_owned())
        .collect())
}

/// The tree `new` without `edits`. `None` if they aren't about these trees.
pub(crate) fn without(
    g: &mut Git,
    prefix: &str,
    old: &str,
    new: &str,
    edits: &[Edit],
    index: &Path,
) -> Result<Option<String>> {
    let all = differ(g, old, new)?;
    let Some(names) = names(&all, prefix, edits) else {
        return Ok(None);
    };
    let mut lines = Vec::new();
    for (e, n) in edits.iter().zip(names) {
        let (before, now) = &all[&n.path];
        let from = n.was.as_ref().map_or(before, |w| &all[w].0);
        let to = match &e.runs {
            None => {
                if let Some(w) = &n.was {
                    lines.extend(from.line(w));
                }
                before.clone()
            }
            Some(_) if !now.is_file() || !(from.is_file() || !from.there()) => {
                return Err(format!("{} can only be taken back as a whole.", e.path));
            }
            Some(runs) => {
                let runs: Vec<_> = runs.iter().map(|r| (r.new, r.old)).collect();
                let Some(text) = splice(&blob(g, now)?, &blob(g, from)?, &runs) else {
                    return Ok(None);
                };
                let id = g.bytes(&["hash-object", "-w", "--stdin"], &text)?;
                Entry {
                    mode: now.mode.clone(),
                    id: String::from_utf8_lossy(&id).trim().into(),
                }
            }
        };
        lines.extend(to.line(&n.path));
    }
    let was = g.index.replace(index.to_path_buf());
    let made = (|| {
        g.run(&["read-tree", new])?;
        g.bytes(&["update-index", "-z", "--index-info"], &lines)?;
        g.run(&["write-tree"])
    })();
    g.index = was;
    made.map(Some)
}

/// The tree `new` of the repository in `dir` without `edits`, which goes into
/// that repository. `None` if they aren't about these trees.
pub fn reversed(dir: &Path, old: &str, new: &str, edits: &[Edit]) -> Result<Option<String>> {
    let (mut g, prefix) = snap::plain(dir)?;
    let index = Temp::new(&g.dir()?, "reversed");
    without(&mut g, &prefix, old, new, edits, &index.0)
}

/// Removes the copy at the end, whatever happened.
struct Copy(PathBuf);

impl Copy {
    fn new() -> Result<Copy> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let tmp = std::env::temp_dir();
        // Those a crash left behind.
        for e in fs::read_dir(&tmp).into_iter().flatten().flatten() {
            let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| {
                t.elapsed()
                    .is_ok_and(|t| t > Duration::from_secs(24 * 3600))
            });
            if old && e.file_name().to_string_lossy().starts_with(PREFIX) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
        let n = N.fetch_add(1, Ordering::Relaxed);
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = tmp.join(format!("{PREFIX}{}-{at:x}-{n}", std::process::id()));
        // Fails if somebody made it first. Nobody else may read it.
        #[allow(unused_mut)]
        let mut make = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make.create(&dir)
            .map_err(|e| format!("no place for a copy: {e}"))?;
        let c = Copy(dir);
        fs::create_dir(c.0.join("p")).map_err(|e| e.to_string())?;
        // /tmp can be a link.
        let real = mellifer_sys::canonicalize(&c.0).map_err(|e| e.to_string())?;
        std::mem::forget(c);
        Ok(Copy(real))
    }

    fn files(&self) -> PathBuf {
        self.0.join("p")
    }

    fn index(&self) -> PathBuf {
        self.0.join("index")
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        // On Windows what just ended may hold a file a moment longer.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        eprintln!("mellifer: {} could not be removed", self.0.display());
    }
}

/// Put `tree` into the copy: only files that are different there are written.
fn put(g: &mut Git, copy: &Copy, tree: &str) -> Result<()> {
    let dir = format!("--git-dir={}", g.dir()?.display());
    let work = format!("--work-tree={}", copy.files().display());
    let was = g.index.replace(copy.index());
    let r = g.run(&[
        "-c",
        "core.longpaths=true",
        &dir,
        &work,
        "read-tree",
        "--reset",
        "-u",
        tree,
    ]);
    g.index = was;
    r.map(|_| ())
}

/// `node_modules` isn't in git, and without it few JavaScript tests run.
/// `Err` says why it isn't there.
fn packages(from: &Path, to: &Path, stop: &AtomicBool) -> Result<()> {
    let dir = from.join("node_modules");
    if !dir.is_dir() || to.join("node_modules").exists() {
        return Ok(());
    }
    let (mut files, mut bytes) = (0, 0);
    let mut todo = vec![PathBuf::from("node_modules")];
    while let Some(d) = todo.pop() {
        let bad = |e: std::io::Error| format!("{}: {e}", d.display());
        fs::create_dir(to.join(&d)).map_err(bad)?;
        for e in fs::read_dir(from.join(&d)).map_err(bad)? {
            if stop.load(Ordering::Relaxed) {
                return Err(STOPPED.into());
            }
            let e = e.map_err(bad)?;
            let rel = d.join(e.file_name());
            let m = fs::symlink_metadata(e.path()).map_err(bad)?;
            if m.file_type().is_symlink() {
                link(from, to, &rel)?;
            } else if m.is_dir() {
                todo.push(rel);
            } else if m.is_file() {
                files += 1;
                bytes += m.len();
                if files > MAX_DEP_FILES || bytes > MAX_DEPS {
                    return Err("node_modules is too big to copy".into());
                }
                fs::copy(e.path(), to.join(&rel)).map_err(bad)?;
            }
        }
    }
    Ok(())
}

/// The same link in the copy. One into the user's folder must lead into the
/// copy: through it the tests would see the change after all.
fn link(from: &Path, to: &Path, rel: &Path) -> Result<()> {
    let old = from.join(rel);
    let target = fs::read_link(&old).map_err(|e| format!("{}: {e}", old.display()))?;
    let lost = || format!("the link {} leads somewhere else", rel.display());
    // Followed for real: a link can go through others.
    let real = mellifer_sys::canonicalize(&old).map_err(|_| lost())?;
    let inside = real.strip_prefix(from).map_err(|_| lost())?;
    let new = match target.is_absolute() {
        true => to.join(inside),
        false => target,
    };
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&new, to.join(rel));
    #[cfg(windows)]
    let made = match real.is_dir() {
        true => std::os::windows::fs::symlink_dir(&new, to.join(rel)),
        false => std::os::windows::fs::symlink_file(&new, to.join(rel)),
    };
    made.map_err(|e| format!("the link {} can't be made: {e}", rel.display()))
}

/// Run the command to its end. `None`: it was stopped.
fn run(
    mut c: Command,
    limit: Duration,
    stop: &AtomicBool,
    now: &mut dyn FnMut(String),
) -> Result<Option<(std::process::ExitStatus, String)>> {
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    mellifer_sys::isolate(&mut c);
    let mut child = c.spawn().map_err(|e| format!("it can't be run: {e}"))?;
    let _ = mellifer_sys::die_with_us(child.id());
    let said = collect(&mut child);
    let until = Instant::now() + limit;
    let (mut asked, mut late) = (None::<Instant>, false);
    let mut told = Instant::now();
    let mut before = String::new();
    let ok = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        late |= Instant::now() > until;
        match asked {
            None if late || stop.load(Ordering::Relaxed) => {
                let _ = mellifer_sys::interrupt_group(child.id());
                asked = Some(Instant::now());
            }
            Some(at) if at.elapsed() > Duration::from_secs(5) => {
                mellifer_sys::end_group(child.id());
                let _ = child.kill();
            }
            _ => {}
        }
        if told.elapsed() > Duration::from_millis(500) {
            told = Instant::now();
            let t = said.last(KEPT);
            if t != before {
                before.clone_from(&t);
                now(t);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // What it left running must not write into the copy any more.
    #[cfg(unix)]
    mellifer_sys::end_group(child.id());
    std::thread::sleep(Duration::from_millis(50));
    if stop.load(Ordering::Relaxed) {
        return Ok(None);
    }
    if late {
        return Err(format!(
            "The tests took longer than {} minutes, so they were stopped.",
            limit.as_secs().div_ceil(60)
        ));
    }
    Ok(Some((ok, said.at_end(KEPT))))
}

/// Find out what `ask` asks about the folder `dir`. `sandbox` makes the
/// command that runs in a copy, given the copy and where in it to run; `tell`
/// hears how far it is. `Err` with [`STOPPED`] after `stop`.
pub fn prove(
    dir: &Path,
    shelf: &Path,
    ask: &Ask,
    limit: Duration,
    stop: &AtomicBool,
    sandbox: &dyn Fn(&Path, &str) -> Result<Command>,
    tell: &mut dyn FnMut(&Look),
) -> Result<Look> {
    let stopped = || match stop.load(Ordering::Relaxed) {
        true => Err(STOPPED.to_string()),
        false => Ok(()),
    };
    let (mut g, prefix) = snap::open(dir, shelf)?;
    if !snap::find(&mut g, &ask.old) || !snap::find(&mut g, &ask.new) {
        return Err("The files are different by now. Look again first.".into());
    }
    stopped()?;
    let copy = Copy::new()?;
    // Nothing of this belongs in the user's repository.
    let own = copy.0.join("objects");
    fs::create_dir(&own).map_err(|e| e.to_string())?;
    g.own = Some(own);
    let index = copy.0.join("tree");
    let bare = without(&mut g, &prefix, &ask.old, &ask.new, &ask.code, &index)?
        .ok_or("The files are different by now. Look again first.")?;
    if bare == ask.new {
        return Err("Without the code there is nothing to compare.".into());
    }
    stopped()?;
    put(&mut g, &copy, &ask.new)?;
    let began = Instant::now();
    stopped()?;
    let mut missing = None;
    let at = copy.files();
    for (from, to) in [
        (g.top.clone(), at.clone()),
        (g.top.join(&prefix), at.join(&prefix)),
    ] {
        if missing.is_none() && to.is_dir() {
            missing = packages(&from, &to, stop).err();
        }
    }
    stopped()?;
    let mut look = Look::default();
    let mut once = |look: &mut Look| {
        let c = sandbox(&at, &prefix)?;
        let mut l = look.clone();
        let r = run(c, limit, stop, &mut |t| {
            l.output = t;
            tell(&l);
        })?;
        let (end, said) = r.ok_or(STOPPED)?;
        look.output = said;
        Ok::<_, String>(end)
    };
    let with = once(&mut look)?.success();
    look.with_change = Some(with);
    if !with {
        look.verdict = BROKEN.into();
        look.verdict.push_str(&match missing {
            Some(why) => format!(" It has no node_modules: {why}."),
            None => " It has only what git has: no .env, no build output.".into(),
        });
        return Ok(look);
    }
    // Python and others tell files apart by the second they were written and
    // their size: one written in the same second would count as unchanged.
    while began.elapsed() < Duration::from_millis(2100) {
        std::thread::sleep(Duration::from_millis(50));
    }
    stopped()?;
    put(&mut g, &copy, &bare)?;
    stopped()?;
    let first = look.output.clone();
    let end = once(&mut look)?;
    // What a run that passed said too is no reason for this one to fail.
    let first: std::collections::HashSet<&str> = first.lines().collect();
    let new = look.output.lines().filter(|l| !first.contains(l));
    let new = new.collect::<Vec<_>>().join("\n");
    let gone = new_files(&g, &prefix, ask)?;
    let base = |f: &String| f.rsplit('/').next().unwrap_or(f).to_string();
    let clear = gone.is_empty() || (compared(&new) && !gone.iter().any(|f| new.contains(&base(f))));
    let (without, verdict) = match end.success() {
        true => (Some(true), NOTHING.to_string()),
        false => match failed(end.code(), &new) {
            Some(true) if clear => (Some(false), NOTICED.into()),
            Some(true) => (
                None,
                format!(
                    "The tests pass with the change and fail without it. But without it new files \
                     are missing too ({}), and a test can fail for that alone. So nobody can tell \
                     whether they would notice a mistake. Look at the output.",
                    crate::staying::few(&gone)
                ),
            ),
            // Neither yes nor no.
            Some(false) => (None, NOT_STARTED.into()),
            None => (None, UNSURE.into()),
        },
    };
    look.without_change = without;
    look.verdict = verdict;
    Ok(look)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Run;
    use crate::snap::tests::{git, repo, shelf};
    use std::fs::{read_to_string, write};

    #[test]
    fn the_last_words_of_a_command_are_waited_for() {
        /// A pipe that is read late, as on a busy machine.
        struct Slow(&'static [u8], Duration);
        impl Read for Slow {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(if self.0.is_empty() {
                    self.1
                } else {
                    Duration::from_millis(300)
                });
                std::mem::take(&mut self.0).read(buf)
            }
        }
        for stays in [0, 30] {
            let (said, t) = (Said::default(), Instant::now());
            said.listen(Slow(b"the tests fail", Duration::from_secs(stays)));
            assert_eq!(said.at_end(KEPT), "the tests fail");
            assert!(t.elapsed() < Duration::from_secs(15));
        }
    }

    fn sh(at: &Path, prefix: &str, cmd: &str) -> Result<Command> {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("C:/Program Files/Git/bin/sh.exe");
            if !Path::new("C:/Program Files/Git/bin/sh.exe").exists() {
                c = Command::new("sh");
            }
            c
        } else {
            Command::new("sh")
        };
        c.args(["-c", cmd]).current_dir(at.join(prefix));
        Ok(c)
    }

    fn go(dir: &Path, code: Vec<Edit>, cmd: &str) -> Result<Look> {
        let ask = Ask {
            old: git(dir, &["rev-parse", "HEAD^{tree}"]),
            new: snap::now(dir, &shelf(dir)).unwrap(),
            code,
            command: cmd.into(),
        };
        let stop = AtomicBool::new(false);
        let sandbox = |at: &Path, p: &str| sh(at, p, cmd);
        let long = Duration::from_secs(60);
        prove(dir, &shelf(dir), &ask, long, &stop, &sandbox, &mut |_| {})
    }

    fn code(p: &str) -> Vec<Edit> {
        vec![Edit {
            path: p.into(),
            ..Edit::default()
        }]
    }

    #[test]
    fn tests_that_need_the_change_and_tests_that_do_not() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "fixed\n").unwrap();
        let test = "grep -q fixed a.txt || { echo '3 passed, 1 failed'; exit 1; }\n";
        write(dir.join("test.sh"), test).unwrap();
        let status = git(&dir, &["status", "--porcelain"]);
        let l = go(&dir, code("a.txt"), "echo hello; sh test.sh").unwrap();
        assert_eq!((l.with_change, l.without_change), (Some(true), Some(false)));
        assert_eq!(l.verdict, NOTICED);
        assert!(l.output.contains("hello"));

        write(dir.join("test.sh"), "test -f a.txt\n").unwrap();
        let l = go(&dir, code("a.txt"), "sh test.sh").unwrap();
        assert_eq!((l.with_change, l.without_change), (Some(true), Some(true)));
        assert_eq!(l.verdict, NOTHING);

        let l = go(&dir, code("a.txt"), "exit 3").unwrap();
        assert_eq!((l.with_change, l.without_change), (Some(false), None));
        assert!(l.verdict.starts_with(BROKEN));
        assert_eq!(git(&dir, &["status", "--porcelain"]), status);
        assert!(go(&dir, code("nope.txt"), "true").is_err());
    }

    #[test]
    fn tests_that_could_not_start_noticed_nothing() {
        // Only a new helper is missing: no test ran.
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "fixed\n").unwrap();
        write(dir.join("helper.sh"), "true\n").unwrap();
        write(dir.join("test.sh"), "cat helper.sh && echo 1 passed\n").unwrap();
        let l = go(&dir, code("helper.sh"), "sh test.sh").unwrap();
        assert_eq!((l.with_change, l.without_change), (Some(true), None));
        assert_eq!(l.verdict, NOT_STARTED, "{}", l.output);
        // Nothing says why it failed.
        let l = go(&dir, code("helper.sh"), "test -f helper.sh").unwrap();
        assert_eq!((l.with_change, l.without_change), (Some(true), None));
        assert_eq!(l.verdict, UNSURE);
        // The run that passed said the same.
        let cmd = "echo 'x: No such file or directory'; test -f helper.sh";
        let l = go(&dir, code("helper.sh"), cmd).unwrap();
        assert_eq!(l.verdict, UNSURE);
    }

    #[test]
    fn a_missing_new_file_is_no_proof() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "fixed\n").unwrap();
        write(dir.join("app.json"), "{}\n").unwrap();
        let mut both = code("app.json");
        both.extend(code("a.txt"));
        // It broke on the setting, before it looked at anything.
        let run = |edits: Vec<Edit>, says: &str| {
            let cmd = format!("test -f app.json && grep -q fixed a.txt || {{ {says}; exit 1; }}");
            go(&dir, edits, &cmd).unwrap()
        };
        let l = run(both.clone(), "echo 'Tests: 1 failed'");
        assert_eq!((l.with_change, l.without_change), (Some(true), None));
        assert!(l.verdict.contains("app.json"), "{}", l.verdict);
        // One that compared something, and one where nothing is missing.
        let l = run(
            both.clone(),
            "echo 'Expected: 1 Received: 2'; echo 'Tests: 1 failed'",
        );
        assert_eq!((l.without_change, &l.verdict[..]), (Some(false), NOTICED));
        let l = run(both, "echo 'assert app.json'; echo 'Tests: 1 failed'");
        assert_eq!(l.without_change, None);
        let l = run(code("a.txt"), "echo 'Tests: 1 failed'");
        assert_eq!((l.without_change, &l.verdict[..]), (Some(false), NOTICED));
    }

    #[test]
    fn what_test_programs_print() {
        for (said, want) in [
            (
                "test result: FAILED. 3 passed; 1 failed; 0 ignored",
                Some(true),
            ),
            ("==== 1 failed, 4 passed in 0.12s ====", Some(true)),
            ("Tests:       1 failed, 3 passed, 4 total", Some(true)),
            ("--- FAIL: TestAdd (0.00s)\nFAIL\texample.com/x", Some(true)),
            ("  3 passing\n  1 failing", Some(true)),
            ("5 examples, 1 failure", Some(true)),
            ("FAILED (failures=2)", Some(true)),
            ("Tests run: 5, Failures: 1, Errors: 0", Some(true)),
            ("# pass 2\n# fail 1", Some(true)),
            ("  1 test failed", Some(true)),
            // Nothing ran.
            (
                "error[E0432]: unresolved import\nerror: could not compile `x`",
                Some(false),
            ),
            ("Error: Cannot find module './helper'", Some(false)),
            (
                "Test suite failed to run\nTest Suites: 1 failed, 1 total\nTests: 0 total",
                Some(false),
            ),
            (
                "==== 1 error in 0.10s ====\nE   ModuleNotFoundError: No module",
                Some(false),
            ),
            ("FAIL\texample.com/x [build failed]", Some(false)),
            // Nobody can tell.
            ("", None),
            ("boom", None),
            ("1 failed\nModuleNotFoundError: No module named 'x'", None),
            ("test result: ok. 3 passed; 0 failed; 2 ignored", None),
        ] {
            assert_eq!(failed(Some(1), said), want, "{said}");
        }
        assert_eq!(failed(Some(127), "x"), Some(false));
    }

    #[test]
    fn what_the_first_run_changed_is_put_back_and_the_folder_is_not_touched() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "fixed\n").unwrap();
        write(dir.join("new.txt"), "new\n").unwrap();
        // The first run breaks a file that both have, and notes what it saw.
        let cmd = "cat a.txt b.txt; test \"$(cat b.txt)\" = x && echo broken > b.txt";
        let mut both = code("a.txt");
        both.extend(code("new.txt"));
        let l = go(&dir, both, &format!("{cmd}; ls; test ! -f second")).unwrap();
        assert!(l.output.contains("one\ntwo\nthree\nx"), "{}", l.output);
        assert!(!l.output.contains("new.txt"), "{}", l.output);
        assert_eq!(read_to_string(dir.join("b.txt")).unwrap(), "x\n");
    }

    #[test]
    fn only_some_lines_can_be_the_code() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "ONE\ntwo\nTHREE\n").unwrap();
        let mut e = code("a.txt");
        e[0].runs = Some(vec![Run {
            old: (1, 1),
            new: (1, 1),
        }]);
        let l = go(&dir, e, "cat a.txt").unwrap();
        assert_eq!(l.output, "one\ntwo\nTHREE\n");
    }

    #[test]
    fn installed_packages_come_along() {
        let (_t, dir) = repo();
        std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        write(dir.join("node_modules/x/i.js"), "x\n").unwrap();
        write(dir.join("a.txt"), "fixed\n").unwrap();
        let cmd = "cat node_modules/x/i.js && echo y > node_modules/x/i.js";
        let l = go(&dir, code("a.txt"), cmd).unwrap();
        assert_eq!(l.with_change, Some(true), "{}", l.output);
        let mine = read_to_string(dir.join("node_modules/x/i.js")).unwrap();
        assert_eq!(mine, "x\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_package_leads_into_the_copy() {
        use std::os::unix::fs::symlink;
        let (_t, dir) = repo();
        std::fs::create_dir_all(dir.join("node_modules")).unwrap();
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        write(dir.join("lib/x"), "new\n").unwrap();
        symlink(dir.join("lib"), dir.join("node_modules/whole")).unwrap();
        symlink("../lib", dir.join("node_modules/near")).unwrap();
        let cmd = "cat node_modules/whole/x node_modules/near/x || echo gone";
        let l = go(&dir, code("lib/x"), cmd).unwrap();
        assert_eq!(l.with_change, Some(true));
        assert!(l.output.contains("gone"), "{}", l.output);
        // One that leads out isn't copied, and that is said.
        symlink("/etc", dir.join("node_modules/out")).unwrap();
        let l = go(&dir, code("lib/x"), "false").unwrap();
        assert!(l.verdict.contains("no node_modules"), "{}", l.verdict);
    }

    #[test]
    fn it_ends_when_told_and_when_it_takes_too_long() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "fixed\n").unwrap();
        let ask = Ask {
            old: git(&dir, &["rev-parse", "HEAD^{tree}"]),
            new: snap::now(&dir, &shelf(&dir)).unwrap(),
            code: code("a.txt"),
            command: String::new(),
        };
        let place = Mutex::new(PathBuf::new());
        let sandbox = |at: &Path, p: &str| {
            *lock(&place) = at.to_path_buf();
            sh(at, p, "sleep 30")
        };
        let stop = AtomicBool::new(false);
        let t = Instant::now();
        let short = Duration::from_millis(300);
        let e = prove(
            &dir,
            &shelf(&dir),
            &ask,
            short,
            &stop,
            &sandbox,
            &mut |_| {},
        );
        assert!(e.unwrap_err().contains("longer than"));
        assert!(!lock(&place).exists(), "the copy is still there");
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                stop.store(true, Ordering::Relaxed);
            });
            let long = Duration::from_secs(60);
            let e = prove(&dir, &shelf(&dir), &ask, long, &stop, &sandbox, &mut |_| {});
            assert_eq!(e.unwrap_err(), STOPPED);
        });
        assert!(!lock(&place).exists());
        assert!(t.elapsed() < Duration::from_secs(25));
    }
}
