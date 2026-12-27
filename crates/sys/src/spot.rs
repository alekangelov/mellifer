//! Files under one folder, for writing where an agent could have put links.
//!
//! A path is walked folder by folder, and each of them must be a real one: no
//! link is ever followed. What was walked is held, so nobody can swap a folder
//! for a link between the look and the write: on Unix by its descriptor, on
//! Windows by a handle that keeps it from being moved.
//!
//! On Windows and Macs `a.txt` also opens `A.txt`. Here only the name as it is
//! on the disk counts: the other one isn't there.

use std::io;
use std::path::Path;

#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

/// What is at a place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    None,
    /// The mode is that of Unix: who may read, write and run it. 0 for a new
    /// file as the user's programs make them, 1 for one that can be run.
    File {
        bytes: Vec<u8>,
        mode: u32,
    },
    /// Where it leads.
    Link(Vec<u8>),
    /// A folder, a pipe and the like.
    Other,
}

impl Item {
    /// The same content of the same kind.
    pub fn same(&self, other: &Item) -> bool {
        match (self, other) {
            (Item::File { bytes: a, mode: m }, Item::File { bytes: b, mode: n }) => {
                a == b && runs(*m) == runs(*n)
            }
            (Item::Other, _) => false,
            (a, b) => a == b,
        }
    }
}

/// May its owner run it?
pub fn runs(mode: u32) -> bool {
    mode == 1 || mode & 0o100 != 0
}

fn no(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

fn link() -> io::Error {
    no("a folder on the way is a link")
}

/// A name that is only that: nothing that leads elsewhere, and not git's.
fn fine(name: &[u8]) -> bool {
    let bare = name.trim_ascii_end();
    let bare = match bare.iter().rposition(|b| *b != b'.' && *b != b' ') {
        Some(end) => &bare[..=end],
        // `.`, `..` and the like.
        None => return false,
    };
    let git = bare.eq_ignore_ascii_case(b".git") || bare.eq_ignore_ascii_case(b"git~1");
    let odd = |b: &u8| *b == 0 || (cfg!(windows) && matches!(b, b'\\' | b':'));
    !git && !name.iter().any(odd) && (!cfg!(windows) || bare == name)
}

/// The folder everything stays in.
#[derive(Debug)]
pub struct Root(os::Dir);

/// A name in a folder that is held.
#[derive(Debug)]
pub struct Spot {
    dir: os::Dir,
    name: os::Name,
}

impl Root {
    pub fn open(dir: &Path) -> io::Result<Root> {
        os::Dir::open(dir).map(Root)
    }

    /// The place `path`, its parts with a `/` between them. `None` if a folder
    /// on the way isn't there, or is a file; with `make` it is made, or taken
    /// as it is spelled. An error if one is a link.
    pub fn spot(&self, path: &[u8], make: bool) -> io::Result<Option<Spot>> {
        let parts: Vec<&[u8]> = path.split(|b| *b == b'/').collect();
        if !parts.iter().all(|p| fine(p)) {
            return Err(no("this name is left alone"));
        }
        let (name, dirs) = parts.split_last().ok_or_else(|| no("no name"))?;
        let mut dir = self.0.again()?;
        for d in dirs {
            let d = os::name(d)?;
            dir = match dir.enter(&d) {
                Ok(_) if !make && !dir.spelled(&d)? => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if !make {
                        return Ok(None);
                    }
                    match dir.make(&d) {
                        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                        _ => dir.enter(&d)?,
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotADirectory => {
                    if !make {
                        return Ok(None);
                    }
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                r => r?,
            };
        }
        let name = os::name(name)?;
        Ok(Some(Spot { dir, name }))
    }
}

impl Spot {
    /// What is there, of at most `max` bytes.
    pub fn look(&self, max: u64) -> io::Result<Item> {
        match self.dir.look(&self.name, max) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Item::None),
            Ok(_) if !self.dir.spelled(&self.name)? => Ok(Item::None),
            r => r,
        }
    }

    pub fn is_there(&self) -> io::Result<bool> {
        Ok(self.is_taken()? && self.dir.spelled(&self.name)?)
    }

    /// Is anything there, under this name or one that the disk takes for the
    /// same?
    pub fn is_taken(&self) -> io::Result<bool> {
        self.dir.is_there(&self.name)
    }

    /// Make `item` here, whole and on the disk. Fails if there is anything.
    pub fn write(&self, item: &Item) -> io::Result<()> {
        match item {
            Item::File { bytes, mode } => self.dir.write(&self.name, bytes, *mode),
            Item::Link(to) => self.dir.link_to(&self.name, to),
            Item::None => Ok(()),
            Item::Other => Err(no("only files can be made")),
        }
    }

    pub fn make_dir(&self) -> io::Result<()> {
        self.dir.make(&self.name)
    }

    /// Move it to `to`, where nothing is.
    pub fn move_to(&self, to: &Spot) -> io::Result<()> {
        patient(|| self.dir.rename(&self.name, &to.dir, &to.name))
    }

    /// Move it to `to`. Fails with [`io::ErrorKind::AlreadyExists`] if
    /// anything is there, even if it came this very moment.
    pub fn put_at(&self, to: &Spot) -> io::Result<()> {
        match self.dir.second_name(&self.name, &to.dir, &to.name) {
            Ok(()) => patient(|| self.remove()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
            // A disk without second names: there the look comes first.
            Err(_) if !to.is_taken()? => self.move_to(to),
            Err(_) => Err(io::ErrorKind::AlreadyExists.into()),
        }
    }

    pub fn remove(&self) -> io::Result<()> {
        self.dir.remove(&self.name)
    }

    /// Only an empty one goes.
    pub fn remove_dir(&self) -> io::Result<()> {
        self.dir.remove_dir(&self.name)
    }
}

/// On Windows a virus scanner has a new file open for a moment.
fn patient(mut f: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match f() {
            Err(e) if cfg!(windows) && tries < 20 && e.kind() != io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            r => return r,
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::ffi::OsString;
    use std::fs::File;
    use std::io::{self, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    use nix::fcntl::{AtFlags, OFlag, openat, readlinkat, renameat};
    use nix::sys::stat::{Mode, SFlag, fstatat, mkdirat};
    use nix::unistd::{UnlinkatFlags, linkat, symlinkat, unlinkat};

    use super::Item;

    pub type Name = OsString;

    pub fn name(b: &[u8]) -> io::Result<Name> {
        Ok(OsString::from_vec(b.to_vec()))
    }

    #[derive(Debug)]
    pub struct Dir(OwnedFd);

    fn folder() -> OFlag {
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC
    }

    impl Dir {
        pub fn open(p: &Path) -> io::Result<Dir> {
            Ok(Dir(nix::fcntl::open(p, folder(), Mode::empty())?))
        }

        pub fn again(&self) -> io::Result<Dir> {
            Ok(Dir(self.0.try_clone()?))
        }

        pub fn enter(&self, n: &Name) -> io::Result<Dir> {
            let how = folder() | OFlag::O_NOFOLLOW;
            match openat(&self.0, n.as_os_str(), how, Mode::empty()) {
                Ok(d) => Ok(Dir(d)),
                Err(_) if self.kind(n).is_ok_and(|k| k == SFlag::S_IFLNK) => Err(super::link()),
                Err(e) => Err(e.into()),
            }
        }

        pub fn make(&self, n: &Name) -> io::Result<()> {
            let all = Mode::from_bits_truncate(0o777);
            Ok(mkdirat(&self.0, n.as_os_str(), all)?)
        }

        fn kind(&self, n: &Name) -> io::Result<SFlag> {
            let st = fstatat(&self.0, n.as_os_str(), AtFlags::AT_SYMLINK_NOFOLLOW)?;
            Ok(SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT)
        }

        pub fn is_there(&self, n: &Name) -> io::Result<bool> {
            match self.kind(n) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                r => r.map(|_| true),
            }
        }

        /// Is `n`, which is there, spelled like that on the disk?
        pub fn spelled(&self, n: &Name) -> io::Result<bool> {
            let Some(name) = n.to_str() else {
                return Ok(true);
            };
            let low = name.to_lowercase();
            let other = match low == name {
                true => name.to_uppercase(),
                false => low.clone(),
            };
            // Most disks tell them apart, and then this is quick.
            if other == name || !self.is_there(&other.into())? {
                return Ok(true);
            }
            let how = folder();
            let mut all = nix::dir::Dir::openat(&self.0, ".", how, Mode::empty())?;
            let mut differs = false;
            for e in all.iter() {
                let e = e?;
                let is = e.file_name().to_bytes();
                if is == n.as_bytes() {
                    return Ok(true);
                }
                differs |= String::from_utf8_lossy(is).to_lowercase() == low;
            }
            Ok(!differs)
        }

        pub fn look(&self, n: &Name, max: u64) -> io::Result<Item> {
            let kind = self.kind(n)?;
            if kind == SFlag::S_IFLNK {
                return Ok(Item::Link(readlinkat(&self.0, n.as_os_str())?.into_vec()));
            }
            if kind != SFlag::S_IFREG {
                return Ok(Item::Other);
            }
            // Opening a pipe would wait for its other end.
            let how = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
            let f = File::from(openat(&self.0, n.as_os_str(), how, Mode::empty())?);
            let m = f.metadata()?;
            if !m.is_file() {
                return Ok(Item::Other);
            }
            Ok(Item::File {
                bytes: super::read(f, max)?,
                mode: m.mode() & 0o7777,
            })
        }

        pub fn write(&self, n: &Name, bytes: &[u8], mode: u32) -> io::Result<()> {
            let how = OFlag::O_WRONLY
                | OFlag::O_CREAT
                | OFlag::O_EXCL
                | OFlag::O_NOFOLLOW
                | OFlag::O_CLOEXEC;
            let ask = match mode {
                0 => 0o666,
                1 => 0o777,
                _ => 0o600,
            };
            let fd = openat(&self.0, n.as_os_str(), how, Mode::from_bits_truncate(ask))?;
            let mut f = File::from(fd);
            f.write_all(bytes)?;
            if mode > 1 {
                f.set_permissions(std::fs::Permissions::from_mode(mode))?;
            }
            f.sync_all()
        }

        pub fn link_to(&self, n: &Name, to: &[u8]) -> io::Result<()> {
            let to = std::ffi::OsStr::from_bytes(to);
            Ok(symlinkat(to, &self.0, n.as_os_str())?)
        }

        pub fn rename(&self, n: &Name, dir: &Dir, to: &Name) -> io::Result<()> {
            Ok(renameat(&self.0, n.as_os_str(), &dir.0, to.as_os_str())?)
        }

        pub fn second_name(&self, n: &Name, dir: &Dir, to: &Name) -> io::Result<()> {
            let f = AtFlags::empty();
            Ok(linkat(&self.0, n.as_os_str(), &dir.0, to.as_os_str(), f)?)
        }

        pub fn remove(&self, n: &Name) -> io::Result<()> {
            Ok(unlinkat(
                &self.0,
                n.as_os_str(),
                UnlinkatFlags::NoRemoveDir,
            )?)
        }

        pub fn remove_dir(&self, n: &Name) -> io::Result<()> {
            Ok(unlinkat(&self.0, n.as_os_str(), UnlinkatFlags::RemoveDir)?)
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use super::Item;

    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    pub type Name = OsString;

    pub fn name(b: &[u8]) -> io::Result<Name> {
        String::from_utf8(b.to_vec())
            .map(OsString::from)
            .map_err(|_| super::no("Windows has no such name"))
    }

    /// Its path, and handles to it and the folders above it up to the root.
    /// Without `FILE_SHARE_DELETE` none of them can be moved or replaced.
    #[derive(Debug, Clone)]
    pub struct Dir(PathBuf, Vec<Arc<File>>);

    fn hold(p: &Path) -> io::Result<Arc<File>> {
        let f = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(p)?;
        let t = f.metadata()?.file_type();
        // A junction counts as a link.
        if t.is_symlink() {
            return Err(super::link());
        }
        if !t.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Arc::new(f))
    }

    impl Dir {
        pub fn open(p: &Path) -> io::Result<Dir> {
            let p = crate::canonicalize(p)?;
            let f = hold(&p)?;
            Ok(Dir(p, vec![f]))
        }

        pub fn again(&self) -> io::Result<Dir> {
            Ok(self.clone())
        }

        pub fn enter(&self, n: &Name) -> io::Result<Dir> {
            let p = self.0.join(n);
            let mut held = self.1.clone();
            held.push(hold(&p)?);
            Ok(Dir(p, held))
        }

        pub fn make(&self, n: &Name) -> io::Result<()> {
            std::fs::create_dir(self.0.join(n))
        }

        pub fn is_there(&self, n: &Name) -> io::Result<bool> {
            match std::fs::symlink_metadata(self.0.join(n)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                r => r.map(|_| true),
            }
        }

        /// Is `n`, which is there, spelled like that on the disk?
        pub fn spelled(&self, n: &Name) -> io::Result<bool> {
            let p = self.0.join(n);
            let same = |is: &std::ffi::OsStr| {
                let (is, n) = (is.to_string_lossy(), n.to_string_lossy());
                is == n || is.to_lowercase() != n.to_lowercase()
            };
            if !std::fs::symlink_metadata(&p)?.is_symlink() {
                let real = std::fs::canonicalize(&p)?;
                return Ok(real.file_name().is_none_or(same));
            }
            let mut all = std::fs::read_dir(&self.0)?;
            Ok(!all.any(|e| e.is_ok_and(|e| !same(&e.file_name()))))
        }

        pub fn look(&self, n: &Name, max: u64) -> io::Result<Item> {
            let f = OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.0.join(n))?;
            let t = f.metadata()?.file_type();
            if t.is_symlink() {
                let to = std::fs::read_link(self.0.join(n))?;
                return Ok(Item::Link(to.to_string_lossy().into_owned().into()));
            }
            if !t.is_file() {
                return Ok(Item::Other);
            }
            Ok(Item::File {
                bytes: super::read(f, max)?,
                mode: 0,
            })
        }

        pub fn write(&self, n: &Name, bytes: &[u8], _: u32) -> io::Result<()> {
            let mut how = OpenOptions::new();
            let mut f = how.write(true).create_new(true).open(self.0.join(n))?;
            f.write_all(bytes)?;
            f.sync_all()
        }

        pub fn link_to(&self, _: &Name, _: &[u8]) -> io::Result<()> {
            Err(super::no("links can't be made on Windows"))
        }

        pub fn rename(&self, n: &Name, dir: &Dir, to: &Name) -> io::Result<()> {
            std::fs::rename(self.0.join(n), dir.0.join(to))
        }

        pub fn second_name(&self, n: &Name, dir: &Dir, to: &Name) -> io::Result<()> {
            std::fs::hard_link(self.0.join(n), dir.0.join(to))
        }

        pub fn remove(&self, n: &Name) -> io::Result<()> {
            std::fs::remove_file(self.0.join(n))
        }

        pub fn remove_dir(&self, n: &Name) -> io::Result<()> {
            std::fs::remove_dir(self.0.join(n))
        }
    }
}

fn read(f: std::fs::File, max: u64) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut b = Vec::new();
    f.take(max + 1).read_to_end(&mut b)?;
    if b.len() as u64 > max {
        return Err(io::Error::other("it is too large"));
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn file(s: &str) -> Item {
        Item::File {
            bytes: s.into(),
            mode: 0,
        }
    }

    #[test]
    fn names_that_lead_elsewhere_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let r = Root::open(t.path()).unwrap();
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/../b",
            "/x",
            "a//b",
            ".git/config",
            "a/.GIT/x",
            ".git",
            ".git.",
            ".git ",
            "GIT~1/x",
            "x\0y",
        ] {
            assert!(r.spot(bad.as_bytes(), true).is_err(), "{bad:?}");
        }
        for good in ["a", ".gitignore", "a b", "...x", "..x"] {
            assert!(r.spot(good.as_bytes(), false).unwrap().is_some(), "{good}");
        }
        #[cfg(windows)]
        for bad in ["a:b", "a\\b", "x.", "x "] {
            assert!(r.spot(bad.as_bytes(), true).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_folder_that_is_a_link_is_not_entered() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("p")).unwrap();
        fs::create_dir(t.path().join("out")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../out", t.path().join("p/l")).unwrap();
        #[cfg(windows)]
        {
            // Anybody may make a junction.
            let made = crate::quiet(
                std::process::Command::new("cmd")
                    .args(["/D", "/C", "mklink", "/J"])
                    .arg(t.path().join("p\\l"))
                    .arg(t.path().join("out")),
            )
            .output()
            .unwrap();
            assert!(made.status.success());
        }
        let r = Root::open(&t.path().join("p")).unwrap();
        assert!(r.spot(b"l/x", true).is_err());
        assert!(fs::read_dir(t.path().join("out")).unwrap().next().is_none());
        fs::write(t.path().join("p/f"), "").unwrap();
        assert!(r.spot(b"f/x", false).unwrap().is_none());
        let e = r.spot(b"f/x", true).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn nothing_is_written_over() {
        let t = tempfile::tempdir().unwrap();
        let r = Root::open(t.path()).unwrap();
        let a = r.spot(b"a", false).unwrap().unwrap();
        let b = r.spot(b"d/b", true).unwrap().unwrap();
        a.write(&file("a")).unwrap();
        assert!(a.write(&file("again")).is_err());
        a.put_at(&b).unwrap();
        assert!(!a.is_there().unwrap());
        assert!(b.look(10).unwrap().same(&file("a")));
        a.write(&file("new")).unwrap();
        let e = a.put_at(&b).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert!(a.is_there().unwrap() && b.look(10).unwrap().same(&file("a")));
        assert!(a.look(2).is_err(), "too large");
        assert_eq!(
            r.spot(b"d", false).unwrap().unwrap().look(9).unwrap(),
            Item::Other
        );
        assert!(r.spot(b"no/x", false).unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_that_is_held_stays() {
        let t = tempfile::tempdir().unwrap();
        let r = Root::open(t.path()).unwrap();
        let s = r.spot(b"d/x", true).unwrap().unwrap();
        assert!(fs::rename(t.path().join("d"), t.path().join("e")).is_err());
        s.write(&file("x")).unwrap();
        drop(s);
        fs::rename(t.path().join("d"), t.path().join("e")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn modes_and_links_stay() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let r = Root::open(t.path()).unwrap();
        let s = r.spot(b"x", false).unwrap().unwrap();
        let private = Item::File {
            bytes: b"x".to_vec(),
            mode: 0o750,
        };
        s.write(&private).unwrap();
        assert_eq!(s.look(9).unwrap(), private);
        let m = fs::metadata(t.path().join("x")).unwrap().permissions();
        assert_eq!(m.mode() & 0o777, 0o750);
        assert!(!private.same(&file("x")));
        let l = r.spot(b"l", false).unwrap().unwrap();
        l.write(&Item::Link(b"/nowhere".to_vec())).unwrap();
        assert_eq!(l.look(9).unwrap(), Item::Link(b"/nowhere".to_vec()));
        l.put_at(&r.spot(b"m", false).unwrap().unwrap()).unwrap();
        assert!(
            fs::symlink_metadata(t.path().join("m"))
                .unwrap()
                .is_symlink()
        );
    }
}
