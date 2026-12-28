//! Putting Mellifer's service on a box: the program for its kind of Linux
//! goes over the user's own ssh, and puts itself in place there
//! (`there::manage`). Doing it again brings the newer one.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use mellifer_core::BoxHost;
use mellifer_core::remote::{REMOTE_PATH, printable, sh_c, shell_quote};
use mellifer_keep::link::helper_dir;
use sha2::{Digest, Sha256};

use super::FOLDER;
use super::there::{Hello, SAYS};
use crate::{Daemon, boxes};

const LOOK: Duration = Duration::from_secs(30);
/// Some 15 MB over a slow line.
const SEND: Duration = Duration::from_secs(20 * 60);
/// It waits for the agents of the one before.
const START: Duration = Duration::from_secs(120);

/// `box/melliferd-<arch>` beside our programs, for what `uname -sm` said.
fn program_for(dir: &Path, uname: &str) -> Option<PathBuf> {
    let arch = match uname.split_whitespace().collect::<Vec<_>>()[..] {
        ["Linux", "x86_64" | "amd64"] => "x86_64",
        ["Linux", "aarch64" | "arm64"] => "aarch64",
        _ => return None,
    };
    Some(dir.join(format!("melliferd-{arch}"))).filter(|p| p.is_file())
}

/// A name for what is in `file`, remembered while the file is the same.
pub fn build_of(file: &Path) -> Option<String> {
    static KNOWN: Mutex<Vec<(PathBuf, u64, SystemTime, String)>> = Mutex::new(Vec::new());
    let m = std::fs::metadata(file).ok()?;
    let (len, at) = (m.len(), m.modified().ok()?);
    let mut known = KNOWN.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(k) = known
        .iter()
        .find(|k| k.0 == file && k.1 == len && k.2 == at)
    {
        return Some(k.3.clone());
    }
    let sum = Sha256::digest(std::fs::read(file).ok()?);
    let name: String = sum[..8].iter().map(|b| format!("{b:02x}")).collect();
    known.retain(|k| k.0 != file);
    known.push((file.into(), len, at, name.clone()));
    Some(name)
}

/// Whether we bring another service than `hello`.
pub fn is_old(hello: &Hello) -> bool {
    let ours = ["x86_64", "aarch64"].map(|a| helper_dir().join(format!("melliferd-{a}")));
    let mut ours = ours.iter().filter_map(|f| build_of(f)).peekable();
    ours.peek().is_some() && !ours.any(|b| b == hello.build)
}

/// What a script on the box said, or why it didn't work.
fn said(o: boxes::Out) -> Result<String, String> {
    match (o.ok(), o.code) {
        (true, _) => Ok(o.stdout),
        // ssh itself.
        (_, Some(255)) => Err(crate::connect::explained(&o.stderr).title),
        _ => Err(o.why()),
    }
}

/// Put the service on `host` and start it. `tell` hears what happens.
pub async fn run(d: &Daemon, host: &BoxHost, tell: impl Fn(&str)) -> Result<Hello, String> {
    boxes::checked(host).map_err(|e| e.to_string())?;
    tell("Looking at the box");
    let look = format!("uname -sm; ls \"$HOME/{FOLDER}/bin\" 2>/dev/null; true");
    let look = said(boxes::ssh_sh(d, host, &look, LOOK).await)?;
    // A greeting may come before it.
    let uname = look.lines().find(|l| {
        let w: Vec<_> = l.split_whitespace().collect();
        w.len() == 2 && ["Linux", "Darwin", "FreeBSD"].contains(&w[0])
    });
    let uname = printable(uname.unwrap_or("this kind of box"), 40);
    let program = program_for(&helper_dir(), &uname)
        .ok_or_else(|| format!("This build of Mellifer brings no service for {uname}"))?;
    let build = build_of(&program).ok_or("Mellifer's service for boxes can't be read")?;
    let name = format!("melliferd-{build}");
    if !look.lines().any(|l| l.trim() == name) {
        tell("Sending Mellifer to the box");
        send(d, host, &program, &name).await?;
    }
    tell("Starting it there");
    // Schedules go by the user's clock, not by that of a server somewhere.
    let zone = iana_time_zone::get_timezone().unwrap_or_default();
    let script = format!(
        "H=\"$HOME/{FOLDER}\"; MELLIFER_HOME=\"$H\" exec \"$H/bin/{name}\" always-on install {}",
        shell_quote(&zone)
    );
    let out = said(boxes::ssh_sh(d, host, &script, START).await)?;
    let hello = out.lines().find_map(|l| l.trim().strip_prefix(SAYS));
    hello
        .and_then(|h| serde_json::from_str(h).ok())
        .ok_or_else(|| "Mellifer there gave no sensible answer".into())
}

/// It gets its name only whole.
async fn send(d: &Daemon, host: &BoxHost, file: &Path, name: &str) -> Result<(), String> {
    let text = |e: std::io::Error| e.to_string();
    let size = std::fs::metadata(file).map_err(text)?.len();
    let script = format!(
        "{REMOTE_PATH}; umask 077; b=\"$HOME/{FOLDER}/bin\"; t=\"$b/.new-$$\"; \
         mkdir -p \"$b\" && cat > \"$t\" && [ \"$(wc -c < \"$t\")\" -eq {size} ] && \
         chmod 700 \"$t\" && mv \"$t\" \"$b/{name}\" || {{ rm -f \"$t\"; \
         echo \"it didn't arrive whole; is the disk full?\" >&2; exit 1; }}"
    );
    let mut c = tokio::process::Command::new(&d.inner.cfg.ssh_bin);
    c.args(["-T", "-o", "ControlPath=none"])
        .args(["-o", "ServerAliveInterval=10"])
        .args(["-o", "ServerAliveCountMax=3"])
        .args(boxes::opts(d))
        .arg(&host.destination)
        .arg("--")
        .arg(sh_c(&script));
    let input = Stdio::from(std::fs::File::open(file).map_err(text)?);
    said(boxes::run(c, input, SEND).await).map(drop)
}

/// End the service there and take its programs away.
pub async fn remove(d: &Daemon, host: &BoxHost) -> Result<(), String> {
    let script = format!(
        "H=\"$HOME/{FOLDER}\"; [ -x \"$H/bin/melliferd\" ] || exit 0; \
         MELLIFER_HOME=\"$H\" exec \"$H/bin/melliferd\" always-on remove"
    );
    said(boxes::ssh_sh(d, host, &script, START).await).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_goes_by_the_box() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("melliferd-x86_64");
        std::fs::write(&f, "one").unwrap();
        assert_eq!(program_for(t.path(), "Linux x86_64\n"), Some(f.clone()));
        assert_eq!(program_for(t.path(), "Linux aarch64"), None, "not brought");
        assert_eq!(program_for(t.path(), "Darwin arm64"), None);
        let one = build_of(&f).unwrap();
        assert_eq!(one.len(), 16);
        assert_eq!(build_of(&f), Some(one.clone()));
        std::fs::write(&f, "another").unwrap();
        assert_ne!(build_of(&f), Some(one));
    }
}
