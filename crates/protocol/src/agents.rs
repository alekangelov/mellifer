//! The agents there are, the user's own among them, and the questions they
//! ask.

use serde::{Deserialize, Serialize};

use crate::Id;
pub use mellifer_core::agents::{AgentHere, AgentInfo, Can, How, OwnAgent};
pub use mellifer_core::asks::{Allowed, AskKind, Choice, FileEdit, Means, Question};

/// Every agent, built in and the user's own, and whether it is there: on
/// this computer, or on the box of a project. Starts none of them.
/// [`AgentsParams`] → `Vec<`[`AgentHere`]`>`.
pub const LIST: &str = "agents.list";
/// Add or change one of the user's own. [`OwnAgent`] → [`AgentHere`].
pub const SAVE: &str = "agents.save";
/// [`AgentParams`]. Its chats stay and can be read.
pub const REMOVE: &str = "agents.remove";
/// Start it once and ask what it can do. No message is sent to its model.
/// [`AgentParams`] → [`AgentTest`]. Takes up to a minute.
pub const TEST: &str = "agents.test";
/// A terminal in a project that runs an agent or a program of the user's
/// own instead of the shell. [`AgentOpenParams`] → `Session`, with the
/// command in `Session::run`.
pub const OPEN: &str = "agents.open";
/// Take back what the user allowed a project's files to start.
/// [`FolderParams`] → whether there was anything.
pub const FORGET_STARTS: &str = "project.forget_starts";
/// What the user allowed there. [`FolderParams`] → `Vec<`[`AllowedStarts`]`>`,
/// the newest first.
pub const ALLOWED_STARTS: &str = "project.allowed_starts";
/// `AnswerParams::by` of the app and of the command line.
pub const BY_APP: &str = "app";
pub const BY_CLI: &str = "cli";
pub use mellifer_core::asks::START;
/// Answer a question of `StatusInfo::questions`. [`AnswerParams`].
pub const ANSWER: &str = "session.answer";
/// What the user allowed for good in a project. [`AllowedParams`] →
/// `Vec<`[`Allowed`]`>`.
pub const ALLOWED: &str = "agents.allowed";
/// Ask about it again. [`ForgetParams`].
pub const FORGET: &str = "agents.forget_allowed";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentsParams {
    /// Where to look. `None`: this computer.
    #[serde(default)]
    pub project_id: Option<Id>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentParams {
    pub id: String,
    #[serde(default)]
    pub project_id: Option<Id>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentTest {
    pub ok: bool,
    /// What came of it, for the user.
    pub text: String,
    /// The agent with what was found out.
    pub agent: AgentHere,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentOpenParams {
    pub project_id: Id,
    pub id: String,
    /// Run its sign-in instead.
    #[serde(default)]
    pub sign_in: bool,
}

/// A folder on this computer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FolderParams {
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AnswerParams {
    /// The chat.
    pub id: Id,
    /// `Question::goal`: the goal that waits instead of a chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<Id>,
    /// `Question::id`
    pub question: String,
    /// `Choice::id`
    pub choice: String,
    /// Why not, for the agent. Only where `Question::reasons` says so.
    #[serde(default)]
    pub reason: String,
    /// Who answers: [`BY_APP`], [`BY_CLI`]. Nobody checks it.
    #[serde(default)]
    pub by: String,
}

/// One yes to files that can start programs.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AllowedStarts {
    pub at: i64,
    /// In words, "the app". Empty: not known.
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AllowedParams {
    pub project_id: Id,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ForgetParams {
    /// `Allowed::id`
    pub id: Id,
}
