//! What a chat's events tell about its changes: which step wrote a hunk, and
//! whether what the agent says about tests is what its commands showed.
//!
//! Both say nothing when they aren't sure. Read from claude's stream-json and
//! codex's app-server messages.

use std::collections::HashMap;

use serde_json::Value;

use super::{Hunk, Kind};
use crate::ends::inside;
use crate::remote::printable;
use crate::said::{BRANCHED, USER_MESSAGE};

mod claims;
mod shell;
mod wrote;

pub use wrote::Wrote;

pub use claims::{Claim, Found};
use shell::Ran;

/// The step that wrote a hunk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Why {
    /// The number of the event.
    pub event: i64,
    pub said: String,
    pub asked: String,
}

/// One place that an edit changed: the lines before and after, and which of
/// them are new or gone (`true`).
#[derive(Debug, Clone, Default)]
struct Place {
    old: Vec<(String, bool)>,
    new: Vec<(String, bool)>,
    /// The first and last lines may be parts of a line.
    loose: bool,
}

#[derive(Debug, Clone)]
struct Edit {
    path: String,
    places: Vec<Place>,
    why: Why,
}

/// What happened, in order, as far as the claims care.
#[derive(Debug, Clone)]
enum Step {
    Ran {
        event: i64,
        ran: Vec<Ran>,
    },
    /// This file changed.
    Changed(String),
    /// Something may have changed files, or run tests, or both.
    Unclear {
        files: bool,
        checks: bool,
    },
}

/// A tool call without a result.
#[derive(Debug, Clone)]
struct Open {
    name: String,
    input: Value,
    why: Why,
}

/// Follows the events of one chat, or one run of a goal.
#[derive(Debug, Clone, Default)]
pub struct Chat {
    root: String,
    /// The last event taken in.
    pub seq: i64,
    asked: String,
    /// The agent's last words, and those of its helpers by their call.
    said: String,
    helpers: HashMap<String, String>,
    open: HashMap<String, Open>,
    edits: Vec<Edit>,
    steps: Vec<Step>,
}

const MOST: usize = 400;

fn brief(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let all = words.join(" ");
    let mut s = printable(&all, MOST);
    if s.chars().count() == MOST {
        s.push('…');
    }
    s
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}

/// The text of a tool's result: a string or blocks of text.
fn output(b: &Value) -> String {
    match &b["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let texts: Vec<&str> = a.iter().filter_map(|x| x["text"].as_str()).collect();
            texts.join("\n")
        }
        _ => String::new(),
    }
}

impl Place {
    /// From lines that begin with a space, `-` or `+`.
    fn from_diff<'a>(lines: impl Iterator<Item = &'a str>) -> Place {
        let mut p = Place::default();
        for l in lines {
            let l = l.strip_suffix('\r').unwrap_or(l);
            let (sign, text) = match l.chars().next() {
                Some(c @ ('+' | '-' | ' ')) => (c, l[1..].to_string()),
                Some('\\') => continue,
                _ => (' ', l.to_string()),
            };
            if sign != '+' {
                p.old.push((text.clone(), sign == '-'));
            }
            if sign != '-' {
                p.new.push((text, sign == '+'));
            }
        }
        p
    }

    /// A text that took the place of another.
    fn from_text(old: &str, new: &str) -> Place {
        let lines = |s: &str| -> Vec<String> { s.lines().map(str::to_string).collect() };
        let (old, new) = (lines(old), lines(new));
        let least = old.len().min(new.len());
        let head = (0..least).take_while(|i| old[*i] == new[*i]).count();
        let tail = (1..=least - head)
            .take_while(|k| old[old.len() - k] == new[new.len() - k])
            .count();
        let mark = |v: Vec<String>| -> Vec<(String, bool)> {
            let end = v.len() - tail;
            let v = v.into_iter().enumerate();
            v.map(|(i, l)| (l, i >= head && i < end)).collect()
        };
        Place {
            old: mark(old),
            new: mark(new),
            loose: true,
        }
    }

    /// Whether `run`, lines next to each other in a file, came from here.
    fn holds(&self, run: &[&str], kind: Kind) -> bool {
        let side = if kind == Kind::Added {
            &self.new
        } else {
            &self.old
        };
        let last = side.len().saturating_sub(1);
        side.windows(run.len()).enumerate().any(|(at, w)| {
            let same = w.iter().zip(run).enumerate().all(|(k, ((have, _), want))| {
                have == want
                    || (self.loose && at + k == 0 && last > 0 && want.ends_with(have.as_str()))
                    || (self.loose && at + k == last && last > 0 && want.starts_with(have.as_str()))
                    || (self.loose && last == 0 && want.contains(have.as_str()))
            });
            // Not only lines that were there already.
            let ink = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).count();
            let new = w.iter().filter(|(_, new)| *new).map(|(l, _)| ink(l));
            same && new.sum::<usize>() >= 8 && w.iter().all(|(l, new)| *new || ink(l) < 8)
        })
    }
}

impl Chat {
    /// `root`: the folder the agent works in.
    pub fn new(root: &str) -> Chat {
        Chat {
            root: root.into(),
            ..Chat::default()
        }
    }

    /// Take in the event `seq`.
    pub fn see(&mut self, seq: i64, e: &Value) {
        self.seq = seq;
        // What was done before is in another chat.
        if e["type"] == BRANCHED {
            self.steps.push(Step::Unclear {
                files: true,
                checks: true,
            });
        }
        if e["type"] == USER_MESSAGE {
            self.asked = brief(str_of(e, "text"));
            self.said.clear();
        } else if e["method"].is_string() {
            self.see_codex(seq, e);
        } else {
            self.see_claude(seq, e);
        }
    }

    /// What a run of a goal was told to do, which is in no event.
    pub fn task(&mut self, text: &str) {
        self.asked = brief(text);
    }

    fn see_claude(&mut self, seq: i64, e: &Value) {
        let kind = str_of(e, "type");
        let by = e["parent_tool_use_id"].as_str();
        let blocks = e.pointer("/message/content").and_then(Value::as_array);
        for b in blocks.into_iter().flatten() {
            match (kind, str_of(b, "type")) {
                ("assistant", "text") => {
                    let t = str_of(b, "text");
                    match by {
                        _ if t.trim().is_empty() => {}
                        Some(h) => {
                            self.helpers.insert(h.into(), brief(t));
                        }
                        None => self.said = t.into(),
                    }
                }
                ("assistant", "tool_use") => {
                    let said = match by {
                        Some(h) => self.helpers.get(h).cloned().unwrap_or_default(),
                        None => brief(&self.said),
                    };
                    let why = Why {
                        event: seq,
                        said,
                        asked: self.asked.clone(),
                    };
                    let open = Open {
                        name: str_of(b, "name").into(),
                        input: b["input"].clone(),
                        why,
                    };
                    self.open.insert(str_of(b, "id").into(), open);
                }
                ("user", "tool_result") => {
                    if let Some(o) = self.open.remove(str_of(b, "tool_use_id")) {
                        self.ended(o, b, &e["tool_use_result"]);
                    }
                }
                _ => {}
            }
        }
    }

    /// A tool of claude's is done. `more` is what it says for programs.
    fn ended(&mut self, o: Open, b: &Value, more: &Value) {
        let bad = b["is_error"] == true;
        match o.name.as_str() {
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
                let i = &o.input;
                let path = i["file_path"].as_str().or(i["notebook_path"].as_str());
                let Some(path) = path.filter(|_| !bad) else {
                    return;
                };
                let places = places(i, more);
                self.wrote(path, places, o.why);
            }
            "Bash" | "PowerShell" => {
                let command = str_of(&o.input, "command");
                let later = o.input["run_in_background"] == true
                    || more["backgroundTaskId"].is_string()
                    || more["interrupted"] == true;
                let text = output(b);
                let code = match (bad, text.strip_prefix("Exit code ")) {
                    (false, _) => Some(0),
                    (true, Some(t)) => {
                        let end = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
                        t[..end].parse().ok()
                    }
                    // Refused, or out of time.
                    (true, None) => None,
                };
                // Claude looks which files its commands changed.
                let files = more
                    .pointer("/bashEditDiff/files")
                    .and_then(Value::as_array);
                let changed = files.into_iter().flatten();
                let changed: Vec<(String, Vec<Place>)> = changed
                    .filter_map(|f| {
                        let path = f["filePath"].as_str()?.to_string();
                        Some((path, hunks(&f["hunks"])))
                    })
                    .collect();
                self.ran(o.why, command, code.filter(|_| !later), &text, changed);
            }
            // A helper's own calls may not be told.
            "Agent" | "Task" | "Workflow" => self.steps.push(Step::Unclear {
                files: true,
                checks: true,
            }),
            n if n.starts_with("mcp__") => self.steps.push(Step::Unclear {
                files: false,
                checks: true,
            }),
            _ => {}
        }
    }

    fn see_codex(&mut self, seq: i64, e: &Value) {
        if e["method"] != "item/completed" {
            return;
        }
        let i = &e["params"]["item"];
        let done = !matches!(str_of(i, "status"), "failed" | "declined");
        let why = || Why {
            event: seq,
            said: brief(&self.said),
            asked: self.asked.clone(),
        };
        match str_of(i, "type") {
            "agentMessage" => {
                let t = str_of(i, "text");
                if !t.trim().is_empty() {
                    self.said = t.into();
                }
            }
            "commandExecution" if str_of(i, "status") != "declined" => {
                let command = match &i["command"] {
                    Value::Array(a) => {
                        let words: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
                        words.join(" ")
                    }
                    c => c.as_str().unwrap_or_default().to_string(),
                };
                let text = str_of(i, "aggregatedOutput");
                let code = i["exitCode"].as_i64();
                self.ran(why(), shell::unwrap(&command), code, text, Vec::new());
            }
            "fileChange" if done => {
                let why = why();
                for c in i["changes"].as_array().into_iter().flatten() {
                    let kind = c["kind"].as_str().or(c["kind"]["type"].as_str());
                    let diff = str_of(c, "diff");
                    let places = match kind {
                        // The whole file, as it is.
                        Some(k @ ("add" | "delete"))
                            if !diff.lines().all(|l| l.starts_with(['+', '-', '@'])) =>
                        {
                            let mut p = match k {
                                "add" => Place::from_text("", diff),
                                _ => Place::from_text(diff, ""),
                            };
                            p.loose = false;
                            vec![p]
                        }
                        _ => {
                            let lines: Vec<&str> = diff
                                .lines()
                                .filter(|l| !l.starts_with("--- ") && !l.starts_with("+++ "))
                                .collect();
                            lines
                                .split(|l| l.starts_with("@@"))
                                .map(|p| Place::from_diff(p.iter().copied()))
                                .collect()
                        }
                    };
                    let to = c.pointer("/kind/move_path").and_then(Value::as_str);
                    self.wrote(to.unwrap_or(str_of(c, "path")), places, why.clone());
                }
            }
            "mcpToolCall" | "collabAgentToolCall" => self.steps.push(Step::Unclear {
                files: true,
                checks: true,
            }),
            _ => {}
        }
    }

    fn wrote(&mut self, path: &str, places: Vec<Place>, why: Why) {
        let path = inside(path, &self.root);
        self.steps.push(Step::Changed(path.clone()));
        self.edits.push(Edit { path, places, why });
    }

    /// A command is done. `code`: `None` when nobody knows how it ended.
    /// `changed`: the files it is known to have changed.
    fn ran(
        &mut self,
        why: Why,
        command: &str,
        code: Option<i64>,
        out: &str,
        changed: Vec<(String, Vec<Place>)>,
    ) {
        let c = shell::read(command, code, out);
        let event = why.event;
        if c.after && !c.ran.is_empty() {
            self.steps.push(Step::Ran {
                event,
                ran: c.ran.clone(),
            });
        }
        if c.before || c.after || c.opaque {
            self.steps.push(Step::Unclear {
                files: c.before || c.after,
                checks: c.opaque,
            });
        }
        for (path, places) in changed {
            self.wrote(&path, places, why.clone());
        }
        // Its checks saw what it had changed.
        if !c.after && !c.ran.is_empty() {
            self.steps.push(Step::Ran { event, ran: c.ran });
        }
    }

    /// The step that wrote this hunk of `path`, if only one can have.
    pub fn why(&self, path: &str, h: &Hunk) -> Option<Why> {
        let mut runs: Vec<(Kind, Vec<&str>)> = Vec::new();
        for l in &h.lines {
            // Not all of the line is here to compare.
            if l.cut > 0 {
                return None;
            }
            match runs.last_mut() {
                Some((k, r)) if *k == l.kind => r.push(&l.text),
                _ => runs.push((l.kind, vec![&l.text])),
            }
        }
        // Lines that were changed twice are gone from the first text, not from
        // the one the last step found: what counts is who wrote the new ones.
        let mut needed = Vec::new();
        for (i, (kind, run)) in runs.iter().enumerate() {
            let replaced =
                *kind == Kind::Removed && runs.get(i + 1).is_some_and(|(k, _)| *k == Kind::Added);
            if *kind != Kind::Same && !replaced {
                needed.push((*kind, trimmed(run)));
            }
        }
        needed.retain(|(_, r)| !r.is_empty());
        if needed.is_empty() {
            return None;
        }
        let mut found = self.edits.iter().filter(|e| {
            e.path == path
                && needed
                    .iter()
                    .all(|(kind, run)| e.places.iter().any(|p| p.holds(run, *kind)))
        });
        let one = found.next()?;
        found.next().is_none().then(|| one.why.clone())
    }

    /// Whether this chat wrote to `path` itself.
    pub fn touched(&self, path: &str) -> bool {
        self.edits.iter().any(|e| e.path == path)
    }

    /// What its last words say about tests, builds and checks.
    pub fn claims(&self) -> Vec<Claim> {
        claims::check(&self.said, &self.steps)
    }
}

/// Without empty lines at both ends: git and the agents disagree about them.
fn trimmed<'a, 'b>(run: &'b [&'a str]) -> &'b [&'a str] {
    let full = |l: &&str| !l.trim().is_empty();
    match (run.iter().position(full), run.iter().rposition(full)) {
        (Some(a), Some(b)) => &run[a..=b],
        _ => &[],
    }
}

fn hunks(v: &Value) -> Vec<Place> {
    let all = v.as_array().into_iter().flatten();
    all.map(|h| {
        let lines = h["lines"].as_array().into_iter().flatten();
        Place::from_diff(lines.filter_map(Value::as_str))
    })
    .collect()
}

/// What an edit of claude's changed, from its result if that says so.
fn places(input: &Value, more: &Value) -> Vec<Place> {
    let patch = hunks(&more["structuredPatch"]);
    if !patch.is_empty() {
        return patch;
    }
    let text = |v: &Value, k: &str| str_of(v, k).replace('\r', "");
    if let Some(all) = input["content"].as_str() {
        let mut p = Place::from_text(more["originalFile"].as_str().unwrap_or(""), all);
        p.loose = false;
        return vec![p];
    }
    let one = |v: &Value| Place::from_text(&text(v, "old_string"), &text(v, "new_string"));
    match input["edits"].as_array() {
        Some(all) => all.iter().map(one).collect(),
        None => vec![one(input)],
    }
}
