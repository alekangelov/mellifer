//! The agents Mellifer can run, as data.
//!
//! An [`Agent`] is a name. What it is called, how it is started and what it
//! can do is its [`AgentInfo`]. Code asks for the ability it needs
//! ([`Can`]), never for the name, so a new agent is a new entry in a list.
//!
//! A name this version doesn't know (from a newer app, or an agent the user
//! removed) is still a name: it can be read, listed and shown. Only running
//! it fails.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::SessionKind;
use crate::session::ChatMode;

/// The name of an agent that isn't built into the types.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(&'static str);

/// Stands for everything that can't be a name.
pub const UNKNOWN: &str = "unknown";
const MAX_ID: usize = 40;
/// Names live as long as the program. Nobody has this many agents.
const MAX_NAMES: usize = 2000;

/// Lowercase letters, digits and `-`, starting with a letter: it ends up in
/// the database, in events and in file names.
pub fn is_id(s: &str) -> bool {
    s.len() <= MAX_ID
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

impl Name {
    fn new(s: &str) -> Option<Name> {
        static NAMES: OnceLock<Mutex<BTreeSet<&'static str>>> = OnceLock::new();
        if !is_id(s) {
            return None;
        }
        let all = NAMES.get_or_init(Default::default);
        let mut all = all.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = all.get(s) {
            return Some(Name(n));
        }
        if all.len() >= MAX_NAMES {
            return None;
        }
        let n: &'static str = Box::leak(s.to_string().into_boxed_str());
        all.insert(n);
        Some(Name(n))
    }

    pub fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Which agent. Crews default to claude.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Agent {
    #[default]
    Claude,
    Codex,
    /// Any other, by name. It may be one this version doesn't know.
    Other(Name),
}

impl Agent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Other(n) => n.as_str(),
        }
    }

    /// `None` for what can't be the name of an agent.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "terminal" => None,
            _ => Name::new(s).map(Self::Other),
        }
    }

    /// Never fails: what can't be a name becomes [`UNKNOWN`].
    pub fn read(s: &str) -> Self {
        Self::parse(s).unwrap_or(Self::Other(Name(UNKNOWN)))
    }
}

impl fmt::Display for Agent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<Agent> for SessionKind {
    fn from(a: Agent) -> Self {
        match a {
            Agent::Claude => Self::Claude,
            Agent::Codex => Self::Codex,
            Agent::Other(n) => Self::Other(n),
        }
    }
}

/// Text, or anything at all from a newer version.
pub(crate) fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_str().unwrap_or_default().to_string())
}

impl Serialize for Agent {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Agent {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::read(&text(d)?))
    }
}

/// What Mellifer talks to an agent with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum How {
    /// Claude's own stream of JSON.
    Claude,
    /// codex app-server.
    Codex,
    /// The Agent Client Protocol.
    Acp,
    /// Only a program in a terminal.
    Terminal,
    /// From a newer version.
    #[default]
    #[serde(other)]
    Unknown,
}

impl How {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Acp => "acp",
            Self::Terminal => "terminal",
            Self::Unknown => UNKNOWN,
        }
    }
}

/// What an agent can do in Mellifer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Can {
    /// Conversations. Without it, only a terminal.
    pub chat: bool,
    /// What it can do was asked of the program itself. Until then `models`,
    /// `effort`, `plan`, `images`, `cost`, `tokens`, `commands` and `resume`
    /// of an agent that speaks the protocol are not known, and false.
    pub known: bool,
    pub models: bool,
    pub effort: bool,
    /// Has a mode that only reads, for "plan only".
    pub plan: bool,
    /// Says what an answer cost.
    pub cost: bool,
    pub tokens: bool,
    pub images: bool,
    pub pdfs: bool,
    /// `/` commands.
    pub commands: bool,
    /// Goes on in its own session. Without it, it is told the conversation
    /// again with every message.
    pub resume: bool,
    /// An answer can be stopped, and what was done so far stays.
    pub stop: bool,
    /// Asks the user before it acts.
    pub asks: bool,
    /// Mellifer can hold it in a sandbox.
    pub sandbox: bool,
    /// Works on a goal's tasks.
    pub crew: bool,
    /// Plans goals.
    pub lead: bool,
    pub second_look: bool,
    /// Stops by itself at an amount of dollars.
    pub cap: bool,
    /// Can go on by itself when the plan's limit is back.
    pub waits: bool,
    /// Plain sentences on what is not offered and why.
    pub notes: Vec<String>,
}

/// Everything there is to say about one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub id: Agent,
    pub name: String,
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub how: How,
    /// The program and its arguments, as they are passed on. Never a line
    /// for a shell.
    #[serde(default)]
    pub command: Vec<String>,
    /// Added by the user.
    #[serde(default)]
    pub own: bool,
    /// What to type to install it. Mellifer never does.
    #[serde(default)]
    pub install: String,
    #[serde(default)]
    pub link: String,
    /// The program and arguments that sign in, in a terminal. Empty when
    /// none is known.
    #[serde(default)]
    pub sign_in: Vec<String>,
    /// Where its command was read.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub can: Can,
}

/// The same with how it is on one computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentHere {
    #[serde(flatten)]
    pub agent: AgentInfo,
    /// Where its program is. `None` when it isn't there.
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    /// Why it can't be used here, for the user.
    #[serde(default)]
    pub problem: Option<String>,
    /// When it last did something for Mellifer here (Unix seconds): a chat's
    /// answer or a test. `None`: not tried.
    #[serde(default)]
    pub tried_at: Option<i64>,
}

/// An agent or a program of the user's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnAgent {
    /// Empty for a new one: it is made from the name.
    #[serde(default)]
    pub id: String,
    pub name: String,
    /// `acp` for chats, `terminal` for anything else.
    pub how: How,
    pub command: Vec<String>,
}

impl OwnAgent {
    /// `Err` is for the user.
    pub fn check(&self) -> Result<(), String> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 60 || name.contains(char::is_control) {
            return Err("Give it a name of at most 60 characters.".into());
        }
        if !matches!(self.how, How::Acp | How::Terminal) {
            return Err("Say whether it is for chats or for a terminal.".into());
        }
        check_command(&self.command)
    }

    pub fn info(&self) -> AgentInfo {
        let acp = self.how == How::Acp;
        AgentInfo {
            id: Agent::read(&self.id),
            name: self.name.trim().into(),
            maker: String::new(),
            how: self.how,
            command: self.command.clone(),
            own: true,
            install: String::new(),
            link: String::new(),
            sign_in: Vec::new(),
            source: String::new(),
            can: if acp { acp_can() } else { Can::default() },
        }
    }
}

/// Whether a command can be started safely and says what it is.
pub fn check_command(command: &[String]) -> Result<(), String> {
    let Some(bin) = command.first().filter(|b| !b.trim().is_empty()) else {
        return Err("Say which program to start.".into());
    };
    if command.len() > 64 || command.iter().any(|a| a.len() > 4000) {
        return Err("This command is too long.".into());
    }
    if command.iter().any(|a| a.contains(char::is_control)) {
        return Err("The command holds a line break or another character it can't have.".into());
    }
    if bin.starts_with('-') || bin.trim() != bin {
        return Err(format!("{bin:?} is not a program."));
    }
    let b = bin.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let full =
        bin.starts_with('/') || (drive && matches!(b[2], b'/' | b'\\')) || bin.starts_with("~/");
    // A path from the project's folder would be a file the agent can write.
    if !full && bin.contains(['/', '\\', ':']) {
        return Err(format!(
            "{bin} depends on the folder. Give the program's name or its full path."
        ));
    }
    if !full && bin.contains(' ') {
        return Err("Put the program and each argument in its own field.".into());
    }
    Ok(())
}

/// A command as one line for a shell on a box, everything in it quoted.
pub fn shell_line(command: &[String]) -> String {
    let words = command.iter().enumerate().map(|(i, w)| match i {
        0 => crate::remote::program_word(w),
        _ => crate::remote::shell_quote(w),
    });
    words.collect::<Vec<_>>().join(" ")
}

/// A free name for `name` that isn't in `taken`.
pub fn id_for(name: &str, taken: &[&str]) -> String {
    let mut id = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    id.truncate(30);
    if !is_id(&id) {
        id.insert_str(0, "my-");
    }
    let mut id = id.trim_end_matches('-').to_string();
    let free = |id: &str| ![UNKNOWN, "terminal"].contains(&id) && !taken.contains(&id);
    let base = id.clone();
    let mut n = 1;
    while !free(&id) {
        n += 1;
        id = format!("{base}-{n}");
    }
    id
}

/// The one agent and place where "asks first" is of no use.
pub const CANT_ASK: &str = "Codex can't ask first on Windows yet: what you allow never starts.";

impl Can {
    /// What `agent` can't do on this computer itself. On a box it can.
    /// `windows`: this computer runs Windows. codex 0.179 waits there for
    /// ever after a yes under its policy "untrusted", see docs/LESSONS.md.
    pub fn on_this_computer(&mut self, agent: Agent, windows: bool) {
        if windows && agent == Agent::Codex {
            self.asks = false;
            self.notes.push(CANT_ASK.into());
        }
    }

    /// Can be told to ask first. One that was never asked may.
    pub fn asks_first(&self) -> bool {
        self.asks || !self.known
    }

    /// What it does when a chat is set to `mode`: never more than that.
    pub fn fit(&self, mode: ChatMode) -> ChatMode {
        match mode {
            ChatMode::Ask if !self.asks_first() => ChatMode::Plan,
            m => m,
        }
    }
}

pub const NO_SANDBOX: &str =
    "No sandbox: it runs with your rights, and only its own questions hold it back.";
const NO_CREWS: &str = "Not for crews or a second look: nobody watches there, and Mellifer can't \
                        hold it in a sandbox.";
const NO_CAP: &str = "No spending cap: it doesn't stop at an amount by itself.";
const NO_WAIT: &str =
    "It doesn't say when a usage limit is back, so an answer that hits one just ends.";

/// What is true of every agent that speaks the protocol. The rest it says
/// itself when it starts.
pub fn acp_can() -> Can {
    Can {
        chat: true,
        stop: true,
        asks: true,
        notes: [NO_SANDBOX, NO_CREWS, NO_CAP, NO_WAIT]
            .map(String::from)
            .into(),
        ..Can::default()
    }
}

fn claude() -> AgentInfo {
    AgentInfo {
        id: Agent::Claude,
        name: "Claude".into(),
        maker: "Anthropic".into(),
        how: How::Claude,
        command: vec!["claude".into()],
        own: false,
        install: "npm install -g @anthropic-ai/claude-code".into(),
        link: "https://code.claude.com/docs/en/setup".into(),
        sign_in: vec!["claude".into()],
        source: "https://code.claude.com/docs/en/cli-reference".into(),
        can: Can {
            chat: true,
            known: true,
            models: true,
            effort: true,
            plan: true,
            cost: true,
            tokens: true,
            images: true,
            pdfs: true,
            commands: true,
            resume: true,
            stop: true,
            asks: true,
            sandbox: true,
            crew: true,
            lead: true,
            second_look: true,
            cap: true,
            waits: true,
            notes: Vec::new(),
        },
    }
}

fn codex() -> AgentInfo {
    AgentInfo {
        id: Agent::Codex,
        name: "Codex".into(),
        maker: "OpenAI".into(),
        how: How::Codex,
        command: vec!["codex".into()],
        own: false,
        install: "npm install -g @openai/codex".into(),
        link: "https://developers.openai.com/codex/cli".into(),
        sign_in: vec!["codex".into(), "login".into()],
        source: "https://developers.openai.com/codex/app-server".into(),
        can: Can {
            cost: false,
            pdfs: false,
            lead: false,
            cap: false,
            waits: false,
            notes: vec![
                "It doesn't say what an answer costs, so there is no spending cap.".into(),
                "PDFs can't be sent to it.".into(),
            ],
            ..claude().can
        },
    }
}

struct Row {
    id: &'static str,
    name: &'static str,
    maker: &'static str,
    command: &'static [&'static str],
    install: &'static str,
    link: &'static str,
    sign_in: &'static [&'static str],
    /// The page of its own documentation that the command was read on.
    source: &'static str,
}

/// Those that speak the protocol by themselves, read in each one's own
/// documentation on 2026-12-26. None of them has been run by us:
/// `AgentHere::tried_at` says what was, on this computer.
///
/// Left out: Cursor (its own pages lead to Grok's now), Factory Droid and
/// OpenHands (their pages don't give a command to rely on).
const ACP: &[Row] = &[
    Row {
        id: "gemini",
        name: "Gemini CLI",
        maker: "Google",
        command: &["gemini", "--acp"],
        install: "npm install -g @google/gemini-cli",
        link: "https://geminicli.com/docs/get-started/installation/",
        sign_in: &["gemini"],
        source: "https://geminicli.com/docs/cli/acp-mode/",
    },
    Row {
        id: "antigravity",
        name: "Antigravity CLI",
        maker: "Google",
        command: &["agy", "acp"],
        install: "",
        link: "https://antigravity.google/docs/install/?tab=cli",
        sign_in: &["agy", "login"],
        source: "https://antigravity.google/docs/ide/extensions/acp/",
    },
    Row {
        id: "copilot",
        name: "GitHub Copilot CLI",
        maker: "GitHub",
        command: &["copilot", "--acp", "--stdio"],
        install: "npm install -g @github/copilot",
        link: "https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/install-copilot-cli",
        sign_in: &["copilot"],
        source: "https://docs.github.com/en/copilot/reference/copilot-cli-reference/acp-server",
    },
    Row {
        id: "opencode",
        name: "OpenCode",
        maker: "OpenCode",
        command: &["opencode", "acp"],
        install: "npm install -g @opencode/cli",
        link: "https://opencode.ai/docs/",
        sign_in: &["opencode"],
        source: "https://opencode.ai/docs/acp/",
    },
    Row {
        id: "goose",
        name: "Goose",
        maker: "Agentic AI Foundation",
        command: &["goose", "acp"],
        install: "",
        link: "https://goose-docs.ai/docs/getting-started/installation/",
        sign_in: &["goose", "configure"],
        source: "https://goose-docs.ai/docs/guides/goose-cli-commands/",
    },
    Row {
        id: "qwen",
        name: "Qwen Code",
        maker: "Alibaba",
        command: &["qwen", "--acp"],
        install: "npm install -g @qwen-code/qwen-code",
        link: "https://qwenlm.github.io/qwen-code-docs/en/users/overview",
        sign_in: &["qwen"],
        source: "https://qwenlm.github.io/qwen-code-docs/en/users/integration-zed/",
    },
    Row {
        id: "kiro",
        name: "Kiro CLI",
        maker: "Amazon",
        command: &["kiro-cli", "acp"],
        install: "",
        link: "https://kiro.dev/docs/cli/installation/",
        sign_in: &["kiro-cli", "login"],
        source: "https://kiro.dev/docs/cli/acp/",
    },
    Row {
        id: "grok",
        name: "Grok Build",
        maker: "xAI",
        command: &["grok", "agent", "stdio"],
        install: "",
        link: "https://docs.grok.com/build/overview",
        sign_in: &["grok", "login"],
        source: "https://docs.grok.com/build/cli/headless-scripting",
    },
    Row {
        id: "kimi",
        name: "Kimi Code",
        maker: "Moonshot AI",
        command: &["kimi", "acp"],
        install: "npm install -g @moonshot-ai/kimi-code",
        link: "https://moonshotai.github.io/kimi-code/en/guides/getting-started.html",
        sign_in: &["kimi"],
        source: "https://moonshotai.github.io/kimi-code/en/reference/kimi-acp.html",
    },
    Row {
        id: "cline",
        name: "Cline",
        maker: "Cline",
        command: &["cline", "--acp"],
        install: "npm install -g cline",
        link: "https://cline.bot/cli",
        sign_in: &["cline", "auth"],
        source: "https://docs.cline.bot/usage/acp.md",
    },
    Row {
        id: "auggie",
        name: "Auggie",
        maker: "Augment Code",
        command: &["auggie", "--acp"],
        install: "npm install -g @augmentcode/auggie",
        link: "https://docs.augmentcode.com/cli/overview",
        sign_in: &["auggie"],
        source: "https://docs.augmentcode.com/cli/acp/agent",
    },
    Row {
        id: "junie",
        name: "Junie",
        maker: "JetBrains",
        command: &["junie", "--acp", "true"],
        install: "",
        link: "https://junie.jetbrains.com",
        sign_in: &["junie"],
        source: "https://junie.jetbrains.com/docs/junie-cli-acp.html",
    },
    Row {
        id: "vibe",
        name: "Mistral Vibe",
        maker: "Mistral AI",
        command: &["vibe-acp"],
        install: "",
        link: "https://docs.mistral.ai/vibe/code/use-vibe-in-other-ides",
        sign_in: &["vibe"],
        source: "https://docs.mistral.ai/vibe/code/use-vibe-in-other-ides",
    },
    Row {
        id: "qoder",
        name: "Qoder CLI",
        maker: "Qoder",
        command: &["qoder", "--acp"],
        install: "",
        link: "https://docs.qoder.com/cli/acp",
        sign_in: &["qoder", "login"],
        source: "https://docs.qoder.com/cli/acp",
    },
];

/// The agents Mellifer knows by itself, claude and codex first.
pub fn built_in() -> &'static [AgentInfo] {
    static ALL: OnceLock<Vec<AgentInfo>> = OnceLock::new();
    ALL.get_or_init(|| {
        let list = |s: &[&str]| s.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let acp = ACP.iter().map(|r| AgentInfo {
            id: Agent::read(r.id),
            name: r.name.into(),
            maker: r.maker.into(),
            how: How::Acp,
            command: list(r.command),
            own: false,
            install: r.install.into(),
            link: r.link.into(),
            sign_in: list(r.sign_in),
            source: r.source.into(),
            can: acp_can(),
        });
        [claude(), codex()].into_iter().chain(acp).collect()
    })
}

impl Agent {
    /// Its description, unless it is one of the user's own or unknown.
    pub fn info(self) -> Option<&'static AgentInfo> {
        built_in().iter().find(|a| a.id == self)
    }

    /// What it can do that is known without asking it. Nothing for one that
    /// is not built in.
    pub fn can(self) -> Can {
        self.info().map(|a| a.can.clone()).unwrap_or_default()
    }

    /// What to call it when only its name is at hand.
    pub fn label(self) -> &'static str {
        self.info().map_or(self.as_str(), |a| a.name.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_first_becomes_planning_and_nothing_looser() {
        let on = |a: Agent, windows: Option<bool>| {
            let mut can = a.can();
            if let Some(w) = windows {
                can.on_this_computer(a, w);
            }
            can.fit(ChatMode::Ask)
        };
        // A box runs Linux, whatever this computer runs.
        for (agent, windows, does) in [
            (Agent::Codex, Some(true), ChatMode::Plan),
            (Agent::Codex, Some(false), ChatMode::Ask),
            (Agent::Codex, None, ChatMode::Ask),
            (Agent::Claude, Some(true), ChatMode::Ask),
        ] {
            assert_eq!(on(agent, windows), does, "{agent} {windows:?}");
        }
    }

    #[test]
    fn any_name_can_be_read() {
        for (json, want) in [
            ("\"claude\"", "claude"),
            ("\"gemini\"", "gemini"),
            ("\"from-the-future\"", "from-the-future"),
            ("\"../../x\"", UNKNOWN),
            ("\"\"", UNKNOWN),
            ("{\"new\": 1}", UNKNOWN),
            ("null", UNKNOWN),
        ] {
            let a: Agent = serde_json::from_str(json).unwrap();
            assert_eq!(a.as_str(), want, "{json}");
            let k: SessionKind = serde_json::from_str(json).unwrap();
            assert_eq!(k.as_str(), want, "{json}");
            assert!(k.is_chat());
        }
        let a = Agent::read("mine");
        assert_eq!(a, Agent::read("mine"));
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"mine\"");
        assert_eq!(Agent::parse("terminal"), None);
        assert_eq!(
            serde_json::from_str::<How>("\"new\"").unwrap(),
            How::Unknown
        );
    }

    #[test]
    fn the_list_is_whole() {
        let all = built_in();
        let ids: BTreeSet<_> = all.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids.len(), all.len());
        for a in all {
            assert!(is_id(a.id.as_str()), "{}", a.id);
            check_command(&a.command).unwrap();
            assert!(a.source.starts_with("https://"), "{}", a.id);
            assert!(a.can.chat && !a.name.is_empty());
            // Nobody watches a crew: only what can be held in.
            assert!(!a.can.crew || (a.can.sandbox && a.can.stop && a.can.resume));
            assert!(!a.can.second_look || a.can.sandbox);
            assert!(a.can.sandbox || a.can.notes.iter().any(|n| n == NO_SANDBOX));
        }
        assert!(Agent::Claude.can().lead && !Agent::Codex.can().lead);
        assert_eq!(Agent::read("nobody").can(), Can::default());
    }

    #[test]
    fn commands_are_lists() {
        let c = |v: &[&str]| check_command(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        for ok in [
            &["aider"][..],
            &["/opt/a b/agent", "--x", "a; rm"],
            &["C:\\Program Files\\a.exe"],
            &["~/bin/agent"],
        ] {
            assert!(c(ok).is_ok(), "{ok:?}");
        }
        for bad in [
            &[][..],
            &[""],
            &["aider --model x"],
            &["./agent"],
            &["bin\\agent"],
            &["\\\\host\\share\\agent"],
            &["C:agent"],
            &["-c"],
            &["a", "x\ny"],
        ] {
            assert!(c(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_line_for_a_box_is_quoted() {
        let c = ["~/a b", "x; rm", "$HOME", "it's"].map(String::from);
        assert_eq!(shell_line(&c), r#""$HOME"/'a b' 'x; rm' '$HOME' 'it'\''s'"#);
    }

    #[test]
    fn new_names_are_free() {
        assert_eq!(id_for("My Agent!", &[]), "my-agent");
        assert_eq!(id_for("Gemini", &["gemini"]), "gemini-2");
        assert_eq!(id_for("Terminal", &[]), "terminal-2");
        assert_eq!(id_for("3rd", &[]), "my-3rd");
        assert!(is_id(&id_for("\u{430}\u{433}", &[])));
        assert!(is_id(&id_for(&"x".repeat(99), &[])));
    }
}
