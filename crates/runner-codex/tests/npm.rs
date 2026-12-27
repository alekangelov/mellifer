//! `codex` as npm installs it on Windows. A small program stands in for Node
//! and answers like `codex app-server`.
#![cfg(windows)]

use std::path::Path;

use mellifer_runner_codex::{Error, RunConfig, catalog, run_task};
use serde_json::Value;

/// Notes its arguments in `args` and every line it gets in `saw`.
const NODE: &str = r##"use std::io::{BufRead, Write};
fn main() {
    let exe = std::env::current_exe().unwrap();
    let args: String = std::env::args().skip(1).map(|a| a + "\0").collect();
    std::fs::write(exe.with_file_name("args"), args).unwrap();
    let mut saw = std::fs::File::create(exe.with_file_name("saw")).unwrap();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        writeln!(saw, "{line}").unwrap();
        let Some((_, id)) = line.split_once("\"id\":") else { continue };
        let id: String = id.chars().take_while(char::is_ascii_digit).collect();
        let has = |m: &str| line.contains(&format!("\"method\":\"{m}\""));
        let result = if has("thread/start") { r#"{"thread":{"id":"t"}}"# }
            else if has("turn/start") { r#"{"turn":{"id":"u","items":[],"status":"inProgress"}}"# }
            else { r#"{"data":[]}"# };
        println!(r#"{{"id":{id},"result":{result}}}"#);
        if has("turn/start") {
            println!("{}", r#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","items":[],"status":"completed","error":null}}}"#);
        }
    }
}
"##;

/// Exactly what npm 10.9 writes.
const SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\n\
SETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n\
) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\n\
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \
\"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";

fn install(dir: &Path) {
    let src = dir.join("node.rs");
    std::fs::write(&src, NODE).unwrap();
    let mut c = std::process::Command::new("rustc");
    c.arg("--edition=2021").arg(&src);
    c.arg("-o").arg(dir.join("node.exe"));
    assert!(c.status().unwrap().success());
    let bin = dir.join("node_modules\\@openai\\codex\\bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("codex.js"), "").unwrap();
    std::fs::write(dir.join("codex.cmd"), SHIM).unwrap();
}

#[tokio::test]
async fn hostile_text_arrives_as_it_is() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("a & b %PATH%");
    let work = tmp.path().join("work");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(&work).unwrap();
    install(&dir);
    let text = "one\ntwo\r\n\" & echo hit> hit.txt\n^& %PATH% %* | \\\" \u{e9} \u{1f642} \\";
    let mut cfg = RunConfig::new(&work, text);
    cfg.codex_bin = dir.join("codex.cmd");
    cfg.developer_instructions = Some(text.into());
    let out = run_task(&cfg, |_| {}).await.unwrap();
    assert!(out.succeeded(), "{:?} {}", out.error_text(), out.stderr);
    let args = std::fs::read_to_string(dir.join("args")).unwrap();
    let script = dir.join("node_modules\\@openai\\codex\\bin\\codex.js");
    assert_eq!(args, format!("{}\0app-server\0", script.display()));
    let saw = std::fs::read_to_string(dir.join("saw")).unwrap();
    let of = |m: &str| -> Value {
        saw.lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .find(|v| v["method"] == m)
            .unwrap()
    };
    assert_eq!(of("turn/start")["params"]["input"][0]["text"], text);
    assert!(of("thread/start").to_string().contains("echo hit"));
    // Asking for its models starts it the same way.
    catalog(&dir.join("codex.cmd"), &work, None).await.unwrap();
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
}

#[tokio::test]
async fn what_cannot_be_used_is_said() {
    let tmp = tempfile::tempdir().unwrap();
    let shim = tmp.path().join("codex.cmd");
    let own = "@echo off\r\necho ran> ran.txt\r\nmine.exe %*\r\n";
    std::fs::write(&shim, own).unwrap();
    let mut cfg = RunConfig::new(tmp.path(), "hello");
    cfg.codex_bin = shim.clone();
    let no = run_task(&cfg, |_| {}).await.unwrap_err();
    assert!(matches!(no, Error::Unusable(_)), "{no:?}");
    assert!(catalog(&shim, tmp.path(), None).await.is_err());
    assert!(!tmp.path().join("ran.txt").exists());
}
