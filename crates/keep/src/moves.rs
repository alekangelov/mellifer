//! What a folder remembers of its last move to another computer (see
//! [`crate::carry`]): the snapshots both ends had. They hold files that were
//! never committed, so they are on the shelf and not in the repository.
//!
//! `carry/<folder>/` has a file `state` with their ids, and for each a folder
//! of objects: everything the snapshot has and the folder's last commit
//! doesn't.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::carry::{Git, Temp};
use crate::shelf::{Shelf, is_id, names, private};

type Result<T> = std::result::Result<T, String>;

/// Where a version before this one kept them: in the repository.
const REFS: &str = "refs/worktree/mellifer/";

/// The snapshots, by their commits.
pub(crate) struct Moves {
    at: PathBuf,
    /// The last one both ends had.
    pub synced: Option<String>,
    /// The folder as it looked here right after a package was put there. Line
    /// endings can make it differ from `synced`.
    pub landed: Option<String>,
    /// The one that was packed last.
    pub out: Option<String>,
    /// New objects of this run, until it ends.
    work: PathBuf,
}

impl Drop for Moves {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.work);
    }
}

fn text(e: std::io::Error) -> String {
    e.to_string()
}

impl Moves {
    /// What is known of the folder `g` is in. From here on `g` can read it,
    /// and writes nothing into the repository.
    pub fn open(g: &mut Git, shelf: &Path) -> Result<Moves> {
        let key = Shelf::key(g)?;
        Moves::open_as(g, shelf, &key)
    }

    /// The same for a folder that will be `key`, see [`key_of`].
    pub fn open_as(g: &mut Git, shelf: &Path, key: &str) -> Result<Moves> {
        let at = shelf.join("carry").join(key);
        private(&at)?;
        for n in names(&at) {
            let p = at.join(&n);
            let old = fs::metadata(&p).and_then(|m| m.modified()).is_ok_and(|t| {
                t.elapsed()
                    .is_ok_and(|t| t > Duration::from_secs(24 * 3600))
            });
            if old && n.starts_with("mellifer-") {
                let _ = fs::remove_dir_all(&p);
                let _ = fs::remove_file(&p);
            }
        }
        // Only its name is of use: this is a folder, which `Moves` removes.
        let work = Temp::new(&at, "work").0.clone();
        private(&work)?;
        let mut m = Moves {
            at,
            synced: None,
            landed: None,
            out: None,
            work: work.clone(),
        };
        g.own = Some(work);
        m.adopt(g)?;
        let t = fs::read_to_string(m.at.join("state")).unwrap_or_default();
        let find = |what: &str| {
            let id = t.lines().find_map(|l| l.strip_prefix(what))?.trim();
            is_id(id).then(|| id.to_string())
        };
        m.synced = find("synced ");
        m.landed = find("landed ");
        m.out = find("out ");
        for id in [&mut m.synced, &mut m.landed, &mut m.out] {
            let Some(i) = id else { continue };
            let dir = m.at.join(&*i);
            if dir.is_dir() && !g.also.contains(&dir) {
                g.also.push(dir);
            }
            // Its folder may have been deleted.
            if !g.ok(&["cat-file", "-e", &format!("{i}^{{tree}}")]) {
                *id = None;
            }
        }
        Ok(m)
    }

    /// Take over what is in the repository still.
    fn adopt(&mut self, g: &mut Git) -> Result<()> {
        let format = "--format=%(objectname) %(refname)";
        let all = g.run(&["for-each-ref", format, REFS])?;
        // Those of `snap` are looked after there.
        let all: Vec<_> = all
            .lines()
            .filter_map(|l| l.split_once(' '))
            .filter_map(|(id, r)| Some((id, r, r.strip_prefix(REFS)?)))
            .filter(|(_, _, name)| !name.contains('/'))
            .collect();
        if all.is_empty() {
            return Ok(());
        }
        if !self.at.join("state").exists() {
            for (id, _, name) in &all {
                match *name {
                    "synced" => self.synced = Some(id.to_string()),
                    "landed" => self.landed = Some(id.to_string()),
                    _ => {}
                }
            }
            self.save(g)?;
        }
        let gone: String = all
            .iter()
            .map(|(_, r, _)| format!("delete {r}\n"))
            .collect();
        g.feed(&["update-ref", "--stdin"], &gone).map(|_| ())
    }

    /// Keep what is named here, whole, and nothing else.
    pub fn save(&self, g: &Git) -> Result<()> {
        let head = g.id("HEAD^{commit}");
        let mut state = String::new();
        let mut keep = Vec::new();
        for (what, id) in [
            ("synced", &self.synced),
            ("landed", &self.landed),
            ("out", &self.out),
        ] {
            let Some(id) = id else { continue };
            state.push_str(&format!("{what} {id}\n"));
            if keep.contains(&id) {
                continue;
            }
            keep.push(id);
            let dir = self.at.join(id);
            if dir.is_dir() {
                continue;
            }
            let half = Temp::new(&self.at, "half").0.clone();
            private(&half)?;
            let mut into = g.clone();
            into.own = Some(half.clone());
            into.also.clear();
            send(g, id, head.as_deref(), &into, &self.at)?;
            fs::rename(&half, &dir).map_err(text)?;
        }
        let new = self.at.join("state.new");
        fs::write(&new, state).map_err(text)?;
        fs::rename(&new, self.at.join("state")).map_err(text)?;
        for n in names(&self.at) {
            if is_id(&n) && !keep.iter().any(|k| **k == n) {
                let _ = fs::remove_dir_all(self.at.join(n));
            }
        }
        Ok(())
    }

    /// `snapshot` came, and the folder is `landed` now.
    pub fn landed_as(&mut self, snapshot: &str, landed: String) {
        self.synced = Some(snapshot.into());
        self.landed = Some(landed);
        self.out = None;
    }

    pub fn dir(&self) -> &Path {
        &self.at
    }
}

/// Copy the commit `id`, without what `known` has, from where `from` reads to
/// where `into` writes. Through a file in `tmp`: it can be all of a project.
fn send(from: &Git, id: &str, known: Option<&str>, into: &Git, tmp: &Path) -> Result<()> {
    let not: Vec<&str> = known.into_iter().collect();
    let t = Temp::new(tmp, "pack");
    pack(from, id, &not, &File::create(&t.0).map_err(text)?)?;
    take(into, File::open(&t.0).map_err(text)?, &[])
}

/// Write the commit `id` and all it needs into `to`, without what `not` has.
pub(crate) fn pack(g: &Git, id: &str, not: &[&str], to: &File) -> Result<()> {
    let args = [
        "pack-objects",
        "--revs",
        "--thin",
        "--delta-base-offset",
        "--stdout",
        "-q",
    ];
    let mut c = g.cmd(&args);
    let to = to.try_clone().map_err(text)?;
    c.stdin(Stdio::piped()).stdout(to).stderr(Stdio::piped());
    let mut c = c.spawn().map_err(|e| format!("could not run git: {e}"))?;
    let mut asked = format!("{id}\n");
    asked.extend(not.iter().map(|n| format!("^{n}\n")));
    let mut i = c.stdin.take().expect("stdin is piped");
    let w = std::thread::spawn(move || {
        let _ = i.write_all(asked.as_bytes());
    });
    let out = c.wait_with_output().map_err(text)?;
    let _ = w.join();
    said(&out, "pack-objects")
}

/// Put a pack where `into` writes.
pub(crate) fn take(into: &Git, from: File, how: &[&str]) -> Result<()> {
    let args = [&["index-pack", "--stdin", "--fix-thin"], how].concat();
    let mut c = into.cmd(&args);
    c.stdin(from).stdout(Stdio::null()).stderr(Stdio::piped());
    let out = c.output().map_err(|e| format!("could not run git: {e}"))?;
    said(&out, "index-pack")
}

fn said(out: &std::process::Output, what: &str) -> Result<()> {
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(format!("git {what}: {why}"))
}

/// Everything a commit needs is there.
fn whole(g: &Git, id: &str, not: &[&str]) -> bool {
    let not: Vec<String> = not.iter().map(|n| format!("^{n}")).collect();
    let mut args = vec!["rev-list", "--objects", "--quiet", id];
    args.extend(not.iter().map(String::as_str));
    args.extend(["--not", "--all"]);
    g.run(&args).is_ok()
}

/// What a package brought is whole. `g` can read it.
pub(crate) fn check(g: &Git, id: &str, m: &Moves) -> bool {
    let known: Vec<&str> = m.synced.iter().map(String::as_str).collect();
    whole(g, id, &known)
}

/// Put the commit `id` into the repository itself: a branch will name it.
pub(crate) fn give(g: &Git, id: &str, m: &Moves) -> Result<()> {
    give_from(g, id, m.dir())
}

/// The same with a file in `tmp` on the way.
pub(crate) fn give_from(g: &Git, id: &str, tmp: &Path) -> Result<()> {
    let mut into = g.clone();
    into.own = None;
    into.also.clear();
    if whole(&into, id, &[]) {
        return Ok(());
    }
    let refs = into.run(&["for-each-ref", "--format=%(objectname)"])?;
    let mut has: Vec<String> = refs.lines().map(String::from).collect();
    has.extend(into.id("HEAD^{commit}"));
    let has: Vec<&str> = has.iter().map(String::as_str).collect();
    let t = Temp::new(tmp, "pack");
    pack(g, id, &has, &File::create(&t.0).map_err(text)?)?;
    take(&into, File::open(&t.0).map_err(text)?, &[])
}

/// The last chat that worked in `dir` is gone: nothing of it goes anywhere
/// any more.
pub(crate) fn forget(dir: &Path, shelf: &Path) {
    if let Ok((g, _)) = Git::open(dir)
        && let Ok(key) = Shelf::key(&g)
    {
        let at = shelf.join("carry").join(key);
        // Files that a move couldn't put back are nowhere else.
        if !crate::put::precious(&at) {
            let _ = fs::remove_dir_all(at);
        }
    }
}

/// `dir` in full, also when it isn't there yet.
fn whole_path(dir: &Path) -> PathBuf {
    let dir = std::path::absolute(dir).unwrap_or(dir.into());
    for d in dir.ancestors() {
        if let Ok(real) = mellifer_sys::canonicalize(d) {
            return match dir.strip_prefix(d) {
                Ok(rest) if rest.as_os_str().is_empty() => real,
                Ok(rest) => real.join(rest),
                Err(_) => dir,
            };
        }
    }
    dir
}

fn name_of(p: &Path) -> String {
    crate::files::version(p.to_string_lossy().as_bytes())
}

/// [`Shelf::key`] of a repository that will be in `dir`.
pub(crate) fn key_of(dir: &Path) -> String {
    name_of(&whole_path(dir).join(".git"))
}

/// A folder that a move goes into, for as long as this is there: one at a
/// time. The system lets go of it when a process ends, however it does.
pub(crate) struct Held(File);

impl Held {
    /// Whoever holds it next deletes the folder `new`, unless it was
    /// [`Held::forget`]-ten.
    pub(crate) fn note(&self, new: &Path) -> Result<()> {
        let mut f = &self.0;
        self.forget();
        f.write_all(new.to_string_lossy().as_bytes())
            .map_err(text)?;
        f.sync_all().map_err(text)
    }

    pub(crate) fn forget(&self) {
        let _ = self.0.set_len(0);
        let _ = (&self.0).seek(SeekFrom::Start(0));
    }
}

/// The start of the name of a new folder that isn't finished.
pub(crate) const NEW: &str = ".mellifer-new-";

/// Lock the repository that `dir` is in, or will be.
pub(crate) fn hold(shelf: &Path, dir: &Path, within: Duration) -> Result<Held> {
    let dir = whole_path(dir);
    let empty = fs::read_dir(&dir).map_or(true, |mut d| d.next().is_none());
    let top = match empty {
        true => None,
        false => dir.ancestors().find(|d| d.join(".git").exists()),
    };
    let carry = shelf.join("carry");
    private(&carry)?;
    let name = format!("{}.lock", name_of(top.unwrap_or(&dir)));
    hold_at(&carry.join(name), within)
}

pub(crate) fn hold_at(lock: &Path, within: Duration) -> Result<Held> {
    // What is in it is for whoever holds it.
    let mut how = File::options();
    let how = how.read(true).write(true).create(true).truncate(false);
    let mut f = how.open(lock).map_err(text)?;
    let until = Instant::now() + within;
    while f.try_lock().is_err() {
        if Instant::now() >= until {
            return Err(
                "another move of this folder is under way. Try again when it is done".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut left = String::new();
    let _ = f.read_to_string(&mut left);
    let h = Held(f);
    let left = Path::new(&left);
    let ours = left.file_name().map(|n| n.to_string_lossy().into_owned());
    if ours.is_some_and(|n| n.starts_with(NEW)) {
        let _ = fs::remove_dir_all(left);
        // Its disk may be away.
        if fs::symlink_metadata(left).is_err() && left.parent().is_some_and(Path::is_dir) {
            h.forget();
        }
    }
    Ok(h)
}
