//! Boxes: machines reached with the user's own `ssh` (docs/BOXES.md).
//!
//! Every call runs the user's `ssh` binary (`MELLIFER_SSH` overrides it for
//! tests) with `BatchMode=yes` and one ControlMaster socket per box under
//! `~/.mellifer/ssh/`. Mellifer never reads keys or credential files: the
//! user's `~/.ssh/config` and agent do the auth. Box names and destinations
//! are validated before they reach a command line, the destination is always
//! followed by `--`, and remote commands are one shell-quoted string.
//!
//! A worker placed on a box: the Mac pushes the base commit to a bare repo
//! on the box, the box gets a worktree for the worker branch, the agent runs
//! there with its stdout streamed back through ssh, and afterwards the Mac
//! fetches the branch back. Lead, merge, proof and PR stay on the Mac.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use mellifer_core::remote::{
    REMOTE_PATH, Remote, check_script, git_url, printable, remote_repo, remote_worktree, sh_c,
    shell_quote, ssh_options, validate_box_name, validate_destination,
};
use mellifer_core::{Agent, BoxCheck, BoxHost, Crew};
use mellifer_protocol::ForwardView;

use crate::{Daemon, Error, Result};

/// How long a health check may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long setup, commit and clean-up commands on a box may take.
const STEP_TIMEOUT: Duration = Duration::from_secs(300);
/// ssh's exit status when it couldn't connect (or the remote side died).
const SSH_FAILED: i32 = 255;

/// Output of one ssh (or git-over-ssh) call.
#[derive(Debug, Clone, Default)]
pub struct Out {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// The last line of stderr (or stdout), for messages.
    pub fn why(&self) -> String {
        let text = if self.stderr.trim().is_empty() {
            &self.stdout
        } else {
            &self.stderr
        };
        let line = text.trim().lines().last().unwrap_or("").trim();
        if line.is_empty() {
            format!("exited with {:?}", self.code)
        } else {
            printable(line, 300)
        }
    }
}

/// `~/.mellifer/ssh`, private to the user: the ControlMaster sockets.
///
/// A unix socket path must fit in 104 bytes, and ssh names the socket
/// `<dir>/<40 hex chars>` plus a temporary `.XXXXXXXXXXXXXXXX` suffix while
/// it starts the master. With a long home that doesn't fit, so the sockets
/// go to `/tmp/mellifer-ssh-<uid>` instead, which must be a real directory
/// owned by this user with mode 0700.
pub fn control_dir(d: &Daemon) -> PathBuf {
    let dir = d.inner.cfg.home.join("ssh");
    if fits_socket(&dir) && private_dir(&dir) {
        return dir;
    }
    // Someone else may have made /tmp/mellifer-ssh-<uid> first (and could then
    // swap our sockets), so take the first candidate that is really ours.
    let uid = nix::unistd::getuid();
    (0..16)
        .map(|n| PathBuf::from(format!("/tmp/mellifer-ssh-{uid}-{n}")))
        .find(|p| private_dir(p))
        .unwrap_or(dir)
}

/// Whether ssh's control sockets fit under `dir` (see [`control_dir`]).
pub fn fits_socket(dir: &Path) -> bool {
    dir.as_os_str().len() + 1 + 40 + 17 < 104
}

/// Create `dir` with mode 0700 and say whether it is safe for our sockets: a
/// real directory (not a symlink) owned by this user, with mode 0700.
fn private_dir(dir: &Path) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let _ = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir);
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.file_type().is_dir() || meta.uid() != nix::unistd::getuid().as_raw() {
        return false;
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).is_ok()
}

/// The options every ssh call gets.
pub fn opts(d: &Daemon) -> Vec<String> {
    ssh_options(&control_dir(d))
}

/// A launcher for running something in `cwd` on `host`.
pub fn remote_for(d: &Daemon, host: &BoxHost, cwd: &str) -> Remote {
    Remote {
        ssh_bin: d.inner.cfg.ssh_bin.clone(),
        ssh_opts: opts(d),
        destination: host.destination.clone(),
        cwd: cwd.to_string(),
    }
}

fn checked(host: &BoxHost) -> Result<()> {
    validate_box_name(&host.name).map_err(|e| Error::Invalid(e.0))?;
    validate_destination(&host.destination).map_err(|e| Error::Invalid(e.0))
}

/// Run a command (ssh or git) with a timeout. On timeout the process group
/// gets SIGINT, never SIGTERM.
async fn run(mut cmd: tokio::process::Command, input: Stdio, timeout: Duration) -> Out {
    cmd.stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(false);
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Out {
                code: None,
                stdout: String::new(),
                stderr: format!("could not run {:?}: {e}", cmd.as_std().get_program()),
            };
        }
    };
    let pid = child.id();
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => Out {
            code: o.status.code(),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        },
        Ok(Err(e)) => Out {
            code: None,
            stdout: String::new(),
            stderr: e.to_string(),
        },
        Err(_) => {
            if let Some(pid) = pid {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(pid as i32),
                    nix::sys::signal::Signal::SIGINT,
                );
            }
            Out {
                code: None,
                stdout: String::new(),
                stderr: format!("timed out after {}s", timeout.as_secs()),
            }
        }
    }
}

/// `ssh <opts> <dest> -- sh -c '<script>'`.
pub async fn ssh_sh(d: &Daemon, host: &BoxHost, script: &str, timeout: Duration) -> Out {
    ssh_sh_with(d, host, &[], script, timeout).await
}

/// [`ssh_sh`] for the first contact with a box Mellifer just created: accept and
/// remember its host key (`StrictHostKeyChecking=accept-new`).
///
/// Why only here: a server we created a minute ago has a host key nobody has seen
/// yet, so there is nothing to verify it against, and BatchMode would refuse the
/// unknown key forever. `accept-new` records it in the user's known_hosts on first
/// contact and still refuses a key that *changed* (Hetzner reuses IPs, so a stale
/// entry for the address fails loudly instead of being overwritten). Every other
/// ssh call keeps the user's own host key policy.
pub async fn ssh_sh_first_contact(
    d: &Daemon,
    host: &BoxHost,
    script: &str,
    timeout: Duration,
) -> Out {
    let extra = ["-o".to_string(), "StrictHostKeyChecking=accept-new".into()];
    ssh_sh_with(d, host, &extra, script, timeout).await
}

async fn ssh_sh_with(
    d: &Daemon,
    host: &BoxHost,
    extra: &[String],
    script: &str,
    timeout: Duration,
) -> Out {
    if let Err(e) = checked(host) {
        return Out {
            code: None,
            stdout: String::new(),
            stderr: e.to_string(),
        };
    }
    let mut c = tokio::process::Command::new(&d.inner.cfg.ssh_bin);
    c.args(opts(d))
        .args(extra)
        .arg(&host.destination)
        .arg("--")
        .arg(sh_c(&format!("{REMOTE_PATH}; {script}")));
    run(c, Stdio::null(), timeout).await
}

/// `ssh <opts> -O <ctl> [extra…] <dest>`: talk to the ControlMaster.
async fn ssh_ctl(d: &Daemon, host: &BoxHost, ctl: &str, extra: &[String]) -> Out {
    if let Err(e) = checked(host) {
        return Out {
            code: None,
            stdout: String::new(),
            stderr: e.to_string(),
        };
    }
    let mut c = tokio::process::Command::new(&d.inner.cfg.ssh_bin);
    c.args(opts(d))
        .arg("-O")
        .arg(ctl)
        .args(extra)
        .arg("--")
        .arg(&host.destination);
    run(c, Stdio::null(), CHECK_TIMEOUT).await
}

/// Health check: ssh works, and which of git, claude and codex the box has.
/// The result is stored on the box.
pub async fn check(d: &Daemon, name: &str) -> Result<BoxHost> {
    let host = d.db(|s| s.box_named(name))?;
    let start = Instant::now();
    let out = ssh_sh(d, &host, &probe_script(), CHECK_TIMEOUT).await;
    let latency = start.elapsed().as_millis() as u64;
    let mut c = if out.ok() {
        let mut c = BoxCheck::from_probe(&out.stdout);
        apply_sandbox_gap(&mut c, &out.stdout);
        c
    } else {
        BoxCheck {
            error: Some(format!("ssh {}: {}", host.destination, out.why())),
            ..Default::default()
        }
    };
    c.at = mellifer_store::now();
    c.latency_ms = out.ok().then_some(latency);
    d.db(|s| s.set_box_check(name, &c))
}

/// The health probe: [`check_script`] plus the OS and, for claude's sandbox on
/// Linux, where `bwrap` and `socat` are.
fn probe_script() -> String {
    format!(
        "{}; printf 'os\\t%s\\n' \"$(uname -s 2>/dev/null)\"; \
         for t in bwrap socat; do printf '%s\\t%s\\n' \"$t\" \"$(command -v \"$t\" 2>/dev/null)\"; done",
        check_script()
    )
}

/// What keeps claude's sandbox from running on the box, if anything: on Linux it
/// needs bubblewrap (`bwrap`) and `socat`. `None` on other systems or when both exist.
pub fn sandbox_gap(probe_out: &str) -> Option<String> {
    let mut os = "";
    let (mut bwrap, mut socat) = (false, false);
    for line in probe_out.lines() {
        let Some((k, v)) = line.split_once('\t') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "os" => os = v,
            "bwrap" => bwrap = !v.is_empty(),
            "socat" => socat = !v.is_empty(),
            _ => {}
        }
    }
    if os != "Linux" {
        return None;
    }
    let what = match (bwrap, socat) {
        (true, true) => return None,
        (false, true) => "bubblewrap missing",
        (true, false) => "socat missing",
        (false, false) => "bubblewrap and socat missing",
    };
    Some(format!(
        "{what}: claude's sandbox can't run (install with: sudo apt-get install bubblewrap socat)"
    ))
}

/// A Linux box without claude's sandbox tools is not healthy for claude workers:
/// claude counts as missing there (codex, sandboxed by Landlock/seccomp, still counts).
fn apply_sandbox_gap(c: &mut BoxCheck, probe_out: &str) {
    let Some(gap) = sandbox_gap(probe_out) else {
        return;
    };
    let msg = match c.claude.take() {
        Some(v) => format!("{gap}; claude {v} is there but won't be used"),
        None => gap,
    };
    c.error = Some(match c.error.take() {
        Some(e) => format!("{e}; {msg}"),
        None => msg,
    });
}

/// Mark a box unreachable after ssh failed to connect during work, so it
/// takes no new work until a check passes again.
fn mark_unreachable(d: &Daemon, host: &BoxHost, why: &str) {
    // Keep the tool versions seen last time; only reachability changes.
    let c = BoxCheck {
        at: mellifer_store::now(),
        reachable: false,
        latency_ms: None,
        error: Some(format!("ssh {}: {why}", host.destination)),
        ..host.check.clone().unwrap_or_default()
    };
    let _ = d.db(|s| s.set_box_check(&host.name, &c));
}

/// Re-check, in the background, boxes some crew uses whose last check is
/// older than `max_age` seconds. One check per box at a time.
pub fn recheck_stale(d: &Daemon, max_age: i64) {
    let Ok((boxes, crews, rentals)) = d.db(|s| {
        let crews: Vec<_> = s
            .crews()?
            .into_iter()
            .map(|c| s.crew_boxes(c.id).map(|(b, _)| b))
            .collect::<mellifer_store::Result<_>>()?;
        Ok((s.boxes()?, crews, s.box_rentals()?))
    }) else {
        return;
    };
    let now = mellifer_store::now();
    for b in boxes {
        // A rented box still installing is checked by its readiness poll, which
        // also makes the first contact (and records its host key).
        let installing = rentals.get(&b.name).and_then(|r| r.provision.as_deref())
            == Some(mellifer_store::provision::INSTALLING);
        if installing {
            continue;
        }
        let used = crews.iter().any(|list| list.contains(&b.name));
        let stale = b.check.as_ref().is_none_or(|c| now - c.at >= max_age);
        if !used || !stale {
            continue;
        }
        let mut checking = d.inner.checking.lock().unwrap_or_else(|p| p.into_inner());
        if !checking.insert(b.name.clone()) {
            continue;
        }
        drop(checking);
        let d2 = d.clone();
        tokio::spawn(async move {
            let _ = check(&d2, &b.name).await;
            d2.inner.checking.lock().map(|mut c| c.remove(&b.name)).ok();
            d2.wake();
        });
    }
}

/// `GIT_SSH_COMMAND` applying the same ssh options, for git push/fetch.
fn git_ssh_command(d: &Daemon) -> String {
    let mut s = shell_quote(&d.inner.cfg.ssh_bin.to_string_lossy());
    for o in opts(d) {
        s.push(' ');
        s.push_str(&shell_quote(&o));
    }
    s
}

/// git on the Mac talking to a box: no hooks, no fsmonitor, only the ssh
/// transport, objects checked on the way in, never a prompt.
async fn git_remote(d: &Daemon, repo: &Path, args: &[&str]) -> Out {
    let mut c = tokio::process::Command::new("git");
    c.args(mellifer_worktree::HARDENED)
        .args([
            "-c",
            "transfer.fsckObjects=true",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.ssh.allow=always",
        ])
        .args(args)
        .current_dir(repo)
        .env("GIT_SSH_COMMAND", git_ssh_command(d))
        .env("GIT_SSH_VARIANT", "ssh")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_SSH");
    run(c, Stdio::null(), STEP_TIMEOUT).await
}

/// A worker's place on a box.
#[derive(Debug, Clone)]
pub struct RemoteWorker {
    pub host: BoxHost,
    /// Launcher with `cwd` = the worktree's absolute path on the box.
    pub remote: Remote,
    pub branch: String,
    /// Worktree path relative to the box user's home.
    rel_wt: String,
    /// Bare repo path relative to the box user's home.
    rel_repo: String,
}

fn fail_step(d: &Daemon, host: &BoxHost, what: &str, out: &Out) -> Error {
    if out.code == Some(SSH_FAILED) || out.code.is_none() {
        mark_unreachable(d, host, &out.why());
    }
    Error::Invalid(format!("{what} on box {}: {}", host.name, out.why()))
}

/// The lock that serializes repo setup for one repo on one box.
fn setup_lock(box_name: &str, repo: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut m = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    m.entry(format!("{box_name}\0{repo}")).or_default().clone()
}

/// Get a worker's worktree ready on its box: the crew's bare repo (made if
/// missing), the worker branch at the Mac's `HEAD` (pushed if the box doesn't
/// have it yet, e.g. not when resuming), and a worktree for it.
pub async fn prepare_worker(
    d: &Daemon,
    crew: &Crew,
    box_name: &str,
    branch: &str,
) -> Result<RemoteWorker> {
    let host = d
        .db(|s| s.box_by_name(box_name))?
        .ok_or_else(|| Error::Invalid(format!("box {box_name:?} was removed")))?;
    checked(&host)?;
    let rel_repo = remote_repo(crew.id, &crew.name);
    let rel_wt = remote_worktree(crew.id, &crew.name, branch);
    let repo_q = format!("\"$HOME\"/{}", shell_quote(&rel_repo));
    let wt_q = format!("\"$HOME\"/{}", shell_quote(&rel_wt));
    let ref_q = shell_quote(&format!("refs/heads/{branch}"));

    // 1. The bare repo, and whether it has the branch already. Two workers
    // starting together would race `git init --bare` ("File exists"), so one
    // setup per box and repo at a time.
    let lock = setup_lock(&host.name, &rel_repo);
    let _setup = lock.lock().await;
    let out = ssh_sh(
        d,
        &host,
        &format!(
            "set -e; mkdir -p \"$HOME/.mellifer/repos\"; \
             [ -d {repo_q} ] || git init -q --bare {repo_q}; \
             if git --git-dir={repo_q} rev-parse -q --verify {ref_q} >/dev/null; then echo have-branch; fi"
        ),
        STEP_TIMEOUT,
    )
    .await;
    if !out.ok() {
        return Err(fail_step(d, &host, "could not set up the repo", &out));
    }
    // 2. Push the base unless the box has the branch (a resumed run).
    if !out.stdout.lines().any(|l| l.trim() == "have-branch") {
        let base = mellifer_worktree::run_git(&crew.repo, &["rev-parse", "HEAD"])
            .map_err(|e| Error::Invalid(format!("could not read the base commit: {e}")))?;
        let url = git_url(&host.destination, &rel_repo);
        let spec = format!("{}:refs/heads/{branch}", base.trim());
        let push = git_remote(d, &crew.repo, &["push", "-q", "--no-verify", &url, &spec]).await;
        if !push.ok() {
            return Err(fail_step(d, &host, "could not push the base", &push));
        }
    }
    // 3. The worktree (kept from an earlier leg of the same run if it's there).
    let out = ssh_sh(
        d,
        &host,
        &format!(
            "set -e; if [ ! -d {wt_q} ]; then mkdir -p \"$(dirname {wt_q})\"; \
             git --git-dir={repo_q} worktree prune; \
             git --git-dir={repo_q} worktree add -q {wt_q} {b}; fi; cd {wt_q} && pwd -P",
            b = shell_quote(branch),
        ),
        STEP_TIMEOUT,
    )
    .await;
    let cwd = out.stdout.trim().lines().last().unwrap_or("").to_string();
    if !out.ok() || !cwd.starts_with('/') {
        return Err(fail_step(d, &host, "could not make the worktree", &out));
    }
    Ok(RemoteWorker {
        remote: remote_for(d, &host, &cwd),
        host,
        branch: branch.to_string(),
        rel_wt,
        rel_repo,
    })
}

/// After a worker succeeded: commit what it left uncommitted, on the box,
/// then fetch its branch into the Mac's repository.
///
/// The commit runs porcelain git inside the agent's worktree on the box
/// (with hooks and fsmonitor off). An agent that rewrote its worktree's git
/// pointers could make that git run its own config there, but only on the
/// box, where the agent already runs code as the same user. Nothing from the
/// box runs on the Mac: the Mac only fetches objects (checked with
/// `transfer.fsckObjects`) with hooks off.
pub async fn collect_worker(
    d: &Daemon,
    crew: &Crew,
    w: &RemoteWorker,
    message: &str,
) -> Result<()> {
    let wt_q = format!("\"$HOME\"/{}", shell_quote(&w.rel_wt));
    let g =
        "git -c core.hooksPath=/dev/null -c core.fsmonitor=false -c core.attributesFile=/dev/null";
    let out = ssh_sh(
        d,
        &w.host,
        &format!(
            "cd {wt_q} || exit 1; \
             if ! git config user.email >/dev/null 2>&1; then \
               GIT_AUTHOR_NAME=Mellifer; GIT_AUTHOR_EMAIL=mellifer@localhost; \
               GIT_COMMITTER_NAME=Mellifer; GIT_COMMITTER_EMAIL=mellifer@localhost; \
               export GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL; fi; \
             {g} add -A -- . && {{ {g} diff --cached --quiet || {g} commit -q --no-verify -m {m}; }}",
            m = shell_quote(message),
        ),
        STEP_TIMEOUT,
    )
    .await;
    if !out.ok() {
        return Err(fail_step(
            d,
            &w.host,
            "could not commit the worker's changes",
            &out,
        ));
    }
    let url = git_url(&w.host.destination, &w.rel_repo);
    let spec = format!("+refs/heads/{0}:refs/heads/{0}", w.branch);
    let fetch = git_remote(
        d,
        &crew.repo,
        &[
            "fetch",
            "-q",
            "--no-tags",
            "--no-recurse-submodules",
            &url,
            &spec,
        ],
    )
    .await;
    if !fetch.ok() {
        return Err(fail_step(
            d,
            &w.host,
            "could not fetch the worker's branch",
            &fetch,
        ));
    }
    Ok(())
}

/// Remove a worker's worktree (and its branch, now on the Mac) from the box.
pub async fn remove_worktree(d: &Daemon, w: &RemoteWorker, delete_branch: bool) {
    let wt_q = format!("\"$HOME\"/{}", shell_quote(&w.rel_wt));
    let repo_q = format!("\"$HOME\"/{}", shell_quote(&w.rel_repo));
    let mut script = format!(
        "git --git-dir={repo_q} worktree remove --force {wt_q} 2>/dev/null; rm -rf {wt_q}; \
         git --git-dir={repo_q} worktree prune"
    );
    if delete_branch {
        script.push_str(&format!(
            "; git --git-dir={repo_q} branch -D {} >/dev/null 2>&1",
            shell_quote(&w.branch)
        ));
    }
    let _ = ssh_sh(d, &w.host, &format!("{script}; true"), STEP_TIMEOUT).await;
}

/// Runs a dead daemon left on boxes: SIGINT them now (never SIGTERM).
pub async fn stop_orphans(d: &Daemon) {
    let Ok(orphans) = d.db(|s| s.remote_orphans()) else {
        return;
    };
    for (run_id, box_name, pid) in orphans {
        if let Ok(Some(host)) = d.db(|s| s.box_by_name(&box_name)) {
            let _ = ssh_sh(
                d,
                &host,
                &format!("kill -INT {pid} 2>/dev/null; true"),
                CHECK_TIMEOUT,
            )
            .await;
        }
        let _ = d.db(|s| s.set_remote_pid(run_id, None));
    }
}

/// The agent binary on a box: its own `claude` / `codex` on its PATH.
pub fn box_bin(agent: Agent) -> PathBuf {
    PathBuf::from(agent.as_str())
}

// ---- ports ----

fn forward_spec(f: &ForwardView) -> String {
    format!("127.0.0.1:{}:localhost:{}", f.local_port, f.remote_port)
}

/// Make sure the box's ControlMaster is up (a no-op command starts it).
async fn ensure_master(d: &Daemon, host: &BoxHost) -> Result<()> {
    if ssh_ctl(d, host, "check", &[]).await.ok() {
        return Ok(());
    }
    let out = ssh_sh(d, host, "true", CHECK_TIMEOUT).await;
    if out.ok() {
        Ok(())
    } else {
        Err(fail_step(d, host, "could not connect", &out))
    }
}

/// Forward `127.0.0.1:<local>` on this Mac to `localhost:<remote>` on the box,
/// through the box's ControlMaster.
pub async fn forward(
    d: &Daemon,
    name: &str,
    remote_port: u16,
    local_port: u16,
) -> Result<ForwardView> {
    if remote_port == 0 || local_port == 0 {
        return Err(Error::Invalid("ports must be 1-65535".into()));
    }
    let host = d.db(|s| s.box_named(name))?;
    let f = ForwardView {
        box_name: host.name.clone(),
        remote_port,
        local_port,
    };
    {
        let fw = d.inner.forwards.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(other) = fw.iter().find(|x| x.local_port == local_port) {
            if *other == f {
                return Ok(f);
            }
            return Err(Error::Invalid(format!(
                "local port {local_port} already forwards to {}:{}",
                other.box_name, other.remote_port
            )));
        }
    }
    ensure_master(d, &host).await?;
    let out = ssh_ctl(d, &host, "forward", &["-L".into(), forward_spec(&f)]).await;
    if !out.ok() {
        return Err(Error::Invalid(format!(
            "could not forward port {remote_port} of box {name}: {}",
            out.why()
        )));
    }
    d.inner
        .forwards
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(f.clone());
    Ok(f)
}

pub async fn unforward(d: &Daemon, name: &str, local_port: u16) -> Result<ForwardView> {
    let f = {
        let mut fw = d.inner.forwards.lock().unwrap_or_else(|p| p.into_inner());
        let i = fw
            .iter()
            .position(|x| x.box_name == name && x.local_port == local_port)
            .ok_or_else(|| {
                Error::Invalid(format!(
                    "box {name} has no forward on local port {local_port}"
                ))
            })?;
        fw.remove(i)
    };
    if let Ok(host) = d.db(|s| s.box_named(name)) {
        let _ = ssh_ctl(d, &host, "cancel", &["-L".into(), forward_spec(&f)]).await;
    }
    Ok(f)
}

pub fn forwards(d: &Daemon) -> Vec<ForwardView> {
    d.inner
        .forwards
        .lock()
        .map(|f| f.clone())
        .unwrap_or_default()
}

/// Keep boxes with forwards connected: an idle ControlMaster exits after
/// ControlPersist (10 min) and takes its forwards with it. A short command
/// resets that timer; a master that died is started again with its forwards.
pub async fn keep_forwards(d: &Daemon) {
    let fw = forwards(d);
    let mut names: Vec<String> = fw.iter().map(|f| f.box_name.clone()).collect();
    names.sort();
    names.dedup();
    for name in names {
        let Ok(host) = d.db(|s| s.box_named(&name)) else {
            continue;
        };
        let alive = ssh_ctl(d, &host, "check", &[]).await.ok();
        if ssh_sh(d, &host, "true", CHECK_TIMEOUT).await.ok() && !alive {
            for f in fw.iter().filter(|f| f.box_name == name) {
                let _ = ssh_ctl(d, &host, "forward", &["-L".into(), forward_spec(f)]).await;
            }
        }
    }
}

/// Close a box's forwards and its ControlMaster (on `box.remove`).
pub async fn disconnect(d: &Daemon, host: &BoxHost) {
    let mine: Vec<ForwardView> = {
        let mut fw = d.inner.forwards.lock().unwrap_or_else(|p| p.into_inner());
        let (mine, rest) = fw.drain(..).partition(|f| f.box_name == host.name);
        *fw = rest;
        mine
    };
    for f in mine {
        let _ = ssh_ctl(d, host, "cancel", &["-L".into(), forward_spec(&f)]).await;
    }
    let _ = ssh_ctl(d, host, "exit", &[]).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_homes_get_a_short_private_socket_dir() {
        assert!(fits_socket(Path::new("/Users/alek/.mellifer/ssh")));
        assert!(!fits_socket(Path::new(
            "/private/tmp/claude-501/s/164177521320/scratchpad/boxe2e/home/ssh"
        )));
        let t = tempfile::tempdir().unwrap();
        let mine = t.path().join("a/b");
        assert!(private_dir(&mine));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&mine).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&mine, &link).unwrap();
        assert!(!private_dir(&link), "a symlink is not ours");
    }
}
