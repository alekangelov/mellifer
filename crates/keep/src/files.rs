//! Files on a box, for the app: listing, reading, saving, what changed,
//! uploads and downloads. `mellifer-box files <verb> …` does the work there;
//! [`Reply`] reads its answer here.
//!
//! An agent can write in the folder, so no path is trusted. Every one is
//! walked folder by folder from the project's own (`Folder::find`): a link is
//! followed while it stays inside, and nobody can swap a folder for a link
//! between the check and the use.
//!
//! An answer is [`frame::HELLO`], a [`HEAD`] frame, [`frame::OUT`] frames and
//! [`frame::EXIT`]. One without its end was cut and counts for nothing.

use std::io::{self, Read};
use std::path::Path;

use crate::frame;

/// The first frame: words with a space between them.
pub const HEAD: u8 = b'=';
/// What is wrong with the file; ends the answer.
pub const NO: u8 = b'!';

/// Larger files are not opened in the editor.
pub const MAX_TEXT: u64 = 2 * 1024 * 1024;
/// Names in a listing.
pub const MAX_NAMES: usize = 20_000;
/// Bytes of one file's diff.
pub const MAX_DIFF: u64 = 512 * 1024;
/// Bytes in one frame of a file.
pub const PIECE: usize = 64 << 10;

/// Tells one content from another. Not a secret: both ends want the same
/// answer, and nobody gains from a clash.
pub fn version(bytes: &[u8]) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in bytes {
        h = (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
    }
    format!("{}-{h:016x}", bytes.len())
}

/// Sign-ins stay where the agents keep them.
pub fn is_login(path: &Path) -> bool {
    let name = |p: Option<&Path>| {
        p.and_then(|p| Some(p.file_name()?.to_string_lossy().to_lowercase()))
            .unwrap_or_default()
    };
    matches!(
        (name(path.parent()).as_str(), name(Some(path)).as_str()),
        (".claude", ".credentials.json") | (".codex", "auth.json")
    )
}

/// Characters that turn text around: `gpj.exe` can be made to look like a
/// picture with them.
fn turns(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `name` as one that is safe to make on the other computer, Windows too, and
/// to type into a shell once quoted: no folders, no line breaks.
pub fn safe_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() || turns(c) => '_',
            c => c,
        })
        .collect();
    let mut end = s.len().min(180);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    if end < s.len() {
        // Keep what kind of file it is.
        let ext = s.rfind('.').map(|i| s[i..].to_string());
        s.truncate(end);
        s.push_str(&ext.filter(|e| e.len() <= 12).unwrap_or_default());
    }
    let s = s.trim_end_matches(['.', ' ']).trim_start();
    // Devices on Windows, with any extension.
    let stem = s.split('.').next().unwrap_or(s).trim_end();
    let stem = stem.to_ascii_uppercase();
    let port = |p: &str| {
        stem.strip_prefix(p)
            .is_some_and(|n| n.chars().count() == 1 && !n.starts_with(char::is_alphabetic))
    };
    let device = matches!(&stem[..], "CON" | "PRN" | "AUX" | "NUL") || port("COM") || port("LPT");
    match s {
        "" => "file".into(),
        s if device || s.starts_with('-') => format!("_{s}"),
        s => s.into(),
    }
}

/// Folders nobody looks for files in, where git doesn't say so.
const SKIP: [&str; 6] = ["node_modules", "target", "dist", "build", "venv", "vendor"];

/// The files under `root`, for a folder without git.
pub fn walk(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = std::collections::VecDeque::from([root.to_path_buf()]);
    // Nearest first; also bounded in folders, for someone's whole home.
    let mut seen = 0;
    while let Some(dir) = dirs.pop_front() {
        seen += 1;
        if seen > 5000 {
            break;
        }
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(t) = e.file_type() else { continue };
            if name.starts_with('.') || SKIP.contains(&name.as_str()) {
                continue;
            }
            if t.is_dir() {
                dirs.push_back(e.path());
            } else if t.is_file()
                && let Ok(p) = e.path().strip_prefix(root)
            {
                out.push(p.to_string_lossy().replace('\\', "/"));
                if out.len() >= MAX_NAMES {
                    return out;
                }
            }
        }
    }
    out
}

/// An answer being read. An error of [`io::ErrorKind::Other`] is the box's own
/// word; any other means that the connection went.
#[derive(Debug)]
pub struct Reply<R> {
    from: R,
    head: Vec<String>,
}

fn said(d: &[u8]) -> io::Error {
    io::Error::other(String::from_utf8_lossy(d).into_owned())
}

impl<R: Read> Reply<R> {
    pub fn open(mut from: R) -> io::Result<Reply<R>> {
        if !frame::find_hello(&mut from, &mut Vec::new())? {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        match frame::read(&mut from)? {
            Some((HEAD, d)) => {
                let d = String::from_utf8_lossy(&d);
                let head = d.split(' ').map(String::from).collect();
                Ok(Reply { from, head })
            }
            Some((NO, d)) => Err(said(&d)),
            _ => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }

    pub fn word(&self, n: usize) -> &str {
        self.head.get(n).map_or("", String::as_str)
    }

    pub fn number(&self, n: usize) -> u64 {
        self.word(n).parse().unwrap_or(0)
    }

    /// The next piece; `None` at the end.
    pub fn piece(&mut self) -> io::Result<Option<Vec<u8>>> {
        match frame::read(&mut self.from)? {
            Some((frame::OUT, d)) => Ok(Some(d)),
            Some((frame::EXIT, _)) => Ok(None),
            Some((NO, d)) => Err(said(&d)),
            _ => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }

    /// Everything up to the end, of an answer that must stay under `max`.
    pub fn rest(&mut self, max: u64) -> io::Result<Vec<u8>> {
        let mut all = Vec::new();
        while let Some(p) = self.piece()? {
            all.extend(p);
            if all.len() as u64 > max {
                return Err(io::Error::other("the box sent more than it may"));
            }
        }
        Ok(all)
    }
}

#[cfg(unix)]
pub use there::main;

/// The box's side.
#[cfg(unix)]
mod there {
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, DirBuilder, File};
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant, SystemTime};

    use rustix::fs::{AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;

    use super::{HEAD, MAX_DIFF, MAX_NAMES, MAX_TEXT, NO, PIECE, is_login, version, walk};
    use crate::carry::{Git, expand};
    use crate::frame;

    type Result<T, E = String> = std::result::Result<T, E>;

    /// Uploads nobody needs any more, and halves of ones that never ended.
    const FORGET: Duration = Duration::from_secs(30 * 24 * 3600);
    const FORGET_PART: Duration = Duration::from_secs(24 * 3600);
    const PART: &str = ".part";
    /// A save is held in memory until all of it is there.
    const MAX_SAVE: u64 = 4 * MAX_TEXT;
    const LOGIN: &str = "this is a sign-in, which Mellifer never reads";
    const OUTSIDE: &str = "a link leads it out of the folder";

    fn text(e: io::Error) -> String {
        e.to_string()
    }

    #[derive(Debug, PartialEq)]
    enum Trouble {
        /// No such file.
        Gone,
        Said(String),
    }

    impl From<Errno> for Trouble {
        fn from(e: Errno) -> Trouble {
            match e {
                Errno::NOENT | Errno::NOTDIR => Trouble::Gone,
                e => Trouble::Said(io::Error::from(e).to_string()),
            }
        }
    }

    impl From<io::Error> for Trouble {
        fn from(e: io::Error) -> Trouble {
            Trouble::Said(e.to_string())
        }
    }

    impl From<Trouble> for String {
        fn from(t: Trouble) -> String {
            match t {
                Trouble::Gone => "it isn't there any more".into(),
                Trouble::Said(s) => s,
            }
        }
    }

    fn no(why: &str) -> Trouble {
        Trouble::Said(why.into())
    }

    // ------------------------------------------------------------- the folder

    /// The project's folder, held open.
    struct Folder {
        /// Without links in it.
        path: PathBuf,
        fd: OwnedFd,
    }

    /// A file's folder and its name there, which is no link.
    struct Place {
        dir: OwnedFd,
        name: OsString,
    }

    fn open_dir(at: impl AsFd, name: &OsStr) -> rustix::io::Result<OwnedFd> {
        let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        rustix::fs::openat(at, name, how, Mode::empty())
    }

    /// The names in a path, the first one last.
    fn parts(p: &[u8]) -> Vec<OsString> {
        let names = p.split(|b| *b == b'/').rev();
        names
            .filter(|w| !w.is_empty() && *w != b".")
            .map(|w| OsString::from_vec(w.to_vec()))
            .collect()
    }

    impl Folder {
        fn open(dir: &str) -> Result<Folder> {
            let bad = |e: io::Error| format!("the folder can't be opened: {e}");
            let path = fs::canonicalize(expand(dir)).map_err(bad)?;
            let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let fd = rustix::fs::open(&path, how, Mode::empty()).map_err(|e| bad(e.into()))?;
            Ok(Folder { path, fd })
        }

        /// Where `path` really is. Links count only while they stay inside.
        fn find(&self, path: &str) -> Result<Place, Trouble> {
            let mut todo = parts(path.as_bytes());
            // The folders on the way, with their names.
            let mut at: Vec<(OwnedFd, OsString)> = Vec::new();
            let mut links = 0;
            while let Some(name) = todo.pop() {
                if name == ".." {
                    at.pop().ok_or_else(|| no(OUTSIDE))?;
                    continue;
                }
                if name.eq_ignore_ascii_case(".git") {
                    return Err(no("git's own files are left alone"));
                }
                let here = at.last().map_or(&self.fd, |(fd, _)| fd);
                let st = rustix::fs::statat(here, &name, AtFlags::SYMLINK_NOFOLLOW)?;
                if FileType::from_raw_mode(st.st_mode as _) == FileType::Symlink {
                    links += 1;
                    if links > 40 {
                        return Err(no("its links go round in circles"));
                    }
                    let to = rustix::fs::readlinkat(here, &name, Vec::new())?;
                    let mut to = to.as_bytes();
                    if to.starts_with(b"/") {
                        to = to
                            .strip_prefix(self.path.as_os_str().as_bytes())
                            .filter(|r| r.is_empty() || r.starts_with(b"/"))
                            .ok_or_else(|| no(OUTSIDE))?;
                        at.clear();
                    }
                    todo.extend(parts(to));
                } else if todo.is_empty() {
                    let inside: PathBuf = at.iter().map(|(_, n)| n).chain([&name]).collect();
                    // The project may be `.claude` itself.
                    if is_login(&self.path.join(inside)) {
                        return Err(no(LOGIN));
                    }
                    let dir = here.try_clone()?;
                    return Ok(Place { dir, name });
                } else {
                    let next = open_dir(here, &name)?;
                    at.push((next, name));
                }
            }
            Err(no("it is a folder"))
        }
    }

    impl Place {
        fn open(&self, how: OFlags) -> Result<File, Trouble> {
            // Opening a pipe would wait for its other end.
            let how = how | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let f = rustix::fs::openat(&self.dir, &self.name, how, Mode::empty())?;
            let f = File::from(f);
            if !f.metadata()?.is_file() {
                return Err(no("it is a folder or a device, not a plain file"));
            }
            Ok(f)
        }
    }

    /// Changes whenever the file does, without reading it.
    fn stamp(m: &fs::Metadata) -> String {
        format!(
            "{:x}.{:x}.{:x}.{:x}.{:x}.{:x}",
            m.ino(),
            m.size(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    }

    fn all_of(f: &File, max: u64) -> Result<Vec<u8>, Trouble> {
        let mut raw = Vec::new();
        f.take(max + 1).read_to_end(&mut raw)?;
        if raw.len() as u64 > max {
            return Err(no(&format!("it is larger than {} MB", max >> 20)));
        }
        Ok(raw)
    }

    // ----------------------------------------------------------------- answers

    struct Out(io::StdoutLock<'static>);

    impl Out {
        fn start(kind: u8, head: &str) -> io::Result<Out> {
            static BEGUN: AtomicBool = AtomicBool::new(false);
            let mut o = Out(io::stdout().lock());
            // Something went wrong in the middle of an answer.
            if !BEGUN.swap(true, Ordering::Relaxed) {
                o.0.write_all(frame::HELLO)?;
            }
            frame::write(&mut o.0, kind, head.as_bytes())?;
            o.0.flush()?;
            Ok(o)
        }

        fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
            for p in bytes.chunks(PIECE) {
                frame::write(&mut self.0, frame::OUT, p)?;
            }
            Ok(())
        }

        fn end(mut self) -> io::Result<()> {
            frame::write(&mut self.0, frame::EXIT, &[])?;
            self.0.flush()
        }
    }

    // ------------------------------------------------------------------- verbs

    /// The file, or after `wait` the word that it still is `known`.
    fn read(dir: &str, path: &str, known: &str, wait: Duration) -> Result<(String, Vec<u8>)> {
        let folder = Folder::open(dir)?;
        let until = Instant::now() + wait;
        let mut seen = String::new();
        loop {
            match folder.find(path).and_then(|p| p.open(OFlags::RDONLY)) {
                Err(Trouble::Gone) if known == "gone" => {}
                Err(Trouble::Gone) => return Ok(("gone".into(), Vec::new())),
                Err(e) => return Err(e.into()),
                Ok(f) => {
                    let now = stamp(&f.metadata().map_err(text)?);
                    if now != seen {
                        let raw = all_of(&f, MAX_TEXT)?;
                        let v = version(&raw);
                        if v != known {
                            return Ok((format!("text {v}"), raw));
                        }
                        seen = now;
                    }
                }
            }
            if Instant::now() >= until {
                return Ok(("same".into(), Vec::new()));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Put `new` in place of the file's content if that still is `expect`
    /// (`any`: whatever it is). All of `new` is here by now, so a lost
    /// connection can't leave half of it.
    fn save(folder: &Folder, path: &str, expect: &str, new: &[u8]) -> Result<String> {
        let saved = try_save(folder, path, expect, new).map(|done| {
            // The one whose connection was cut may have finished just now.
            let there = || -> Result<Vec<u8>, Trouble> {
                let f = folder.find(path)?.open(OFlags::RDONLY)?;
                all_of(&f, MAX_SAVE)
            };
            done || there().is_ok_and(|b| b == new)
        });
        match saved {
            Ok(true) => Ok(format!("ok {}", version(new))),
            Ok(false) => Ok("changed".into()),
            Err(Trouble::Gone) => Ok("gone".into()),
            Err(Trouble::Said(e)) => Err(e),
        }
    }

    fn try_save(folder: &Folder, path: &str, expect: &str, new: &[u8]) -> Result<bool, Trouble> {
        let at = folder.find(path)?;
        let old = at.open(OFlags::RDONLY)?;
        let before = old.metadata()?;
        if expect != "any" {
            let had = version(&all_of(&old, MAX_SAVE)?);
            // It got here, and only the answer was lost.
            if had == version(new) {
                return Ok(true);
            }
            if had != expect {
                return Ok(false);
            }
        }
        // Also says whether this user may write to it.
        let file = at.open(OFlags::WRONLY)?;
        let same = |f: &File| f.metadata().is_ok_and(|m| stamp(&m) == stamp(&before));
        // With a second name, a new file would part the two.
        if before.nlink() == 1
            && let Some(done) = replace(&at, &before, new, &same)?
        {
            return Ok(done);
        }
        if !same(&file) {
            return Ok(false);
        }
        file.write_all_at(new, 0)?;
        file.set_len(new.len() as u64)?;
        file.sync_all()?;
        Ok(true)
    }

    /// Removes a file that didn't get its name.
    struct Temp<'a> {
        dir: &'a OwnedFd,
        name: String,
    }

    impl Drop for Temp<'_> {
        fn drop(&mut self) {
            let _ = rustix::fs::unlinkat(self.dir, &self.name, AtFlags::empty());
        }
    }

    /// A new file with the old one's mode and owner, moved to its name whole.
    /// `Some(false)`: somebody else was first. `None`: only writing into the
    /// old file works here, or keeps its owner.
    fn replace(
        at: &Place,
        before: &fs::Metadata,
        new: &[u8],
        same: &dyn Fn(&File) -> bool,
    ) -> Result<Option<bool>, Trouble> {
        let name = format!(".mellifer-save-{}", std::process::id());
        let how = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let mut f = match rustix::fs::openat(&at.dir, &name, how, Mode::RUSR | Mode::WUSR) {
            Ok(f) => File::from(f),
            Err(Errno::ACCESS | Errno::PERM | Errno::EXIST) => return Ok(None),
            Err(e) => return Err(no(&io::Error::from(e).to_string())),
        };
        // After the rename there is nothing left for it to remove.
        let t = Temp { dir: &at.dir, name };
        let mine = f.metadata()?;
        let own = (before.uid(), before.gid());
        if (mine.uid(), mine.gid()) != own
            && std::os::unix::fs::fchown(&f, Some(own.0), Some(own.1)).is_err()
        {
            return Ok(None);
        }
        f.write_all(new)?;
        f.set_permissions(fs::Permissions::from_mode(before.mode() & 0o7777))?;
        f.sync_all()?;
        if !at.open(OFlags::RDONLY).is_ok_and(|f| same(&f)) {
            return Ok(Some(false));
        }
        rustix::fs::renameat(&at.dir, &t.name, &at.dir, &at.name)?;
        Ok(Some(true))
    }

    fn names(git: &Git, args: &[&str]) -> Result<Vec<u8>> {
        let mut out = git.bytes(args, b"")?;
        let ends = out.iter().enumerate().filter(|(_, b)| **b == 0);
        // Not in the middle of a name.
        if let Some((i, _)) = { ends }.nth(MAX_NAMES - 1) {
            out.truncate(i + 1);
        }
        Ok(out)
    }

    /// git in the project's folder, which may be inside its repository.
    fn git(folder: &Folder) -> Result<Git> {
        let (mut g, _) = Git::open(&folder.path)?;
        g.top.clone_from(&folder.path);
        Ok(g)
    }

    fn diff(git: &Git, args: &[&str]) -> Result<Vec<u8>> {
        let safe = [
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            // Submodules have settings of their own: git must not look in.
            "--ignore-submodules=dirty",
            "--relative",
        ];
        git.bytes(&[&safe, args].concat(), b"")
    }

    /// The commit the changes are measured against.
    fn base(git: &Git) -> Option<String> {
        git.id("HEAD^{commit}")
    }

    /// The folder's files and what changed in them.
    struct Look {
        base: String,
        /// Why there are no changes to show.
        why: String,
        /// Files, status, counts, new files.
        lists: [Vec<u8>; 4],
    }

    fn look(folder: &Folder) -> Result<Look> {
        let g = match git(folder) {
            Ok(g) => g,
            Err(why) => {
                let all = walk(&folder.path).into_iter().map(|p| p + "\0");
                let why = match why.contains("not a git repository") {
                    true => "This folder has no git, so there are no changes to show.".into(),
                    false => format!("git could not read this folder: {why}"),
                };
                return Ok(Look {
                    base: String::new(),
                    why,
                    lists: [all.collect::<String>().into(), vec![], vec![], vec![]],
                });
            }
        };
        let listed = names(&g, &["ls-files", "-z"])?;
        let new = names(&g, &["ls-files", "-o", "--exclude-standard", "-z"])?;
        let base = base(&g).unwrap_or_default();
        let (mut status, mut counts) = (Vec::new(), Vec::new());
        if !base.is_empty() {
            status = diff(&g, &["-z", "--name-status", &base, "--"])?;
            counts = diff(&g, &["-z", "--numstat", &base, "--"])?;
        }
        Ok(Look {
            base,
            why: String::new(),
            lists: [listed, status, counts, new],
        })
    }

    /// What [`look`] finds, or after `wait` the word that it still is `known`.
    fn changes(dir: &str, known: &str, wait: Duration) -> Result<(String, Vec<u8>)> {
        let folder = Folder::open(dir)?;
        let until = Instant::now() + wait;
        loop {
            let t = Instant::now();
            let l = look(&folder)?;
            let took = t.elapsed();
            let sizes = l.lists.iter().map(|a| a.len().to_string());
            let head = format!("{} {}", sizes.collect::<Vec<_>>().join(" "), l.base);
            let mut body = l.lists.concat();
            body.extend_from_slice(l.why.as_bytes());
            let v = version(&[head.as_bytes(), &body].concat());
            if v != known {
                return Ok((format!("look {v} {head}"), body));
            }
            // A large repository is looked at less often.
            let pause = Duration::from_secs(1).max(took * 10);
            if Instant::now() + pause >= until {
                return Ok(("same".into(), Vec::new()));
            }
            std::thread::sleep(pause);
        }
    }

    /// What changed in one file.
    fn one_diff(dir: &str, path: &str) -> Result<Vec<u8>> {
        let folder = Folder::open(dir)?;
        if is_login(&folder.path.join(path)) {
            return Err(LOGIN.into());
        }
        let g = git(&folder)?;
        let base = base(&g).ok_or("there is nothing to compare with yet")?;
        let mut out = diff(&g, &["--no-color", &base, "--", path])?;
        out.truncate(MAX_DIFF as usize);
        Ok(out)
    }

    /// Send the file, from byte `from` on if it still is the one `known` names.
    fn get(dir: &str, path: &str, from: u64, known: &str) -> Result<()> {
        let mut f = Folder::open(dir)?.find(path)?.open(OFlags::RDONLY)?;
        let m = f.metadata().map_err(text)?;
        let now = stamp(&m);
        let from = if now == known { from.min(m.size()) } else { 0 };
        f.seek(SeekFrom::Start(from)).map_err(text)?;
        let mut o = Out::start(HEAD, &format!("file {now} {} {from}", m.size())).map_err(text)?;
        let mut left = m.size() - from;
        let mut buf = vec![0; PIECE];
        while left > 0 {
            let most = left.min(PIECE as u64) as usize;
            let n = f.read(&mut buf[..most]).map_err(text)?;
            if n == 0 {
                break;
            }
            o.put(&buf[..n]).map_err(text)?;
            left -= n as u64;
        }
        // A log may grow meanwhile: what was sent is whole.
        let grew = |n: &fs::Metadata| left == 0 && n.size() > m.size();
        if !f.metadata().is_ok_and(|n| stamp(&n) == now || grew(&n)) {
            return Err("it changed while it was being sent".into());
        }
        o.end().map_err(text)
    }

    fn private(dir: &Path) -> Result<()> {
        let made = DirBuilder::new().recursive(true).mode(0o700).create(dir);
        made.map_err(text)
    }

    /// `~/.mellifer/uploads`
    fn uploads() -> Result<PathBuf> {
        let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
        let dir = Path::new(&home).join(".mellifer/uploads");
        private(&dir)?;
        Ok(dir)
    }

    fn forget_old(root: &Path) {
        for e in fs::read_dir(root).into_iter().flatten().flatten() {
            let p = e.path();
            let half = p.join(PART);
            let (what, keep) = match half.exists() {
                true => (&half, FORGET_PART),
                false => (&p, FORGET),
            };
            let at = fs::symlink_metadata(what).and_then(|m| m.modified());
            let age = at
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok());
            if age.is_some_and(|a| a > keep) {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }

    /// Take a file of `size` bytes into a folder of its own. Says first how
    /// much of it is here already, from a connection that was cut.
    fn put(root: &Path, id: &str, name: &str, size: u64, from: &mut impl Read) -> Result<()> {
        let dir = root.join(id);
        private(&dir)?;
        let (part, whole) = (dir.join(PART), dir.join(super::safe_name(name)));
        let have = |n: u64| Out::start(HEAD, &format!("have {n}")).map_err(text);
        if whole.exists() {
            have(size)?;
        } else {
            let how = OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let f = rustix::fs::open(&part, how, Mode::RUSR | Mode::WUSR);
            let f = File::from(f.map_err(|e| text(e.into()))?);
            let mut at = f.metadata().map_err(text)?.len().min(size);
            have(at)?;
            let mut buf = vec![0; PIECE];
            while at < size {
                let most = (size - at).min(PIECE as u64) as usize;
                let n = from.read(&mut buf[..most]).map_err(text)?;
                if n == 0 {
                    return Err("the connection was cut".into());
                }
                // At its place: the process of a connection that was cut may
                // still be writing the same bytes.
                f.write_all_at(&buf[..n], at).map_err(text)?;
                at += n as u64;
            }
            f.set_len(size).map_err(text)?;
            fs::rename(&part, &whole).map_err(text)?;
        }
        let mut o = Out(io::stdout().lock());
        o.put(whole.as_os_str().as_bytes()).map_err(text)?;
        o.end().map_err(text)
    }

    /// Input that must be there whole.
    fn input(size: u64) -> Result<Vec<u8>> {
        if size > MAX_SAVE {
            return Err("it is too large to save".into());
        }
        let mut b = Vec::new();
        let r = io::stdin().lock().take(size).read_to_end(&mut b);
        r.map_err(text)?;
        if b.len() as u64 != size {
            return Err("the connection was cut; nothing was written".into());
        }
        Ok(b)
    }

    fn run(args: &[&str]) -> Result<()> {
        let size = |s: &str| s.parse::<u64>().map_err(|_| "not a number".to_string());
        let secs = |s: &str| size(s).map(|n| Duration::from_secs(n.min(60)));
        let id = crate::held::valid_id;
        let (head, body) = match *args {
            ["read", dir, path, known, wait] => read(dir, path, known, secs(wait)?)?,
            ["save", dir, path, expect, n] => {
                let new = input(size(n)?)?;
                (save(&Folder::open(dir)?, path, expect, &new)?, vec![])
            }
            ["changes", dir, known, wait] => changes(dir, known, secs(wait)?)?,
            // Trees are `-` when they aren't given.
            ["look", dir, old, new, space, known, wait] => {
                let given = |t| if t == "-" { "" } else { t };
                let sides = crate::look::Sides {
                    old: given(old),
                    new: given(new),
                    ignore_space: space == "space",
                };
                let dir = expand(dir);
                match crate::look::look(
                    &dir,
                    &crate::review::shelf(),
                    sides,
                    known,
                    secs(wait)?,
                    &|| false,
                )? {
                    None => ("same".into(), vec![]),
                    Some(l) => {
                        let whole = if l.whole { "whole" } else { "cut" };
                        let mut out = crate::aside::pack(&l.aside);
                        let head = format!(
                            "look {} {} {} {whole} {} {}",
                            l.old,
                            l.new,
                            l.committed,
                            l.key,
                            out.len()
                        );
                        out.extend(l.diff);
                        (head, out)
                    }
                }
            }
            ["show", dir, tree, path] => {
                match crate::look::text(&expand(dir), &crate::review::shelf(), tree, path)? {
                    None => ("gone".into(), vec![]),
                    Some(b) => ("text".into(), b),
                }
            }
            ["diff", dir, path] => ("diff".into(), one_diff(dir, path)?),
            ["get", dir, path, from, known] => return get(dir, path, size(from)?, known),
            ["put", i, name, n] if id(i) => {
                let root = uploads()?;
                forget_old(&root);
                return put(&root, i, name, size(n)?, &mut io::stdin().lock());
            }
            ["drop", i] if id(i) => {
                let _ = fs::remove_dir_all(uploads()?.join(i));
                ("ok".into(), vec![])
            }
            _ => return Err("this helper doesn't know how to do that".into()),
        };
        let mut o = Out::start(HEAD, &head).map_err(text)?;
        o.put(&body).and_then(|()| o.end()).map_err(text)
    }

    pub fn main(args: &[String]) -> io::Result<()> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match run(&args) {
            Ok(()) => Ok(()),
            Err(why) => Out::start(NO, &why).map(drop),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::symlink;

        fn folder() -> (tempfile::TempDir, Folder) {
            let t = tempfile::tempdir().unwrap();
            fs::create_dir(t.path().join("p")).unwrap();
            let f = Folder::open(t.path().join("p").to_str().unwrap()).unwrap();
            (t, f)
        }

        fn content(f: &Folder, path: &str) -> Result<Vec<u8>, Trouble> {
            all_of(&f.find(path)?.open(OFlags::RDONLY)?, 100)
        }

        #[test]
        fn links_count_only_inside() {
            let (_t, f) = folder();
            let out = f.path.parent().unwrap().to_path_buf();
            fs::write(out.join("secret"), "s").unwrap();
            fs::create_dir_all(f.path.join("a/b")).unwrap();
            fs::write(f.path.join("a/b/x"), "x").unwrap();
            let ln = |to: &str, name: &str| symlink(to, f.path.join(name)).unwrap();
            ln("a/b/x", "in");
            ln(".././a/b", "a/up");
            ln(f.path.join("a/b/x").to_str().unwrap(), "whole");
            ln("../secret", "out");
            ln("/etc", "etc");
            ln("round", "round");
            ln("a/../../secret", "a-out");
            // A folder whose name only starts the same.
            fs::create_dir(out.join("p2")).unwrap();
            fs::write(out.join("p2/x"), "2").unwrap();
            ln(out.join("p2/x").to_str().unwrap(), "beside");
            for good in ["a/b/x", "in", "a/up/x", "whole", "a/../in"] {
                assert_eq!(content(&f, good), Ok(b"x".to_vec()), "{good}");
            }
            for bad in ["out", "etc/passwd", "round", "a-out", "beside", "../secret"] {
                let r = content(&f, bad);
                assert!(matches!(r, Err(Trouble::Said(_))), "{bad}: {r:?}");
            }
            assert_eq!(content(&f, "nope"), Err(Trouble::Gone));
            assert!(content(&f, "a").is_err() && content(&f, "").is_err());
        }

        #[test]
        fn some_files_are_left_alone() {
            let (_t, f) = folder();
            for p in [
                ".git/config",
                ".claude/.credentials.json",
                ".codex/auth.json",
            ] {
                let p = f.path.join(p);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, "x").unwrap();
            }
            symlink(".claude/.credentials.json", f.path.join("notes")).unwrap();
            symlink(".git/config", f.path.join("conf")).unwrap();
            for p in [".git/config", "conf", "notes", ".codex/auth.json"] {
                assert!(content(&f, p).is_err(), "{p}");
            }
            // Opening a pipe would wait for ever.
            let pipe = f.path.join("pipe");
            let made = std::process::Command::new("mkfifo").arg(&pipe).status();
            assert!(made.unwrap().success());
            assert!(content(&f, "pipe").is_err());
        }

        #[test]
        fn a_save_keeps_mode_and_links() {
            let (_t, f) = folder();
            let odd = "it's a \"file\"\n\u{fc}.sh";
            let p = f.path.join(odd);
            fs::write(&p, "one").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o754)).unwrap();
            symlink(odd, f.path.join("link")).unwrap();
            let one = version(b"one");
            let two = format!("ok {}", version(b"two"));
            assert_eq!(save(&f, "link", &one, b"two"), Ok(two.clone()));
            assert_eq!(fs::read(&p).unwrap(), b"two");
            assert_eq!(p.metadata().unwrap().mode() & 0o7777, 0o754);
            let link = f.path.join("link").symlink_metadata().unwrap();
            assert!(link.is_symlink());
            // Again, because the answer was lost.
            assert_eq!(save(&f, "link", &one, b"two"), Ok(two));
            assert_eq!(save(&f, "link", &one, b"mine"), Ok("changed".into()));
            assert_eq!(fs::read(&p).unwrap(), b"two");
            assert!(save(&f, "link", "any", b"mine").unwrap().starts_with("ok"));
            // Two names stay one file.
            fs::hard_link(&p, f.path.join("twin")).unwrap();
            let mine = version(b"mine");
            assert!(save(&f, "twin", &mine, b"m").unwrap().starts_with("ok"));
            assert_eq!(fs::read(&p).unwrap(), b"m");
            fs::remove_file(&p).unwrap();
            assert_eq!(save(&f, odd, "any", b"x"), Ok("gone".into()));
            // The file isn't made again, and nothing is left over.
            assert_eq!(fs::read_dir(&f.path).unwrap().count(), 2);
        }

        #[test]
        fn a_file_that_can_only_be_read_stays() {
            let (_t, f) = folder();
            let p = f.path.join("a");
            fs::write(&p, "one").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o444)).unwrap();
            if rustix::process::geteuid().is_root() {
                return;
            }
            assert!(save(&f, "a", "any", b"two").is_err());
            assert_eq!(fs::read(&p).unwrap(), b"one");
        }

        #[test]
        fn an_upload_goes_on_where_it_was_cut() {
            let t = tempfile::tempdir().unwrap();
            let name = "a b\n'\u{fc}'.bin";
            let cut = put(t.path(), "u1", name, 6, &mut &b"abc"[..]);
            assert!(cut.is_err());
            assert_eq!(fs::read(t.path().join("u1/.part")).unwrap(), b"abc");
            assert_eq!(put(t.path(), "u1", name, 6, &mut &b"def"[..]), Ok(()));
            let whole = t.path().join("u1/a b_'\u{fc}'.bin");
            assert_eq!(fs::read(&whole).unwrap(), b"abcdef");
            // The answer was lost: nothing is asked for again.
            assert_eq!(put(t.path(), "u1", name, 6, &mut &b""[..]), Ok(()));
            assert_eq!(fs::read(&whole).unwrap(), b"abcdef");
        }

        #[test]
        fn changes_and_new_files() {
            let (_t, f) = folder();
            let run = |args: &[&str]| {
                let mut c = std::process::Command::new("git");
                c.current_dir(&f.path).args(args);
                assert!(c.output().unwrap().status.success(), "{args:?}");
            };
            let dir = f.path.to_str().unwrap();
            fs::write(f.path.join("a\nb"), "1\n").unwrap();
            let l = look(&f).unwrap();
            assert!(l.why.contains("no git"), "{}", l.why);
            assert_eq!(l.lists[0], b"a\nb\0");
            run(&["init", "-q"]);
            fs::write(f.path.join(".gitignore"), "skip\n").unwrap();
            run(&["add", "."]);
            let me = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
            let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "x"];
            run(&[&me[..], &commit].concat());
            fs::write(f.path.join("a\nb"), "2\n").unwrap();
            fs::write(f.path.join("skip"), "").unwrap();
            fs::write(f.path.join("n\"e w"), "").unwrap();
            // What an agent could plant.
            for k in [
                "core.fsmonitor",
                "diff.external",
                "diff.x.textconv",
                "filter.x.clean",
            ] {
                run(&["config", k, "touch pwned; cat"]);
            }
            fs::write(f.path.join(".git/info/attributes"), "* diff=x filter=x\n").unwrap();
            let l = look(&f).unwrap();
            assert_eq!(l.why, "");
            assert_eq!(l.lists[1], b"M\0a\nb\0");
            assert_eq!(l.lists[2], b"1\t1\ta\nb\0");
            assert_eq!(l.lists[3], b"n\"e w\0");
            let d = one_diff(dir, "a\nb").unwrap();
            assert!(String::from_utf8_lossy(&d).contains("-1\n+2\n"));
            assert!(!f.path.join("pwned").exists());

            let head = changes(dir, "", Duration::ZERO).unwrap().0;
            let seen = head.split(' ').nth(1).unwrap().to_string();
            let same = changes(dir, &seen, Duration::ZERO).unwrap().0;
            assert_eq!(same, "same");
            // Waiting ends when something is written.
            let p = f.path.join("later");
            let w = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                fs::write(p, "").unwrap();
            });
            let head = changes(dir, &seen, Duration::from_secs(20)).unwrap().0;
            assert!(head.starts_with("look "));
            w.join().unwrap();
        }

        #[test]
        fn reading_waits_for_a_change() {
            let (_t, f) = folder();
            let dir = f.path.to_str().unwrap().to_string();
            let p = f.path.join("a");
            fs::write(&p, "one").unwrap();
            let one = version(b"one");
            let now = |k: &str| read(&dir, "a", k, Duration::ZERO).unwrap();
            assert_eq!(now("-"), (format!("text {one}"), b"one".to_vec()));
            assert_eq!(now(&one).0, "same");
            let w = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                fs::write(p, "two2").unwrap();
            });
            let (_, raw) = read(&dir, "a", &one, Duration::from_secs(20)).unwrap();
            // It may be seen while it is being written.
            assert!(raw.is_empty() || raw == b"two2");
            w.join().unwrap();
            fs::remove_file(f.path.join("a")).unwrap();
            assert_eq!(now(&one).0, "gone");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_everywhere() {
        for (a, b) in [
            ("a b.txt", "a b.txt"),
            ("it's \u{fc}.png", "it's \u{fc}.png"),
            ("a\nrm -rf x", "a_rm -rf x"),
            ("../../x", ".._.._x"),
            ("a:b\"c", "a_b_c"),
            ("con.txt", "_con.txt"),
            ("COM1", "_COM1"),
            ("comb", "comb"),
            ("x. .", "x"),
            ("..", "file"),
            ("", "file"),
            ("-rf", "_-rf"),
            ("a\u{202e}gpj.exe", "a_gpj.exe"),
        ] {
            assert_eq!(safe_name(a), b, "{a:?}");
        }
        let long = safe_name(&format!("{}.png", "\u{fc}".repeat(300)));
        assert!(long.len() < 200 && long.ends_with(".png"));
    }

    #[test]
    fn walks_a_folder_without_git() {
        let t = tempfile::tempdir().unwrap();
        for p in ["a.txt", "src/b.rs", "node_modules/x/c.js", ".git/d"] {
            let p = t.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        assert_eq!(walk(t.path()), ["a.txt", "src/b.rs"]);
    }

    #[test]
    fn a_cut_answer_counts_for_nothing() {
        let mut b = b"Welcome!\n".to_vec();
        b.extend_from_slice(frame::HELLO);
        frame::write(&mut b, HEAD, b"text 3").unwrap();
        frame::write(&mut b, frame::OUT, b"abc").unwrap();
        let cut = b.len();
        frame::write(&mut b, frame::EXIT, b"").unwrap();
        let mut r = Reply::open(&b[..]).unwrap();
        assert_eq!((r.word(0), r.number(1), r.word(7)), ("text", 3, ""));
        assert_eq!(r.rest(10).unwrap(), b"abc");
        assert!(Reply::open(&b[..]).unwrap().rest(2).is_err());
        assert!(Reply::open(&b[..cut]).unwrap().rest(10).is_err());
        assert!(Reply::open(&b"no such file"[..]).is_err());
        let mut b = frame::HELLO.to_vec();
        frame::write(&mut b, NO, b"it is a folder").unwrap();
        let e = Reply::open(&b[..]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Other);
        assert_eq!(e.to_string(), "it is a folder");
    }
}
