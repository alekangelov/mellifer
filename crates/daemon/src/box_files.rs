//! Files of projects on boxes: what is there and what changed, reading and
//! saving one, and whole files on their way there or here.
//!
//! The work is done by Mellifer's helper on the box (`mellifer_keep::files`),
//! which also keeps every path inside the project. Where it doesn't run,
//! names and uploads go over plain ssh, and the rest says that it can't.
//!
//! A file on its way survives a lost connection: the next one goes on where
//! that one stopped. It gets its name only whole.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mellifer_core::remote::{printable, shell_quote};
use mellifer_core::{BoxHost, Id, Project};
use mellifer_keep::files::{self, MAX_DIFF, MAX_TEXT, Reply};
use mellifer_keep::link::{self, Stop, Trouble};
use mellifer_protocol::files::{
    ChangesParams, FileDiffParams, FileFetchParams, FileRead, FileReadParams, FileSaveParams,
    FileSaved, FileSendParams, FolderLook, Transfer, TransferParams,
};

use crate::{Daemon, Error, Result, boxes, catalog};

/// The longest wait for a change, in seconds.
const MAX_WAIT: u32 = 30;
/// A listing with its changes.
const MAX_LOOK: u64 = 32 << 20;
/// Tries in a row without a byte getting through.
const TRIES: u32 = 8;
/// How long an ended transfer can still be asked about.
const REMEMBER: Duration = Duration::from_secs(120);

/// ssh to `host`: the program, options and destination. `own`: not over a
/// shared connection that may be dead already.
pub(crate) fn ssh(d: &Daemon, host: &BoxHost, own: bool) -> Vec<String> {
    let mut v = vec![d.inner.cfg.ssh_bin.to_string_lossy().into_owned()];
    if own {
        v.extend(["-o".into(), "ControlPath=none".into()]);
    }
    v.extend(boxes::opts(d));
    v.push(host.destination.clone());
    v
}

/// The project's box. An error for one on this computer. Below zero it is a
/// chat, see [`mellifer_protocol::files::of_chat`].
fn place(d: &Daemon, project: Id) -> Result<(Project, BoxHost)> {
    let (p, host) = d.db(|s| {
        let p = match project {
            ..0 => s.workplace(-project)?,
            _ => s.project(project)?,
        };
        let host = p.box_name.as_deref().map(|n| s.box_named(n)).transpose()?;
        Ok((p, host))
    })?;
    if host.is_none() && d.inner.always_on {
        // The user's own computer asks for what is on this one.
        return Ok((p, crate::homes::there::this_box()));
    }
    let host = host.ok_or_else(|| Error::Invalid("this project is on this computer".into()))?;
    boxes::checked(&host)?;
    Ok((p, host))
}

/// In words for the user.
pub(crate) fn words(host: &BoxHost, t: Trouble) -> String {
    match t {
        Trouble::Said(s) => printable(&s, 300),
        Trouble::Cut(s) => {
            let why = crate::connect::explained(&s).title;
            format!("{}: {}", host.name, printable(&why, 300))
        }
        Trouble::NoHelper(what) => format!(
            "Mellifer can't open files on {} ({}). A terminal there still works.",
            host.name,
            match what.as_str() {
                "" => "its helper doesn't run there".into(),
                w => format!("no helper for {}", printable(w, 60)),
            }
        ),
    }
}

/// Ask the helper on `host` and read its whole answer.
async fn ask<T: Send + 'static>(
    d: &Daemon,
    host: &BoxHost,
    args: Vec<String>,
    input: Vec<u8>,
    read: impl Fn(&mut Reply<std::process::ChildStdout>) -> io::Result<T> + Send + 'static,
) -> std::result::Result<T, Trouble> {
    ask_until(d, host, args, input, Arc::default(), read).await
}

/// Like [`ask`], until `stop` hangs up.
pub(crate) async fn ask_until<T: Send + 'static>(
    d: &Daemon,
    host: &BoxHost,
    args: Vec<String>,
    input: Vec<u8>,
    stop: Arc<Stop>,
    read: impl Fn(&mut Reply<std::process::ChildStdout>) -> io::Result<T> + Send + 'static,
) -> std::result::Result<T, Trouble> {
    call(d, host, "files", args, input, stop, read).await
}

/// The same for any `verb` of the helper that answers with a [`Reply`].
pub(crate) async fn call<T: Send + 'static>(
    d: &Daemon,
    host: &BoxHost,
    verb: &'static str,
    args: Vec<String>,
    input: Vec<u8>,
    stop: Arc<Stop>,
    read: impl Fn(&mut Reply<std::process::ChildStdout>) -> io::Result<T> + Send + 'static,
) -> std::result::Result<T, Trouble> {
    if d.inner.always_on && host.destination.is_empty() {
        let job = tokio::task::spawn_blocking(move || {
            crate::homes::there::helper(verb, &args, &input, read)
        });
        let ended = job.await;
        return ended.unwrap_or_else(|e| Err(Trouble::Said(e.to_string())));
    }
    let ssh = ssh(d, host, false);
    let job = tokio::task::spawn_blocking(move || {
        let args: Vec<&str> = [verb]
            .into_iter()
            .chain(args.iter().map(String::as_str))
            .collect();
        link::talk(&link::helper_dir(), &ssh, &args, &stop, |mut to, from| {
            // When this fails, the answer says why.
            let _ = to.write_all(&input);
            drop(to);
            read(&mut Reply::open(from)?)
        })
    });
    job.await
        .unwrap_or_else(|e| Err(Trouble::Said(e.to_string())))
}

fn words_of(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn split(list: &[u8]) -> Vec<String> {
    let names = list.split(|b| *b == 0).filter(|n| !n.is_empty());
    names
        .map(|n| String::from_utf8_lossy(n).into_owned())
        .collect()
}

/// The answer to `changes`: `look <version> <four sizes> <base>` and the lists.
fn look(r: &mut Reply<impl Read>) -> io::Result<FolderLook> {
    if r.word(0) == "same" {
        r.rest(0)?;
        return Ok(FolderLook {
            same: true,
            ..Default::default()
        });
    }
    let all = r.rest(MAX_LOOK)?;
    let mut left = &all[..];
    let mut next = |n: usize| {
        let size = usize::try_from(r.number(n)).unwrap_or(usize::MAX);
        let (a, b) = left
            .split_at_checked(size)
            .ok_or_else(|| io::Error::other("the box gave no sensible answer"))?;
        left = b;
        Ok::<_, io::Error>(a)
    };
    let (files, status, counts, new) = (next(2)?, next(3)?, next(4)?, next(5)?);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    Ok(FolderLook {
        version: r.word(1).into(),
        same: false,
        base: Some(r.word(6).to_string()).filter(|b| !b.is_empty()),
        files: split(files),
        status: text(status),
        counts: text(counts),
        new: split(new),
        note: Some(printable(&text(left), 300)).filter(|n| !n.is_empty()),
    })
}

/// The project's files and what changed in them.
pub async fn changes(d: &Daemon, p: ChangesParams) -> Result<FolderLook> {
    let (project, host) = place(d, p.project_id)?;
    let wait = p.wait.min(MAX_WAIT).to_string();
    let seen = p.seen.as_deref().unwrap_or("-");
    let args = words_of(&["changes", &project.path, seen, &wait]);
    ask(d, &host, args, Vec::new(), look)
        .await
        .map_err(|t| Error::Invalid(words(&host, t)))
}

/// The project's files, for mentioning them.
pub(crate) async fn names(d: &Daemon, project: &Project) -> Result<Vec<String>> {
    let (project, host) = place(d, project.id)?;
    let args = words_of(&["changes", &project.path, "-", "0"]);
    match ask(d, &host, args, Vec::new(), look).await {
        Ok(l) => {
            let all = [l.files, l.new].concat().join("\0");
            Ok(catalog::names(&all))
        }
        Err(Trouble::NoHelper(_)) => {
            let script = format!(
                "cd -- {} && git {}",
                shell_quote(&project.path),
                catalog::LS.join(" ")
            );
            let out = boxes::ssh_sh(d, &host, &script, Duration::from_secs(20)).await;
            if !out.ok() {
                return Err(boxes::fail_step(d, &host, "could not list files", &out));
            }
            Ok(catalog::names(&out.stdout))
        }
        Err(t) => Err(Error::Invalid(words(&host, t))),
    }
}

/// A file for the editor.
pub async fn read(d: &Daemon, p: FileReadParams) -> Result<FileRead> {
    let (project, host) = place(d, p.project_id)?;
    let wait = p.wait.min(MAX_WAIT).to_string();
    let seen = p.seen.as_deref().unwrap_or("-");
    let args = words_of(&["read", &project.path, &p.path, seen, &wait]);
    let r = ask(d, &host, args, Vec::new(), |r| {
        let raw = r.rest(MAX_TEXT)?;
        Ok(match r.word(0) {
            "same" => FileRead::Same,
            "gone" => FileRead::Gone,
            _ if raw.contains(&0) => return Err(io::Error::other("it is a binary file")),
            _ => FileRead::Text {
                version: r.word(1).into(),
                text: String::from_utf8(raw)
                    .map_err(|_| io::Error::other("it is not UTF-8 text"))?,
            },
        })
    });
    r.await.map_err(|t| Error::Invalid(words(&host, t)))
}

/// Save a file, unless somebody else changed it.
pub async fn save(d: &Daemon, p: FileSaveParams) -> Result<FileSaved> {
    let (project, host) = place(d, p.project_id)?;
    let expect = p.expect.as_deref().unwrap_or("any");
    let size = p.text.len().to_string();
    let args = words_of(&["save", &project.path, &p.path, expect, &size]);
    let mut again = true;
    loop {
        let r = ask(d, &host, args.clone(), p.text.clone().into(), |r| {
            r.rest(0)?;
            Ok(match r.word(0) {
                "ok" => FileSaved::Saved {
                    version: r.word(1).into(),
                },
                "gone" => FileSaved::Gone,
                _ => FileSaved::Changed,
            })
        });
        match r.await {
            Ok(s) => return Ok(s),
            // It may have been saved with only the answer lost: the same
            // question gets the right answer either way.
            Err(Trouble::Cut(_)) if again && expect != "any" => again = false,
            Err(t) => return Err(Error::Invalid(words(&host, t))),
        }
    }
}

/// What `git diff` says of one file.
pub async fn diff(d: &Daemon, p: FileDiffParams) -> Result<String> {
    let (project, host) = place(d, p.project_id)?;
    let args = words_of(&["diff", &project.path, &p.path]);
    ask(d, &host, args, Vec::new(), |r| {
        Ok(String::from_utf8_lossy(&r.rest(MAX_DIFF)?).into_owned())
    })
    .await
    .map_err(|t| Error::Invalid(words(&host, t)))
}

// --------------------------------------------------------------- transfers

/// One file on its way.
#[derive(Default)]
struct Job {
    now: Mutex<Transfer>,
    changed: tokio::sync::Notify,
    stop: Stop,
    ended: Mutex<Option<Instant>>,
}

#[derive(Default)]
pub struct Transfers {
    next: AtomicU64,
    all: Mutex<HashMap<u64, Arc<Job>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Transfers {
    pub(crate) fn running(&self) -> usize {
        let all = lock(&self.all);
        all.values().filter(|j| lock(&j.ended).is_none()).count()
    }
}

/// This computer's fault, not the connection's.
fn here(e: io::Error) -> io::Error {
    io::Error::other(e.to_string())
}

impl Job {
    fn update(&self, f: impl FnOnce(&mut Transfer)) {
        let mut t = lock(&self.now);
        f(&mut t);
        t.step += 1;
        drop(t);
        self.changed.notify_waiters();
    }

    fn at(&self, done: u64) {
        self.update(|t| {
            t.done = done;
            t.waiting = false;
        });
    }

    fn end(&self, r: std::result::Result<String, String>) {
        *lock(&self.ended) = Some(Instant::now());
        self.update(|t| match r {
            Ok(p) => t.path = Some(p),
            Err(e) => t.error = Some(e),
        });
    }

    /// Try until it is there, somebody stops it, or nothing gets through.
    fn keep_trying(
        &self,
        host: &BoxHost,
        mut go: impl FnMut() -> std::result::Result<String, Trouble>,
    ) -> std::result::Result<String, Trouble> {
        let (mut failed, mut best) = (0, 0);
        loop {
            let e = match go() {
                Err(Trouble::Cut(e)) => e,
                r => return r,
            };
            let done = lock(&self.now).done;
            if done > best {
                (failed, best) = (0, done);
            }
            failed += 1;
            // A box that never answered won't do so because it is asked again.
            if self.stop.asked() || failed > if best == 0 { 2 } else { TRIES } {
                return Err(Trouble::Cut(e));
            }
            eprintln!(
                "melliferd: a file to or from {} was cut: {}",
                host.name,
                printable(&e, 200)
            );
            // Before the first byte it may well give up soon.
            self.update(|t| t.waiting = best > 0);
            let until = Instant::now() + Duration::from_secs(1 << failed.min(4));
            while Instant::now() < until && !self.stop.asked() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Start `go` in a thread of its own. Returns how to ask about it.
fn start(
    d: &Daemon,
    name: String,
    total: u64,
    host: BoxHost,
    go: impl FnOnce(&Job) -> std::result::Result<String, Trouble> + Send + 'static,
) -> Result<Transfer> {
    let t = &d.inner.transfers;
    let id = t.next.fetch_add(1, Ordering::Relaxed) + 1;
    let job = Arc::new(Job::default());
    job.update(|t| (t.id, t.name, t.total) = (id, name, total));
    let first = lock(&job.now).clone();
    let mut all = lock(&t.all);
    all.retain(|_, j| lock(&j.ended).is_none_or(|at| at.elapsed() < REMEMBER));
    all.insert(id, job.clone());
    drop(all);
    std::thread::Builder::new()
        .name("mellifer-file".into())
        .spawn(move || {
            let r = go(&job).map_err(|t| words(&host, t));
            let stopped = job.stop.asked();
            job.end(r.map_err(|e| if stopped { "stopped".into() } else { e }));
        })?;
    Ok(first)
}

/// How a transfer goes. Answers when there is something new.
pub async fn follow(d: &Daemon, p: TransferParams) -> Result<Transfer> {
    let job = lock(&d.inner.transfers.all).get(&p.id).cloned();
    let job = job.ok_or_else(|| Error::Invalid("that file is not on its way".into()))?;
    let until = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let news = job.changed.notified();
        let t = lock(&job.now).clone();
        if t.step != p.seen || tokio::time::timeout_at(until, news).await.is_err() {
            return Ok(t);
        }
    }
}

pub fn cancel(d: &Daemon, id: u64) {
    if let Some(j) = lock(&d.inner.transfers.all).get(&id) {
        j.stop.stop();
    }
}

fn file_name(p: &str) -> String {
    let name = p.rsplit('/').next().unwrap_or(p);
    files::safe_name(name)
}

/// Send a file from this computer to the box's upload folder.
pub fn send(d: &Daemon, p: FileSendParams) -> Result<Transfer> {
    let host = d.db(|s| s.box_named(&p.box_name))?;
    boxes::checked(&host)?;
    let name = p.path.file_name().unwrap_or_default().to_string_lossy();
    let name = files::safe_name(&name);
    let bad = |why: &str| Error::Invalid(format!("{name}: {why}"));
    if files::is_login(&p.path) {
        return Err(bad("this is a sign-in, which Mellifer never reads"));
    }
    let meta = std::fs::metadata(&p.path).map_err(|e| bad(&e.to_string()))?;
    if !meta.is_file() {
        return Err(bad("only files can be sent, not folders"));
    }
    let mut file = File::open(&p.path).map_err(|e| bad(&e.to_string()))?;
    let ssh = ssh(d, &host, true);
    let was = Was::of(&file).map_err(|e| bad(&e.to_string()))?;
    let size = was.size;
    let id = boxes::held_id("up");
    start(d, name.clone(), size, host.clone(), move |job| {
        let r = job.keep_trying(&host, || put(&ssh, &id, &name, &mut file, was, job));
        let r = match r {
            Err(Trouble::NoHelper(_)) => put_plain(&ssh, &id, &name, &mut file, was, job),
            r => r,
        };
        if job.stop.asked() {
            // Half a file is of no use there.
            let args = ["files", "drop", &id];
            let all = Stop::default();
            let _ = link::talk(&link::helper_dir(), &ssh, &args, &all, |_, from| {
                Reply::open(from)?.rest(0)
            });
        }
        r.and_then(|path| {
            let mine = path.ends_with(&format!("/.mellifer/uploads/{id}/{name}"));
            match mine && path.starts_with('/') && !path.contains(char::is_control) {
                true => Ok(path),
                false => Err(Trouble::Said("the box gave no sensible answer".into())),
            }
        })
    })
}

/// The file as it was when sending began. A cut upload goes on where it was,
/// so a file written anew meanwhile would arrive as half of each.
#[derive(Clone, Copy, PartialEq)]
struct Was {
    size: u64,
    at: Option<std::time::SystemTime>,
}

impl Was {
    fn of(f: &File) -> io::Result<Was> {
        let m = f.metadata()?;
        Ok(Was {
            size: m.len(),
            at: m.modified().ok(),
        })
    }
}

/// Copy `file` from byte `at` on to `to`.
fn copy(file: &mut File, to: &mut impl Write, mut at: u64, was: Was, job: &Job) -> io::Result<()> {
    let size = was.size;
    file.seek(SeekFrom::Start(at)).map_err(here)?;
    let mut buf = vec![0; files::PIECE];
    while at < size {
        let most = (size - at).min(files::PIECE as u64) as usize;
        let n = file.read(&mut buf[..most]).map_err(here)?;
        // Before the last piece: with it the box takes the file as whole.
        let last = at + n as u64 >= size;
        if n == 0 || (last && Was::of(file).map_err(here)? != was) {
            return Err(io::Error::other("it changed while it was being sent"));
        }
        to.write_all(&buf[..n])?;
        at += n as u64;
        job.at(at);
    }
    to.flush()
}

fn put(
    ssh: &[String],
    id: &str,
    name: &str,
    file: &mut File,
    was: Was,
    job: &Job,
) -> std::result::Result<String, Trouble> {
    let size = was.size;
    let total = size.to_string();
    let args = ["files", "put", id, name, &total];
    link::talk(
        &link::helper_dir(),
        ssh,
        &args,
        &job.stop,
        |mut to, from| {
            let mut r = Reply::open(from)?;
            let at = r.number(1).min(size);
            job.at(at);
            if let Err(e) = copy(file, &mut to, at, was, job) {
                drop(to);
                // A full disk ends it from the other side, which says so.
                return match r.rest(0) {
                    _ if e.kind() == io::ErrorKind::Other => Err(e),
                    Err(said) if said.kind() == io::ErrorKind::Other => Err(said),
                    _ => Err(e),
                };
            }
            let path = r.rest(8 << 10)?;
            String::from_utf8(path).map_err(|_| io::Error::other("the box gave no sensible answer"))
        },
    )
}

/// The same with nothing but a shell on the box. A cut starts it over.
fn put_plain(
    ssh: &[String],
    id: &str,
    name: &str,
    file: &mut File,
    was: Was,
    job: &Job,
) -> std::result::Result<String, Trouble> {
    let size = was.size;
    let script = format!(
        "umask 077; d=\"$HOME/.mellifer/uploads/{id}\"; mkdir -p \"$d\" && cat > \"$d/.part\" && \
         [ \"$(wc -c < \"$d/.part\")\" -eq {size} ] && mv \"$d/.part\" \"$d\"/{} && \
         printf 'mellifer-at %s\\n' \"$d\" || {{ rm -rf \"$d\"; exit 1; }}",
        shell_quote(name),
    );
    let said = |e: &str| Trouble::Said(printable(e, 300));
    let mut c = std::process::Command::new(&ssh[0]);
    c.args(&ssh[1..])
        .arg("--")
        .arg(format!("sh -c {}", shell_quote(&script)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut c = mellifer_sys::quiet(&mut c)
        .spawn()
        .map_err(|e| said(&e.to_string()))?;
    let mut to = c.stdin.take().ok_or_else(|| said("no pipe"))?;
    let sent = copy(file, &mut to, 0, was, job);
    drop(to);
    let out = link::finish(c).map_err(|e| said(&e.to_string()))?;
    let (text, err) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let at = text.lines().find_map(|l| l.strip_prefix("mellifer-at "));
    match (sent, at) {
        (Ok(()), Some(dir)) if out.status.success() => Ok(format!("{dir}/{name}")),
        (Err(e), _) if err.trim().is_empty() => Err(said(&e.to_string())),
        _ if out.status.code() == Some(link::EXIT_SSH) => Err(Trouble::Cut(err.into_owned())),
        _ => Err(said(err.trim().lines().last().unwrap_or("it ended early"))),
    }
}

/// Bring a file of a project on a box to this computer.
pub fn fetch(d: &Daemon, p: FileFetchParams) -> Result<Transfer> {
    let (project, host) = place(d, p.project_id)?;
    fetch_from(d, host, project.path, p)
}

/// The same for a folder on `host` that this service has no project for.
pub(crate) fn fetch_from(
    d: &Daemon,
    host: BoxHost,
    dir: String,
    p: FileFetchParams,
) -> Result<Transfer> {
    boxes::checked(&host)?;
    if !p.to.is_dir() {
        return Err(Error::Invalid(format!(
            "the folder {} is not there",
            p.to.display()
        )));
    }
    let name = file_name(&p.path);
    let ssh = ssh(d, &host, true);
    start(d, name.clone(), 0, host.clone(), move |job| {
        let said = |e: &io::Error| Trouble::Said(e.to_string());
        // Removed again unless it gets its name.
        let mut part = tempfile::Builder::new()
            .prefix(".mellifer-")
            .suffix(".part")
            .tempfile_in(&p.to)
            .map_err(|e| said(&e))?;
        let mut known = "-".to_string();
        job.keep_trying(&host, || {
            get(&ssh, &dir, &p.path, &mut known, part.as_file_mut(), job)
        })?;
        for n in 0..1000 {
            let to = p.to.join(numbered(&name, n));
            part = match part.persist_noclobber(&to) {
                Ok(_) => {
                    readable(&to);
                    return Ok(to.to_string_lossy().into_owned());
                }
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => e.file,
                Err(e) => return Err(said(&e.error)),
            };
        }
        Err(Trouble::Said(
            "there are too many files of that name".into(),
        ))
    })
}

/// Temporary files are for their owner only; a download is like any file.
#[cfg(unix)]
fn readable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o644));
}

#[cfg(not(unix))]
fn readable(_: &Path) {}

/// `a.txt`, `a (1).txt`, …
fn numbered(name: &str, n: u32) -> PathBuf {
    if n == 0 {
        return name.into();
    }
    match name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()) {
        Some((stem, ext)) => format!("{stem} ({n}).{ext}").into(),
        None => format!("{name} ({n})").into(),
    }
}

fn get(
    ssh: &[String],
    dir: &str,
    path: &str,
    known: &mut String,
    part: &mut File,
    job: &Job,
) -> std::result::Result<String, Trouble> {
    let have = part.metadata().map_or(0, |m| m.len()).to_string();
    let stamp = known.clone();
    let args = ["files", "get", dir, path, &have, &stamp];
    link::talk(&link::helper_dir(), ssh, &args, &job.stop, |to, from| {
        // Its input stays open: an end would say nothing to it.
        let _to = to;
        let mut r = Reply::open(from)?;
        *known = r.word(1).to_string();
        let (size, mut at) = (r.number(2), r.number(3));
        part.set_len(at).map_err(here)?;
        part.seek(SeekFrom::Start(at)).map_err(here)?;
        job.update(|t| (t.total, t.done, t.waiting) = (size, at, false));
        while let Some(p) = r.piece()? {
            at += p.len() as u64;
            if at > size {
                return Err(io::Error::other("the box sent more than it may"));
            }
            part.write_all(&p).map_err(here)?;
            job.at(at);
        }
        if at != size {
            return Err(io::Error::other("it changed while it was being sent"));
        }
        part.sync_all().map_err(here)?;
        Ok(String::new())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_keep::frame;

    fn reply(head: &str, body: &[u8]) -> Vec<u8> {
        let mut b = frame::HELLO.to_vec();
        frame::write(&mut b, files::HEAD, head.as_bytes()).unwrap();
        frame::write(&mut b, frame::OUT, body).unwrap();
        frame::write(&mut b, frame::EXIT, b"").unwrap();
        b
    }

    #[test]
    fn a_look_is_read() {
        let b = reply(
            "look v1 6 10 8 4 abc",
            b"a\nb\0c\0M\0a\nb\0D\0c\x001\t1\ta\nb\0new\0",
        );
        let l = look(&mut Reply::open(&b[..]).unwrap()).unwrap();
        assert_eq!(l.files, ["a\nb", "c"]);
        assert_eq!(l.status, "M\0a\nb\0D\0c\0");
        assert_eq!(l.counts, "1\t1\ta\nb\0");
        assert_eq!(l.new, ["new"]);
        assert_eq!((l.version.as_str(), l.base.as_deref()), ("v1", Some("abc")));

        let b = reply("look v2 2 0 0 0 ", b"x\0no git here");
        let l = look(&mut Reply::open(&b[..]).unwrap()).unwrap();
        assert_eq!((l.base, l.note.as_deref()), (None, Some("no git here")));
        // A box can say anything.
        let b = reply("look v3 9 99999999999999999999 0 0 ", b"x");
        assert!(look(&mut Reply::open(&b[..]).unwrap()).is_err());
        let b = reply("same", b"");
        assert!(look(&mut Reply::open(&b[..]).unwrap()).unwrap().same);
    }

    #[test]
    fn a_download_never_takes_a_name_that_is_used() {
        assert_eq!(numbered("a.tar.gz", 0), PathBuf::from("a.tar.gz"));
        assert_eq!(numbered("a.txt", 2), PathBuf::from("a (2).txt"));
        assert_eq!(numbered(".env", 1), PathBuf::from(".env (1)"));
        assert_eq!(file_name("src/a\nb:c"), "a_b_c");
        assert_eq!(file_name("a/.."), "file");
    }

    #[test]
    fn a_file_written_anew_meanwhile_is_not_sent_as_half_of_each() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a");
        std::fs::write(&p, "one one").unwrap();
        let mut f = File::open(&p).unwrap();
        let was = Was::of(&f).unwrap();
        let job = Job::default();
        let mut got = Vec::new();
        copy(&mut f, &mut got, 4, was, &job).unwrap();
        assert_eq!(got, b"one");
        // The same length, a moment later.
        let new = File::options().write(true).open(&p).unwrap();
        (&new).write_all(b"two two").unwrap();
        let later = was.at.unwrap() + Duration::from_secs(5);
        new.set_modified(later).unwrap();
        got.clear();
        assert!(copy(&mut f, &mut got, 4, was, &job).is_err());
        assert!(got.is_empty());
    }

    #[test]
    fn a_cut_file_goes_on_and_gives_up_in_the_end() {
        let host = BoxHost {
            name: "b".into(),
            destination: "b".into(),
            added_at: 0,
            check: None,
        };
        let job = Job::default();
        let mut n = 0;
        let r = job.keep_trying(&host, || {
            n += 1;
            match n {
                1 => Err(Trouble::Cut("gone".into())),
                _ => Ok("there".into()),
            }
        });
        assert_eq!((r, n), (Ok("there".into()), 2));
        assert!(!lock(&job.now).waiting, "nothing went over yet");
        n = 0;
        let r = job.keep_trying(&host, || {
            n += 1;
            match n {
                1 => {
                    lock(&job.now).done = 5;
                    Err(Trouble::Cut("gone".into()))
                }
                _ => Ok("there".into()),
            }
        });
        assert!(r.is_ok() && lock(&job.now).waiting);
        // Stopped: no more tries.
        job.stop.stop();
        n = 0;
        let r = job.keep_trying(&host, || {
            n += 1;
            Err(Trouble::Cut("gone".into()))
        });
        assert!(r.is_err() && n == 1);
    }
}
