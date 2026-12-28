//! Ports on boxes: the script that lists them, what its lines mean, and what
//! to call the program behind a port. No I/O; the daemon does the rest.
//!
//! Everything a box prints is untrusted: it is parsed into numbers and
//! addresses, or goes through [`printable`].

use std::fmt;
use std::net::Ipv4Addr;

use crate::remote::printable;

/// Printed once by [`port_watch_script`] when the box is a WSL distro.
pub const WSL_BOX: &str = "box-is-wsl";

/// Printed by [`port_watch_script`] after each full scan.
pub const SCAN_END: &str = "scan-end";

/// The longest [`PortOwner::command`].
const MAX_COMMAND: usize = 40;

/// A loop for the box that prints the TCP ports its user is listening on,
/// every 3 seconds until nobody reads it any more:
///
/// - `port\t<address>\t<socket inode>` for each, then
/// - `proc\t<inode>\t<pid>\t<cwd>\t<arguments, 0x1f between them>` for each,
///   only when the list changed (looking through `/proc/*/fd` costs more),
/// - and [`SCAN_END`].
///
/// Linux has the ports in `/proc/net/tcp` (state `0A` is LISTEN, field 8 the
/// owner, field 10 the inode). macOS needs `lsof`; there it prints no `proc`.
pub fn port_watch_script() -> &'static str {
    r#"u=$(id -u)
grep -qi microsoft /proc/version 2>/dev/null && echo box-is-wsl
was=
while :; do
if [ -r /proc/net/tcp ]; then
now=$(awk -v u="$u" '$4 == "0A" && $8 == u { print "port\t" $2 "\t" $10 }' /proc/net/tcp /proc/net/tcp6 2>/dev/null)
[ -z "$now" ] || printf '%s\n' "$now"
if [ "$now" != "$was" ]; then
was=$now
{ printf '%s\n' "$now"; ls -l /proc/[0-9]*/fd 2>/dev/null; } | awk '
$1 == "port" { want["socket:[" $3 "]"] = $3; next }
/^\/proc\/[0-9]+\/fd:$/ { split($0, d, "/"); pid = d[3] + 0; next }
$NF in want { i = want[$NF]; if (!(i in own) || pid < own[i]) own[i] = pid }
END { for (i in own) print i, own[i] }' |
while read -r i p; do
printf 'proc\t%s\t%s\t%s\t%s\n' "$i" "$p" \
"$(readlink "/proc/$p/cwd" 2>/dev/null | tr -d '\001-\037')" \
"$(head -c 2000 "/proc/$p/cmdline" 2>/dev/null | tr '\001-\037' ' ' | tr '\000' '\037')"
done
fi
else
PATH="$PATH:/usr/sbin" lsof -nP -a -u "$u" -iTCP -sTCP:LISTEN -Fn 2>/dev/null |
while read -r l; do case "$l" in n*) printf 'port\t%s\n' "${l#n}";; esac; done
fi
echo scan-end || exit 0
sleep 3
done"#
}

/// Where on the box a server answers: what a forward connects to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reach {
    /// An IPv4 loopback address (`127.0.0.1` for a server on every address).
    V4(Ipv4Addr),
    /// Whatever `localhost` means there.
    #[default]
    Localhost,
    /// Only `::1`. Many boxes know `localhost` as `127.0.0.1` alone, so the
    /// address has to be said.
    V6,
}

impl Reach {
    fn rank(self) -> u8 {
        match self {
            Self::V4(Ipv4Addr::LOCALHOST) => 0,
            Self::Localhost => 1,
            Self::V6 => 2,
            Self::V4(_) => 3,
        }
    }

    /// Which to use when a port is open on several addresses.
    pub fn better_than(self, other: Self) -> bool {
        self.rank() < other.rank()
    }
}

/// As the host in `ssh -L`.
impl fmt::Display for Reach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V4(a) => write!(f, "{a}"),
            Self::Localhost => f.write_str("localhost"),
            Self::V6 => f.write_str("[::1]"),
        }
    }
}

/// A port something on the box listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listening {
    pub port: u16,
    pub reach: Reach,
    /// The socket's inode, to find its [`PortOwner`]. 0 when not known.
    pub inode: u64,
}

/// The port in a line from [`port_watch_script`], if the box itself reaches
/// it: listening on loopback or on every address. Understands `/proc/net/tcp`
/// hex (`0100007F:0BB8`) and lsof (`*:3000`, `[::1]:3000`).
pub fn listening_port(line: &str) -> Option<Listening> {
    let mut parts = line.trim().strip_prefix("port\t")?.split('\t');
    let (addr, port) = parts.next()?.rsplit_once(':')?;
    let inode = parts.next().and_then(|i| i.parse().ok()).unwrap_or(0);
    let hex = matches!(addr.len(), 8 | 32) && addr.bytes().all(|b| b.is_ascii_hexdigit());
    let port = if hex {
        u16::from_str_radix(port, 16).ok()?
    } else {
        port.parse().ok()?
    };
    let v4 = |a: Ipv4Addr| {
        if a.is_unspecified() {
            Some(Reach::V4(Ipv4Addr::LOCALHOST))
        } else {
            a.is_loopback().then_some(Reach::V4(a))
        }
    };
    // The kernel prints each 32-bit word with its bytes reversed.
    let word = |s: &str| {
        let n = u32::from_str_radix(s, 16).ok()?;
        Some(Ipv4Addr::from(n.swap_bytes()))
    };
    let reach = if hex && addr.len() == 8 {
        v4(word(addr)?)?
    } else if hex {
        if addr.bytes().all(|b| b == b'0') {
            Reach::Localhost
        } else if addr == "00000000000000000000000001000000" {
            Reach::V6
        } else if addr[..24].eq_ignore_ascii_case("0000000000000000FFFF0000") {
            v4(word(&addr[24..])?)?
        } else {
            return None;
        }
    } else {
        match addr {
            // lsof says `*` for IPv4 and IPv6 alike.
            "*" | "[::]" => Reach::Localhost,
            "[::1]" => Reach::V6,
            a => v4(a.parse().ok()?)?,
        }
    };
    (port != 0).then_some(Listening { port, reach, inode })
}

/// The process behind a listening socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortOwner {
    pub pid: u32,
    /// Its folder on the box; empty when it can't be read.
    pub cwd: String,
    /// Short, for people: `vite`, `python -m http.server`.
    pub command: Option<String>,
}

/// The socket inode and its process, from a `proc` line of
/// [`port_watch_script`].
pub fn port_owner(line: &str) -> Option<(u64, PortOwner)> {
    let mut f = line.strip_prefix("proc\t")?.splitn(4, '\t');
    let inode = f.next()?.parse().ok().filter(|i| *i != 0)?;
    let pid = f.next()?.parse().ok()?;
    let cwd = printable(f.next()?, 1024);
    let args: Vec<&str> = f.next()?.split('\u{1f}').collect();
    let command = short_command(&args);
    Some((inode, PortOwner { pid, cwd, command }))
}

fn base(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// `dev`, `run`, `serve`: a word that says what a program does. Not a value,
/// which could be long or private.
fn is_verb(s: &str) -> bool {
    s.len() <= 20
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b"-_:".contains(&b))
}

/// The name of a script: `vite` for `node_modules/vite/bin/vite.js`, but
/// `server.js` for the user's own file.
fn script_name(path: &str) -> String {
    let file = base(path);
    let inside = match path.rsplit_once("node_modules/") {
        Some((_, inside)) if !inside.starts_with(".bin/") => inside,
        _ => return file.to_string(),
    };
    let stem = file.split('.').next().unwrap_or(file);
    let says_nothing = matches!(
        stem,
        "" | "cli" | "index" | "main" | "bin" | "server" | "run" | "start"
    );
    if !says_nothing {
        return stem.to_string();
    }
    let mut parts = inside.split('/');
    match (parts.next().unwrap_or(stem), parts.next()) {
        (scope, Some(name)) if scope.starts_with('@') => format!("{scope}/{name}"),
        (name, _) => name.to_string(),
    }
}

/// What to call a process, from its arguments. Options and values are left
/// out: they are long, and may hold a password.
fn short_command(args: &[&str]) -> Option<String> {
    let args: Vec<&str> = args
        .iter()
        .map(|a| a.trim())
        .filter(|a| !a.is_empty())
        .collect();
    let (first, rest) = args.split_first()?;
    // A program can set its own title: "next-server (v15.1)", "nginx: master".
    let program = if first.starts_with('/') {
        base(first)
    } else {
        base(first.split(' ').next().unwrap_or(first))
    }
    .trim_end_matches(':')
    .trim_start_matches('-');
    let kind = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let runner = matches!(
        kind,
        "node" | "nodejs" | "bun" | "deno" | "python" | "ruby" | "perl" | "php" | "java"
    );
    let shell = matches!(kind, "sh" | "bash" | "zsh" | "dash");
    if !(runner || shell) {
        return match rest.first().filter(|a| is_verb(a)) {
            Some(v) => cap(&format!("{program} {v}")),
            None => cap(program),
        };
    }
    let mut it = rest.iter();
    let script = loop {
        match it.next().copied() {
            // Only options: a prompt, or code from somewhere else.
            None => return cap(program),
            Some("-m") if kind == "python" => {
                let module = it.next().copied().unwrap_or("");
                return cap(&format!("{program} -m {module}"));
            }
            // Code on the command line, or PHP's own server.
            Some("-c" | "-e" | "-p" | "--eval" | "--print" | "-S") => return cap(program),
            // Options with a value.
            Some(
                "-r" | "--require" | "--import" | "--loader" | "-cp" | "-classpath" | "-I" | "-W"
                | "-X" | "-t",
            ) => {
                it.next();
            }
            Some(a) if a.starts_with('-') => {}
            Some(a) => break a,
        }
    };
    let name = script_name(script);
    // An installed command stands on its own; a file needs its runner.
    let tool = script.contains("node_modules/") || script.contains("/bin/");
    match it.next().filter(|a| tool && is_verb(a)) {
        Some(v) => cap(&format!("{name} {v}")),
        None if tool || shell => cap(&name),
        None => cap(&format!("{program} {name}")),
    }
}

fn cap(s: &str) -> Option<String> {
    let s = printable(s, MAX_COMMAND);
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// The project `cwd` is in, from `(name, path)`: the one with the longest path
/// that contains it. A crew's worker runs in Mellifer's own folder for the
/// crew, so there it is the crew's name.
pub fn project_of<'a>(
    cwd: &str,
    projects: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<String> {
    let inside = |dir: &str| {
        cwd.strip_prefix(dir.trim_end_matches('/'))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let best = projects
        .into_iter()
        .filter(|(_, path)| path.starts_with('/') && inside(path))
        .max_by_key(|(_, path)| path.trim_end_matches('/').len());
    if let Some((name, _)) = best {
        return Some(name.to_string());
    }
    let (_, rest) = cwd.split_once("/.mellifer/worktrees/")?;
    let (id, name) = rest.split('/').next()?.split_once('-')?;
    let ok = id.parse::<u32>().is_ok()
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    ok.then(|| name.to_string())
}

/// Whether `command` lets people sign in over ssh.
pub fn is_ssh(command: &str) -> bool {
    let program = command.split(' ').next().unwrap_or_default();
    matches!(program, "sshd" | "sshd-session" | "dropbear")
}

/// Whether a browser could open it. Databases, queues and debuggers can't.
/// Known by port and program: asking the server would leave a request in its
/// log, or start its first build.
pub fn is_web(port: u16, command: Option<&str>) -> bool {
    let program = command
        .and_then(|c| c.split(' ').next())
        .unwrap_or_default();
    let known_port = matches!(
        port,
        1433 | 1521 | 2181 | 3306 | 4222 | 5432 | 5433 | 5672 | 6379 | 6380 | 9042 | 9092
            | 9229..=9240 | 11211 | 26379 | 27017..=27019
    );
    let known_program = matches!(
        program,
        "postgres"
            | "redis-server"
            | "valkey-server"
            | "mysqld"
            | "mariadbd"
            | "mongod"
            | "memcached"
            | "nats-server"
            | "ssh"
            | "sshd"
            | "gpg-agent"
    );
    !known_port && !known_program
}

#[cfg(test)]
mod tests {
    use super::*;

    const LO: Reach = Reach::V4(Ipv4Addr::LOCALHOST);

    #[test]
    fn listening_ports() {
        let other = Reach::V4(Ipv4Addr::new(127, 0, 0, 2));
        for (line, want) in [
            ("port\t0100007F:0BB8", Some((3000, LO))),
            ("port\t00000000:1F90\t77", Some((8080, LO))),
            ("port\t0200007F:0BB8", Some((3000, other))),
            (
                "port\t00000000000000000000000000000000:1435",
                Some((5173, Reach::Localhost)),
            ),
            (
                "port\t00000000000000000000000001000000:1435",
                Some((5173, Reach::V6)),
            ),
            (
                "port\t0000000000000000FFFF00000100007F:1435",
                Some((5173, LO)),
            ),
            ("port\t0A01A8C0:0BB8", None), // one LAN address only
            ("port\t*:3000", Some((3000, Reach::Localhost))),
            ("port\t127.0.0.1:3000", Some((3000, LO))),
            ("port\t[::1]:3000", Some((3000, Reach::V6))),
            ("port\t[fe80::1]:3000", None),
            ("port\t192.168.1.4:3000", None),
            ("port\t*:0", None),
            ("port\t*:99999", None),
            ("motd: welcome :3000", None),
            ("port\t", None),
        ] {
            let got = listening_port(line).map(|l| (l.port, l.reach));
            assert_eq!(got, want, "{line:?}");
        }
        let l = listening_port("port\t00000000:1F90\t77").unwrap();
        assert_eq!(l.inode, 77);
        assert!(port_watch_script().contains(SCAN_END));
        assert!(port_watch_script().contains(WSL_BOX));
    }

    #[test]
    fn a_port_on_ipv6_only_is_reached_there() {
        assert_eq!(Reach::V6.to_string(), "[::1]");
        assert_eq!(LO.to_string(), "127.0.0.1");
        assert_eq!(Reach::default().to_string(), "localhost");
        // Open on both: IPv4 first.
        assert!(LO.better_than(Reach::V6) && !Reach::V6.better_than(LO));
        assert!(!LO.better_than(LO));
    }

    #[test]
    fn commands_are_short() {
        let cmd = |line: &str| {
            let args: Vec<&str> = line.split('|').collect();
            short_command(&args).unwrap_or_default()
        };
        for (args, want) in [
            ("node|/w/shop/node_modules/.bin/vite|--port|3000", "vite"),
            (
                "/usr/bin/node|/w/node_modules/vite/bin/vite.js|dev",
                "vite dev",
            ),
            ("node|/w/node_modules/next/dist/bin/next|dev", "next dev"),
            (
                "node|/w/node_modules/@nestjs/cli/bin/cli.js|start",
                "@nestjs/cli start",
            ),
            ("next-server (v15.1.0)||||", "next-server"),
            ("node|--import|tsx|src/server.ts", "node server.ts"),
            ("node|server.js|--token|hunter2", "node server.js"),
            ("python|-m|http.server|8000", "python -m http.server"),
            ("/usr/bin/python3.12|-u|/w/.venv/bin/uvicorn|A:b", "uvicorn"),
            ("python3|manage.py|runserver", "python3 manage.py"),
            ("python3|-c|import secrets", "python3"),
            ("/w/target/debug/api", "api"),
            ("hugo|server|-D", "hugo server"),
            ("tool|S3CRET", "tool"),
            ("java|-jar|build/app.jar", "java app.jar"),
            ("nginx: master process /usr/sbin/nginx", "nginx"),
            ("/home/u/My Apps/serve", "serve"),
            ("bash|./dev.sh", "dev.sh"),
            ("", ""),
        ] {
            assert_eq!(cmd(args), want, "{args}");
        }
        assert_eq!(cmd(&"x".repeat(500)).len(), MAX_COMMAND);
    }

    #[test]
    fn owners() {
        let line = "proc\t77\t1234\t/w/shop\tnode\u{1f}/w/node_modules/.bin/vite";
        let (i, o) = port_owner(line).unwrap();
        assert_eq!((i, o.pid, o.cwd.as_str()), (77, 1234, "/w/shop"));
        assert_eq!(o.command.as_deref(), Some("vite"));
        // Nothing a terminal would act on gets through.
        let (_, o) = port_owner("proc\t1\t2\t/w\u{1b}[2J\t/x/a\u{1b}]0;t\u{7}b").unwrap();
        assert!(!o.cwd.chars().any(char::is_control));
        assert!(!o.command.unwrap().chars().any(char::is_control));
        for bad in [
            "proc\t0\t1\t/w\tx",
            "proc\t1\t-2\t/w\tx",
            "proc\t1\t2",
            "port\t1",
        ] {
            assert_eq!(port_owner(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn projects_by_folder() {
        let all = [("shop", "/w/shop"), ("api", "/w/shop/api/"), ("w2", "/w2")];
        let of = |cwd: &str| project_of(cwd, all);
        assert_eq!(of("/w/shop").as_deref(), Some("shop"));
        assert_eq!(of("/w/shop/web").as_deref(), Some("shop"));
        assert_eq!(of("/w/shop/api/src").as_deref(), Some("api"));
        assert_eq!(of("/w/shopping"), None);
        assert_eq!(of(""), None);
        assert_eq!(
            of("/home/u/.mellifer/worktrees/3-my-web/mellifer-7-fix/app").as_deref(),
            Some("my-web")
        );
        assert_eq!(of("/home/u/.mellifer/worktrees/x"), None);
    }

    #[test]
    fn databases_are_not_web() {
        assert!(is_web(3000, Some("vite dev")) && is_web(8080, None));
        assert!(!is_web(5432, None) && !is_web(9229, Some("node server.js")));
        assert!(!is_web(7000, Some("redis-server")));
    }

    /// The script against this machine's own /proc.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_script_finds_a_real_process() {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let mut child = std::process::Command::new("sh")
            .args(["-c", port_watch_script()])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let lines: Vec<String> = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .take_while(|l| l != SCAN_END)
            .collect();
        let _ = child.kill();
        let _ = child.wait();
        let mut ports = lines.iter().filter_map(|l| listening_port(l));
        let found = ports.find(|l| l.port == port).unwrap();
        let mut owners = lines.iter().filter_map(|l| port_owner(l));
        let owner = owners.find(|(i, _)| *i == found.inode).unwrap().1;
        assert_eq!(owner.pid, std::process::id());
        let here = std::env::current_dir().unwrap();
        assert_eq!(owner.cwd, here.to_string_lossy());
    }
}
