use super::*;
use crate::said::{Said, parts};

fn read(kind: SessionKind, lines: &[Value]) -> Reader {
    let mut r = Reader::new(kind);
    for l in lines {
        r.line(l.to_string().as_bytes());
    }
    r
}

fn said(made: &[Event]) -> Vec<Said> {
    let made = made.iter().map(|e| serde_json::from_str(&e.json).unwrap());
    made.flat_map(|e: Value| parts(&e)).collect()
}

fn tool(name: &str, target: &str) -> Said {
    Said::Tool {
        name: name.into(),
        target: target.into(),
    }
}

const AT: &str = "2026-12-01T10:00:00Z";

fn line(kind: &str, id: &str, content: Value) -> Value {
    json!({"type": kind, "uuid": id, "sessionId": "s1", "cwd": "/src/shop",
        "timestamp": AT, "message": {"role": kind, "content": content}})
}

fn text(t: &str) -> Value {
    json!([{"type": "text", "text": t}])
}

fn item(kind: &str, mut p: Value) -> Value {
    p["type"] = json!(kind);
    json!({"timestamp": AT, "type": "response_item", "payload": p})
}

fn event(kind: &str, mut p: Value) -> Value {
    p["type"] = json!(kind);
    json!({"timestamp": AT, "type": "event_msg", "payload": p})
}

#[test]
fn times_are_read() {
    assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(seconds("2026-12-27T03:20:42.123Z"), Some(1_798_341_642));
    assert_eq!(seconds("2024-02-29T23:59:59Z"), Some(1_709_251_199));
    for bad in ["", "soon", "2026-13-01T00:00:00Z", "äöüäöüäöüäöüäöü"] {
        assert_eq!(seconds(bad), None, "{bad}");
    }
}

#[test]
fn claudes_chat_comes_in_whole() {
    let mut inner = line("assistant", "7", text("inner"));
    inner["isSidechain"] = json!(true);
    let lines = [
        json!({"type": "file-history-snapshot", "snapshot": {}}),
        line(
            "user",
            "1",
            json!("fix it<system-reminder>\nsecret</system-reminder>"),
        ),
        line(
            "assistant",
            "2",
            json!([{"type": "thinking", "thinking": "hm"}]),
        ),
        line("assistant", "3", text("On it.")),
        line(
            "assistant",
            "4",
            json!([{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}]),
        ),
        line(
            "user",
            "5",
            json!([{"type": "tool_result", "tool_use_id": "t1", "content": [
                {"type": "text", "text": "a.rs"},
                {"type": "image", "source": {"data": "AAAA"}}]}]),
        ),
        // The same line once more.
        line("assistant", "3", text("On it.")),
        line(
            "user",
            "6",
            json!("<command-name>/review</command-name>\n<command-args>now</command-args>"),
        ),
        json!({"type": "ai-title", "aiTitle": "Fix the\u{1b}[31m list", "sessionId": "s1"}),
        json!({"type": "from-the-future", "x": 1}),
        inner,
    ];
    let mut r = read(SessionKind::Claude, &lines);
    r.line(b"{\"type\": \"user\", \"mess");
    r.line(&[0xff, 0xfe, 0x00]);
    r.too_long();
    assert_eq!((r.count.unknown, r.count.broken), (1, 3));
    assert_eq!(r.about.id.as_deref(), Some("s1"));
    assert_eq!(r.about.title(), "Fix the list");
    let made = r.take();
    assert!(made.iter().all(|e| Some(e.at) == seconds(AT)), "{made:?}");
    let all: String = made.iter().map(|e| e.json.as_str()).collect();
    assert!(all.contains("a.rs\\n[picture]"), "{all}");
    assert!(!all.contains("secret") && !all.contains("AAAA") && !all.contains("inner"));
    assert_eq!(
        said(&made),
        [
            Said::User("fix it".into()),
            Said::Agent("On it.".into()),
            tool("Bash", "ls"),
            Said::User("/review now".into()),
        ]
    );
}

#[test]
fn a_grown_file_only_adds_to_what_was_read() {
    let codex = [
        json!({"type": "session_meta", "payload": {"id": "c1", "cwd": "/src", "source": "cli"}}),
        item(
            "message",
            json!({"role": "user", "content": [{"text": "hi"}]}),
        ),
        event("user_message", json!({"message": "hi"})),
        item(
            "function_call",
            json!({"name": "shell", "call_id": "a",
                "arguments": "{\"command\":[\"bash\",\"-lc\",\"ls\"]}"}),
        ),
        item(
            "function_call_output",
            json!({"call_id": "a", "output": "x"}),
        ),
        event("agent_message", json!({"message": "yo"})),
        item(
            "message",
            json!({"role": "assistant", "content": [{"text": "yo"}]}),
        ),
        event("task_complete", json!({})),
    ];
    let whole = read(SessionKind::Codex, &codex).take();
    assert_eq!(whole.len(), 4);
    for n in 0..codex.len() {
        let part = read(SessionKind::Codex, &codex[..n]).take();
        assert_eq!(part[..], whole[..part.len()], "{n}");
    }
}

#[test]
fn codex_is_not_told_twice() {
    let patch = "*** Begin Patch\n*** Update File: a.rs\n@@\n-a\n+b\n*** End Patch";
    let lines = [
        json!({"type": "session_meta", "payload": {"id": "c1", "cwd": "C:\\src",
            "source": "vscode"}}),
        item(
            "message",
            json!({"role": "user", "content": [
                {"text": "<environment_context>\n  <cwd>x</cwd>\n</environment_context>"},
                {"text": "make it blue"}]}),
        ),
        item(
            "message",
            json!({"role": "developer", "content": [{"text": "rules"}]}),
        ),
        event("user_message", json!({"message": "make it blue"})),
        event("agent_message", json!({"message": "Sure."})),
        item(
            "message",
            json!({"role": "assistant", "content": [{"text": "Sure."}]}),
        ),
        // The old way and the new way of telling the same command.
        item(
            "function_call",
            json!({"name": "exec_command", "call_id": "a",
                "arguments": "{\"cmd\": \"cargo test\"}"}),
        ),
        event(
            "item_completed",
            json!({"item": {"type": "CommandExecution", "id": "a", "status": "completed",
                "command": ["bash", "-lc", "cargo test"], "aggregated_output": "ok",
                "exit_code": 0}}),
        ),
        item(
            "function_call_output",
            json!({"call_id": "a", "output": "ok"}),
        ),
        item(
            "custom_tool_call",
            json!({"name": "apply_patch", "call_id": "b", "input": patch}),
        ),
        item(
            "custom_tool_call_output",
            json!({"call_id": "b", "output": "Success"}),
        ),
        event(
            "patch_apply_end",
            json!({"call_id": "b", "success": true, "changes": {"a.rs": {"update":
                {"unified_diff": "-a\n+b"}}}}),
        ),
        item("something_new", json!({})),
        // Said again on purpose.
        event("user_message", json!({"message": "make it blue"})),
    ];
    let mut r = read(SessionKind::Codex, &lines);
    assert_eq!(r.count.unknown, 1);
    assert_eq!(r.about.title(), "make it blue");
    assert!(r.about.open && !r.about.not_theirs);
    assert_eq!(
        said(&r.take()),
        [
            Said::User("make it blue".into()),
            Said::Agent("Sure.".into()),
            tool("Command", "cargo test"),
            tool("Edit", "a.rs"),
            Said::User("make it blue".into()),
        ]
    );
}

#[test]
fn other_tools_of_codex_are_steps_too() {
    let lines = [
        event(
            "mcp_tool_call_end",
            json!({"call_id": "m", "invocation": {"server": "github", "tool": "issue",
                "arguments": {"path": "7"}}, "result": {"Err": "no"}}),
        ),
        event("thread_rolled_back", json!({"num_turns": 2})),
        event("turn_aborted", json!({})),
    ];
    let mut r = read(SessionKind::Codex, &lines);
    let made = r.take();
    assert_eq!(said(&made)[0], tool("github: issue", "7"));
    assert!(made[1].json.contains("\"is_error\":true"));
    assert!(matches!(&said(&made)[1], Said::Note(t) if t.contains("your last 2 messages")));
    assert!(made[3].json.contains("interrupted") && !r.about.open);
}

#[test]
fn how_a_command_ended_is_found() {
    let old = json!("{\"output\":\"boom\",\"metadata\":{\"exit_code\":2}}");
    assert_eq!(answered(&old), ("boom".into(), json!(2)));
    let new = json!("Chunk ID: 1\nProcess exited with code 101\nOutput:\nboom");
    assert_eq!(answered(&new), ("boom".into(), json!(101)));
    let parts = json!([{"type": "input_text", "text": "x"}]);
    assert_eq!(answered(&parts), ("x".into(), Value::Null));
}

#[test]
fn scripts_and_helpers_are_not_the_users() {
    for source in [json!("exec"), json!({"subagent": "review"})] {
        let l = json!({"type": "session_meta", "payload": {"id": "x", "source": source}});
        assert!(read(SessionKind::Codex, &[l]).about.not_theirs);
    }
    let mut l = line("user", "1", json!("x"));
    l["entrypoint"] = json!("sdk-cli");
    assert!(read(SessionKind::Claude, &[l.clone()]).about.not_theirs);
    // One of the user's that Mellifer went on with.
    let mut first = line("user", "0", json!("hello"));
    first["entrypoint"] = json!("cli");
    assert!(!read(SessionKind::Claude, &[first, l]).about.not_theirs);
}

#[test]
fn very_long_output_is_cut_between_letters() {
    let long = "ä".repeat(MAX_TEXT);
    let l = line(
        "user",
        "1",
        json!([{"type": "tool_result", "tool_use_id": "t", "content": long}]),
    );
    let made = read(SessionKind::Claude, &[l]).take();
    assert!(made[0].json.len() < MAX_TEXT + 1000);
    assert!(made[0].json.contains("more bytes"));
}

#[test]
fn nonsense_never_stops_it() {
    let odd = [
        json!([]),
        json!("x"),
        json!({"type": 5}),
        json!({"type": "user"}),
        json!({"type": "user", "message": {"content": [1, null, {"type": "tool_result"}]}}),
        json!({"type": "assistant", "message": {"content": {"a": 1}}}),
        json!({"type": "event_msg", "payload": {"type": "patch_apply_end", "changes": {"a": 1}}}),
        json!({"type": "event_msg", "payload": {"type": "mcp_tool_call_end", "result": 1}}),
        json!({"type": "response_item", "payload": {"type": "function_call_output"}}),
        json!({"type": "session_meta", "payload": {"id": 4, "source": []}}),
    ];
    for k in [SessionKind::Claude, SessionKind::Codex] {
        assert_eq!(read(k, &odd).count.lines, 10);
    }
    assert_eq!(without("a<b><b>x</b>", "b"), "a");
    assert_eq!(without("<bold>x</b>", "b"), "<bold>x</b>");
}

#[test]
fn tags_take_no_longer_the_more_of_them_there_are() {
    let lines = [
        "<ide_selection ".repeat(200_000),
        "<ide_selection>".repeat(200_000),
        "<ide_selection>x</ide_selection> ".repeat(100_000),
        "<system-reminder>a".repeat(100_000) + "</system-reminder>",
    ];
    let began = std::time::Instant::now();
    for l in &lines {
        read(SessionKind::Claude, &[line("user", "a", json!(l))]);
        let c = json!({"role": "user", "content": text(l)});
        read(SessionKind::Codex, &[item("message", c)]);
    }
    assert!(began.elapsed().as_secs() < 20, "{:?}", began.elapsed());
    let t = "a <skill x>b</skill>c <skills>d</skills> <skill>e";
    assert_eq!(codex_user(t), "a c <skills>d</skills> <skill>e");
}

/// What `Ours` finds new in `file`, by the texts.
fn new_in(ours: &mut Ours, kind: SessionKind, file: &[Value]) -> Vec<Said> {
    let made = read(kind, file).take();
    let new: Vec<Event> = made.into_iter().filter(|e| ours.is_new(&e.json)).collect();
    said(&new)
}

fn asked(t: &str, files: Value) -> String {
    json!({"type": USER_MESSAGE, "text": t, "attachments": files}).to_string()
}

#[test]
fn what_was_said_here_is_found_again_in_claudes_file() {
    let long = "word ".repeat(MAX_TEXT / 3);
    let call =
        json!([{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}]);
    let result = json!([{"type": "tool_result", "tool_use_id": "t1", "content": "a.rs"}]);
    let mut o = Ours::default();
    o.add(5, &asked(&long, json!([])));
    o.add(6, &line("assistant", "a", call.clone()).to_string());
    o.add(7, &line("user", "b", result.clone()).to_string());
    o.add(8, &line("assistant", "c", text(" done\n")).to_string());
    o.add(9, &asked("look at this", json!(["/x/a.png"])));
    o.add(10, &asked("/compact", json!([])));
    o.add(11, &asked("not there yet", json!([])));
    let command = "<command-name>/compact</command-name><command-args></command-args>";
    let picture = json!([{"type": "image"}, {"type": "text", "text": "look at this"}]);
    let file = [
        line("user", "1", json!(long)),
        line("assistant", "2", call),
        line("user", "3", result),
        line("assistant", "4", text("done")),
        json!({"type": "last-prompt"}),
        line("user", "5", picture),
        line("user", "6", json!(command)),
        json!({"type": "user", "uuid": "7", "isCompactSummary": true, "message": {}}),
        line("user", "8", json!("look at this")),
        line("assistant", "9", text("done")),
    ];
    let new = new_in(&mut o, SessionKind::Claude, &file);
    let there = [
        Said::User("look at this".into()),
        Said::Agent("done".into()),
    ];
    assert_eq!(new, there, "said once more, elsewhere");
    assert_eq!(o.last, 10);
}

#[test]
fn a_file_that_is_another_one_is_compared_by_place() {
    let new = |chat: &str, file: &str| {
        // Small letters are the user's, large ones the agent's.
        let event = |c: char| match c.is_lowercase() {
            true => asked(&c.to_string(), json!([])),
            false => line("assistant", "x", text(&c.to_string())).to_string(),
        };
        let chat: Vec<String> = chat.chars().map(event).collect();
        let chat = chat.iter().enumerate();
        let made = file.chars().map(|c| Event {
            at: 0,
            json: event(c),
        });
        let made: Vec<Event> = made.collect();
        let r = anew(chat.map(|(n, j)| (n as i64 + 1, j.as_str())), &made);
        let new = file.chars().zip(&r.is_new).filter(|n| *n.1).map(|n| n.0);
        (new.collect::<String>(), r.last, r.to_the_end)
    };
    let is = |t: &str, last, end| (t.to_string(), last, end);
    // Cut to its end, with something new after it, in the same words too.
    assert_eq!(new("aAbBcC", "cCdD"), is("dD", 6, true));
    assert_eq!(new("aAgBgB", "gBgC"), is("gC", 6, true));
    assert_eq!(new("gBgBgBgB", "gBgBgB"), is("", 8, true));
    // Only its beginning is left, or none of it.
    assert_eq!(new("aAbBcC", "aA"), is("", 2, false));
    assert_eq!(new("aAbBcC", "xAyB"), is("xAyB", 0, false));
    assert_eq!(new("aA", ""), is("", 0, false));
    // The chat has more in the middle.
    assert_eq!(new("aBEgBgB", "aBgBgBgX"), is("gX", 7, true));
    let many = "gB".repeat(20_000);
    let began = std::time::Instant::now();
    assert_eq!(new(&many, &(many.clone() + "x")).0, "x");
    assert_eq!(new(&("aA".to_string() + &many), "aAbBgB").0, "bB");
    assert!(began.elapsed().as_secs() < 30, "{:?}", began.elapsed());
}

#[test]
fn what_was_said_here_is_found_again_in_codexs_file() {
    let run = |id: &str, c: &str| {
        event(
            "exec_command_end",
            json!({"call_id": id, "command": ["bash", "-lc", c], "stdout": "", "exit_code": 0}),
        )
    };
    let live = |i: Value| json!({"method": "item/completed", "params": {"item": i}}).to_string();
    let file = [
        event("user_message", json!({"message": "count"})),
        run("c1", "ls"),
        run("c2", "wc"),
        event("agent_message", json!({"message": "two"})),
        event("task_complete", json!({})),
    ];
    let mut o = Ours::default();
    o.add(1, &asked("count", json!([])));
    o.add(
        2,
        &live(json!({"type": "commandExecution", "id": "c1", "command": "bash -lc ls"})),
    );
    // The service died here.
    let new = new_in(&mut o, SessionKind::Codex, &file);
    assert_eq!(new, [tool("Command", "wc"), Said::Agent("two".into())]);
    // And here it was all told, one of them by another name.
    let mut o = Ours::default();
    o.add(1, &asked("count", json!([])));
    o.add(
        2,
        &live(json!({"type": "commandExecution", "id": "x", "command": "bash -lc ls"})),
    );
    o.add(
        3,
        &live(json!({"type": "agentMessage", "id": "m", "text": "two"})),
    );
    o.add(
        4,
        &json!({"method": "turn/completed", "params": {}}).to_string(),
    );
    assert_eq!(new_in(&mut o, SessionKind::Codex, &file), []);
}
