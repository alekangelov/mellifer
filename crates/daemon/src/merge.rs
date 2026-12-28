//! Finish a goal: merge its task branches into one goal branch, run the
//! crew's test command as proof, push, and open a PR with the user's own `gh`.
//! Work that conflicts or fails its tests gets one repair run first (see
//! `repair`).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use mellifer_core::{
    Author, BudgetState, Crew, Goal, GoalStatus, Id, Run, RunKind, RunStatus, budget_state,
    goal_branch, is_repair, latest_tries, same_task,
    stop::{CONFLICT_NOTE, PROOF_NOTE},
    usd,
};

use crate::boxes::{MAX_OUTPUT, all_of};
use crate::own;
use crate::repair::{self, Repair, Verdict};
use crate::{Daemon, Result};

const TEST_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const TAIL_LINES: usize = 60;

/// Output of one command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cmd {
    pub ok: bool,
    pub out: String,
}

async fn run(dir: &Path, prog: &Path, args: &[&str], timeout: Duration) -> Cmd {
    let mut c = tokio::process::Command::new(prog);
    c.args(args).current_dir(dir);
    run_cmd(c, prog, timeout).await
}

/// Environment variables the proof command may see. Everything else the
/// daemon inherited (tokens, keys, agent settings) is left out.
#[cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]
const TEST_ENV: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TERM", "TMPDIR",
];

/// macOS sandbox profile for the proof command: no network except
/// loopback; writes only inside the goal worktree (never its `.git` file),
/// temp dirs and /dev; no reads of credential stores under HOME (the test
/// output is published in the PR body).
/// Paths come in as parameters, never spliced into the profile text.
/// Keep the network rules as they are: putting several filters in one
/// `(allow network* …)` rule let outbound connections through on macOS 26.
const TEST_SANDBOX: &str = r#"(version 1)
(allow default)
(deny network*)
(allow network-outbound (remote ip "localhost:*"))
(allow network-bind network-inbound (local ip "localhost:*"))
(deny file-write*)
(allow file-write*
  (subpath (param "WT"))
  (subpath (param "TMP"))
  (subpath "/private/tmp")
  (subpath "/private/var/folders")
  (subpath "/dev"))
(deny file-write* (literal (string-append (param "WT") "/.git")))
(deny file-read* file-write*
  (subpath (string-append (param "HOME") "/.ssh"))
  (subpath (string-append (param "HOME") "/.gnupg"))
  (subpath (string-append (param "HOME") "/.aws"))
  (subpath (string-append (param "HOME") "/.azure"))
  (subpath (string-append (param "HOME") "/.kube"))
  (subpath (string-append (param "HOME") "/.docker"))
  (subpath (string-append (param "HOME") "/.config"))
  (subpath (string-append (param "HOME") "/.mellifer"))
  (subpath (string-append (param "HOME") "/.claude"))
  (subpath (string-append (param "HOME") "/.codex"))
  (subpath (string-append (param "HOME") "/Library/Keychains"))
  (subpath (string-append (param "HOME") "/Library/Application Support"))
  (literal (string-append (param "HOME") "/.gitconfig"))
  (literal (string-append (param "HOME") "/.claude.json"))
  (literal (string-append (param "HOME") "/.netrc"))
  (literal (string-append (param "HOME") "/.npmrc"))
  (literal (string-append (param "HOME") "/.pypirc"))
  (literal (string-append (param "HOME") "/.git-credentials"))
  (literal (string-append (param "HOME") "/.cargo/credentials"))
  (literal (string-append (param "HOME") "/.cargo/credentials.toml")))
"#;

/// The base profile plus `n` extra denied paths, passed as DENY0.. params.
fn profile_with(n: usize) -> String {
    let mut p = TEST_SANDBOX.to_string();
    for i in 0..n {
        p.push_str(&format!(
            "(deny file-read* file-write* (subpath (param \"DENY{i}\")))\n"
        ));
    }
    p
}

/// Hide things that look like credentials before test output is published
/// in a PR body.
pub fn redact(text: &str) -> String {
    const PREFIXES: [&str; 14] = [
        "github_pat_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "sk-ant-",
        "sk-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "ASIA",
        "glpat-",
        "npm_",
    ];
    let tokenish = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut in_key = false;
    for line in text.split_inclusive('\n') {
        if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
            in_key = true;
        }
        if in_key {
            if line.contains("-----END") {
                in_key = false;
                out.push_str("[redacted private key]\n");
            }
            continue;
        }
        let mut rest = line;
        'scan: while !rest.is_empty() {
            // user:password@ in URLs
            if let Some(i) = rest.find("://") {
                let after = &rest[i + 3..];
                let end = after
                    .find(|c: char| c == '/' || c.is_whitespace())
                    .unwrap_or(after.len());
                if let Some(at) = after[..end].rfind('@') {
                    out.push_str(&rest[..i + 3]);
                    out.push_str("[redacted]@");
                    rest = &after[at + 1..];
                    continue 'scan;
                }
            }
            for (i, _) in rest.char_indices() {
                let boundary = i == 0 || !tokenish(rest[..i].chars().next_back().unwrap());
                if !boundary {
                    continue;
                }
                for pre in PREFIXES {
                    if rest[i..].starts_with(pre) {
                        let tail = &rest[i + pre.len()..];
                        let n = tail.find(|c: char| !tokenish(c)).unwrap_or(tail.len());
                        if n >= 12 {
                            out.push_str(&rest[..i]);
                            out.push_str(pre);
                            out.push_str("[redacted]");
                            rest = &tail[n..];
                            continue 'scan;
                        }
                    }
                }
            }
            out.push_str(rest);
            break;
        }
    }
    out
}

/// The crew's test command runs code the agents wrote, so it gets the same
/// limits as a worker: sandboxed, no network, writes confined to the goal
/// worktree, and a scrubbed environment.
///
/// `deny` adds paths it may not read or write at all: the repository's git
/// config (remote URLs can carry tokens) and the daemon's home.
///
/// Windows has no such sandbox: there it runs as the user, like the workers,
/// with the scrubbed environment only. Linux has `linux_test_command`.
#[cfg(not(target_os = "linux"))]
pub fn test_command(wt: &Path, cmd: &str, deny: &[PathBuf]) -> tokio::process::Command {
    #[cfg(windows)]
    {
        let _ = deny;
        windows_test_command(wt, cmd)
    }
    #[cfg(not(windows))]
    test_command_with_env(wt, cmd, deny, |k| std::env::var_os(k), None)
}

/// The same on Linux, in bubblewrap. An error says why this computer can't
/// sandbox it; then it is not run at all.
#[cfg(target_os = "linux")]
fn linux_test_command(
    d: &Daemon,
    repo: &Path,
    wt: &Path,
    cmd: &str,
    deny: &[PathBuf],
) -> std::result::Result<tokio::process::Command, String> {
    let common = mellifer_worktree::common_dir(repo).ok();
    let home = real_home().unwrap_or_else(|| PathBuf::from("/var/empty"));
    let places = mellifer_keep::proof::Places {
        wt,
        home: &home,
        common: common.as_deref(),
        deny,
        empty: &d.inner.cfg.home.join("empty"),
    };
    mellifer_keep::proof::command(&places, cmd).map(Into::into)
}

/// `cmd` in `wt` with what this computer has for a sandbox. An error says why
/// it must not be run here.
pub(crate) fn sandboxed(
    d: &Daemon,
    repo: &Path,
    wt: &Path,
    cmd: &str,
) -> std::result::Result<tokio::process::Command, String> {
    let mut deny = vec![d.inner.cfg.home.clone()];
    if let Ok(common) = mellifer_worktree::common_dir(repo) {
        deny.push(common.join("config"));
    }
    #[cfg(target_os = "linux")]
    return linux_test_command(d, repo, wt, cmd, &deny);
    #[cfg(not(target_os = "linux"))]
    Ok(test_command(wt, cmd, &deny))
}

/// What the test command said about the merged work.
#[derive(Debug, Clone, PartialEq)]
enum Proved {
    /// The crew has no test command.
    NoCommand,
    /// This computer can't run it in a sandbox, so it was not run: why.
    NoSandbox(String),
    Ran(Cmd),
}

async fn prove(d: &Daemon, crew: &Crew, goal: &Goal, wt: &Path) -> Result<Proved> {
    let Some(cmd) = crew.test_cmd.as_deref().filter(|t| !t.trim().is_empty()) else {
        return Ok(Proved::NoCommand);
    };
    let command = match sandboxed(d, &crew.repo, wt, cmd) {
        Ok(c) => c,
        Err(why) => return Ok(Proved::NoSandbox(why)),
    };
    say(
        d,
        goal,
        Author::Crew,
        &format!("Running `{cmd}` on the merged branch…"),
    )?;
    let prog = if cfg!(windows) {
        "cmd"
    } else if cfg!(target_os = "macos") {
        "sandbox-exec"
    } else {
        "bwrap"
    };
    let mut out = run_cmd(command, Path::new(prog), TEST_TIMEOUT).await;
    out.out = redact(&out.out);
    Ok(Proved::Ran(out))
}

/// The user's home as the system knows it: a bogus HOME must not dodge the
/// deny list.
#[cfg_attr(windows, allow(dead_code))]
fn real_home() -> Option<PathBuf> {
    #[cfg(unix)]
    let real = nix::unistd::User::from_uid(nix::unistd::getuid())
        .ok()
        .flatten()
        .map(|u| u.dir);
    #[cfg(not(unix))]
    let real = mellifer_sys::user_home();
    real.or_else(mellifer_sys::user_home)
}

#[cfg(windows)]
fn windows_test_command(wt: &Path, cmd: &str) -> tokio::process::Command {
    const ENV: &[&str] = &[
        "PATH",
        "PATHEXT",
        "SystemRoot",
        "SystemDrive",
        "windir",
        "ComSpec",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "USERNAME",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "CommonProgramFiles",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "OS",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "NVM_HOME",
        "NVM_SYMLINK",
        "JAVA_HOME",
        "GOPATH",
    ];
    let mut c = tokio::process::Command::new("cmd.exe");
    // cmd takes the rest of the line as is, inside one pair of quotes.
    c.raw_arg("/D /S /C \"").raw_arg(cmd).raw_arg("\"");
    c.current_dir(wt).env_clear();
    for k in ENV {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c.env("CI", "1");
    c
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn test_command_with_env(
    wt: &Path,
    cmd: &str,
    deny: &[PathBuf],
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
    home: Option<&Path>,
) -> tokio::process::Command {
    let wt = std::fs::canonicalize(wt).unwrap_or_else(|_| wt.to_path_buf());
    let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    let home = home
        .map(Path::to_path_buf)
        .or_else(real_home)
        .or_else(|| env("HOME").map(std::path::PathBuf::from))
        .unwrap_or_else(|| std::path::PathBuf::from("/var/empty"));
    let home = std::fs::canonicalize(&home).unwrap_or(home);
    let mut c = tokio::process::Command::new("/usr/bin/sandbox-exec");
    c.arg("-D")
        .arg(format!("WT={}", wt.display()))
        .arg("-D")
        .arg(format!("TMP={}", tmp.display()))
        .arg("-D")
        .arg(format!("HOME={}", home.display()))
        .arg("-p")
        .arg(profile_with(deny.len()));
    for (i, p) in deny.iter().enumerate() {
        let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        c.arg("-D").arg(format!("DENY{i}={}", p.display()));
    }
    c.arg("/bin/sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(&wt)
        .env_clear();
    for k in TEST_ENV {
        if let Some(v) = env(k) {
            c.env(k, v);
        }
    }
    c.env("CI", "1");
    c
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[tokio::test]
    async fn test_command_runs_in_the_worktree_and_reports_failure() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a file.txt"), "hello").unwrap();
        let run = |c: &'static str| {
            run_cmd(
                test_command(dir.path(), c, &[]),
                Path::new("cmd"),
                // Only for one that hangs: a busy computer took over 20 s.
                Duration::from_secs(300),
            )
        };
        let ok = run("type \"a file.txt\" && echo ci=%CI%").await;
        assert!(
            ok.ok && ok.out.contains("hello") && ok.out.contains("ci=1"),
            "{}",
            ok.out
        );
        assert!(!run("exit 3").await.ok);
    }
}

/// How long a command that is stopped has to put things back.
const PATIENCE: Duration = Duration::from_secs(5);

#[cfg(test)]
mod limit_tests {
    use super::*;

    /// A test command that hears no Ctrl-C, by itself or under a shell that
    /// is gone before it.
    #[tokio::test]
    async fn nothing_of_a_command_goes_on_after_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("deaf.rs");
        std::fs::write(
            &src,
            r#"
            #[cfg(unix)]
            fn deafen() { unsafe extern "C" { fn signal(n: i32, to: usize) -> usize; } unsafe { signal(2, 1); } }
            #[cfg(windows)]
            fn deafen() {
                #[link(name = "kernel32")]
                unsafe extern "system" { fn SetConsoleCtrlHandler(f: usize, add: i32) -> i32; }
                unsafe { SetConsoleCtrlHandler(0, 1); }
            }
            fn main() {
                deafen();
                for n in 0..1200 {
                    std::fs::write("beat", n.to_string()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }"#,
        )
        .unwrap();
        let exe = dir
            .path()
            .join(format!("deaf{}", std::env::consts::EXE_SUFFIX));
        let mut c = std::process::Command::new("rustc");
        c.arg("--edition=2024").arg(&src).arg("-o").arg(&exe);
        assert!(c.status().unwrap().success());
        let shells: &[&str] = match cfg!(windows) {
            true => &[r".\deaf.exe", r".\deaf.exe & echo over"],
            false => &["./deaf", "./deaf & wait", "./deaf & exit 0"],
        };
        for line in shells {
            let _ = std::fs::remove_file(dir.path().join("beat"));
            let mut c = match cfg!(windows) {
                true => tokio::process::Command::new("cmd"),
                false => tokio::process::Command::new("/bin/sh"),
            };
            c.arg(if cfg!(windows) { "/C" } else { "-c" }).arg(line);
            c.current_dir(dir.path());
            let r = run_cmd(c, Path::new("sh"), Duration::from_secs(4)).await;
            assert!(!r.ok && r.out.contains("timed out"), "{line}: {}", r.out);
            let beat = || std::fs::read_to_string(dir.path().join("beat")).unwrap();
            // A busy disk may still hold its last write. It goes on for a
            // minute if nobody ends it.
            let mut quiet = false;
            for _ in 0..10 {
                let then = beat();
                tokio::time::sleep(Duration::from_secs(1)).await;
                quiet = beat() == then;
                if quiet {
                    break;
                }
            }
            assert!(quiet, "{line}");
        }
    }
}

async fn run_cmd(mut cmd: tokio::process::Command, prog: &Path, timeout: Duration) -> Cmd {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    mellifer_sys::isolate(cmd.as_std_mut());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Cmd {
                ok: false,
                out: format!("could not run {}: {e}", prog.display()),
            };
        }
    };
    let pid = child.id();
    // Agents write the tests: one that never stops talking must not fill the
    // memory all agents share.
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let end = async {
        tokio::try_join!(
            all_of(out, MAX_OUTPUT),
            all_of(err, MAX_OUTPUT),
            child.wait()
        )
    };
    let end = tokio::time::timeout(timeout, end).await;
    if !matches!(end, Ok(Ok(_)))
        && let Some(pid) = pid
    {
        let _ = mellifer_sys::interrupt_group(pid);
        let _ = tokio::time::timeout(PATIENCE, child.wait()).await;
        // Whatever hears no Ctrl-C, or was started by something that is gone.
        let _ = tokio::task::spawn_blocking(move || mellifer_sys::end_group(pid)).await;
    }
    match end {
        Ok(Ok((out, err, status))) => {
            let mut out = String::from_utf8_lossy(&out).into_owned();
            out.push_str(&String::from_utf8_lossy(&err));
            Cmd {
                ok: status.success(),
                out,
            }
        }
        Ok(Err(e)) => Cmd {
            ok: false,
            out: e.to_string(),
        },
        Err(_) => Cmd {
            ok: false,
            out: format!("timed out after {} minutes", timeout.as_secs() / 60),
        },
    }
}

async fn git(dir: &Path, args: &[&str]) -> Cmd {
    run(dir, Path::new("git"), args, Duration::from_secs(300)).await
}

/// git in the goal worktree, which agent-written tests have run in: no hooks
/// or fsmonitor. Call `mellifer_worktree::verify_linked` first.
async fn git_wt(dir: &Path, args: &[&str]) -> Cmd {
    let all: Vec<&str> = mellifer_worktree::HARDENED
        .iter()
        .copied()
        .chain(args.iter().copied())
        .collect();
    git(dir, &all).await
}

fn tail(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.trim_end().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Everything the PR body needs.
#[derive(Debug, Clone)]
pub struct Proof {
    pub goal: Goal,
    pub tasks: Vec<Run>,
    /// Repair runs, oldest first.
    pub repairs: Vec<Run>,
    /// Why failing tests got no (further) repair, as a sentence.
    pub no_repair: Option<String>,
    pub lead_cost: f64,
    pub test_cmd: Option<String>,
    pub tests: Option<Cmd>,
    /// There is a test command, but this computer has no sandbox to run it in: why.
    pub unproved: Option<String>,
    pub diff_stat: String,
    pub total_cost: f64,
}

/// The pull request body: goal, done-when, plan, per-task results and
/// cost, test output, diff stat, total cost and permission denials.
pub fn pr_body(p: &Proof) -> String {
    let g = &p.goal;
    let mut b = format!("## Goal #{}\n\n{}\n", g.id, g.text);
    if let Some(d) = &g.done_when {
        b.push_str(&format!("\n**Done when:** {d}\n"));
    }
    if let Some(s) = &g.plan_summary {
        b.push_str(&format!("\n## Plan\n\n{s}\n"));
    }
    b.push_str("\n## Tasks\n\n| # | Task | Result | Cost |\n|---|---|---|---|\n");
    for t in &p.tasks {
        let summary = t
            .result_text
            .as_deref()
            .unwrap_or("")
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .replace('|', "\\|");
        let summary: String = summary.chars().take(140).collect();
        b.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            t.id,
            t.title.replace('|', "\\|"),
            summary,
            usd(t.cost_usd)
        ));
    }
    if !p.repairs.is_empty() || p.no_repair.is_some() {
        b.push_str("\n## Repair\n\n");
        if !p.repairs.is_empty() {
            b.push_str(
                "Together the tasks conflicted or failed the tests, so an agent repaired the \
                 merged work. Look at these places with care.\n\n",
            );
        }
        for t in &p.repairs {
            let text = redact(
                t.error
                    .as_deref()
                    .or(t.result_text.as_deref())
                    .unwrap_or(""),
            );
            let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            let line: String = line.chars().take(140).collect();
            b.push_str(&format!(
                "- run {} {}, {}: {line}\n",
                t.id,
                t.status,
                usd(t.cost_usd)
            ));
        }
        if let Some(why) = &p.no_repair {
            b.push_str(&format!("\n{why}\n"));
        }
    }
    b.push_str("\n## Proof\n\n");
    match (&p.test_cmd, &p.tests) {
        (Some(cmd), None) if p.unproved.is_some() => b.push_str(&format!(
            "**Not proved.** `{cmd}` was not run, because it only runs in a sandbox: {}.\n",
            p.unproved.as_deref().unwrap_or_default()
        )),
        (Some(cmd), Some(t)) => {
            b.push_str(&format!(
                "`{cmd}` {}\n\n```\n{}\n```\n",
                if t.ok { "passed ✅" } else { "**failed** ❌" },
                tail(&t.out, TAIL_LINES)
            ));
        }
        _ => b.push_str("No test command is set for this crew, so nothing was run.\n"),
    }
    if !p.diff_stat.trim().is_empty() {
        b.push_str(&format!(
            "\n## Diff\n\n```\n{}\n```\n",
            p.diff_stat.trim_end()
        ));
    }
    let repair_cost: f64 = p.repairs.iter().map(|r| r.cost_usd).sum();
    let repair_note = if p.repairs.is_empty() {
        String::new()
    } else {
        format!(", {} on repair", usd(repair_cost))
    };
    b.push_str(&format!(
        "\n## Cost\n\n{} total ({} planning, {} across {} task run(s){repair_note}).\n",
        usd(p.total_cost),
        usd(p.lead_cost),
        usd(p.total_cost - p.lead_cost - repair_cost),
        p.tasks.len()
    ));
    let denials: Vec<String> = p
        .tasks
        .iter()
        .chain(&p.repairs)
        .flat_map(|t| {
            t.denials
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |d| {
                    let input = d
                        .get("tool_input")
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    let input: String = input.chars().take(120).collect();
                    format!(
                        "- run {}: {} `{}`",
                        t.id,
                        d.get("tool_name").and_then(|v| v.as_str()).unwrap_or("?"),
                        input.replace('`', "'")
                    )
                })
        })
        .collect();
    if !denials.is_empty() {
        b.push_str(&format!(
            "\n## Permission denials\n\n{}\n",
            denials.join("\n")
        ));
    }
    b.push_str("\n---\nOpened by a Mellifer crew. Each task ran in its own worktree.\n");
    b
}

fn say(d: &Daemon, g: &Goal, author: Author, text: &str) -> Result<()> {
    d.db(|s| s.add_checkin(g.crew_id, Some(g.id), author, text))?;
    Ok(())
}

/// The goal stops and the chat says so, both at once: nobody sees one without
/// the other.
fn stopped(d: &Daemon, g: &Goal, note: &str, msg: &str) -> Result<()> {
    d.db(|s| {
        s.set_goal_status(g.id, GoalStatus::Failed, Some(note))?;
        s.add_checkin(g.crew_id, Some(g.id), Author::Lead, msg)
    })?;
    Ok(())
}

async fn fail(d: &Daemon, g: &Goal, why: &str) -> Result<()> {
    let msg = format!("✗ Couldn't finish goal #{}: {why}", g.id);
    stopped(d, g, why, &msg)
}

/// Stop with the finished work kept: `note` begins with what went wrong, and
/// the check-in says where everything is.
async fn stop(
    d: &Daemon,
    g: &Goal,
    kind: &str,
    why: &str,
    detail: &str,
    tasks: &[Run],
    repair: Option<&Run>,
) -> Result<()> {
    let detail = tail(detail, 15);
    let mut msg = format!(
        "✗ Goal #{} stopped: {why}\n{detail}\n\nNothing is lost:",
        g.id
    );
    for t in tasks {
        if let Some(b) = &t.branch {
            msg.push_str(&format!("\n- {} is on branch {b}", t.title));
        }
    }
    if let Some(r) = repair
        && let (Some(b), Some(w)) = (&r.branch, &r.worktree)
    {
        msg.push_str(&format!(
            "\n- the repair is on branch {b}, in {}",
            w.display()
        ));
    }
    msg.push_str(&format!(
        "\n\n/resume #{} goes on from there with one more repair. You can change the files in \
         the repair's folder first.",
        g.id
    ));
    let msg = msg.replace("\n\n\n", "\n\n");
    stopped(d, g, &format!("{kind}{why}\n{detail}"), msg.trim())
}

/// The goal's merged tasks: the succeeded run for each task title, in plan
/// order. Repairs are not tasks.
fn task_runs(runs: &[Run]) -> Vec<Run> {
    latest_tries(runs)
        .into_iter()
        .filter(|r| r.kind == RunKind::Worker && !is_repair(r))
        .filter_map(|t| {
            runs.iter()
                .rev()
                .find(|r| same_task(r, t) && r.status == RunStatus::Succeeded)
                .cloned()
        })
        .collect()
}

/// Commit what somebody changed in a finished run's folder after it ended.
/// True if there was anything; nothing to do if the folder is gone.
fn save_edits(repo: &Path, run: &Run) -> std::result::Result<bool, String> {
    let (Some(b), Some(w)) = (&run.branch, &run.worktree) else {
        return Ok(false);
    };
    mellifer_worktree::restore(w).map_err(|e| e.to_string())?;
    if !w.is_dir() {
        return Ok(false);
    }
    mellifer_worktree::commit_edits(repo, w, b, &edits_message(run)).map_err(|e| e.to_string())
}

fn edits_message(run: &Run) -> String {
    format!("mellifer: later changes in the folder of run #{}", run.id)
}

/// Remove the folder of a merged run, whose branch stays. If anything in it
/// is not part of what was merged, it stays too, and the answer says why.
fn clean_up(repo: &Path, run: &Run) -> Option<String> {
    let (w, b) = (run.worktree.as_deref()?, run.branch.as_deref()?);
    if let Err(e) = mellifer_worktree::restore(w) {
        return Some(format!("I kept a folder of run #{}: {e}", run.id));
    }
    if !w.is_dir() {
        return None;
    }
    let why = match mellifer_worktree::remove_finished(repo, w, b, &edits_message(run)) {
        Ok(true) => return None,
        Ok(false) => format!(
            "files changed there while the goal was merged. They are on branch {b} now, but not \
             in the goal's branch"
        ),
        // It names the folder that is left.
        Err(e) if !w.is_dir() => return Some(format!("A folder of run #{} is left: {e}", run.id)),
        Err(e) => e.to_string(),
    };
    Some(format!("I kept the folder {}: {why}", w.display()))
}

/// Remove the goal worktree but keep its branch.
async fn drop_goal_worktree(repo: &Path, wt: &Path) {
    let _ = git(
        repo,
        &["worktree", "remove", "--force", &wt.to_string_lossy()],
    )
    .await;
}

/// A fresh goal worktree on a new goal branch at `from` (HEAD if `None`).
///
/// A leftover one may have had agent-written tests run in it, which could have
/// rewritten its git pointers: never run git inside it again. Its branch is
/// built again too. It holds nothing the task and repair branches don't, once
/// `own::remember` has looked at it.
async fn goal_worktree(
    crew: &Crew,
    branch: &str,
    from: Option<&str>,
) -> std::result::Result<PathBuf, String> {
    let wt = mellifer_worktree::default_root(&crew.repo).join(branch.replace('/', "-"));
    if std::fs::symlink_metadata(&wt).is_ok() {
        let _ = std::fs::remove_dir_all(&wt).or_else(|_| std::fs::remove_file(&wt));
    }
    git(&crew.repo, &["worktree", "prune"]).await;
    if mellifer_worktree::commit_of(&crew.repo, &format!("refs/heads/{branch}")).is_ok() {
        let gone = git(&crew.repo, &["branch", "-D", branch]).await;
        if !gone.ok {
            return Err(format!(
                "the branch {branch} is in use, so it could not be built again: {}",
                tail(&gone.out, 3)
            ));
        }
    }
    mellifer_worktree::create_at(&crew.repo, branch, from, &wt)
        .map(|w| w.path)
        .map_err(|e| format!("could not make the folder for the merged work: {e}"))
}

/// What merging the task branches one after the other gave.
#[derive(Default)]
struct Merged {
    /// The branches that conflicted, with what git said.
    conflicts: Vec<(String, String)>,
    /// Files in conflict.
    files: Vec<String>,
}

/// Merge every task into the fresh goal worktree `wt`. A conflict is committed
/// as git left it, for the repair run. `Err` is git failing for another reason.
async fn merge_tasks(wt: &Path, tasks: &[Run]) -> std::result::Result<Merged, String> {
    let mut m = Merged::default();
    for t in tasks {
        let Some(b) = &t.branch else { continue };
        let msg = format!("Merge task #{}: {}", t.id, t.title);
        // With the common ancestor's text the two sides are easier to read.
        let merge = [
            "-c",
            "merge.conflictStyle=diff3",
            "merge",
            "--no-ff",
            "--no-edit",
            "-m",
            &msg,
            b,
        ];
        let out = git_wt(wt, &merge).await;
        if out.ok {
            continue;
        }
        let unmerged = git_wt(wt, &["diff", "--name-only", "--diff-filter=U", "-z"]).await;
        let files: Vec<String> = unmerged
            .out
            .split('\0')
            .filter(|f| !f.trim().is_empty())
            .map(str::to_string)
            .collect();
        if !unmerged.ok || files.is_empty() {
            return Err(format!("git could not merge {b}: {}", tail(&out.out, 5)));
        }
        m.files.extend(files);
        m.conflicts.push((b.clone(), redact(&out.out)));
        let add = git_wt(wt, &["add", "-A"]).await;
        let commit = [
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-q",
            "--no-verify",
            "-m",
            &msg,
        ];
        let done = git_wt(wt, &commit).await;
        if !add.ok || !done.ok {
            return Err(format!(
                "the conflict with {b} could not be kept for a repair: {}",
                tail(&format!("{}\n{}", add.out, done.out), 5)
            ));
        }
    }
    m.files.sort();
    m.files.dedup();
    Ok(m)
}

/// Build the goal branch, prove it and open the PR. `retry`: the user resumed
/// this failed goal, so one more repair is allowed.
pub async fn merge_goal(d: &Daemon, goal_id: Id, mut retry: bool) -> Result<()> {
    let (goal, crew, runs) = d.db(|s| {
        let g = s.goal(goal_id)?;
        let c = s.crew(g.crew_id)?;
        let r = s.runs_for_goal(goal_id)?;
        Ok((g, c, r))
    })?;
    let tasks = task_runs(&runs);
    let branch = goal_branch(goal.id, &goal.text);
    // Changes made by hand in a finished task's folder belong to the task.
    // (Work done on a box was fetched; its folder is gone.)
    let on_boxes = d.db(|s| s.run_boxes())?;
    for t in tasks.iter().filter(|t| !on_boxes.contains_key(&t.id)) {
        if let Err(e) = save_edits(&crew.repo, t) {
            let w = t.worktree.as_deref().unwrap_or(Path::new("?"));
            let text = format!(
                "Changes in {} could not be saved, so I merge #{} {} as it was finished: {e}",
                w.display(),
                t.id,
                t.title
            );
            say(d, &goal, Author::Crew, &text)?;
        }
    }
    let branches: Vec<String> = tasks.iter().filter_map(|t| t.branch.clone()).collect();
    let mut tips = Vec::new();
    for b in &branches {
        match mellifer_worktree::commit_of(&crew.repo, &format!("refs/heads/{b}")) {
            Ok(c) => tips.push(c),
            Err(_) => return fail(d, &goal, &format!("the finished branch {b} is gone")).await,
        }
    }

    // The repair under way, if it is about the same finished tasks.
    let under_way = repair::load(d, goal_id)?
        .filter(|r| r.tasks == tips)
        .and_then(|r| Some((r.clone(), runs.iter().find(|x| x.id == r.run)?.clone())));
    let from_repair = under_way.is_some();
    let (mut state, repair_run) = match under_way {
        Some((mut r, run)) => {
            retry |= std::mem::take(&mut r.allowed);
            match repair::judge(&crew.repo, &mut r, &run, retry) {
                Verdict::Ready { tree } => {
                    let msg = format!(
                        "Merge the {} task(s) of goal #{goal_id}\n\nRepaired by run #{}.",
                        tasks.len(),
                        run.id
                    );
                    let made = mellifer_worktree::commit_tree(&crew.repo, &tree, &r.parents, &msg);
                    match made {
                        Ok(c) => (Repair { start: c, ..r }, Some(run)),
                        Err(e) => {
                            return fail(d, &goal, &format!("could not keep the repair: {e}"))
                                .await;
                        }
                    }
                }
                Verdict::NotYet { why, from } => {
                    if retry {
                        let what = format!("Goal #{goal_id}: {why}");
                        r.start = from;
                        return repair::start(d, &goal, &crew, &runs, r, branches, &what);
                    }
                    repair::save(d, goal_id, &r)?;
                    let kind = if r.conflict {
                        CONFLICT_NOTE
                    } else {
                        PROOF_NOTE
                    };
                    return stop(d, &goal, kind, &why, &r.output, &tasks, Some(&run)).await;
                }
            }
        }
        None => (
            Repair {
                tasks: tips.clone(),
                ..Default::default()
            },
            None,
        ),
    };

    say(
        d,
        &goal,
        Author::Lead,
        &if from_repair {
            format!("Repair done. Building {branch} from it.")
        } else {
            format!("All {} task(s) done. Merging into {branch}.", tasks.len())
        },
    )?;
    let from = from_repair.then_some(state.start.as_str());
    if let Err(e) = own::remember(d, &goal, &crew.repo, &branch) {
        let why = format!("commits on {branch} could not be kept, so I left it alone: {e}");
        return fail(d, &goal, &why).await;
    }
    let wt = match goal_worktree(&crew, &branch, from).await {
        Ok(w) => w,
        Err(e) => return fail(d, &goal, &e).await,
    };
    let head = || mellifer_worktree::commit_of(&crew.repo, &format!("refs/heads/{branch}"));
    if !from_repair {
        let step = async {
            state.base = head().map_err(|e| e.to_string())?;
            let merged = merge_tasks(&wt, &tasks).await?;
            state.start = head().map_err(|e| e.to_string())?;
            Ok::<_, String>(merged)
        };
        let merged = step.await;
        if let Ok(tip) = head() {
            own::wrote(d, &goal, &tip)?;
        }
        let merged = match merged {
            Ok(m) => m,
            Err(e) => {
                drop_goal_worktree(&crew.repo, &wt).await;
                return fail(d, &goal, &e).await;
            }
        };
        if merged.conflicts.is_empty() {
            state.parents = vec![state.start.clone()];
        } else {
            drop_goal_worktree(&crew.repo, &wt).await;
            state.conflict = true;
            state.parents = std::iter::once(state.base.clone()).chain(tips).collect();
            let marked =
                mellifer_worktree::conflict_markers(&crew.repo, &state.start, &state.parents);
            let marked = match marked {
                Ok(m) => m,
                Err(e) => return fail(d, &goal, &e.to_string()).await,
            };
            let what = format!(
                "Goal #{goal_id}: some of the finished tasks changed the same places. In \
                 conflict: {}.",
                repair::names(&merged.files)
            );
            let said: Vec<&str> = merged.conflicts.iter().map(|(_, o)| o.trim()).collect();
            state.output = tail(&said.join("\n"), TAIL_LINES);
            state.unmarked = merged
                .files
                .into_iter()
                .filter(|f| !marked.contains(f))
                .collect();
            return repair::start(d, &goal, &crew, &runs, state, branches, &what);
        }
    }
    let base = state.base.clone();
    if from_repair && let Ok(tip) = head() {
        own::wrote(d, &goal, &tip)?;
    }
    let brought = match own::bring(d, &goal, &crew.repo, &branch, &wt) {
        Ok(b) => b,
        Err(e) => {
            drop_goal_worktree(&crew.repo, &wt).await;
            let why = format!("your commits on {branch} could not be brought along: {e}");
            return fail(d, &goal, &why).await;
        }
    };

    let proved = prove(d, &crew, &goal, &wt).await?;
    let mut no_repair = None;
    if let Proved::Ran(t) = &proved
        && !t.ok
    {
        state.output = tail(&t.out, TAIL_LINES);
        state.unmarked.clear();
        let now = d.db(|s| s.goal(goal_id))?;
        let broke = budget_state(now.spent_usd, now.budget_usd) == BudgetState::Exceeded;
        if (!from_repair || retry) && !(broke && !state.conflict) {
            drop_goal_worktree(&crew.repo, &wt).await;
            if let Some(tip) = brought {
                // What failed includes the user's commits, so the repair does too.
                state.parents = vec![tip.clone()];
                state.start = tip;
            }
            let what = format!(
                "Goal #{goal_id}: the tests failed on the merged work:\n{}",
                tail(&t.out, 15)
            );
            return repair::start(d, &goal, &crew, &runs, state, branches, &what);
        }
        if state.conflict {
            // Nobody has seen these files the way they are now: not for a PR.
            drop_goal_worktree(&crew.repo, &wt).await;
            d.db(|s| s.set_goal_branch(goal_id, &branch))?;
            repair::save(d, goal_id, &state)?;
            let why = "the conflicts are settled, but the merged work fails its tests.";
            let (out, run) = (&state.output, repair_run.as_ref());
            return stop(d, &goal, PROOF_NOTE, why, out, &tasks, run).await;
        }
        no_repair = Some(match &repair_run {
            Some(r) => format!(
                "Repair run #{} ({}) did not fix it, and there is only one.",
                r.id,
                usd(r.cost_usd)
            ),
            None => format!(
                "No repair was started, because the budget is used up ({} of {}).",
                usd(now.spent_usd),
                usd(now.budget_usd)
            ),
        });
    }
    let (tests, unproved) = match proved {
        Proved::NoCommand => (None, None),
        Proved::NoSandbox(why) => (None, Some(why)),
        Proved::Ran(t) => (Some(t), None),
    };
    // The tests ran agent-written code in the goal worktree, so git is not run
    // inside it from here on; the main checkout knows the branch.
    let diff_stat = git(
        &crew.repo,
        &["diff", "--stat", &format!("{base}..{branch}")],
    )
    .await
    .out;
    let lead_cost: f64 = runs
        .iter()
        .filter(|r| r.kind == RunKind::Lead)
        .map(|r| r.cost_usd)
        .sum();
    let total_cost: f64 = runs.iter().map(|r| r.cost_usd).sum();
    let proof = Proof {
        goal: d.db(|s| s.goal(goal_id))?,
        tasks: tasks.clone(),
        repairs: runs.iter().filter(|r| is_repair(r)).cloned().collect(),
        no_repair: no_repair.clone(),
        lead_cost,
        test_cmd: crew.test_cmd.clone(),
        tests: tests.clone(),
        unproved: unproved.clone(),
        diff_stat,
        total_cost,
    };
    d.db(|s| s.set_goal_branch(goal_id, &branch))?;
    // Work nobody could prove is a draft too.
    let tests_ok = unproved.is_none() && tests.as_ref().is_none_or(|t| t.ok);

    let pr = open_pr(d, &crew, &branch, &proof, tests_ok).await;
    let mut msg = match &pr {
        Ok(url) => {
            d.db(|s| s.set_goal_pr(goal_id, url))?;
            format!("Goal #{} is ready for review: {url}", goal.id)
        }
        Err(why) => format!(
            "Goal #{} is merged on branch {branch}, but I didn't open a PR: {why}",
            goal.id
        ),
    };
    match &tests {
        None if unproved.is_some() => msg.push_str(&format!(
            "\nNOT proved: your test command was not run, because it only runs in a sandbox: {}.",
            unproved.as_deref().unwrap_or_default()
        )),
        Some(t) if t.ok => msg.push_str("\nTests passed."),
        Some(_) => msg.push_str("\nTests FAILED: the PR is a draft. See the proof section."),
        None => msg.push_str("\nNo test command set, so no proof was run."),
    }
    if let Some(why) = &no_repair {
        msg.push_str(&format!("\n{why}"));
    }
    msg.push_str(&format!("\nTotal cost {}.", usd(total_cost)));
    // Worker worktrees are done with; their branches stay for the record.
    // (Workers that ran on a box had theirs removed there already.)
    for t in tasks.iter().chain(runs.iter().filter(|r| is_repair(r))) {
        if !on_boxes.contains_key(&t.id)
            && let Some(kept) = clean_up(&crew.repo, t)
        {
            msg.push_str(&format!("\n{kept}"));
        }
    }
    drop_goal_worktree(&crew.repo, &wt).await;
    own::done(d, &goal, &crew.repo)?;

    let mut note: Vec<String> = pr.as_ref().err().cloned().into_iter().collect();
    note.extend(unproved.map(|why| format!("not proved: {why}")));
    d.db(|s| {
        s.set_goal_repair(goal_id, None)?;
        s.set_goal_status(
            goal_id,
            GoalStatus::Done,
            Some(note.join("; ").as_str()).filter(|n| !n.is_empty()),
        )?;
        s.add_checkin(goal.crew_id, Some(goal_id), Author::Lead, &msg)
    })?;
    Ok(())
}

async fn open_pr(
    d: &Daemon,
    crew: &Crew,
    branch: &str,
    proof: &Proof,
    tests_ok: bool,
) -> std::result::Result<String, String> {
    let remote = git(&crew.repo, &["remote", "get-url", "origin"]).await;
    if !remote.ok {
        return Err("the repo has no `origin` remote".into());
    }
    // Push from the main checkout so remote URLs resolve as the user set them.
    let push = git(&crew.repo, &["push", "-u", "origin", branch]).await;
    if !push.ok {
        return Err(format!("git push failed: {}", tail(&push.out, 5)));
    }
    let body_path = d
        .inner
        .cfg
        .home
        .join(format!("pr-body-{}.md", proof.goal.id));
    std::fs::write(&body_path, pr_body(proof)).map_err(|e| e.to_string())?;
    let title = short_title(&format!("Goal #{}: {}", proof.goal.id, proof.goal.text));
    let body = body_path.to_string_lossy().into_owned();
    let mut args = vec![
        "pr",
        "create",
        "--head",
        branch,
        "--title",
        &title,
        "--body-file",
        &body,
    ];
    if !tests_ok {
        args.push("--draft");
    }
    let gh = run(
        &crew.repo,
        &d.inner.cfg.gh_bin,
        &args,
        Duration::from_secs(120),
    )
    .await;
    let _ = std::fs::remove_file(&body_path);
    if !gh.ok {
        return Err(format!("gh pr create failed: {}", tail(&gh.out, 5)));
    }
    pr_url(&gh.out).ok_or_else(|| format!("gh printed no PR URL: {}", tail(&gh.out, 3)))
}

/// The title of a pull request is one short line.
pub(crate) fn short_title(title: &str) -> String {
    if title.chars().count() <= 72 {
        return title.into();
    }
    title.chars().take(71).collect::<String>() + "…"
}

/// The address `gh pr create` prints last.
pub(crate) fn pr_url(out: &str) -> Option<String> {
    out.lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with("https://") && l.chars().all(|c| c.is_ascii_graphic()))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::Agent;

    #[cfg(target_os = "macos")] // sandbox-exec
    async fn sandboxed(wt: &Path, cmd: &str) -> Cmd {
        run_cmd(
            test_command(wt, cmd, &[]),
            Path::new("sandbox-exec"),
            Duration::from_secs(30),
        )
        .await
    }

    #[cfg(target_os = "macos")] // sandbox-exec
    #[tokio::test]
    async fn proof_command_is_confined() {
        // Outside /tmp so the temp-dir allowance doesn't cover it.
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sbx-test")
            .join(std::process::id().to_string());
        let wt = base.join("wt");
        let outside = base.join("outside");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let ok = sandboxed(&wt, "echo hi > inside.txt && cat inside.txt").await;
        assert!(ok.ok, "{}", ok.out);
        assert!(wt.join("inside.txt").exists());

        let target = outside.join("escape.txt");
        let bad = sandboxed(&wt, &format!("echo x > '{}'", target.display())).await;
        assert!(!bad.ok, "write outside the worktree was allowed");
        assert!(!target.exists());

        // The worktree's .git file is off limits.
        std::fs::write(wt.join(".git"), "gitdir: /somewhere\n").unwrap();
        let tamper = sandboxed(&wt, "echo 'gitdir: /evil' > .git").await;
        assert!(!tamper.ok, "rewriting .git was allowed");
        let gone = sandboxed(&wt, "rm -f .git").await;
        assert!(!gone.ok, "removing .git was allowed");
        assert_eq!(
            std::fs::read_to_string(wt.join(".git")).unwrap(),
            "gitdir: /somewhere\n"
        );

        // Credential stores under HOME can't be read.
        let home = base.join("home");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "PRIVATE").unwrap();
        std::fs::write(home.join("notes.txt"), "fine").unwrap();
        let c = test_command_with_env(
            &wt,
            "cat \"$1\"/notes.txt; cat \"$1\"/.ssh/id_ed25519",
            &[],
            |k| std::env::var_os(k),
            Some(&home),
        );
        let mut c = c;
        c.arg("sh").arg(&home);
        let out = run_cmd(c, Path::new("sandbox-exec"), Duration::from_secs(30)).await;
        assert!(out.out.contains("fine"), "{}", out.out);
        assert!(!out.out.contains("PRIVATE"), "{}", out.out);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "macos")] // sandbox-exec
    #[tokio::test]
    async fn proof_command_env_is_scrubbed() {
        let fake = |k: &str| match k {
            "PATH" => Some("/usr/bin:/bin".into()),
            "ANTHROPIC_API_KEY" | "GH_TOKEN" => Some("secret".into()),
            _ => None,
        };
        let c = test_command_with_env(
            &std::env::temp_dir(),
            "echo \"[$ANTHROPIC_API_KEY$GH_TOKEN]\" \"$PATH\" \"$CI\"",
            &[],
            fake,
            None,
        );
        let out = run_cmd(c, Path::new("sandbox-exec"), Duration::from_secs(30)).await;
        assert!(out.ok, "{}", out.out);
        assert_eq!(out.out.trim(), "[] /usr/bin:/bin 1");
    }

    fn run_of(id: Id, title: &str, cost: f64) -> Run {
        Run {
            id,
            crew_id: 1,
            goal_id: Some(1),
            kind: RunKind::Worker,
            agent: Agent::Claude,
            title: title.into(),
            prompt: String::new(),
            status: RunStatus::Succeeded,
            session_id: None,
            worktree: None,
            branch: Some(format!("mellifer/{id}-x")),
            cost_usd: cost,
            result_text: Some("Added | the toggle.\nMore.".into()),
            denials: serde_json::json!([{"tool_name": "Bash", "tool_input": {"command": "rm `x`"}}]),
            error: None,
            attempt: 1,
            created_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn body_has_everything() {
        let goal = Goal {
            id: 4,
            crew_id: 1,
            text: "Dark mode".into(),
            done_when: Some("toggle persists".into()),
            budget_usd: 10.0,
            spent_usd: 0.0,
            status: GoalStatus::Merging,
            plan_summary: Some("Two tasks.".into()),
            branch: None,
            pr_url: None,
            note: None,
            created_at: 0,
            updated_at: 0,
        };
        let p = Proof {
            goal,
            tasks: vec![run_of(2, "Theme tokens", 0.5), run_of(3, "Toggle", 0.25)],
            repairs: vec![],
            no_repair: None,
            unproved: None,
            lead_cost: 0.1,
            test_cmd: Some("cargo test".into()),
            tests: Some(Cmd {
                ok: true,
                out: "test result: ok. 3 passed".into(),
            }),
            diff_stat: " a.rs | 2 +-\n".into(),
            total_cost: 0.85,
        };
        let b = pr_body(&p);
        for want in [
            "## Goal #4",
            "**Done when:** toggle persists",
            "Two tasks.",
            "| 2 | Theme tokens | Added \\| the toggle. | $0.50 |",
            "`cargo test` passed",
            "test result: ok. 3 passed",
            "a.rs | 2 +-",
            "$0.85 total ($0.10 planning, $0.75 across 2 task run(s))",
            "- run 2: Bash",
        ] {
            assert!(b.contains(want), "missing {want:?} in\n{b}");
        }
        assert!(!b.contains("## Repair"), "{b}");

        let mut fix = run_of(5, mellifer_core::plan::REPAIR_TITLE, 0.2);
        fix.result_text = Some(format!("Fixed it with ghp_{}.", "a1B2c3D4e5F6g7H8"));
        let b = pr_body(&Proof {
            repairs: vec![fix],
            no_repair: Some("Only one.".into()),
            total_cost: 1.05,
            tests: None,
            unproved: Some("bubblewrap is not installed".into()),
            ..p
        });
        for want in [
            "## Repair",
            "- run 5 succeeded, $0.20: Fixed it with ghp_[redacted].",
            "\nOnly one.\n",
            "$1.05 total ($0.10 planning, $0.75 across 2 task run(s), $0.20 on repair)",
            "- run 5: Bash",
            "**Not proved.** `cargo test` was not run",
            "bubblewrap is not installed",
        ] {
            assert!(b.contains(want), "missing {want:?} in\n{b}");
        }
    }

    #[test]
    fn latest_success_per_title() {
        let mut a = run_of(2, "A", 0.1);
        a.status = RunStatus::Failed;
        let fix = run_of(5, mellifer_core::plan::REPAIR_TITLE, 0.1);
        let t = task_runs(&[a, run_of(3, "B", 0.1), run_of(4, "A", 0.1), fix]);
        assert_eq!(t.iter().map(|r| r.id).collect::<Vec<_>>(), [4, 3]);
    }

    #[test]
    fn tails() {
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(tail("a", 5), "a");
    }

    #[cfg(target_os = "macos")] // sandbox-exec
    #[tokio::test]
    async fn extra_denied_paths_are_hidden() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sbx-deny")
            .join(std::process::id().to_string());
        let wt = base.join("wt");
        let state = base.join("state");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("db"), "SECRET").unwrap();
        let c = test_command(
            &wt,
            &format!("cat '{}'/db", state.display()),
            std::slice::from_ref(&state),
        );
        let out = run_cmd(c, Path::new("sandbox-exec"), Duration::from_secs(30)).await;
        assert!(!out.out.contains("SECRET"), "{}", out.out);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn redacts_credentials() {
        let tok = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0");
        let input = format!(
            "ok {tok} done\nurl https://user:pw123@github.com/x.git\nkey sk-ant-api03-ABCDEFGHIJKLMNOP\n-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\nplain line ghp_short\n"
        );
        let out = redact(&input);
        assert!(!out.contains(&tok), "{out}");
        assert!(out.contains("ok ghp_[redacted] done"), "{out}");
        assert!(out.contains("https://[redacted]@github.com/x.git"), "{out}");
        assert!(!out.contains("pw123"), "{out}");
        assert!(!out.contains("ABCDEFGHIJKLMNOP"), "{out}");
        assert!(out.contains("[redacted private key]"), "{out}");
        assert!(!out.contains("\nabc\n"), "{out}");
        assert!(out.contains("plain line ghp_short"), "{out}");
    }
}
