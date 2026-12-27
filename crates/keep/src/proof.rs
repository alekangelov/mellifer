//! The proof command's sandbox on Linux: bubblewrap, with the same limits as
//! the macOS profile in the daemon's `merge`. No sandbox, no proof: it is never
//! run without one there, on a box neither.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// What of the environment the command may see. Everything else (tokens, keys,
/// agent settings) is left out. Not TMPDIR: the sandbox has a /tmp of its own.
const ENV: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TERM",
];

/// Under HOME: hidden from the proof command, whose output is published.
const HIDDEN: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".config",
    ".mellifer",
    ".claude",
    ".codex",
    ".password-store",
    ".local/share/keyrings",
    ".gitconfig",
    ".claude.json",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".cargo/credentials",
    ".cargo/credentials.toml",
];

/// What the sandbox is built around.
pub struct Places<'a> {
    pub wt: &'a Path,
    pub home: &'a Path,
    /// The repository's shared git dir: readable, so git works in `wt`.
    pub common: Option<&'a Path>,
    /// More paths to hide.
    pub deny: &'a [PathBuf],
    /// An empty file to put over hidden files. (/dev/null can't be opened
    /// through a bind mount, and git gives up on a config it can't open.)
    pub empty: &'a Path,
}

fn bwrap() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain([PathBuf::from("/usr/bin")])
        .map(|d| d.join("bwrap"))
        .find(|p| p.is_file())
}

/// bwrap's arguments up to the command. Later mounts cover earlier ones, so
/// the order matters.
fn bwrap_args(p: &Places) -> Vec<OsString> {
    let canon = |q: &Path| std::fs::canonicalize(q).unwrap_or_else(|_| q.to_path_buf());
    let mut a: Vec<OsString> = Vec::new();
    let mut add = |parts: &[&std::ffi::OsStr]| a.extend(parts.iter().map(|s| s.to_os_string()));
    // Own processes, network (loopback only) and IPC: other programs' /proc
    // entries and abstract sockets would be ways out.
    for flag in [
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup-try",
    ] {
        add(&[flag.as_ref()]);
    }
    add(&["--cap-drop".as_ref(), "ALL".as_ref()]);
    add(&["--ro-bind".as_ref(), "/".as_ref(), "/".as_ref()]);
    add(&["--dev".as_ref(), "/dev".as_ref()]);
    // Not the terminal the service was started from: writing there can type
    // commands into it. (`--new-session` does this too, but then stopping our
    // process group no longer stops the sandbox.)
    add(&["--ro-bind".as_ref(), p.empty.as_ref(), "/dev/tty".as_ref()]);
    add(&["--proc".as_ref(), "/proc".as_ref()]);

    // Read-only isn't enough for sockets: one can still connect to them, and
    // D-Bus, docker or WSL's bridge to Windows would run anything outside.
    let mut empty_dirs: BTreeSet<PathBuf> = ["/tmp", "/var/tmp", "/run", "/mnt/wsl", "/mnt/wslg"]
        .iter()
        .map(|d| canon(Path::new(d)))
        .filter(|d| d.is_dir())
        .collect();
    // In WSL the Windows side's homes have the same secrets.
    if Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists() || Path::new("/run/WSL").exists() {
        for drive in std::fs::read_dir("/mnt").into_iter().flatten().flatten() {
            let users = drive.path().join("Users");
            if users.is_dir() {
                empty_dirs.insert(users);
            }
        }
    }
    let mut empty_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut hide = |q: PathBuf| {
        // A dotfile is often a link: the file it leads to is what counts.
        let q = canon(&q);
        if q.is_dir() {
            empty_dirs.insert(q);
        } else if q.exists() {
            empty_files.insert(q);
        }
    };
    for h in HIDDEN {
        hide(p.home.join(h));
    }
    for d in p.deny {
        hide(d.clone());
    }
    // Parents come first, so nothing is mounted under a folder that is
    // emptied afterwards.
    for d in &empty_dirs {
        add(&["--tmpfs".as_ref(), d.as_ref()]);
    }
    // NixOS keeps every program behind this link.
    let nix = "/run/current-system".as_ref();
    add(&["--ro-bind-try".as_ref(), nix, nix]);
    let common = p.common.map(canon);
    if let Some(c) = &common {
        add(&["--ro-bind".as_ref(), c.as_ref(), c.as_ref()]);
    }
    let wt = canon(p.wt);
    add(&["--bind".as_ref(), wt.as_ref(), wt.as_ref()]);
    let dot_git = wt.join(".git");
    if dot_git.exists() {
        add(&["--ro-bind".as_ref(), dot_git.as_ref(), dot_git.as_ref()]);
    }
    for f in &empty_files {
        // Under an emptied folder it is gone already, unless it was brought
        // back above; putting an empty file there does no harm.
        add(&["--ro-bind".as_ref(), p.empty.as_ref(), f.as_ref()]);
    }
    add(&["--chdir".as_ref(), wt.as_ref(), "--".as_ref()]);
    a
}

/// `cmd` in a sandbox around `p`. An error says why this computer can't make
/// one; then it is not to be run at all.
pub fn command(p: &Places, cmd: &str) -> Result<std::process::Command, String> {
    let bwrap = bwrap().ok_or(
        "bubblewrap is not installed. Install the `bubblewrap` package to have it run here",
    )?;
    std::fs::write(p.empty, "").map_err(|e| e.to_string())?;
    let args = bwrap_args(p);
    let build = |cmd: &str| {
        let mut c = std::process::Command::new(&bwrap);
        c.args(&args).args(["/bin/sh", "-c", cmd]).env_clear();
        for k in ENV {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        c.env("CI", "1");
        c
    };
    // Some systems don't let bubblewrap make a sandbox (AppArmor, containers).
    let probe = build("true").output().map_err(|e| e.to_string())?;
    if !probe.status.success() {
        let why = String::from_utf8_lossy(&probe.stderr);
        return Err(format!(
            "bubblewrap can't make a sandbox here ({})",
            why.trim().lines().last().unwrap_or("no reason given")
        ));
    }
    Ok(build(cmd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Output};

    struct Box {
        dir: tempfile::TempDir,
        bwrap: PathBuf,
    }

    impl Box {
        /// `None`, said out loud, where bubblewrap is missing or can't run.
        fn new() -> Option<Box> {
            let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
            for d in ["wt", "home/.ssh", "outside"] {
                std::fs::create_dir_all(dir.path().join(d)).unwrap();
            }
            std::fs::write(dir.path().join("empty"), "").unwrap();
            std::fs::write(dir.path().join("wt/.git"), "gitdir: /somewhere\n").unwrap();
            let Some(bwrap) = bwrap() else {
                eprintln!("skipped: no bubblewrap here");
                return None;
            };
            let b = Box { dir, bwrap };
            let o = b.sh("true");
            if !o.status.success() {
                eprintln!("skipped: {}", String::from_utf8_lossy(&o.stderr));
                return None;
            }
            Some(b)
        }

        fn at(&self, p: &str) -> PathBuf {
            self.dir.path().join(p)
        }

        fn sh(&self, cmd: &str) -> Output {
            let places = Places {
                wt: &self.at("wt"),
                home: &self.at("home"),
                common: None,
                deny: &[self.at("state")],
                empty: &self.at("empty"),
            };
            Command::new(&self.bwrap)
                .args(bwrap_args(&places))
                .args(["/bin/sh", "-c", cmd])
                .output()
                .unwrap()
        }

        fn says(&self, cmd: &str) -> (bool, String) {
            let o = self.sh(cmd);
            let out = [o.stdout, o.stderr].concat();
            (
                o.status.success(),
                String::from_utf8_lossy(&out).into_owned(),
            )
        }
    }

    #[test]
    fn writes_stay_in_the_worktree() {
        let Some(b) = Box::new() else { return };
        let (ok, out) = b.says("echo hi > in.txt && echo t > /tmp/t && cat in.txt /tmp/t");
        assert!(ok, "{out}");
        assert!(b.at("wt/in.txt").exists());
        let target = b.at("outside/escape");
        let (ok, out) = b.says(&format!("echo x > '{}'", target.display()));
        assert!(!ok && !target.exists(), "{out}");
        for cmd in ["echo 'gitdir: /evil' > .git", "rm -f .git", "mv .git x"] {
            assert!(!b.says(cmd).0, "{cmd} was allowed");
        }
        assert_eq!(
            std::fs::read_to_string(b.at("wt/.git")).unwrap(),
            "gitdir: /somewhere\n"
        );
    }

    #[test]
    fn secrets_are_hidden() {
        let Some(b) = Box::new() else { return };
        std::fs::write(b.at("home/.ssh/id"), "SECRET").unwrap();
        std::fs::write(b.at("outside/npmrc"), "SECRET").unwrap();
        std::os::unix::fs::symlink(b.at("outside/npmrc"), b.at("home/.npmrc")).unwrap();
        std::fs::create_dir(b.at("state")).unwrap();
        std::fs::write(b.at("state/db"), "SECRET").unwrap();
        std::fs::write(b.at("home/notes"), "fine").unwrap();
        let d = b.dir.path().display();
        let (_, out) = b.says(&format!(
            "cat {d}/home/notes {d}/home/.ssh/id {d}/home/.npmrc {d}/outside/npmrc {d}/state/db"
        ));
        assert!(out.contains("fine"), "{out}");
        assert!(!out.contains("SECRET"), "{out}");
    }

    #[test]
    fn no_network_other_processes_or_sockets() {
        let Some(b) = Box::new() else { return };
        // Only loopback, and it works.
        let (ok, out) = b.says("tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' \\n'");
        assert!(ok && out == "lo", "{out}");
        // This test's own process is not to be seen.
        let (_, out) = b.says("ls /proc | grep -c '^[0-9]'");
        assert!(out.trim().parse::<u32>().unwrap() < 10, "{out}");
        let (_, out) = b.says("ls -A /run | grep -v current-system");
        assert_eq!(out, "");
        assert!(!b.says("echo x > /dev/tty").0);
    }
}
