//! Puts the files of a move into a folder that has some already: all of them,
//! or the folder stays as it was.
//!
//! 1. git makes the new files in a folder beside the user's, so what can't be
//!    made is known before one is touched.
//! 2. The files that will change are copied to `carry/<folder>/before`, and
//!    `note` says what each of them is and will be.
//! 3. The old files are moved aside and looked at once more; then the new ones
//!    get their names. That fails if anything is there again.
//! 4. Git's side follows: HEAD and the index.
//!
//! When anything is not as expected the way back begins, and when everything
//! stops in between, whoever looks next goes it ([`mend`]). Only a file that
//! is exactly what is in the note is ever replaced or deleted. Another one
//! stays, and the copy of what was there before it is in `kept-<time>` then.

use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mellifer_sys::spot::{Item, Root, Spot};

use crate::carry::{Change, Git, Temp, words};
use crate::commit::Lock;
use crate::moves::{self, Moves};
use crate::shelf::{names, private};
use crate::undo::{FORGET, TELL};

type Result<T> = std::result::Result<T, String>;
type Name = Vec<u8>;

const MAGIC: &str = "mellifer-move 1";
/// The folder beside the files. A look knows the start of the name.
const WORK: &str = ".mellifer-undo-move";
/// In a copy that nobody needs: no file of a repository can have this name.
const DONE: &str = ".git";
/// Nothing is there; a folder.
const NONE: &str = "-";
const DIR: &str = "d";
/// A program that starts just now has our lock too until it runs.
const MOMENT: Duration = Duration::from_millis(300);
/// Files that get their name when they are whole.
const HALF: [&str; 2] = ["note.new", "state.new"];
/// The start of the name of a file with what is to be said of git's side.
const GIT_SAYS: &str = "git-";
/// In what [`saved`] says.
const NOW: &str = "in this very moment";

fn text(e: io::Error) -> String {
    e.to_string()
}

fn there(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn show(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}

fn saved(name: &[u8]) -> String {
    let name = show(name);
    format!("{name} was saved by somebody else {NOW}, so nothing was moved")
}

/// What a crash in a test says.
pub(crate) const CRASH: &str = "\0crash";

#[cfg(test)]
type Hook = Box<dyn FnMut(&str) -> bool>;
#[cfg(test)]
thread_local! {
    /// Called between the steps; `false` is a crash there.
    pub(crate) static HOOK: std::cell::RefCell<Option<Hook>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn step(_what: &str) -> Result<()> {
    #[cfg(test)]
    if !HOOK.with(|h| h.borrow_mut().as_mut().is_none_or(|f| f(_what))) {
        return Err(CRASH.into());
    }
    Ok(())
}

/// Kind, rights and content of what is at `at`, in short.
fn print(at: &Path) -> io::Result<String> {
    let m = match fs::symlink_metadata(at) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(NONE.into());
        }
        r => r?,
    };
    if m.is_dir() {
        return Ok(DIR.into());
    }
    let (mut a, mut b) = (DefaultHasher::new(), DefaultHasher::new());
    b.write_u8(1);
    if m.is_symlink() {
        fs::read_link(at)?.as_os_str().hash(&mut a);
        return Ok(format!("l{:x}", a.finish()));
    }
    if !m.is_file() {
        return Err(io::Error::other("it is neither a file nor a link"));
    }
    #[cfg(unix)]
    let mode = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o7777;
    #[cfg(not(unix))]
    let mode = u32::from(m.permissions().readonly());
    let (mut f, mut part, mut len) = (File::open(at)?, Vec::new(), 0);
    loop {
        part.clear();
        Read::by_ref(&mut f).take(1 << 20).read_to_end(&mut part)?;
        a.write(&part);
        b.write(&part);
        len += part.len();
        if part.len() < 1 << 20 {
            let (a, b) = (a.finish(), b.finish());
            return Ok(format!("f{mode:o}.{len}.{a:x}.{b:x}"));
        }
    }
}

fn is_file(print: &str) -> bool {
    print != NONE && print != DIR
}

/// Copy a file or a link, with its time: git takes it for unchanged then.
fn put(from: &Path, to: &Path, roots: (&Path, &Path), name: &[u8]) -> io::Result<()> {
    if let Some(d) = to.parent() {
        fs::create_dir_all(d)?;
    }
    let m = fs::symlink_metadata(from)?;
    if m.is_file() {
        fs::copy(from, to)?;
        // A file that nobody may write can keep its new time.
        if let (Ok(at), Ok(f)) = (m.modified(), File::options().write(true).open(to)) {
            let _ = f.set_modified(at);
        }
        return Ok(());
    }
    let spot = |root: &Path, make| {
        let s = Root::open(root)?.spot(name, make)?;
        s.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    };
    match spot(roots.0, false)?.look(0)? {
        l @ Item::Link(_) => spot(roots.1, true)?.write(&l),
        _ => Err(io::Error::other("it is neither a file nor a link")),
    }
}

// ------------------------------------------------------------------- the note

/// How far a move got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Far {
    /// The branch may be set, no file was touched.
    Branch,
    /// The files are being changed.
    Files,
    /// All files are there; HEAD and the index are being changed.
    Git,
    /// It counts, or all is back: only tidying is left.
    Through,
}

const FAR: [(Far, &str); 4] = [
    (Far::Branch, "branch"),
    (Far::Files, "files"),
    (Far::Git, "git"),
    (Far::Through, "through"),
];

/// A file, and what [`print`] says of it before and after.
#[derive(Debug, Clone, PartialEq)]
struct Piece {
    name: Name,
    was: String,
    new: String,
}

/// What git is told, and what it said before. A HEAD is `ref: <name>` or an
/// id.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Side {
    /// `refs/heads/…`, or empty.
    pub branch: String,
    /// Empty: there was none.
    pub branch_was: String,
    pub branch_new: String,
    pub head_was: String,
    pub head_new: String,
    /// The tree that the index gets.
    pub tree: String,
    /// What is carried, and what the folder had from the last move.
    pub snapshot: String,
    pub synced: String,
    /// The project's folder in the repository. It stays, even when empty.
    pub prefix: String,
}

impl Side {
    fn all(&mut self) -> [&mut String; 9] {
        [
            &mut self.branch,
            &mut self.branch_was,
            &mut self.branch_new,
            &mut self.head_was,
            &mut self.head_new,
            &mut self.tree,
            &mut self.snapshot,
            &mut self.synced,
            &mut self.prefix,
        ]
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Note {
    far: Far,
    top: String,
    /// The folder beside the files, and the one with the copies.
    work: String,
    before: String,
    /// How git was when the files began, see [`crate::undo::stamp`].
    stamp: String,
    /// There was an index, and `index` is its copy.
    index: bool,
    side: Side,
    /// Folders that weren't there, the innermost first.
    dirs: Vec<Name>,
    pieces: Vec<Piece>,
}

impl Note {
    fn save(&self, at: &Path) -> Result<()> {
        let far = FAR.iter().find(|f| f.0 == self.far).map_or("", |f| f.1);
        let index = if self.index { "y" } else { "" };
        let first = [
            MAGIC,
            far,
            &self.top,
            &self.work,
            &self.before,
            &self.stamp,
            index,
        ];
        let mut all: Vec<&[u8]> = first.iter().map(|w| w.as_bytes()).collect();
        let mut side = self.side.clone();
        let side = side.all();
        all.extend(side.iter().map(|s| s.as_bytes()));
        let n = self.dirs.len().to_string();
        all.push(n.as_bytes());
        all.extend(self.dirs.iter().map(|d| &d[..]));
        for p in &self.pieces {
            all.extend([&p.name[..], p.was.as_bytes(), p.new.as_bytes()]);
        }
        all.push(MAGIC.as_bytes());
        let new = at.join("note.new");
        let write = || {
            let mut f = File::create(&new)?;
            f.write_all(&all.join(&0))?;
            f.sync_all()?;
            drop(f);
            fs::rename(&new, at.join("note"))
        };
        write().map_err(|e| format!("{} can't be written: {e}", at.display()))
    }

    fn read(at: &Path) -> Option<Note> {
        let b = fs::read(at.join("note")).ok()?;
        let mut words: Vec<&[u8]> = b.split(|b| *b == 0).collect();
        if words.pop() != Some(MAGIC.as_bytes()) {
            return None;
        }
        let mut words = words.into_iter();
        let mut next = || String::from_utf8(words.next()?.to_vec()).ok();
        if next()? != MAGIC {
            return None;
        }
        let far = next()?;
        let far = FAR.iter().find(|f| f.1 == far)?.0;
        let (top, work, before, stamp) = (next()?, next()?, next()?, next()?);
        let index = next()? == "y";
        let mut side = Side::default();
        for s in side.all() {
            *s = next()?;
        }
        let n: usize = next()?.parse().ok()?;
        let dirs: Vec<Name> = words.by_ref().take(n).map(<[u8]>::to_vec).collect();
        let rest: Vec<&[u8]> = words.collect();
        let piece = |[name, was, new]: &[&[u8]; 3]| Piece {
            name: name.to_vec(),
            was: show(was),
            new: show(new),
        };
        Some(Note {
            far,
            top,
            work,
            before,
            stamp,
            index,
            side,
            dirs,
            pieces: rest.as_chunks::<3>().0.iter().map(piece).collect(),
        })
    }
}

// ------------------------------------------------------------------ the files

struct Files<'a> {
    root: Root,
    g: Git,
    note: &'a Note,
}

/// Names of files that are not as they were.
#[derive(Default)]
struct Other {
    /// There is a copy of what they were.
    changed: Vec<Name>,
    /// They weren't there.
    new: Vec<Name>,
}

impl<'a> Files<'a> {
    fn open(note: &'a Note) -> io::Result<Files<'a>> {
        let top = Path::new(&note.top);
        Ok(Files {
            root: Root::open(top)?,
            g: Git::at(top),
            note,
        })
    }

    /// What is at `name`, spelled like that.
    fn is(&self, name: &[u8]) -> io::Result<String> {
        match self.root.spot(name, false)? {
            Some(s) if s.is_there()? => print(&self.g.path(name)),
            _ => Ok(NONE.into()),
        }
    }

    /// The old file `n` is `o<n>` beside the others. `x<n>` is a new one on
    /// its way out.
    fn aside(&self, kind: char, n: usize) -> Name {
        format!("{}/{kind}{n}", self.note.work).into_bytes()
    }

    fn beside(&self, kind: char, n: usize) -> io::Result<Spot> {
        let s = self.root.spot(&self.aside(kind, n), false)?;
        s.ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn look(&self, kind: char, n: usize) -> io::Result<String> {
        print(&self.g.path(&self.aside(kind, n)))
    }

    /// The name of the new file, until it has its own.
    fn waits(&self, name: &[u8]) -> Name {
        [self.note.work.as_bytes(), b"/new/", name].concat()
    }

    /// Old files that somebody wrote into while they were beside the others.
    fn late(&self) -> Vec<(usize, &'a Piece)> {
        let all = self.note.pieces.iter().enumerate();
        let late = |p: &(usize, &Piece)| {
            let now = self.look('o', p.0);
            is_file(&p.1.was) && now.is_ok_and(|i| is_file(&i) && i != p.1.was)
        };
        all.filter(late).collect()
    }

    /// Remove the folders above `name` as long as they are empty.
    fn tidy(&self, name: &[u8]) {
        let mut left = name;
        while let Some(cut) = left.iter().rposition(|b| *b == b'/') {
            left = &left[..cut];
            if left == self.note.side.prefix.as_bytes() {
                return;
            }
            let s = self.root.spot(left, false);
            if !s.is_ok_and(|s| s.is_some_and(|s| s.remove_dir().is_ok())) {
                return;
            }
        }
    }

    fn swap(&self) -> Result<()> {
        let no = |p: &Piece, e: io::Error| {
            let name = show(&p.name);
            format!("{name} can't be changed: {e}. Another program may have it open")
        };
        let place = |p: &Piece, make| match self.root.spot(&p.name, make) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(saved(&p.name)),
            Err(e) => Err(no(p, e)),
            Ok(s) => s.ok_or_else(|| saved(&p.name)),
        };
        for (n, p) in self.note.pieces.iter().enumerate() {
            if p.was == NONE {
                match self.is(&p.name).map_err(|e| no(p, e))? {
                    i if !is_file(&i) => continue,
                    _ => return Err(saved(&p.name)),
                }
            }
            let at = place(p, false)?;
            if p.was == DIR {
                // A repository inside can have files of its own.
                if at.remove_dir().is_err() && p.new != NONE {
                    return Err(format!("{} has files in it", show(&p.name)));
                }
                continue;
            }
            let aside = self.beside('o', n).map_err(|e| no(p, e))?;
            match at.move_to(&aside) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(saved(&p.name)),
                r => r.map_err(|e| no(p, e))?,
            }
            step("aside")?;
            if self.look('o', n).map_err(|e| no(p, e))? != p.was {
                return Err(saved(&p.name));
            }
        }
        step("all aside")?;
        for p in self.note.pieces.iter().filter(|p| p.new == NONE) {
            self.tidy(&p.name);
        }
        for p in self.note.pieces.iter().filter(|p| p.new != NONE) {
            let at = place(p, true)?;
            let r = match p.new == DIR {
                true => at.make_dir(),
                false => {
                    let from = self.root.spot(&self.waits(&p.name), false);
                    from.and_then(|s| s.ok_or(io::ErrorKind::NotFound)?.put_at(&at))
                }
            };
            match r {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(saved(&p.name)),
                r => r.map_err(|e| no(p, e))?,
            }
            step("placed")?;
        }
        // Somebody may have had an old one open and written on.
        if let Some((_, p)) = self.late().first() {
            return Err(saved(&p.name));
        }
        step("all placed")
    }

    /// Put every old file back. `ours`: nobody worked on with git since, so
    /// what is exactly as we put it goes.
    fn back(&self, ours: bool) -> io::Result<Other> {
        let pieces = || self.note.pieces.iter().enumerate();
        for (n, p) in pieces().filter(|(_, p)| ours && p.new != NONE) {
            if is_file(&p.was) && self.look('o', n)? == NONE {
                // Not moved away yet, or back already.
                continue;
            }
            let Some(at) = self.root.spot(&p.name, false)? else {
                continue;
            };
            if p.new == DIR {
                let _ = at.remove_dir();
                continue;
            }
            match self.look('x', n)? {
                i if i == NONE => {}
                i if i == p.new => self.beside('x', n)?.remove()?,
                // Somebody's, and it ended between these lines.
                _ => self.beside('x', n)?.put_at(&at)?,
            }
            if self.is(&p.name)? != p.new {
                continue;
            }
            let x = self.beside('x', n)?;
            at.move_to(&x)?;
            step("out").map_err(io::Error::other)?;
            // It was saved in this very moment.
            if self.look('x', n)? != p.new {
                x.put_at(&at)?;
            }
        }
        for d in self.note.dirs.iter().filter(|_| ours) {
            if let Ok(Some(s)) = self.root.spot(d, false) {
                let _ = s.remove_dir();
            }
        }
        let mut other = Other::default();
        for (n, p) in pieces() {
            if p.was == DIR {
                // It was empty.
                if let Ok(Some(s)) = self.root.spot(&p.name, true) {
                    let _ = s.make_dir();
                }
                continue;
            }
            if p.was == NONE {
                if !matches!(&*self.is(&p.name)?, NONE | DIR) {
                    other.new.push(p.name.clone());
                }
                continue;
            }
            if self.look('o', n)? != NONE {
                let at = match self.root.spot(&p.name, true) {
                    // A file where its folder was.
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                    r => r?,
                };
                if let Some(at) = at {
                    match self.beside('o', n)?.put_at(&at) {
                        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                        _ => {}
                    }
                    step("in").map_err(io::Error::other)?;
                }
            }
            if self.is(&p.name)? != p.was {
                other.changed.push(p.name.clone());
            }
        }
        Ok(other)
    }
}

// ----------------------------------------------------------------- git's side

/// What HEAD is, as in [`Side`].
pub(crate) fn head(g: &Git) -> String {
    match g.run(&["symbolic-ref", "-q", "HEAD"]) {
        Ok(r) => format!("ref: {r}"),
        Err(_) => g.id("HEAD^{commit}").unwrap_or_default(),
    }
}

pub(crate) fn set_head(g: &Git, to: &str) -> Result<()> {
    set_head_for(GIT_WAIT, g, to)
}

fn set_head_for(wait: Duration, g: &Git, to: &str) -> Result<()> {
    let set = || match to.strip_prefix("ref: ") {
        Some(r) => g.run(&["symbolic-ref", "HEAD", r]),
        None => g.run(&["update-ref", "--no-deref", "HEAD", to]),
    };
    patient_for(wait, set).map(|_| ())
}

/// Does the index have what `tree` has, and nothing else?
fn has(g: &Git, tree: &str) -> bool {
    let (Ok(index), Ok(tree)) = (
        g.bytes(&["ls-files", "-s", "-z"], b""),
        g.bytes(&["ls-tree", "-r", "-z", tree], b""),
    ) else {
        return false;
    };
    // `<mode> <id> 0`, and `<mode> <kind> <id>`; then the name.
    let one = |w: &[u8], tree: bool| {
        let tab = w.iter().position(|b| *b == b'\t')?;
        let info = show(&w[..tab]);
        let [mode, a, b] = info.split(' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        let info = match tree {
            true => format!("{mode} {b} 0"),
            false => format!("{mode} {a} {b}"),
        };
        Some((info, w[tab + 1..].to_vec()))
    };
    let index: Vec<_> = words(&index).map(|w| one(w, false)).collect();
    index == words(&tree).map(|w| one(w, true)).collect::<Vec<_>>()
}

/// What is in the index, or in the copy `of` it. Its bytes say less: a mere
/// `git status` writes new times into it. `all`: with the marks of files.
fn listed(g: &Git, of: Option<PathBuf>, all: bool) -> Result<Vec<u8>> {
    let mut g = g.clone();
    g.index = of;
    let how = ["ls-files", "-s", "-z", "-v"];
    g.bytes(&how[..if all { 4 } else { 3 }], b"")
}

fn index_same(g: &Git, at: &Path, note: &Note, all: bool) -> Result<bool> {
    let was = match note.index {
        true => listed(g, Some(at.join("index")), all)?,
        false => Vec::new(),
    };
    Ok(listed(g, None, all)? == was)
}

/// Is the index as it was, or as the move makes it?
fn index_ours(g: &Git, at: &Path, note: &Note) -> Result<bool> {
    Ok(index_same(g, at, note, false)? || has(g, &note.side.tree))
}

/// How long another git may take; and when somebody only looks, who will look
/// again.
const GIT_WAIT: Duration = Duration::from_secs(5);
const LOOK_WAIT: Duration = Duration::from_millis(400);

fn busy(lock: &str) -> String {
    format!(
        "another git is at work in this folder. Try again when it is done. If none is running, \
         one broke off, and {lock} can be deleted"
    )
}

/// Run `f` again while another git holds what it needs.
pub(crate) fn patient<T>(f: impl FnMut() -> Result<T>) -> Result<T> {
    patient_for(GIT_WAIT, f)
}

fn patient_for<T>(wait: Duration, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let until = Instant::now() + wait;
    loop {
        match f() {
            Err(e) if e.contains(".lock") && e.contains("File exists") => {
                if Instant::now() > until {
                    let name = e.split('\'').find(|w| w.ends_with(".lock"));
                    return Err(busy(name.unwrap_or("its lock")));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            r => return r,
        }
    }
}

/// Wait until no other git changes the index.
pub(crate) fn wait_for_git(g: &Git) -> Result<()> {
    let dir = g.dir()?;
    let lock = dir.join("index.lock");
    patient(|| match there(&lock) {
        true if !Lock::clear(&dir) => Err(format!("'{}': File exists", lock.display())),
        _ => Ok(()),
    })
}

/// The index as it was, the way git changes it: nobody else can meanwhile.
fn index_back(wait: Duration, g: &Git, at: &Path, note: &Note) -> Result<()> {
    let dir = g.dir()?;
    let until = Instant::now() + wait;
    let _lock = loop {
        match Lock::take(&dir).map_err(text)? {
            Some(l) => break l,
            None if Instant::now() > until => {
                return Err(busy(&dir.join("index.lock").display().to_string()));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    if !index_ours(g, at, note)? {
        return Err("git's index was changed just now".into());
    }
    let index = dir.join("index");
    if !note.index {
        return fs::remove_file(&index).map_err(text);
    }
    let new = Temp::new(&dir, "index");
    (|| {
        let mut f = File::create(&new.0)?;
        f.write_all(&fs::read(at.join("index"))?)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&new.0, &index)
    })()
    .map_err(text)
}

// ------------------------------------------------------------------- the move

/// One that is under way. The folder is locked, see [`moves::hold`].
pub(crate) struct Move {
    at: PathBuf,
    note: Note,
}

/// Removes its folder at the end.
struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Let git make the new files in `to`, just as it makes them in the folder.
/// Whatever stops it (a filter, a name this disk can't have, no room) stops it
/// here.
fn make(g: &Git, m: &Moves, commit: &str, all: &[&Change], to: &Path) -> Result<()> {
    let mut lines = Vec::new();
    for c in all {
        lines.extend_from_slice(c.entry.as_bytes());
        lines.extend_from_slice(&c.name);
        lines.push(0);
    }
    // They say how the others are written.
    let tree = g.bytes(&["ls-tree", "-r", "-z", commit], b"")?;
    for w in words(&tree).filter(|w| w.ends_with(b".gitattributes")) {
        lines.extend_from_slice(w);
        lines.push(0);
    }
    let mut g = g.clone();
    let index = Temp::new(m.dir(), "some");
    g.index = Some(index.0.clone());
    g.bytes(&["update-index", "-z", "--index-info"], &lines)?;
    let tree = g.run(&["write-tree"])?;
    let index = Temp::new(m.dir(), "new");
    g.index = Some(index.0.clone());
    fs::create_dir(to).map_err(text)?;
    g.files = Some((g.dir()?, to.into()));
    let how = ["-c", "core.longpaths=true", "read-tree", "--reset", "-u"];
    g.run(&[&how[..], &["--no-sparse-checkout", &tree]].concat())
        .map_err(|e| format!("not every file can be made here, so nothing was changed: {e}"))?;
    Ok(())
}

impl Move {
    /// Everything that can be done without touching a file or git. `other`
    /// says which files are not as they were when the move was decided on;
    /// `skip`, which ones git was told to leave out.
    pub(crate) fn ready(
        g: &Git,
        m: &Moves,
        changes: &[Change],
        side: Side,
        skip: impl Fn(&[u8]) -> bool,
        other: impl Fn() -> Result<HashSet<Name>>,
    ) -> Result<Move> {
        let id = Temp::new(Path::new(""), "").0.display().to_string();
        let before = (1..).map(|n| match n {
            1 => "before".to_string(),
            n => format!("before-{n}"),
        });
        let mut before = before.skip_while(|b| there(&m.dir().join(b)));
        let mut mv = Move {
            at: m.dir().into(),
            note: Note {
                far: Far::Branch,
                top: g.top.to_string_lossy().into_owned(),
                work: format!("{WORK}{}", id.trim_start_matches("mellifer-")),
                before: before.next().unwrap_or_default(),
                stamp: String::new(),
                index: false,
                side,
                dirs: Vec::new(),
                pieces: Vec::new(),
            },
        };
        // From here on somebody else can tidy up.
        mv.note.save(&mv.at)?;
        match mv.prepare(g, m, changes, skip, other) {
            Err(e) => {
                if e != CRASH {
                    let _ = clear(&mv.at, &mv.note);
                }
                Err(e)
            }
            Ok(()) => Ok(mv),
        }
    }

    fn prepare(
        &mut self,
        g: &Git,
        m: &Moves,
        changes: &[Change],
        skip: impl Fn(&[u8]) -> bool,
        other: impl Fn() -> Result<HashSet<Name>>,
    ) -> Result<()> {
        let work = g.top.join(&self.note.work);
        fs::create_dir(&work).map_err(|e| format!("nothing can be put here: {e}"))?;
        // Git never sees it, however this ends.
        fs::write(work.join(".gitignore"), "*\n").map_err(text)?;
        let out = |c: &Change| skip(&c.name) && !there(&g.path(&c.name));
        let files = changes
            .iter()
            .filter(|c| c.kind != b'D' && !c.is_inside() && !out(c));
        let files: Vec<&Change> = files.collect();
        make(g, m, &self.note.side.snapshot, &files, &work.join("new"))?;
        step("made")?;

        let half = Gone(Temp::new(m.dir(), "before").0.clone());
        private(&half.0)?;
        let (mut pieces, mut dirs) = (Vec::new(), Vec::<Name>::new());
        let f = Files::open(&self.note).map_err(text)?;
        for c in changes {
            let bad = |e: io::Error| format!("{} can't be read: {e}", show(&c.name));
            let was = match f.is(&c.name).map_err(bad)? {
                // It goes when it is empty, or the move ends.
                i if i == DIR && c.kind == b'A' && !c.is_inside() => NONE.into(),
                i => i,
            };
            let new = match c.kind {
                b'D' => NONE.into(),
                // Its folder, if it is new. All else is its own.
                _ if c.is_inside() && (c.kind == b'A' || is_file(&was)) => DIR.into(),
                _ if c.is_inside() => continue,
                _ => f.is(&f.waits(&c.name)).map_err(bad)?,
            };
            if new == NONE && c.kind != b'D' {
                if was == NONE && skip(&c.name) {
                    continue;
                }
                return Err(format!(
                    "{} can't be made here, so nothing was changed. Another file may have the \
                     same name but for its case",
                    show(&c.name)
                ));
            }
            if was == new {
                continue;
            }
            if c.kind == b'A' && was != NONE {
                // It wasn't there when the move was decided on.
                return Err(saved(&c.name));
            }
            if is_file(&was) {
                let (from, to) = (g.path(&c.name), Git::at(&half.0).path(&c.name));
                put(&from, &to, (&g.top, &half.0), &c.name).map_err(bad)?;
                if print(&to).map_err(bad)? != was {
                    return Err(saved(&c.name));
                }
            }
            let above = c.name.iter().enumerate().filter(|(_, b)| **b == b'/');
            for d in above.map(|(i, _)| &c.name[..i]) {
                let is = fs::symlink_metadata(g.path(d));
                if !is.is_ok_and(|m| m.is_dir()) && !dirs.iter().any(|x| x == d) {
                    dirs.push(d.to_vec());
                }
            }
            pieces.push(Piece {
                name: c.name.clone(),
                was,
                new,
            });
        }
        drop(f);
        dirs.sort_by_key(|d| std::cmp::Reverse(d.iter().filter(|b| **b == b'/').count()));
        (self.note.pieces, self.note.dirs) = (pieces, dirs);
        // The copies are of what the move was decided on, or it ends here.
        let other = other()?;
        if let Some(p) = self.note.pieces.iter().find(|p| other.contains(&p.name)) {
            return Err(saved(&p.name));
        }
        match fs::read(g.dir()?.join("index")) {
            Ok(b) => {
                fs::write(self.at.join("index"), b).map_err(text)?;
                self.note.index = true;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("git's index can't be read: {e}")),
        }
        self.note.save(&self.at)?;
        fs::rename(&half.0, self.at.join(&self.note.before)).map_err(text)?;
        step("before")
    }

    /// Set the branch. `false`: git can't have it.
    pub(crate) fn branch(&self, g: &Git) -> Result<bool> {
        let s = &self.note.side;
        if !s.branch.is_empty() {
            let was = match s.branch_was.is_empty() {
                true => "0".repeat(s.branch_new.len()),
                false => s.branch_was.clone(),
            };
            let set = || match g.run(&["update-ref", &s.branch, &s.branch_new, &was]) {
                Err(e) if !e.contains("File exists") => Ok(false),
                r => r.map(|_| true),
            };
            if !g.ok(&["check-ref-format", &s.branch]) || !patient(set)? {
                return Ok(false);
            }
        }
        step("branch")?;
        Ok(true)
    }

    pub(crate) fn files(&mut self, g: &Git) -> Result<()> {
        self.note.stamp = crate::undo::stamp(g).ok_or("git's index can't be read")?.0;
        self.note.far = Far::Files;
        self.note.save(&self.at)?;
        Files::open(&self.note).map_err(text)?.swap()?;
        self.note.far = Far::Git;
        self.note.save(&self.at)?;
        step("git")
    }

    /// Are the files that were put there still as they were put?
    pub(crate) fn untouched(&self) -> bool {
        Files::open(&self.note).is_ok_and(|f| {
            let mut all = self.note.pieces.iter();
            all.all(|p| p.was == DIR || f.is(&p.name).is_ok_and(|i| i == p.new))
        })
    }

    /// It counts from here on.
    pub(crate) fn done(mut self) {
        // Without that, whoever looks next finds it in `state`.
        self.note.far = Far::Through;
        let _ = self.note.save(&self.at);
        let _ = clear(&self.at, &self.note);
    }

    /// Nothing was touched but the branch, and that isn't set.
    pub(crate) fn drop_it(self) {
        let _ = clear(&self.at, &self.note);
    }

    /// Everything as it was. `why`, and how that went.
    pub(crate) fn back(mut self, why: String) -> String {
        if why == CRASH {
            return why;
        }
        match back(&self.at, &mut self.note, GIT_WAIT) {
            Ok(None) if why.contains(NOW) => format!("{why}. Everything else is as it was"),
            Ok(None) => format!("{why}. Everything is as it was"),
            Ok(Some(left)) => format!("{why}. {left}"),
            Err(e) => format!("{why}. {}", waits(&self.at, &self.note, &e)),
        }
    }
}

/// The user hears this until it works.
fn waits(at: &Path, note: &Note, why: &str) -> String {
    format!(
        "The files, or git's side of them, could not be put back yet: {why}. That is tried again when somebody looks \
         at this folder. As they were, they are in {}",
        at.join(&note.before).display()
    )
}

/// The way back from wherever the move got to. `Some`: not everything is as it
/// was, and this says what and where the copies are. An error: it can't be
/// done now, but maybe later.
fn back(at: &Path, note: &mut Note, wait: Duration) -> Result<Option<String>> {
    if note.far == Far::Through {
        return clear(at, note).map(|()| None);
    }
    let (g, _) = Git::open(Path::new(&note.top))?;
    let (now, s) = (head(&g), note.side.clone());
    let ours = match note.far {
        Far::Files => crate::undo::stamp(&g).is_some_and(|t| t.0 == note.stamp),
        Far::Git => (now == s.head_was || now == s.head_new) && index_ours(&g, at, note)?,
        _ => true,
    };
    let other = match note.far {
        Far::Branch => Other::default(),
        _ => Files::open(note).and_then(|f| f.back(ours)).map_err(text)?,
    };
    step("files back")?;
    let whole = other.changed.is_empty() && other.new.is_empty();
    let mut git = Vec::new();
    if note.far == Far::Git {
        if ours && !index_same(&g, at, note, true)? {
            index_back(wait, &g, at, note)?;
        } else if !ours {
            git.push("what is staged".to_string());
        }
        step("index back")?;
    }
    // With the files as they were, a branch on the commit that came would show
    // all of that commit as taken back.
    if ours || whole {
        if note.far == Far::Git && now == s.head_new && now != s.head_was && !s.head_was.is_empty()
        {
            set_head_for(wait, &g, &s.head_was)?;
        }
        // Only if it still is what we set.
        let set = |g: &Git| g.id(&s.branch) == Some(s.branch_new.clone());
        if !s.branch.is_empty() && s.branch_was != s.branch_new && set(&g) {
            let r = patient_for(wait, || match s.branch_was.is_empty() {
                true => g.run(&["update-ref", "-d", &s.branch, &s.branch_new]),
                false => g.run(&["update-ref", &s.branch, &s.branch_was, &s.branch_new]),
            });
            if set(&g) {
                r?;
            }
        }
    }
    let short = |c: &str| c.get(..9).unwrap_or("nothing").to_string();
    let is = g.id(&s.branch).unwrap_or_default();
    if !s.branch.is_empty() && is != s.branch_was {
        let name = s.branch.trim_start_matches("refs/heads/");
        let (is, was) = (short(&is), short(&s.branch_was));
        git.push(format!(
            "the branch {name} at {is} (it was at {was} before the move)"
        ));
    }
    if head(&g) != s.head_was {
        let was = s.head_was.trim_start_matches("ref: refs/heads/");
        git.push(format!(
            "the checked out branch (it was {was} before the move)"
        ));
    }
    let mut left = Vec::new();
    if !whole {
        left.push(keep(at, note, &other)?);
    }
    if !git.is_empty() {
        let all = git.join(", and ");
        let what = format!(
            "Git was used meanwhile, so this stays as it is: {all}. Look at `git status` before you commit"
        );
        let head = g.id("HEAD^{commit}").unwrap_or_default();
        let n = (1..)
            .find(|n| !there(&at.join(format!("{GIT_SAYS}{n}.txt"))))
            .unwrap_or(1);
        let file = at.join(format!("{GIT_SAYS}{n}.txt"));
        fs::write(file, format!("{}\n{head}\n{what}", note.top)).map_err(text)?;
        left.push(what);
    }
    let left = (!left.is_empty()).then(|| left.join(". "));
    note.far = Far::Through;
    note.save(at)?;
    let _ = clear(at, note);
    Ok(left)
}

/// Keep the copies of files that are not as they were, and say so.
fn keep(at: &Path, note: &Note, other: &Other) -> Result<String> {
    let few = |all: &[Name]| {
        let all: Vec<String> = all.iter().map(|n| show(n)).collect();
        crate::staying::few(&all).replace(['\n', '\r'], " ")
    };
    let secs = SystemTime::now().duration_since(UNIX_EPOCH);
    let first = secs.unwrap_or_default().as_secs();
    let free = |n: &u64| {
        let name = at.join(format!("kept-{n}"));
        !there(&name) && !there(&name.with_extension("txt"))
    };
    let n = (first..).find(free).unwrap_or(first);
    let mut what = Vec::new();
    if !other.changed.is_empty() {
        let (from, mut to) = (at.join(&note.before), at.join(format!("kept-{n}")));
        let mut late = Vec::new();
        if let Ok(f) = Files::open(note) {
            for (n, p) in f.late() {
                let name = [&p.name[..], b".later"].concat();
                let to = Git::at(&from).path(&name);
                fs::copy(f.g.path(&f.aside('o', n)), to).map_err(text)?;
                late.push(name);
            }
        }
        // One of them can be open somewhere.
        if there(&from) && fs::rename(&from, &to).is_err() {
            to = from;
        }
        let (names, late) = (few(&other.changed), few(&late));
        let dir = to.display();
        what.push(match (note.far, late.is_empty()) {
            (Far::Through, false) => format!(
                "Another program wrote to {names} just as a move into this folder ended. The move \
                 is done, and {names} is as it came. What was written is in {late}, in {dir}"
            ),
            (_, false) => format!(
                "What {names} is now stays. What another program wrote to it meanwhile is in \
                 {late}. That and the file as it was before the move are in {dir}"
            ),
            _ => format!("What {names} is now stays. As it was before the move, it is in {dir}"),
        });
    }
    if !other.new.is_empty() {
        let new = few(&other.new);
        what.insert(0, format!("{new} came from somebody else and stays"));
    }
    let what = what.join(". ");
    let file = at.join(format!("kept-{n}.txt"));
    let first = match note.far {
        Far::Through => "",
        _ => "A move into this folder broke off. ",
    };
    fs::write(file, format!("{}\n{first}{what}", note.top)).map_err(text)?;
    Ok(what)
}

// ------------------------------------------------------------------- tidying

/// Delete copies that nobody needs. One that is open somewhere may stay for a
/// while; it is in nobody's way.
fn junk(dir: &Path) {
    if !there(dir) {
        return;
    }
    let _ = fs::write(dir.join(DONE), "");
    if fs::remove_dir_all(dir).is_err() {
        let _ = fs::write(dir.join(DONE), "");
    }
}

fn is_junk(dir: &Path) -> bool {
    dir.join(DONE).is_file()
}

/// Remove what a move that is through, or back, left.
fn clear(at: &Path, note: &Note) -> Result<()> {
    let work = Path::new(&note.top).join(&note.work);
    if there(&work) && note.work.starts_with(WORK) {
        // What somebody wrote into an old file until now goes nowhere.
        let late = Files::open(note).map(|f| {
            let late = f.late().into_iter();
            late.map(|(_, p)| p.name.clone()).collect::<Vec<_>>()
        });
        let changed = late.map_err(text)?;
        if !changed.is_empty() && there(&at.join(&note.before)) {
            let new = Vec::new();
            keep(at, note, &Other { changed, new })?;
        }
        fs::remove_dir_all(&work).map_err(text)?;
    }
    if !is_told(at, &note.before) {
        junk(&at.join(&note.before));
    }
    let _ = fs::remove_file(at.join("index"));
    fs::remove_file(at.join("note")).map_err(text)
}

/// Was the user told of `before`, because it couldn't get another name?
fn is_told(at: &Path, before: &str) -> bool {
    let end = at.join(before).display().to_string();
    kept(at).iter().any(|n| {
        let t = fs::read_to_string(at.join(format!("{n}.txt")));
        t.is_ok_and(|t| t.ends_with(&end))
    })
}

fn kept(at: &Path) -> Vec<String> {
    let all = names(at);
    let all = all.iter().filter_map(|n| n.strip_suffix(".txt"));
    all.filter(|n| n.starts_with("kept-"))
        .map(String::from)
        .collect()
}

fn is_there(top: &Path) -> bool {
    there(&top.join(".git"))
}

/// Finish what was cut off here. The folder must be locked.
fn resume(at: &Path, wait: Duration) -> Result<()> {
    let Some(mut note) = Note::read(at) else {
        return Ok(());
    };
    // It is on a disk that isn't plugged in, or was deleted.
    if note.far != Far::Through && !is_there(Path::new(&note.top)) {
        return Err("the folder isn't there".into());
    }
    if note.far == Far::Git && note.side.synced != note.side.snapshot {
        let state = fs::read_to_string(at.join("state")).unwrap_or_default();
        let through = format!("synced {}", note.side.snapshot);
        if state.lines().any(|l| l == through) {
            note.far = Far::Through;
        }
    }
    back(at, &mut note, wait).map(|_| ())
}

/// Before a move goes into the folder `top`: nothing of an earlier one is
/// left. The folder must be locked.
pub(crate) fn settle(at: &Path, top: &Path) -> Result<()> {
    let r = resume(at, GIT_WAIT);
    if let Some(note) = Note::read(at) {
        match r {
            Err(e) if note.far != Far::Through && is_there(top) => {
                return Err(format!(
                    "an earlier move into this folder broke off. {}",
                    waits(at, &note, &e)
                ));
            }
            // The folder was deleted since.
            Err(_) if note.far != Far::Through => {
                let old = note.pieces.iter().filter(|p| is_file(&p.was));
                let changed: Vec<Name> = old.map(|p| p.name.clone()).collect();
                if !changed.is_empty() {
                    let new = Vec::new();
                    keep(at, &note, &Other { changed, new })?;
                }
            }
            _ => {}
        }
        fs::remove_file(at.join("note")).map_err(text)?;
    }
    for half in HALF {
        let _ = fs::remove_file(at.join(half));
    }
    for n in names(at).iter().filter(|n| n.starts_with("before")) {
        let dir = at.join(n);
        if is_junk(&dir) || intact(&dir, top).unwrap_or(false) {
            junk(&dir);
        } else if !is_told(at, n) {
            return Err(format!(
                "an earlier move into this folder broke off, and not all of its files were put \
                 back. As they were, they are in {}. Take what you need from there and delete \
                 that folder, then move it again",
                dir.display()
            ));
        }
    }
    Ok(())
}

/// Is every file in `dir` in `top` too?
fn intact(dir: &Path, top: &Path) -> io::Result<bool> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let (a, b) = (e.path(), top.join(e.file_name()));
        let same = match e.file_type()?.is_dir() {
            true => intact(&a, &b)?,
            false => print(&a)? == print(&b)?,
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Does `at`, what is known of a folder, hold files that are nowhere else?
/// Copies go when they are old.
pub(crate) fn precious(at: &Path) -> bool {
    for n in kept(at) {
        let txt = at.join(format!("{n}.txt"));
        let age = fs::metadata(&txt).and_then(|m| m.modified());
        if age.is_ok_and(|t| t.elapsed().is_ok_and(|t| t > FORGET)) {
            let _ = fs::remove_dir_all(at.join(&n));
            let _ = fs::remove_file(txt);
        }
    }
    let worth = |n: &String| {
        let dir = at.join(n);
        let copies = n.starts_with("before") || n.starts_with("kept-");
        copies && dir.is_dir() && !is_junk(&dir) && fs::remove_dir(&dir).is_err()
    };
    there(&at.join("note")) || names(at).iter().any(worth)
}

/// Before somebody looks at a folder, or moves it: finish what a move that was
/// cut off left, in any folder. One that is still going on is left alone.
pub(crate) fn mend(shelf: &Path) {
    let carry = shelf.join("carry");
    for n in names(&carry) {
        let at = carry.join(&n);
        if n.ends_with(".lock") {
            // It names a new folder that was never finished.
            if fs::metadata(&at).is_ok_and(|m| m.len() > 0) {
                let _ = moves::hold_at(&at, MOMENT);
            }
            continue;
        }
        if let Some(note) = Note::read(&at)
            && let Ok(_held) = moves::hold(shelf, Path::new(&note.top), MOMENT)
        {
            // What can't be done now is tried again the next time.
            let _ = resume(&at, LOOK_WAIT);
        }
        for half in HALF.map(|h| at.join(h)) {
            // Which folder this is for isn't known here. Writing one takes no
            // time, so an old one is from a program that was killed.
            let m = fs::metadata(&half).and_then(|m| m.modified());
            if m.is_ok_and(|t| t.elapsed().is_ok_and(|t| t > Duration::from_secs(600))) {
                let _ = fs::remove_file(half);
            }
        }
    }
}

/// For who looks at the repository `top`: what moves that were cut off
/// couldn't put back.
pub(crate) fn told(shelf: &Path, top: &Path) -> Vec<String> {
    let (carry, mut all) = (shelf.join("carry"), Vec::new());
    for n in names(&carry).iter().filter(|n| !n.ends_with(".lock")) {
        let at = carry.join(n);
        if let Some(note) = Note::read(&at)
            && Path::new(&note.top) == top
            && note.far != Far::Through
            && moves::hold(shelf, top, MOMENT).is_ok()
        {
            all.push(format!(
                "A move into this folder was cut off, and its files, or git's side of them, could \
                 not be put back yet. As they were, the files are in {}.",
                at.join(&note.before).display()
            ));
        }
        for n in names(&at).iter().filter(|n| n.starts_with(GIT_SAYS)) {
            let file = at.join(n);
            let t = fs::read_to_string(&file).unwrap_or_default();
            let mut t = t.splitn(3, '\n').map(String::from);
            let mut next = || t.next().unwrap_or_default();
            if Path::new(&next()) != top {
                continue;
            }
            // True until somebody goes on from there.
            match Git::at(top).id("HEAD^{commit}").unwrap_or_default() == next() {
                true => all.push(format!("A move into this folder broke off. {}.", next())),
                false => drop(fs::remove_file(file)),
            }
        }
        for k in kept(&at) {
            let file = at.join(format!("{k}.txt"));
            let age = fs::metadata(&file).and_then(|m| m.modified());
            let t = fs::read_to_string(&file).unwrap_or_default();
            if let Some((of, what)) = t.split_once('\n')
                && Path::new(of) == top
                && !age.is_ok_and(|t| t.elapsed().is_ok_and(|t| t > TELL))
            {
                all.push(format!("{what}."));
            }
        }
    }
    all
}
