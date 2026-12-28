//! Search, saved prompts, project settings, branches, asking both agents,
//! export and schedules.

use std::collections::BTreeMap;

pub use mellifer_core::library::{ProjectCommand, ProjectSettings, Prompt, Schedule, When};
use serde::{Deserialize, Serialize};

use crate::{ChatMessage, ChatOptions, Id};

pub mod method {
    pub const SEARCH: &str = "chats.search";
    pub const PROMPT_SAVE: &str = "prompt.save";
    pub const PROMPT_REMOVE: &str = "prompt.remove";
    pub const PROJECT_SETTINGS: &str = "project.settings";
    /// What the project's own files offer to run. Nothing is run.
    pub const PROJECT_COMMANDS: &str = "project.commands";
    /// A new chat that goes on from an earlier place in this one.
    pub const SESSION_BRANCH: &str = "session.branch";
    /// One message to claude and codex, in two new chats.
    pub const SESSION_BOTH: &str = "session.both";
    /// This answer is the one to go on with.
    pub const SESSION_KEEP: &str = "session.keep";
    pub const SESSION_EXPORT: &str = "session.export";
    pub const SCHEDULE_SAVE: &str = "schedule.save";
    pub const SCHEDULE_REMOVE: &str = "schedule.remove";
    pub const SCHEDULE_PAUSE: &str = "schedule.pause";
    /// Send it now, besides its times.
    pub const SCHEDULE_RUN: &str = "schedule.run";
}

/// Everything set up once, as `status` returns it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Library {
    #[serde(default)]
    pub prompts: Vec<Prompt>,
    /// By project; only those that have any.
    #[serde(default)]
    pub projects: BTreeMap<Id, ProjectSettings>,
    /// Chats that answer the same message, both ways round.
    #[serde(default)]
    pub pairs: BTreeMap<Id, Id>,
    #[serde(default)]
    pub schedules: Vec<Schedule>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SearchParams {
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SearchResult {
    /// The chat with the newest hit first.
    pub chats: Vec<FoundChat>,
    /// Older chats are still being read, so there may be more.
    #[serde(default)]
    pub reading: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FoundChat {
    pub session_id: Id,
    /// The newest first.
    pub hits: Vec<FoundText>,
    /// How many more there are in this chat.
    #[serde(default)]
    pub more: u32,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub project_id: Id,
    #[serde(default)]
    pub kind: Option<crate::SessionKind>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FoundText {
    /// The event to jump to.
    pub seq: i64,
    pub at: i64,
    /// The user wrote it.
    #[serde(default)]
    pub mine: bool,
    pub text: String,
    /// Where the words are in `text`, in bytes.
    #[serde(default)]
    pub marks: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProjectSettingsParams {
    pub id: Id,
    #[serde(default)]
    pub settings: ProjectSettings,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BranchParams {
    pub id: Id,
    /// The last event the new chat has.
    pub seq: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BothParams {
    pub project_id: Id,
    #[serde(flatten)]
    pub message: ChatMessage,
    #[serde(default)]
    pub claude: ChatOptions,
    #[serde(default)]
    pub codex: ChatOptions,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Exported {
    /// A file name for it.
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SchedulePauseParams {
    pub id: Id,
    pub paused: bool,
}
