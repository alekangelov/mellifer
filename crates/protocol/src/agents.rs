//! The agents there are, the user's own among them, and the questions they
//! ask.

use serde::{Deserialize, Serialize};

use crate::Id;
pub use mellifer_core::agents::{AgentHere, AgentInfo, Can, How, OwnAgent};
pub use mellifer_core::asks::{AskKind, Choice, FileEdit, Means, Question};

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
/// Answer a question of `StatusInfo::questions`. [`AnswerParams`].
pub const ANSWER: &str = "session.answer";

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

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AnswerParams {
    /// The chat.
    pub id: Id,
    /// `Question::id`
    pub question: String,
    /// `Choice::id`
    pub choice: String,
}
