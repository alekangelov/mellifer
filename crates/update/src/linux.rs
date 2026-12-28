//! Installing on Linux from the unpacked archive, for one user and without
//! root: the versions in `~/.local/share/mellifer`, `mellifer` and `melliferd`
//! in `~/.local/bin`, and a service of the user's own systemd.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::finish::{Open, Waits, Work, service_there, stop_service};
use crate::place::{Mark, Place, State};
use crate::{Doing, ID, Result, failed, newer};

fn user() -> PathBuf {
    mellifer_sys::user_home().unwrap_or_default()
}

fn from_env(name: &str, usual: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| user().join(usual))
}

pub fn usual_place() -> PathBuf {
    from_env("XDG_DATA_HOME", ".local/share").join(ID)
}

fn unit() -> PathBuf {
    from_env("XDG_CONFIG_HOME", ".config").join(format!("systemd/user/{ID}d.service"))
}

/// The same for the package and for the archive. `KillMode=mixed`: the service
/// ends its agents itself.
pub const UNIT: &str = include_str!("../../../scripts/melliferd.service");

fn links(root: &Path) -> [(PathBuf, PathBuf); 2] {
    let bin = user().join(".local/bin");
    [
        ("mellifer", ID.to_string()),
        ("melliferd", format!("{ID}d")),
    ]
    .map(|(from, to)| (root.join("current").join(from), bin.join(to)))
}

fn systemctl(args: &[&str]) -> bool {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let at = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy(&e.path(), &at)?;
        } else {
            std::fs::copy(e.path(), &at)?;
            std::fs::File::open(&at)?.sync_all()?;
        }
    }
    Ok(())
}

/// Install the programs in `from`. What was there before is updated.
pub fn install(from: &Path, root: &Path, home: &Path, say: &dyn Fn(&str)) -> Result<()> {
    let Some(m) = Mark::of(from).filter(|m| m.product == ID && !m.system) else {
        return failed("Run this in the folder that the downloaded archive was unpacked to");
    };
    let p = Place::at(root);
    p.only_ours()?;
    let s = p.state();
    if newer(&s.current, &m.version) {
        return failed(format!(
            "Mellifer {} is installed, which is newer than {}. `mellifer update --back` goes back one version",
            s.current, m.version
        ));
    }
    // Files can be lost. There is nothing to go back to then.
    let broken = !s.current.is_empty() && !p.has(&s.current);
    if s.current == m.version && !broken {
        return failed(format!("Mellifer {} is installed already", m.version));
    }
    let work = || Work {
        place: &p,
        home,
        open: Open::No,
        app: None,
        waits: Waits::default(),
        say,
    };
    {
        let _lock = p.lock()?;
        let what = || format!("Couldn’t install in {}", root.display());
        let part = p.versions().join("new.part");
        let _ = std::fs::remove_dir_all(&part);
        copy(from, &part).doing(what)?;
        let dir = p.folder(&m.version);
        let _ = std::fs::remove_dir_all(&dir);
        if broken {
            say(&format!("{} is damaged", s.current));
            let w = work();
            w.clear_service()?;
            if let Some(cut) = &s.pending {
                w.database_back(cut)?;
            }
        }
        std::fs::rename(&part, &dir).doing(what)?;
        if s.current.is_empty() || broken {
            p.make_current(&State {
                current: m.version.clone(),
                ..Default::default()
            })?;
        }
    }
    if !s.current.is_empty() && !broken {
        return work().change(&m.version);
    }
    for (to, link) in links(root) {
        let what = || format!("Couldn’t make {}", link.display());
        std::fs::create_dir_all(link.parent().unwrap_or(&link)).doing(what)?;
        if std::fs::symlink_metadata(&link).is_ok_and(|m| !m.is_symlink()) {
            say(&format!("{} is another program and stays", link.display()));
            continue;
        }
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&to, &link).doing(what)?;
    }
    let text = UNIT.replace(
        "/usr/lib/mellifer/melliferd",
        &format!("\"{}\"", root.join("current/melliferd").display()),
    );
    let u = unit();
    let wrote = std::fs::create_dir_all(u.parent().unwrap_or(&u))
        .and_then(|()| std::fs::write(&u, text))
        .is_ok();
    let name = format!("{ID}d.service");
    if wrote && systemctl(&["daemon-reload"]) && systemctl(&["enable", "--now", &name]) {
        service_there(home, std::time::Duration::from_secs(15));
        say("The service runs, and starts when you sign in");
    } else {
        say("There is no systemd for users here. `mellifer` starts the service when it needs it");
    }
    if !std::env::var_os("PATH")
        .is_some_and(|all| std::env::split_paths(&all).any(|d| d == user().join(".local/bin")))
    {
        say("Add ~/.local/bin to your PATH to use `mellifer` by its name");
    }
    Ok(())
}

/// What the user has to know after it.
pub fn uninstall(root: &Path, home: &Path, data: bool) -> Result<Option<String>> {
    let p = Place::at(root);
    if !root.join("state.json").is_file() {
        return failed(format!("There is no Mellifer in {}", root.display()));
    }
    let _lock = p.lock()?;
    // Nobody gets a new version while this one goes.
    let _getting = p.lock_to_get()?;
    let name = format!("{ID}d.service");
    systemctl(&["disable", "--now", &name]);
    stop_service(home, false, Waits::default().service_stops)?;
    if std::fs::remove_file(unit()).is_ok() {
        systemctl(&["daemon-reload"]);
    }
    for (to, link) in links(root) {
        if std::fs::read_link(&link).is_ok_and(|l| l == to) {
            let _ = std::fs::remove_file(link);
        }
    }
    let what = || format!("Couldn’t delete {}", root.display());
    p.drop_all().doing(what)?;
    for f in ["current", "state.json", "lock", "getting", "up"] {
        let _ = std::fs::remove_file(root.join(f));
    }
    let _ = std::fs::remove_dir(root);
    if data {
        return crate::data::remove(home);
    }
    Ok(None)
}
