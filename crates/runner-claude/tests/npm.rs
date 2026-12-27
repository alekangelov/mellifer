//! `claude` as npm installs it on Windows, with messages that `cmd.exe` would
//! take for commands. A small program stands in for Node.
#![cfg(windows)]

use std::path::{Path, PathBuf};

use mellifer_runner_claude::{Error, RunConfig, run_task};

/// Notes its arguments and what is on stdin, each with a zero byte behind it.
const NODE: &str = r##"use std::io::{Read, Write};
fn main() {
    let exe = std::env::current_exe().unwrap();
    let mut saw: String = std::env::args().skip(1).map(|a| a + "\0").collect();
    std::io::stdin().read_to_string(&mut saw).unwrap();
    std::fs::File::create(exe.with_file_name("saw")).unwrap().write_all(saw.as_bytes()).unwrap();
    println!("{}", r#"{"type":"system","subtype":"init","session_id":"s1"}"#);
    println!("{}", r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1","total_cost_usd":0}"#);
}
"##;

/// Exactly what npm 10.9 writes.
const SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\n\
SETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n\
) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\n\
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \
\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\cli.js\" %*\r\n";

fn install(dir: &Path) -> (PathBuf, PathBuf) {
    let src = dir.join("node.rs");
    std::fs::write(&src, NODE).unwrap();
    let mut c = std::process::Command::new("rustc");
    c.arg(&src).arg("-o").arg(dir.join("node.exe"));
    assert!(c.status().unwrap().success());
    let package = dir.join("node_modules\\@anthropic-ai\\claude-code");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("cli.js"), "").unwrap();
    let shim = dir.join("claude.cmd");
    std::fs::write(&shim, SHIM).unwrap();
    (shim, package.join("cli.js"))
}

#[tokio::test]
async fn a_message_is_never_read_as_a_command() {
    let tmp = tempfile::tempdir().unwrap();
    // A folder's name must do no harm either.
    let dir = tmp.path().join("a & b %PATH% ^(c)");
    let work = tmp.path().join("work");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(&work).unwrap();
    let (shim, script) = install(&dir);
    for text in [
        "one\ntwo\r\nthree",
        "x & echo hit> hit.txt",
        "x\n& echo hit> hit.txt\n",
        "\" & echo hit> hit.txt & \"",
        "\\\" & echo hit> hit.txt",
        "^\" ^& echo hit> hit.txt",
        "| echo hit> hit.txt || echo hit> hit.txt && echo hit> hit.txt",
        "%PATH% %CD% %~dp0 %* %1 %% !PATH! %COMSPEC:~0,1%",
        "%CMDCMDLINE:~-1% & echo hit> hit.txt",
        "ends in a backslash \\",
        "\"",
        "'`$(calc)`' <in >hit.txt (a) \u{e9} \u{65e5} \u{1f642} \u{1a}",
        "--version",
        "",
    ] {
        let mut cfg = RunConfig::new(&work, text);
        cfg.claude_bin = shim.clone();
        // A crew's own words and settings go the same way.
        cfg.append_system_prompt = Some(format!("Rules:\n{text}"));
        cfg.settings = Some(serde_json::json!({"note": text}).to_string());
        let out = run_task(&cfg, |_| {}).await.unwrap();
        assert!(out.succeeded(), "{text:?}: {}", out.stderr);
        let saw = std::fs::read_to_string(dir.join("saw")).unwrap();
        let mut want = vec![script.to_string_lossy().into_owned()];
        want.extend(cfg.args());
        want.push(String::new());
        assert_eq!(saw.split('\0').collect::<Vec<_>>(), want, "{text:?}");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0, "{text:?}");
    }
    // A long one goes in on stdin.
    let mut cfg = RunConfig::new(&work, "& echo hit> hit.txt\n".repeat(600));
    cfg.claude_bin = shim.clone();
    assert!(run_task(&cfg, |_| {}).await.unwrap().succeeded());
    let saw = std::fs::read_to_string(dir.join("saw")).unwrap();
    let line = saw.split('\0').next_back().unwrap();
    let line: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(line["message"]["content"][0]["text"], cfg.prompt);
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
}

#[tokio::test]
async fn what_cannot_be_used_is_said() {
    let tmp = tempfile::tempdir().unwrap();
    let shim = tmp.path().join("claude.cmd");
    let own = "@echo off\r\necho ran> ran.txt\r\nmine.exe %*\r\n";
    std::fs::write(&shim, own).unwrap();
    let mut cfg = RunConfig::new(tmp.path(), "hello");
    cfg.claude_bin = shim;
    let no = run_task(&cfg, |_| {}).await.unwrap_err();
    assert!(matches!(no, Error::Unusable(_)), "{no:?}");
    let no = no.to_string();
    assert!(no.contains("Install claude with its own installer or with npm"));
    assert!(!tmp.path().join("ran.txt").exists());
    cfg.claude_bin = "mellifer-no-such-claude".into();
    let no = run_task(&cfg, |_| {}).await.unwrap_err();
    assert!(matches!(no, Error::NotInstalled), "{no:?}");
}
