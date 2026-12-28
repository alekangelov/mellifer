//! Takes back changes in a folder, and brings them back again.
//!
//! This writes the user's files, so nothing is ever written over or deleted
//! that isn't in a safe place first:
//!
//! 1. The files as they are and as they will be go into one *copy* in Mellifer's
//!    own folder (`<id>.going`).
//! 2. The new files are written into a folder next to the project's files.
//! 3. The old ones are moved in there, and looked at once more: an edit that
//!    was saved until this moment is still seen.
//! 4. The new ones get their names. That fails if anything is there again.
//! 5. The copy is renamed to `<id>.done`. Only now it counts, for all files
//!    or for none, and the old files go.
//!
//! The copies go after 30 days. A file that somebody saved in the middle of an
//! undo stays, and the one from before is put into `<id>.kept/`.
//!
//! When anything is not as expected, or everything stops in between, the old
//! files are moved back (`recover`). No link is followed on the way (see
//! [`mellifer_sys::spot`]).

use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use mellifer_sys::spot::{Item, Root, Spot, runs as can_run};

use crate::carry::{Git, Temp};
use crate::edit::{Edit, Part, blob, differ, names, splice};
use crate::shelf::Shelf;
use crate::snap;

type Result<T> = std::result::Result<T, String>;

const MAGIC: &[u8] = b"mellifer-undo 1\n";
/// All files of one undo together, before and after.
const MAX: u64 = 256 << 20;
/// Copies are kept this long, and this many.
pub const FORGET: Duration = Duration::from_secs(30 * 24 * 3600);
const KEEP: usize = 200;
/// A review tells of files that were left alone for so long.
pub(crate) const TELL: Duration = Duration::from_secs(24 * 3600);

/// The folder beside the files, for a moment.
const WORK: &str = ".mellifer-undo-";

/// Is `name` in such a folder? One that is left from an undo that was cut off
/// is no change of anybody's.
pub(crate) fn is_work(name: &[u8]) -> bool {
    name.starts_with(WORK.as_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The files are different by now. Nothing was done.
    Changed,
}

/// One file, before and after.
#[derive(Debug, Clone)]
struct Piece {
    name: Vec<u8>,
    before: Item,
    after: Item,
}

struct Plan {
    top: PathBuf,
    pieces: Vec<Piece>,
}

fn io_err(e: io::Error) -> String {
    e.to_string()
}

// ------------------------------------------------------------------- the copy

impl Plan {
    fn bytes(&self) -> Vec<u8> {
        let mut b = MAGIC.to_vec();
        let mut put = |d: &[u8]| {
            b.extend_from_slice(&(d.len() as u64).to_le_bytes());
            b.extend_from_slice(d);
        };
        put(self.top.to_string_lossy().as_bytes());
        for p in &self.pieces {
            put(&p.name);
            for i in [&p.before, &p.after] {
                match i {
                    Item::File { bytes, mode } => {
                        put(format!("f{mode}").as_bytes());
                        put(bytes);
                    }
                    Item::Link(to) => {
                        put(b"l");
                        put(to);
                    }
                    Item::None | Item::Other => put(b"-"),
                }
            }
        }
        b.extend_from_slice(MAGIC);
        b
    }

    fn read(b: &[u8]) -> Option<Plan> {
        let mut b = b.strip_prefix(MAGIC)?.strip_suffix(MAGIC)?;
        let mut next = || {
            if b.is_empty() {
                return None;
            }
            let (n, rest) = b.split_first_chunk::<8>()?;
            let n = usize::try_from(u64::from_le_bytes(*n)).ok()?;
            let (d, rest) = rest.split_at_checked(n)?;
            b = rest;
            Some(d.to_vec())
        };
        let top = PathBuf::from(String::from_utf8(next()?).ok()?);
        let mut pieces = Vec::new();
        while let Some(name) = next() {
            let mut item = || {
                let kind = next()?;
                Some(match kind.split_first()? {
                    (b'f', mode) => Item::File {
                        mode: std::str::from_utf8(mode).ok()?.parse().ok()?,
                        bytes: next()?,
                    },
                    (b'l', _) => Item::Link(next()?),
                    _ => Item::None,
                })
            };
            pieces.push(Piece {
                name,
                before: item()?,
                after: item()?,
            });
        }
        Some(Plan { top, pieces })
    }
}

/// Where the copies are. One undo at a time: held until it is dropped.
struct Store {
    dir: PathBuf,
    _lock: File,
}

impl Store {
    fn open(dir: &Path) -> Result<Store> {
        crate::shelf::private(dir)?;
        let lock = File::create(dir.join("lock")).map_err(io_err)?;
        for _ in 0..300 {
            // The system lets go of it when a process ends, however it does.
            if lock.try_lock().is_ok() {
                return Ok(Store {
                    dir: dir.into(),
                    _lock: lock,
                });
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("another undo is still going on".into())
    }

    fn file(&self, id: &str, state: &str) -> PathBuf {
        self.dir.join(format!("{id}.{state}"))
    }

    /// Whole and on the disk, or not there.
    fn save(&self, id: &str, plan: &Plan) -> Result<()> {
        let new = self.file(id, "new");
        let mut f = File::create(&new).map_err(io_err)?;
        f.write_all(&plan.bytes()).map_err(io_err)?;
        f.sync_all().map_err(io_err)?;
        drop(f);
        self.turn(id, "new", "going")
    }

    fn turn(&self, id: &str, from: &str, to: &str) -> Result<()> {
        fs::rename(self.file(id, from), self.file(id, to)).map_err(io_err)?;
        // The name must be on the disk too.
        #[cfg(unix)]
        File::open(&self.dir)
            .and_then(|d| d.sync_all())
            .map_err(io_err)?;
        Ok(())
    }

    fn plan(&self, id: &str, state: &str) -> Option<Plan> {
        Plan::read(&fs::read(self.file(id, state)).ok()?)
    }

    fn note(&self, id: &str) -> Note {
        Note::read(&fs::read_to_string(self.file(id, "at")).unwrap_or_default())
    }

    /// The ids of the copies in `state`, the newest first.
    fn all(&self, state: &str) -> Vec<(String, Duration)> {
        let mut v: Vec<(String, Duration)> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let id = name.strip_suffix(state)?.strip_suffix('.')?.to_string();
                let age = e.metadata().ok()?.modified().ok()?.elapsed();
                Some((id, age.unwrap_or_default()))
            })
            .collect();
        v.sort_by_key(|(_, age)| *age);
        v
    }

    fn forget_old(&self) {
        for (n, (id, age)) in self.all("done").iter().enumerate() {
            if n >= KEEP || *age > FORGET {
                let _ = fs::remove_file(self.file(id, "done"));
            }
        }
        for (id, age) in self.all("kept") {
            if age > FORGET {
                let _ = fs::remove_dir_all(self.file(&id, "kept"));
                let _ = fs::remove_file(self.file(&id, "kept"));
            }
        }
        for (id, _) in self.all("at") {
            if !["going", "done"].iter().any(|s| self.file(&id, s).exists()) {
                let _ = fs::remove_file(self.file(&id, "at"));
            }
        }
        for (id, age) in self.all("told") {
            if age > TELL {
                let _ = fs::remove_file(self.file(&id, "told"));
            }
        }
        for (id, _) in self.all("new") {
            let _ = fs::remove_file(self.file(&id, "new"));
        }
    }
}

/// How git was when an undo began, and which folder it was for.
#[derive(Debug, Default, PartialEq)]
struct Note {
    /// Another one once somebody committed, staged or reset something. Empty:
    /// not known.
    git: String,
    /// For each file, was it in git's index?
    tracked: Vec<bool>,
    /// The project's folder in the repository.
    prefix: String,
}

/// Another one once somebody committed, staged or reset something; and what is
/// in the index.
pub(crate) fn stamp(g: &Git) -> Option<(String, Vec<u8>)> {
    let dir = g.dir().ok()?;
    let index = g.bytes(&["ls-files", "-s", "-z"], b"").ok()?;
    // `git reset --hard` to the same commit shows only in these.
    let file = |f: &str| {
        let m = fs::metadata(dir.join(f)).ok()?;
        Some((m.len(), m.modified().ok()?))
    };
    let mut h = DefaultHasher::new();
    (&index, file("logs/HEAD"), file("ORIG_HEAD")).hash(&mut h);
    g.id("HEAD").hash(&mut h);
    Some((format!("{:x}", h.finish()), index))
}

impl Note {
    fn of(plan: &Plan, prefix: &str) -> Note {
        let mut n = Note {
            prefix: prefix.into(),
            ..Note::default()
        };
        let Ok((g, _)) = Git::open(&plan.top) else {
            return n;
        };
        let Some((git, index)) = stamp(&g) else {
            return n;
        };
        let known: HashSet<&[u8]> = crate::carry::words(&index)
            .filter_map(|w| Some(&w[w.iter().position(|b| *b == b'\t')? + 1..]))
            .collect();
        let known = |p: &Piece| known.contains(&p.name[..]);
        n.tracked = plan.pieces.iter().map(known).collect();
        n.git = git;
        n
    }

    fn text(&self) -> String {
        let t = self.tracked.iter().map(|t| if *t { 't' } else { '-' });
        format!("{}\n{}\n{}", self.git, t.collect::<String>(), self.prefix)
    }

    fn read(t: &str) -> Note {
        let mut l = t.splitn(3, '\n').map(String::from);
        let mut next = || l.next().unwrap_or_default();
        Note {
            git: next(),
            tracked: next().bytes().map(|b| b == b't').collect(),
            prefix: next(),
        }
    }
}

fn id_ok(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

// ------------------------------------------------------------------- the files

/// For tests: called between the steps. An error is a crash there.
type Between<'a> = &'a mut dyn FnMut(&str) -> std::result::Result<(), ()>;

/// Why it went no further.
enum Halt {
    Changed,
    Said(String),
    /// Only in tests: as if the process had ended.
    Crash,
}

impl From<io::Error> for Halt {
    fn from(e: io::Error) -> Halt {
        Halt::Said(e.to_string())
    }
}

struct Work<'a> {
    root: Root,
    dir: String,
    pieces: &'a [Piece],
    /// The project's folder, which stays even when it is empty.
    prefix: String,
}

/// What an undo that was cut off left, and what others did since.
enum Found {
    /// Every file is in its place: only the last step is missing.
    Whole,
    /// Nobody touched git since.
    Ours,
    /// Somebody reset the folder, or worked on with git.
    Theirs,
}

impl Work<'_> {
    fn beside(&self, kind: char, n: usize) -> io::Result<Spot> {
        let name = format!("{}/{kind}{n}", self.dir);
        self.root
            .spot(name.as_bytes(), false)?
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    /// Is the old file `n` in the folder beside?
    fn is_aside(&self, n: usize) -> io::Result<bool> {
        match self.beside('o', n) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            r => r?.is_there(),
        }
    }

    fn at(&self, p: &Piece, make: bool) -> io::Result<Option<Spot>> {
        self.root.spot(&p.name, make)
    }

    fn swap(&self, between: Between) -> std::result::Result<(), Halt> {
        let mut step = |name: &str| between(name).map_err(|()| Halt::Crash);
        for (n, p) in self.pieces.iter().enumerate() {
            if p.after != Item::None {
                self.beside('n', n)?.write(&p.after)?;
            }
            step("written")?;
        }
        for (n, p) in self.pieces.iter().enumerate() {
            let at = self.at(p, false)?;
            if p.before == Item::None {
                // A folder may still go; if not, the new file won't fit.
                match at.map_or(Ok(Item::None), |a| a.look(MAX))? {
                    Item::None | Item::Other => continue,
                    _ => return Err(Halt::Changed),
                }
            }
            let at = at.ok_or(Halt::Changed)?;
            let aside = self.beside('o', n)?;
            match at.move_to(&aside) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Halt::Changed),
                Err(e) => {
                    return Err(Halt::Said(format!(
                        "{} can't be changed: {e}. Another program may have it open.",
                        String::from_utf8_lossy(&p.name)
                    )));
                }
                Ok(()) => {}
            }
            step("aside")?;
            if !aside.look(MAX)?.same(&p.before) {
                return Err(Halt::Changed);
            }
        }
        step("all aside")?;
        for p in self.pieces.iter().filter(|p| p.after == Item::None) {
            self.tidy(&p.name);
        }
        for (n, p) in self.pieces.iter().enumerate() {
            if p.after == Item::None {
                continue;
            }
            let at = match self.at(p, true) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(Halt::Changed),
                r => r?.ok_or(Halt::Changed)?,
            };
            match self.beside('n', n)?.put_at(&at) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(Halt::Changed),
                r => r?,
            }
            step("placed")?;
        }
        // Somebody may have had an old one open and written on.
        for (n, p) in self.pieces.iter().enumerate() {
            if p.before != Item::None && !self.beside('o', n)?.look(MAX)?.same(&p.before) {
                return Err(Halt::Changed);
            }
        }
        step("all placed")
    }

    /// Put every old file back where it was. Returns the names of those where
    /// somebody has put something else since; that stays.
    fn back(&self) -> io::Result<Vec<String>> {
        let mut taken = Vec::new();
        // First what we placed, then the old ones: a folder may be where a
        // file was.
        for (n, p) in self.pieces.iter().enumerate() {
            if p.after == Item::None {
                continue;
            }
            // Not moved away yet: what is there is the old one.
            if p.before != Item::None && !self.is_aside(n)? {
                continue;
            }
            let Some(at) = self.at(p, false)? else {
                continue;
            };
            if !at.look(MAX).is_ok_and(|i| i.same(&p.after)) || p.after.same(&p.before) {
                continue;
            }
            let x = self.beside('x', n)?;
            if x.is_there()? {
                x.remove()?;
            }
            at.move_to(&x)?;
            // It was edited in this very moment.
            if !x.look(MAX)?.same(&p.after) {
                x.put_at(&at)?;
            }
        }
        for p in self.pieces.iter().filter(|p| p.before == Item::None) {
            self.tidy(&p.name);
        }
        for (n, p) in self.pieces.iter().enumerate() {
            if p.before == Item::None || !self.is_aside(n)? {
                continue;
            }
            let aside = self.beside('o', n)?;
            let at = match self.at(p, true) {
                Ok(Some(at)) => at,
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                // A file where its folder was.
                _ => {
                    taken.push(String::from_utf8_lossy(&p.name).into_owned());
                    continue;
                }
            };
            match aside.put_at(&at) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    // Back already, if this was cut off itself.
                    if !at.look(MAX).is_ok_and(|i| i.same(&p.before)) {
                        taken.push(String::from_utf8_lossy(&p.name).into_owned());
                    }
                }
                r => r?,
            }
        }
        Ok(taken)
    }

    /// Putting back takes a new file away and looks at it once more. If that
    /// was cut off in between, it can be one that somebody saved.
    fn rescue(&self) -> io::Result<()> {
        for (n, p) in self.pieces.iter().enumerate() {
            let x = match self.beside('x', n) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                r => r?,
            };
            let is = x.look(MAX)?;
            if is != Item::None && !is.same(&p.after) {
                let at = self.at(p, true)?.ok_or(io::ErrorKind::NotFound)?;
                x.put_at(&at)?;
            }
        }
        Ok(())
    }

    /// Make the folder beside the files. Git never sees it, however this ends.
    fn make(&self) -> std::result::Result<(), Halt> {
        let dir = self.root.spot(self.dir.as_bytes(), false)?;
        dir.ok_or(Halt::Changed)?.make_dir()?;
        let all = Item::File {
            bytes: b"*\n".to_vec(),
            mode: 0,
        };
        Ok(self.ignores()?.write(&all)?)
    }

    fn ignores(&self) -> io::Result<Spot> {
        let name = format!("{}/.gitignore", self.dir);
        self.root
            .spot(name.as_bytes(), false)?
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn found(&self, then: &Note, now: &Note) -> io::Result<Found> {
        let mut whole = true;
        // In their place, and still beside the files too.
        let mut twice = 0;
        let mut theirs = !then.git.is_empty() && then.git != now.git;
        for (n, p) in self.pieces.iter().enumerate() {
            let is = match self.at(p, false) {
                Ok(Some(s)) => s.look(MAX).unwrap_or(Item::Other),
                Ok(None) => Item::None,
                Err(_) => Item::Other,
            };
            let aside = p.before != Item::None && self.is_aside(n)?;
            if p.before != Item::None {
                whole &= aside && self.beside('o', n)?.look(MAX)?.same(&p.before);
            }
            if p.after == Item::None {
                whole &= matches!(is, Item::None | Item::Other);
                continue;
            }
            let waits = match self.beside('n', n) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                r => r?.is_there()?,
            };
            let placed = is.same(&p.after);
            whole &= placed;
            // It isn't even moved away yet, and there it is: git did that.
            theirs |= p.before != Item::None && !aside && placed;
            twice += u32::from(aside && waits && placed);
        }
        // A file gets its name first and leaves our folder then. Only one can
        // have been cut off in between.
        theirs |= twice > 1;
        Ok(match (whole, theirs) {
            (true, _) => Found::Whole,
            (_, true) => Found::Theirs,
            _ => Found::Ours,
        })
    }

    /// Leave everything as somebody made it since. Only a file that would be
    /// missing because of us gets its place again. Returns the others whose
    /// old content is only beside the files.
    fn leave(&self, then: &Note, now: &Note) -> io::Result<Vec<String>> {
        let mut left = Vec::new();
        for (n, p) in self.pieces.iter().enumerate() {
            if p.before == Item::None || !self.is_aside(n)? {
                continue;
            }
            let was = |t: &Note| t.tracked.get(n).copied().unwrap_or(false);
            // Git doesn't know it any more: whoever did that wanted it gone.
            let gone = was(then) && !was(now);
            let at = self.at(p, !gone).ok().flatten();
            if !gone && let Some(at) = &at {
                match self.beside('o', n)?.put_at(at) {
                    Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                    _ => {}
                }
            }
            if !at.is_some_and(|a| a.look(MAX).is_ok_and(|i| i.same(&p.before))) {
                left.push(String::from_utf8_lossy(&p.name).into_owned());
            }
        }
        Ok(left)
    }

    /// Remove the folder beside the files.
    fn clear(&self) -> io::Result<()> {
        // Somebody who had an old one open may have written on until now. That
        // is nowhere else, so it all stays; git doesn't see it.
        for (n, p) in self.pieces.iter().enumerate() {
            if p.before != Item::None
                && self.is_aside(n)?
                && !self.beside('o', n)?.look(MAX)?.same(&p.before)
            {
                return Err(io::Error::other("a file was written to"));
            }
        }
        for n in 0..self.pieces.len() {
            for kind in ['n', 'x', 'o'] {
                match self.beside(kind, n).and_then(|s| s.remove()) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
        }
        // Last: until then git must not see the others.
        match self.ignores().and_then(|s| s.remove()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        if let Some(s) = self.root.spot(self.dir.as_bytes(), false)? {
            match s.remove_dir() {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    /// Remove the folders of a file that is gone, as long as they are empty.
    fn tidy(&self, name: &[u8]) {
        let mut left = name;
        while let Some(cut) = left.iter().rposition(|b| *b == b'/') {
            left = &left[..cut];
            if left == self.prefix.as_bytes() {
                return;
            }
            let gone = self
                .root
                .spot(left, false)
                .is_ok_and(|s| s.is_some_and(|s| s.remove_dir().is_ok()));
            if !gone {
                return;
            }
        }
    }
}

fn work<'a>(plan: &'a Plan, id: &str, prefix: &str) -> io::Result<Work<'a>> {
    Ok(Work {
        prefix: prefix.into(),
        root: Root::open(&plan.top)?,
        dir: format!("{WORK}{id}"),
        pieces: &plan.pieces,
    })
}

/// Make every file what it is after, or none. The project is at `prefix`.
fn swap(store: &Store, id: &str, plan: &Plan, prefix: &str, between: Between) -> Result<Outcome> {
    let w = work(plan, id, prefix).map_err(io_err)?;
    // A name that may not be written, or a link on the way: before anything
    // else.
    for p in &plan.pieces {
        w.at(p, false)
            .map_err(|e| format!("{}: {e}", String::from_utf8_lossy(&p.name)))?;
    }
    fs::write(store.file(id, "at"), Note::of(plan, prefix).text()).map_err(io_err)?;
    store.save(id, plan)?;
    let r = (|| {
        between("saved").map_err(|()| Halt::Crash)?;
        w.make()?;
        w.swap(between)?;
        // From here on it counts.
        store.turn(id, "going", "done").map_err(Halt::Said)?;
        between("done").map_err(|()| Halt::Crash)
    })();
    match r {
        Ok(()) => {
            finish(&w);
            store.forget_old();
            Ok(Outcome::Done)
        }
        Err(Halt::Crash) => Err("crash".into()),
        Err(why) => {
            back(store, id, &w)?;
            match why {
                Halt::Said(e) => Err(e),
                _ => Ok(Outcome::Changed),
            }
        }
    }
}

fn finish(w: &Work) {
    // What stays behind is only a copy, and goes with the next one.
    let _ = w.clear();
    for p in w.pieces.iter().filter(|p| p.after == Item::None) {
        w.tidy(&p.name);
    }
}

fn back(store: &Store, id: &str, w: &Work) -> Result<()> {
    let taken = w.back().map_err(|e| {
        format!(
            "it could not be put back as it was: {e}. All files are in {}",
            store.file(id, "going").display()
        )
    })?;
    if taken.is_empty() {
        let _ = w.clear();
        let _ = fs::remove_file(store.file(id, "going"));
        return Ok(());
    }
    // The copy has the old one, and nobody may lose the new one.
    match keep(store, id, w, &taken) {
        Ok(()) => drop(fs::remove_file(store.file(id, "going"))),
        // In one piece then, better than not at all.
        Err(_) => {
            let _ = fs::remove_dir_all(store.file(id, "kept"));
            store.turn(id, "going", "kept")?;
        }
    }
    let _ = w.clear();
    Err(format!(
        "{} was saved by somebody else in this very moment, and that stays. The file as it was \
         before is in {}",
        taken.join(", "),
        store.file(id, "kept").display()
    ))
}

/// The files `names` as they were before, as files anybody can open.
fn keep(store: &Store, id: &str, w: &Work, names: &[String]) -> io::Result<()> {
    let dir = store.file(id, "kept");
    fs::create_dir(&dir)?;
    let root = Root::open(&dir)?;
    for p in w.pieces {
        if names.iter().any(|n| *n == String::from_utf8_lossy(&p.name)) {
            let at = root.spot(&p.name, true)?.ok_or(io::ErrorKind::NotFound)?;
            at.write(&p.before)?;
        }
    }
    Ok(())
}

/// Old copies go. Not while an undo is going on.
pub(crate) fn tidy(shelf: &Path) {
    let dir = shelf.with_file_name("undo");
    let lock = File::options().write(true).open(dir.join("lock"));
    if let Ok(lock) = lock
        && lock.try_lock().is_ok()
    {
        Store { dir, _lock: lock }.forget_old();
    }
}

/// Finish `id`, which was cut off in the middle.
fn resume(store: &Store, id: &str, plan: &Plan) -> Result<()> {
    let then = store.note(id);
    // The folder may be away, on a disk that isn't plugged in.
    let Ok(w) = work(plan, id, &then.prefix) else {
        return Ok(());
    };
    w.rescue().map_err(io_err)?;
    let now = Note::of(plan, &then.prefix);
    match w.found(&then, &now).map_err(io_err)? {
        Found::Whole => {
            store.turn(id, "going", "done")?;
            finish(&w);
            return Ok(());
        }
        Found::Ours => return back(store, id, &w),
        Found::Theirs => {}
    }
    let left = w.leave(&then, &now).map_err(io_err)?;
    if !left.is_empty() {
        let to = store.file(id, "kept");
        // Cut off here too, the last time.
        let _ = fs::remove_dir_all(&to);
        keep(store, id, &w, &left).map_err(io_err)?;
        let names = crate::staying::few(&left);
        let told = format!("{}\n{names}", plan.top.to_string_lossy());
        fs::write(store.file(id, "told"), told).map_err(io_err)?;
    }
    fs::remove_file(store.file(id, "going")).map_err(io_err)?;
    let _ = w.clear();
    match left.is_empty() {
        true => Ok(()),
        false => Err(format!(
            "it was cut off, and the folder was changed since, so it stays as it is. As they \
             were before, {} are in {}",
            crate::staying::few(&left),
            store.file(id, "kept").display()
        )),
    }
}

/// For who looks at the repository `top`: files that an undo which was cut off
/// left alone, and where they are as they were.
pub(crate) fn told(shelf: &Path, top: &Path) -> Vec<String> {
    let dir = shelf.with_file_name("undo");
    let all = crate::shelf::names(&dir);
    let ids = all.iter().filter_map(|n| n.strip_suffix(".told"));
    ids.filter_map(|id| {
        let t = fs::read_to_string(dir.join(format!("{id}.told"))).ok()?;
        let (of, names) = t.split_once('\n')?;
        let at = dir.join(format!("{id}.kept"));
        (Path::new(of) == top && at.exists()).then(|| format!("{names} in {}", at.display()))
    })
    .collect()
}

fn recover_in(store: &Store) -> Result<()> {
    for (id, _) in store.all("old") {
        let _ = fs::remove_dir_all(store.file(&id, "old"));
    }
    let mut bad = Ok(());
    for (id, _) in store.all("going") {
        let Some(plan) = store.plan(&id, "going") else {
            continue;
        };
        if let Err(e) = resume(store, &id, &plan) {
            bad = Err(e);
        }
    }
    store.forget_old();
    for (id, _) in store.all("done").into_iter().take(3) {
        tidy_up(store, &id);
    }
    bad
}

/// Stopped after it counted: only the tidying is left.
fn tidy_up(store: &Store, id: &str) {
    if let Some(plan) = store.plan(id, "done")
        && fs::symlink_metadata(plan.top.join(format!("{WORK}{id}"))).is_ok()
        && let Ok(w) = work(&plan, id, &store.note(id).prefix)
    {
        finish(&w);
    }
}

/// Before somebody looks at a folder, or changes it: finish what an undo that
/// was cut off left there. `shelf` is next to the copies. One that is still
/// going on is waited for.
pub(crate) fn mend(dir: &Path, shelf: &Path) {
    crate::put::mend(shelf);
    crate::commit::mend(dir);
    let store = shelf.with_file_name("undo");
    let open = crate::shelf::names(&store);
    if open.iter().any(|n| n.ends_with(".going")) {
        // What can't be put back now is tried again the next time.
        let _ = recover(&store);
    }
    let top = dir.ancestors().find(|d| d.join(".git").exists());
    let all = top.map(crate::shelf::names).unwrap_or_default();
    let left: Vec<&str> = all.iter().filter_map(|n| n.strip_prefix(WORK)).collect();
    let ours = |id: &&&str| open.iter().any(|n| n.strip_suffix(".done") == Some(**id));
    let left: Vec<&&str> = left.iter().filter(ours).collect();
    if !left.is_empty()
        && let Ok(s) = Store::open(&store)
    {
        left.iter().for_each(|id| tidy_up(&s, id));
    }
}

/// After a crash: put back what was only half taken back. Nothing happens if
/// there is no such thing.
pub fn recover(store: &Path) -> Result<()> {
    if !store.is_dir() {
        return Ok(());
    }
    recover_in(&Store::open(store)?)
}

/// Is `id` done? For somebody who asked and lost the answer.
pub fn is_done(store: &Path, id: &str) -> Result<bool> {
    let s = Store::open(store)?;
    recover_in(&s)?;
    Ok(id_ok(id) && s.file(id, "done").exists())
}

// -------------------------------------------------------------- what to do

/// What to take back.
#[derive(Debug, Clone, Default)]
pub struct Wish {
    /// The trees the user looked at.
    pub old: String,
    pub new: String,
    pub edits: Vec<Edit>,
    /// They were compared without looking at spaces: lines that come back end
    /// like those around them.
    pub fit: bool,
}

/// The files `names` of `tree` as git puts them into the folder, in `to`.
pub(crate) fn export(g: &mut Git, lines: &[u8], to: &Path) -> Result<()> {
    fs::create_dir_all(to).map_err(io_err)?;
    let index = Temp::new(&g.dir()?, "export");
    g.index = Some(index.0.clone());
    let made = (|| {
        g.bytes(&["update-index", "-z", "--add", "--index-info"], lines)?;
        let to = format!("--prefix={}/", to.display());
        g.run(&[
            "-c",
            "core.longpaths=true",
            "checkout-index",
            "-q",
            "-a",
            &to,
        ])
    })();
    g.index = None;
    made.map(|_| ())
}

/// With the line ends that git stores.
pub(crate) fn plain(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    for (n, c) in b.iter().enumerate() {
        if *c != b'\r' || b.get(n + 1) != Some(&b'\n') {
            out.push(*c);
        }
    }
    out
}

/// The old file with the line ends that fit where its lines come back, at
/// `runs` of (new lines, old lines). `disk` and `disk_old` are what `git`
/// makes of `stored` and `stored_old`.
fn ends(
    disk: &[u8],
    stored: &[u8],
    disk_old: &[u8],
    stored_old: &[u8],
    runs: &[(Part, Part)],
    fit: bool,
) -> Vec<u8> {
    fn lines(b: &[u8]) -> Vec<&[u8]> {
        b.split_inclusive(|c| *c == b'\n').collect()
    }
    let crlf = |l: &[u8]| l.ends_with(b"\r\n");
    let (disk, stored) = (lines(disk), lines(stored));
    let (disk_old, stored_old) = (lines(disk_old), lines(stored_old));
    let mut out: Vec<Vec<u8>> = disk_old.iter().map(|l| l.to_vec()).collect();
    for ((at, n), (from, count)) in runs {
        // The line before, the one after, and then those that go.
        let (Some(at), Some(from)) = (at.checked_sub(1), from.checked_sub(1)) else {
            continue;
        };
        let (at, n) = (at as usize, *n as usize);
        let near = [at.wrapping_sub(1), at + n];
        let near = near.into_iter().chain(at..at + n);
        let near = near.filter_map(|i| Some((*disk.get(i)?, *stored.get(i)?)));
        let Some((d, s)) = near.into_iter().find(|(d, _)| d.ends_with(b"\n")) else {
            continue;
        };
        let from = from as usize;
        for i in from..from + *count as usize {
            let (Some(l), Some(was)) = (out.get_mut(i), stored_old.get(i)) else {
                break;
            };
            if !l.ends_with(b"\n") {
                continue;
            }
            // Git changes the ends here, or keeps them as they are.
            let two = if fit || crlf(d) != crlf(s) {
                crlf(d)
            } else {
                crlf(was)
            };
            l.truncate(l.len() - if crlf(l) { 2 } else { 1 });
            l.extend_from_slice(if two { b"\r\n" } else { b"\n" });
        }
    }
    out.concat()
}

/// `new`, which was put together from `one` and `two`, with the end that each
/// line has there: in `one` first. Git would make them all alike.
pub(crate) fn ends_of(new: &[u8], one: &[u8], two: &[u8]) -> Vec<u8> {
    const FAR: usize = 1000;
    let text = |l: &[u8]| {
        let l = l.strip_suffix(b"\n").unwrap_or(l);
        l.strip_suffix(b"\r").unwrap_or(l).to_vec()
    };
    let from = [one, two].map(|b| b.split_inclusive(|c| *c == b'\n').collect::<Vec<_>>());
    let mut at = [0, 0];
    let mut last = None;
    let mut out = Vec::with_capacity(new.len());
    for line in new.split_inclusive(|c| *c == b'\n') {
        let words = text(line);
        let mut end = None;
        for (from, at) in from.iter().zip(&mut at) {
            let near = from.iter().skip(*at).take(FAR);
            let Some(n) = near.clone().position(|l| text(l) == words) else {
                continue;
            };
            let l = from[*at + n];
            *at += n + 1;
            if end.is_none() && l.ends_with(b"\n") {
                end = Some(l.ends_with(b"\r\n"));
            }
        }
        if !line.ends_with(b"\n") {
            out.extend_from_slice(line);
            continue;
        }
        last = end.or(last);
        match last {
            Some(two) => {
                out.extend_from_slice(&words);
                out.extend_from_slice(if two { b"\r\n" } else { b"\n" });
            }
            None => out.extend_from_slice(line),
        }
    }
    out
}

/// `item` with the rights the file has now, except for being a program.
fn like(item: Item, now: &Item) -> Item {
    match (item, now) {
        (Item::File { bytes, mode: m }, Item::File { mode: n, .. }) => {
            let mode = match (can_run(m), can_run(*n)) {
                (true, false) => n | (n & 0o444) >> 2,
                (false, true) => n & !0o111,
                _ => *n,
            };
            Item::File { bytes, mode }
        }
        (Item::File { bytes, mode }, _) => Item::File {
            bytes,
            mode: u32::from(can_run(mode)),
        },
        (i, _) => i,
    }
}

/// Is the folder, which is `tree` for git, what `want` says? That can have
/// more: files that git ignores, `before` as they were just read.
fn is_as_seen(
    g: &Git,
    tree: &str,
    want: &str,
    before: &std::collections::HashMap<Vec<u8>, Item>,
) -> Result<bool> {
    for (n, (is, want)) in differ(g, tree, want)? {
        if is.there() || !want.is_file() {
            return Ok(false);
        }
        // One that this isn't about can be what it wants.
        if let Some(item) = before.get(&n) {
            let same = match item {
                Item::File { bytes, .. } => plain(bytes) == plain(&blob(g, &want)?),
                _ => false,
            };
            if !same {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// `known`: what git knows of the folder, if `wish.new` has more.
fn plan(
    g: &mut Git,
    prefix: &str,
    store: &Store,
    id: &str,
    wish: &Wish,
    known: Option<&str>,
) -> Result<Option<Plan>> {
    let all = differ(g, &wish.old, &wish.new)?;
    let Some(names) = names(&all, prefix, &wish.edits) else {
        return Ok(None);
    };
    let root = Root::open(&g.top).map_err(io_err)?;
    // Read before the folder is compared with what the user saw: whatever
    // changes from now on is noticed there or in `swap`.
    let mut seen = HashSet::new();
    let (mut before, mut size) = (std::collections::HashMap::new(), 0);
    let mut lines = Vec::new();
    for n in names
        .iter()
        .flat_map(|n| std::iter::once(&n.path).chain(&n.was))
    {
        if !seen.insert(n.clone()) {
            return Ok(None);
        }
        let shown = String::from_utf8_lossy(n).into_owned();
        let (old, new) = &all[n];
        if crate::files::is_login(&g.path(n)) {
            return Err(format!("{shown} is a sign-in, which Mellifer never reads."));
        }
        if old.mode == "160000" || new.mode == "160000" {
            return Err(format!(
                "{shown} is a repository of its own; it can't be taken back here."
            ));
        }
        let bad = |e: io::Error| format!("{shown}: {e}");
        let item = match root.spot(n, false).map_err(bad)? {
            Some(s) if !new.there() => match s.look(MAX).map_err(bad)? {
                // Now a folder can be there. If it is empty once the files in
                // it are gone, the old file gets its place again.
                Item::Other | Item::None => Item::None,
                // Git only stopped tracking it: the file is the user's.
                _ => return Ok(None),
            },
            Some(s) => s.look(MAX).map_err(bad)?,
            None => Item::None,
        };
        if let Item::File { bytes, .. } = &item {
            size += bytes.len() as u64;
        }
        if item == Item::Other || size > MAX {
            return Err(match item {
                Item::Other => return Ok(None),
                _ => format!("{shown} is too large to keep a copy of, so it stays as it is."),
            });
        }
        before.insert(n.clone(), item);
        if old.there() {
            lines.extend(old.line(n));
        }
    }
    let is = snap::tree(g, prefix)?;
    if is != known.unwrap_or(&wish.new) || !is_as_seen(g, &is, &wish.new, &before)? {
        return Ok(None);
    }
    let out = store.dir.join(format!("{id}.old"));
    let _ = fs::remove_dir_all(&out);
    let after = (|| {
        export(g, &lines, &out)?;
        let from = Root::open(&out).map_err(io_err)?;
        let get = |n: &[u8]| -> Result<Item> {
            if !all[n].0.there() {
                return Ok(Item::None);
            }
            let s = from.spot(n, false).map_err(io_err)?;
            s.map_or(Ok(Item::None), |s| s.look(MAX)).map_err(io_err)
        };
        let mut pieces = Vec::new();
        for (e, n) in wish.edits.iter().zip(&names) {
            let now = &before[&n.path];
            let Some(runs) = &e.runs else {
                for name in std::iter::once(&n.path).chain(&n.was) {
                    pieces.push(Piece {
                        name: name.clone(),
                        after: like(get(name)?, &before[name]),
                        before: before[name].clone(),
                    });
                }
                continue;
            };
            let from = n.was.as_ref().unwrap_or(&n.path);
            let old = get(from)?;
            let old_text = match &old {
                Item::File { bytes, .. } => &bytes[..],
                _ => b"",
            };
            let Item::File { bytes, mode } = now else {
                return Err(format!("{} can only be taken back as a whole.", e.path));
            };
            // Lines are counted in what git stores. A file in UTF-16 or with
            // a filter has others on the disk.
            let stored = blob(g, &all[&n.path].1)?;
            let stored_old = blob(g, &all[from].0)?;
            if plain(&stored) != plain(bytes) || plain(&stored_old) != plain(old_text) {
                return Err(format!(
                    "git stores {} in another form, so it can only be taken back as a whole.",
                    e.path
                ));
            }
            let runs: Vec<_> = runs.iter().map(|r| (r.new, r.old)).collect();
            // `core.autocrlf` would give every file the same line ends. The
            // one on the disk can have others.
            let ended = ends(bytes, &stored, old_text, &stored_old, &runs, wish.fit);
            let Some(text) = splice(bytes, &ended, &runs) else {
                return Ok(None);
            };
            pieces.push(Piece {
                name: n.path.clone(),
                before: now.clone(),
                after: Item::File {
                    bytes: text,
                    mode: *mode,
                },
            });
        }
        Ok(Some(pieces))
    })();
    let _ = fs::remove_dir_all(&out);
    let Some(mut pieces) = after? else {
        return Ok(None);
    };
    pieces.retain(|p| !p.before.same(&p.after));
    let low = |n: &[u8]| String::from_utf8_lossy(n).to_lowercase();
    for p in pieces.iter().filter(|p| p.before == Item::None) {
        let taken = root.spot(&p.name, false).ok().flatten();
        let taken = taken.is_some_and(|s| s.is_taken().unwrap_or(false));
        let goes = |o: &&Piece| o.after == Item::None && low(&o.name) == low(&p.name);
        let differs = names.iter().flat_map(|n| n.was.iter().chain([&n.path]));
        let other = differs
            .chain(all.keys())
            .find(|o| **o != p.name && low(o) == low(&p.name));
        if let (true, Some(o), None) = (taken, other, pieces.iter().find(goes)) {
            return Err(format!(
                "{} and {} are one file on this disk, so they can only be taken back together.",
                String::from_utf8_lossy(&p.name),
                String::from_utf8_lossy(o)
            ));
        }
    }
    Ok((!pieces.is_empty()).then(|| Plan {
        top: g.top.clone(),
        pieces,
    }))
}

/// What a file gets: its name, what is there now, and what git makes of the
/// new one.
pub(crate) type Fit<'a> = &'a dyn Fn(&[u8], &[u8], Vec<u8>) -> Vec<u8>;

/// The same for trees that are partly in the folders `also`: whoever compared
/// them may have put them together from several places. `fit` has the last word
/// about line ends. `seen` is the folder without the files that git ignores, if
/// `wish.new` has some.
pub(crate) fn replace(
    dir: &Path,
    store: &Path,
    id: &str,
    wish: &Wish,
    also: &[PathBuf],
    fit: Fit,
    seen: Option<&str>,
) -> Result<Outcome> {
    undo_from(dir, store, id, wish, (also, fit, seen), &mut |_| Ok(()))
}

#[cfg(test)]
fn undo_with(dir: &Path, store: &Path, id: &str, wish: &Wish, between: Between) -> Result<Outcome> {
    undo_from(dir, store, id, wish, (&[], &|_, _, b| b, None), between)
}

fn undo_from(
    dir: &Path,
    store: &Path,
    id: &str,
    wish: &Wish,
    (also, fit, seen): (&[PathBuf], Fit, Option<&str>),
    between: Between,
) -> Result<Outcome> {
    if !id_ok(id) {
        return Err("an undo needs a proper name".into());
    }
    let store = Store::open(store)?;
    recover_in(&store)?;
    let (mut g, prefix) = snap::open(dir, Shelf::beside(&store.dir).root())?;
    for a in also {
        if !g.also.contains(a) {
            g.also.push(a.clone());
        }
    }
    if !snap::find(&mut g, &wish.old) || !snap::find(&mut g, &wish.new) {
        return Ok(Outcome::Changed);
    }
    match plan(&mut g, &prefix, &store, id, wish, seen)? {
        Some(mut plan) => {
            for p in &mut plan.pieces {
                let old = match &p.before {
                    Item::File { bytes, .. } => &bytes[..],
                    _ => b"",
                };
                if let Item::File { bytes, .. } = &mut p.after {
                    *bytes = fit(&p.name, old, std::mem::take(bytes));
                }
            }
            swap(&store, id, &plan, &prefix, between)
        }
        None => Ok(Outcome::Changed),
    }
}

/// Take back `wish` in the folder `dir`. The copies go into `store`; `id` is
/// new, and brings it all back with [`redo`].
pub fn undo(dir: &Path, store: &Path, id: &str, wish: &Wish) -> Result<Outcome> {
    replace(dir, store, id, wish, &[], &|_, _, b| b, None)
}

fn redo_with(store: &Path, id: &str, new: &str, between: Between) -> Result<Outcome> {
    if !id_ok(id) || !id_ok(new) {
        return Err("an undo needs a proper name".into());
    }
    let store = Store::open(store)?;
    recover_in(&store)?;
    let mut p = store
        .plan(id, "done")
        .ok_or("The copy of these files is gone, so they can't be brought back.")?;
    for p in &mut p.pieces {
        std::mem::swap(&mut p.before, &mut p.after);
    }
    let r = swap(&store, new, &p, &store.note(id).prefix, between)?;
    if r == Outcome::Done {
        let _ = fs::remove_file(store.file(id, "done"));
    }
    Ok(r)
}

/// Bring back what undo `id` took away. That is an undo of its own, `new`,
/// and can be taken back the same way.
pub fn redo(store: &Path, id: &str, new: &str) -> Result<Outcome> {
    // First: a copy that was brought by `id` has work again that the folder
    // lacks. The other way round, a crash in between would hide it.
    let copy = crate::copy::taken_back(Shelf::beside(store).root(), id);
    let r = redo_with(store, id, new, &mut |_| Ok(()));
    if !matches!(r, Ok(Outcome::Done))
        && let Some(c) = copy
    {
        c.not();
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Part, Run};
    use crate::snap::tests::{git, repo, shelf};
    use std::collections::BTreeMap;
    use std::fs::write;

    struct Env {
        _t: tempfile::TempDir,
        dir: PathBuf,
        store: PathBuf,
    }

    impl Env {
        fn new() -> Env {
            let (t, dir) = repo();
            let store = t.path().join("store");
            Env { _t: t, dir, store }
        }

        fn wish(&self, edits: Vec<Edit>) -> Wish {
            Wish {
                old: git(&self.dir, &["rev-parse", "HEAD^{tree}"]),
                new: snap::now(&self.dir, &shelf(&self.dir)).unwrap(),
                edits,
                fit: false,
            }
        }

        fn undo(&self, id: &str, w: &Wish) -> Outcome {
            undo(&self.dir, &self.store, id, w).unwrap()
        }

        fn write(&self, name: &str, text: impl AsRef<[u8]>) {
            let p = self.dir.join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            write(p, text).unwrap();
        }

        fn read(&self, name: &str) -> String {
            String::from_utf8(fs::read(self.dir.join(name)).unwrap()).unwrap()
        }

        /// Every file and folder there is, git's aside.
        fn all(&self) -> BTreeMap<String, Vec<u8>> {
            let mut out = BTreeMap::new();
            let mut todo = vec![self.dir.clone()];
            while let Some(d) = todo.pop() {
                for e in fs::read_dir(d).unwrap().flatten() {
                    let p = e.path();
                    let name = p.strip_prefix(&self.dir).unwrap();
                    let name = name.to_string_lossy().replace('\\', "/");
                    if name == ".git" {
                        continue;
                    }
                    let m = fs::symlink_metadata(&p).unwrap();
                    if m.is_symlink() {
                        let to = fs::read_link(&p).unwrap();
                        out.insert(name, to.to_string_lossy().into_owned().into());
                    } else if m.is_dir() {
                        out.insert(name + "/", vec![]);
                        todo.push(p);
                    } else {
                        out.insert(name, fs::read(&p).unwrap());
                    }
                }
            }
            out
        }
    }

    fn whole(p: &str) -> Edit {
        Edit {
            path: p.into(),
            ..Edit::default()
        }
    }

    fn some(p: &str, runs: &[(Part, Part)]) -> Edit {
        let run = |r: &(Part, Part)| Run { old: r.0, new: r.1 };
        Edit {
            path: p.into(),
            was: None,
            runs: Some(runs.iter().map(run).collect()),
        }
    }

    /// Changed, new in a new folder, deleted and moved.
    fn busy() -> (Env, Vec<Edit>) {
        // Made once: some tests want many of them.
        static ONE: std::sync::OnceLock<(Env, Vec<Edit>)> = std::sync::OnceLock::new();
        let (one, edits) = ONE.get_or_init(make_busy);
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("shop");
        copy(&one.dir, &dir);
        let dir = mellifer_sys::canonicalize(&dir).unwrap();
        let store = t.path().join("store");
        // What was picked is on the other one's shelf.
        snap::now(&dir, &shelf(&dir)).unwrap();
        (Env { _t: t, dir, store }, edits.clone())
    }

    fn copy(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        for e in fs::read_dir(from).unwrap().flatten() {
            let at = to.join(e.file_name());
            match e.file_type().unwrap().is_dir() {
                true => copy(&e.path(), &at),
                false => drop(fs::copy(e.path(), at).unwrap()),
            }
        }
    }

    /// The same, and what its undo comes to. Without asking git each time.
    fn planned() -> (Env, Plan) {
        static ONE: std::sync::OnceLock<Vec<Piece>> = std::sync::OnceLock::new();
        let (e, edits) = busy();
        let pieces = ONE.get_or_init(|| {
            let (mut g, prefix) = snap::open(&e.dir, &shelf(&e.dir)).unwrap();
            let store = Store::open(&e.store).unwrap();
            let p = plan(&mut g, &prefix, &store, "p", &e.wish(edits), None).unwrap();
            p.unwrap().pieces
        });
        let plan = Plan {
            top: e.dir.clone(),
            pieces: pieces.clone(),
        };
        (e, plan)
    }

    fn swap_with(e: &Env, id: &str, plan: &Plan, between: Between) -> Result<Outcome> {
        swap(&Store::open(&e.store).unwrap(), id, plan, "", between)
    }

    fn make_busy() -> (Env, Vec<Edit>) {
        let e = Env::new();
        e.write("dir/keep.txt", "keep\n");
        e.write("old/deep/gone.txt", "gone\r\n");
        e.write("from.txt", "1\n2\n3\n");
        git(&e.dir, &["add", "."]);
        git(&e.dir, &["commit", "-qm", "more"]);
        e.write("a.txt", "one\r\nTWO\nthree");
        e.write("fresh/deep/new.txt", "new\n");
        fs::remove_dir_all(e.dir.join("old")).unwrap();
        fs::rename(e.dir.join("from.txt"), e.dir.join("dir/to.txt")).unwrap();
        e.write("b.txt", "mine\n");
        let edits = vec![
            whole("a.txt"),
            whole("fresh/deep/new.txt"),
            whole("old/deep/gone.txt"),
            Edit {
                path: "dir/to.txt".into(),
                was: Some("from.txt".into()),
                runs: None,
            },
        ];
        (e, edits)
    }

    #[test]
    fn whole_files_there_and_back() {
        let (e, edits) = busy();
        let before = e.all();
        let index = fs::read(e.dir.join(".git/index")).unwrap();
        assert_eq!(e.undo("1", &e.wish(edits)), Outcome::Done);
        assert_eq!(e.read("a.txt"), "one\ntwo\nthree\n");
        assert_eq!(e.read("old/deep/gone.txt"), "gone\r\n");
        assert_eq!(e.read("from.txt"), "1\n2\n3\n");
        assert_eq!(e.read("b.txt"), "mine\n", "this one wasn't picked");
        assert!(!e.dir.join("fresh").exists() && !e.dir.join("dir/to.txt").exists());
        assert_eq!(git(&e.dir, &["status", "--porcelain"]), " M b.txt");
        assert!(!index.is_empty());
        let after = e.all();
        assert_eq!(redo(&e.store, "1", "2").unwrap(), Outcome::Done);
        assert_eq!(e.all(), before);
        // Twice is not possible, but taking back the bringing back is.
        assert!(redo(&e.store, "1", "3").is_err());
        assert_eq!(redo(&e.store, "2", "4").unwrap(), Outcome::Done);
        assert_eq!(e.all(), after);
    }

    #[test]
    fn single_changes_keep_the_bytes_around_them() {
        let e = Env::new();
        let old = b"a\r\nb\r\nc\r\nd\r\ne\xff".to_vec();
        e.write("w.txt", &old);
        git(&e.dir, &["add", "."]);
        git(&e.dir, &["commit", "-qm", "w"]);
        e.write("w.txt", b"a\r\nB\r\nc\r\nd\r\ne\xff\r\nmore\r\n");
        let w = e.wish(vec![some("w.txt", &[((2, 1), (2, 1))])]);
        assert_eq!(e.undo("1", &w), Outcome::Done);
        let now = fs::read(e.dir.join("w.txt")).unwrap();
        assert_eq!(now, b"a\r\nb\r\nc\r\nd\r\ne\xff\r\nmore\r\n");
        // The end of the file, which had no line break.
        let w = e.wish(vec![some("w.txt", &[((5, 1), (5, 2))])]);
        assert_eq!(e.undo("2", &w), Outcome::Done);
        assert_eq!(fs::read(e.dir.join("w.txt")).unwrap(), old);
        redo(&e.store, "2", "3").unwrap();
        assert_eq!(fs::read(e.dir.join("w.txt")).unwrap(), now);
        // Lines that aren't there.
        let w = e.wish(vec![some("w.txt", &[((5, 1), (50, 2))])]);
        assert_eq!(e.undo("4", &w), Outcome::Changed);
    }

    #[test]
    fn line_endings_that_git_converts() {
        let e = Env::new();
        git(&e.dir, &["config", "core.autocrlf", "true"]);
        e.write("a.txt", "one\r\nTWO\r\nthree\r\nfour\r\n");
        let w = e.wish(vec![some("a.txt", &[((2, 1), (2, 1))])]);
        assert_eq!(e.undo("1", &w), Outcome::Done);
        assert_eq!(e.read("a.txt"), "one\r\ntwo\r\nthree\r\nfour\r\n");
        assert_eq!(e.undo("2", &e.wish(vec![whole("a.txt")])), Outcome::Done);
        assert_eq!(e.read("a.txt"), "one\r\ntwo\r\nthree\r\n");
        redo(&e.store, "2", "3").unwrap();
        assert_eq!(e.read("a.txt"), "one\r\ntwo\r\nthree\r\nfour\r\n");
    }

    #[test]
    fn a_line_comes_back_with_the_ends_of_its_neighbours() {
        // On the disk the file has LF; git would write it with CRLF.
        let e = Env::new();
        git(&e.dir, &["config", "core.autocrlf", "true"]);
        e.write("a.txt", "one\nTWO\nthree\n");
        let w = e.wish(vec![some("a.txt", &[((2, 1), (2, 1))])]);
        assert_eq!(e.undo("1", &w), Outcome::Done);
        assert_eq!(e.read("a.txt"), "one\ntwo\nthree\n");
        // At the end, where there is only a line before.
        e.write("a.txt", "one\ntwo\n");
        let w = e.wish(vec![some("a.txt", &[((3, 1), (3, 0))])]);
        assert_eq!(e.undo("2", &w), Outcome::Done);
        assert_eq!(e.read("a.txt"), "one\ntwo\nthree\n");
        // A file with both kinds.
        e.write("a.txt", "one\nTWO\r\nTHREE\r\n");
        let w = e.wish(vec![some("a.txt", &[((3, 1), (3, 1))])]);
        assert_eq!(e.undo("3", &w), Outcome::Done);
        assert_eq!(e.read("a.txt"), "one\nTWO\r\nthree\r\n");
        // The ends are the change: they come back.
        git(&e.dir, &["config", "core.autocrlf", "false"]);
        e.write("a.txt", "one\r\ntwo\nthree\n");
        let w = e.wish(vec![some("a.txt", &[((1, 1), (1, 1))])]);
        assert_eq!(e.undo("4", &w), Outcome::Done);
        assert_eq!(e.read("a.txt"), "one\ntwo\nthree\n");
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_move_that_only_changed_the_case() {
        let names = |e: &Env| -> Vec<String> { e.all().into_keys().collect() };
        let e = Env::new();
        e.write("sub/x.txt", "deep\n");
        git(&e.dir, &["add", "."]);
        git(&e.dir, &["commit", "-qm", "sub"]);
        let before = e.all();
        git(&e.dir, &["mv", "a.txt", "A.txt"]);
        git(&e.dir, &["mv", "sub", "other"]);
        git(&e.dir, &["mv", "other", "Sub"]);
        assert!(names(&e).contains(&"A.txt".into()));
        let moved = |to: &str, was: &str| Edit {
            path: to.into(),
            was: Some(was.into()),
            runs: None,
        };
        let w = e.wish(vec![
            moved("A.txt", "a.txt"),
            moved("Sub/x.txt", "sub/x.txt"),
        ]);
        assert_eq!(e.undo("1", &w), Outcome::Done);
        assert_eq!(e.all(), before);
        // Nothing of it shows any more.
        assert_eq!(snap::now(&e.dir, &shelf(&e.dir)).unwrap(), w.old);
        assert_eq!(redo(&e.store, "1", "2").unwrap(), Outcome::Done);
        assert!(names(&e).contains(&"A.txt".into()) && names(&e).contains(&"Sub/x.txt".into()));

        // One that is new and one that is gone, taken back one by one.
        let e = Env::new();
        git(&e.dir, &["rm", "-q", "a.txt"]);
        e.write("A.txt", "quite another text\n");
        git(&e.dir, &["add", "A.txt"]);
        let all = e.all();
        let w = e.wish(vec![whole("a.txt")]);
        let r = undo(&e.dir, &e.store, "1", &w).unwrap_err();
        assert!(r.contains("one file on this disk"), "{r}");
        assert_eq!(e.all(), all);
        let w = e.wish(vec![whole("a.txt"), whole("A.txt")]);
        assert_eq!(e.undo("2", &w), Outcome::Done);
        assert_eq!(e.read("a.txt"), "one\ntwo\nthree\n");
        assert!(!names(&e).contains(&"A.txt".into()));
    }

    #[test]
    fn copies_go_when_they_are_old() {
        let e = Env::new();
        e.write("a.txt", "x\n");
        let w = e.wish(vec![whole("a.txt")]);
        assert_eq!(e.undo("1", &w), Outcome::Done);
        fs::create_dir(e.store.join("2.kept")).unwrap();
        write(e.store.join("2.kept/f"), "f").unwrap();
        write(e.store.join("3.kept"), "in one piece").unwrap();
        let left = || {
            let all = crate::shelf::names(&e.store);
            all.iter().filter(|n| *n != "lock").count()
        };
        recover(&e.store).unwrap();
        assert_eq!(left(), 4, "with a note of the undo");
        let old = std::time::SystemTime::now() - FORGET - Duration::from_secs(60);
        for n in ["1.done", "2.kept", "3.kept"] {
            age(&e.store.join(n), old);
        }
        // Without anything being undone.
        recover(&e.store).unwrap();
        assert_eq!(left(), 0);
    }

    /// Make a file or a folder look old.
    fn age(p: &Path, to: std::time::SystemTime) {
        let mut o = File::options();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(o.write(true), 0x0200_0000);
        #[cfg(not(windows))]
        o.read(true);
        o.open(p).unwrap().set_modified(to).unwrap();
    }

    #[test]
    fn what_an_undo_that_was_killed_left_is_no_change() {
        let (e, edits) = busy();
        let before = e.all();
        let w = e.wish(edits);
        // On a box the helper of one call dies with its connection.
        let store = shelf(&e.dir).with_file_name("undo");
        let mut die = |at: &str| match at {
            "all aside" => Err(()),
            _ => Ok(()),
        };
        assert!(undo_with(&e.dir, &store, "1", &w, &mut die).is_err());
        assert_ne!(e.all(), before);
        // A folder like that is not in a snapshot, whoever takes it.
        let (mut g, prefix) = snap::open(&e.dir, &shelf(&e.dir)).unwrap();
        let t = snap::tree(&mut g, &prefix).unwrap();
        let names = g.run(&["ls-tree", "-r", "--name-only", &t]).unwrap();
        assert!(!names.contains(WORK), "{names}");
        // And the next look puts the files back first.
        assert_eq!(snap::now(&e.dir, &shelf(&e.dir)).unwrap(), w.new);
        assert_eq!(e.all(), before);
    }

    #[test]
    fn what_a_killed_undo_left_goes_at_the_next_look() {
        for at in ["written", "aside", "placed", "done"] {
            let (e, edits) = busy();
            let w = e.wish(edits);
            let store = shelf(&e.dir).with_file_name("undo");
            let r = undo_with(&e.dir, &store, "1", &w, &mut |s| match s == at {
                true => Err(()),
                false => Ok(()),
            });
            assert!(r.is_err());
            // Newer ones, elsewhere.
            for n in 2..9 {
                write(store.join(format!("{n}.done")), "x").unwrap();
            }
            let left = |e: &Env| {
                crate::shelf::names(&e.dir)
                    .iter()
                    .any(|n| n.starts_with(WORK))
            };
            assert!(left(&e), "{at}");
            let said = git(&e.dir, &["status", "--porcelain", "-uall"]);
            assert!(!said.contains(WORK), "{at}: {said}");
            git(&e.dir, &["add", "-A", "-n"]);
            snap::now(&e.dir, &shelf(&e.dir)).unwrap();
            assert!(!left(&e), "{at}");
        }
    }

    #[test]
    fn an_empty_project_is_still_there() {
        let e = Env::new();
        e.write("web/src/w.txt", "w\n");
        let web = e.dir.join("web");
        let w = Wish {
            old: git(&e.dir, &["rev-parse", "HEAD^{tree}"]),
            new: snap::now(&web, &shelf(&e.dir)).unwrap(),
            edits: vec![whole("src/w.txt")],
            fit: false,
        };
        assert_eq!(undo(&web, &e.store, "1", &w).unwrap(), Outcome::Done);
        assert!(web.is_dir() && !web.join("src").exists());
        assert_eq!(redo(&e.store, "1", "2").unwrap(), Outcome::Done);
        assert_eq!(e.read("web/src/w.txt"), "w\n");
    }

    #[test]
    fn a_file_that_git_only_stopped_tracking_is_left_alone() {
        let e = Env::new();
        git(&e.dir, &["rm", "-q", "--cached", "a.txt"]);
        e.write(".gitignore", ".env\nnode_modules/\na.txt\n");
        e.write("a.txt", "the user went on\n");
        let w = e.wish(vec![whole("a.txt")]);
        assert_eq!(e.undo("1", &w), Outcome::Changed);
        assert_eq!(e.read("a.txt"), "the user went on\n");
    }

    #[test]
    fn another_version_is_left_alone() {
        let (e, edits) = busy();
        let w = e.wish(edits);
        e.write("b.txt", "saved since\n");
        let before = e.all();
        assert_eq!(e.undo("1", &w), Outcome::Changed);
        assert_eq!(e.all(), before);
        // And a redo when one of its files was edited.
        let (_, edits) = busy();
        assert_eq!(e.undo("2", &e.wish(edits)), Outcome::Done);
        e.write("a.txt", "one\ntwo\nthree\nfour\n");
        let before = e.all();
        assert_eq!(redo(&e.store, "2", "3").unwrap(), Outcome::Changed);
        assert_eq!(e.all(), before);
        e.write("a.txt", "one\ntwo\nthree\n");
        assert_eq!(redo(&e.store, "2", "4").unwrap(), Outcome::Done);
    }

    #[test]
    fn a_crash_at_any_moment_loses_nothing() {
        for redoing in [false, true] {
            let mut at = 0u32;
            loop {
                let (e, plan) = planned();
                if redoing {
                    let r = swap_with(&e, "0", &plan, &mut |_| Ok(()));
                    assert_eq!(r, Ok(Outcome::Done));
                }
                let before = e.all();
                let mut left = at;
                let mut last = String::new();
                let mut between = |s: &str| {
                    last = s.into();
                    if left == 0 {
                        return Err(());
                    }
                    left -= 1;
                    Ok(())
                };
                let r = match redoing {
                    false => swap_with(&e, "1", &plan, &mut between),
                    true => redo_with(&e.store, "0", "1", &mut between),
                };
                if r == Ok(Outcome::Done) {
                    assert!(at > 10, "{at}");
                    break;
                }
                assert_eq!(r, Err("crash".into()));
                recover(&e.store).unwrap();
                // Everything was in its place: then it is done.
                if last == "done" || e.all() != before {
                    assert_eq!(redo(&e.store, "1", "2").unwrap(), Outcome::Done);
                }
                assert_eq!(e.all(), before, "after {at}: {last}");
                // And again, all the way.
                recover(&e.store).unwrap();
                assert_eq!(e.all(), before);
                at += 1;
            }
        }
    }

    /// Killed in the middle, then the user throws everything away: that stays.
    #[test]
    fn what_was_reset_after_a_crash_stays_reset() {
        for stop in 1.. {
            let mut e = Env::new();
            e.store = shelf(&e.dir).with_file_name("undo");
            for n in 0..3 {
                e.write(&format!("f{n}.txt"), format!("old {n}\n"));
            }
            git(&e.dir, &["add", "."]);
            git(&e.dir, &["commit", "-qm", "files"]);
            for n in 0..3 {
                e.write(&format!("f{n}.txt"), format!("agent {n}\n"));
            }
            e.write("added.txt", "agent\n");
            git(&e.dir, &["add", "added.txt"]);
            let names = ["f0.txt", "added.txt", "f1.txt", "f2.txt"];
            let w = e.wish(names.map(whole).into());
            let (mut n, mut at) = (0, String::new());
            let r = undo_with(&e.dir, &e.store, "1", &w, &mut |s| {
                n += 1;
                at = s.into();
                if n == stop { Err(()) } else { Ok(()) }
            });
            if r.is_ok() {
                assert!(stop > 10);
                break;
            }
            git(&e.dir, &["reset", "-q", "--hard"]);
            let said = recover(&e.store);
            let _ = snap::now(&e.dir, &shelf(&e.dir));
            let kept = e.store.join("1.kept");
            assert_eq!(said.is_err(), kept.exists(), "{said:?}");
            // All as the undo wanted it: then it is done, and can be put back.
            let done = e.store.join("1.done").exists();
            assert!(at != "all aside" || done);
            if at == "aside" && !done {
                let f0 = fs::read_to_string(kept.join("f0.txt")).unwrap();
                assert_eq!(f0, "agent 0\n");
                let top = snap::open(&e.dir, &shelf(&e.dir)).unwrap().0.top;
                let told = told(&shelf(&e.dir), &top);
                assert!(told[0].contains("f0.txt"), "{told:?}");
            }
            for n in 0..3 {
                let is = e.read(&format!("f{n}.txt"));
                assert_eq!(is, format!("old {n}\n"), "{stop} {at}");
            }
            assert!(!e.dir.join("added.txt").exists(), "{stop} {at}");
            assert_eq!(git(&e.dir, &["status", "--porcelain"]), "", "{stop} {at}");
        }
    }

    /// The same with a command that git keeps no note of.
    #[test]
    fn what_was_checked_out_after_a_crash_stays() {
        for stop in 1.. {
            let e = Env::new();
            for f in ["a.txt", "b.txt", "c.txt"] {
                e.write(f, "old\n");
            }
            git(&e.dir, &["add", "."]);
            git(&e.dir, &["commit", "-qm", "files"]);
            for f in ["a.txt", "b.txt", "c.txt"] {
                e.write(f, "agent\n");
            }
            let w = e.wish(["a.txt", "b.txt", "c.txt"].map(whole).into());
            let mut n = 0;
            let r = undo_with(&e.dir, &e.store, "1", &w, &mut |_| {
                n += 1;
                if n == stop { Err(()) } else { Ok(()) }
            });
            if r.is_ok() {
                assert!(stop > 8);
                break;
            }
            git(&e.dir, &["checkout", "-q", "--", "."]);
            let _ = recover(&e.store);
            for f in ["a.txt", "b.txt", "c.txt"] {
                assert_eq!(e.read(f), "old\n", "{stop} {f}");
            }
        }
    }

    #[test]
    fn a_crash_between_two_names_of_a_file() {
        for (at, then) in [(1, "a.txt"), (2, "b.txt")] {
            let e = Env::new();
            e.write("a.txt", "agent\n");
            e.write("b.txt", "agent\n");
            e.write("c.txt", "agent\n");
            let before = e.all();
            let w = e.wish(["a.txt", "b.txt", "c.txt"].map(whole).into());
            let mut n = 0;
            let r = undo_with(&e.dir, &e.store, "1", &w, &mut |s| {
                n += u32::from(s == "all aside" || s == "placed");
                if n == at { Err(()) } else { Ok(()) }
            });
            assert!(r.is_err());
            let beside = e.dir.join(format!("{WORK}1/n{}", at - 1));
            fs::hard_link(beside, e.dir.join(then)).unwrap();
            let r = recover(&e.store);
            // All of it, or nothing.
            let now = e.all();
            let done = e.read("a.txt") != "agent\n" && e.read("b.txt") != "agent\n";
            assert!(r.is_ok() && (now == before || done), "{at}: {r:?} {now:?}");
        }
    }

    #[test]
    fn a_crash_while_putting_back() {
        // The old file has its name again and is still beside the files.
        let (e, edits) = busy();
        let before = e.all();
        let w = e.wish(edits);
        let r = undo_with(&e.dir, &e.store, "1", &w, &mut |s| match s {
            "all aside" => Err(()),
            _ => Ok(()),
        });
        assert!(r.is_err());
        let aside = e.dir.join(".mellifer-undo-1/o0");
        fs::hard_link(&aside, e.dir.join("a.txt")).unwrap();
        recover(&e.store).unwrap();
        assert_eq!(e.all(), before);
    }

    #[test]
    fn a_save_that_was_on_its_way_out_at_a_crash_comes_back() {
        let (e, plan) = planned();
        let r = swap_with(&e, "1", &plan, &mut |s| match s {
            "all placed" => Err(()),
            _ => Ok(()),
        });
        assert!(r.is_err());
        // Saved after the look, taken away, and then the crash.
        let n = plan.pieces.iter().position(|p| p.name == b"a.txt").unwrap();
        e.write("a.txt", "MINE\n");
        let x = e.dir.join(format!(".mellifer-undo-1/x{n}"));
        fs::rename(e.dir.join("a.txt"), x).unwrap();
        recover(&e.store).unwrap_err();
        assert_eq!(e.read("a.txt"), "MINE\n");
        assert!(e.store.join("1.kept").is_dir());
        assert!(!e.dir.join(".mellifer-undo-1").exists());
    }

    #[test]
    fn what_was_written_into_an_old_file_until_the_end_stays() {
        let (e, plan) = planned();
        let n = plan.pieces.iter().position(|p| p.name == b"a.txt").unwrap();
        let old = e.dir.join(format!(".mellifer-undo-1/o{n}"));
        let r = swap_with(&e, "1", &plan, &mut |s| {
            if s == "done" {
                fs::write(&old, "written on\n").unwrap();
            }
            Ok(())
        });
        assert_eq!(r, Ok(Outcome::Done));
        assert_eq!(fs::read_to_string(&old).unwrap(), "written on\n");
    }

    #[test]
    fn an_edit_at_any_moment_is_kept() {
        for name in [
            "a.txt",
            "fresh/deep/new.txt",
            "old/deep/gone.txt",
            "from.txt",
        ] {
            let mut at = 0u32;
            loop {
                let (e, plan) = planned();
                let before = e.all();
                let mut left = at;
                let mut edited = None;
                let r = swap_with(&e, "1", &plan, &mut |s| {
                    if left == 0 && edited.is_none() {
                        edited = Some(s.to_string());
                        e.write(name, "MINE\n");
                    }
                    left = left.saturating_sub(1);
                    Ok(())
                });
                let Some(when) = edited else {
                    assert!(at > 10);
                    break;
                };
                assert_eq!(e.read(name), "MINE\n", "{name} at {at}: {when}: {r:?}");
                let mut now = e.all();
                if r != Ok(Outcome::Done) {
                    // Everything else is as it was.
                    let mut before = before;
                    for m in [&mut now, &mut before] {
                        m.remove(name);
                        m.retain(|k, _| !k.ends_with('/'));
                    }
                    assert_eq!(now, before, "{name} at {at}: {when}");
                }
                // The old content is there or in a copy.
                let mut kept = fs::read_dir(&e.store).unwrap().flatten();
                if matches!(&r, Err(m) if m.contains("somebody else")) {
                    let kept = kept.find(|f| f.path().extension().is_some_and(|e| e == "kept"));
                    // As a file that the user can open.
                    assert!(kept.unwrap().path().is_dir());
                }
                at += 1;
            }
        }
    }

    #[test]
    fn a_file_that_became_a_folder_and_one_that_became_a_file() {
        let e = Env::new();
        e.write("d/x.txt", "x\n");
        git(&e.dir, &["add", "."]);
        git(&e.dir, &["commit", "-qm", "d"]);
        fs::remove_file(e.dir.join("b.txt")).unwrap();
        e.write("b.txt/in.txt", "in\n");
        fs::remove_dir_all(e.dir.join("d")).unwrap();
        e.write("d", "a file\n");
        let before = e.all();
        let all = ["b.txt", "b.txt/in.txt", "d", "d/x.txt"].map(whole);
        let w = e.wish(all.to_vec());
        assert_eq!(e.undo("1", &w), Outcome::Done);
        assert_eq!(
            (e.read("b.txt"), e.read("d/x.txt")),
            ("x\n".into(), "x\n".into())
        );
        redo(&e.store, "1", "1a").unwrap();
        assert_eq!(e.all(), before);
        // With something else in the folder it stays.
        e.write("b.txt/.env", "SECRET\n");
        let with = e.all();
        assert_eq!(e.undo("1b", &w), Outcome::Changed);
        assert_eq!(e.all(), with);
        fs::remove_file(e.dir.join("b.txt/.env")).unwrap();
        let w = e.wish(vec![whole("d"), whole("d/x.txt")]);
        assert_eq!(e.undo("2", &w), Outcome::Done);
        assert_eq!(e.read("d/x.txt"), "x\n");
        redo(&e.store, "2", "3").unwrap();
        assert_eq!(e.all(), before);
    }

    #[test]
    fn a_path_that_leads_out_is_refused() {
        let e = Env::new();
        let out = e.dir.join("../out");
        fs::create_dir(&out).unwrap();
        write(out.join("x"), "theirs\n").unwrap();
        // A copy an agent could have written.
        for bad in ["../out/x", ".git/config", "a/../../out/x"] {
            let p = Plan {
                top: e.dir.clone(),
                pieces: vec![Piece {
                    name: bad.into(),
                    before: Item::File {
                        bytes: b"theirs\n".to_vec(),
                        mode: 0,
                    },
                    after: Item::None,
                }],
            };
            fs::create_dir_all(&e.store).unwrap();
            write(e.store.join("9.done"), p.bytes()).unwrap();
            assert!(redo(&e.store, "9", "10").is_err(), "{bad}");
        }
        assert_eq!(fs::read_to_string(out.join("x")).unwrap(), "theirs\n");
        let w = e.wish(vec![whole("../out/x")]);
        assert_eq!(e.undo("1", &w), Outcome::Changed);
    }

    #[test]
    fn only_the_folder_of_the_project() {
        let e = Env::new();
        e.write("web/w.txt", "w\n");
        git(&e.dir, &["add", "."]);
        git(&e.dir, &["commit", "-qm", "web"]);
        e.write("web/w.txt", "W\n");
        e.write("a.txt", "A\n");
        let web = e.dir.join("web");
        let w = Wish {
            old: git(&e.dir, &["rev-parse", "HEAD^{tree}"]),
            new: snap::now(&web, &shelf(&e.dir)).unwrap(),
            edits: vec![whole("w.txt")],
            fit: false,
        };
        assert_eq!(undo(&web, &e.store, "1", &w).unwrap(), Outcome::Done);
        assert_eq!(
            (e.read("web/w.txt"), e.read("a.txt")),
            ("w\n".into(), "A\n".into())
        );
    }

    #[test]
    fn copies_are_read_only_whole() {
        let p = Plan {
            top: "/x".into(),
            pieces: vec![Piece {
                name: b"n".to_vec(),
                before: Item::Link(b"to".to_vec()),
                after: Item::File {
                    bytes: vec![0, 1],
                    mode: 0o755,
                },
            }],
        };
        let b = p.bytes();
        let q = Plan::read(&b).unwrap();
        assert_eq!((q.top, q.pieces.len()), (p.top, 1));
        assert_eq!(q.pieces[0].after, p.pieces[0].after);
        assert_eq!(q.pieces[0].before, p.pieces[0].before);
        for cut in 0..b.len() {
            assert!(Plan::read(&b[..cut]).is_none(), "{cut}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn modes_and_links() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let e = Env::new();
        let set = |n: &str, m: u32| {
            fs::set_permissions(e.dir.join(n), fs::Permissions::from_mode(m)).unwrap();
        };
        let mode = |n: &str| fs::metadata(e.dir.join(n)).unwrap().mode() & 0o777;
        e.write("run.sh", "echo\n");
        set("run.sh", 0o755);
        symlink("a.txt", e.dir.join("link")).unwrap();
        git(&e.dir, &["add", "."]);
        git(&e.dir, &["commit", "-qm", "run"]);
        // Its rights stay, but it is a program again.
        e.write("run.sh", "changed\n");
        set("run.sh", 0o640);
        // A file became a link out of the folder, and a link a file.
        fs::remove_file(e.dir.join("b.txt")).unwrap();
        fs::write(e.dir.join("../out"), "x\n").unwrap();
        symlink("../out", e.dir.join("b.txt")).unwrap();
        fs::remove_file(e.dir.join("link")).unwrap();
        e.write("link", "no link\n");
        let before = e.all();
        let w = e.wish(["run.sh", "b.txt", "link"].map(whole).to_vec());
        assert_eq!(e.undo("1", &w), Outcome::Done);
        assert_eq!(mode("run.sh"), 0o750);
        assert_eq!(e.read("b.txt"), "x\n");
        assert!(
            !fs::symlink_metadata(e.dir.join("b.txt"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(
            fs::read_link(e.dir.join("link")).unwrap(),
            Path::new("a.txt")
        );
        assert_eq!(fs::read_to_string(e.dir.join("../out")).unwrap(), "x\n");
        assert_eq!(git(&e.dir, &["status", "--porcelain"]), "");
        redo(&e.store, "1", "2").unwrap();
        assert_eq!(e.all(), before);
        assert_eq!(mode("run.sh"), 0o640);
        let m = fs::metadata(&e.store).unwrap().mode() & 0o777;
        assert_eq!(m, 0o700, "the copies are the user's own");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_became_a_link_meanwhile() {
        let e = Env::new();
        e.write("d/x.txt", "x\n");
        git(&e.dir, &["add", "."]);
        git(&e.dir, &["commit", "-qm", "d"]);
        e.write("d/x.txt", "changed\n");
        let w = e.wish(vec![whole("d/x.txt")]);
        let out = e.dir.join("../out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("x.txt"), "changed\n").unwrap();
        let r = undo_with(&e.dir, &e.store, "1", &w, &mut |s| {
            if s == "saved" {
                fs::rename(e.dir.join("d"), e.dir.join("d2")).unwrap();
                std::os::unix::fs::symlink("../out", e.dir.join("d")).unwrap();
            }
            Ok(())
        });
        assert_ne!(r, Ok(Outcome::Done));
        assert_eq!(fs::read_to_string(out.join("x.txt")).unwrap(), "changed\n");
        assert_eq!(e.read("d2/x.txt"), "changed\n");
    }
}
