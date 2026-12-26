//! Connecting a box: the hosts in the user's ssh config, the steps of a
//! connection check, and what ssh's own words mean and how to fix it.
//!
//! No I/O here. The daemon runs ssh once with `-v` and feeds its lines to
//! [`passed`]; when it fails, [`explain`] reads what ssh wrote.

use serde::{Deserialize, Serialize};

use crate::remote::{MAX_BOX_NAME, printable, validate_destination};

// ------------------------------------------------------- the ssh config

/// A host the user's ssh config names. Nothing else in it is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHost {
    /// What to type after `ssh`.
    pub name: String,
    /// `HostName`, when it isn't the name itself.
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    /// The box that is this host already.
    #[serde(default)]
    pub connected: Option<String>,
}

impl SshHost {
    /// `alek@10.0.0.5:2222`, with what is known.
    pub fn at(&self) -> String {
        let mut s = String::new();
        if let Some(u) = &self.user {
            s.push_str(u);
            s.push('@');
        }
        s.push_str(self.address.as_deref().unwrap_or(&self.name));
        if let Some(p) = self.port.filter(|p| *p != 22) {
            s.push_str(&format!(":{p}"));
        }
        s
    }
}

/// How deep `Include`s may nest (ssh's own limit).
const MAX_INCLUDES: usize = 16;

/// Hosts that only serve git: nothing runs there.
const GIT_HOSTS: [&str; 7] = [
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "codeberg.org",
    "ssh.dev.azure.com",
    "git.sr.ht",
    "gitea.com",
];

/// A `Host` block, with the first value of each word we read.
#[derive(Default)]
struct Block {
    patterns: Vec<String>,
    address: Option<String>,
    user: Option<String>,
    port: Option<u16>,
}

impl Block {
    fn about(patterns: Vec<String>) -> Block {
        Block {
            patterns,
            ..Default::default()
        }
    }
}

/// The hosts in an ssh config, in order. `include` returns the text of every
/// file an `Include` pattern names. Only `Host`, `HostName`, `User` and `Port`
/// are looked at.
pub fn ssh_hosts(config: &str, include: &mut dyn FnMut(&str) -> Vec<String>) -> Vec<SshHost> {
    // What comes before the first `Host` is for every host.
    let mut blocks = vec![Block::about(vec!["*".into()])];
    read_config(config, include, 0, &mut blocks);
    let mut out: Vec<SshHost> = Vec::new();
    for name in blocks.iter().flat_map(|b| &b.patterns) {
        let literal = !name.contains(['*', '?']) && !name.starts_with('!');
        if !literal || out.iter().any(|h| h.name == *name) || validate_destination(name).is_err() {
            continue;
        }
        let mut h = SshHost {
            name: name.clone(),
            ..Default::default()
        };
        for b in blocks.iter().filter(|b| applies(&b.patterns, name)) {
            h.address = h.address.take().or_else(|| b.address.clone());
            h.user = h.user.take().or_else(|| b.user.clone());
            h.port = h.port.or(b.port);
        }
        h.address = h
            .address
            .map(|a| printable(&a.replace("%h", name), 255))
            .filter(|a| a != name);
        h.user = h.user.map(|u| printable(&u, 64));
        out.push(h);
    }
    out.retain(|h| !only_git(h));
    out
}

fn only_git(h: &SshHost) -> bool {
    let at = h.address.as_deref().unwrap_or(&h.name).to_lowercase();
    let name = h.name.to_lowercase();
    let is = |g: &str| at == g || name == g || at.strip_suffix(g).is_some_and(|p| p.ends_with('.'));
    h.user.as_deref() == Some("git") || GIT_HOSTS.iter().any(|g| is(g))
}

/// Whether a `Host` line is about `name`: a pattern fits and no `!` one does.
fn applies(patterns: &[String], name: &str) -> bool {
    let mut yes = false;
    for p in patterns {
        match p.strip_prefix('!') {
            Some(p) if fits(p, name) => return false,
            Some(_) => {}
            None => yes |= fits(p, name),
        }
    }
    yes
}

/// ssh's patterns: `*` is any text, `?` any one character.
pub fn fits(pattern: &str, name: &str) -> bool {
    let (p, n) = (pattern.as_bytes(), name.as_bytes());
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && p[i] == b'*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == b'?' || p[i].eq_ignore_ascii_case(&n[j])) {
            i += 1;
            j += 1;
        } else if let Some((si, sj)) = star {
            star = Some((si, sj + 1));
            i = si + 1;
            j = sj + 1;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == b'*')
}

fn read_config(
    text: &str,
    include: &mut dyn FnMut(&str) -> Vec<String>,
    depth: usize,
    blocks: &mut Vec<Block>,
) {
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        let end = line
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(line.len());
        let (key, rest) = line.split_at(end);
        let rest = rest.trim_start();
        let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
        let mut args = words(rest).into_iter();
        let Some(now) = blocks.last_mut() else { return };
        match key.to_ascii_lowercase().as_str() {
            "host" => blocks.push(Block::about(args.collect())),
            "match" if rest.eq_ignore_ascii_case("all") => {
                blocks.push(Block::about(vec!["*".into()]));
            }
            // Its conditions can't be known here, so it is about no host.
            "match" => blocks.push(Block::default()),
            "hostname" => now.address = now.address.take().or(args.next()),
            "user" => now.user = now.user.take().or(args.next()),
            "port" => now.port = now.port.or(args.next().and_then(|p| p.parse().ok())),
            "include" if depth < MAX_INCLUDES => {
                let around = now.patterns.clone();
                for pattern in args {
                    for text in include(&pattern) {
                        read_config(&text, include, depth + 1, blocks);
                        // A `Host` in there ends with its file.
                        blocks.push(Block::about(around.clone()));
                    }
                }
            }
            _ => {}
        }
    }
}

/// Split at spaces, but not inside double quotes; a `#` word starts a comment.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut word, mut any, mut quoted) = (String::new(), false, false);
    for ch in s.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '#' if !quoted && !any => break,
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut word));
                }
                any = false;
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(word);
    }
    out
}

/// A box name from what is typed after `ssh`, that none of `taken` has:
/// `alek@GPU_Box.local` becomes `gpu-box`.
pub fn box_name_for(dest: &str, taken: &[String]) -> String {
    let host = dest.strip_prefix("ssh://").unwrap_or(dest);
    let host = host.rsplit('@').next().unwrap_or(host);
    let (host, v6) = match host.strip_prefix('[') {
        Some(h) => (h.split(']').next().unwrap_or(h), true),
        None => (host.split(':').next().unwrap_or(host), false),
    };
    let ip = v6 || host.chars().all(|c| c.is_ascii_digit() || c == '.');
    let short = if ip {
        host
    } else {
        host.split('.').next().unwrap_or(host)
    };
    let mut base = String::new();
    for ch in short.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch);
        } else if !base.is_empty() && !base.ends_with('-') {
            base.push('-');
        }
    }
    // Room for "-99".
    base.truncate(MAX_BOX_NAME - 3);
    let base = match base.trim_end_matches('-') {
        "" => "box",
        b => b,
    };
    std::iter::once(base.to_string())
        .chain((2..100).map(|i| format!("{base}-{i}")))
        .find(|n| !taken.contains(n))
        .unwrap_or_else(|| base.to_string())
}

// ------------------------------------------------------------- the steps

/// What a connection check goes through, in order.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    #[default]
    Reach,
    HostKey,
    SignIn,
    Shell,
    Claude,
    Codex,
    Git,
}

impl Step {
    pub const ALL: [Step; 7] = [
        Step::Reach,
        Step::HostKey,
        Step::SignIn,
        Step::Shell,
        Step::Claude,
        Step::Codex,
        Step::Git,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Step::Reach => "Reach it",
            Step::HostKey => "Host key",
            Step::SignIn => "Sign in",
            Step::Shell => "Shell",
            Step::Claude => "Claude",
            Step::Codex => "Codex",
            Step::Git => "Git",
        }
    }
}

/// The step a line of `ssh -v` shows to be behind us.
pub fn passed(line: &str) -> Option<Step> {
    // Not "Connection established": Windows' ssh says that before it is
    // refused. Only a server has a version.
    if line.starts_with("debug1: Remote protocol version") {
        Some(Step::Reach)
    } else if line.starts_with("debug1: Host ") && line.contains("is known and matches the ") {
        Some(Step::HostKey)
    } else if line.starts_with("Authenticated to ") {
        Some(Step::SignIn)
    } else {
        None
    }
}

/// `(ed25519, SHA256:…)` from the last host key `ssh -v` was shown. The last,
/// because a jump host shows its own first.
pub fn host_key(stderr: &str) -> Option<(String, String)> {
    let line = stderr
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("debug1: Server host key: "))?;
    let mut w = line.split_whitespace();
    let kind = w.next()?.trim_start_matches("ssh-");
    let print = w.next().filter(|p| p.starts_with("SHA256:"))?;
    Some((printable(kind, 60), printable(print, 60)))
}

// ------------------------------------------------------- what went wrong

/// What the app offers to do about a [`Trouble`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fix {
    /// Add exactly the key with this fingerprint to known_hosts.
    Trust,
    /// Sign in once in a terminal, with plain `ssh <host>`.
    SignIn,
    /// Nothing to click: the user has to find out first.
    Stop,
    /// Change something, then try again.
    #[default]
    #[serde(other)]
    Retry,
}

/// Why a box can't be used, in words for the user.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trouble {
    #[serde(default)]
    pub step: Step,
    pub title: String,
    #[serde(default)]
    pub text: String,
    /// A command to copy. Mellifer doesn't run it.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub fix: Fix,
    /// The host key to trust, with [`Fix::Trust`].
    #[serde(default)]
    pub fingerprint: Option<String>,
}

fn trouble(step: Step, title: impl Into<String>, text: impl Into<String>, fix: Fix) -> Trouble {
    Trouble {
        step,
        title: title.into(),
        text: text.into(),
        fix,
        ..Default::default()
    }
}

/// The text between the first `a` and the next `b` after it.
fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let rest = &s[s.find(a)? + a.len()..];
    Some(&rest[..rest.find(b)?])
}

/// What ssh's stderr (plain or with `-v`) says went wrong. `me` is the user's
/// account on this computer, for the command that repairs a key file.
pub fn explain(stderr: &str, me: &str) -> Trouble {
    let has = |s: &str| stderr.contains(s);
    let got = stderr.lines().filter_map(passed).max();
    // A failure comes in the step after the last one that went well.
    let at = Step::ALL[got.map_or(0, |s| (s as usize + 1).min(Step::Shell as usize))];
    let reach = |title: &str, text: &str| trouble(Step::Reach, title, text, Fix::Retry);

    if let Some(name) = between(stderr, "Could not resolve hostname ", ":") {
        return reach(
            &format!("No computer is called “{}”", printable(name, 80)),
            "Check the name for typos. If it's on a private network or VPN, connect to that first.",
        );
    }
    if let Some(t) = open_file(stderr, me) {
        return t;
    }
    if has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return trouble(
            Step::HostKey,
            "This box isn't the one you connected to before",
            "Its host key has changed. That happens after a reinstall, but also when someone sits between you and the box, so find out which before you go on. If you did reinstall it, take the old key out of known_hosts yourself and connect again.",
            Fix::Stop,
        );
    }
    if has("Host key verification failed") || has("host key is known for") {
        return unknown_key(stderr);
    }
    if has("Permission denied") || has("Too many authentication failures") {
        return denied(stderr);
    }
    if has("Connection refused") {
        return reach(
            "The box is there, but ssh isn't running on it",
            "Turn on ssh on the box (on Ubuntu or Debian: sudo apt install openssh-server). If it listens on another port, set Port for it in your ssh config.",
        );
    }
    if has("No route to host") || has("etwork is unreachable") {
        return reach(
            "There is no way to the box from here",
            "Check this computer's network, and the VPN if the box is behind one.",
        );
    }
    if has("timed out") {
        return if got.is_some() {
            trouble(
                at,
                "The box stopped answering",
                "It took the connection and then went quiet. Try again. If it happens often, the box may be overloaded.",
                Fix::Retry,
            )
        } else {
            reach(
                "The box doesn't answer",
                "It may be off, asleep, or behind a firewall or VPN. Wake it or connect the VPN, then try again.",
            )
        };
    }
    if has("could not run ") {
        return reach(
            "ssh isn't installed on this computer",
            "Install OpenSSH, then try again.",
        );
    }
    if has("Bad configuration option") || has("bad configuration options") {
        return reach("ssh can't read your ssh config", &last_line(stderr));
    }
    if has("Connection closed") || has("Connection reset") || has("kex_exchange_identification") {
        return trouble(
            at,
            "The box hung up",
            "It ended the connection before you were signed in. It may be starting, or blocking this computer for a while after failed tries.",
            Fix::Retry,
        );
    }
    trouble(at, "ssh couldn't connect", last_line(stderr), Fix::Retry)
}

fn unknown_key(stderr: &str) -> Trouble {
    let Some((kind, print)) = host_key(stderr) else {
        return trouble(
            Step::HostKey,
            "This computer doesn't know the box yet",
            "Open a terminal and connect there once. ssh shows the box's key and asks whether you trust it.",
            Fix::SignIn,
        );
    };
    // `ecdsa-sha2-nistp256` is in `ssh_host_ecdsa_key.pub`.
    let file = kind.split('-').next().unwrap_or_default();
    let plain = !file.is_empty() && file.chars().all(|c| c.is_ascii_alphanumeric());
    Trouble {
        fingerprint: Some(print),
        command: plain.then(|| format!("ssh-keygen -lf /etc/ssh/ssh_host_{file}_key.pub")),
        ..trouble(
            Step::HostKey,
            "First time connecting to this box",
            "Trust it if this is your box. To be sure, run this on the box itself: it must print the same fingerprint.",
            Fix::Trust,
        )
    }
}

fn denied(stderr: &str) -> Trouble {
    // The box took the key, but ssh couldn't sign with it.
    let mut lines = stderr.lines().rev();
    let key = lines.find_map(|l| l.trim().strip_prefix("debug1: Server accepts key: "));
    if let Some(path) = key.and_then(key_path) {
        return Trouble {
            command: Some(format!("ssh-add \"{path}\"")),
            ..trouble(
                Step::SignIn,
                "Your key has a passphrase",
                "The box knows this key, but Mellifer can't type its passphrase. Run this once so your ssh agent holds the key, then try again. If it can't find the agent on Windows, turn on the “OpenSSH Authentication Agent” service first.",
                Fix::Retry,
            )
        };
    }
    trouble(
        Step::SignIn,
        "The box didn't accept your ssh key",
        "Open a terminal to see what it asks for. Mellifer needs a key that works without typing: put your public key in ~/.ssh/authorized_keys on the box, or load the right one with ssh-add.",
        Fix::SignIn,
    )
}

/// The last thing ssh said that isn't debug output.
pub fn last_line(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.starts_with("debug1:") && !l.starts_with("OpenSSH_"));
    printable(line.unwrap_or("It gave no reason."), 300)
}

/// Safe between double quotes in the shells people paste into.
fn quotable(path: &str) -> bool {
    !path.contains(['"', '$', '`', '%'])
}

/// `/k/id_ed25519` from `/k/id_ed25519 ED25519 SHA256:… explicit`.
fn key_path(accepted: &str) -> Option<String> {
    let before = &accepted[..accepted.find(" SHA256:")?];
    let path = &before[..before.rfind(' ')?];
    // A key in the agent has a comment here instead.
    let file = path.contains(['/', '\\']) && quotable(path);
    file.then(|| printable(path, 300))
}

/// A key (or config) that others may read: ssh refuses to use it.
fn open_file(stderr: &str, me: &str) -> Option<Trouble> {
    // `Permissions for 'x'` on Windows, `Permissions 0644 for 'x'` elsewhere.
    let key = between(stderr, "Permissions ", "' are too open").and_then(|s| s.split_once("for '"));
    let (path, step, what) = match key {
        Some((_, p)) => (p, Step::SignIn, "key"),
        None => {
            let mut l = stderr.lines();
            let p = l.find_map(|l| l.trim().strip_prefix("Bad owner or permissions on "))?;
            (p, Step::Reach, "config")
        }
    };
    let path = printable(path.trim(), 300);
    if !quotable(&path) {
        return None;
    }
    // Windows names who it is: `user: PC\\Name (S-1-5-…) on file …`.
    let who = between(stderr, "Try removing permissions for user: ", " on file")
        .and_then(|w| w.rsplit_once(" ("));
    if who.is_none() && path.as_bytes().get(1) != Some(&b':') {
        return Some(Trouble {
            command: Some(format!("chmod 600 \"{path}\"")),
            ..trouble(
                step,
                format!("Other people on this computer can read your ssh {what}"),
                "ssh won't use it like that. This makes it yours alone. Run it in a terminal, then try again.",
                Fix::Retry,
            )
        });
    }
    let account = who.map(|(name, _)| printable(name.rsplit('\\').next().unwrap_or(name), 80));
    let sid = who
        .map(|(_, s)| s.trim_end_matches(')'))
        .filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let codex = account.as_deref() == Some("CodexSandboxUsers");
    let title = if codex {
        format!("Codex can read your ssh {what}, so ssh won't use it")
    } else {
        format!("Another account can read your ssh {what}, so ssh won't use it")
    };
    let why = match account {
        _ if codex => format!(
            "Codex runs its commands on this PC under an account of its own, and that account has access to {path}."
        ),
        Some(a) => format!("The account {a} has access to {path}."),
        None => format!("Another account has access to {path}."),
    };
    let remove = sid
        .map(|s| format!(" /remove \"*{s}\""))
        .unwrap_or_default();
    Some(Trouble {
        command: Some(format!(
            "icacls \"{path}\" /inheritance:r /grant:r \"{me}:F\" \"*S-1-5-18:F\"{remove}"
        )),
        ..trouble(
            step,
            title,
            format!(
                "{why} This command leaves only you and Windows itself. Run it in a terminal, then try again."
            ),
            Fix::Retry,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(h: &[SshHost]) -> Vec<&str> {
        h.iter().map(|h| h.name.as_str()).collect()
    }

    #[test]
    fn hosts_come_from_the_config() {
        let cfg = "\u{feff}# mine\n\
            Host gpu-box gpu\n  HostName 10.0.0.5\n  User alek\n  IdentityFile ~/.ssh/secret\n\n\
            host = \"build\"\n\tPort=2222\n\
            Host *.lab !old.lab web?\n  User lab\n\
            Host a.lab old.lab\n\
            Host github.com\n  User me\n  HostName github.com\n\
            Host work\n  HostName github.com\n\
            Host forge\n  User git\n\
            Host -oProxyCommand=x $(id)\n\
            Match host gpu exec \"x\"\n  User never\n\
            Host *\n  User fallback # not this\n  HostName %h.example.com\n";
        let hosts = ssh_hosts(cfg, &mut |_| vec![]);
        assert_eq!(
            names(&hosts),
            ["gpu-box", "gpu", "build", "a.lab", "old.lab"]
        );
        assert_eq!(hosts[0].at(), "alek@10.0.0.5");
        assert_eq!(hosts[2].at(), "fallback@build.example.com:2222");
        assert_eq!(hosts[3].user.as_deref(), Some("lab"));
        assert_eq!(hosts[4].user.as_deref(), Some("fallback"));
        assert!(!format!("{hosts:?}").contains("secret"));
    }

    #[test]
    fn includes_are_followed() {
        let mut asked = Vec::new();
        let hosts = ssh_hosts(
            "Include config.d/* \"other file\"\nHost last\n  Port 23\n",
            &mut |p| {
                asked.push(p.to_string());
                match p {
                    "config.d/*" => vec!["Host one\n User a".into(), "Host two".into()],
                    // Includes itself: that has to end.
                    _ => vec!["Include again\nHost three".into()],
                }
            },
        );
        assert_eq!(names(&hosts), ["one", "two", "three", "last"]);
        assert_eq!(hosts[1].user, None, "a Host ends with its file");
        assert_eq!(asked[..2], ["config.d/*", "other file"]);
        assert!(asked.len() < 30);
        // Settings after an Include still belong to the Host around it.
        let hosts = ssh_hosts("Host a\nInclude x\nUser me\n", &mut |_| {
            vec!["Host b\nUser b".into()]
        });
        assert_eq!(hosts[0].at(), "me@a");
        assert_eq!(hosts[1].at(), "b@b");
    }

    #[test]
    fn names_for_boxes() {
        for (dest, want) in [
            ("gpu-box", "gpu-box"),
            ("alek@GPU_Box.local", "gpu-box"),
            ("cafe.example.com", "cafe"),
            ("ssh://root@10.0.0.5:2222", "10-0-0-5"),
            ("me@[2001:db8::1]", "2001-db8-1"),
            ("_", "box"),
        ] {
            let n = box_name_for(dest, &[]);
            assert_eq!(n, want);
            crate::remote::validate_box_name(&n).unwrap();
        }
        let taken = ["a".to_string(), "a-2".to_string()];
        assert_eq!(box_name_for("a", &taken), "a-3");
        let long = box_name_for(&"x".repeat(80), &["x".repeat(29)]);
        crate::remote::validate_box_name(&long).unwrap();
    }

    /// As `ssh -v` on Windows printed it, shortened.
    const HELLO: &str = "OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2\n\
        debug1: Connecting to 127.0.0.1 [127.0.0.1] port 2229.\n\
        debug1: Connection established.\n";
    const KEY: &str = "debug1: Remote protocol version 2.0, remote software version OpenSSH_10.6\n\
        debug1: Server host key: ssh-ed25519 SHA256:nnrM3yN3XFnhKHyt3V3T867NIsDT3dNV0YwPFW2Db9s\n";
    const KNOWN: &str =
        "debug1: Host '[127.0.0.1]:2229' is known and matches the ED25519 host key.\n";

    #[test]
    fn steps_tick_off_from_the_debug_output() {
        let all = format!("{HELLO}{KEY}{KNOWN}Authenticated to 127.0.0.1 using \"publickey\".\n");
        let got: Vec<_> = all.lines().filter_map(passed).collect();
        assert_eq!(got, [Step::Reach, Step::HostKey, Step::SignIn]);
    }

    #[test]
    fn plain_causes() {
        let t = |s: &str| explain(s, "Alek");
        let e = t("ssh: Could not resolve hostname box.invalid: No such host is known. ");
        assert_eq!((e.step, e.fix), (Step::Reach, Fix::Retry));
        assert!(e.title.contains("box.invalid"));

        // Windows says "established" first.
        let e = t(&format!(
            "{HELLO}banner exchange: Connection to UNKNOWN port -1: Connection refused"
        ));
        assert_eq!(e.step, Step::Reach);
        assert!(e.title.contains("ssh isn't running"));

        for s in [
            "ssh: connect to host 10.255.255.1 port 22: Connection timed out",
            "ssh: connect to host x port 22: Operation timed out",
            "timed out after 30s",
        ] {
            assert_eq!(t(s).title, "The box doesn't answer");
        }
        let quiet = t(&format!("{HELLO}{KEY}{KNOWN}timed out after 30s"));
        assert_eq!(quiet.title, "The box stopped answering");
        assert_eq!(quiet.step, Step::SignIn);
        assert!(
            t("ssh: connect to host x port 22: No route to host")
                .title
                .contains("no way")
        );
        assert_eq!(
            t("Connection closed by 1.2.3.4 port 22").title,
            "The box hung up"
        );
        let e = t("debug1: x\nssh: something new\ndebug1: y");
        assert_eq!(e.text, "ssh: something new");
        assert_eq!(t("").text, "It gave no reason.");
    }

    #[test]
    fn unknown_and_changed_host_keys_are_not_the_same() {
        let e = explain(&format!("{HELLO}{KEY}Host key verification failed."), "a");
        assert_eq!((e.step, e.fix), (Step::HostKey, Fix::Trust));
        assert_eq!(
            e.fingerprint.as_deref(),
            Some("SHA256:nnrM3yN3XFnhKHyt3V3T867NIsDT3dNV0YwPFW2Db9s")
        );
        assert_eq!(
            e.command.as_deref(),
            Some("ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub")
        );
        // Without -v there is no key to show, so none to trust.
        let e = explain("Host key verification failed.", "a");
        assert_eq!((e.fix, e.fingerprint), (Fix::SignIn, None));

        let e = explain(
            &format!(
                "{HELLO}{KEY}@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n\
                 Host key verification failed."
            ),
            "a",
        );
        assert_eq!(e.fix, Fix::Stop);
        assert_eq!((e.fingerprint, e.command), (None, None));
    }

    #[test]
    fn a_refused_key_and_a_locked_one() {
        let no = "debug1: No more authentication methods to try.\n\
            alek@127.0.0.1: Permission denied (publickey,keyboard-interactive).";
        let e = explain(&format!("{HELLO}{KEY}{KNOWN}{no}"), "a");
        assert_eq!((e.step, e.fix), (Step::SignIn, Fix::SignIn));
        let e = explain(
            &format!(
                "{HELLO}{KEY}{KNOWN}debug1: Server accepts key: C:/Users/A B/.ssh/id ED25519 SHA256:wjo explicit\n{no}"
            ),
            "a",
        );
        assert_eq!(e.title, "Your key has a passphrase");
        assert_eq!(
            e.command.as_deref(),
            Some("ssh-add \"C:/Users/A B/.ssh/id\"")
        );
    }

    #[test]
    fn a_key_others_can_read() {
        let win = "debug1: Server accepts key: C:/k/id ED25519 SHA256:wjo explicit\n\
            Bad permissions. Try removing permissions for user: PC\\\\CodexSandboxUsers (S-1-5-21-17-1003) on file C:/k/id.\n\
            @         WARNING: UNPROTECTED PRIVATE KEY FILE!          @\n\
            Permissions for 'C:/k/id' are too open.\n\
            Load key \"C:/k/id\": bad permissions\n\
            alek@127.0.0.1: Permission denied (publickey).";
        let e = explain(win, "Alek");
        assert!(e.title.starts_with("Codex can read your ssh key"));
        assert_eq!(
            e.command.as_deref(),
            Some(
                "icacls \"C:/k/id\" /inheritance:r /grant:r \"Alek:F\" \"*S-1-5-18:F\" /remove \"*S-1-5-21-17-1003\""
            )
        );
        let e = explain(
            "Permissions 0644 for '/home/a/.ssh/id' are too open.\nroot@h: Permission denied (publickey).",
            "a",
        );
        assert_eq!(e.command.as_deref(), Some("chmod 600 \"/home/a/.ssh/id\""));
        let e = explain("Bad owner or permissions on /home/a/.ssh/config", "a");
        assert_eq!(e.step, Step::Reach);
        assert_eq!(
            e.command.as_deref(),
            Some("chmod 600 \"/home/a/.ssh/config\"")
        );
    }

    #[test]
    fn a_newer_fix_is_a_plain_retry() {
        let t: Trouble = serde_json::from_str(r#"{"title":"x","fix":"teleport"}"#).unwrap();
        assert_eq!(t.fix, Fix::Retry);
    }
}
