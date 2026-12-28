//! Projects and sessions: what the sidebar shows under a box.
//!
//! A project is a folder on this computer or on a box. A session in it is a
//! chat with an agent, or a terminal. None of it needs a crew.

use serde::{Deserialize, Serialize};

use crate::{Agent, Id};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: Id,
    pub name: String,
    /// Absolute path of the folder, on the box when `box_name` is set.
    pub path: String,
    /// `None` for this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub box_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionKind {
    Claude,
    Codex,
    Terminal,
    /// A chat with another agent. It may be one this version doesn't know.
    Other(crate::agents::Name),
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Terminal => "terminal",
            Self::Other(n) => n.as_str(),
        }
    }

    /// `None` for what can't be the name of an agent.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "terminal" => Some(Self::Terminal),
            _ => Agent::parse(s).map(Self::from),
        }
    }

    /// Never fails, see [`Agent::read`].
    pub fn read(s: &str) -> Self {
        Self::parse(s).unwrap_or_else(|| Agent::read(s).into())
    }

    /// Who answers in it; nobody in a terminal.
    pub fn agent(self) -> Option<Agent> {
        match self {
            Self::Claude => Some(Agent::Claude),
            Self::Codex => Some(Agent::Codex),
            Self::Terminal => None,
            Self::Other(n) => Some(Agent::Other(n)),
        }
    }

    /// Has a conversation (a terminal doesn't).
    pub fn is_chat(self) -> bool {
        self != Self::Terminal
    }
}

impl Serialize for SessionKind {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SessionKind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::read(&crate::agents::text(d)?))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionState {
    /// Waiting for a message.
    Idle,
    /// The agent is answering.
    Working,
    /// The last answer failed; the next message tries again.
    Failed,
}

impl SessionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Idle, Self::Working, Self::Failed]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

/// What a chat's agent may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatMode {
    /// Work in the folder.
    #[default]
    Edit,
    /// The same, but the user is asked before each change and each command.
    Ask,
    /// Read and answer, change nothing.
    Plan,
}

impl ChatMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Ask => "ask",
            Self::Plan => "plan",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Edit, Self::Ask, Self::Plan]
            .into_iter()
            .find(|m| m.as_str() == s)
    }

    /// Its name on every screen.
    pub fn name(self) -> &'static str {
        match self {
            Self::Edit => "Can edit",
            Self::Ask => "Asks first",
            Self::Plan => "Plan only",
        }
    }

    /// What it means with `kind`, in a line.
    pub fn about(self, kind: SessionKind) -> &'static str {
        match (self, kind) {
            (Self::Edit, SessionKind::Claude) => {
                "Works in the folder. Claude decides by itself what is harmless, and asks you \
                 about the rest or refuses it."
            }
            (Self::Edit, SessionKind::Codex) => {
                "Works in the folder. Codex asks when it wants to leave it or needs the internet."
            }
            (Self::Edit, _) => {
                "Changes files of the project without a question. For the rest the agent has to ask."
            }
            (Self::Ask, _) => {
                "Asks you before it changes a file or runs a command. Only looking around, and \
                 what you always allowed, goes without."
            }
            (Self::Plan, _) => "Reads and answers, changes nothing.",
        }
    }
}

/// How a chat's agent runs, from its next message on. `None` leaves the
/// choice to the user's own claude or codex settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChatOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub mode: ChatMode,
}

impl ChatOptions {
    /// Model and effort names end up on a command line.
    pub fn check(&self) -> Result<(), String> {
        for (what, v) in [("model", &self.model), ("effort", &self.effort)] {
            let Some(v) = v else { continue };
            let ok = v.len() <= 100
                && v.starts_with(|c: char| c.is_ascii_alphanumeric())
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.:/[]@".contains(c));
            if !ok {
                return Err(format!("{v:?} is not a {what} name"));
            }
        }
        Ok(())
    }
}

/// An image or document that goes to the agent with a message.
#[derive(Clone, PartialEq, Eq)]
pub struct Media {
    /// `image/png`, `application/pdf`…
    pub media_type: String,
    pub base64: String,
}

impl Media {
    pub fn is_image(&self) -> bool {
        self.media_type.starts_with("image/")
    }
}

/// Megabytes of base64 help nobody in a log.
impl std::fmt::Debug for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Media({}, {} bytes)", self.media_type, self.base64.len())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: Id,
    pub project_id: Id,
    pub kind: SessionKind,
    pub title: String,
    pub state: SessionState,
    /// The agent's own session (claude) or thread (codex), to continue it.
    #[serde(default)]
    pub agent_session: Option<String>,
    #[serde(default)]
    pub options: ChatOptions,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub cost_usd: f64,
    /// What a terminal runs instead of the shell: a program and its
    /// arguments. Empty for the shell.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// It works in a copy of the project, not in its folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<ChatCopy>,
    /// The port of its copy, `PORT` for all that runs there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// A chat's own copy of its project: a git worktree on a branch of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatCopy {
    /// Its name in the list of copies. Empty until it is made, with the first
    /// message.
    pub id: String,
    /// The folder the chat works in: that of the project, in the copy. On the
    /// box, if the project is there.
    pub path: String,
    /// The branch it was made with. An agent can switch to another one.
    pub branch: String,
    /// It begins with the uncommitted changes of the folder.
    pub changes: bool,
    /// What the user should know about it: what isn't in it, or how the setup
    /// command failed.
    pub note: Option<String>,
}

impl ChatCopy {
    pub fn is_ready(&self) -> bool {
        !self.path.is_empty()
    }

    /// The name of a terminal that is open in it.
    pub fn named(&self, terminal: &str) -> String {
        let end = self.branch.rsplit('/').next().unwrap_or_default();
        format!("{terminal} · {end}")
    }
}

/// A session's name from its first message: the first line, cut at a word.
pub fn title_from(text: &str) -> String {
    // Long enough for wide lists; narrow ones cut it to their own width.
    const MAX: usize = 120;
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() <= MAX {
        return line.to_string();
    }
    let cut: String = line.chars().take(MAX).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if i > MAX / 2 => &cut[..i],
        _ => cut.as_str(),
    };
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_names_are_checked() {
        let with = |m: &str| ChatOptions {
            model: Some(m.into()),
            ..Default::default()
        };
        for ok in ["opus", "claude-opus-5-6", "opus[1m]", "openai/gpt-6.2"] {
            assert!(with(ok).check().is_ok(), "{ok}");
        }
        for bad in ["", "--dangerously", "a b", "x;rm", "$(x)"] {
            assert!(with(bad).check().is_err(), "{bad}");
        }
    }

    #[test]
    fn titles_are_short_first_lines() {
        assert_eq!(title_from("\n  fix login  \nmore"), "fix login");
        let long = "please look at why the login page redirects forever ".repeat(4);
        let t = title_from(&long);
        assert!(t.chars().count() <= 121 && t.ends_with("…"), "{t}");
        // Cut after a whole word.
        let kept = t.trim_end_matches('…');
        assert!(long[kept.len()..].starts_with(' '), "{t}");
        assert_eq!(title_from(&"é".repeat(160)).chars().count(), 121);
    }
}
