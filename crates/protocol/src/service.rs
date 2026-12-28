//! Whether a background service has this data folder, also when it doesn't
//! answer. The files are an agreement between versions: never change a name.

use std::fs::{File, TryLockError};
use std::io::Result;
use std::path::{Path, PathBuf};

const LOCK: &str = "melliferd.lock";
const PID: &str = "melliferd.pid";

/// Written by every service before it starts anything by itself. Without it,
/// a version that didn't work out has sent nothing either.
pub const BEGAN: &str = "melliferd.began";

/// There while the database is a copy from before an update that no service
/// has opened yet: what was waiting in it may long be done.
pub const RESTORED: &str = "melliferd.restored";

/// What has to go on after an update. It belongs to the database next to it.
pub const GO_ON: &str = "mellifer.db-go-on";

/// There if the data folder was empty when a service first used it: all in it
/// is Mellifer's, and may go when it is uninstalled.
pub const FOLDER: &str = "melliferd.folder";

/// A database that a change of versions put aside: for `daemon.kept`.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct KeptDb {
    pub name: String,
    pub size: u64,
    /// When it was last used, in Unix seconds.
    pub at: i64,
}

/// What the app and the installer may write before the first service starts.
const EARLY: [&str; 7] = [
    "app-away.json",
    "app-settings.json",
    "app-tabs.json",
    "app-update.json",
    "getting-started-done",
    "keys.json",
    "mellifer-update.log",
];

fn note_whose(home: &Path) -> Result<()> {
    if home.join("mellifer.db").exists() {
        return Ok(());
    }
    for e in std::fs::read_dir(home)? {
        let name = e?.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("melliferd.") && !EARLY.contains(&&*name) {
            return Ok(());
        }
    }
    std::fs::write(home.join(FOLDER), "")
}

fn lock_file(home: &Path) -> PathBuf {
    home.join(LOCK)
}

/// Installed versions lie next to each other, and `state.json` above them says
/// which one is current. One that is started just as somebody changes versions
/// may be the wrong one by now, and must leave the database alone.
fn my_turn(home: &Path, programs: &Path) -> std::result::Result<(), String> {
    let versions = programs.parent().filter(|d| d.ends_with("versions"));
    let state = versions
        .and_then(Path::parent)
        .and_then(|root| std::fs::read(root.join("state.json")).ok())
        .and_then(|t| serde_json::from_slice::<serde_json::Value>(&t).ok());
    let Some(state) = state else { return Ok(()) };
    let me = programs.file_name().unwrap_or_default().to_string_lossy();
    match state["current"].as_str() {
        Some(v) if !v.is_empty() && v != me => Err(format!("{v} is current, not {me}")),
        // Cut off between two moves: an empty one would take its place.
        _ if state["pending"]["schema"].as_u64() > Some(0)
            && !home.join("mellifer.db").exists() =>
        {
            Err("the database is being moved".into())
        }
        _ => Ok(()),
    }
}

/// The right to open the database of `home`, for as long as the file is held
/// (so until the process ends, however it does). `None`: another service has
/// it. An error also if another version is current.
pub fn lock_service(home: &Path) -> Result<Option<File>> {
    std::fs::create_dir_all(home)?;
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_file(home))?;
    match f.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    let exe = std::env::current_exe()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    // Only now: whoever changes versions says so first, and then ends the one
    // that has the lock.
    my_turn(home, exe.parent().unwrap_or(&exe)).map_err(std::io::Error::other)?;
    note_whose(home)?;
    // Beside it: on Windows nobody can read a file that is locked.
    std::fs::write(home.join(PID), std::process::id().to_string())?;
    Ok(Some(f))
}

/// Does a service have `home` right now, whether it answers or not? If so, its
/// process, when that can be read.
pub fn service_holds(home: &Path) -> Option<Option<u32>> {
    // Not made here: without the file nobody ever had it.
    let f = File::options().write(true).open(lock_file(home)).ok()?;
    match f.try_lock() {
        Err(TryLockError::WouldBlock) => {
            let pid = std::fs::read_to_string(home.join(PID)).ok();
            Some(pid.and_then(|p| p.trim().parse().ok()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_that_is_not_current_leaves_the_database_alone() {
        let t = tempfile::tempdir().unwrap();
        let (home, me) = (t.path().join("h"), t.path().join("versions/0.1.0"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&me).unwrap();
        let state = |s: &str| std::fs::write(t.path().join("state.json"), s).unwrap();
        assert_eq!(my_turn(&home, &me), Ok(()), "nothing says otherwise");
        state(r#"{"current": "0.2.0"}"#);
        assert!(my_turn(&home, &me).is_err());
        assert_eq!(my_turn(&home, t.path()), Ok(()), "a build of one's own");
        state(r#"{"current": "0.1.0", "pending": {"schema": 7}}"#);
        assert!(my_turn(&home, &me).is_err(), "no empty database");
        std::fs::write(home.join("mellifer.db"), "").unwrap();
        assert_eq!(my_turn(&home, &me), Ok(()));
    }

    #[test]
    fn one_service_has_a_folder() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("h");
        assert_eq!(service_holds(&home), None);
        let mine = lock_service(&home).unwrap().unwrap();
        assert!(lock_service(&home).unwrap().is_none());
        assert_eq!(service_holds(&home), Some(Some(std::process::id())));
        drop(mine);
        assert_eq!(service_holds(&home), None);
        assert!(lock_service(&home).unwrap().is_some());
    }
}
