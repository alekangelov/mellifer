//! Deleting the data folder with everything we put in it, and nothing else.
//! `MELLIFER_HOME` can be any folder, also one with somebody's documents, so
//! what goes is what has one of our names; the folder itself only when
//! nothing is left in it.

use std::path::Path;

use mellifer_protocol::FOLDER;

use crate::finish::patiently;
use crate::{Doing, NAME, Result, database};

/// Nobody else calls a file that.
fn clearly_ours(name: &str) -> bool {
    database::is_ours(name) || name.starts_with("melliferd.") || name == "mellifer-update.log"
}

/// Everything else that Mellifer makes in a data folder. In a folder that
/// isn't ours alone, an "attachments" can be the user's.
const NAMES: [&str; 24] = [
    "app-away.json",
    "app-settings.json",
    "app-settings.json.new",
    "app-settings.last.json",
    "app-settings.broken.json",
    "app-tabs.json",
    "app-update.json",
    "attachments",
    "d.sock",
    "empty",
    "getting-started-done",
    "hcloud-token",
    "held",
    "keys.json",
    "notify.png",
    "ntfy-token",
    "sample",
    "snapshots",
    "ssh",
    "telegram-token",
    "undo",
    // The Mac app before, and what versions were changed.
    "update",
    "uploads",
    "go-on.json",
];

/// It is ours alone: it has the usual name, or it was empty when the service
/// first used it.
fn alone(home: &Path) -> bool {
    let usual = mellifer_sys::product::data_folder();
    home.file_name().is_some_and(|n| n == usual.as_str()) || home.join(FOLDER).is_file()
}

fn delete(p: &Path) -> std::io::Result<()> {
    let r = match std::fs::symlink_metadata(p) {
        // Neither follows a link: what it leads to stays.
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(m) if cfg!(windows) && is_folder_link(&m) => std::fs::remove_dir(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) => Err(e),
    };
    match r {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

#[cfg(windows)]
fn is_folder_link(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::FileTypeExt;
    m.file_type().is_symlink_dir()
}

#[cfg(not(windows))]
fn is_folder_link(_: &std::fs::Metadata) -> bool {
    false
}

/// Delete our files in `home`, and the folder if that was all. What the user
/// has to know if it wasn't.
pub fn remove(home: &Path) -> Result<Option<String>> {
    // `home` may be a link, or be written in another way.
    let Ok(real) = std::fs::canonicalize(home) else {
        return Ok(None);
    };
    let alone = alone(&real) || alone(home);
    let what = || format!("Couldn’t delete everything in {}", home.display());
    let mut left = false;
    let mut all = Vec::new();
    for e in std::fs::read_dir(&real).doing(what)? {
        let name = e.doing(what)?.file_name().to_string_lossy().into_owned();
        match clearly_ours(&name) || alone && NAMES.contains(&name.as_str()) {
            true => all.push(name),
            false => left = true,
        }
    }
    // Cut off in the middle, it is still ours the next time.
    all.sort_by_key(|n| n == FOLDER);
    let mut held = Vec::new();
    for name in all {
        // A file that somebody has open is no reason to leave the others.
        if (name != FOLDER || held.is_empty()) && patiently(|| delete(&real.join(&name))).is_err() {
            held.push(name);
        }
    }
    let at = home.display();
    if !held.is_empty() {
        return Ok(Some(format!(
            "{at} stays: other programs have files in it open ({}). Close them, then delete the \
             folder yourself.",
            held.join(", ")
        )));
    }
    if left {
        return Ok(Some(match alone {
            true => format!("{at} stays: there are other files in it."),
            false => format!(
                "{at} stays: it has files in it that may not be {NAME}’s. Look there yourself for \
                 keys (hcloud-token, telegram-token, ntfy-token) and other things you don’t need \
                 any more."
            ),
        }));
    }
    // If `home` is a link, it goes too.
    let gone = |p: &Path| match patiently(|| std::fs::remove_dir(p)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::fs::remove_file(p),
        r => r,
    };
    if gone(&real).is_err() && real.is_dir() {
        return Ok(Some(format!(
            "The folder {at} is empty but stays, because a terminal or another program is open in \
             it. Close that, then delete the folder yourself."
        )));
    }
    if real != home {
        let _ = gone(home);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }

    fn fill(home: &Path) {
        for n in [
            "mellifer.db",
            "mellifer.db-wal",
            "mellifer.db.newer-2",
            "melliferd.log",
            "mellifer-update.log",
            "app-settings.json",
            "snapshots/a/b",
        ] {
            put(&home.join(n));
        }
    }

    #[test]
    fn a_folder_with_other_things_keeps_them() {
        let t = tempfile::tempdir().unwrap();
        let docs = t.path().join("Documents");
        fill(&docs);
        for n in ["novel.txt", "attachments/photo.jpg", "mellifer.dbx"] {
            put(&docs.join(n));
        }
        let said = remove(&docs).unwrap().unwrap();
        assert!(said.contains("hcloud-token"), "{said}");
        for n in ["novel.txt", "attachments/photo.jpg", "mellifer.dbx"] {
            assert!(docs.join(n).exists(), "{n}");
        }
        assert!(!docs.join("mellifer.db").exists());
        let left = std::fs::read_dir(&docs).unwrap().count();
        assert_eq!(left, 5, "and app-settings.json, which can be anybody's");
    }

    #[test]
    fn our_own_folder_goes() {
        let t = tempfile::tempdir().unwrap();
        // The service saw that it was empty.
        let own = t.path().join("own");
        drop(mellifer_protocol::lock_service(&own).unwrap());
        fill(&own);
        put(&own.join("attachments/a.png"));
        assert_eq!(remove(&own).unwrap(), None);
        assert!(!own.exists());
        // One with something in it isn't.
        let other = t.path().join("other");
        put(&other.join("undo/essay.txt"));
        drop(mellifer_protocol::lock_service(&other).unwrap());
        remove(&other).unwrap().unwrap();
        assert!(other.join("undo/essay.txt").exists());
        // The usual one, with a file of the user's.
        let usual = t.path().join(mellifer_sys::product::data_folder());
        fill(&usual);
        put(&usual.join("notes.txt"));
        remove(&usual).unwrap().unwrap();
        let left: Vec<_> = std::fs::read_dir(&usual).unwrap().collect();
        assert_eq!(left.len(), 1);
        assert_eq!(remove(&t.path().join("not there")).unwrap(), None);
    }

    /// Nothing behind a link inside is touched, and the folder may be one.
    #[test]
    fn links_are_not_followed() {
        let t = tempfile::tempdir().unwrap();
        let (real, link) = (t.path().join("real"), t.path().join("link"));
        let far = t.path().join("far");
        put(&far.join("keep.txt"));
        drop(mellifer_protocol::lock_service(&real).unwrap());
        fill(&real);
        #[cfg(unix)]
        let make = |to: &Path, at: &Path| std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        let make = |to: &Path, at: &Path| {
            let mut c = std::process::Command::new("cmd");
            c.args(["/c", "mklink", "/J"]).arg(at).arg(to);
            assert!(c.output().unwrap().status.success());
        };
        make(&far, &real.join("attachments"));
        make(&real, &link);
        assert_eq!(remove(&link).unwrap(), None);
        assert!(!real.exists() && std::fs::symlink_metadata(&link).is_err());
        assert!(far.join("keep.txt").exists());
    }

    /// A terminal is open in it. All that can go goes, and the rest is said.
    #[cfg(windows)]
    #[test]
    fn a_folder_in_use_is_emptied_and_said() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("h");
        fill(&home);
        std::fs::write(home.join(FOLDER), "").unwrap();
        let mut c = std::process::Command::new("cmd");
        c.args(["/d", "/c", "pause"]).current_dir(&home);
        c.stdin(std::process::Stdio::piped());
        c.stdout(std::process::Stdio::piped());
        let mut c = c.spawn().unwrap();
        // It asks for a key, so it is there.
        let mut asks = [0];
        std::io::Read::read_exact(c.stdout.as_mut().unwrap(), &mut asks).unwrap();
        let r = remove(&home);
        drop(c.stdin.take());
        let _ = c.wait();
        let says = r.unwrap().unwrap();
        assert!(says.contains("empty but stays"), "{says}");
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);

        // And one file that somebody has open.
        fill(&home);
        std::fs::write(home.join(FOLDER), "").unwrap();
        use std::os::windows::fs::OpenOptionsExt;
        let mut f = std::fs::File::options();
        let f = f.read(true).share_mode(1).open(home.join("mellifer.db"));
        let says = remove(&home).unwrap().unwrap();
        drop(f);
        assert!(says.contains("(mellifer.db)"), "{says}");
        assert_eq!(remove(&home).unwrap(), None, "and the next time");
    }
}
