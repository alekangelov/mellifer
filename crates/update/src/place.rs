//! Where this Mellifer is, and which version is current there.
//!
//! Installed by our installer (Windows) or from the archive (Linux):
//!
//! ```text
//! Mellifer/                 the place
//!   Mellifer.exe            opens the current version (mellifer-open)
//!   bin/mellifer.exe        the same for a terminal (mellifer-command)
//!   state.json              which one is current, and the one before
//!   versions/0.2.0/         everything of one version
//! ```
//!
//! On Linux `current` is a link to the current version's folder instead of the
//! two programs. On a Mac the current version is the app itself, wherever the
//! user put it, and `state.json` and the version before are in `update/` in
//! the data folder.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Doing, Error, Result, failed, newer, version};

/// In every version's folder, beside the programs: what this is. Written when
/// a release is packed; a build of your own has none.
pub const MARK: &str = "release.json";

/// What becomes of it when the version is deleted. A part of it may stay for a
/// while, because it still runs.
const GONE: &str = "release.gone";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub product: String,
    pub version: String,
    pub target: String,
    /// The system's package manager put it there and has to replace it.
    #[serde(default)]
    pub system: bool,
}

impl Mark {
    /// `dir` holds the programs. In a Mac's bundle only programs may lie
    /// beside programs, so it is in `Resources` there.
    pub fn of(dir: &Path) -> Option<Mark> {
        Mark::called(MARK, dir)
    }

    fn called(name: &str, dir: &Path) -> Option<Mark> {
        let there = [dir.join(name), dir.join("../Resources").join(name)];
        let text = there.iter().find_map(|p| std::fs::read(p).ok())?;
        let m: Mark = serde_json::from_slice(&text).ok()?;
        version(&m.version).map(|_| m)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Each version in a folder of its own.
    Versions,
    /// A Mac app.
    Bundle,
    /// Put there by a package manager.
    System,
    /// Built by the user, or not installed yet.
    Source,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub kind: Kind,
    /// The folder with the versions, or the Mac app.
    pub root: PathBuf,
    /// Where `state.json` and the versions are.
    pub store: PathBuf,
    /// The programs of the one that asks.
    pub programs: PathBuf,
}

/// The version before, for one click back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Old {
    pub version: String,
    /// The kind of database it reads.
    #[serde(default)]
    pub schema: u32,
    /// When it was replaced, in Unix seconds.
    #[serde(default)]
    pub at: i64,
    /// The copy of the database that the update to the version after it made.
    /// `None`: that one reads the same kind.
    #[serde(default)]
    pub copy: Option<String>,
}

/// A change of versions that has begun. While it is there, the next start goes
/// back to `from`, unless whoever does the change is still at it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub from: String,
    pub to: String,
    /// The kind of database that was there.
    pub schema: u32,
    /// Copies of databases that were there before, so that nobody takes one of
    /// them for one that this change made.
    #[serde(default)]
    pub copies: Vec<String>,
    /// Where this change puts the database, if it brings an old one back.
    #[serde(default)]
    pub aside: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub version: String,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub current: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Old>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
    /// The last change that didn't work out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failed>,
    /// The user went back from this one: not offered again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    /// The file with the chats of that one, if this one can't read them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
}

/// Held while versions are changed. It goes with the process that has it.
pub struct Lock(#[allow(dead_code)] File);

pub fn program(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Write a small file so that it is either the old or the new one.
pub fn write_whole(path: &Path, text: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let part = path.with_extension("part");
    let mut f = File::create(&part)?;
    f.write_all(text)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&part, path)
}

impl Place {
    /// Where the program that asks is installed.
    pub fn here() -> Place {
        let exe = std::env::current_exe().unwrap_or_default();
        let exe = mellifer_sys::canonicalize(&exe).unwrap_or(exe);
        let dir = exe.parent().unwrap_or(Path::new("."));
        Place::of(dir, &mellifer_protocol::home_dir())
    }

    /// The same for programs in `dir`, with the data in `home`.
    pub fn of(dir: &Path, home: &Path) -> Place {
        let place = |kind, root: &Path, store: PathBuf| Place {
            kind,
            root: root.into(),
            store,
            programs: dir.into(),
        };
        let none = || place(Kind::Source, dir, dir.into());
        let Some(m) = Mark::of(dir).filter(|m| m.product == crate::ID) else {
            return none();
        };
        if m.system {
            return place(Kind::System, dir, dir.into());
        }
        if dir.ends_with("Contents/MacOS")
            && let Some(app) = dir.ancestors().nth(2)
        {
            return place(Kind::Bundle, app, home.join("update"));
        }
        let versions = dir.parent().filter(|p| p.ends_with("versions"));
        match versions.and_then(Path::parent) {
            Some(root) if root.join("state.json").is_file() => {
                place(Kind::Versions, root, root.into())
            }
            _ => none(),
        }
    }

    /// The place `root`, seen from outside: the installer's.
    pub fn at(root: &Path) -> Place {
        Place {
            kind: Kind::Versions,
            root: root.into(),
            store: root.into(),
            programs: root.into(),
        }
    }

    /// Can it change versions by itself? If not, why, for the user.
    pub fn changes(&self) -> std::result::Result<(), &'static str> {
        match self.kind {
            Kind::Source => Err("You built this one yourself, so it doesn’t update itself."),
            Kind::System => Err("Your package manager installed it and updates it."),
            Kind::Bundle if self.root.to_string_lossy().contains("/AppTranslocation/") => Err(
                "Move Mellifer to your Applications folder first. macOS runs it from a \
                     place that can’t be changed.",
            ),
            _ => Ok(()),
        }
    }

    pub fn state(&self) -> State {
        let read = std::fs::read(self.store.join("state.json")).ok();
        let mut s: State = read
            .and_then(|t| serde_json::from_slice(&t).ok())
            .unwrap_or_default();
        if self.kind == Kind::Bundle
            && let Some(m) = Mark::of(&self.root.join("Contents/MacOS"))
        {
            s.current = m.version;
        }
        s
    }

    pub fn save(&self, s: &State) -> Result<()> {
        let text = serde_json::to_vec_pretty(s).expect("plain data");
        std::fs::create_dir_all(&self.store)
            .and_then(|()| write_whole(&self.store.join("state.json"), &text))
            .doing(|| "Couldn’t note which version is current".into())
    }

    /// The right to change versions. Only one has it at a time.
    pub fn lock(&self) -> Result<Lock> {
        self.lock_file("lock")
    }

    /// The right to download. Another one: who starts the app waits for a
    /// change of versions, but not for this.
    pub fn lock_to_get(&self) -> Result<Lock> {
        self.lock_file("getting")
    }

    fn lock_file(&self, name: &str) -> Result<Lock> {
        let open = || {
            std::fs::create_dir_all(&self.store)?;
            File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(self.store.join(name))
        };
        let f = open().doing(|| format!("Couldn’t write in {}", self.store.display()))?;
        match f.try_lock() {
            Ok(()) => Ok(Lock(f)),
            Err(TryLockError::WouldBlock) => Err(Error::Busy),
            Err(TryLockError::Error(e)) => Err(e).doing(|| "Couldn’t lock".into()),
        }
    }

    pub fn versions(&self) -> PathBuf {
        self.store.join("versions")
    }

    /// The folder of version `v`. Ours is not in it if it is the Mac app.
    pub fn folder(&self, v: &str) -> PathBuf {
        self.versions().join(v)
    }

    /// The programs of version `v`, current or not.
    pub fn programs_of(&self, v: &str) -> PathBuf {
        if self.kind != Kind::Bundle {
            return self.folder(v);
        }
        let now = self.root.join("Contents/MacOS");
        match Mark::of(&now).is_some_and(|m| m.version == v) {
            true => now,
            false => self.kept_app(v).join("Contents/MacOS"),
        }
    }

    fn kept_app(&self, v: &str) -> PathBuf {
        self.folder(v).join(format!("{}.app", crate::NAME))
    }

    /// Is all of version `v` there?
    pub fn has(&self, v: &str) -> bool {
        let dir = self.programs_of(v);
        version(v).is_some()
            && Mark::of(&dir).is_some_and(|m| m.version == v && m.product == crate::ID)
            && dir.join(program("melliferd")).is_file()
            && dir.join(program("mellifer-setup")).is_file()
            // There is none for Linux yet.
            && (cfg!(target_os = "linux") || dir.join(program("mellifer-app")).is_file())
    }

    /// What starts the current version, whichever that is: for the start menu
    /// and for starting with the computer.
    pub fn opener(&self) -> PathBuf {
        match self.kind {
            Kind::Versions if cfg!(windows) => self.root.join(program(crate::NAME)),
            Kind::Versions => self.root.join("current/mellifer-app"),
            Kind::Bundle => self.root.join("Contents/MacOS/mellifer-app"),
            Kind::System | Kind::Source => self.programs.join(program("mellifer-app")),
        }
    }

    /// Make version `s.current` the one that starts, together with the rest of
    /// `s`: both or neither.
    pub fn make_current(&self, s: &State) -> Result<()> {
        if !self.has(&s.current) {
            return failed(format!("Version {} isn’t all there", s.current));
        }
        match self.kind {
            Kind::Versions => {
                self.save(s)?;
                self.link(&s.current)
            }
            Kind::Bundle => {
                self.save(s)?;
                self.swap_app(&s.current)
            }
            _ => failed("This one doesn’t change versions"),
        }
    }

    #[cfg(unix)]
    fn link(&self, v: &str) -> Result<()> {
        let (new, now) = (self.root.join("current.new"), self.root.join("current"));
        let _ = std::fs::remove_file(&new);
        std::os::unix::fs::symlink(Path::new("versions").join(v), &new)
            .and_then(|()| std::fs::rename(&new, &now))
            .doing(|| "Couldn’t switch to the other version".into())
    }

    #[cfg(not(unix))]
    fn link(&self, _: &str) -> Result<()> {
        Ok(())
    }

    /// The app and the kept one change places, and the kept one's folder gets
    /// the name of what is in it now.
    #[cfg(target_os = "macos")]
    fn swap_app(&self, v: &str) -> Result<()> {
        let what = || "Couldn’t replace the app".to_string();
        let now = Mark::of(&self.root.join("Contents/MacOS")).map(|m| m.version);
        if now.as_deref() != Some(v) {
            let kept = self.kept_app(v);
            if mellifer_sys::swap(&self.root, &kept).is_err() {
                // Another disk: bring it over first, then swap there.
                let ditto = |a: &Path, b: &Path| -> std::io::Result<()> {
                    let _ = std::fs::remove_dir_all(b);
                    let mut c = std::process::Command::new("/usr/bin/ditto");
                    match c.arg(a).arg(b).status()?.success() {
                        true => Ok(()),
                        false => Err(std::io::Error::other("the copy failed")),
                    }
                };
                let near = self.root.with_extension("new");
                ditto(&kept, &near).doing(what)?;
                mellifer_sys::swap(&self.root, &near).doing(what)?;
                ditto(&near, &kept).doing(what)?;
                let _ = std::fs::remove_dir_all(&near);
            }
        }
        self.name_kept();
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn swap_app(&self, _: &str) -> Result<()> {
        failed("only a Mac has such an app")
    }

    /// Folders of kept Mac apps are named after what is in them, also when the
    /// swap was cut off right after it.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn name_kept(&self) {
        for e in std::fs::read_dir(self.versions()).into_iter().flatten() {
            let Ok(e) = e else { continue };
            let app = e.path().join(format!("{}.app", crate::NAME));
            if let Some(m) = Mark::of(&app.join("Contents/MacOS"))
                && e.file_name() != *m.version
            {
                let to = self.folder(&m.version);
                let _ = std::fs::remove_dir_all(&to);
                let _ = std::fs::rename(e.path(), to);
            }
        }
    }

    /// Take away all versions but the current one, the one before and one that
    /// waits to be installed, and what was left half done. What is still in use
    /// stays until next time.
    pub fn tidy(&self) {
        // Somebody may be getting one right now.
        let Ok(_lock) = self.lock_to_get() else {
            return;
        };
        let s = self.state();
        let waits = |v: &str| newer(v, &s.current) && s.left.as_deref() != Some(v) && self.has(v);
        let keep = [Some(&s.current), s.previous.as_ref().map(|p| &p.version)];
        for e in std::fs::read_dir(self.versions()).into_iter().flatten() {
            let Ok(e) = e else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if s.pending.is_none()
                && !keep.iter().flatten().any(|k| **k == name)
                && !waits(&name)
                && self.is_ours(&name)
            {
                let _ = self.drop_version(&name);
            }
        }
    }

    /// The programs in the folder `name`, whichever version they are.
    fn inside(&self, name: &str) -> PathBuf {
        match self.kind {
            Kind::Bundle => self.kept_app(name).join("Contents/MacOS"),
            _ => self.folder(name),
        }
    }

    /// Did we put the folder `name` there? Others have a "versions" too.
    fn is_ours(&self, name: &str) -> bool {
        if let Some(v) = name.strip_suffix(".part") {
            return matches!(v, "new" | "old") || version(v).is_some();
        }
        let dir = self.inside(name);
        let m = Mark::of(&dir).or_else(|| Mark::called(GONE, &dir));
        m.is_some_and(|m| m.product == crate::ID)
    }

    /// Its mark goes first. Windows doesn't delete a program that still runs,
    /// and what is left of a version must not pass for a whole one.
    fn drop_version(&self, name: &str) -> std::io::Result<()> {
        let dir = self.inside(name);
        for d in [dir.clone(), dir.join("../Resources")] {
            if d.join(MARK).is_file() {
                std::fs::rename(d.join(MARK), d.join(GONE))?;
            }
        }
        std::fs::remove_dir_all(self.folder(name))
    }

    /// All versions that are ours, for the uninstaller.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn drop_all(&self) -> std::io::Result<()> {
        for e in std::fs::read_dir(self.versions()).into_iter().flatten() {
            let name = e?.file_name().to_string_lossy().into_owned();
            if self.is_ours(&name) {
                self.drop_version(&name)?;
            }
        }
        // It stays if somebody else has something in it.
        let _ = std::fs::remove_dir(self.versions());
        Ok(())
    }

    /// Fails if something else is in the folder already: updating and
    /// uninstalling would go through it.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn only_ours(&self) -> Result<()> {
        let names = |d: &Path| -> Vec<String> {
            let all = std::fs::read_dir(d).into_iter().flatten().flatten();
            all.map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        };
        let versions = names(&self.versions());
        if versions.iter().any(|n| self.is_ours(n)) {
            return Ok(());
        }
        // What an install that was cut off right at the start leaves.
        let begun = ["lock", "getting", "versions"];
        let all = names(&self.root);
        if versions.is_empty() && all.iter().all(|n| begun.contains(&n.as_str())) {
            return Ok(());
        }
        failed(format!(
            "There are other things in {} already. Choose an empty folder, or one that isn’t \
             there yet",
            self.root.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(dir: &Path, v: &str, system: bool) {
        std::fs::create_dir_all(dir).unwrap();
        let m = Mark {
            product: crate::ID.into(),
            version: v.into(),
            target: crate::TARGET.into(),
            system,
        };
        std::fs::write(dir.join(MARK), serde_json::to_vec(&m).unwrap()).unwrap();
        for p in ["melliferd", "mellifer-setup", "mellifer-app"] {
            std::fs::write(dir.join(program(p)), v).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_version_that_is_half_removed_is_not_there() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let p = Place::at(t.path());
        for v in ["0.1.0", "0.2.0"] {
            put(&p.folder(v), v, false);
        }
        p.save(&State {
            current: "0.1.0".into(),
            left: Some("0.2.0".into()),
            ..State::default()
        })
        .unwrap();
        // Still runs: nobody may delete it.
        let service = p.folder("0.2.0").join(program("melliferd"));
        let runs = File::options().read(true).share_mode(1).open(&service);
        assert!(p.has("0.2.0"));
        p.tidy();
        assert!(service.is_file() && !p.has("0.2.0"));
        drop(runs);
        p.tidy();
        assert!(!p.folder("0.2.0").exists() && p.has("0.1.0"));
    }

    #[test]
    fn folders_of_others_stay() {
        let t = tempfile::tempdir().unwrap();
        let p = Place::at(&t.path().join("M"));
        p.only_ours().unwrap();
        std::fs::create_dir_all(&p.root).unwrap();
        p.only_ours().unwrap();
        // An install that was killed.
        drop(p.lock().unwrap());
        std::fs::create_dir_all(p.folder("new.part")).unwrap();
        p.only_ours().unwrap();
        // Somebody's versions of something else.
        let other = Place::at(&t.path().join("pyenv"));
        let python = other.folder("3.12.1").join("python.exe");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, "").unwrap();
        assert!(other.only_ours().is_err());
        let docs = Place::at(&t.path().join("docs"));
        std::fs::create_dir_all(&docs.root).unwrap();
        std::fs::write(docs.root.join("novel.txt"), "").unwrap();
        assert!(docs.only_ours().is_err());
        // They came later.
        put(&other.folder("0.1.0"), "0.1.0", false);
        put(&other.folder("0.2.0"), "0.2.0", false);
        other.only_ours().unwrap();
        other
            .save(&State {
                current: "0.2.0".into(),
                ..State::default()
            })
            .unwrap();
        other.tidy();
        assert!(python.exists() && !other.folder("0.1.0").exists());
        other.drop_all().unwrap();
        assert!(python.exists() && !other.folder("0.2.0").exists());
    }

    #[test]
    fn a_place_knows_how_it_was_installed() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let kind = |d: &Path| Place::of(d, &home).kind;
        let v = t.path().join("Mellifer/versions/0.2.0");
        std::fs::create_dir_all(&v).unwrap();
        assert_eq!(kind(&v), Kind::Source, "no mark");
        put(&v, "0.2.0", false);
        assert_eq!(kind(&v), Kind::Source, "unpacked, not installed");
        std::fs::write(t.path().join("Mellifer/state.json"), "{}").unwrap();
        assert_eq!(kind(&v), Kind::Versions);
        let p = Place::of(&v, &home);
        assert_eq!(p.root, t.path().join("Mellifer"));
        assert!(p.changes().is_ok());
        let deb = t.path().join("usr/lib/mellifer");
        put(&deb, "0.2.0", true);
        assert_eq!(kind(&deb), Kind::System);
        assert!(Place::of(&deb, &home).changes().is_err());
        let mac = t.path().join("Mellifer.app/Contents/MacOS");
        std::fs::create_dir_all(&mac).unwrap();
        put(
            &t.path().join("Mellifer.app/Contents/Resources"),
            "0.2.0",
            false,
        );
        assert_eq!(kind(&mac), Kind::Bundle);
        let p = Place::of(&mac, &home);
        assert_eq!(p.root, t.path().join("Mellifer.app"));
        assert_eq!(p.state().current, "0.2.0");
        // Another product's files are none of ours.
        let text = std::fs::read_to_string(v.join(MARK)).unwrap();
        std::fs::write(v.join(MARK), text.replace(crate::ID, "other")).unwrap();
        assert_eq!(kind(&v), Kind::Source);
    }

    #[test]
    fn only_a_whole_version_becomes_current() {
        let t = tempfile::tempdir().unwrap();
        let p = Place::at(t.path());
        let mut s = State {
            current: "0.2.0".into(),
            ..Default::default()
        };
        assert!(p.make_current(&s).is_err());
        put(&p.folder("0.2.0"), "0.2.0", false);
        p.make_current(&s).unwrap();
        assert_eq!(p.state(), s);
        put(&p.folder("0.3.0"), "0.2.9", false);
        s.current = "0.3.0".into();
        assert!(p.make_current(&s).is_err(), "it is another version");
        assert_eq!(p.state().current, "0.2.0");
    }

    #[test]
    fn one_change_at_a_time_and_old_versions_go() {
        let t = tempfile::tempdir().unwrap();
        let p = Place::at(t.path());
        let l = p.lock().unwrap();
        assert!(matches!(p.lock(), Err(Error::Busy)));
        drop(l);
        p.lock().unwrap();
        for v in ["0.1.0", "0.2.0", "0.3.0", "0.4.0.part"] {
            put(&p.folder(v), "0.1.0", false);
        }
        let mut s = State {
            current: "0.3.0".into(),
            pending: Some(Pending {
                from: "0.2.0".into(),
                to: "0.3.0".into(),
                schema: 1,
                copies: vec![],
                aside: String::new(),
            }),
            ..Default::default()
        };
        p.save(&s).unwrap();
        p.tidy();
        assert!(p.folder("0.1.0").exists(), "not in the middle of a change");
        s.pending = None;
        s.previous = Some(Old {
            version: "0.2.0".into(),
            schema: 1,
            at: 0,
            copy: None,
        });
        p.save(&s).unwrap();
        p.tidy();
        let mut left: Vec<_> = std::fs::read_dir(p.versions())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["0.2.0", "0.3.0"]);
    }
}
