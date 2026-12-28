//! Looking over what an agent changed: the changes with what stands out in
//! them, comments for the agent, undo, and what it said against what it did.

use serde::{Deserialize, Serialize};

use crate::Id;

/// Whose changes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "of", content = "id", rename_all = "lowercase")]
pub enum ReviewOf {
    /// The folder a chat works in, here or on a box.
    Session(Id),
    /// The branch of a goal.
    Goal(Id),
}

/// Changes since when.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Since {
    /// Since the last commit (a chat), or where the branch began (a goal).
    #[default]
    Base,
    /// Since the chat's first message.
    Chat,
    /// Since the last message was sent.
    Answer,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewParams {
    #[serde(flatten)]
    pub of: ReviewOf,
    #[serde(default)]
    pub since: Since,
    #[serde(default)]
    pub ignore_space: bool,
    /// The version there is here already.
    #[serde(default)]
    pub seen: Option<String>,
    /// Seconds to wait for another one, up to 30.
    #[serde(default)]
    pub wait: u32,
}

/// Files come in the order they are best read in: what stands out first,
/// made by a program last.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Review {
    pub version: String,
    /// It still is the version that was seen; the rest is empty.
    #[serde(default)]
    pub same: bool,
    #[serde(default)]
    pub files: Vec<ReviewFile>,
    #[serde(default)]
    pub comments: Vec<ReviewComment>,
    #[serde(default)]
    pub claims: Vec<Claim>,
    /// Others work in this folder too: not all of it need be this chat's.
    #[serde(default)]
    pub shared: bool,
    /// Why there is nothing, or not all of it, to show.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ReviewFile {
    pub path: String,
    /// Its name before, if it was moved.
    #[serde(default)]
    pub was: Option<String>,
    pub state: FileState,
    pub added: u32,
    pub removed: u32,
    #[serde(default)]
    pub binary: bool,
    /// Lock files and the like: folded at first, never left out.
    #[serde(default)]
    pub generated: bool,
    #[serde(default)]
    pub flags: Vec<Flag>,
    #[serde(default)]
    pub hunks: Vec<Hunk>,
    /// `state` is `Deleted`, but the file is still on disk: only git doesn't
    /// track it any more. Nothing to undo. `note` says it.
    #[serde(default)]
    pub untracked: bool,
    /// Git was told to ignore changes in it, and `note` says so. Not in a
    /// commit unless the user picks it.
    #[serde(default)]
    pub hidden: bool,
    /// Hunks left out because there are too many. The app says so.
    #[serde(default)]
    pub left_out: u32,
    /// Why there are no lines, or what else is to know: "It can be run as a
    /// program now."
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FileState {
    #[default]
    Changed,
    New,
    Deleted,
    Moved,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Hunk {
    /// From the path and the words in it, so it stays the same when other
    /// lines move, and is another one when the agent changes it again.
    pub id: String,
    pub old_start: u32,
    pub new_start: u32,
    /// The function or heading it is in, as git tells.
    #[serde(default)]
    pub within: String,
    pub lines: Vec<DiffLine>,
    #[serde(default)]
    pub flags: Vec<Flag>,
    /// The user has looked at exactly this.
    #[serde(default)]
    pub seen: bool,
    /// The step of the chat that wrote it, if that is certain.
    #[serde(default)]
    pub why: Option<Why>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Its number before and after.
    #[serde(default)]
    pub old: Option<u32>,
    #[serde(default)]
    pub new: Option<u32>,
    pub text: String,
    /// Bytes `from..to` of `text` that differ from the line it replaces, on
    /// character boundaries.
    #[serde(default)]
    pub changed: Vec<(u32, u32)>,
    /// The same line went away or came elsewhere in this review.
    #[serde(default)]
    pub moved: bool,
    /// It ends with CR LF. `text` never has the CR.
    #[serde(default)]
    pub cr: bool,
    /// The file ends here without a line end.
    #[serde(default)]
    pub no_end: bool,
    /// Bytes at the end of a huge line that aren't in `text`. The app says so.
    #[serde(default)]
    pub cut: u32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LineKind {
    #[default]
    Same,
    Added,
    Removed,
}

/// Something worth a look. Found by plain rules, so it can be wrong both
/// ways: no flag never means that a change is safe.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Flag {
    pub kind: FlagKind,
    /// A short sentence for the user.
    pub text: String,
    /// The line it is about, after the change (before, if it was removed).
    #[serde(default)]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum FlagKind {
    /// Looks like a key or a password. The flag never shows the secret.
    Secret,
    TestRemoved,
    TestSkipped,
    /// Fewer checks in a test than before.
    TestWeaker,
    /// A warning, type check or lint switched off.
    CheckOff,
    /// An error caught and dropped.
    ErrorHidden,
    Dependency,
    /// CI, build scripts, hooks, permissions.
    Pipeline,
    Database,
    /// TODO, "not implemented", made-up data.
    Unfinished,
    /// A flag this version doesn't know.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Why {
    /// The event in the chat, to jump to.
    pub event: Id,
    /// What the agent wrote just before it.
    #[serde(default)]
    pub said: String,
    /// The message of the user it was for.
    #[serde(default)]
    pub asked: String,
    /// The run of a goal that `event` is in; `None` in a chat.
    #[serde(default)]
    pub run: Option<Id>,
}

/// What the last answer says it did, against what the chat shows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Claim {
    /// The agent's own words.
    pub said: String,
    pub found: Found,
    /// For the user: "It ran `cargo test`, which failed."
    pub text: String,
    #[serde(default)]
    pub event: Option<Id>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Found {
    /// A command did that and ended well, and no file changed since.
    Shown,
    /// It ran, but files were changed afterwards.
    Outdated,
    Failed,
    /// Nothing in the chat shows it.
    NotShown,
}

// ---- comments ----

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ReviewComment {
    pub id: Id,
    pub path: String,
    /// The line now, on the side `removed` says. `None`: it is gone.
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub removed: bool,
    /// The line's words when it was written.
    pub quote: String,
    pub text: String,
    /// Written by the other agent that was asked to look.
    #[serde(default)]
    pub by_agent: bool,
    /// It went to the agent.
    #[serde(default)]
    pub sent: bool,
    #[serde(default)]
    pub done: bool,
}

/// Write a comment, or change the one with this `id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommentParams {
    pub review: ReviewOf,
    pub comment: ReviewComment,
    #[serde(default)]
    pub remove: bool,
}

/// Send the comments that weren't sent as one message to the chat's agent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SendCommentsParams {
    pub review: ReviewOf,
    /// Only these; empty: all that weren't sent.
    #[serde(default)]
    pub ids: Vec<Id>,
}

/// Mark hunks as looked at, or not.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SeenParams {
    pub review: ReviewOf,
    pub hunks: Vec<String>,
    pub seen: bool,
}

// ---- undo ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UndoParams {
    pub review: ReviewOf,
    #[serde(default)]
    pub since: Since,
    #[serde(default)]
    pub ignore_space: bool,
    /// The review the user was looking at. Another one by now: nothing is
    /// done.
    pub version: String,
    /// Hunks to take back; whole files by `files`.
    #[serde(default)]
    pub hunks: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Undone {
    /// `id` brings it back with [`RedoParams`].
    Done { id: Id },
    /// The files are different by now. Nothing was done.
    Changed,
    /// An agent is working in the folder. Nothing was done.
    Busy,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RedoParams {
    pub id: Id,
}

// ---- a check of the tests ----

/// Do the changed tests notice when the change is missing? Runs the
/// project's own test command twice in a copy: as it is, and with the code
/// from before under the new tests. Only when the user asks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProveParams {
    pub review: ReviewOf,
    #[serde(default)]
    pub since: Since,
    /// The command the user saw and agreed to.
    pub command: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProofLook {
    pub id: u64,
    #[serde(default)]
    pub running: bool,
    /// `None`: it hasn't come to that.
    #[serde(default)]
    pub with_change: Option<bool>,
    /// Also `None` when nobody can tell whether a test failed; `verdict` says
    /// it then.
    #[serde(default)]
    pub without_change: Option<bool>,
    /// The end of what the tests printed.
    #[serde(default)]
    pub output: String,
    /// What came out of it, in a sentence for the user. Empty until the end.
    #[serde(default)]
    pub verdict: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub step: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProofParams {
    pub id: u64,
    /// Answer once it has moved on from this [`ProofLook::step`].
    #[serde(default)]
    pub seen: u64,
    #[serde(default)]
    pub stop: bool,
}

// ---- a second pair of eyes, and a commit ----

/// Ask an agent that didn't write it to look, read-only. Its remarks come
/// back as comments. Costs what a message costs, so only when asked.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SecondLookParams {
    pub review: ReviewOf,
    #[serde(default)]
    pub since: Since,
    pub agent: crate::Agent,
}

/// The `type` of the event in a chat that says that another agent looked over
/// its changes, with `text` and what that cost.
pub const LOOKED_OVER: &str = "mellifer_looked_over";

/// Commit what was picked, and nothing else. No push.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommitParams {
    pub review: ReviewOf,
    /// The review the user was looking at, since the last commit.
    pub version: String,
    pub message: String,
    /// Empty with `files` empty too: everything.
    #[serde(default)]
    pub hunks: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    /// The user was told that the scripts a commit runs are not the ones from
    /// before the chat, and wants it anyway: `print` of
    /// [`Committed::Hooks`]. It counts for those scripts only.
    #[serde(default)]
    pub hooks: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Committed {
    Done {
        commit: String,
        /// Changes that git was told to ignore. "Everything" is without them.
        #[serde(default)]
        left: Vec<String>,
        /// Files that weren't picked, or more of one than was: a hook of the
        /// project put them into the commit.
        #[serde(default)]
        more: Vec<String>,
        /// Something the user has to look at, which the chat says too.
        #[serde(default)]
        note: String,
    },
    Changed,
    Busy,
    /// Nothing was committed: that would run scripts which changed since the
    /// chat began. To do it anyway, ask again with `print`.
    Hooks {
        names: Vec<String>,
        print: String,
    },
}

pub mod method {
    pub const LOOK: &str = "review.look";
    pub const COMMENT: &str = "review.comment";
    pub const SEND: &str = "review.send";
    pub const SEEN: &str = "review.seen";
    pub const UNDO: &str = "review.undo";
    pub const REDO: &str = "review.redo";
    pub const PROVE: &str = "review.prove";
    pub const PROOF: &str = "review.proof";
    pub const SECOND_LOOK: &str = "review.second_look";
    pub const COMMIT: &str = "review.commit";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_question_is_enough() {
        let p: ReviewParams = serde_json::from_str(r#"{"of":"session","id":3}"#).unwrap();
        assert_eq!((p.of, p.since), (ReviewOf::Session(3), Since::Base));
        let said = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<ReviewParams>(&said).unwrap(), p);
    }

    #[test]
    fn a_flag_from_a_newer_version_is_still_a_flag() {
        let f: Flag = serde_json::from_str(r#"{"kind":"later","text":"x"}"#).unwrap();
        assert_eq!(f.kind, FlagKind::Other);
    }
}
