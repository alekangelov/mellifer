//! A fake `claude` for Windows. Never a `.cmd` of our own: those aren't
//! started (see `mellifer_sys::program`).
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const FAKE: &str = r##"use std::io::Write;
fn main() {
    let exe = std::env::current_exe().unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut args = args.join(" ").replace('\n', " ");
    if args.contains("--input-format") {
        // The message comes as a line, and the input stays open.
        for l in std::io::stdin().lines().map_while(Result::ok) {
            if l.contains(r#""type":"user""#) { args = format!("{args} {l}"); break; }
        }
    }
    let log = exe.with_file_name("args.log");
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
    writeln!(f, "{args}").unwrap();
    let wait = |ms: &str| std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap()));
    for rule in std::fs::read_to_string(exe.with_file_name("rules")).unwrap().lines() {
        let (word, what) = rule.split_once('\t').unwrap();
        if !args.contains(word) { continue; }
        let (what, with) = what.split_once(' ').unwrap();
        match what {
            "say" => println!("{with}"),
            "last" => { println!("{with}"); return; }
            "end" => { println!("{with}"); std::process::exit(1); }
            "show" => print!("{}", std::fs::read_to_string(exe.with_file_name(with)).unwrap()),
            "wait" => wait(with),
            "wait-if" => {
                let (name, ms) = with.split_once(' ').unwrap();
                if exe.with_file_name(name).exists() { wait(ms); }
            }
            _ => panic!("{what}"),
        }
    }
}
"##;

/// A `claude.exe` in `dir` that logs its arguments beside itself and follows
/// `rules`: each applies if its word is among the arguments. It ends after one
/// message, unlike the real one: a daemon that hands it several keeps no agent
/// ready (`keep_ready(0, â€¦)`), or the next message may go to one that is gone.
pub fn claude(dir: &Path, rules: &[(&str, String)]) -> PathBuf {
    static ONE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, built) = ONE.get_or_init(|| {
        let tmp = tempfile::tempdir().unwrap();
        let (src, exe) = (tmp.path().join("fake.rs"), tmp.path().join("fake.exe"));
        std::fs::write(&src, FAKE).unwrap();
        let mut c = std::process::Command::new("rustc");
        c.arg("--edition=2021").arg(&src).arg("-o").arg(&exe);
        assert!(c.status().unwrap().success());
        (tmp, exe)
    });
    let exe = dir.join("claude.exe");
    std::fs::copy(built, &exe).unwrap();
    let rules: String = rules.iter().map(|(w, r)| format!("{w}\t{r}\n")).collect();
    std::fs::write(dir.join("rules"), rules).unwrap();
    exe
}

/// `exe` as npm installs a package that brings a program: the `claude.cmd`
/// that npm 10.9 writes, in another folder. What `exe` logs stays beside it.
pub fn npm(exe: &Path) -> PathBuf {
    let dir = exe.parent().unwrap().join("npm & co");
    std::fs::create_dir(&dir).unwrap();
    let shim = dir.join("claude.cmd");
    let text = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\n\
                SETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\..\\claude.exe\"   %*\r\n";
    std::fs::write(&shim, text).unwrap();
    shim
}
