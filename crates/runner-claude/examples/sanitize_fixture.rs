//! Turn a raw stream-json recording into a fixture that is safe to commit.
//!
//! Raw recordings carry the recorder's plugins, MCP servers, hook output,
//! skills and home paths. This keeps only what the runner reads.
//!
//! ```sh
//! cargo run -p mellifer-runner-claude --example sanitize_fixture -- raw.jsonl out.jsonl [/path/to/replace=/work]...
//! ```

use serde_json::{Map, Value};

const INIT_KEEP: &[&str] = &[
    "type",
    "subtype",
    "session_id",
    "uuid",
    "cwd",
    "model",
    "permissionMode",
    "claude_code_version",
    "apiKeySource",
    "output_style",
];
const BUILTIN_TOOLS: &[&str] = &[
    "Bash",
    "Edit",
    "Glob",
    "Grep",
    "Read",
    "Write",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
    "Agent",
    "Task",
    "TodoWrite",
    "Skill",
];
const RESULT_DROP: &[&str] = &[
    "input_attachments_detail",
    "message_normalization_detail",
    "request_build_detail",
    "tool_schema_build_detail",
    "time_to_request_phases_ms",
];

fn keep(v: &Value, keys: &[&str]) -> Value {
    let mut m = Map::new();
    if let Some(o) = v.as_object() {
        for k in keys {
            if let Some(x) = o.get(*k) {
                m.insert((*k).to_string(), x.clone());
            }
        }
    }
    Value::Object(m)
}

fn sanitize(v: Value) -> Option<Value> {
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    let sub = v.get("subtype").and_then(Value::as_str).unwrap_or("");
    match (ty, sub) {
        // Hook output and the command list are the recorder's own setup.
        ("system", "hook_started" | "hook_response" | "commands_changed") => None,
        ("system", "init") => {
            let mut out = keep(&v, INIT_KEEP);
            let tools: Vec<Value> = v
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|t| t.as_str().is_some_and(|t| BUILTIN_TOOLS.contains(&t)))
                .cloned()
                .collect();
            out["tools"] = Value::Array(tools);
            Some(out)
        }
        ("result", _) => {
            let mut v = v;
            if let Some(o) = v.as_object_mut() {
                for k in RESULT_DROP {
                    o.remove(*k);
                }
            }
            Some(v)
        }
        _ => Some(v),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: sanitize_fixture <raw.jsonl> <out.jsonl> [FROM=TO]...";
    let raw = std::fs::read_to_string(args.next().ok_or(usage)?)?;
    let out_path = args.next().ok_or(usage)?;
    let mut replacements: Vec<(String, String)> = args
        .map(|a| {
            let (f, t) = a.split_once('=').expect("FROM=TO");
            (f.to_string(), t.to_string())
        })
        .collect();
    if let Some(home) = std::env::var_os("HOME") {
        replacements.push((home.to_string_lossy().into_owned(), "/Users/dev".into()));
    }
    let mut out = String::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let Some(v) = sanitize(serde_json::from_str(line)?) else {
            continue;
        };
        let mut s = serde_json::to_string(&v)?;
        for (f, t) in &replacements {
            s = s.replace(f.as_str(), t);
        }
        out.push_str(&s);
        out.push('\n');
    }
    std::fs::write(&out_path, out)?;
    eprintln!("wrote {out_path}");
    Ok(())
}
