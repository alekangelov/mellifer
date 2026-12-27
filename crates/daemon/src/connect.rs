//! Connecting boxes: the hosts in the user's ssh config, a check that shows
//! its steps while it runs, trusting a new host key, and looking at a box
//! again while its page is open.
//!
//! A check is one ssh call. Its `-v` output and the answers of
//! `mellifer_core::probe::check_script` come in line by line and tick off the
//! steps; when ssh fails, its own words say why (`mellifer_core::connect`).
//! Mellifer adds a host key only when the user pressed the button for it, and
//! only the key whose fingerprint they were shown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mellifer_core::connect::{
    Fix, SshHost, Step, Trouble, box_name_for, explain, fits, host_key, last_line, passed,
    ssh_hosts,
};
use mellifer_core::probe::{HELLO, PONG, answered, check_script, facts_script};
use mellifer_core::remote::{sh_c, ssh_options_plain, validate_box_name, validate_destination};
use mellifer_core::{BoxCheck, BoxHost};
use mellifer_protocol::{ConnectView, StepState, StepView};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

use crate::boxes::{self, Out};
use crate::{Daemon, Error, Result};

/// Connecting takes up to 15 s, and each tool on the box up to 10.
const TIMEOUT: Duration = Duration::from_secs(60);
/// `box.connecting` answers after this long even if nothing changed.
const FOLLOW: Duration = Duration::from_secs(10);
/// A look at a box is good for this long, whoever asks.
const FRESH_SECS: i64 = 5;
/// The most that is kept of what a box or ssh writes.
const MAX_TEXT: usize = 64 << 10;

/// Checks the app follows, by box name.
#[derive(Default)]
pub struct Connects(Mutex<HashMap<String, watch::Sender<ConnectView>>>);

impl Connects {
    fn all(&self) -> std::sync::MutexGuard<'_, HashMap<String, watch::Sender<ConnectView>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

// ------------------------------------------------------- the ssh config

fn ssh_dir() -> Option<PathBuf> {
    mellifer_sys::user_home().map(|h| h.join(".ssh"))
}

/// The text of the files an `Include` names: under `~/.ssh` unless it is a
/// whole path, with `*` and `?` in the file name.
fn included(pattern: &str) -> Vec<String> {
    let mut path = mellifer_sys::expand_home(pattern);
    if path.is_relative() {
        let Some(dir) = ssh_dir() else {
            return Vec::new();
        };
        path = dir.join(path);
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let Some(name) = name.filter(|n| n.contains(['*', '?'])) else {
        return read_config(&path).into_iter().collect();
    };
    let Some(Ok(dir)) = path.parent().map(std::fs::read_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = dir
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.is_file())
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            fits(&name, &n) && (name.starts_with('.') || !n.starts_with('.'))
        })
        .collect();
    files.sort();
    files.iter().filter_map(|p| read_config(p)).collect()
}

/// A config file. A key someone included by mistake is not one.
fn read_config(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 1 << 20 {
        return None;
    }
    let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned();
    (!text.contains("PRIVATE KEY")).then_some(text)
}

/// `box.hosts`: what the user's ssh config names, and which are boxes already.
/// `MELLIFER_SSH_CONFIG` is another config, for tries that also set
/// `MELLIFER_SSH`.
pub fn hosts(d: &Daemon) -> Result<Vec<SshHost>> {
    let path = std::env::var_os("MELLIFER_SSH_CONFIG")
        .map(PathBuf::from)
        .or_else(|| ssh_dir().map(|d| d.join("config")));
    let text = path.and_then(|p| read_config(&p)).unwrap_or_default();
    let boxes = d.db(|s| s.boxes())?;
    let mut hosts = ssh_hosts(&text, &mut included);
    for h in &mut hosts {
        h.connected = boxes
            .iter()
            .find(|b| b.destination == h.name || b.destination == h.at())
            .map(|b| b.name.clone());
    }
    Ok(hosts)
}

// ------------------------------------------------------------ one probe

/// The words for ssh's stderr on this computer.
pub(crate) fn explained(stderr: &str) -> Trouble {
    let me = std::env::var("USERNAME").unwrap_or_default();
    explain(stderr, &me)
}

struct Probe {
    out: Out,
    latency_ms: Option<u64>,
}

enum Line {
    Out(String),
    Err(String),
}

fn read_lines(from: impl AsyncRead + Unpin + Send + 'static, err: bool, tx: mpsc::Sender<Line>) {
    tokio::spawn(async move {
        let mut r = BufReader::new(from);
        let mut buf = Vec::new();
        // Not `lines()`: ssh on Windows doesn't always write UTF-8.
        // A line without an end comes in pieces, not all at once.
        while matches!(
            (&mut r)
                .take(MAX_TEXT as u64)
                .read_until(b'\n', &mut buf)
                .await,
            Ok(1..)
        ) {
            let l = String::from_utf8_lossy(&buf).trim_end().to_string();
            buf.clear();
            if tx
                .send(if err { Line::Err(l) } else { Line::Out(l) })
                .await
                .is_err()
            {
                break;
            }
        }
    });
}

/// Run `script` on the box and hand `on` every line as it comes, with all of
/// stdout so far. With `verbose` it is a connection of its own that tells how
/// it connects; else it may share the box's connection.
async fn probe(
    d: &Daemon,
    host: &BoxHost,
    verbose: bool,
    script: &str,
    mut on: impl FnMut(&str, &str),
) -> Probe {
    let mut c = tokio::process::Command::new(&d.inner.cfg.ssh_bin);
    if verbose {
        // A shared connection's master would keep our stderr open.
        c.args(ssh_options_plain()).arg("-v");
    } else {
        c.args(boxes::opts(d));
    }
    c.arg(&host.destination)
        .arg("--")
        .arg(sh_c(script))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    mellifer_sys::isolate(c.as_std_mut());
    let mut p = Probe {
        out: Out::default(),
        latency_ms: None,
    };
    let mut child = match c.spawn() {
        Ok(c) => c,
        Err(e) => {
            p.out.stderr = format!("could not run ssh: {e}");
            return p;
        }
    };
    let pid = child.id();
    let (tx, mut rx) = mpsc::channel(64);
    if let (Some(o), Some(e)) = (child.stdout.take(), child.stderr.take()) {
        read_lines(o, false, tx.clone());
        read_lines(e, true, tx);
    }
    let mut stdin = child.stdin.take();
    let mut asked = None;
    let all = async {
        while let Some(l) = rx.recv().await {
            let (to, l) = match &l {
                Line::Out(l) => (&mut p.out.stdout, l),
                Line::Err(l) => (&mut p.out.stderr, l),
            };
            if to.len() + l.len() < MAX_TEXT {
                to.push_str(l);
                to.push('\n');
            }
            match l.as_str() {
                HELLO => {
                    asked = Some(Instant::now());
                    if let Some(mut i) = stdin.take() {
                        let _ = i.write_all(b"\n").await;
                    }
                }
                PONG => {
                    let ms = asked.map(|a: Instant| a.elapsed().as_millis() as u64);
                    p.latency_ms = ms.map(|m| m.max(1));
                }
                _ => {}
            }
            on(l, &p.out.stdout);
        }
        child.wait().await
    };
    match tokio::time::timeout(TIMEOUT, all).await {
        Ok(s) => p.out.code = s.ok().and_then(|s| s.code()),
        Err(_) => {
            if let Some(pid) = pid {
                let _ = mellifer_sys::interrupt_group(pid);
            }
            let secs = TIMEOUT.as_secs();
            p.out.stderr.push_str(&format!("timed out after {secs}s\n"));
        }
    }
    p
}

/// What a finished [`check_script`] says about the box, or why it didn't run.
fn judge(host: &BoxHost, p: &Probe) -> std::result::Result<BoxCheck, Trouble> {
    let mut c = if p.out.ok() && p.out.stdout.contains(HELLO) {
        BoxCheck::from_probe(&p.out.stdout)
    } else if p.out.code.is_some_and(|c| c != 255) {
        // ssh is fine, but `sh` isn't there or the account has no shell.
        let said = last_line(if p.out.stderr.trim().is_empty() {
            &p.out.stdout
        } else {
            &p.out.stderr
        });
        return Err(Trouble {
            step: Step::Shell,
            title: "Mellifer can't run commands on this box".into(),
            text: format!(
                "You are signed in to {}, but its shell didn't answer. Mellifer needs a Linux or Mac account with a normal shell. It said: {said}",
                host.destination
            ),
            fix: Fix::SignIn,
            ..Default::default()
        });
    } else {
        return Err(explained(&p.out.stderr));
    };
    c.at = mellifer_store::now();
    c.latency_ms = p.latency_ms;
    if let Some(f) = &mut c.facts {
        f.at = c.at;
    }
    Ok(c)
}

/// The check of a box that didn't answer: what it had last time, marked down.
fn down(host: &BoxHost, last: Option<&BoxCheck>, p: &Probe, t: Trouble) -> BoxCheck {
    BoxCheck {
        at: mellifer_store::now(),
        reachable: false,
        latency_ms: None,
        error: Some(format!(
            "ssh {}: {}",
            host.destination,
            last_line(&p.out.stderr)
        )),
        trouble: Some(t),
        ..last.cloned().unwrap_or_default()
    }
}

/// `box.check`: the whole check without its steps. The result is stored.
pub(crate) async fn check(d: &Daemon, name: &str) -> Result<BoxHost> {
    let host = d.db(|s| s.box_named(name))?;
    boxes::checked(&host)?;
    let p = probe(d, &host, false, &check_script(), |_, _| {}).await;
    let c = judge(&host, &p).unwrap_or_else(|t| down(&host, host.check.as_ref(), &p, t));
    d.db(|s| s.set_box_check(name, &c))
}

// ------------------------------------------------------- a look again

/// `box.facts`: how busy the box is now. One call per box at a time, however
/// many windows ask. A box that was down is checked completely.
pub async fn look(d: &Daemon, name: &str) -> Result<()> {
    let host = d.db(|s| s.box_named(name))?;
    boxes::checked(&host)?;
    let last = host.check.clone().unwrap_or_default();
    let seen = last.facts.as_ref().map_or(0, |f| f.at).max(last.at);
    if mellifer_store::now() - seen < FRESH_SECS {
        return Ok(());
    }
    let first = |d: &Daemon| {
        let mut c = d.inner.checking.lock().unwrap_or_else(|p| p.into_inner());
        c.insert(name.to_string())
    };
    if !first(d) {
        return Ok(());
    }
    let r = look_now(d, &host, last).await;
    let mut c = d.inner.checking.lock().unwrap_or_else(|p| p.into_inner());
    c.remove(name);
    r
}

async fn look_now(d: &Daemon, host: &BoxHost, last: BoxCheck) -> Result<()> {
    let whole = !last.reachable;
    let script = if whole {
        check_script()
    } else {
        facts_script()
    };
    let p = probe(d, host, false, &script, |_, _| {}).await;
    let c = match judge(host, &p) {
        Err(t) => down(host, Some(&last), &p, t),
        Ok(new) if whole => new,
        Ok(new) => BoxCheck {
            latency_ms: new.latency_ms,
            facts: new.facts.or(last.facts.clone()),
            ..last
        },
    };
    let was_down = whole && c.reachable;
    // It may have been removed meanwhile; then there is nothing to say.
    let _ = d.db(|s| s.set_box_check(&host.name, &c));
    if was_down {
        d.wake();
    }
    Ok(())
}

// ------------------------------------------------- a check to follow

fn fresh(name: &str, destination: &str) -> ConnectView {
    let steps = Step::ALL.map(|step| StepView {
        step,
        state: StepState::Waiting,
        ms: None,
        note: None,
    });
    let mut v = ConnectView {
        name: name.into(),
        destination: destination.into(),
        rev: 1,
        steps: steps.into(),
        ..Default::default()
    };
    v.steps[0].state = StepState::Running;
    v
}

/// `step` is behind us, `ms` after the one before it. So is everything before
/// it: a shared connection doesn't say how it connected.
fn pass(v: &mut ConnectView, step: Step, ms: u64) {
    let now = |s: &StepView| matches!(s.state, StepState::Waiting | StepState::Running);
    if !v.steps.iter().any(|s| s.step == step && now(s)) {
        return;
    }
    for s in v.steps.iter_mut().filter(|s| s.step <= step && now(s)) {
        s.state = StepState::Ok;
        s.ms = (s.step == step).then_some(ms);
    }
    if let Some(next) = v.steps.iter_mut().find(|s| s.step > step) {
        next.state = StepState::Running;
    }
    v.rev += 1;
}

/// Say what `step` found: a version, or what is missing.
fn note(v: &mut ConnectView, step: Step, c: &BoxCheck) {
    let Some(s) = v.steps.iter_mut().find(|s| s.step == step) else {
        return;
    };
    let version = |v: &Option<String>| {
        let v = v.as_deref()?;
        let mut words = v.split_whitespace();
        let number = words.find(|w| w.starts_with(|c: char| c.is_ascii_digit()));
        Some(number.unwrap_or(v).to_string())
    };
    let (found, signed_in) = match step {
        Step::Claude => (version(&c.claude_found), c.claude_signed_in),
        Step::Codex => (version(&c.codex), c.codex_signed_in),
        Step::Git => (version(&c.git), None),
        _ => return,
    };
    (s.state, s.note) = match (found, signed_in) {
        (None, _) => (StepState::Todo, Some("not installed".into())),
        (Some(v), Some(false)) => (StepState::Todo, Some(format!("{v}, not signed in"))),
        (v, _) => (StepState::Ok, v),
    };
}

fn fail(v: &mut ConnectView, mut t: Trouble) {
    let now = v.steps.iter().find(|s| s.state == StepState::Running);
    // Never blame a step that was ticked off.
    t.step = now.map_or(t.step, |s| t.step.max(s.step));
    for s in &mut v.steps {
        if s.step == t.step {
            s.state = StepState::Failed;
        } else if s.step < t.step && s.state != StepState::Todo {
            s.state = StepState::Ok;
        } else if s.step > t.step {
            s.state = StepState::Waiting;
        }
    }
    v.trouble = Some(t);
    v.done = true;
    v.rev += 1;
}

/// `box.connect`: start a check of `destination`, new or a box already. It is
/// added once ssh works, so a typo leaves nothing behind.
pub fn start(d: &Daemon, name: Option<&str>, destination: &str) -> Result<ConnectView> {
    validate_destination(destination).map_err(|e| Error::Invalid(e.0))?;
    let all = d.db(|s| s.boxes())?;
    let known = match name {
        Some(n) => all.iter().find(|b| b.name == n),
        None => all.iter().find(|b| b.destination == destination),
    };
    if let Some(b) = known.filter(|b| b.destination != destination) {
        return Err(Error::Invalid(format!(
            "there is already a box called {}",
            b.name
        )));
    }
    let name = match (known, name) {
        (Some(b), _) => b.name.clone(),
        (None, Some(n)) => n.to_string(),
        (None, None) => {
            let taken: Vec<String> = all.iter().map(|b| b.name.clone()).collect();
            box_name_for(destination, &taken)
        }
    };
    validate_box_name(&name).map_err(|e| Error::Invalid(e.0))?;
    let mut running = d.inner.connects.all();
    if let Some(tx) = running.get(&name) {
        let v = tx.borrow().clone();
        if !v.done && v.destination == destination {
            return Ok(v);
        }
    }
    let view = fresh(&name, destination);
    let (tx, _) = watch::channel(view.clone());
    running.insert(name.clone(), tx.clone());
    drop(running);
    let host = known.cloned().unwrap_or_else(|| BoxHost {
        name,
        destination: destination.into(),
        added_at: mellifer_store::now(),
        check: None,
    });
    let (d, new) = (d.clone(), known.is_none());
    tokio::spawn(async move { go(&d, &host, new, &tx).await });
    Ok(view)
}

async fn go(d: &Daemon, host: &BoxHost, new: bool, tx: &watch::Sender<ConnectView>) {
    let mut last = Instant::now();
    let p = probe(d, host, true, &check_script(), |line, stdout| {
        let Some(step) = passed(line).or_else(|| answered(line)) else {
            return;
        };
        let ms = last.elapsed().as_millis() as u64;
        tx.send_if_modified(|v| {
            let before = v.rev;
            pass(v, step, ms);
            if v.rev == before {
                return false;
            }
            if step > Step::Shell {
                note(v, step, &BoxCheck::from_probe(stdout));
            }
            last = Instant::now();
            true
        });
    })
    .await;
    let saved = match judge(host, &p) {
        Ok(c) => {
            let r = d.db(|s| {
                if new {
                    s.add_box(&host.name, &host.destination)?;
                }
                s.set_box_check(&host.name, &c)
            });
            r.map(|_| c).map_err(|e| Trouble {
                title: "The box works, but it couldn't be added".into(),
                text: e.to_string(),
                ..Default::default()
            })
        }
        Err(t) => {
            if !new {
                let c = down(host, host.check.as_ref(), &p, t.clone());
                let _ = d.db(|s| s.set_box_check(&host.name, &c));
            }
            Err(t)
        }
    };
    d.wake();
    tx.send_modify(|v| match saved {
        Ok(c) => {
            v.check = Some(c);
            v.done = true;
            v.rev += 1;
        }
        Err(t) => fail(v, t),
    });
}

/// `box.connecting`: the check of `name`, as soon as it isn't what the caller
/// has `seen`.
pub async fn follow(d: &Daemon, name: &str, seen: u64) -> Result<ConnectView> {
    let rx = d.inner.connects.all().get(name).map(|tx| tx.subscribe());
    let mut rx = rx.ok_or_else(|| Error::Invalid(format!("{name} isn't being connected")))?;
    let changed = tokio::time::timeout(FOLLOW, rx.wait_for(|v| v.rev != seen)).await;
    drop(changed);
    let v = rx.borrow().clone();
    Ok(v)
}

// ------------------------------------------------------- the host key

/// The first file of `ssh -G`'s `userknownhostsfile` line, which has several
/// and doesn't quote them.
fn known_hosts_file(config: &str) -> Option<PathBuf> {
    let line = config.lines().find_map(|l| {
        let l = l.trim();
        l.strip_prefix("userknownhostsfile ")
    })?;
    let first = match line.find("known_hosts ") {
        Some(i) => &line[..i + "known_hosts".len()],
        None if line.ends_with("known_hosts") => line,
        None => line.split_whitespace().next()?,
    };
    let usable = first != "none" && !first.contains(['%', '$']);
    usable.then(|| mellifer_sys::expand_home(first))
}

/// Add `lines` to `file`, but none that is there already.
fn append(file: &Path, lines: &[&str]) -> std::io::Result<()> {
    use std::io::Write;
    let old = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    if !old.is_empty() && !old.ends_with('\n') {
        text.push('\n');
    }
    for l in lines.iter().filter(|l| !old.lines().any(|o| o == **l)) {
        text.push_str(l);
        text.push('\n');
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new();
    f.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut f, 0o600);
    f.open(file)?.write_all(text.as_bytes())
}

/// `box.trust`: put the host key the user was shown into their known_hosts.
///
/// ssh fetches it once more, into a file of our own and without signing in, so
/// the line is exactly what ssh itself would have written. It is only used if
/// the key still has the `fingerprint` that was on screen.
pub async fn trust(d: &Daemon, name: &str, fingerprint: &str) -> Result<()> {
    let bad = |s: &str| Error::Invalid(s.to_string());
    let view = d
        .inner
        .connects
        .all()
        .get(name)
        .map(|tx| tx.borrow().clone());
    let view = view.ok_or_else(|| bad("Connect to the box first."))?;
    let shown = view.trouble.as_ref().filter(|t| t.fix == Fix::Trust);
    if shown.and_then(|t| t.fingerprint.as_deref()) != Some(fingerprint) {
        return Err(bad("This isn't the key you were shown. Connect again."));
    }
    let ssh = || {
        let mut c = tokio::process::Command::new(&d.inner.cfg.ssh_bin);
        c.args(ssh_options_plain());
        c
    };
    let mut c = ssh();
    c.arg("-G").arg(&view.destination);
    let config = boxes::run(c, Stdio::null(), boxes::CHECK_TIMEOUT).await;
    let file = known_hosts_file(&config.stdout).ok_or_else(|| {
        bad("Your ssh config keeps no known_hosts file. Connect once in a terminal instead.")
    })?;

    let dir = d.inner.cfg.home.join("ssh");
    std::fs::create_dir_all(&dir)?;
    let own = dir.join(format!("new-key-{name}"));
    let _ = std::fs::remove_file(&own);
    // ssh splits the value at spaces and expands `%`.
    let quoted = own.to_string_lossy().replace('\\', "/").replace('%', "%%");
    let mut c = ssh();
    c.arg("-v")
        .args(["-o", "StrictHostKeyChecking=accept-new"])
        .args(["-o", "PreferredAuthentications=none"])
        .args(["-o", "UpdateHostKeys=no"])
        .arg("-o")
        .arg(format!("UserKnownHostsFile=\"{quoted}\""))
        .arg(&view.destination)
        .arg("--")
        .arg("true");
    let out = boxes::run(c, Stdio::null(), boxes::CHECK_TIMEOUT).await;
    let text = std::fs::read_to_string(&own).unwrap_or_default();
    let _ = std::fs::remove_file(&own);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return Err(bad(
            "Couldn't get the box's key again. Connect once in a terminal instead.",
        ));
    }
    if host_key(&out.stderr).is_none_or(|(_, print)| print != fingerprint) {
        return Err(bad(
            "The box shows a different key now, so nothing was added. Connect again to see it.",
        ));
    }
    append(&file, &lines)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states(v: &ConnectView) -> Vec<StepState> {
        v.steps.iter().map(|s| s.state).collect()
    }

    #[test]
    fn steps_go_on_and_stop() {
        use StepState::*;
        let mut v = fresh("a", "a");
        pass(&mut v, Step::Reach, 12);
        assert_eq!(states(&v)[..3], [Ok, Running, Waiting]);
        assert_eq!(v.steps[0].ms, Some(12));
        // Said again: nothing changes.
        let rev = v.rev;
        pass(&mut v, Step::Reach, 99);
        assert_eq!((v.rev, v.steps[0].ms), (rev, Some(12)));
        // A shell means it is signed in, whatever ssh said about it.
        pass(&mut v, Step::Shell, 5);
        assert_eq!(states(&v), [Ok, Ok, Ok, Ok, Running, Waiting, Waiting]);
        assert_eq!(v.steps[2].ms, None);

        // The box went quiet during Claude: the shell isn't to blame.
        let t = Trouble {
            step: Step::Shell,
            ..Default::default()
        };
        fail(&mut v, t);
        assert_eq!(states(&v), [Ok, Ok, Ok, Ok, Failed, Waiting, Waiting]);
        assert!(v.done);
    }

    #[test]
    fn a_host_key_problem_is_at_its_step() {
        use StepState::*;
        let mut v = fresh("a", "a");
        pass(&mut v, Step::Reach, 1);
        fail(&mut v, explain("Host key verification failed.", ""));
        assert_eq!(states(&v)[..3], [Ok, Failed, Waiting]);
    }

    #[test]
    fn notes_say_what_is_missing() {
        let c = BoxCheck::from_probe("claude-in\tno\nclaude\t2.1.358 (Claude Code)\ncodex\t\n");
        let mut v = fresh("a", "a");
        note(&mut v, Step::Claude, &c);
        note(&mut v, Step::Codex, &c);
        let n = |i: usize| v.steps[i].note.as_deref().unwrap();
        assert_eq!((n(4), n(5)), ("2.1.358, not signed in", "not installed"));
        assert_eq!(v.steps[4].state, StepState::Todo);
    }

    #[test]
    fn known_hosts_from_ssh() {
        let f = |s: &str| known_hosts_file(&format!("user a\nuserknownhostsfile {s}\n"));
        assert_eq!(
            f("C:\\Users\\A B/.ssh/known_hosts C:\\Users\\A B/.ssh/known_hosts2"),
            Some("C:\\Users\\A B/.ssh/known_hosts".into())
        );
        assert_eq!(f("/x/known /y"), Some("/x/known".into()));
        assert_eq!(
            f("~/.ssh/known_hosts"),
            Some(mellifer_sys::expand_home("~/.ssh/known_hosts"))
        );
        assert_eq!(f("none"), None);
        assert_eq!(f("/x/%h"), None);
    }

    #[test]
    fn a_key_is_added_once_on_a_line_of_its_own() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("ssh/known_hosts");
        append(&f, &["a k1"]).unwrap();
        std::fs::write(&f, "a k1\nb k2").unwrap();
        append(&f, &["c k3", "a k1"]).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "a k1\nb k2\nc k3\n");
    }

    #[test]
    fn includes_read_configs_and_never_keys() {
        let t = tempfile::tempdir().unwrap();
        let file = |n: &str, s: &str| std::fs::write(t.path().join(n), s).unwrap();
        file("a.conf", "Host a");
        file("b.conf", "Host b");
        file("c.txt", "Host c");
        file("k.conf", "-----BEGIN OPENSSH PRIVATE KEY-----\n");
        let p = t.path().join("*.conf");
        assert_eq!(included(&p.to_string_lossy()), ["Host a", "Host b"]);
        assert!(included(&t.path().join("no/*").to_string_lossy()).is_empty());
    }

    #[test]
    fn a_rented_box_gets_the_same_installers() {
        use mellifer_box_hetzner::cloud_init;
        use mellifer_core::probe;
        assert_eq!(probe::CLAUDE_INSTALL, cloud_init::CLAUDE_INSTALL);
        assert_eq!(probe::CODEX_INSTALL, cloud_init::CODEX_INSTALL);
    }

    #[test]
    fn a_box_without_sh() {
        let host = BoxHost {
            name: "w".into(),
            destination: "w".into(),
            added_at: 0,
            check: None,
        };
        let p = Probe {
            out: Out {
                code: Some(1),
                stdout: String::new(),
                stderr: "debug1: x\n'sh' is not recognized\n".into(),
            },
            latency_ms: None,
        };
        let t = judge(&host, &p).unwrap_err();
        assert_eq!(t.step, Step::Shell);
        assert!(t.text.contains("'sh' is not recognized"));
    }
}
