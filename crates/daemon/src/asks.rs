//! Questions of claude and codex in a chat: what the agent wants to do and
//! its mode doesn't allow waits for the user here, instead of being refused.
//! The agents of `acp.rs` bring their own answers; these get ours. Whatever
//! the user says is told to the agent as "this once": what they allowed for
//! good is kept in our own store, and looked at when it asks again.

use std::collections::HashSet;

use mellifer_core::asks::{
    ANSWERED, ASKED, Allowed, AskKind, Choice, FileEdit, Means, NOTE, Question, START, beginning,
    without_cd,
};
use mellifer_core::{BoxHost, Id, Project, SessionKind, SessionState};
use mellifer_protocol::agents::AnswerParams;
use mellifer_runner_acp::clean;
use mellifer_runner_claude as claude;
use mellifer_runner_codex as codex;
use serde_json::{Value, json};

use crate::chats::{keep, live};
use crate::{Daemon, Error, Result, acp};

/// What is shown of a question. More can't be allowed.
const MAX_COMMAND: usize = 20_000;
const MAX_DETAIL: usize = 8000;
const MAX_FILE: usize = 40_000;
const MAX_FILES: usize = 20;
const MAX_PATH: usize = 4000;
const MAX_PATHS: usize = 100;
/// Claude runs PowerShell beside Bash; codex names the shell in its command.
const POWERSHELL: &str = " in PowerShell";

/// How the answer gets to the agent.
#[derive(Debug, Clone)]
pub(crate) enum Reply {
    Claude(claude::Talker, Box<claude::Ask>),
    Codex(codex::Talker, Box<codex::Ask>),
}

impl Reply {
    fn yes(&self) {
        match self {
            Self::Claude(t, a) => t.allow(a, &uuid()),
            Self::Codex(t, a) => t.allow(a),
        };
    }

    fn no(&self, why: &str) {
        match self {
            Self::Claude(t, a) => t.deny(a, why, &uuid()),
            Self::Codex(t, a) => t.deny(a, why),
        };
    }

    fn is(&self, theirs: &Value) -> bool {
        match self {
            Self::Claude(_, a) => theirs.as_str() == Some(&a.id),
            Self::Codex(_, a) => a.id == *theirs,
        }
    }
}

/// A question that waits, with its way back.
#[derive(Debug)]
pub(crate) struct Open {
    /// `Question::id`
    id: String,
    reply: Reply,
    /// The command that can be allowed for good.
    command: Option<Often>,
}

#[derive(Debug, Clone)]
struct Often {
    /// `Allowed::agent`
    agent: String,
    /// As seen from the chat's.
    folder: String,
    command: String,
}

/// A new name for a message, as claude wants them.
pub(crate) fn uuid() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the system gives random numbers");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|b| format!("{b:02x}")).collect();
    let parts = [&h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]];
    parts.join("-")
}

/// The questions of one answer.
pub(crate) struct Asks<'a> {
    pub d: &'a Daemon,
    pub id: Id,
    pub project: &'a Project,
    pub host: Option<BoxHost>,
    pub kind: SessionKind,
    /// Goes before the number of every question, so that it is the only one
    /// in its chat, and the same one when a box tells it again.
    after: i64,
    n: u32,
    /// Asked before another service took over.
    known: HashSet<String>,
}

/// A question as far as the agent says it.
struct Wants {
    q: Question,
    paths: Vec<String>,
    /// It may be allowed for good.
    often: bool,
}

impl<'a> Asks<'a> {
    pub fn new(
        d: &'a Daemon,
        id: Id,
        project: &'a Project,
        kind: SessionKind,
        after: i64,
        stored: &HashSet<String>,
    ) -> Result<Self> {
        let known = stored
            .iter()
            .filter_map(|e| serde_json::from_str::<Value>(e).ok())
            .filter(|e| e["type"] == ASKED)
            .filter_map(|e| e["id"].as_str().map(str::to_string))
            .collect();
        let on = project.box_name.as_deref();
        Ok(Self {
            d,
            id,
            project,
            host: on.map(|n| d.db(|s| s.box_named(n))).transpose()?,
            kind,
            after,
            n: 0,
            known,
        })
    }

    pub async fn claude(&mut self, t: &claude::Talker, a: claude::Ask) -> Result<()> {
        let w = self.of_claude(&a);
        self.ask(w, Reply::Claude(t.clone(), Box::new(a))).await
    }

    pub async fn codex(&mut self, t: &codex::Talker, a: codex::Ask) -> Result<()> {
        let w = self.of_codex(&a);
        self.ask(w, Reply::Codex(t.clone(), Box::new(a))).await
    }

    fn question(&self, kind: AskKind) -> Question {
        Question {
            goal: None,
            id: String::new(),
            session: self.id,
            chat: String::new(),
            agent: self.kind,
            title: String::new(),
            detail: String::new(),
            kind,
            command: None,
            paths: Vec::new(),
            edits: Vec::new(),
            outside: false,
            choices: Vec::new(),
            at: 0,
            shell: String::new(),
            folder: clean::exact(&self.project.path, MAX_PATH),
            machine: self.project.box_name.clone().unwrap_or_default(),
            cut: false,
            careful: false,
            reasons: true,
        }
    }

    fn of_claude(&self, a: &claude::Ask) -> Wants {
        let i = &a.input;
        let s = |k: &str| i[k].as_str();
        let mut often = !a.careful && !a.refused;
        let mut paths = Vec::new();
        let mut detail = Vec::new();
        let mut q;
        let command = s("command").filter(|_| matches!(a.tool.as_str(), "Bash" | "PowerShell"));
        let file = s("file_path").or(s("notebook_path"));
        match (command, file, a.tool.as_str()) {
            (Some(c), ..) => {
                q = self.question(AskKind::Command);
                q.shell = a.tool.clone();
                set_command(&mut q, c);
                if i["dangerouslyDisableSandbox"] == true {
                    detail.push("It runs outside of claude's own protection.".to_string());
                    often = false;
                }
                if i["run_in_background"] == true {
                    detail.push("It runs in the background.".into());
                }
                if a.moved {
                    q.folder.clear();
                    detail.push(
                        "Claude changed its folder before, so nobody can say here where this \
                         runs."
                            .into(),
                    );
                }
            }
            (_, Some(p), "Edit" | "MultiEdit" | "Write" | "NotebookEdit") => {
                q = self.question(AskKind::Edit);
                paths.push(p.to_string());
                q.edits = self.edits(p, &a.tool, i);
                if a.tool == "NotebookEdit" {
                    detail.push(match s("edit_mode") {
                        Some("delete") => format!("Deletes the cell {}.", cell(i)),
                        Some("insert") if i["cell_id"].is_null() => {
                            "Adds a cell at the start.".into()
                        }
                        Some("insert") => format!("Adds a cell after {}.", cell(i)),
                        _ => format!("Writes the cell {} anew.", cell(i)),
                    });
                }
            }
            (_, Some(p), "Read") => {
                q = self.question(AskKind::Read);
                paths.push(p.to_string());
            }
            _ => {
                q = self.question(AskKind::Other);
                q.title = format!("Use {}", clean::line(&a.tool, 200));
                detail.push(shown(i, &mut q.cut));
            }
        }
        let title = clean::line(&a.title, 500);
        if !title.is_empty() {
            q.title = title;
        }
        let reason = clean::exact(&clean::prose(&a.reason), 1000);
        if a.refused {
            detail.push(format!(
                "Claude's own safety check stopped this. If you allow it, claude tries once \
                 more, and the check may still say no.\n{reason}"
            ));
        } else if !reason.is_empty() {
            detail.push(format!("Why it asks: {reason}"));
        }
        if a.helper {
            detail.push("A helper that it started asks this.".into());
        }
        q.detail = detail.join("\n").trim().to_string();
        q.careful = a.careful;
        Wants { q, paths, often }
    }

    /// What a file would look like. Only its new text is known for a file on
    /// a box, or for one that can't be read.
    fn edits(&self, path: &str, tool: &str, i: &Value) -> Vec<FileEdit> {
        let pair = |v: &Value| {
            let of = |k: &str| v[k].as_str().unwrap_or_default().to_string();
            let all = v["replace_all"] == true;
            (Some(of("old_string")), of("new_string"), all)
        };
        let all = match (tool, i["edits"].as_array()) {
            ("MultiEdit", Some(all)) => all.iter().map(pair).collect(),
            ("Write", _) => {
                let new = i["content"].as_str().unwrap_or_default().to_string();
                let at = std::path::Path::new(&self.project.path).join(path);
                let old = match &self.host {
                    Some(_) => Some(String::new()),
                    // Not even looked at: it may be on another computer.
                    None if !acp::is_inside(std::path::Path::new(&self.project.path), path) => {
                        Some(String::new())
                    }
                    None => match std::fs::metadata(&at) {
                        Err(_) => None,
                        Ok(m) if m.is_file() && m.len() < 200_000 => {
                            Some(std::fs::read_to_string(&at).unwrap_or_default())
                        }
                        Ok(_) => Some(String::new()),
                    },
                };
                vec![(old, new, false)]
            }
            ("NotebookEdit", _) => {
                let new = i["new_source"].as_str().unwrap_or_default().to_string();
                let old = self.cell_text(path, i);
                match i["edit_mode"].as_str() {
                    Some("insert") => vec![(Some(String::new()), new, false)],
                    Some("delete") => {
                        let whole = format!("(all of the cell {})", cell(i));
                        let old = old.map_or(whole.clone(), |o| format!("{whole}\n{o}"));
                        vec![(Some(old), String::new(), false)]
                    }
                    _ => vec![(Some(old.unwrap_or_default()), new, false)],
                }
            }
            _ => vec![pair(i)],
        };
        let mut all: Vec<FileEdit> = all
            .into_iter()
            .map(|(old, new, everywhere)| FileEdit {
                everywhere,
                ..edit(path, old, &new)
            })
            .collect();
        if all.len() > MAX_FILES {
            all.truncate(MAX_FILES);
            all[MAX_FILES - 1].cut = true;
        }
        all
    }

    /// What a cell of a notebook in the project holds, if it can be read.
    fn cell_text(&self, path: &str, i: &Value) -> Option<String> {
        let root = std::path::Path::new(&self.project.path);
        if self.host.is_some() || !acp::is_inside(root, path) {
            return None;
        }
        let at = root.join(path);
        let small = |m: &std::fs::Metadata| m.is_file() && m.len() < 5_000_000;
        std::fs::metadata(&at).ok().filter(small)?;
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&at).ok()?).ok()?;
        let cells = v["cells"].as_array()?;
        let id = i["cell_id"].as_str()?;
        let nth = || cells.get(id.strip_prefix("cell-")?.parse::<usize>().ok()?);
        let c = cells.iter().find(|c| c["id"] == id).or_else(nth)?;
        match &c["source"] {
            Value::String(s) => Some(s.clone()),
            Value::Array(all) => Some(all.iter().filter_map(Value::as_str).collect()),
            _ => None,
        }
    }

    fn of_codex(&self, a: &codex::Ask) -> Wants {
        use codex::About;
        let p = &a.params;
        let mut often = false;
        let mut paths = Vec::new();
        let mut detail = Vec::new();
        let mut q;
        let reason = clean::exact(
            &clean::prose(p["reason"].as_str().unwrap_or_default()),
            1000,
        );
        match a.about {
            About::Command => {
                q = self.question(AskKind::Command);
                set_command(&mut q, p["command"].as_str().unwrap_or_default());
                let net = &p["networkApprovalContext"];
                let more = &p["additionalPermissions"];
                often = net.is_null() && more.is_null();
                if !net.is_null() {
                    let host = net["host"].as_str().unwrap_or("a host it doesn't name");
                    detail.push(format!(
                        "It reaches {} on the internet.",
                        clean::line(host, 300)
                    ));
                }
                if !more.is_null() {
                    detail.push(format!("With more rights: {}", shown(more, &mut q.cut)));
                }
                if often {
                    detail.push(
                        "It can run with all your rights, outside of codex's own protection."
                            .into(),
                    );
                }
            }
            About::Files => {
                q = self.question(AskKind::Edit);
                let all = a.changes.as_array().cloned().unwrap_or_default();
                for c in &all {
                    let path = c["path"].as_str().unwrap_or_default();
                    paths.push(path.to_string());
                    if let Some(to) = c.pointer("/kind/move_path").and_then(Value::as_str) {
                        paths.push(to.to_string());
                        detail.push(format!(
                            "{} moves to {}",
                            clean::exact(path, MAX_PATH),
                            clean::exact(to, MAX_PATH)
                        ));
                    }
                    let diff = c["diff"].as_str().unwrap_or_default();
                    let (old, new) = sides(c["kind"]["type"].as_str(), diff);
                    if q.edits.len() < MAX_FILES {
                        q.edits.push(edit(path, old, &new));
                    } else {
                        q.cut = true;
                    }
                }
                if all.is_empty() {
                    // Nobody can say yes to it here.
                    q.cut = true;
                    detail.push("Codex doesn't say which files.".into());
                }
                if let Some(root) = p["grantRoot"].as_str() {
                    q.careful = true;
                    detail.push(format!(
                        "A yes is also for its later changes in {}.",
                        clean::exact(root, MAX_PATH)
                    ));
                }
            }
            About::Rights => {
                q = self.question(AskKind::Other);
                q.careful = true;
                q.title = "More rights for the rest of this answer".into();
                detail.push(shown(&p["permissions"], &mut q.cut));
            }
            About::Tool => {
                q = self.question(AskKind::Other);
                let name = p["serverName"].as_str().unwrap_or_default();
                q.title = clean::line(p["message"].as_str().unwrap_or_default(), 500);
                detail.push(format!("From the server {}.", clean::line(name, 200)));
                detail.push(shown(&p["_meta"]["tool_params"], &mut q.cut));
            }
            About::Other => {
                q = self.question(AskKind::Other);
                q.careful = true;
                q.title = "Go on with a command that runs".into();
                detail.push(shown(p, &mut q.cut));
            }
        }
        if let Some(dir) = p["cwd"].as_str().filter(|d| !d.is_empty()) {
            q.folder = clean::exact(dir, MAX_PATH);
        }
        if !reason.is_empty() {
            detail.push(format!("Why it asks: {reason}"));
        }
        q.detail = detail.join("\n").trim().to_string();
        Wants { q, paths, often }
    }

    async fn ask(&mut self, w: Wants, reply: Reply) -> Result<()> {
        let Wants {
            mut q,
            paths,
            often,
        } = w;
        let long = |p: &String| p.chars().count() > MAX_PATH;
        q.cut |= paths.len() > MAX_PATHS || paths.iter().any(long) || q.edits.iter().any(|e| e.cut);
        self.n += 1;
        q.id = format!("{}-{}", self.after, self.n);
        // Hidden signs and what was cut: nothing to allow for good.
        let raw = match &reply {
            Reply::Claude(_, a) => a.input["command"].as_str(),
            Reply::Codex(_, a) => a.params["command"].as_str(),
        };
        let shell = match &reply {
            Reply::Claude(_, a) if a.tool == "PowerShell" => POWERSHELL,
            _ => "",
        };
        let often = often && !q.cut && !q.folder.is_empty();
        let command = raw
            .filter(|c| often && q.command.as_deref() == Some(*c))
            .map(|c| Often {
                agent: format!("{}{shell}", self.kind.as_str()),
                folder: relative(&self.project.path, &q.folder),
                command: match self.kind {
                    SessionKind::Claude => without_cd(c, &self.project.path).to_string(),
                    _ => c.to_string(),
                },
            });
        let place = (self.project.id, self.id);
        if let Some(o) = &command
            && self
                .d
                .db(|s| s.is_allowed(place, &o.agent, &o.folder, &o.command))?
        {
            // The command itself is in the feed.
            reply.yes();
            return Ok(());
        }
        q.paths = paths
            .iter()
            .take(MAX_PATHS)
            .map(|p| clean::exact(p, MAX_PATH))
            .collect();
        q.outside = !paths.is_empty()
            && !match &self.host {
                None => {
                    let root = std::path::Path::new(&self.project.path);
                    paths.iter().all(|p| acp::is_inside(root, p))
                }
                Some(h) => acp::are_inside(self.d, h, &self.project.path, &paths).await,
            };
        q.choices = choices(&q, command.as_ref().map(|o| o.command.as_str()));
        let mut e = serde_json::to_value(&q).unwrap_or_default();
        e["type"] = json!(ASKED);
        if !self.known.contains(&q.id) {
            keep(self.d, self.id, &e.to_string(), 0.0, false)?;
        }
        q.chat = self.d.db(|s| s.session(self.id))?.title;
        q.at = mellifer_store::now();
        if let Some(l) = live(self.d).get_mut(&self.id) {
            l.open.push(Open {
                id: q.id.clone(),
                reply,
                command,
            });
            l.questions.push(q);
            l.now.waits(Some(acp::YOU));
        }
        self.d.wake();
        Ok(())
    }

    /// The agent doesn't wait for this answer any more.
    pub fn settle(&self, theirs: &Value) -> Result<()> {
        let gone = {
            let mut chats = live(self.d);
            chats.get_mut(&self.id).and_then(|l| {
                let at = l.open.iter().position(|o| o.reply.is(theirs))?;
                let id = l.open.remove(at).id;
                l.questions.retain(|q| q.id != id);
                if l.questions.is_empty() {
                    l.now.waits(None);
                }
                Some(id)
            })
        };
        if let Some(q) = gone {
            let e = acp::answered(&q, None, "", Means::Unclear, "stop");
            keep(self.d, self.id, &e, 0.0, false)?;
            self.d.wake();
        }
        Ok(())
    }
}

fn choices(q: &Question, command: Option<&str>) -> Vec<Choice> {
    let c = |id: &str, name: String, means| Choice {
        id: id.into(),
        name,
        means,
    };
    let mut all = vec![c("once", "Allow once".into(), Means::Once)];
    if let Some(cmd) = command.filter(|_| !q.careful) {
        all.push(c("chat", "Always in this chat".into(), Means::Always));
        all.push(c("project", "Always in this project".into(), Means::Always));
        if let Some(b) = beginning(cmd) {
            let name = format!("Always “{b} …” in this project");
            all.push(c("prefix", name, Means::Always));
        }
    }
    if q.cut {
        all.clear();
    }
    all.push(c("no", "Don't allow".into(), Means::No));
    all
}

fn set_command(q: &mut Question, command: &str) {
    q.cut = command.chars().count() > MAX_COMMAND;
    q.command = Some(clean::exact(command, MAX_COMMAND));
}

/// The name of a notebook's cell.
fn cell(i: &Value) -> String {
    clean::line(i["cell_id"].as_str().unwrap_or("without a name"), 200)
}

/// All of `v` for the user to read.
fn shown(v: &Value, cut: &mut bool) -> String {
    let text = match v {
        Value::Null => String::new(),
        v => serde_json::to_string_pretty(v).unwrap_or_default(),
    };
    *cut |= text.chars().count() > MAX_DETAIL;
    clean::exact(&text, MAX_DETAIL)
}

fn edit(path: &str, old: Option<String>, new: &str) -> FileEdit {
    let long = |s: &str| s.chars().count() > MAX_FILE;
    let short = |s: &str| s.chars().take(MAX_FILE).collect::<String>();
    FileEdit {
        path: clean::exact(path, MAX_PATH),
        cut: long(new) || old.as_deref().is_some_and(long),
        old: old.as_deref().map(short),
        new: short(new),
        everywhere: false,
    }
}

/// The two sides of a change as codex tells it: the whole text of a new file
/// or of one that goes, or else a unified diff.
fn sides(kind: Option<&str>, diff: &str) -> (Option<String>, String) {
    match kind {
        Some("add") => return (None, diff.into()),
        Some("delete") => return (Some(diff.into()), String::new()),
        _ => {}
    }
    let (mut old, mut new) = (String::new(), String::new());
    let add = |to: &mut String, l: &str| {
        to.push_str(l);
        to.push('\n');
    };
    let mut inside = false;
    for l in diff.lines() {
        if l.starts_with("@@") {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        match l.split_at_checked(1) {
            Some(("-", l)) => add(&mut old, l),
            Some(("+", l)) => add(&mut new, l),
            Some((" ", l)) => {
                add(&mut old, l);
                add(&mut new, l);
            }
            _ => {}
        }
    }
    (Some(old), new)
}

/// `dir` as seen from `root`; empty for `root` itself.
fn relative(root: &str, dir: &str) -> String {
    let same = |p: &str| p.trim_end_matches(['/', '\\']).replace('\\', "/");
    let (root, whole) = (same(root), same(dir));
    match whole.strip_prefix(&root) {
        Some("") => String::new(),
        Some(rest) if rest.starts_with('/') => rest[1..].to_string(),
        _ => dir.to_string(),
    }
}

/// The user's answer. Not every question is one of ours.
pub(crate) fn answer(d: &Daemon, p: &AnswerParams) -> Result<bool> {
    // Whoever calls this may speak for a phone or a messenger. The app and the
    // command line go to `gate::answer`.
    if p.question.starts_with(START) {
        return Err(Error::Invalid(
            "this has to be read on the computer itself: in the app, or with `mellifer allow`"
                .into(),
        ));
    }
    let taken = {
        let mut chats = live(d);
        let l = chats.get_mut(&p.id);
        l.and_then(|l| {
            let open = l.open.iter().position(|o| o.id == p.question)?;
            let at = l.questions.iter().position(|q| q.id == p.question)?;
            if !l.questions[at].takes(&p.choice) {
                return Some(Err(Error::Invalid(
                    "the agent didn't offer this answer".into(),
                )));
            }
            let taken = (l.questions.remove(at), l.open.remove(open));
            if l.questions.is_empty() {
                l.now.waits(None);
            }
            Some(Ok(taken))
        })
        .transpose()?
    };
    let Some((q, open)) = taken else {
        return acp::answer_agent(d, p.id, &p.question, &p.choice);
    };
    let c = q.choices.iter().find(|c| c.id == p.choice);
    let (name, means) = c.map_or(("", Means::Unclear), |c| (c.name.as_str(), c.means));
    let project = d.db(|s| s.session(p.id))?.project_id;
    let rule = |session_id, o: &Often| Allowed {
        project_id: project,
        session_id,
        agent: o.agent.clone(),
        folder: o.folder.clone(),
        command: o.command.clone(),
        ..Default::default()
    };
    let often = open.command.as_ref().and_then(|o| match &*p.choice {
        "chat" => Some(rule(Some(p.id), o)),
        "project" => Some(rule(None, o)),
        "prefix" => Some(Allowed {
            command: beginning(&o.command)?,
            prefix: true,
            ..rule(None, o)
        }),
        _ => None,
    });
    let why = clean::exact(clean::prose(&p.reason).trim(), 2000);
    let mut e: Value =
        serde_json::from_str(&acp::answered(&q.id, Some(&p.choice), name, means, "you"))
            .unwrap_or_default();
    if means == Means::No && !why.is_empty() {
        e["reason"] = json!(why);
    }
    // The agent waits whatever happens to our notes.
    let noted = often
        .map(|a| d.db(|s| s.allow(&a)))
        .unwrap_or(Ok(()))
        .and(keep(d, p.id, &e.to_string(), 0.0, false));
    match means {
        Means::Once | Means::Always => open.reply.yes(),
        _ => open.reply.no(&why),
    }
    d.wake();
    noted.map(|()| true)
}

const RESTARTED: &str = "Mellifer’s service stopped while the agent waited for your answer. What \
                         it asked for was not done. Write to it to go on.";

/// The service ends, and with it what waits on this computer.
pub(crate) fn give_up(d: &Daemon, id: Id) {
    let waits = live(d).get(&id).is_some_and(|l| !l.questions.is_empty());
    let waits = waits || crate::gate::holds(d, id);
    if waits {
        note(d, id);
    }
}

fn note(d: &Daemon, id: Id) {
    let e = json!({"type": NOTE, "text": RESTARTED}).to_string();
    if let Err(e) = keep(d, id, &e, 0.0, false) {
        eprintln!("melliferd: chat {id}: {e}");
    }
}

/// Say it for the chats of a service that was killed.
pub(crate) fn recover(d: &Daemon) {
    let all = d.db(|s| s.sessions()).unwrap_or_default();
    let failed = |s: &&mellifer_core::Session| {
        s.kind.is_chat()
            && s.state == SessionState::Failed
            && s.error
                .as_deref()
                .is_some_and(|e| e.contains("restarted during"))
    };
    for s in all.iter().filter(failed) {
        let last = d.db(|st| st.last_session_seq(s.id)).unwrap_or_default();
        // Nothing of an answer comes after a question that waits.
        let end = d.db(|st| st.session_events(s.id, (last - 30).max(0), 30));
        let mut open = HashSet::new();
        for e in end.unwrap_or_default() {
            let v: Value = serde_json::from_str(&e.json).unwrap_or_default();
            let id = |k: &str| v[k].as_str().unwrap_or_default().to_string();
            match v["type"].as_str() {
                Some(ASKED) => {
                    open.insert(id("id"));
                }
                Some(ANSWERED) => {
                    open.remove(&id("question"));
                }
                Some(NOTE) if v["text"] == RESTARTED => open.clear(),
                _ => {}
            }
        }
        if !open.is_empty() {
            note(d, s.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_for_messages_are_uuids() {
        let (a, b) = (uuid(), uuid());
        assert_ne!(a, b);
        let lens: Vec<usize> = a.split('-').map(str::len).collect();
        assert_eq!(lens, [8, 4, 4, 4, 12]);
        assert_eq!(&a[14..15], "4");
    }

    #[test]
    fn folders_are_seen_from_the_chats() {
        assert_eq!(relative("/w/web", "/w/web/"), "");
        assert_eq!(relative("/w/web", "/w/web/sub"), "sub");
        assert_eq!(relative("/w/web", "/w/web2"), "/w/web2");
        assert_eq!(relative("C:\\w", "C:\\w\\a\\b"), "a/b");
        assert_eq!(relative("/w", "/"), "/");
    }

    #[test]
    fn a_diff_has_two_sides() {
        let d = "--- a\n+++ b\n@@ -1,2 +1,2 @@\n same\n-old\n+new\n";
        assert_eq!(
            sides(Some("update"), d),
            (Some("same\nold\n".into()), "same\nnew\n".into())
        );
        assert_eq!(sides(Some("add"), "x"), (None, "x".into()));
        assert_eq!(sides(Some("delete"), "x"), (Some("x".into()), "".into()));
    }
}
