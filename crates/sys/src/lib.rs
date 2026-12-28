//! The few things that differ between macOS, Linux and Windows: the local
//! socket type, starting and interrupting processes, the user's home, the
//! host name. Everything else in Mellifer is written once.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

mod autostart;
pub mod listen;
pub mod memory;
pub mod product;
pub mod program;
pub mod spot;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as os;
#[cfg(all(windows, feature = "setup"))]
pub mod setup;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

pub use autostart::start_at_login;

/// Unix-domain sockets. Windows 10 and later have them too, so
/// `~/.mellifer/d.sock` is the same thing everywhere.
#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
pub use uds_windows::{UnixListener, UnixStream};

/// Whether claude and the proof command can be sandboxed on this machine.
/// Native Windows has neither claude's sandbox nor `sandbox-exec`: there they
/// run with the user's own access (codex has its own Windows sandbox).
pub const LOCAL_SANDBOX: bool = !cfg!(windows);

/// This computer runs Windows.
pub const WINDOWS: bool = cfg!(windows);

/// Whether `a.txt` and `A.txt` are one file, as a rule.
pub const ONE_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// The folder of hooks for git to have none, and the setting for it. Nothing
/// can be made in there: git-lfs puts its hooks into the folder it is told,
/// and takes `/dev/null` on Windows for one in the user's project.
#[cfg(not(windows))]
pub const NO_HOOKS: (&str, &str) = ("/dev/null", "core.hooksPath=/dev/null");
#[cfg(windows)]
pub const NO_HOOKS: (&str, &str) = ("NUL", "core.hooksPath=NUL");

/// How many bytes this user can still write where the folder `dir` is.
pub fn free_space(dir: &Path) -> Option<u64> {
    os::free_space(dir)
}

/// Whether the system's `ssh` can share one connection (ControlMaster).
/// Windows OpenSSH can't.
pub const SSH_MUX: bool = !cfg!(windows);

/// What to call this computer in text the user reads.
pub const THIS_MACHINE: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else if cfg!(windows) {
    "this PC"
} else {
    "this computer"
};

/// The user's home: `$HOME` on Unix, `%USERPROFILE%` on Windows.
pub fn user_home() -> Option<PathBuf> {
    std::env::home_dir().filter(|p| !p.as_os_str().is_empty())
}

/// `~/x` (or `~\x` on Windows) → `<home>/x`; anything else unchanged.
pub fn expand_home(p: &str) -> PathBuf {
    let rest = if p == "~" {
        Some("")
    } else {
        p.strip_prefix("~/")
            .or_else(|| cfg!(windows).then(|| p.strip_prefix("~\\")).flatten())
    };
    match (rest, user_home()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(p),
    }
}

/// `p` for showing: under the home it becomes `~/…`.
pub fn tilde(p: &Path) -> String {
    match user_home().and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => p.display().to_string(),
    }
}

/// `std::fs::canonicalize` without Windows' `\\?\` prefix, which git, ssh and
/// most tools don't accept as a working directory.
pub fn canonicalize(p: &Path) -> io::Result<PathBuf> {
    let c = std::fs::canonicalize(p)?;
    #[cfg(windows)]
    if let Some(s) = c.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        let b = s.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && s.len() < 260 {
            return Ok(PathBuf::from(s));
        }
    }
    Ok(c)
}

/// Start `cmd` apart from the user's terminal, so a Ctrl-C there doesn't
/// reach it: its own process group on Unix, its own hidden console on Windows.
/// Processes started this way can be stopped with [`interrupt`].
///
/// Agents start here, so what is only for Mellifer is taken out of their
/// environment: see [`OUR_SECRETS`].
pub fn isolate(cmd: &mut Command) -> &mut Command {
    for name in OUR_SECRETS {
        cmd.env_remove(name);
    }
    os::isolate(cmd)
}

/// Variables that hold a secret the service needs and nothing it starts does.
/// With the Hetzner token an agent could rent servers, or delete them.
pub const OUR_SECRETS: [&str; 1] = ["HCLOUD_TOKEN"];

/// Keep a short helper command (git, ssh) from flashing a console window when
/// the app starts it. Does nothing on Unix.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    os::isolate(cmd);
    cmd
}

/// How long nobody has touched this computer's keyboard or mouse. `None` when
/// that can't be told.
pub fn idle() -> Option<std::time::Duration> {
    os::idle()
}

/// SIGINT to `pid`, never SIGTERM. On Windows the same thing is Ctrl-C on the
/// console [`isolate`] gave it. A process that is already gone is fine.
pub fn interrupt(pid: u32) -> io::Result<()> {
    os::interrupt(pid)
}

/// SIGINT to everything in the group `pid` leads. On Windows Ctrl-C already
/// reaches every process on that console.
pub fn interrupt_group(pid: u32) -> io::Result<()> {
    os::interrupt_group(pid)
}

/// End what [`isolate`] started, with everything it started in turn. For test
/// commands that go on after [`interrupt_group`], never for agents.
pub fn end_group(pid: u32) {
    os::end_group(pid);
}

/// End the process `pid` at once, if it is a `name` and not another program
/// that got its number since. True if there is none any more. Only for our own
/// service when it is stuck: agents are stopped with [`interrupt`].
pub fn end_stuck(pid: u32, name: &str) -> io::Result<bool> {
    match os::program_of(pid) {
        Some(p) if p.file_stem().is_some_and(|n| n == name) => os::end(pid),
        // Gone, or someone else's: nothing of ours is left.
        _ => Ok(true),
    }
}

/// Whether `pid` still runs, and is a `name`: numbers are given out again.
pub fn runs(pid: u32, name: &str) -> bool {
    program_name(pid).is_some_and(|s| s.eq_ignore_ascii_case(name))
}

/// When `pid` was started, as text for comparing only: a number that was given
/// out again, or one from before a restart of the computer, has another. `None`
/// is certain: there is no such process. An error: it can't be told.
pub fn born(pid: u32) -> io::Result<Option<String>> {
    os::born(pid)
}

/// The name of the program that runs as `pid`, for [`runs`].
pub fn program_name(pid: u32) -> Option<String> {
    let p = os::program_of(pid)?;
    Some(p.file_stem()?.to_string_lossy().into_owned())
}

/// Swap two folders in one step, so that there is never a moment without one.
#[cfg(target_os = "macos")]
pub fn swap(a: &Path, b: &Path) -> io::Result<()> {
    os::swap(a, b)
}

/// The user's `ssh`. On Windows that is the system's OpenSSH when it's there,
/// not the one a Git Bash puts first on the PATH: only it can use the Windows
/// ssh-agent.
pub fn ssh_bin() -> PathBuf {
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        let p = Path::new(&root).join(r"System32\OpenSSH\ssh.exe");
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("ssh")
}

/// This computer's name.
pub fn hostname() -> Option<String> {
    os::hostname()
}

/// Notifications and the taskbar, for the app.
#[cfg(all(windows, feature = "desktop"))]
#[path = "desktop_windows.rs"]
pub mod desktop;
/// Not on this system yet.
#[cfg(all(unix, feature = "desktop"))]
#[path = "desktop_unix.rs"]
pub mod desktop;

pub mod net;

#[cfg(windows)]
pub use os::{
    INTERRUPT_ARG, KeepAwake, allow_ctrl_c, app_listens, ask_to_quit, die_with_us, first_instance,
    hide_window, in_front, interrupt_helper_main, is_shown, leave_ctrl_c, no_inherited_stdio,
    quit_asked, set_interrupt_helper, show_window, started_again,
};

/// See the Windows version. Elsewhere the callers' own clean-up covers it.
#[cfg(unix)]
pub fn die_with_us(_pid: u32) -> io::Result<()> {
    Ok(())
}

/// See the Windows version. Unix closes other handles on exec.
#[cfg(unix)]
pub fn no_inherited_stdio() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_paths() {
        let home = user_home().unwrap();
        assert_eq!(expand_home("~/x"), home.join("x"));
        assert_eq!(expand_home("~x"), PathBuf::from("~x"));
        assert_eq!(expand_home("/a/b"), PathBuf::from("/a/b"));
        assert!(tilde(&home.join("x")).starts_with('~'));
        assert_eq!(tilde(Path::new("/nowhere/x")), "/nowhere/x");
    }

    #[test]
    fn canonical_paths_are_plain() {
        let c = canonicalize(&std::env::temp_dir()).unwrap();
        assert!(c.is_absolute());
        assert!(!c.to_string_lossy().starts_with(r"\\?\"), "{c:?}");
    }

    #[test]
    fn only_the_named_program_is_ended() {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        };
        let name = if cfg!(windows) { "ping" } else { "sleep" };
        let mut child = quiet(&mut c)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(end_stuck(child.id(), "melliferd").unwrap());
        assert!(child.try_wait().unwrap().is_none(), "it isn't ours");
        // Windows keeps the case the program was started with.
        let found = os::program_of(child.id()).unwrap();
        let stem = found.file_stem().unwrap().to_string_lossy().into_owned();
        assert_eq!(stem.to_lowercase(), name);
        end_stuck(child.id(), &stem).unwrap();
        assert!(!child.wait().unwrap().success());
    }

    #[test]
    fn what_we_start_does_not_get_our_secrets() {
        let mut c = Command::new("agent");
        c.env("HCLOUD_TOKEN", "x").env("OTHER", "y");
        isolate(&mut c);
        let all: Vec<_> = c.get_envs().collect();
        // Named without a value: also not taken over from the service.
        assert!(all.contains(&("HCLOUD_TOKEN".as_ref(), None)));
        assert!(all.contains(&("OTHER".as_ref(), Some("y".as_ref()))));
    }

    #[test]
    fn has_a_name() {
        assert!(!hostname().unwrap().is_empty());
    }
}
