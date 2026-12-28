//! Which program to start for `claude` or `codex`.
//!
//! On Windows npm installs a `.cmd`, a script for `cmd.exe`. Arguments given to
//! one are read as commands there: `&`, `%PATH%` and `^` mean something, and a
//! line break can't be passed at all. So a `.cmd` is never run. If it is the
//! starter npm writes, the program it names is started instead, with the same
//! arguments. Any other script is refused.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

/// What to start, and what goes before the arguments (a script for Node).
#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub bin: PathBuf,
    pub first: Vec<OsString>,
}

/// Why an installed program can't be used. Its text is for the user.
#[derive(Debug, Clone, PartialEq)]
pub enum Unusable {
    /// A script that npm didn't write.
    Script(PathBuf),
    /// npm's starter leads to something that isn't there.
    Gone(PathBuf),
    /// It needs Node.js, which isn't on the `PATH`.
    NoNode(PathBuf),
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Script(p) | Self::Gone(p) | Self::NoNode(p)) = self;
        let name = p.file_stem().unwrap_or_default().to_string_lossy();
        let at = p.display();
        match self {
            Self::Script(_) => write!(
                f,
                "Mellifer can't use {at}. It is a script, and a message could be read as a \
                 command there. Install {name} with its own installer or with npm."
            ),
            Self::Gone(_) => write!(
                f,
                "The installation of {name} is broken: what {at} starts isn't there. Install \
                 {name} again."
            ),
            Self::NoNode(_) => write!(
                f,
                "{at} needs Node.js, which wasn't found. Install Node.js, or install {name} with \
                 its own installer."
            ),
        }
    }
}

impl std::error::Error for Unusable {}

/// The `PATH`, and after it where the agents' own installers put them: an
/// agent installed a minute ago isn't on the `PATH` of what already runs.
fn search() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let under = |var: &str, rest: &str| Some(PathBuf::from(std::env::var_os(var)?).join(rest));
    let home = crate::user_home().map(|h| h.join(".local/bin"));
    let more = match cfg!(windows) {
        true => vec![
            home,
            under("LOCALAPPDATA", "Programs/OpenAI/Codex/bin"),
            under("APPDATA", "npm"),
        ],
        false => vec![home],
    };
    for d in more.into_iter().flatten() {
        if d.is_absolute() && !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

/// What to start for `bin`: a name on the `PATH`, or a path. One that isn't
/// found comes back as it is, and starting it says so.
pub fn program(bin: &Path) -> Result<Program, Unusable> {
    let as_is = |bin: PathBuf| Program {
        bin,
        first: Vec::new(),
    };
    if !cfg!(windows) {
        // A bare name that is on the PATH is found there by the system too.
        return Ok(as_is(match installed(bin) {
            Some(Ok(at)) => at,
            _ => bin.into(),
        }));
    }
    let dirs = search();
    let Some(found) = find(bin, &dirs) else {
        return Ok(as_is(bin.into()));
    };
    if !is_script(&found) {
        return Ok(as_is(found));
    }
    behind(&found, &dirs)
}

/// Where `bin` (a name, or a full path) is, without starting it. `None`: it
/// isn't there. `Err`: it is, and can't be used.
pub fn installed(bin: &Path) -> Option<Result<PathBuf, Unusable>> {
    let dirs = search();
    if cfg!(windows) {
        let at = find(bin, &dirs)?;
        return Some(match is_script(&at) {
            true => behind(&at, &dirs).map(|_| at),
            false => Ok(at),
        });
    }
    let bare = bin.components().count() == 1 && !bin.is_absolute();
    let all = match bare {
        true => dirs.iter().filter(|d| d.is_absolute()).cloned().collect(),
        false => vec![PathBuf::new()],
    };
    let mut all = all.into_iter().map(|d| d.join(bin));
    all.find(|p| p.is_absolute() && runs(p)).map(Ok)
}

#[cfg(unix)]
fn runs(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runs(p: &Path) -> bool {
    p.is_file()
}

fn is_script(p: &Path) -> bool {
    let e = p.extension().unwrap_or_default();
    e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")
}

/// Windows itself only finds an `.exe`. Never looks in the current folder: an
/// agent can write there.
fn find(bin: &Path, dirs: &[PathBuf]) -> Option<PathBuf> {
    // Not `is_file`: the Store's programs are links that can't be followed.
    let there = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir());
    let bare = bin.components().count() == 1 && !bin.is_absolute();
    let dirs: Vec<PathBuf> = match bare {
        true => dirs.iter().filter(|d| d.is_absolute()).cloned().collect(),
        false => vec![PathBuf::new()],
    };
    let known = is_script(bin)
        || bin
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    let ends: &[&str] = if known {
        &[""]
    } else {
        &[".exe", ".cmd", ".bat"]
    };
    for end in ends {
        for d in &dirs {
            let mut p = d.join(bin).into_os_string();
            p.push(end);
            let p = PathBuf::from(p);
            if there(&p) {
                return std::path::absolute(&p).ok();
            }
        }
    }
    None
}

/// The program that npm's starter `shim` starts.
fn behind(shim: &Path, dirs: &[PathBuf]) -> Result<Program, Unusable> {
    let no = || Unusable::Script(shim.into());
    let size = std::fs::metadata(shim).map_err(|_| no())?.len();
    if size > 8192 {
        return Err(no());
    }
    let text = std::fs::read_to_string(shim).map_err(|_| no())?;
    let s = read(&text).ok_or_else(no)?;
    let home = shim.parent().ok_or_else(no)?;
    let target = home.join(s.target);
    if !target.is_file() {
        return Err(Unusable::Gone(shim.into()));
    }
    if !s.node {
        return Ok(Program {
            bin: target,
            first: Vec::new(),
        });
    }
    let node = Some(home.join("node.exe"))
        .filter(|n| n.is_file())
        .or_else(|| find(Path::new("node.exe"), dirs))
        .ok_or_else(|| Unusable::NoNode(shim.into()))?;
    let mut first: Vec<OsString> = s.options.iter().map(OsString::from).collect();
    first.push(target.into());
    Ok(Program { bin: node, first })
}

#[derive(Debug, PartialEq)]
struct Shim<'a> {
    node: bool,
    /// For Node, before the script.
    options: Vec<&'a str>,
    /// From the starter's folder.
    target: &'a str,
}

/// npm's starter (its package `cmd-shim`). Every line has to be one it writes:
/// a script that does anything else is somebody's own.
fn read(text: &str) -> Option<Shim<'_>> {
    const FRAME: [&str; 15] = [
        "@echo off",
        "goto start",
        ":find_dp0",
        "set dp0=%~dp0",
        "exit /b",
        ":start",
        "setlocal",
        "call :find_dp0",
        "if exist \"%dp0%\\node.exe\" (",
        "set \"_prog=%dp0%\\node.exe\"",
        ") else (",
        "set \"_prog=node\"",
        "set pathext=%pathext:;.js;=;%",
        ")",
        "",
    ];
    const LEAVE: &str = "endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & ";
    let mut found = None;
    for line in text.lines().map(str::trim) {
        if FRAME.contains(&line.to_ascii_lowercase().as_str()) {
            continue;
        }
        let run = line.strip_prefix(LEAVE).unwrap_or(line);
        let run = run.strip_suffix("%*")?.trim();
        let (node, rest) = match run.strip_prefix("\"%_prog%\"") {
            Some(r) => (true, r),
            None => (false, run),
        };
        let (options, target) = rest.split_once("\"%dp0%\\")?;
        let target = target.strip_suffix('"')?;
        let options: Vec<&str> = options.split_whitespace().collect();
        let plain = |o: &&str| {
            o.starts_with('-')
                && o.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_=.".contains(&b))
        };
        let exe = target.to_ascii_lowercase().ends_with(".exe");
        if target.is_empty()
            || target.contains(['"', '%', '&', '^', '|', '<', '>', ':'])
            || !options.iter().all(plain)
            || (!node && (!exe || !options.is_empty()))
            // A second line that starts something.
            || found.is_some()
        {
            return None;
        }
        found = Some(Shim {
            node,
            options,
            target,
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n\
                        :start\r\nSETLOCAL\r\nCALL :find_dp0\r\n";
    const NODE: &str = "\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n\
                        ) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\n\
                        endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"";
    const JS: &str = "node_modules\\@anthropic-ai\\claude-code\\cli.js";
    const EXE: &str = "node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe";

    fn js(options: &str) -> String {
        format!("{HEAD}{NODE} {options} \"%dp0%\\{JS}\" %*\r\n")
    }

    fn exe() -> String {
        format!("{HEAD}\"%dp0%\\{EXE}\"   %*\r\n")
    }

    /// As npm 10.9 wrote them for packages with these names.
    #[test]
    fn what_npm_writes_is_read() {
        let s = |node, options: &[&'static str], target| {
            let options = options.to_vec();
            Some(Shim {
                node,
                options,
                target,
            })
        };
        assert_eq!(read(&js("")), s(true, &[], JS));
        let o = "--no-warnings --max-old-space-size=8192";
        let both = ["--no-warnings", "--max-old-space-size=8192"];
        assert_eq!(read(&js(o)), s(true, &both, JS));
        assert_eq!(read(&exe()), s(false, &[], EXE));
    }

    #[test]
    fn any_other_script_is_not() {
        let more = |t: &str| format!("{}{t}\r\n", js(""));
        for t in [
            String::new(),
            HEAD.into(),
            "@echo off\r\nclaude.exe %*".into(),
            more("echo done"),
            more("set KEY=1"),
            // Two things to start.
            format!("{}{}", exe(), exe()),
            js("--x & calc"),
            js("calc"),
            exe().replace("claude.exe", "claude.cmd"),
            exe().replace("node_modules", "%TEMP%"),
            exe().replace(" %*", " --more %*"),
            exe().replace(" %*", ""),
        ] {
            assert_eq!(read(&t), None, "{t}");
        }
    }

    #[test]
    fn found_as_a_terminal_would_but_never_in_the_current_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        for d in [&a, &b] {
            std::fs::create_dir(d).unwrap();
        }
        let dirs = [PathBuf::from("."), PathBuf::new(), a.clone(), b.clone()];
        assert_eq!(find(Path::new("Cargo.toml.exe"), &dirs), None);
        std::fs::write(a.join("claude"), "#!/bin/sh").unwrap();
        assert_eq!(find(Path::new("claude"), &dirs), None);
        std::fs::write(a.join("claude.cmd"), "").unwrap();
        assert_eq!(find(Path::new("claude"), &dirs), Some(a.join("claude.cmd")));
        // npm puts a script for other shells beside it, without an ending.
        assert_eq!(find(&a.join("claude"), &[]), Some(a.join("claude.cmd")));
        // As before, a real program wins.
        std::fs::write(b.join("claude.exe"), "").unwrap();
        assert_eq!(find(Path::new("claude"), &dirs), Some(b.join("claude.exe")));
        // What isn't a program isn't "claude.md" with an ending cut off.
        assert_eq!(find(Path::new("codex"), &dirs), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_program_behind_a_starter() {
        let tmp = tempfile::tempdir().unwrap();
        let put = |p: &str, t: &str| {
            let p = tmp.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, t).unwrap();
            p
        };
        let shim = put("claude.cmd", &js("--no-warnings"));
        assert_eq!(program(&shim), Err(Unusable::Gone(shim.clone())));
        let cli = put(JS, "");
        assert_eq!(behind(&shim, &[]), Err(Unusable::NoNode(shim.clone())));
        let node = put("node.exe", "");
        let p = program(&shim).unwrap();
        assert_eq!(p.bin, node);
        assert_eq!(p.first, ["--no-warnings".into(), cli.into_os_string()]);
        put("claude.cmd", &exe());
        let bin = put(EXE, "");
        assert_eq!(program(&shim), Ok(Program { bin, first: vec![] }));
        put("claude.cmd", "@echo off\r\nmy-claude.exe %*\r\n");
        let no = program(&shim).unwrap_err();
        assert_eq!(no, Unusable::Script(shim));
        assert!(no.to_string().contains("Install claude with its own"));
    }
}
