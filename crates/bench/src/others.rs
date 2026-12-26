//! The installed `claude` and `codex`, for comparison (`--others`). No prompt
//! is typed and nothing they ask is answered: they are started in an empty
//! folder of ours, watched, and stopped with Ctrl-C.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};

use crate::run::{exe, usage};
use crate::stats::Table;

fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    // A `.cmd` is only a starter: its size and memory say nothing.
    std::env::split_paths(&path)
        .map(|d| d.join(exe(name)))
        .find(|p| p.is_file())
}

pub fn measure(dir: &Path, t: &mut Table) -> Result<()> {
    for (name, group) in [("claude", "Claude Code"), ("codex", "Codex")] {
        let Some(bin) = find(name) else {
            eprintln!("  no {name} program on this machine's PATH");
            continue;
        };
        let own = dir.join(name);
        std::fs::create_dir_all(&own)?;
        let size = std::fs::metadata(&bin)?.len();
        t.add(group, "size on disk", "MB", size as f64 / 1e6);
        let from = Instant::now();
        let out = Command::new(&bin)
            .arg("--version")
            .current_dir(&own)
            .stdin(Stdio::null())
            .output()?;
        t.add(group, "`--version`", "ms", ms(from));
        eprintln!("  {}", String::from_utf8_lossy(&out.stdout).trim());
        if let Err(e) = screen(&bin, &own, group, t) {
            eprintln!("  {name}, its screen: {e:#}");
        }
    }
    Ok(())
}

fn ms(from: Instant) -> f64 {
    from.elapsed().as_secs_f64() * 1e3
}

/// Seconds until `lines` have come out of a terminal that nobody looks at.
pub fn into_nothing(lines: usize, file: &Path) -> Result<f64> {
    let pair = native_pty_system().openpty(PtySize {
        rows: 40,
        cols: 120,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut cmd = CommandBuilder::new(std::env::current_exe()?);
    cmd.arg("print");
    cmd.arg(lines.to_string());
    cmd.arg(file);
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let mut to = pair.master.take_writer()?;
    let mut out = pair.master.try_clone_reader()?;
    let mut tail = Vec::new();
    let mut buf = [0u8; 65536];
    let mut from = None;
    loop {
        let n = out.read(&mut buf)?;
        anyhow::ensure!(n > 0, "the terminal closed");
        if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
            to.write_all(b"\x1b[1;1R")?;
        }
        tail.extend_from_slice(&buf[..n]);
        if from.is_none() && tail.windows(8).any(|w| w == b"BENCH-GO") {
            // It waits this long before it prints.
            from = Some(Instant::now() + Duration::from_millis(300));
        }
        if tail.windows(10).any(|w| w == b"BENCH-DONE") {
            break;
        }
        // A mark may come in two parts.
        tail.drain(..tail.len().saturating_sub(16));
    }
    child.wait()?;
    let from = from.context("it never began")?;
    Ok(from.elapsed().as_secs_f64())
}

#[derive(Default)]
struct Seen {
    first: Option<Instant>,
    last: Option<Instant>,
    text: Vec<u8>,
}

/// Its interactive screen, as it comes up by itself.
fn screen(bin: &Path, dir: &Path, group: &'static str, t: &mut Table) -> Result<()> {
    let pair = native_pty_system().openpty(PtySize {
        rows: 40,
        cols: 120,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut cmd = CommandBuilder::new(bin);
    cmd.cwd(dir);
    cmd.env("TERM", "xterm-256color");
    let from = Instant::now();
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let to = Arc::new(Mutex::new(pair.master.take_writer()?));
    let mut out = pair.master.try_clone_reader()?;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (s, reply) = (seen.clone(), to.clone());
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n @ 1..) = out.read(&mut buf) {
            // Every terminal answers where its cursor is; without it the
            // screen never comes up. This is no input of a user.
            if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                let _ = reply.lock().unwrap().write_all(b"\x1b[1;1R");
            }
            let mut s = s.lock().unwrap();
            s.first.get_or_insert_with(Instant::now);
            s.last = Some(Instant::now());
            s.text.extend(&buf[..n]);
        }
    });
    // Its screen is up when it has drawn letters and is quiet for a second.
    let until = Instant::now() + Duration::from_secs(30);
    let drawn = loop {
        std::thread::sleep(Duration::from_millis(20));
        let s = seen.lock().unwrap();
        let quiet = s.last.is_some_and(|l| l.elapsed() > Duration::from_secs(1));
        if quiet && words(&s.text).len() > 20 {
            break s.last;
        }
        if Instant::now() > until {
            break None;
        }
    };
    let shows = words(&seen.lock().unwrap().text);
    // Rulers and drawings say nothing.
    let plain = |c: &char| c.is_ascii();
    let at = shows.chars().filter(plain).take(600).collect::<String>();
    eprintln!("  its screen, not answered: {at}");
    let r = match (drawn, child.process_id()) {
        (Some(at), Some(pid)) => {
            t.add(
                group,
                "start, until its first screen is drawn",
                "ms",
                (at - from).as_secs_f64() * 1e3,
            );
            std::thread::sleep(Duration::from_secs(5));
            usage(pid, Duration::from_secs(10)).map(|u| {
                t.add(group, "that screen, idle: CPU, of one core", "%", u.cpu);
                t.add(group, "that screen, idle: memory in RAM", "MB", u.ram);
                t.add(group, "that screen, idle: memory of its own", "MB", u.own);
            })
        }
        _ => Err(anyhow::anyhow!("nothing was drawn")),
    };
    // Ctrl-C asks, a second one ends it.
    for _ in 0..3 {
        let _ = to.lock().unwrap().write_all(b"\x03");
        std::thread::sleep(Duration::from_millis(400));
        if matches!(child.try_wait(), Ok(Some(_))) {
            return r;
        }
    }
    // Ours, by its own handle.
    let _ = child.kill();
    r
}

/// What is written, without the escape sequences.
fn words(b: &[u8]) -> String {
    let text = String::from_utf8_lossy(b);
    let mut out = String::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.next() {
                Some('[') => {
                    let _ = it.by_ref().find(|c| ('@'..='~').contains(c));
                    out.push(' ');
                }
                Some(']') => {
                    let _ = it.by_ref().find(|c| matches!(c, '\x07' | '\\'));
                }
                _ => {}
            },
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_of_a_screen() {
        let s = b"\x1b[2J\x1b[1;1H\x1b]0;title\x07Do you \x1b[1mtrust\x1b[0m this?\r\n";
        assert_eq!(words(s), "Do you trust this?");
    }
}
