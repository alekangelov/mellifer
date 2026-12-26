//! The shells a terminal on Windows can run, for Settings › Terminal.
//! Elsewhere it is the user's login shell.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use portable_pty::CommandBuilder;

/// A shell: as saved in the settings, as shown.
pub type Shell = (String, String);

fn dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from)
}

fn system(rest: &str) -> Option<PathBuf> {
    // Always a full path: a bare name could be looked up in the worktree,
    // which an agent writes.
    let p = dir("SystemRoot")?.join(rest);
    p.is_file().then_some(p)
}

fn git_bash() -> Option<PathBuf> {
    let user = dir("LOCALAPPDATA").map(|d| d.join("Programs"));
    [dir("ProgramFiles"), dir("ProgramW6432"), user]
        .into_iter()
        .flatten()
        .map(|d| d.join(r"Git\bin\bash.exe"))
        .find(|p| p.is_file())
}

fn wsl() -> Option<PathBuf> {
    system(r"System32\wsl.exe")
}

/// Every shell found on this PC. The first, with no name, is the one Mellifer
/// picks itself. Linux systems turn up a moment later: asking takes a while.
pub fn all() -> Vec<Shell> {
    let mut out = vec![(String::new(), "PowerShell, the newest here".to_string())];
    let mut add = |key: &str, label: &str, there: bool| {
        if there {
            out.push((key.into(), label.into()));
        }
    };
    add(
        "powershell",
        "Windows PowerShell",
        system(r"System32\WindowsPowerShell\v1.0\powershell.exe").is_some(),
    );
    add(
        "cmd",
        "Command Prompt",
        system(r"System32\cmd.exe").is_some(),
    );
    add("git-bash", "Git Bash", git_bash().is_some());
    out.extend(
        linuxes()
            .iter()
            .map(|n| (format!("wsl:{n}"), format!("{n} (WSL)"))),
    );
    out
}

static LINUXES: OnceLock<Vec<String>> = OnceLock::new();

fn linuxes() -> &'static [String] {
    LINUXES.get().map_or(&[], Vec::as_slice)
}

/// Ask WSL for its systems, once, before the settings are looked at.
pub fn look() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !cfg!(windows) {
        return;
    }
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            let found = wsl().and_then(|p| {
                let mut c = std::process::Command::new(p);
                c.args(["--list", "--quiet"]);
                let out = mellifer_sys::quiet(&mut c).output().ok()?;
                out.status.success().then(|| names(&out.stdout))
            });
            let _ = LINUXES.set(found.unwrap_or_default());
        });
    });
}

/// `wsl --list --quiet` prints UTF-16, one name a line.
fn names(out: &[u8]) -> Vec<String> {
    let wide: Vec<u16> = out
        .as_chunks()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    String::from_utf16_lossy(&wide)
        .lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
        // Docker's own has no shell to use.
        .filter(|l| linux_name(l) && !l.starts_with("docker-desktop"))
        .map(str::to_string)
        .collect()
}

fn linux_name(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_alphanumeric())
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_. ".contains(c))
}

/// The command for the shell saved as `name`, in `cwd` with `env`. `None` for
/// Mellifer's own choice.
pub fn command(
    name: &str,
    cwd: &Path,
    env: &[(String, String)],
) -> anyhow::Result<Option<CommandBuilder>> {
    if name.is_empty() || !cfg!(windows) {
        return Ok(None);
    }
    let gone = || {
        anyhow::anyhow!("The shell picked in Settings › Terminal isn't installed. Pick another.")
    };
    let mut cmd;
    if let Some(linux) = name.strip_prefix("wsl:").filter(|n| linux_name(n)) {
        cmd = CommandBuilder::new(wsl().ok_or_else(gone)?);
        cmd.args(["--distribution", linux, "--cd"]);
        cmd.arg(cwd);
        // Windows variables reach Linux only if they are listed here.
        if !env.is_empty() {
            cmd.env("WSLENV", passed_on(env, std::env::var("WSLENV").ok()));
        }
    } else {
        let (bin, args): (_, &[&str]) = match name {
            "powershell" => (
                system(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
                &["-NoLogo"],
            ),
            "cmd" => (system(r"System32\cmd.exe"), &[]),
            "git-bash" => (git_bash(), &["--login", "-i"]),
            _ => (None, &[]),
        };
        cmd = CommandBuilder::new(bin.ok_or_else(gone)?);
        cmd.args(args);
        // Git Bash goes to the home folder otherwise.
        cmd.env("CHERE_INVOKING", "1");
    }
    cmd.cwd(cwd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    Ok(Some(cmd))
}

fn passed_on(env: &[(String, String)], own: Option<String>) -> String {
    own.into_iter()
        .filter(|o| !o.is_empty())
        .chain(env.iter().map(|(k, _)| k.clone()))
        .collect::<Vec<_>>()
        .join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_linux_systems() {
        let out: Vec<u8> = "Ubuntu-24.04\r\ndocker-desktop\r\n\r\n--exec x\r\nDebian\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(names(&out), ["Ubuntu-24.04", "Debian"]);
        assert!(names(b"").is_empty());
    }

    #[test]
    fn git_settings_reach_linux() {
        let env = [("A".to_string(), "1".to_string()), ("B".into(), "2".into())];
        assert_eq!(passed_on(&env, None), "A:B");
        assert_eq!(passed_on(&env, Some("X/p".into())), "X/p:A:B");
    }

    #[test]
    fn unknown_shells_are_an_error_not_a_guess() {
        let cwd = std::env::temp_dir();
        assert!(command("", &cwd, &[]).unwrap().is_none());
        if cfg!(windows) {
            assert!(command("fish", &cwd, &[]).is_err());
            assert!(command("wsl:--exec evil", &cwd, &[]).is_err());
            assert!(command("cmd", &cwd, &[]).unwrap().is_some());
        }
    }
}
