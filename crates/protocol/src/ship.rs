//! From a chat's changes to a merged pull request: what would go out, the one
//! button that sends it, and how the pull request stands afterwards.

use serde::{Deserialize, Serialize};

use crate::Id;

pub use mellifer_core::ship::{
    Check, CheckState, PrRemark, PrState, PullRequest, Target, Verdict, Way,
};

/// Ask what would go out. Asks GitHub about the repository, sends nothing.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PlanParams {
    pub session: Id,
    /// Another remote than the usual one.
    #[serde(default)]
    pub remote: Option<String>,
}

/// What the user sees before anything leaves this computer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ShipPlan {
    /// Stands for all of this. Sent back with [`GoParams`]: something else by
    /// then, and nothing goes out.
    pub print: String,
    /// Why nothing can go out at all.
    pub stuck: Option<String>,
    /// The branch the folder is on.
    pub branch: Option<String>,
    /// A name for a new branch, when the work shouldn't stay on this one.
    pub new_branch: Option<String>,
    /// Why, in words.
    pub why_new: String,
    /// The server's default branch, if anybody knows it.
    pub default_branch: Option<String>,
    pub remote: String,
    pub remotes: Vec<String>,
    /// Where it goes, whole, without a password that may be in it.
    pub url: String,
    /// The same in short: `github.com/acme/shop`.
    pub place: String,
    /// Work is fetched from another address than that.
    pub elsewhere: bool,
    /// Why the server wasn't asked what it has, in words. The commits and
    /// warnings here are then only what git knew last, and nothing goes out
    /// before the server has answered.
    pub unasked: Option<String>,
    /// Commits that aren't there yet, newest first; the first hundred.
    pub commits: Vec<OutCommit>,
    pub count: usize,
    /// In them, not in what is still to be committed.
    pub warnings: Vec<Warning>,
    /// The branch's open pull request: more commits go into it.
    pub pr: Option<PullRequest>,
    /// Where one can be opened, the usual place first. Empty: nowhere.
    pub targets: Vec<Target>,
    /// Why only a push is possible, in plain words.
    pub missing: Option<String>,
    /// A start for the user, who can change both.
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OutCommit {
    pub id: String,
    pub title: String,
}

/// Something that looks as if it shouldn't leave this computer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Warning {
    /// The file, or empty.
    pub path: String,
    pub text: String,
}

/// Do it: make the branch, commit, push, open the pull request; only the
/// steps that are asked for, and only as it was shown.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct GoParams {
    pub session: Id,
    /// Of the [`ShipPlan`] the user was looking at, and its remote.
    pub print: String,
    #[serde(default)]
    pub remote: Option<String>,
    /// Make this branch first.
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub commit: Option<CommitPart>,
    #[serde(default)]
    pub pr: Option<PrPart>,
    /// The user picked the server's default branch itself.
    #[serde(default)]
    pub onto_default: bool,
    /// `print` of [`Shipped::Hooks`] and [`Shipped::Secrets`]: the user has
    /// seen exactly those and wants it anyway.
    #[serde(default)]
    pub hooks: String,
    #[serde(default)]
    pub secrets: String,
    /// `print` of [`Shipped::Unsure`]: push without GitHub's answer.
    #[serde(default)]
    pub unsure: String,
}

/// As in [`crate::review::CommitParams`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CommitPart {
    pub version: String,
    pub message: String,
    #[serde(default)]
    pub hunks: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PrPart {
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// `owner/name` it goes to, one of [`ShipPlan::targets`].
    pub repo: String,
    /// The branch there.
    pub base: String,
    #[serde(default)]
    pub draft: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Shipped {
    Done {
        /// The commit that was made.
        #[serde(default)]
        commit: Option<String>,
        /// Changes git was told to ignore, which stayed out of it.
        #[serde(default)]
        left: Vec<String>,
        branch: String,
        /// The pull request it is in now.
        #[serde(default)]
        pr: Option<Box<PullRequest>>,
        /// Where another service lets the user open one.
        #[serde(default)]
        page: Option<String>,
        /// "Merge when the checks pass" was on for it, and was switched off
        /// before the new commits went there.
        #[serde(default)]
        auto_off: bool,
    },
    /// Some of it was done, and stays; the rest wasn't, with the reason.
    Part { done: String, why: String },
    /// It is different from what the user saw. Nothing left the computer.
    Changed { why: String },
    /// An agent works in the folder. Nothing was done.
    Busy,
    /// Committing or pushing would run these, which are new to the user.
    /// Nothing was done.
    Hooks { names: Vec<String>, print: String },
    /// These look like secrets. Nothing was done.
    Secrets {
        warnings: Vec<Warning>,
        print: String,
    },
    /// GitHub couldn't be asked whether it merges what comes to this branch by
    /// itself. Nothing was done.
    Unsure { why: String, print: String },
    /// The server says that this is its default branch. Nothing was pushed.
    Default { branch: String },
}

/// The pull request of a chat, and what is being done about it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LookParams {
    pub session: Id,
    /// The [`ShipLook::version`] there is here already.
    #[serde(default)]
    pub seen: Option<u64>,
    /// Seconds to wait for another one, up to 30.
    #[serde(default)]
    pub wait: u32,
    /// Ask GitHub now.
    #[serde(default)]
    pub now: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ShipLook {
    pub version: u64,
    /// It still is the version that was seen; the rest is empty.
    pub same: bool,
    pub pr: Option<PullRequest>,
    /// A step of [`GoParams`] that is going on: "Pushing to github.com".
    pub doing: Option<String>,
    /// When GitHub was asked last.
    pub at: i64,
    /// Why there is no newer answer.
    pub trouble: Option<String>,
    /// What failed at this commit went to the agent.
    pub fix_sent: bool,
}

/// Send the failing part of the failed checks' logs to the chat's agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FixParams {
    pub session: Id,
}

/// Send comments of others to the agent, marked as such.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RemarksParams {
    pub session: Id,
    /// Only these; empty: all that weren't sent and aren't settled.
    #[serde(default)]
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MergeParams {
    pub session: Id,
    pub way: Way,
    /// The commit the user was looking at. Another one by now: not merged.
    pub head: String,
    /// Once everything the repository asks for is there, by GitHub itself.
    #[serde(default)]
    pub later: bool,
    /// The user was told that checks failed or still run.
    #[serde(default)]
    pub anyway: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Merging {
    Done,
    /// Nothing was merged: this is to be known first.
    Ask {
        text: String,
    },
}

/// Take "merge when the checks pass" back, or look no longer after the pull
/// request. That stays as it is on GitHub.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StopParams {
    pub session: Id,
}

pub mod method {
    pub const PLAN: &str = "ship.plan";
    pub const GO: &str = "ship.go";
    pub const LOOK: &str = "ship.look";
    pub const FIX: &str = "ship.fix";
    pub const REMARKS: &str = "ship.remarks";
    pub const MERGE: &str = "ship.merge";
    pub const DONT_MERGE: &str = "ship.dont_merge";
    pub const FORGET: &str = "ship.forget";
}
