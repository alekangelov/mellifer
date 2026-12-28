//! The first minutes: which agents are ready, and a folder to try them in.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use mellifer_core::agents::built_in;
use mellifer_core::remote::printable;
use mellifer_core::{How, Project, probe};
use mellifer_protocol::start::{AgentReady, method};
use serde_json::Value;

use crate::api::{R, ok};
use crate::{Daemon, Result, boxes, history};

/// The programs answer in a second or never.
const PATIENCE: Duration = Duration::from_secs(12);

/// The makers' own installers for Windows, as their documentation has them.
const CLAUDE_WINDOWS: &str =
    "powershell -ExecutionPolicy ByPass -c \"irm https://claude.ai/install.ps1 | iex\"";
const CODEX_WINDOWS: &str =
    "powershell -ExecutionPolicy ByPass -c \"irm https://chatgpt.com/codex/install.ps1 | iex\"";

pub(crate) async fn handle(d: &Daemon, m: &str, p: &Value) -> Option<R> {
    Some(match m {
        method::AGENTS => ok(agents(d).await),
        method::SAMPLE => sample(d).await.map_err(Into::into).and_then(ok),
        _ => return history::handle(d, m, p).await,
    })
}

fn install(how: How) -> &'static str {
    match (how, cfg!(windows)) {
        (How::Codex, true) => CODEX_WINDOWS,
        (How::Codex, false) => probe::CODEX_INSTALL,
        (_, true) => CLAUDE_WINDOWS,
        (_, false) => probe::CLAUDE_INSTALL,
    }
}

async fn agents(d: &Daemon) -> Vec<AgentReady> {
    let ask = |how: How, bin: PathBuf| async move {
        let info = built_in().iter().find(|a| a.how == how)?;
        let mut a = AgentReady {
            id: info.id,
            name: info.name.clone(),
            path: None,
            version: None,
            signed_in: None,
            problem: None,
            install: install(how).into(),
        };
        match mellifer_sys::program::installed(&bin) {
            None => return Some(a),
            Some(Err(e)) => {
                a.problem = Some(e.to_string());
                return Some(a);
            }
            Some(Ok(at)) => a.path = Some(at.to_string_lossy().into_owned()),
        }
        let status: &[&str] = match how {
            How::Codex => &["login", "status"],
            _ => &["auth", "status"],
        };
        let (version, signed_in) = tokio::join!(version(&bin), signed_in(&bin, status));
        (a.version, a.signed_in) = (version, signed_in);
        Some(a)
    };
    let cfg = &d.inner.cfg;
    let (a, b) = tokio::join!(
        ask(How::Claude, cfg.claude_bin.clone()),
        ask(How::Codex, cfg.codex_bin.clone())
    );
    [a, b].into_iter().flatten().collect()
}

/// Ask an agent's program about itself. No model is involved, and it runs in
/// an empty folder, so nothing in a project can have a say in it.
pub(crate) async fn ask(bin: &Path, args: &[&str]) -> Option<(i32, String)> {
    let p = mellifer_sys::program::program(bin).ok()?;
    let empty = tempfile::tempdir().ok()?;
    let mut c = tokio::process::Command::new(p.bin);
    c.args(p.first).args(args).current_dir(empty.path());
    for secret in mellifer_sys::OUR_SECRETS {
        c.env_remove(secret);
    }
    let out = boxes::run(c, Stdio::null(), PATIENCE).await;
    Some((out.code?, out.stdout))
}

async fn version(bin: &Path) -> Option<String> {
    let (code, said) = ask(bin, &["--version"]).await?;
    let line = said.lines().map(str::trim).find(|l| !l.is_empty())?;
    // `2.1.211 (Claude Code)`, `codex-cli 0.105.0`: the number is enough.
    let word = line
        .split_whitespace()
        .find(|w| w.starts_with(|c: char| c.is_ascii_digit()));
    (code == 0).then(|| printable(word.unwrap_or(line), 40))
}

/// Only how the program ends is looked at: what it says is about the user.
async fn signed_in(bin: &Path, status: &[&str]) -> Option<bool> {
    // An old one would take the words for a message to its model.
    let mut help = status.to_vec();
    help.push("--help");
    let (_, said) = ask(bin, &help).await?;
    if !said.contains(&status.join(" ")) {
        return None;
    }
    match ask(bin, status).await?.0 {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

// ---- something to try ----

const README: &str = "# Tip jar\n\nA made-up little page to try an agent on. Open `index.html` in a \
                      browser.\n\nNothing here matters: change it, break it, delete it.\n";

/// The total for each person leaves out the tip.
const PAGE: &str = r#"<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>Tip jar</title>
<style>
  body { font: 18px system-ui; max-width: 24em; margin: 4em auto; padding: 0 1em; }
  label { display: block; margin: 1em 0; }
  input { font: inherit; width: 6em; float: right; text-align: right; }
  output { font-weight: 600; }
</style>
<h1>Tip jar</h1>
<label>Bill <input id="bill" type="number" value="80"></label>
<label>Tip in % <input id="tip" type="number" value="10"></label>
<label>People <input id="people" type="number" value="4"></label>
<p>Everybody pays <output id="each"></output></p>
<script>
  const get = id => Number(document.getElementById(id).value);

  function each() {
    const tip = get("bill") * get("tip") / 100;
    return get("bill") / get("people");
  }

  function show() {
    document.getElementById("each").textContent = each().toFixed(2);
  }

  document.addEventListener("input", show);
  show();
</script>
</html>
"#;

fn write_sample(dir: &Path) -> std::io::Result<()> {
    if dir.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("README.md"), README)?;
    std::fs::write(dir.join("index.html"), PAGE)?;
    // Without git it works as well, only with less to look at afterwards.
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=Mellifer",
            "-c",
            "user.email=sample@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "Tip jar",
        ],
    ] {
        if mellifer_worktree::run_git(dir, args).is_err() {
            break;
        }
    }
    Ok(())
}

async fn sample(d: &Daemon) -> Result<Project> {
    let dir = d.inner.cfg.home.join("sample").join("tip-jar");
    let at = dir.clone();
    tokio::task::spawn_blocking(move || write_sample(&at))
        .await
        .map_err(|e| crate::Error::Invalid(e.to_string()))??;
    let p = crate::chats::add_project(d, &dir.to_string_lossy(), None).await?;
    d.wake();
    Ok(p)
}
