//! The holder with real commands: `mellifer-box` as ssh starts it on a box.
#![cfg(unix)]

use mellifer_keep::frame;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// A connection. Dropping it is a cut.
struct Conn {
    child: Child,
    to: ChildStdin,
    from: ChildStdout,
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Conn {
    fn new(home: &Path, id: &str, from: &str, size: &str, script: &str) -> Conn {
        let mut c = Command::new(env!("CARGO_BIN_EXE_mellifer-box"));
        c.args(["run", id, from, size]).env("HOME", home);
        if !script.is_empty() {
            c.args(["--", "sh", "-c", script]);
        }
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut from = child.stdout.take().unwrap();
        assert!(frame::find_hello(&mut from, &mut Vec::new()).unwrap());
        let to = child.stdin.take().unwrap();
        Conn { child, to, from }
    }

    fn input(&mut self, at: u64, text: &[u8]) {
        for (n, part) in text.chunks(32 << 10).enumerate() {
            let at = at + (n * (32 << 10)) as u64;
            let data = [&at.to_le_bytes(), part].concat();
            frame::write(&mut self.to, frame::INPUT, &data).unwrap();
        }
    }

    /// What it says until `stop` is true, or it ended: with its exit code.
    fn read(&mut self, stop: impl Fn(&str) -> bool) -> (String, Option<i32>) {
        let mut out = String::new();
        while let Ok(Some((k, d))) = frame::read(&mut self.from) {
            match k {
                frame::OUT => out.push_str(&String::from_utf8_lossy(&d)),
                frame::EXIT => {
                    let code = i32::from_le_bytes(d.try_into().unwrap());
                    return (out, Some(code));
                }
                frame::GONE => panic!("gone: {}", String::from_utf8_lossy(&d)),
                _ => {}
            }
            if stop(&out) {
                break;
            }
        }
        (out, None)
    }
}

#[test]
fn input_said_again_from_the_start_arrives_once() {
    let home = tempfile::tempdir().unwrap();
    let script = "while read l; do echo \"got $l\"; [ $l = end ] && exit 7; done";
    let mut c = Conn::new(home.path(), "a", "0", "-", script);
    c.input(0, b"init\nturn\n");
    c.read(|o| o.contains("got turn"));
    drop(c);
    // A new daemon knows nothing of what was sent, and says it all again.
    let mut c = Conn::new(home.path(), "a", "0", "-", "");
    c.input(0, b"init\n");
    c.input(5, b"turn\n");
    c.input(10, b"end\n");
    let (out, code) = c.read(|_| false);
    assert_eq!(out, "got init\ngot turn\ngot end\n");
    assert_eq!(code, Some(7));
}

// The holder only runs on boxes, and those are Linux (scripts/box-helper.sh
// builds nothing else). On a Mac this fails; the cause is not known.
#[cfg_attr(
    target_os = "macos",
    ignore = "boxes are Linux; fails on a Mac, cause not known"
)]
#[test]
fn a_terminal_that_does_not_read_can_be_closed() {
    let home = tempfile::tempdir().unwrap();
    let script = "stty raw -echo; echo up; exec sleep 60";
    let mut c = Conn::new(home.path(), "t", "0", "80x24", script);
    c.read(|o| o.contains("up"));
    c.input(0, &vec![b'x'; 2 << 20]);
    let t = Instant::now();
    frame::write(&mut c.to, frame::HANG, &[]).unwrap();
    assert!(c.read(|_| false).1.is_some());
    assert!(t.elapsed() < Duration::from_secs(10));
}

// The holder only runs on boxes, and those are Linux (scripts/box-helper.sh
// builds nothing else). On a Mac this is too slow; the cause is not known.
#[cfg_attr(
    target_os = "macos",
    ignore = "boxes are Linux; fails on a Mac, cause not known"
)]
#[test]
fn a_connection_that_hangs_does_not_slow_the_command() {
    let home = tempfile::tempdir().unwrap();
    let script = "read x; seq 1 200000; touch \"$HOME/done\"; sleep 1";
    let mut c = Conn::new(home.path(), "s", "0", "80x24", script);
    c.input(0, b"\n");
    let t = Instant::now();
    // Nobody reads `c` from here on.
    while !home.path().join("done").exists() {
        assert!(t.elapsed() < Duration::from_secs(8), "too slow");
        std::thread::sleep(Duration::from_millis(20));
    }
}
