//! What a box is asked, and what its answers mean: which tools it has, whether
//! they are signed in, how busy it is, and what is left to set up.
//!
//! Whether claude and codex are signed in is asked of the tools themselves
//! (`claude auth status`, `codex login status`), and only the exit code is
//! kept. No sign-in is ever read.

use serde::{Deserialize, Serialize};

use crate::connect::Step;
use crate::remote::{BoxCheck, REMOTE_PATH, printable};

/// The official installers, typed into a terminal on the box for the user to
/// run. The same ones a rented box gets (`box-hetzner`'s `cloud_init`).
pub const CLAUDE_INSTALL: &str = "curl -fsSL https://claude.ai/install.sh | bash";
pub const CODEX_INSTALL: &str = "curl -fsSL https://chatgpt.com/codex/install.sh | sh";

/// The first line of every probe: the box runs our commands.
pub const HELLO: &str = "hello";
/// Comes when the box has read the line sent after [`HELLO`]: one round trip.
pub const PONG: &str = "pong";
/// The last line: nothing is missing from the answer.
pub const END: &str = "end";

/// What a box is like right now.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoxFacts {
    /// When it was asked.
    pub at: i64,
    /// `Ubuntu 24.04.1 LTS`, `macOS 26.1`.
    pub system: Option<String>,
    /// `x86_64`, `aarch64`.
    pub arch: Option<String>,
    pub cores: Option<u32>,
    /// Over the last minute.
    pub load: Option<f32>,
    pub memory_kb: Option<u64>,
    pub memory_free_kb: Option<u64>,
    /// Where the home folder is.
    pub disk_kb: Option<u64>,
    pub disk_free_kb: Option<u64>,
    /// logind ends everything the user started when the last connection goes.
    pub loses_sessions: bool,
}

/// `<key>\t<value>` lines about the machine. Works in any POSIX sh, on Linux
/// and macOS; what a system doesn't have comes out empty.
const FACTS: &str = r#"p() { printf '%s\t%s\n' "$1" "$2"; }
p os "$(uname -s 2>/dev/null)"
p arch "$(uname -m 2>/dev/null)"
if [ -r /etc/os-release ]; then p system "$(. /etc/os-release; printf %s "$PRETTY_NAME")"
elif command -v sw_vers >/dev/null 2>&1; then p system "macOS $(sw_vers -productVersion)"; fi
p cores "$(getconf _NPROCESSORS_ONLN 2>/dev/null)"
if [ -r /proc/loadavg ]; then p load "$(cut -d' ' -f1 /proc/loadavg)"
else p load "$(PATH="$PATH:/usr/sbin:/sbin"; sysctl -n vm.loadavg 2>/dev/null | awk '{ print $2 }')"; fi
if [ -r /proc/meminfo ]; then p memory "$(awk '/^MemTotal:/ { t = $2 } /^MemAvailable:/ { a = $2 } END { print t, a }' /proc/meminfo)"
else p memory "$(PATH="$PATH:/usr/sbin:/sbin"; sysctl -n hw.memsize 2>/dev/null | awk '{ printf "%d", $1 / 1024 }')"; fi
p disk "$(df -Pk "$HOME" 2>/dev/null | awk 'NR == 2 { print $2, $4 }')"
p logind "$(loginctl show-session -p KillUserProcesses 2>/dev/null)"
[ -e "/var/lib/systemd/linger/$(id -un)" ] && p linger yes"#;

/// `claude auth` and `codex login status` are asked for by name first: an old
/// claude would take the words for a prompt.
const TOOLS: &str = r#"t() { if command -v timeout >/dev/null 2>&1; then timeout "$@"; else shift; "$@"; fi; }
v() { t 10 "$1" --version 2>&1 </dev/null | head -n 1; }
q() { "$@" >/dev/null 2>&1 </dev/null && echo yes || echo no; }
for c in claude codex git; do
w=$(command -v "$c" 2>/dev/null)
if [ -n "$w" ]; then
p "$c-path" "$w"
case "$c" in
claude) t 5 claude auth status --help 2>/dev/null </dev/null | grep -q 'auth status' && p claude-in "$(q t 5 claude auth status)";;
codex) t 5 codex login status --help 2>/dev/null </dev/null | grep -q 'login status' && p codex-in "$(q t 5 codex login status)";;
esac
p "$c" "$(v "$c")"
else p "$c" ""; fi
done
for c in bwrap socat; do p "$c" "$(command -v "$c" 2>/dev/null)"; done
for c in apt-get dnf pacman zypper apk brew; do
command -v "$c" >/dev/null 2>&1 && { p installer "$c"; break; }
done"#;

/// Says hello, then answers one line, so the round trip can be timed.
fn greeting() -> String {
    format!("echo {HELLO}; read -r x; echo {PONG}; {REMOTE_PATH}\n")
}

/// Everything about a box, for a connection check.
pub fn check_script() -> String {
    format!("{}{FACTS}\n{TOOLS}\necho {END}", greeting())
}

/// Only what changes from minute to minute, for a box that is being watched.
pub fn facts_script() -> String {
    format!("{}{FACTS}\necho {END}", greeting())
}

/// The step an answer of [`check_script`] shows to be behind us.
pub fn answered(line: &str) -> Option<Step> {
    match line.split_once('\t').map_or(line.trim(), |(k, _)| k) {
        HELLO => Some(Step::Shell),
        "claude" => Some(Step::Claude),
        "codex" => Some(Step::Codex),
        "git" => Some(Step::Git),
        _ => None,
    }
}

/// The answers with a value, by key.
fn answers(out: &str) -> impl Iterator<Item = (&str, String)> {
    out.lines().filter_map(|l| {
        let (k, v) = l.split_once('\t')?;
        let v = printable(v.trim(), 200);
        (!v.is_empty()).then_some((k.trim(), v))
    })
}

impl BoxFacts {
    pub fn parse(out: &str) -> BoxFacts {
        let mut f = BoxFacts::default();
        let (mut ends, mut lingers) = (false, false);
        let two = |v: &str| {
            let mut n = v.split_whitespace().map(|n| n.parse().ok());
            (n.next().flatten(), n.next().flatten())
        };
        for (k, v) in answers(out) {
            match k {
                "system" => f.system = Some(v),
                "arch" => f.arch = Some(v),
                "cores" => f.cores = v.parse().ok().filter(|n| *n > 0),
                "load" => f.load = v.parse().ok().filter(|l: &f32| l.is_finite()),
                "memory" => (f.memory_kb, f.memory_free_kb) = two(&v),
                "disk" => (f.disk_kb, f.disk_free_kb) = two(&v),
                "logind" => ends = v == "KillUserProcesses=yes",
                "linger" => lingers = true,
                _ => {}
            }
        }
        f.loses_sessions = ends && !lingers;
        f
    }
}

/// Something the user can still do on a box, once ssh works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Todo {
    /// The step of the check it belongs to.
    pub step: Step,
    pub title: String,
    pub text: String,
    pub button: &'static str,
    /// Typed into a terminal on the box.
    pub command: Option<String>,
    /// Only opens a tool, so it is run as well. Everything else waits for the
    /// user to press Enter.
    pub run: bool,
    /// The box works without it.
    pub optional: bool,
}

/// `sudo apt-get install git` with the box's own package manager.
fn install(installer: Option<&str>, what: &str) -> Option<String> {
    Some(match installer? {
        "pacman" => format!("sudo pacman -S {what}"),
        "apk" => format!("sudo apk add {what}"),
        "brew" => format!("brew install {what}"),
        i => format!("sudo {i} install {what}"),
    })
}

impl BoxCheck {
    /// Parse the output of [`check_script`].
    pub fn from_probe(out: &str) -> BoxCheck {
        let mut c = BoxCheck {
            reachable: true,
            facts: Some(BoxFacts::parse(out)),
            ..Default::default()
        };
        let (mut linux, mut bwrap, mut socat) = (false, false, false);
        for (k, v) in answers(out) {
            match k {
                "git" => c.git = Some(v),
                "claude" => c.claude = Some(v),
                "codex" => c.codex = Some(v),
                "claude-path" => c.claude_path = Some(v),
                "codex-path" => c.codex_path = Some(v),
                "claude-in" => c.claude_signed_in = Some(v == "yes"),
                "codex-in" => c.codex_signed_in = Some(v == "yes"),
                "installer" => c.installer = Some(v),
                "os" => linux = v == "Linux",
                "bwrap" => bwrap = true,
                "socat" => socat = true,
                _ => {}
            }
        }
        let mut errors = Vec::new();
        let agent = c.claude.is_some() || c.codex.is_some();
        let missing: Vec<&str> = [("git", c.git.is_some()), ("claude", agent)]
            .into_iter()
            .filter_map(|(n, there)| (!there).then_some(n))
            .collect();
        if !missing.is_empty() {
            errors.push(format!("{} not found on the box", missing.join(" and ")));
        }
        c.claude_found = c.claude.clone();
        if linux {
            for (name, there) in [("bubblewrap", bwrap), ("socat", socat)] {
                if !there {
                    c.no_sandbox.push(name.into());
                }
            }
        }
        if !c.no_sandbox.is_empty() {
            errors.push(no_sandbox_text(&mut c));
        }
        c.error = (!errors.is_empty()).then(|| errors.join("; "));
        c
    }

    /// What is left to do on the box, what matters most first.
    pub fn todos(&self) -> Vec<Todo> {
        if !self.reachable {
            return Vec::new();
        }
        let mut out = Vec::new();
        let installer = self.installer.as_deref();
        if self.git.is_none() {
            out.push(Todo {
                step: Step::Git,
                title: "Git isn't installed".into(),
                text: "Your code gets to the box with git.".into(),
                button: "Install",
                command: install(installer, "git"),
                run: false,
                optional: false,
            });
        }
        // A check from before `claude_found` was there has only `claude`.
        let claude = self.claude_found.as_ref().or(self.claude.as_ref());
        let ready = |found: bool, signed_in: Option<bool>| found && signed_in != Some(false);
        let claude_ok = ready(claude.is_some(), self.claude_signed_in);
        let codex_ok = ready(self.codex.is_some(), self.codex_signed_in);
        for (step, name, found, signed_in, path, installs, other_ok) in [
            (
                Step::Claude,
                "Claude",
                claude.is_some(),
                self.claude_signed_in,
                &self.claude_path,
                CLAUDE_INSTALL,
                codex_ok,
            ),
            (
                Step::Codex,
                "Codex",
                self.codex.is_some(),
                self.codex_signed_in,
                &self.codex_path,
                CODEX_INSTALL,
                claude_ok,
            ),
        ] {
            if !found {
                out.push(Todo {
                    step,
                    title: format!("{name} isn't installed"),
                    text: "Opens a terminal with the official installer typed in. You press Enter."
                        .into(),
                    button: "Install",
                    command: Some(installs.into()),
                    run: false,
                    optional: other_ok,
                });
            } else if signed_in == Some(false) {
                let tool = name.to_lowercase();
                out.push(Todo {
                    step,
                    title: format!("Not signed in to {name}"),
                    text: format!("Opens {name} on the box, where you sign in yourself."),
                    button: "Sign in",
                    command: Some(typed_path(path.as_deref(), &tool)),
                    run: true,
                    optional: other_ok,
                });
            }
        }
        if claude.is_some() && !self.no_sandbox.is_empty() {
            let what = self.no_sandbox.join(" and ");
            out.push(Todo {
                step: Step::Claude,
                title: "Crews can't use Claude here yet".into(),
                text: format!("Claude's sandbox needs {what}. Chats work without."),
                button: "Install",
                command: install(installer, &self.no_sandbox.join(" ")),
                run: false,
                optional: true,
            });
        }
        if self.facts.as_ref().is_some_and(|f| f.loses_sessions) {
            out.push(Todo {
                step: Step::Shell,
                title: "This box stops your work when you disconnect".into(),
                text: "Its settings end everything you started once the last connection closes. This command keeps it running.".into(),
                button: "Fix",
                command: Some("sudo loginctl enable-linger \"$USER\"".into()),
                run: false,
                optional: false,
            });
        }
        out
    }

    /// ssh works, and there is git and an agent that isn't signed out.
    pub fn ready(&self) -> bool {
        self.reachable && self.todos().iter().all(|t| t.optional)
    }
}

/// claude counts as missing where its sandbox can't run: crews must not use it
/// there (codex, sandboxed by the kernel itself, still counts).
fn no_sandbox_text(c: &mut BoxCheck) -> String {
    let what = c.no_sandbox.join(" and ");
    let gap = format!(
        "{what} missing: claude's sandbox can't run (install with: sudo apt-get install bubblewrap socat)"
    );
    match c.claude.take() {
        Some(v) => format!("{gap}; claude {v} is there but won't be used"),
        None => gap,
    }
}

/// How to start a tool in a login shell, which may not have its folder in PATH.
fn typed_path(path: Option<&str>, tool: &str) -> String {
    let plain = |p: &&str| {
        let ok = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
        p.starts_with('/') && p.chars().all(ok)
    };
    path.filter(plain).unwrap_or(tool).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UBUNTU: &str = "hello\npong\nos\tLinux\narch\tx86_64\nsystem\tUbuntu 24.04.1 LTS\n\
        cores\t8\nload\t0.42\nmemory\t16384000 9000000\ndisk\t100000000 40000000\n\
        logind\tKillUserProcesses=no\nclaude-path\t/home/a/.local/bin/claude\nclaude-in\tyes\n\
        claude\t2.1.358 (Claude Code)\ncodex\t\ngit-path\t/usr/bin/git\ngit\tgit version 2.43.0\n\
        bwrap\t/usr/bin/bwrap\nsocat\t/usr/bin/socat\ninstaller\tapt-get\nend\n";

    #[test]
    fn a_probe_is_read() {
        let c = BoxCheck::from_probe(UBUNTU);
        assert!(c.healthy() && c.ready());
        assert!(!c.healthy_for(crate::Agent::Codex));
        assert_eq!(c.error, None);
        let f = c.facts.clone().unwrap();
        assert_eq!(f.system.as_deref(), Some("Ubuntu 24.04.1 LTS"));
        assert_eq!((f.cores, f.load), (Some(8), Some(0.42)));
        assert_eq!(f.memory_free_kb, Some(9_000_000));
        assert_eq!(f.disk_free_kb, Some(40_000_000));
        assert!(!f.loses_sessions);
        // Codex is missing, but claude is enough.
        let todos = c.todos();
        assert_eq!(todos.len(), 1);
        assert!(todos[0].optional && !todos[0].run);
        assert_eq!(todos[0].command.as_deref(), Some(CODEX_INSTALL));
        let steps: Vec<_> = UBUNTU.lines().filter_map(answered).collect();
        assert_eq!(steps, [Step::Shell, Step::Claude, Step::Codex, Step::Git]);
    }

    #[test]
    fn answers_cannot_carry_escapes() {
        let c = BoxCheck::from_probe(
            "git\tgit version 2.4\u{1b}]0;pwned\u{7}\u{9b}31m\nsystem\t\u{1b}[2JLinux\n",
        );
        let f = c.facts.unwrap();
        for s in [c.git.unwrap(), f.system.unwrap()] {
            assert!(!s.chars().any(char::is_control), "{s:?}");
        }
    }

    #[test]
    fn an_empty_box_says_what_to_install() {
        let c = BoxCheck::from_probe("git\t\nclaude\t\ncodex\t\ninstaller\tpacman\n");
        assert!(!c.healthy() && !c.ready());
        assert_eq!(
            c.error.as_deref(),
            Some("git and claude not found on the box")
        );
        let t = c.todos();
        let titles: Vec<_> = t.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Git isn't installed",
                "Claude isn't installed",
                "Codex isn't installed"
            ]
        );
        assert_eq!(t[0].command.as_deref(), Some("sudo pacman -S git"));
        assert!(t.iter().all(|t| !t.run && !t.optional));
    }

    #[test]
    fn signing_in_happens_on_the_box() {
        let out = UBUNTU.replace("claude-in\tyes", "claude-in\tno");
        let c = BoxCheck::from_probe(&out);
        assert!(!c.ready());
        let t = &c.todos()[0];
        assert_eq!((t.button, t.run), ("Sign in", true));
        assert_eq!(t.command.as_deref(), Some("/home/a/.local/bin/claude"));
        // Nothing a box says is typed unless it is a plain path.
        for bad in ["/x; rm -rf ~", "claude\u{3}", "$(id)", "/a b"] {
            assert_eq!(typed_path(Some(bad), "claude"), "claude");
        }
    }

    #[test]
    fn without_a_sandbox_claude_is_not_for_crews() {
        let out = UBUNTU.replace("socat\t/usr/bin/socat", "socat\t");
        let c = BoxCheck::from_probe(&out);
        assert!(!c.healthy(), "crews must not use it");
        assert!(c.ready(), "chats can");
        assert!(c.error.as_deref().unwrap().starts_with("socat missing"));
        let t = c.todos();
        assert_eq!(t[1].command.as_deref(), Some("sudo apt-get install socat"));
    }

    #[test]
    fn warns_only_when_logind_ends_sessions() {
        let kills = UBUNTU.replace("Processes=no", "Processes=yes");
        let f = |s: &str| BoxCheck::from_probe(s).facts.unwrap().loses_sessions;
        assert!(f(&kills));
        assert!(!f(&format!("{kills}linger\tyes\n")));
        assert!(!f(UBUNTU));
        let c = BoxCheck::from_probe(&kills);
        assert!(c.todos().iter().any(|t| t.button == "Fix"));
    }

    #[test]
    fn a_check_from_an_older_version_still_loads() {
        let c: BoxCheck = serde_json::from_str(
            r#"{"at":1,"reachable":true,"latency_ms":3,"git":"git 2","claude":"2.1","codex":null,"error":null}"#,
        )
        .unwrap();
        assert!(c.ready());
        assert_eq!(c.facts, None);
    }

    #[cfg(unix)]
    #[test]
    fn the_script_runs_in_a_real_shell() {
        use std::io::Write;
        let mut sh = std::process::Command::new("sh")
            .arg("-c")
            .arg(check_script())
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", std::env::temp_dir())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        sh.stdin.take().unwrap().write_all(b"\n").unwrap();
        let out = sh.wait_with_output().unwrap();
        let out = String::from_utf8(out.stdout).unwrap();
        assert!(out.starts_with("hello\npong\n"), "{out}");
        assert!(out.trim_end().ends_with(END), "{out}");
        let f = BoxFacts::parse(&out);
        assert!(f.arch.is_some() && f.cores.is_some(), "{out}");
        assert!(f.memory_kb.is_some() && f.disk_free_kb.is_some(), "{out}");
    }
}
