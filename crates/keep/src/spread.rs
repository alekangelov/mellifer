//! Copies many files at once: a chat's own copy of a project is ready when
//! this is.
//!
//! Each file is a real copy. Where the disk can share the content until
//! somebody writes (btrfs, XFS, APFS, ReFS), the system does that by itself. A
//! second name for the same file would save space everywhere, but an agent
//! that edits it would edit the user's file too.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

type Result<T> = std::result::Result<T, String>;

pub(crate) const STOPPED: &str = "stopped";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn many() -> usize {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get());
    n.clamp(2, 16)
}

/// Run `f` for each of `all` on several threads, until one fails.
pub(crate) fn each<T: Sync>(
    all: &[T],
    stop: &AtomicBool,
    f: impl Fn(&T) -> Result<()> + Sync,
) -> Result<()> {
    let (next, bad) = (AtomicUsize::new(0), Mutex::new(None));
    std::thread::scope(|s| {
        for _ in 0..many().min(all.len()) {
            s.spawn(|| {
                while let Some(x) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let r = match stop.load(Ordering::Relaxed) {
                        true => Err(STOPPED.into()),
                        false => f(x),
                    };
                    if let Err(e) = r {
                        next.store(all.len(), Ordering::Relaxed);
                        lock(&bad).get_or_insert(e);
                    }
                }
            });
        }
    });
    let bad = lock(&bad).take();
    bad.map_or(Ok(()), Err)
}

/// Copy the file `from`, with its time: a build doesn't take it for new then.
/// A link is for `link`. What is neither, or is gone by now, is left out.
fn one(from: &Path, to: &Path, link: impl Fn() -> io::Result<()>) -> io::Result<u64> {
    let m = match fs::symlink_metadata(from) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        r => r?,
    };
    if m.file_type().is_symlink() {
        link()?;
        return Ok(0);
    }
    if !m.is_file() {
        return Ok(0);
    }
    let n = fs::copy(from, to)?;
    // Windows takes it along by itself.
    #[cfg(not(windows))]
    if let (Ok(at), Ok(f)) = (m.modified(), fs::File::options().write(true).open(to)) {
        let _ = f.set_modified(at);
    }
    Ok(n)
}

#[cfg(unix)]
fn link(target: &Path, _dir: bool, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(windows)]
fn link(target: &Path, dir: bool, at: &Path) -> io::Result<()> {
    match dir {
        true => std::os::windows::fs::symlink_dir(target, at),
        false => std::os::windows::fs::symlink_file(target, at),
    }
}

/// One copy after the other: one alone uses all the disk can do, and five at
/// once would all be ready last.
fn turn(stop: &AtomicBool) -> Result<MutexGuard<'static, ()>> {
    static TURN: Mutex<()> = Mutex::new(());
    loop {
        match TURN.try_lock() {
            Ok(g) => return Ok(g),
            Err(TryLockError::Poisoned(p)) => return Ok(p.into_inner()),
            Err(TryLockError::WouldBlock) if stop.load(Ordering::Relaxed) => {
                return Err(STOPPED.into());
            }
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// What isn't the same in the copy.
#[derive(Debug, Default)]
pub(crate) struct Odd {
    /// Links that lead into the copy instead.
    pub moved: Vec<PathBuf>,
    /// What is behind a link, and links that can't be made here.
    pub out: Vec<PathBuf>,
}

/// Where a link with this target leads in the copy `to`, if it says the whole
/// path of something in `from`. As it is, whatever is written there would be
/// written into the user's folder. With `there` the files of the copy are
/// there already, links as well, and what it says is taken as it is.
fn aim(from: &Path, to: &Path, target: &Path, there: bool) -> Option<PathBuf> {
    if !target.is_absolute() {
        return None;
    }
    let plain = |p: &&Path| p.components().all(|c| matches!(c, Component::Normal(_)));
    let said = target.strip_prefix(from).ok().filter(plain);
    if let Some(inside) = said.filter(|_| there) {
        return Some(to.join(inside));
    }
    // Followed for real: a link can go through others.
    let real = mellifer_sys::canonicalize(target).ok();
    let inside = real.as_deref().and_then(|r| r.strip_prefix(from).ok());
    Some(to.join(inside.or(said)?))
}

/// Links in the copy `to` that lead into `from` lead into the copy then.
/// Returns which they were. `there`: see [`aim`].
pub(crate) fn own_links(from: &Path, to: &Path, names: Vec<PathBuf>, there: bool) -> Vec<PathBuf> {
    let turn = |n: &PathBuf| {
        let at = to.join(n);
        let new = aim(from, to, &fs::read_link(&at).ok()?, there)?;
        let dir = at.is_dir();
        fs::remove_file(&at).or_else(|_| fs::remove_dir(&at)).ok()?;
        // Better none than one that leads out of the copy.
        let _ = link(&new, dir, &at);
        Some(())
    };
    let mut names = names;
    names.retain(|n| turn(n).is_some());
    names
}

/// Copy the files `names`, which are relative, of the folder `from` into `to`.
/// A folder that is a link by now is not followed.
pub(crate) fn files(from: &Path, to: &Path, names: &[PathBuf], stop: &AtomicBool) -> Result<Odd> {
    let odd = Mutex::new(Odd::default());
    let mut dirs: BTreeMap<&Path, Vec<&PathBuf>> = BTreeMap::new();
    for n in names {
        let dir = n.parent().unwrap_or(Path::new(""));
        dirs.entry(dir).or_default().push(n);
    }
    let mut real: HashSet<&Path> = HashSet::from([Path::new("")]);
    dirs.retain(|dir, all| {
        let above: Vec<&Path> = dir.ancestors().filter(|d| !real.contains(d)).collect();
        // The outermost first.
        above.into_iter().rev().all(|d| {
            let m = fs::symlink_metadata(from.join(d));
            if m.as_ref().is_ok_and(|m| m.is_symlink()) {
                lock(&odd).out.extend(all.iter().map(|n| n.to_path_buf()));
            }
            m.is_ok_and(|m| m.is_dir()) && real.insert(d)
        })
    });
    let dirs: Vec<_> = dirs.into_iter().collect();
    let bad = |n: &Path, e: io::Error| format!("{} can't be copied: {e}", n.display());
    let _turn = turn(stop)?;
    each(&dirs, stop, |(dir, all)| {
        fs::create_dir_all(to.join(dir)).map_err(|e| bad(dir, e))?;
        for n in all {
            let (old, new) = (from.join(n), to.join(n));
            let same = || {
                let target = fs::read_link(&old)?;
                let own = aim(from, to, &target, false);
                let made = link(own.as_ref().unwrap_or(&target), old.is_dir(), &new);
                let mut odd = lock(&odd);
                match (made, own) {
                    // Windows lets only some users make links.
                    (Err(_), _) => odd.out.push(n.to_path_buf()),
                    (Ok(()), Some(_)) => odd.moved.push(n.to_path_buf()),
                    _ => {}
                }
                Ok(())
            };
            one(&old, &new, same).map_err(|e| bad(n, e))?;
        }
        Ok(())
    })?;
    Ok(odd.into_inner().unwrap_or_else(|p| p.into_inner()))
}

/// Why a folder of packages wasn't copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Not {
    TooBig,
    /// A link in it leads out of the project.
    LeadsOut,
}

/// The folders still to do, and how many are being done.
struct Todo {
    all: Mutex<(Vec<PathBuf>, usize)>,
    news: Condvar,
}

impl Todo {
    fn next(&self) -> Option<PathBuf> {
        let mut all = lock(&self.all);
        loop {
            if let Some(d) = all.0.pop() {
                all.1 += 1;
                return Some(d);
            }
            if all.1 == 0 {
                return None;
            }
            all = self.news.wait(all).unwrap_or_else(|p| p.into_inner());
        }
    }

    fn done(&self, more: Vec<PathBuf>) {
        let mut all = lock(&self.all);
        all.0.extend(more);
        all.1 -= 1;
        drop(all);
        self.news.notify_all();
    }
}

/// Copy the whole folder `rel` of `from` into `to`, links too: one that leads
/// into `from` leads into `to` then. At most so many files and bytes.
/// `Ok(Some)`: it was left out, and nothing of it is there.
pub(crate) fn folder(
    from: &Path,
    to: &Path,
    rel: &Path,
    (most_files, most_bytes): (usize, u64),
    stop: &AtomicBool,
) -> Result<Option<Not>> {
    let _turn = turn(stop)?;
    let todo = Todo {
        all: Mutex::new((vec![rel.into()], 0)),
        news: Condvar::new(),
    };
    let (files, bytes) = (AtomicUsize::new(0), AtomicU64::new(0));
    let (bad, not) = (Mutex::new(None), Mutex::new(None));
    let over = AtomicBool::new(false);
    let ends = || over.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed);
    let leave = |why: Not| {
        lock(&not).get_or_insert(why);
        over.store(true, Ordering::Relaxed);
    };
    let dir = |d: &Path| -> io::Result<Vec<PathBuf>> {
        let mut more = Vec::new();
        fs::create_dir_all(to.join(d))?;
        for e in fs::read_dir(from.join(d))? {
            if ends() {
                break;
            }
            let e = e?;
            let rel = d.join(e.file_name());
            let t = e.file_type()?;
            if t.is_symlink() {
                if !relink(from, to, &rel)? {
                    leave(Not::LeadsOut);
                }
            } else if t.is_dir() {
                more.push(rel);
            } else if !crate::files::is_login(&rel) {
                let b = one(&e.path(), &to.join(&rel), || Ok(()))?;
                let b = bytes.fetch_add(b, Ordering::Relaxed) + b;
                if files.fetch_add(1, Ordering::Relaxed) >= most_files || b > most_bytes {
                    leave(Not::TooBig);
                }
            }
        }
        Ok(more)
    };
    std::thread::scope(|s| {
        for _ in 0..many() {
            s.spawn(|| {
                while let Some(d) = todo.next() {
                    let r = if ends() { Ok(Vec::new()) } else { dir(&d) };
                    todo.done(r.unwrap_or_else(|e| {
                        lock(&bad).get_or_insert(format!("{} can't be copied: {e}", d.display()));
                        over.store(true, Ordering::Relaxed);
                        Vec::new()
                    }));
                }
            });
        }
    });
    let (bad, not) = (lock(&bad).take(), lock(&not).take());
    let stopped = stop.load(Ordering::Relaxed);
    if bad.is_some() || not.is_some() || stopped {
        let _ = fs::remove_dir_all(to.join(rel));
    }
    match bad {
        _ if stopped => Err(STOPPED.into()),
        Some(e) => Err(e),
        None => Ok(not),
    }
}

/// The same link in the copy. False if it leads out of the project.
fn relink(from: &Path, to: &Path, rel: &Path) -> io::Result<bool> {
    let old = from.join(rel);
    let target = fs::read_link(&old)?;
    // Followed for real: a link can go through others.
    let Ok(real) = mellifer_sys::canonicalize(&old) else {
        // It leads nowhere, and there is nothing to miss.
        return Ok(true);
    };
    let Ok(inside) = real.strip_prefix(from) else {
        return Ok(false);
    };
    let new = match target.is_absolute() {
        true => to.join(inside),
        false => target,
    };
    link(&new, real.is_dir(), &to.join(rel))?;
    Ok(true)
}

/// How many bytes the files in a folder have, and how many files there are.
pub(crate) fn size(dir: &Path) -> (u64, usize) {
    let (mut bytes, mut files) = (0, 0);
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => todo.push(e.path()),
                Ok(m) => {
                    bytes += m.len();
                    files += 1;
                }
                Err(_) => {}
            }
        }
    }
    (bytes, files)
}
