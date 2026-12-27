//! Do the tests notice when the change is missing? Which part of the changes
//! are tests is decided here, by plain rules on the paths and, in Rust, on
//! `#[cfg(test)]` modules. Where that is unclear it says so and runs nothing.
//! The two runs are `mellifer_keep::prove`, in the sandbox a goal's proof has.
//!
//! Such a check and a second look ([`crate::second_look`]) take a while, so
//! they are jobs that the app follows with `review.proof`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mellifer_core::{BoxHost, Id};
use mellifer_keep::edit::{Edit, Run, text as edits_text};
use mellifer_keep::files::Reply;
use mellifer_keep::link::{self, Stop, Trouble};
use mellifer_keep::prove::{self as keep, Ask, Look};
use mellifer_protocol::review::{
    FileState, ProofLook, ProofParams, ProveParams, Review, ReviewFile, ReviewOf, ReviewParams,
    Since,
};

use crate::acts::{self, blocking, shown};
use crate::review::{Pinned, pinned};
use crate::{Daemon, Error, Result, Stopper, box_files, merge};

/// How long an ended one can still be asked about.
const REMEMBER: Duration = Duration::from_secs(3600);
/// The longest wait for news.
const WAIT: Duration = Duration::from_secs(20);

// ------------------------------------------------------------------- jobs

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    Proof,
    SecondLook,
}

pub(crate) struct Job {
    of: (ReviewOf, What),
    now: Mutex<ProofLook>,
    changed: tokio::sync::Notify,
    pub stopped: AtomicBool,
    /// Ends the agent, or the connection to the box.
    stopper: Mutex<Option<Stopper>>,
    link: Arc<Stop>,
    ended: Mutex<Option<Instant>>,
}

#[derive(Default)]
pub(crate) struct Jobs {
    next: AtomicU64,
    all: Mutex<BTreeMap<u64, Arc<Job>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Job {
    pub fn update(&self, f: impl FnOnce(&mut ProofLook)) {
        let mut l = lock(&self.now);
        f(&mut l);
        l.step += 1;
        drop(l);
        self.changed.notify_waiters();
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(s) = &*lock(&self.stopper) {
            s.stop();
        }
    }

    pub fn set_stopper(&self, s: Stopper) {
        let mut now = lock(&self.stopper);
        if self.stopped.load(Ordering::SeqCst) {
            s.stop();
        }
        *now = Some(s);
    }

    fn look(&self) -> ProofLook {
        lock(&self.now).clone()
    }
}

/// Start `work`, unless the same is going on already: then that one is it.
pub(crate) fn start<F>(
    d: &Daemon,
    of: ReviewOf,
    what: What,
    work: impl FnOnce(Arc<Job>) -> F,
) -> ProofLook
where
    F: Future<Output = std::result::Result<String, String>> + Send + 'static,
{
    let mut all = lock(&d.inner.jobs.all);
    all.retain(|_, j| lock(&j.ended).is_none_or(|t| t.elapsed() < REMEMBER));
    let mut going = all.values().filter(|j| j.of == (of, what));
    if let Some(j) = going.find(|j| lock(&j.ended).is_none()) {
        return j.look();
    }
    let id = d.inner.jobs.next.fetch_add(1, Ordering::SeqCst) + 1;
    let first = ProofLook {
        id,
        running: true,
        step: 1,
        ..ProofLook::default()
    };
    let job = Arc::new(Job {
        of: (of, what),
        now: Mutex::new(first.clone()),
        changed: Default::default(),
        stopped: AtomicBool::new(false),
        stopper: Mutex::new(None),
        link: Arc::default(),
        ended: Mutex::new(None),
    });
    all.insert(id, job.clone());
    drop(all);
    let work = work(job.clone());
    let d = d.clone();
    tokio::spawn(async move {
        // In a task of its own, so that it ends even if this one panics.
        let r = tokio::spawn(work).await;
        let r = r.unwrap_or_else(|_| Err("It broke off. Try it again.".into()));
        *lock(&job.ended) = Some(Instant::now());
        let stopped = job.stopped.load(Ordering::SeqCst);
        job.update(|l| {
            l.running = false;
            match r {
                Ok(v) => l.verdict = v,
                Err(_) if stopped => l.verdict = keep::STOPPED.into(),
                Err(e) => l.error = Some(shown(&e, 2000).trim().to_string()),
            }
        });
        d.wake();
    });
    first
}

/// How it goes. Answers when there is something new.
pub async fn follow(d: &Daemon, p: ProofParams) -> Result<ProofLook> {
    let job = lock(&d.inner.jobs.all).get(&p.id).cloned();
    let job = job.ok_or_else(|| Error::Invalid("Nobody knows of this check any more.".into()))?;
    if p.stop {
        job.stop();
    }
    let until = tokio::time::Instant::now() + WAIT;
    loop {
        let news = job.changed.notified();
        let l = job.look();
        if l.step != p.seen || tokio::time::timeout_at(until, news).await.is_err() {
            return Ok(l);
        }
    }
}

pub(crate) fn stop_all(d: &Daemon) {
    for j in lock(&d.inner.jobs.all).values() {
        if lock(&j.ended).is_none() {
            j.stop();
        }
    }
}

pub(crate) fn running(d: &Daemon) -> usize {
    let all = lock(&d.inner.jobs.all);
    all.values().filter(|j| lock(&j.ended).is_none()).count()
}

/// The changes as they are now.
pub(crate) async fn now(d: &Daemon, of: ReviewOf, since: Since) -> Result<Pinned> {
    for _ in 0..5 {
        let p = ReviewParams {
            of,
            since,
            ignore_space: false,
            seen: None,
            wait: 0,
        };
        let r = crate::review::look(d, p).await?;
        if r.files.is_empty() {
            let why = r.note.unwrap_or_else(|| "There are no changes.".into());
            return Err(Error::Invalid(why));
        }
        // Somebody may be writing.
        if let Some(p) = pinned(d, of, since, false, &r.version).await? {
            return Ok(p);
        }
    }
    Err(Error::Invalid(
        "The files keep changing. Try again when nobody works on them.".into(),
    ))
}

/// The folder the changes are in, and its box.
pub(crate) fn folder(d: &Daemon, of: ReviewOf) -> Result<(PathBuf, Option<BoxHost>)> {
    match of {
        ReviewOf::Session(id) => {
            let (p, h) = acts::project_of(d, id)?;
            Ok((p.path.into(), h))
        }
        ReviewOf::Goal(id) => Ok((d.db(|s| s.crew(s.goal(id)?.crew_id))?.repo, None)),
    }
}

// ----------------------------------------------------------- tests or code

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Test,
    Code,
    /// Stays as it is both times: what is installed, and what no test runs.
    Neither,
    Unclear,
}

/// The words in a name: `UserServiceTest` has three.
fn words(name: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![String::new()];
    let mut small = false;
    for c in name.chars() {
        if !c.is_alphanumeric() || (c.is_uppercase() && small) {
            out.push(String::new());
        }
        small = c.is_lowercase() || c.is_ascii_digit();
        if c.is_alphanumeric()
            && let Some(w) = out.last_mut()
        {
            w.extend(c.to_lowercase());
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

fn kind(path: &str, generated: bool) -> Kind {
    const DIRS: [&str; 10] = [
        "test",
        "tests",
        "__tests__",
        "spec",
        "specs",
        "e2e",
        "testdata",
        "test_data",
        "__snapshots__",
        "__mocks__",
    ];
    const HINTS: [&str; 10] = [
        "test", "tests", "testing", "spec", "specs", "mock", "mocks", "fixture", "fixtures", "stub",
    ];
    /// What is installed. Taking it back would need a download.
    const INSTALLED: [&str; 16] = [
        "cargo.toml",
        "package.json",
        "go.mod",
        "go.sum",
        "pyproject.toml",
        "requirements.txt",
        "gemfile",
        "composer.json",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "pnpm-workspace.yaml",
        "pipfile",
        "setup.cfg",
        "package.swift",
    ];
    const PROSE: [&str; 10] = [
        "md", "mdx", "rst", "adoc", "png", "jpg", "jpeg", "gif", "svg", "ico",
    ];
    let mut dirs: Vec<String> = path.split('/').map(str::to_lowercase).collect();
    let name = path.rsplit('/').next().unwrap_or(path);
    let small = dirs.pop().unwrap_or_default();
    let (stem, end) = small.rsplit_once('.').unwrap_or((&small, ""));
    if dirs.iter().any(|d| DIRS.contains(&d.as_str())) {
        return Kind::Test;
    }
    if generated || INSTALLED.contains(&small.as_str()) || PROSE.contains(&end) {
        return Kind::Neither;
    }
    let ends = |s: &[&str]| s.iter().any(|s| stem.ends_with(s));
    let camel = name.rsplit_once('.').map_or(name, |(s, _)| s);
    if ends(&[
        "_test", "_tests", ".test", ".tests", ".spec", "_spec", "-test", "-spec",
    ]) || stem.starts_with("test_")
        || ["conftest", "tests", "test"].contains(&stem)
        || end == "snap"
        || ["Test", "Tests", "Spec", "TestCase"].iter().any(|s| {
            camel
                .strip_suffix(s)
                .is_some_and(|b| b.ends_with(|c: char| c.is_lowercase() || c.is_ascii_digit()))
        })
    {
        return Kind::Test;
    }
    let all = dirs.iter().flat_map(|d| words(d)).chain(words(name));
    match all.into_iter().any(|w| HINTS.contains(&w.as_str())) {
        true => Kind::Unclear,
        false => Kind::Code,
    }
}

/// Lines, from 1, of the test modules in a Rust file. `None`: it has tests
/// that aren't in one, or one that can't be followed.
fn rust_tests(text: &str) -> Option<Vec<(u32, u32)>> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end()).collect();
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut n = 0;
    while n < lines.len() {
        let l = lines[n];
        if l == "#[cfg(test)]" {
            let from = n;
            n += 1;
            while lines.get(n).is_some_and(|l| l.starts_with("#[")) {
                n += 1;
            }
            let head = lines.get(n)?;
            // One line each: `mod tests;`, `use x;`.
            if !head.ends_with(';') && !head.ends_with("{}") {
                if !head.contains("mod ") || !head.ends_with('{') {
                    return None;
                }
                n += lines[n..].iter().position(|l| *l == "}")?;
            }
            out.push((from as u32 + 1, n as u32 + 1));
        } else {
            let t = l.trim_start();
            if t.starts_with("#[test]") || t.starts_with("#[tokio::test") {
                return None;
            }
        }
        n += 1;
    }
    Some(out)
}

/// The changes of a Rust file without those in its test modules. `None`: not
/// to be told apart.
fn rust_code(f: &ReviewFile, new: &str) -> Option<(Option<Edit>, bool)> {
    let whole = |tests| {
        let e = Edit {
            path: f.path.clone(),
            was: f.was.clone(),
            runs: None,
        };
        Some((Some(e), tests))
    };
    if f.state == FileState::Deleted {
        return whole(false);
    }
    let tests = rust_tests(new)?;
    if tests.is_empty() {
        return whole(false);
    }
    if f.left_out > 0 || f.binary {
        return None;
    }
    let mut code: Vec<Run> = Vec::new();
    let mut some = false;
    for r in f.hunks.iter().flat_map(acts::runs) {
        let (from, to) = match r.new {
            // Lines went away before this one.
            (at, 0) => (at.saturating_sub(1), at),
            (at, n) => (at, at + n - 1),
        };
        let inside = |l: u32| tests.iter().any(|(a, b)| (*a..=*b).contains(&l));
        match (from..=to).filter(|l| inside(*l)).count() as u32 {
            0 => code.push(r),
            n if n == to - from + 1 => some = true,
            // The end of the code and the begin of the tests.
            _ if r.new.1 == 0 => code.push(r),
            _ => return None,
        }
    }
    let e = (!code.is_empty()).then(|| Edit {
        path: f.path.clone(),
        was: f.was.clone(),
        runs: Some(code),
    });
    Some((e, some))
}

/// The changes that are code, and whether there are tests among the rest.
#[derive(Debug, Default, PartialEq)]
struct Split {
    code: Vec<Edit>,
    tests: bool,
    unclear: Vec<String>,
    /// Rust files, to be looked into.
    rust: Vec<String>,
}

fn split(r: &Review) -> Split {
    let mut s = Split::default();
    for f in &r.files {
        let k = kind(&f.path, f.generated);
        let was = f.was.as_deref().map(|w| kind(w, f.generated));
        if was.is_some_and(|w| w != k) {
            s.unclear.push(f.path.clone());
            continue;
        }
        match k {
            Kind::Test => s.tests = true,
            Kind::Neither => {}
            Kind::Unclear => s.unclear.push(f.path.clone()),
            Kind::Code if f.path.ends_with(".rs") => s.rust.push(f.path.clone()),
            Kind::Code => s.code.push(Edit {
                path: f.path.clone(),
                was: f.was.clone(),
                runs: None,
            }),
        }
    }
    s
}

/// A file as the review has it.
async fn file_at(
    d: &Daemon,
    host: Option<&BoxHost>,
    dir: &std::path::Path,
    tree: &str,
    path: &str,
) -> std::result::Result<Option<String>, String> {
    let (dir, tree, path) = (dir.to_path_buf(), tree.to_string(), path.to_string());
    let shelf = crate::snapshots::shelf(d);
    let raw = match host {
        None => blocking(move || mellifer_keep::look::text(&dir, &shelf, &tree, &path)).await?,
        Some(h) => {
            let dir = dir.to_string_lossy().into_owned();
            let args = vec!["show".into(), dir, tree, path];
            let r = box_files::call(d, h, "files", args, Vec::new(), Arc::default(), |r| {
                let b = r.rest(mellifer_keep::look::MAX_TEXT as u64)?;
                Ok((r.word(0) == "text").then_some(b))
            });
            r.await.map_err(|t| box_files::words(h, t))?
        }
    };
    Ok(raw.map(|b| String::from_utf8_lossy(&b).into_owned()))
}

fn names(all: &[String]) -> String {
    let more = all.len().saturating_sub(3);
    let mut t = all[..all.len() - more].join(", ");
    if more > 0 {
        t.push_str(&format!(" and {more} more"));
    }
    t
}

// --------------------------------------------------------------- the check

pub async fn prove(d: &Daemon, p: ProveParams) -> Result<ProofLook> {
    let command = p.command.trim().to_string();
    if command.is_empty() {
        return Err(Error::Invalid("Say which command runs the tests.".into()));
    }
    if command.contains('\0') {
        return Err(Error::Invalid("This command can't be run.".into()));
    }
    let (dir, host) = folder(d, p.review)?;
    let d2 = d.clone();
    Ok(start(d, p.review, What::Proof, move |job| async move {
        run(&d2, p, command, dir, host, job).await
    }))
}

async fn run(
    d: &Daemon,
    p: ProveParams,
    command: String,
    dir: PathBuf,
    host: Option<BoxHost>,
    job: Arc<Job>,
) -> std::result::Result<String, String> {
    let at = now(d, p.review, p.since).await.map_err(|e| e.to_string())?;
    let mut s = split(&at.review);
    for path in std::mem::take(&mut s.rust) {
        let Some(f) = at.review.files.iter().find(|f| f.path == path) else {
            continue;
        };
        let text = file_at(d, host.as_ref(), &dir, &at.new, &path).await?;
        match rust_code(f, &text.unwrap_or_default()) {
            Some((code, tests)) => {
                s.code.extend(code);
                s.tests |= tests;
            }
            None => s.unclear.push(path),
        }
    }
    if !s.unclear.is_empty() {
        return Err(format!(
            "It isn't clear what is a test and what is code in {}. So nothing was run: the \
             answer would be a guess.",
            names(&s.unclear)
        ));
    }
    if s.code.is_empty() {
        return Err(match s.tests {
            true => "Only tests were changed, so there is no code to leave out.".into(),
            false => "No code was changed that tests could notice.".into(),
        });
    }
    let ask = Ask {
        old: at.old,
        new: at.new,
        code: s.code,
        command,
    };
    let job2 = job.clone();
    let tell = move |l: &Look| {
        job2.update(|p| {
            p.with_change = l.with_change;
            p.without_change = l.without_change;
            p.output = shown(&merge::redact(&l.output), 16_000);
        });
    };
    let look = match host {
        None => here(d, dir, ask, job.clone(), tell.clone()).await?,
        Some(h) => there(d, &h, dir, ask, job.clone(), tell.clone()).await?,
    };
    tell(&look);
    let mut verdict = shown(&look.verdict, 1000).trim().to_string();
    if !s.tests && look.with_change == Some(true) {
        verdict = format!("No test was changed. {verdict}");
    }
    Ok(verdict)
}

async fn here(
    d: &Daemon,
    dir: PathBuf,
    ask: Ask,
    job: Arc<Job>,
    mut tell: impl FnMut(&Look) + Send + 'static,
) -> std::result::Result<Look, String> {
    let d = d.clone();
    let shelf = crate::snapshots::shelf(&d);
    let rt = tokio::runtime::Handle::current();
    blocking(move || {
        // tokio's command wants to know its runtime.
        let _in = rt.enter();
        let sandbox = |at: &std::path::Path, prefix: &str| {
            // bubblewrap always starts in the copy itself.
            let cmd = match cfg!(target_os = "linux") {
                true => mellifer_keep::review::in_folder(prefix, &ask.command),
                false => ask.command.clone(),
            };
            let mut c = merge::sandboxed(&d, &dir, at, &cmd)?;
            if !cfg!(target_os = "linux") {
                c.current_dir(at.join(prefix));
            }
            Ok(c.into_std())
        };
        keep::prove(
            &dir,
            &shelf,
            &ask,
            keep::LIMIT,
            &job.stopped,
            &sandbox,
            &mut tell,
        )
    })
    .await
}

async fn there(
    d: &Daemon,
    host: &BoxHost,
    dir: PathBuf,
    ask: Ask,
    job: Arc<Job>,
    mut tell: impl FnMut(&Look) + Send + 'static,
) -> std::result::Result<Look, String> {
    let ssh = box_files::ssh(d, host, false);
    let h = host.clone();
    blocking(move || {
        let dir = dir.to_string_lossy().into_owned();
        let args = ["review", "prove", &dir, &ask.old, &ask.new];
        let text = format!("{}\0{}", ask.command, edits_text(&ask.code));
        let input = mellifer_keep::review::asked(&text);
        let ended = Arc::new(AtomicBool::new(false));
        let r = link::talk(
            &link::helper_dir(),
            &ssh,
            &args,
            &job.link,
            |mut to, from| {
                use std::io::Write;
                let _ = to.write_all(&input).and_then(|()| to.flush());
                let (job, ended) = (job.clone(), ended.clone());
                std::thread::spawn(move || hold(to, &job, &ended));
                let mut r = Reply::open(from)?;
                let mut last = None;
                // Each piece is the whole state.
                while let Some(p) = r.piece()? {
                    if let Some(l) = mellifer_keep::review::read_look(&String::from_utf8_lossy(&p))
                    {
                        tell(&l);
                        last = Some(l);
                    }
                }
                last.ok_or_else(|| std::io::Error::other("the box gave no sensible answer"))
            },
        );
        ended.store(true, Ordering::SeqCst);
        r.map_err(|t| match t {
            Trouble::Said(s) => s,
            t => box_files::words(&h, t),
        })
    })
    .await
}

/// Keep `to` open while the box works. When it closes, the box stops and
/// removes its copy.
fn hold(to: std::process::ChildStdin, job: &Job, ended: &AtomicBool) {
    let done = |f: &AtomicBool| f.load(Ordering::SeqCst);
    let nap = || std::thread::sleep(Duration::from_millis(100));
    while !done(&job.stopped) && !done(ended) {
        nap();
    }
    drop(to);
    for _ in 0..100 {
        if done(ended) {
            return;
        }
        nap();
    }
    // No answer to that either.
    job.link.stop();
}

/// For a sentence about the chat or goal.
pub(crate) fn of_id(of: ReviewOf) -> Id {
    match of {
        ReviewOf::Session(id) | ReviewOf::Goal(id) => id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_protocol::review::{DiffLine, Hunk, LineKind};

    #[test]
    fn tests_by_their_path() {
        for (path, want) in [
            ("src/cart.ts", Kind::Code),
            ("src/cart.test.ts", Kind::Test),
            ("src/__tests__/cart.ts", Kind::Test),
            ("tests/common/mod.rs", Kind::Test),
            ("pkg/cart_test.go", Kind::Test),
            ("test_cart.py", Kind::Test),
            ("app/conftest.py", Kind::Test),
            ("src/main/java/CartTest.java", Kind::Test),
            ("src/main/java/Contest.java", Kind::Code),
            ("src/latest.js", Kind::Code),
            ("src/inspector.rs", Kind::Code),
            ("lib/testing/run.js", Kind::Unclear),
            ("src/mockServer.ts", Kind::Unclear),
            ("fixtures/a.json", Kind::Unclear),
            ("Cargo.toml", Kind::Neither),
            ("docs/spec.md", Kind::Neither),
        ] {
            assert_eq!(kind(path, false), want, "{path}");
        }
        assert_eq!(kind("dist/a.js", true), Kind::Neither);
    }

    const RUST: &str = "pub fn a() -> u8 {\n    2\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn t() {\n        assert_eq!(a(), 2);\n    }\n}\n";

    #[test]
    fn test_modules_in_rust() {
        assert_eq!(rust_tests(RUST), Some(vec![(5, 13)]));
        assert_eq!(rust_tests("fn a() {}\n"), Some(vec![]));
        assert_eq!(
            rust_tests("#[cfg(test)]\nmod tests;\nfn b() {}\n"),
            Some(vec![(1, 2)])
        );
        assert_eq!(rust_tests("#[test]\nfn a() {}\n"), None);
        assert_eq!(rust_tests("#[cfg(test)]\nmod tests {\n"), None);
        assert_eq!(rust_tests("#[cfg(test)]\nfn help() {\n}\n"), None);
    }

    fn rust_file(lines: &[(u32, &str)]) -> ReviewFile {
        // Hunks of one changed line each: its number is the same on both sides.
        let hunk = |(at, _): &(u32, &str)| {
            let line = |kind, old, new| DiffLine {
                kind,
                old,
                new,
                ..DiffLine::default()
            };
            Hunk {
                id: at.to_string(),
                old_start: *at,
                new_start: *at,
                lines: vec![
                    line(LineKind::Removed, Some(*at), None),
                    line(LineKind::Added, None, Some(*at)),
                ],
                ..Hunk::default()
            }
        };
        ReviewFile {
            path: "src/a.rs".into(),
            hunks: lines.iter().map(hunk).collect(),
            ..ReviewFile::default()
        }
    }

    #[test]
    fn code_and_tests_in_one_file() {
        let f = rust_file(&[(2, "code"), (11, "test")]);
        let (code, tests) = rust_code(&f, RUST).unwrap();
        let runs = code.unwrap().runs.unwrap();
        assert!(tests && runs.len() == 1 && runs[0].new == (2, 1));
        let (code, tests) = rust_code(&rust_file(&[(11, "")]), RUST).unwrap();
        assert!(tests && code.is_none());
        let (code, tests) = rust_code(&f, "fn a() {}\n").unwrap();
        assert!(!tests && code.unwrap().runs.is_none());
        assert_eq!(rust_code(&f, "#[test]\nfn a() {}\n"), None);
    }

    #[test]
    fn what_can_not_be_told_apart_is_named() {
        let file = |path: &str, was: Option<&str>| ReviewFile {
            path: path.into(),
            was: was.map(String::from),
            ..ReviewFile::default()
        };
        let r = Review {
            files: vec![
                file("a.py", None),
                file("tests/x.py", None),
                file("tests/moved.py", Some("moved.py")),
                file("testing/y.py", None),
                file("b.rs", None),
            ],
            ..Review::default()
        };
        let s = split(&r);
        assert_eq!((s.code.len(), s.tests), (1, true));
        assert_eq!(s.unclear, ["tests/moved.py", "testing/y.py"]);
        assert_eq!(s.rust, ["b.rs"]);
        assert_eq!(
            names(&["a", "b", "c", "d", "e"].map(String::from)),
            "a, b, c and 2 more"
        );
    }
}
