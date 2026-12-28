//! The first minutes: which agents are here, which projects the user already
//! works in, and the chats they had there.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Agent, Id, SessionKind};

pub mod method {
    /// Claude and codex on this computer: version and whether they are signed
    /// in, asked of the programs themselves. → `Vec<`[`super::AgentReady`]`>`.
    pub const AGENTS: &str = "start.agents";
    /// A small made-up project to try things in. → `Project`.
    pub const SAMPLE: &str = "start.sample";
    /// Read the lists of chats that claude and codex keep, for the folders
    /// they are about. Only after the user asked for it. → [`super::Looked`].
    pub const LOOK: &str = "history.look";
    /// Open these folders, and bring in the chats the agents had there.
    /// [`super::BringParams`] → `Vec<Project>`. Goes on in the background.
    pub const BRING: &str = "history.bring";
    /// [`super::EarlierParams`] → `Vec<`[`super::Earlier`]`>`.
    pub const LIST: &str = "history.list";
    /// Put a chat of the list in the sidebar, with what was said in it since.
    /// `IdParams` → `Session`.
    pub const OPEN: &str = "history.open";
    /// Whether another window has this chat open. `IdParams` →
    /// [`super::Elsewhere`].
    pub const ELSEWHERE: &str = "history.elsewhere";
    /// Take what was brought in out again. The agents' own files stay, and so
    /// do chats the user went on with here. [`super::TakeOutParams`] → how many.
    pub const TAKE_OUT: &str = "history.take_out";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentReady {
    pub id: Agent,
    pub name: String,
    /// `None`: not installed.
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    /// `None`: it didn't say.
    #[serde(default)]
    pub signed_in: Option<bool>,
    /// Installed, but can't be used.
    #[serde(default)]
    pub problem: Option<String>,
    /// The maker's own command for this computer.
    pub install: String,
}

impl AgentReady {
    pub fn is_ready(&self) -> bool {
        self.path.is_some() && self.problem.is_none() && self.signed_in != Some(false)
    }
}

/// A folder the user worked in.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FoundProject {
    pub path: String,
    pub name: String,
    /// Chats with each agent.
    #[serde(default)]
    pub claude: u32,
    #[serde(default)]
    pub codex: u32,
    #[serde(default)]
    pub last_at: i64,
    #[serde(default)]
    pub git: bool,
    /// It is open in Mellifer already.
    #[serde(default)]
    pub project_id: Option<Id>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Looked {
    /// The one used last first.
    pub projects: Vec<FoundProject>,
    /// The folders that were looked in.
    #[serde(default)]
    pub read: Vec<String>,
    /// Chats in folders that aren't there any more.
    #[serde(default)]
    pub gone: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BringParams {
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EarlierParams {
    #[serde(default)]
    pub project_id: Option<Id>,
    /// Words of the title.
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Earlier {
    pub id: Id,
    pub project_id: Id,
    pub kind: SessionKind,
    pub title: String,
    pub at: i64,
    /// In the sidebar as well.
    #[serde(default)]
    pub listed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TakeOutParams {
    /// `None`: of all projects.
    #[serde(default)]
    pub project_id: Option<Id>,
}

/// Whether a chat that was brought in is used somewhere else right now.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Open {
    #[default]
    No,
    /// It can't be told, and the chat was used today.
    Maybe,
    Yes,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Elsewhere {
    pub open: Open,
    /// For the user, empty for `No`.
    #[serde(default)]
    pub text: String,
}

/// How far bringing in is, as `status` returns it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct History {
    /// Chats that are still to be read. 0: done.
    #[serde(default)]
    pub left: u32,
    #[serde(default)]
    pub working: bool,
    /// The user hasn't written to an agent here yet: these are the first
    /// minutes.
    #[serde(default)]
    pub fresh: bool,
    /// How many are here, by project.
    #[serde(default)]
    pub projects: BTreeMap<Id, u32>,
    /// Lines of the files that nobody understood, of how many.
    #[serde(default)]
    pub skipped: u64,
    #[serde(default)]
    pub lines: u64,
    /// Why the last one stopped early.
    #[serde(default)]
    pub problem: Option<String>,
}
