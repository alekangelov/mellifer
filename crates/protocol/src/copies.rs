//! `copy.*`: a chat that works in its own copy of the project, on a branch of
//! its own, so that several don't get in each other's way.

use serde::{Deserialize, Serialize};

use crate::Id;

/// [`WantedParams`] → [`Wanted`].
pub const WANTED: &str = "copy.wanted";
/// [`ChooseParams`] → the session.
pub const CHOOSE: &str = "copy.choose";
/// [`crate::IdParams`] of a chat → [`CopyView`].
pub const LOOK: &str = "copy.look";
/// [`crate::IdParams`] of a project → a list of [`CopyView`]. Takes a while.
pub const LIST: &str = "copy.list";
/// [`crate::IdParams`] of a chat → [`Brought`].
pub const BRING: &str = "copy.bring";
/// [`CopyParams`] → [`Kept`].
pub const KEEP: &str = "copy.keep";
/// [`CopyParams`] → [`Deleted`].
pub const DELETE: &str = "copy.delete";
/// [`CopyParams`] → [`CopyView`]. The chat it was of works in it again, if
/// there is one.
pub const RESTORE: &str = "copy.restore";
/// [`CopyParams`] → [`Left`]. Forget the copy and leave its files where they
/// are: for one whose work can't be read.
pub const LEAVE: &str = "copy.leave";
/// [`crate::IdParams`] of a chat → [`Port`].
pub const PORT: &str = "copy.port";

/// A copy is made with the first message that needs it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct NewCopy {
    /// With what isn't committed in the folder.
    pub changes: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WantedParams {
    pub project_id: Id,
}

/// Files that git ignores and that a copy could need, like `.env`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Wanted {
    /// The user has said which ones before. They are in the project's
    /// settings.
    pub asked: bool,
    pub files: Vec<String>,
    /// Why there can be no copy.
    pub refused: Option<String>,
}

/// Where a chat works from its next message on. `None`: in the folder. A copy
/// that is there already ends with [`KEEP`] or [`DELETE`] only.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChooseParams {
    pub id: Id,
    #[serde(default)]
    pub copy: Option<NewCopy>,
}

/// A copy by its own name: its chat can be gone.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CopyParams {
    pub copy: String,
    /// `None`: on this computer.
    #[serde(default)]
    pub box_name: Option<String>,
    /// To delete also what can't come back, see [`CopyView::inside`] and
    /// [`CopyView::trouble`].
    #[serde(default)]
    pub anyway: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CopyView {
    pub id: String,
    pub box_name: Option<String>,
    /// The chat that works in it. `None`: it was left behind.
    pub session_id: Option<Id>,
    pub path: String,
    /// The branch it is on.
    pub branch: String,
    pub made: i64,
    /// It was deleted then, and can come back for 30 days.
    pub gone: Option<i64>,
    /// Zero if nobody counted.
    pub bytes: u64,
    /// Files with work that isn't in the folder.
    pub changed: u32,
    pub commits: u32,
    /// Repositories in it that an agent made: they can't be kept.
    pub inside: Vec<String>,
    /// Why its work can't be read.
    pub trouble: Option<String>,
    /// Files with work that git ignores, like `.env`: they can't be brought,
    /// and no branch has them.
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "what", rename_all = "lowercase")]
pub enum Brought {
    /// `undo` takes it back with `review.redo`.
    Done {
        files: u32,
        undo: Id,
        /// Links that can't be made in the folder. They stay in the copy.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        links: Vec<String>,
    },
    Nothing,
    /// Nothing but links that can't be made in the folder.
    Links {
        links: Vec<String>,
    },
    /// Changed in both places. The folder is as it was, and all the work is
    /// on this branch too.
    Conflict {
        files: Vec<String>,
        branch: String,
    },
    /// A file was saved in this moment. Nothing was done.
    Changed,
    /// An agent works in the copy, or in the folder. Nothing was done.
    Busy {
        copy: bool,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Kept {
    pub branch: String,
    /// Not on it, because git ignores them. [`RESTORE`] brings the copy back
    /// with them.
    #[serde(default)]
    pub ignored: Vec<String>,
}

/// What a server in the copy listens on, if it respects `PORT`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Port {
    pub port: Option<u16>,
    /// A program of the copy listens there: its address for a browser.
    pub url: Option<String>,
    /// Some other program listens there. The copy gets another port with the
    /// next message.
    pub other: bool,
}

/// The folder that stays.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Left {
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Deleted {
    /// [`RESTORE`] brings it back.
    pub can_return: bool,
}
