//! Installing Mellifer, keeping it up to date, and going back.
//!
//! Every version has a folder of its own. What the start menu, the service and
//! the terminal open is a small program that starts the version which is
//! current, so an update is written in full beside what runs and then becomes
//! current in one step. On a Mac the app is one bundle, and the step is a swap
//! of two bundles.
//!
//! - [`note`]: what a release offers, signed by us
//! - [`fetch`]: looking for it and getting it
//! - [`pack`]: the archives, and the one inside the Windows installer
//! - [`place`]: where this Mellifer is installed and what is current there
//! - `data`: deleting the data folder, and nothing of anybody else
//! - `database`: which file is whose when versions change
//! - [`finish`]: from one version to another, and back if that fails
//! - [`windows`]: the start menu and the list of installed apps

// On macOS the app goes to the Trash, and what it put in its folder stays.
#[cfg(any(windows, target_os = "linux", test))]
mod data;
mod database;
#[cfg(feature = "net")]
pub mod fetch;
pub mod finish;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod note;
pub mod pack;
pub mod place;
#[cfg(windows)]
pub mod windows;

pub use mellifer_sys::product::{ID, NAME, VERSION};
pub use place::Place;

/// The public halves of our keys: `release-keys.txt`, or the keys of a test
/// build.
pub const KEYS: &str = match option_env!("MELLIFER_BUILD_KEYS") {
    Some(k) => k,
    None => include_str!("../release-keys.txt"),
};

/// Where releases are.
pub const SITE: &str = match option_env!("MELLIFER_BUILD_SITE") {
    Some(s) => s,
    None => "https://github.com/alekangelov/mellifer/releases",
};

/// The kind of computer this build is for, as releases name it.
pub const TARGET: &str = if cfg!(all(windows, target_arch = "x86_64")) {
    "windows-x86_64"
} else if cfg!(all(windows, target_arch = "aarch64")) {
    "windows-aarch64"
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "macos-aarch64"
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    "macos-x86_64"
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "linux-x86_64"
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "linux-aarch64"
} else {
    "other"
};

/// What went wrong, in words for the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Couldn’t reach the download page: {0}")]
    Offline(String),
    #[error("There is no release yet")]
    NoRelease,
    #[error("The new version isn’t from us, or it is damaged: {0}. Nothing was changed")]
    NotOurs(String),
    #[error("Not enough room on the disk: {need} MB are needed, {free} MB are free")]
    NoRoom { need: u64, free: u64 },
    #[error("Mellifer is being updated already")]
    Busy,
    #[error("{0}")]
    Failed(String),
    #[error("{what}: {source}")]
    Io {
        what: String,
        source: std::io::Error,
    },
}

impl Error {
    /// What is wrong and what to do about it, for a window that has nothing
    /// else in it.
    pub fn help(&self) -> String {
        let s = self.to_string();
        match self {
            Error::NoRoom { need, free } => {
                let more = (need.saturating_sub(*free) + 100).next_multiple_of(100);
                format!("The disk is full: free {more} MB, then try again.")
            }
            Error::Io { source, .. } if source.kind() == std::io::ErrorKind::StorageFull => {
                "The disk is full: free 200 MB, then try again.".into()
            }
            Error::Io { what, source } if finish::in_use(source) => format!(
                "{what}, because another program has the file open, perhaps a backup or a virus \
                 scanner. Close it or restart the computer, then try again."
            ),
            Error::Failed(_) if s.contains("ry again") => format!("{s}."),
            _ => format!("{s}. Restart the computer, then try again."),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn failed<T>(text: impl Into<String>) -> Result<T> {
    Err(Error::Failed(text.into()))
}

pub(crate) trait Doing<T> {
    fn doing(self, what: impl FnOnce() -> String) -> Result<T>;
}

impl<T> Doing<T> for std::io::Result<T> {
    fn doing(self, what: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|source| Error::Io {
            what: what(),
            source,
        })
    }
}

/// `1.2.3`, or `None` for what isn't a version. Versions become names of
/// folders, so nothing else gets through.
pub fn version(s: &str) -> Option<semver::Version> {
    (s.len() < 40).then(|| semver::Version::parse(s).ok())?
}

pub fn newer(a: &str, than: &str) -> bool {
    matches!((version(a), version(than)), (Some(a), Some(b)) if a > b)
}

/// Fails unless `need` bytes and some more are free where `dir` is.
pub fn room(dir: &std::path::Path, need: u64) -> Result<()> {
    const SPARE: u64 = 50 << 20;
    // The folder itself may not be there yet.
    let there = dir.ancestors().find(|p| p.is_dir()).unwrap_or(dir);
    match mellifer_sys::free_space(there) {
        Some(free) if free < need + SPARE => Err(Error::NoRoom {
            need: (need + SPARE) >> 20,
            free: free >> 20,
        }),
        _ => Ok(()),
    }
}

/// The name of the app of this data folder, for [`mellifer_sys::first_instance`]
/// and `ask_to_quit`. Versions must agree on it: never change it.
pub fn app_name(home: &std::path::Path) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    home.hash(&mut h);
    format!("{:x}", h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_number() {
        assert!(newer("0.10.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0-rc.1", "0.1.0"));
        for bad in ["", "1", "../1.0.0", "1.0.0/..", "1.0.0 ", "v1.0.0"] {
            assert!(version(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_full_disk_is_said_before() {
        let here = std::env::temp_dir().join("not/there/yet");
        room(&here, 0).unwrap();
        let e = room(&here, 1 << 60).unwrap_err().to_string();
        assert!(e.contains("Not enough room") && e.contains("MB"), "{e}");
    }

    #[test]
    fn our_own_version_is_one() {
        assert!(version(VERSION).is_some());
    }
}
