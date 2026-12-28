//! Boxes: other machines Mellifer reaches with the user's own `ssh`.
//!
//! Only types, validation and command-line building live here (no I/O).
//! Every ssh call uses the user's `ssh` binary and config; Mellifer never
//! reads keys or any credential file. Names and destinations are checked so
//! nothing a user (or a crafted request) passes can become an ssh option,
//! and every remote command is a single shell-quoted string after `--`.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Id;

/// The longest box name.
pub const MAX_BOX_NAME: usize = 32;
/// The longest ssh destination.
pub const MAX_DESTINATION: usize = 255;

/// A machine crews can run workers on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoxHost {
    /// Short slug: `[a-z0-9][a-z0-9-]*`.
    pub name: String,
    /// What the user types after `ssh`: an alias from `~/.ssh/config`,
    /// `user@host`, or `ssh://user@host:port`.
    pub destination: String,
    pub added_at: i64,
    /// The latest health check, if any.
    #[serde(default)]
    pub check: Option<BoxCheck>,
}

/// One health check: ssh works, and which tools the box has.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoxCheck {
    pub at: i64,
    /// ssh connected and the probe ran.
    pub reachable: bool,
    /// One round trip over the connection.
    pub latency_ms: Option<u64>,
    /// `git --version` on the box, if git is there.
    pub git: Option<String>,
    /// `claude --version` on the box, if claude is there.
    pub claude: Option<String>,
    /// `codex --version` on the box, if codex is there.
    pub codex: Option<String>,
    /// Why the check failed.
    pub error: Option<String>,
    /// claude's version, also where crews can't use it ([`Self::no_sandbox`]).
    #[serde(default)]
    pub claude_found: Option<String>,
    #[serde(default)]
    pub claude_path: Option<String>,
    #[serde(default)]
    pub codex_path: Option<String>,
    /// What the tool itself says; `None` when it can't tell.
    #[serde(default)]
    pub claude_signed_in: Option<bool>,
    #[serde(default)]
    pub codex_signed_in: Option<bool>,
    /// What claude's sandbox lacks on a Linux box.
    #[serde(default)]
    pub no_sandbox: Vec<String>,
    /// The box's package manager.
    #[serde(default)]
    pub installer: Option<String>,
    #[serde(default)]
    pub facts: Option<crate::probe::BoxFacts>,
    /// Why ssh didn't get there, in words for the user.
    #[serde(default)]
    pub trouble: Option<crate::connect::Trouble>,
}

/// `text` with every control character (C0, DEL, C1) dropped, cut to `max`
/// characters. Box output is shown in terminals and the app; a hostile box
/// must not be able to send escape sequences through it.
pub fn printable(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// [`printable`] for text of many lines: whole escape sequences and control
/// characters go, lines and tabs stay.
pub fn printable_lines(text: &str) -> String {
    let fine = |c: char| !c.is_control() || matches!(c, '\n' | '\t');
    if text.chars().all(fine) {
        return text.into();
    }
    let plain = crate::attention::strip_escapes(text);
    plain.chars().filter(|c| fine(*c)).collect()
}

impl BoxCheck {
    /// Takes new work for `agent`: reachable, with git and that agent.
    pub fn healthy_for(&self, agent: crate::Agent) -> bool {
        self.reachable
            && self.git.is_some()
            && match agent {
                crate::Agent::Claude => self.claude.is_some(),
                crate::Agent::Codex => self.codex.is_some(),
                // Not asked in this check, and not for crews.
                crate::Agent::Other(_) => false,
            }
    }

    /// Reachable with git and claude (the design's "healthy").
    pub fn healthy(&self) -> bool {
        self.healthy_for(crate::Agent::Claude)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidBox(pub String);

impl fmt::Display for InvalidBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidBox {}

/// Box names are slugs: lowercase letters, digits and `-`, starting with a
/// letter or digit, at most [`MAX_BOX_NAME`] chars.
pub fn validate_box_name(name: &str) -> Result<(), InvalidBox> {
    let ok = !name.is_empty()
        && name.len() <= MAX_BOX_NAME
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-');
    if ok {
        Ok(())
    } else {
        Err(InvalidBox(format!(
            "box name {name:?} must be 1-{MAX_BOX_NAME} lowercase letters, digits or '-', not starting with '-'"
        )))
    }
}

/// An ssh destination must not be readable as an option or carry anything
/// a shell or ssh would split: no leading `-`, no whitespace or control
/// characters, and only the characters a host, alias, user, port or IPv6
/// literal needs.
pub fn validate_destination(dest: &str) -> Result<(), InvalidBox> {
    let bad = |why: &str| Err(InvalidBox(format!("ssh destination {dest:?} {why}")));
    if dest.is_empty() {
        return bad("is empty");
    }
    if dest.len() > MAX_DESTINATION {
        return bad("is too long");
    }
    if dest.starts_with('-') {
        return bad("must not start with '-'");
    }
    if dest.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return bad("must not contain spaces or control characters");
    }
    let rest = dest.strip_prefix("ssh://").unwrap_or(dest);
    if rest.is_empty() || rest.starts_with('-') {
        return bad("has no host");
    }
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-@:[]%".contains(c);
    if !rest.chars().all(allowed) {
        return bad("may only contain letters, digits and . _ - @ : [ ] %");
    }
    Ok(())
}

/// How a crew places its worker runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    /// Everything on this Mac (the default).
    #[default]
    Local,
    /// Workers only on the crew's boxes; the lead, merge and proof stay on the Mac.
    Box,
    /// Workers on the Mac until its slots are full, then on the crew's boxes.
    Overflow,
}

impl RunMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Box => "box",
            Self::Overflow => "overflow",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "local" => Some(Self::Local),
            "box" => Some(Self::Box),
            "overflow" => Some(Self::Overflow),
            _ => None,
        }
    }
}

impl fmt::Display for RunMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Quote `s` for a POSIX shell: `'…'`, with each `'` as `'\''`.
pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Never lend a box the user's ssh keys or screen, whatever their ssh config
/// says: agents work there with nobody watching, and could sign in anywhere
/// with a forwarded ssh-agent. Terminals the user opens keep their settings.
const NOT_LENT: [&str; 2] = ["ForwardAgent=no", "ForwardX11=no"];

/// The options every ssh call gets: never prompt, and share one connection
/// per box through a ControlMaster socket under `control_dir`.
pub fn ssh_options(control_dir: &Path) -> Vec<String> {
    let mut v = Vec::new();
    for o in [
        "BatchMode=yes".to_string(),
        "ControlMaster=auto".to_string(),
        format!("ControlPath={}/%C", control_dir.display()),
        "ControlPersist=10m".to_string(),
        "ConnectTimeout=15".to_string(),
    ]
    .into_iter()
    .chain(NOT_LENT.map(String::from))
    {
        v.push("-o".to_string());
        v.push(o);
    }
    v
}

/// [`ssh_options`] where ssh can't share connections (Windows OpenSSH): every
/// call connects by itself, whatever the user's config says about masters.
pub fn ssh_options_plain() -> Vec<String> {
    [
        "BatchMode=yes",
        "ControlMaster=no",
        "ControlPath=none",
        "ConnectTimeout=15",
    ]
    .into_iter()
    .chain(NOT_LENT)
    .flat_map(|o| ["-o".to_string(), o.to_string()])
    .collect()
}

/// Non-interactive ssh shells often lack the user's own bin dirs, where
/// the official installers put `claude` and `codex`. Only dirs under the
/// box user's home are added: system dirs come from the box's own PATH
/// (a Mac box with Homebrew needs `/opt/homebrew/bin` in `~/.zshenv`).
pub const REMOTE_PATH: &str =
    r#"PATH="$HOME/.local/bin:$HOME/.npm-global/bin:$HOME/.bun/bin:$PATH"; export PATH"#;

/// The line the remote wrapper prints before it execs the agent.
pub const PID_TAG: &str = "mellifer-pid";

/// The agent on a box, known well enough to stop only it: its number can be
/// another program's a moment later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxProc {
    pub pid: u32,
    pub pgid: Option<u32>,
    /// When it began, as the box says it. Empty: not known, so never stopped.
    pub since: String,
}

/// `since <pid>`, for a script: when that program began. On Linux with the
/// boot it was in, on a Mac to the second.
const SINCE: &str = r#"since() { if [ -r /proc/self/stat ]; then b=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null); s=$(sed -n 's/.*) //p' "/proc/$1/stat" 2>/dev/null | cut -d' ' -f20); else b=ps; s=$(LC_ALL=C TZ=UTC0 ps -o lstart= -p "$1" 2>/dev/null | tr -cd A-Za-z0-9); fi; [ -z "$b" ] || [ -z "$s" ] || echo "$b.$s"; }"#;

/// What an agent leaves behind on a box is known by this, with `since`.
const MARK: &str = "MELLIFER_AT";

impl BoxProc {
    /// `kill -INT <pid>` if that is still the agent. Never SIGTERM.
    pub fn stop_script(&self) -> String {
        let Self { pid, since, .. } = self;
        if since.is_empty() {
            return "true".into();
        }
        format!(r#"{SINCE}; [ "$(since {pid})" = "{since}" ] && kill -INT {pid}; true"#)
    }

    /// `kill -INT -<pgid>` if somebody in that group is the agent or was
    /// started by it: whatever the run left behind. Without `--`: dash, the
    /// `sh` of Ubuntu and Debian, and busybox refuse it here.
    pub fn stop_group_script(&self) -> String {
        let Self { pid, pgid, since } = self;
        let (Some(g), false) = (pgid, since.is_empty()) else {
            return "true".into();
        };
        format!(
            r#"{SINCE}; for p in $(ps -eo pid=,pgid= 2>/dev/null | awk '$2 == {g} {{print $1}}'); do if [ "$p" = {pid} ] && [ "$(since {pid})" = "{since}" ] || tr '\000' '\n' 2>/dev/null <"/proc/$p/environ" | grep -qxF "{MARK}={since}"; then kill -INT -{g}; break; fi; done 2>/dev/null; true"#
        )
    }
}

/// `sh -c '<script>'` as one shell word list, for after `ssh … --`.
pub fn sh_c(script: &str) -> String {
    format!("sh -c {}", shell_quote(script))
}

/// A program for a shell on a box, quoted: `~/` is the home folder there.
pub fn program_word(bin: &str) -> String {
    match bin.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME\"/{}", shell_quote(rest)),
        None => shell_quote(bin),
    }
}

/// Where a run executes on a box, and how to reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    /// The user's `ssh`.
    pub ssh_bin: PathBuf,
    /// Options for every call (see [`ssh_options`]).
    pub ssh_opts: Vec<String>,
    /// Checked with [`validate_destination`].
    pub destination: String,
    /// Working directory on the box (absolute).
    pub cwd: String,
    /// `PORT` for the agent.
    pub port: Option<u16>,
    /// Keep the agent running there when the connection goes.
    pub link: Option<Link>,
}

/// How to start `melliferd box-link` (see the crate `mellifer-keep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// `melliferd`.
    pub bin: PathBuf,
    /// The folder with the helpers for boxes.
    pub helpers: PathBuf,
    /// The command's name on the box, new for each one.
    pub id: String,
    /// It was started before: go on with it, never start it.
    pub again: bool,
    /// With `again`: start it if the box never got it. The box knows.
    pub or_start: bool,
}

/// The `type` of the line a link prints when its connection goes or comes
/// back, with `state` `lost` or `back`; `unsent` is a lost one before the box
/// had the command, and `taken` says once that it has it.
pub const LINK_EVENT: &str = "mellifer_link";

/// Goes before a command on a box that works in a chat's own copy.
pub fn export_port(port: Option<u16>) -> String {
    port.map(|p| format!("export PORT={p}; "))
        .unwrap_or_default()
}

impl Remote {
    /// Arguments for `ssh` running `remote_cmd` (one shell string) on the box.
    pub fn ssh_args(&self, remote_cmd: &str) -> Vec<String> {
        let mut a = self.ssh_opts.clone();
        a.push(self.destination.clone());
        a.push("--".into());
        a.push(remote_cmd.to_string());
        a
    }

    /// The wrapper that runs `bin args…` in `cwd` on the box: it prints
    /// `mellifer-pid <pid> <pgid> at=<since>` and then execs the agent, so the
    /// pid is the agent's own ([`BoxProc`]).
    fn wrap(&self, bin: &str, args: &[String]) -> String {
        let mut cmd = program_word(bin);
        for a in args {
            cmd.push(' ');
            cmd.push_str(&shell_quote(a));
        }
        let script = format!(
            "{REMOTE_PATH}; {port}cd {cwd} || exit 97; {SINCE}; \
             {MARK}=$(since $$); export {MARK}; \
             echo \"{PID_TAG} $$ $(ps -o pgid= -p $$ 2>/dev/null | tr -d ' ') at=${MARK}\"; \
             exec {cmd}",
            cwd = shell_quote(&self.cwd),
            port = export_port(self.port),
        );
        script
    }

    /// The program and arguments that run `bin args…` on the box.
    pub fn launch(&self, bin: &str, args: &[String]) -> (PathBuf, Vec<String>) {
        let script = self.wrap(bin, args);
        let Some(l) = &self.link else {
            return (self.ssh_bin.clone(), self.ssh_args(&sh_c(&script)));
        };
        let mut a: Vec<String> = ["box-link", "run"].map(String::from).into();
        a.push(l.helpers.to_string_lossy().into_owned());
        a.extend([l.id.clone(), "0".into(), "-".into()]);
        a.push(self.ssh_bin.to_string_lossy().into_owned());
        a.extend(self.ssh_opts.iter().cloned());
        a.push(self.destination.clone());
        a.push("--".into());
        a.push(if l.again && !l.or_start {
            String::new()
        } else {
            script
        });
        (l.bin.clone(), a)
    }

    /// [`Remote::launch`] for a program that is answered while it runs: with
    /// a link, the end of its input has to be said (`link::TALK_END`), and
    /// it outlives whoever talks to it.
    pub fn talk(&self, bin: &str, args: &[String]) -> (PathBuf, Vec<String>) {
        let (bin, mut a) = self.launch(bin, args);
        if self.link.is_some() {
            a[1] = "talk".into();
        }
        (bin, a)
    }

    /// [`BoxProc::stop_script`] on the box.
    pub fn stop_args(&self, p: &BoxProc) -> Vec<String> {
        self.ssh_args(&sh_c(&p.stop_script()))
    }

    /// [`BoxProc::stop_group_script`] on the box.
    pub fn stop_group_args(&self, p: &BoxProc) -> Vec<String> {
        self.ssh_args(&sh_c(&p.stop_group_script()))
    }
}

/// What the wrapper's first line says.
pub fn parse_pid_line(line: &str) -> Option<BoxProc> {
    let mut it = line.split_whitespace();
    if it.next()? != PID_TAG {
        return None;
    }
    let pid: u32 = it.next()?.parse().ok()?;
    if pid <= 1 {
        return None;
    }
    let (mut pgid, mut since) = (None, "");
    for w in it {
        match w.strip_prefix("at=") {
            // It goes into a script.
            Some(s)
                if s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-.".contains(c)) =>
            {
                since = s;
            }
            Some(_) => {}
            None => pgid = pgid.or(w.parse::<u32>().ok().filter(|g| *g > 1)),
        }
    }
    Some(BoxProc {
        pid,
        pgid,
        since: since.into(),
    })
}

/// `ssh://<dest>/~/<path>` for git: `path` is relative to the box user's
/// home (git's receive-pack and upload-pack expand the `~`).
pub fn git_url(destination: &str, home_relative: &str) -> String {
    let host = destination
        .strip_prefix("ssh://")
        .unwrap_or(destination)
        .trim_end_matches('/');
    format!("ssh://{host}/~/{}", home_relative.trim_start_matches('/'))
}

/// `.mellifer/repos/<crew-id>-<slug>.git`, relative to the box user's home.
pub fn remote_repo(crew_id: Id, crew_name: &str) -> String {
    format!(
        ".mellifer/repos/{crew_id}-{}.git",
        crate::slug(crew_name, 32)
    )
}

/// `.mellifer/worktrees/<crew-id>-<slug>/<branch-as-dir>`, relative to home.
pub fn remote_worktree(crew_id: Id, crew_name: &str, branch: &str) -> String {
    format!(
        ".mellifer/worktrees/{crew_id}-{}/{}",
        crate::slug(crew_name, 32),
        branch.replace('/', "-")
    )
}

/// Pick a box for a new run: the first box, starting at `cursor`, that has
/// room. Returns its index in `boxes`.
pub fn pick_round_robin(boxes: &[(String, bool)], cursor: usize) -> Option<usize> {
    let n = boxes.len();
    (0..n).map(|i| (cursor + i) % n).find(|&i| boxes[i].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["a", "box-1", "hetzner2", "x".repeat(32).as_str()] {
            validate_box_name(ok).unwrap();
        }
        for bad in ["", "-o", "Box", "a b", "a/b", "a.b", "é", &"x".repeat(33)] {
            assert!(validate_box_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn destinations_cannot_inject_options() {
        for ok in [
            "box1",
            "root@1.2.3.4",
            "alek@build.example.com",
            "ssh://root@host:2222",
            "user@[2001:db8::1]",
            "host%eth0",
        ] {
            validate_destination(ok).unwrap();
        }
        for bad in [
            "",
            "-oProxyCommand=touch /tmp/x",
            "-v",
            "host -oProxyCommand=x",
            "host\t-o",
            "host\n",
            "host;id",
            "$(id)@host",
            "`id`",
            "host'x",
            "a\"b",
            "ssh://-oProxyCommand=x",
            "ssh://",
            "h/../x",
            "h,x",
        ] {
            assert!(validate_destination(bad).is_err(), "{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn quoting() {
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
        // Round trip through a real shell.
        let nasty = "x'; touch /tmp/never-$$; echo '$(id)` \" \\ \n end";
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("printf %s {}", shell_quote(nasty)))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), nasty);
    }

    #[test]
    fn a_box_never_gets_the_users_keys() {
        for v in [ssh_options(Path::new("/h/ssh")), ssh_options_plain()] {
            for o in NOT_LENT {
                let at = v.iter().position(|x| x == o).unwrap();
                assert_eq!(v[at - 1], "-o");
            }
        }
    }

    #[test]
    fn wrapper_and_stop() {
        let r = Remote {
            ssh_bin: "ssh".into(),
            ssh_opts: ssh_options(Path::new("/h/.mellifer/ssh")),
            destination: "box1".into(),
            cwd: "/home/u/wt it's".into(),
            port: None,
            link: None,
        };
        let (_, a) = r.launch(
            "claude",
            &["-p".into(), "--".into(), "do 'it'; rm -rf /".into()],
        );
        assert_eq!(a[0], "-o");
        assert_eq!(a[1], "BatchMode=yes");
        assert!(a.contains(&"ControlPath=/h/.mellifer/ssh/%C".to_string()));
        assert!(a.contains(&"ControlPersist=10m".to_string()));
        let dest_at = a.iter().position(|x| x == "box1").unwrap();
        assert_eq!(a[dest_at + 1], "--");
        assert_eq!(a.len(), dest_at + 3, "one remote command string");
        // The remote login shell runs the string: check what sh -c gets.
        let remote = &a[dest_at + 2];
        assert!(remote.starts_with("sh -c '"));
        let known = |pid, pgid, since: &str| BoxProc {
            pid,
            pgid,
            since: since.into(),
        };
        let stop = r.stop_args(&known(42, None, "b.7"));
        assert_eq!(stop[dest_at..dest_at + 2], ["box1", "--"]);
        assert!(stop[dest_at + 2].contains("kill -INT 42"), "{stop:?}");
        assert!(!stop.iter().any(|x| x.contains("TERM")));
        assert_eq!(
            parse_pid_line("mellifer-pid 123 120 at=b-1.7\n"),
            Some(known(123, Some(120), "b-1.7"))
        );
        assert_eq!(
            parse_pid_line("mellifer-pid 123  at=b.7"),
            Some(known(123, None, "b.7"))
        );
        // Not certain which program that is: nobody is stopped.
        for l in ["mellifer-pid 123 120", "mellifer-pid 123 120 at=\"$(id)"] {
            let p = parse_pid_line(l).unwrap();
            assert_eq!(p, known(123, Some(120), ""));
            assert_eq!(p.stop_script(), "true");
            assert_eq!(p.stop_group_script(), "true");
        }
        assert_eq!(parse_pid_line("mellifer-pid 1 1"), None);
        assert_eq!(parse_pid_line("{\"type\":\"x\"}"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_port_goes_before_the_agent() {
        assert_eq!(export_port(None), "");
        assert_eq!(export_port(Some(20100)), "export PORT=20100; ");
    }

    #[test]
    fn wrapper_runs_in_a_real_shell() {
        let dir = std::env::temp_dir();
        let r = Remote {
            ssh_bin: "ssh".into(),
            ssh_opts: vec![],
            destination: "box1".into(),
            cwd: dir.to_string_lossy().into_owned(),
            port: None,
            link: None,
        };
        let (_, a) = r.launch(
            "printf",
            &["%s|%s".into(), "a 'b'".into(), "$(id) `x`".into()],
        );
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(a.last().unwrap())
            .output()
            .unwrap();
        let out = String::from_utf8(out.stdout).unwrap();
        let mut lines = out.lines();
        let p = parse_pid_line(lines.next().unwrap()).unwrap();
        assert!(p.pid > 1);
        assert_eq!(lines.next().unwrap(), "a 'b'|$(id) `x`");
    }

    /// With real programs: the agent and what it left are stopped, another
    /// program that has the number by now is not.
    #[cfg(unix)]
    #[test]
    fn only_the_agent_itself_is_stopped() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::process::{Child, Command, Stdio};
        use std::time::{Duration, Instant};
        let r = Remote {
            ssh_bin: "ssh".into(),
            ssh_opts: vec![],
            destination: "box1".into(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            port: None,
            link: None,
        };
        let begin = |script: &str| -> (Child, BoxProc) {
            let (_, a) = r.launch("sh", &["-c".into(), script.into()]);
            let mut c = Command::new("sh")
                .args(["-c", a.last().unwrap()])
                .stdout(Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap();
            let mut l = String::new();
            let mut out = BufReader::new(c.stdout.take().unwrap());
            out.read_line(&mut l).unwrap();
            (c, parse_pid_line(&l).unwrap())
        };
        let tell = |s: String| {
            let ok = Command::new("sh").args(["-c", &s]).status().unwrap();
            assert!(ok.success());
        };
        let ends = |c: &mut Child| {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(5) {
                if c.try_wait().unwrap().is_some() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };
        for group in [false, true] {
            let script = |p: &BoxProc| match group {
                true => p.stop_group_script(),
                false => p.stop_script(),
            };
            let (mut c, p) = begin("exec sleep 60");
            assert!(!p.since.is_empty() && p.pgid.is_some(), "{p:?}");
            let mut other = p.clone();
            other.since.push('1');
            tell(script(&other));
            std::thread::sleep(Duration::from_millis(200));
            assert!(c.try_wait().unwrap().is_none(), "another one was ended");
            tell(script(&p));
            assert!(ends(&mut c), "it goes on, group: {group}");
        }
        // The agent is over, and left something behind.
        if cfg!(target_os = "linux") {
            // Not with `&`: what a shell starts so doesn't hear SIGINT.
            let (mut c, p) = begin("sleep 60 | exit 0; :");
            let left = || {
                let ps = Command::new("ps")
                    .args(["-eo", "pgid=,stat=,comm="])
                    .output();
                let ps = String::from_utf8(ps.unwrap().stdout).unwrap();
                let g = p.pgid.unwrap().to_string();
                ps.lines().any(|l| {
                    let mut w = l.split_whitespace();
                    w.next() == Some(&g)
                        && !w.next().unwrap_or("Z").starts_with('Z')
                        && w.next() == Some("sleep")
                })
            };
            let t = Instant::now();
            while !left() {
                assert!(t.elapsed() < Duration::from_secs(5), "it didn't begin");
                std::thread::sleep(Duration::from_millis(20));
            }
            // The agent alone goes, as in a crash; its `sleep` stays.
            c.kill().unwrap();
            c.wait().unwrap();
            assert!(left());
            let mut other = p.clone();
            other.since.push('1');
            tell(other.stop_group_script());
            std::thread::sleep(Duration::from_millis(200));
            assert!(left(), "another one's was ended");
            tell(p.stop_group_script());
            let t = Instant::now();
            while left() {
                assert!(t.elapsed() < Duration::from_secs(5), "it goes on");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn urls_and_paths() {
        assert_eq!(
            git_url("root@h", ".mellifer/repos/1-web.git"),
            "ssh://root@h/~/.mellifer/repos/1-web.git"
        );
        assert_eq!(
            git_url("ssh://root@h:2222/", "x.git"),
            "ssh://root@h:2222/~/x.git"
        );
        assert_eq!(remote_repo(3, "My Web!"), ".mellifer/repos/3-my-web.git");
        assert_eq!(
            remote_worktree(3, "web", "mellifer/7-fix"),
            ".mellifer/worktrees/3-web/mellifer-7-fix"
        );
        assert_eq!(RunMode::parse("overflow"), Some(RunMode::Overflow));
        assert_eq!(RunMode::default(), RunMode::Local);
        assert_eq!(serde_json::to_string(&RunMode::Box).unwrap(), "\"box\"");
    }

    #[test]
    fn round_robin() {
        let b = |v: &[bool]| {
            v.iter()
                .enumerate()
                .map(|(i, x)| (format!("b{i}"), *x))
                .collect::<Vec<_>>()
        };
        assert_eq!(pick_round_robin(&b(&[true, true, true]), 1), Some(1));
        assert_eq!(pick_round_robin(&b(&[true, false, true]), 1), Some(2));
        assert_eq!(pick_round_robin(&b(&[true, false, false]), 1), Some(0));
        assert_eq!(pick_round_robin(&b(&[false, false]), 0), None);
        assert_eq!(pick_round_robin(&b(&[]), 0), None);
    }

    #[test]
    fn a_link_runs_instead_of_ssh() {
        let mut r = Remote {
            ssh_bin: "/usr/bin/ssh".into(),
            ssh_opts: vec!["-o".into(), "BatchMode=yes".into()],
            destination: "box1".into(),
            cwd: "/w".into(),
            port: None,
            link: Some(Link {
                bin: "/m/melliferd".into(),
                helpers: "/m/box".into(),
                id: "chat-1".into(),
                again: false,
                or_start: false,
            }),
        };
        let (bin, a) = r.launch("claude", &["-p".into()]);
        assert_eq!(bin, PathBuf::from("/m/melliferd"));
        assert_eq!(
            a[..a.len() - 1],
            [
                "box-link",
                "run",
                "/m/box",
                "chat-1",
                "0",
                "-",
                "/usr/bin/ssh",
                "-o",
                "BatchMode=yes",
                "box1",
                "--"
            ]
        );
        assert!(a.last().unwrap().contains("claude"));
        // Going on with it never starts it a second time.
        r.link.as_mut().unwrap().again = true;
        assert_eq!(r.launch("claude", &[]).1.last().unwrap(), "");
        // Unless the box has never seen it, which it finds out there.
        r.link.as_mut().unwrap().or_start = true;
        assert!(r.launch("claude", &[]).1.last().unwrap().contains("claude"));
        r.link.as_mut().unwrap().or_start = false;
        assert_eq!(r.talk("claude", &[]).1[..2], ["box-link", "talk"]);
    }
}
