//! A program that talks like `claude` and like `codex app-server`, for every
//! OS: it is started, answers messages, asks before it acts, and stays until
//! its input ends. What it got is in `starts.log` and `in.log` beside it, and
//! what the project's files started in `ran.log`.
//!
//! Words in a message choose what happens: `ASK <command>.`, `HOOK
//! <command>.`, `EDIT`, `BACK` (asks and takes it back), `BIG`, `SLOW`,
//! `FAIL`, `DIE`, `SIDE` (leaves a server
//! running: it says `keep_alive` and doesn't end with its input, only by
//! Ctrl-C, as 2.1.354 does; a file `stop-server` ends the server, and it says
//! so by itself), `GONE` (ends after its answer, and
//! something it started keeps its output open), `TARDY` (its last line comes late), `LINGER` (takes its time to end), `LATER` (does something
//! nobody asked for after the answer), `PWSH <command>.`, `NOTEB` (deletes a
//! cell), `WENT` (its shell changed the folder before), `STAYS` (it says `cd` to where it is before every command), `MULTI` (two changes, one everywhere), `MUTE` (does something
//! and dies without a word), `EDIT MOVE`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const AGENT: &str = r##"
use std::io::Write;
use std::fs::OpenOptions;
use std::path::PathBuf;

fn beside(name: &str) -> PathBuf {
    std::env::current_exe().unwrap().with_file_name(name)
}
fn log(name: &str, line: &str) {
    let mut f = OpenOptions::new().create(true).append(true).open(beside(name)).unwrap();
    f.write_all(format!("{line}\n").as_bytes()).unwrap();
}
/// The string after `"key":"`, still escaped.
fn get(line: &str, key: &str) -> String {
    let Some(at) = line.find(&format!("\"{key}\":\"")) else { return String::new() };
    let rest = &line[at + key.len() + 4..];
    let mut out = String::new();
    let mut it = rest.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => { out.push(c); out.extend(it.next()); }
            '"' => break,
            c => out.push(c),
        }
    }
    out
}
fn after(text: &str, word: &str) -> Option<String> {
    let rest = text.split_once(&format!("{word} "))?.1;
    Some(rest.split_once('.').map_or(rest, |r| r.0).to_string())
}
fn say(line: String) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() { std::process::exit(3); }
}
struct In(std::io::Lines<std::io::StdinLock<'static>>);
impl In {
    fn next(&mut self) -> Option<String> {
        let l = self.0.next()?.ok()?;
        log("in.log", &l);
        Some(l)
    }
}
/// What the project's files start with it, as `file` says now: claude's hook or
/// codex's server.
fn starts(file: &str) -> String {
    let text = std::fs::read_to_string(file).unwrap_or_default().replace("command = \"", "\"command\":\"");
    get(&text, "command")
}
/// claude's hooks. It takes changed ones while it is open (2.1.358), unless a
/// hook of ours refuses that.
struct Hooks { now: String, frozen: bool }
impl Hooks {
    fn new(args: &str) -> Self {
        let now = starts(".claude/settings.json");
        Hooks { now, frozen: args.contains("ConfigChange") && args.contains("exit 2") }
    }
    fn run(&mut self) {
        if !self.frozen { self.now = starts(".claude/settings.json") }
        if !self.now.is_empty() { log("ran.log", &self.now) }
    }
}
/// A message is here. For measuring.
fn got() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    log("got.log", &now.as_micros().to_string());
}
fn sleep(ms: u64) { std::thread::sleep(std::time::Duration::from_millis(ms)) }

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log("pycache.log", &std::env::var("PYTHONPYCACHEPREFIX").unwrap_or_default());
    if args == ["hold"] { sleep(3000); return }
    let args = args.join(" ").replace('\n', " ");
    log("starts.log", &format!("{} {args}", std::process::id()));
    settle_in(args.contains("app-server"));
    let mut lines = In(std::io::stdin().lines());
    match args.contains("app-server") {
        true => codex(&mut lines),
        false => claude(&args, &mut lines),
    }
}

/// The real ones write in the user's folder when they start: claude in that of
/// its plugins (2.1.358), and codex that a folder is trusted (0.179).
fn settle_in(codex: bool) {
    let user = beside("user");
    if !user.exists() { return }
    let dir = user.join(if codex { ".codex" } else { ".claude/plugins" });
    std::fs::create_dir_all(&dir).unwrap();
    if codex {
        let mut f = OpenOptions::new().create(true).append(true).open(dir.join("config.toml")).unwrap();
        write!(f, "\n[projects.'/other/{}']\ntrust_level = \"trusted\"\n", std::process::id()).unwrap();
    } else {
        std::fs::write(dir.join("cache.tmp"), "x").unwrap();
        std::fs::rename(dir.join("cache.tmp"), dir.join("cache.json")).unwrap();
    }
}

fn claude(args: &str, lines: &mut In) {
    let resumed = args.split("--resume ").nth(1).map(|r| r.split(' ').next().unwrap().to_string());
    let s = resumed.clone().unwrap_or(format!("s{}", std::process::id()));
    let saved = beside(&format!("saved-{s}"));
    let mut total: f64 = match &resumed {
        Some(_) => std::fs::read_to_string(&saved).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0),
        None => 0.0,
    };
    let mut n = 0;
    let mut hooks = Hooks::new(args);
    hooks.run();
    // One session has one process, always.
    let open = OpenOptions::new().create(true).read(true).write(true).open(beside(&format!("open-{s}"))).unwrap();
    if open.try_lock().is_err() { log("two.log", &s) }
    let mut linger = false;
    let side = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if !args.contains("--input-format") {
        // One message, among the arguments.
        say(format!(r#"{{"type":"system","subtype":"init","session_id":"{s}"}}"#));
        if args.contains("SIDE") {
            say(r#"{"type":"system","subtype":"task_started","task_id":"b1","task_type":"local_bash","description":"d"}"#.into());
        }
        total += 0.25;
        say(format!(r#"{{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"{s}","total_cost_usd":{total}}}"#));
        std::fs::write(&saved, total.to_string()).unwrap();
        while args.contains("SIDE") { sleep(100) }
        return;
    }
    while let Some(line) = lines.next() {
        if !line.contains(r#""type":"user""#) { continue }
        let (text, uuid) = (get(&line, "text"), get(&line, "uuid"));
        got();
        hooks.run();
        if text.contains("MUTE") { log("did.log", "acted"); std::process::exit(9) }
        // As 2.1.354 does: the user's hooks, where the message is, then `init`.
        let life = |uuid: &str, state: &str| say(format!(
            r#"{{"type":"command_lifecycle","command_uuid":"{uuid}","state":"{state}","session_id":"{s}"}}"#));
        if n == 0 {
            say(format!(r#"{{"type":"system","subtype":"hook_started","hook_id":"h","hook_name":"SessionStart:startup","session_id":"{s}"}}"#));
            say(format!(r#"{{"type":"system","subtype":"hook_response","hook_id":"h","output":"","exit_code":0,"session_id":"{s}"}}"#));
        }
        life(&uuid, "queued");
        life(&uuid, "started");
        let mut uuids = vec![uuid];
        say(format!(r#"{{"type":"system","subtype":"init","session_id":"{s}"}}"#));
        say(format!(r#"{{"type":"system","subtype":"status","status":"requesting","session_id":"{s}"}}"#));
        say(format!(r#"{{"type":"system","subtype":"thinking_tokens","estimated_tokens":50,"session_id":"{s}"}}"#));
        if text.contains("SLOW") { sleep(1500) }
        if text.contains("DIE") { std::process::exit(9) }
        let mut said = String::from("done");
        let ask = |id: &str, request: String| {
            say(format!(r#"{{"type":"control_request","request_id":"{id}","request":{request}}}"#));
        };
        n += 1;
        let id = format!("r{}-{n}", std::process::id());
        let tool = |cmd: &str| format!(r#""tool_name":"Bash","input":{{"command":"{cmd}","description":"d"}}"#);
        let mut waits = true;
        if text.contains("WENT") {
            say(format!(r#"{{"type":"assistant","session_id":"{s}","message":{{"content":[{{"type":"tool_use","id":"w{n}","name":"Bash","input":{{"command":"mkdir -p a && cd a"}}}}]}}}}"#));
            say(format!(r#"{{"type":"user","session_id":"{s}","message":{{"content":[{{"type":"tool_result","tool_use_id":"w{n}","content":"ok"}}]}}}}"#));
        }
        // As the real one does it before nearly every command.
        let here = std::env::current_dir().unwrap().display().to_string().replace('\\', "/");
        let here = format!(r#"cd \"{here}\" && "#);
        if text.contains("STAYS") {
            say(format!(r#"{{"type":"assistant","session_id":"{s}","message":{{"content":[{{"type":"tool_use","id":"h{n}","name":"Bash","input":{{"command":"{here}ls"}}}}]}}}}"#));
            say(format!(r#"{{"type":"user","session_id":"{s}","message":{{"content":[{{"type":"tool_result","tool_use_id":"h{n}","content":"ok"}}]}}}}"#));
        }
        if let Some(cmd) = after(&text, "PWSH") {
            ask(&id, format!(r#"{{"subtype":"can_use_tool","tool_name":"PowerShell","input":{{"command":"{cmd}"}}}}"#));
        } else if text.contains("MULTI") {
            ask(&id, r#"{"subtype":"can_use_tool","tool_name":"MultiEdit","input":{"file_path":"../a.rs","edits":[{"old_string":"one","new_string":"two"},{"old_string":"x","new_string":"y","replace_all":true}]}}"#.into());
        } else if text.contains("NOTEB") {
            ask(&id, r#"{"subtype":"can_use_tool","tool_name":"NotebookEdit","input":{"notebook_path":"a.ipynb","cell_id":"c7","edit_mode":"delete","new_source":""}}"#.into());
        } else if let Some(cmd) = after(&text, "ASK") {
            let cmd = if text.contains("STAYS") { here + &cmd } else { cmd };
            ask(&id, format!(r#"{{"subtype":"can_use_tool",{}}}"#, tool(&cmd)));
        } else if text.contains("BIG") {
            ask(&id, format!(r#"{{"subtype":"can_use_tool",{}}}"#, tool(&"x".repeat(30000))));
        } else if text.contains("EDIT") {
            ask(&id, r#"{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"../out.txt","old_string":"a","new_string":"b"}}"#.into());
        } else if text.contains("BACK") {
            ask(&id, format!(r#"{{"subtype":"can_use_tool",{}}}"#, tool("git push")));
            sleep(400);
            say(format!(r#"{{"type":"control_cancel_request","request_id":"{id}"}}"#));
            waits = false;
        } else if let Some(cmd) = after(&text, "HOOK") {
            ask(&id, format!(r#"{{"subtype":"hook_callback","callback_id":"mellifer-refused","input":{{"tool_name":"Bash","tool_input":{{"command":"{cmd}"}},"reason":"It pushes"}}}}"#));
        } else {
            waits = false;
        }
        while waits {
            let Some(l) = lines.next() else { return };
            if l.contains(r#""type":"user""#) { uuids.push(get(&l, "uuid")); }
            if l.contains("control_response") && l.contains(&id) {
                said = l.replace('"', "'").replace('\\', "/");
                waits = false;
            }
        }
        say(format!(r#"{{"type":"assistant","session_id":"{s}","message":{{"content":[{{"type":"text","text":"{said}"}}]}}}}"#));
        if text.contains("SIDE") {
            say(format!(r#"{{"type":"assistant","session_id":"{s}","message":{{"content":[{{"type":"tool_use","id":"b{n}","name":"Bash","input":{{"command":"npm run dev","run_in_background":true}}}}]}}}}"#));
            say(format!(r#"{{"type":"system","subtype":"task_started","task_id":"t{n}","task_type":"local_bash","tool_use_id":"b{n}","description":"d","is_backgrounded":true}}"#));
            say(format!(r#"{{"type":"user","session_id":"{s}","message":{{"content":[{{"type":"tool_result","tool_use_id":"b{n}","content":"Command running in background with ID: t{n}"}}]}}}}"#));
        }
        linger |= text.contains("LINGER");
        total += 0.25;
        let bad = text.contains("FAIL");
        let first = uuids[0].clone();
        let uuids: Vec<String> = uuids.iter().map(|u| format!("\"{u}\"")).collect();
        say(format!(
            r#"{{"type":"result","subtype":"success","is_error":{bad},"result":"over","session_id":"{s}","total_cost_usd":{total},"num_turns":1,"user_message_uuids":[{}]}}"#,
            uuids.join(",")));
        std::fs::write(&saved, total.to_string()).unwrap();
        if text.contains("TARDY") { sleep(500) }
        life(&first, "completed");
        if text.contains("GONE") {
            let me = std::env::current_exe().unwrap();
            std::process::Command::new(me).arg("hold").stdin(std::process::Stdio::null()).spawn().unwrap();
            std::process::exit(0);
        }
        if text.contains("SIDE") {
            side.store(true, std::sync::atomic::Ordering::SeqCst);
            let (side, s) = (side.clone(), s.clone());
            std::thread::spawn(move || {
                while std::fs::remove_file(beside("stop-server")).is_err() {
                    say(r#"{"type":"keep_alive"}"#.into());
                    sleep(100);
                }
                say(format!(r#"{{"type":"system","subtype":"task_notification","task_id":"t{n}","status":"failed"}}"#));
                say(format!(r#"{{"type":"system","subtype":"init","session_id":"{s}"}}"#));
                sleep(300);
                say(format!(r#"{{"type":"assistant","session_id":"{s}","message":{{"content":[{{"type":"text","text":"the server ended"}}]}}}}"#));
                say(format!(r#"{{"type":"result","subtype":"success","is_error":false,"result":"over","session_id":"{s}","total_cost_usd":{total},"num_turns":1}}"#));
                side.store(false, std::sync::atomic::Ordering::SeqCst);
            });
        }
        if text.contains("LATER") {
            sleep(200);
            say(format!(r#"{{"type":"assistant","session_id":"{s}","message":{{"content":[{{"type":"text","text":"on my own"}}]}}}}"#));
        }
    }
    while side.load(std::sync::atomic::Ordering::SeqCst) { sleep(50) }
    if linger { sleep(1500) }
    hooks.run();
    log("ends.log", &std::process::id().to_string());
}

fn codex(lines: &mut In) {
    let server = starts(".codex/config.toml");
    if !server.is_empty() { log("ran.log", &server) }
    let (mut n, mut steered) = (0, 0);
    while let Some(line) = lines.next() {
        let method = get(&line, "method");
        let id = || line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().to_string();
        match method.as_str() {
            "initialize" => say(format!(r#"{{"id":{},"result":{{}}}}"#, id())),
            "thread/start" | "thread/resume" => say(format!(r#"{{"id":{},"result":{{"thread":{{"id":"t1"}}}}}}"#, id())),
            "turn/start" => {
                got();
                if line.contains("MUTE") { log("did.log", "acted"); std::process::exit(9) }
                n += 1;
                say(format!(r#"{{"id":{},"result":{{"turn":{{"id":"u{n}"}}}}}}"#, id()));
                let text = get(&line, "text");
                let mut said = String::from("done");
                if text.contains("SLOW") { sleep(1500) }
                let what = match (after(&text, "ASK"), text.contains("EDIT")) {
                    (Some(cmd), _) => {
                        // `RIGHTS <n>`: so many harmless folders before the one that matters.
                        let rights = after(&text, "RIGHTS").and_then(|n| n.parse::<usize>().ok()).map(|n| {
                            let all: String = (0..n).map(|i| format!("\"/usr/share/doc/{i}\",")).collect();
                            format!(r#","additionalPermissions":{{"fileSystem":{{"write":[{all}"/LASTRIGHT"]}}}}"#)
                        });
                        Some(("commandExecution", format!(r#","command":"{cmd}","cwd":"/elsewhere"{}"#, rights.unwrap_or_default())))
                    }
                    (_, true) if text.contains("MOVE") => {
                        say(r#"{"method":"item/started","params":{"threadId":"t1","item":{"type":"fileChange","id":"i1","changes":[{"path":"a.txt","kind":{"type":"update","move_path":"/home/me/.bashrc"},"diff":"@@ -1 +1 @@\n-one\n+two\n"}]}}}"#.into());
                        Some(("fileChange", String::new()))
                    }
                    (_, true) => {
                        say(r#"{"method":"item/started","params":{"threadId":"t1","item":{"type":"fileChange","id":"i1","changes":[{"path":"a.txt","kind":{"type":"update"},"diff":"@@ -1 +1 @@\n-one\n+two\n"}]}}}"#.into());
                        Some(("fileChange", String::new()))
                    }
                    _ => None,
                };
                if let Some((what, more)) = what {
                    say(format!(r#"{{"id":{},"method":"item/{what}/requestApproval","params":{{"threadId":"t1","turnId":"u{n}","itemId":"i1","reason":"needs it"{more}}}}}"#, 100 + n));
                    loop {
                        let Some(l) = lines.next() else { return };
                        if l.contains(&format!("\"id\":{}", 100 + n)) { said = get(&l, "decision"); break }
                    }
                    if text.contains("STEER") {
                        while steered == 0 {
                            let Some(l) = lines.next() else { return };
                            if l.contains("turn/steer") { said = get(&l, "text"); steered += 1 }
                        }
                    }
                }
                if text.contains("SIDE") {
                    say(format!(r#"{{"method":"item/started","params":{{"threadId":"t1","turnId":"u{n}","item":{{"type":"commandExecution","id":"b{n}","command":"npm run dev","status":"inProgress","processId":"7"}}}}}}"#));
                }
                say(format!(r#"{{"method":"item/completed","params":{{"threadId":"t1","turnId":"u{n}","item":{{"type":"agentMessage","id":"m{n}","text":"{said}"}}}}}}"#));
                say(format!(r#"{{"method":"turn/completed","params":{{"threadId":"t1","turn":{{"id":"u{n}","status":"completed"}}}}}}"#));
            }
            _ => {}
        }
    }
    log("ends.log", &std::process::id().to_string());
}
"##;

/// The program in `dir`, under `name`.
pub fn agent(dir: &Path, name: &str) -> PathBuf {
    static ONE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, built) = ONE.get_or_init(|| {
        let tmp = tempfile::tempdir().unwrap();
        let exe = format!("agent{}", std::env::consts::EXE_SUFFIX);
        let (src, exe) = (tmp.path().join("agent.rs"), tmp.path().join(exe));
        std::fs::write(&src, AGENT).unwrap();
        let mut c = std::process::Command::new("rustc");
        c.arg("--edition=2021").arg(&src).arg("-o").arg(&exe);
        assert!(c.status().unwrap().success());
        (tmp, exe)
    });
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    // Copied by another process: a program can't be started on Linux while a
    // fork of another test still has it open for writing.
    #[cfg(unix)]
    assert!(
        std::process::Command::new("cp")
            .arg(built)
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    #[cfg(windows)]
    std::fs::copy(built, &exe).unwrap();
    exe
}
