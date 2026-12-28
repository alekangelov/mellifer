//! Files of projects on boxes, and files on their way to or from a box.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Id;

/// How a [`crate::ChatMessage`] names a file that is on a box already.
const ON_BOX: &str = "box://";

pub fn on_box(box_name: &str, path: &str) -> String {
    format!("{ON_BOX}{box_name}{path}")
}

/// The box and the absolute path in [`on_box`]'s words.
pub fn from_box(attachment: &str) -> Option<(&str, &str)> {
    let rest = attachment.strip_prefix(ON_BOX)?;
    let cut = rest.find('/')?;
    Some(rest.split_at(cut))
}

/// As the `project_id` of the calls here: the folder that chat `id` works in,
/// which can be its own copy of the project.
pub fn of_chat(id: Id) -> Id {
    -id
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FileReadParams {
    pub project_id: Id,
    /// From the project's folder, with `/`.
    pub path: String,
    /// The version there is here already (`gone`, if it wasn't there).
    #[serde(default)]
    pub seen: Option<String>,
    /// Seconds to wait for another one, up to 30.
    #[serde(default)]
    pub wait: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum FileRead {
    Text { version: String, text: String },
    Same,
    Gone,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FileSaveParams {
    pub project_id: Id,
    pub path: String,
    pub text: String,
    /// Only over this version. `None`: over whatever is there.
    #[serde(default)]
    pub expect: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum FileSaved {
    Saved {
        version: String,
    },
    /// Somebody else wrote it. Nothing was saved.
    Changed,
    Gone,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FileDiffParams {
    pub project_id: Id,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChangesParams {
    pub project_id: Id,
    /// The version there is here already.
    #[serde(default)]
    pub seen: Option<String>,
    /// Seconds to wait for another one, up to 30.
    #[serde(default)]
    pub wait: u32,
}

/// The files of a project on a box, and what changed in them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FolderLook {
    pub version: String,
    /// It still is the version that was seen; the rest is empty.
    #[serde(default)]
    pub same: bool,
    /// The commit the changes are measured against.
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    /// What `git diff -z --name-status` and `--numstat` say.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub counts: String,
    /// Files git doesn't know yet. They are not in `files`.
    #[serde(default)]
    pub new: Vec<String>,
    /// Why there are no changes to show.
    #[serde(default)]
    pub note: Option<String>,
}

/// Send a file from this computer to Mellifer's upload folder on a box.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FileSendParams {
    pub box_name: String,
    pub path: PathBuf,
}

/// Bring a file of a project on a box into the folder `to` here.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FileFetchParams {
    pub project_id: Id,
    pub path: String,
    pub to: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TransferParams {
    pub id: u64,
    /// Answer once it has moved on from this [`Transfer::step`], or after a
    /// moment.
    #[serde(default)]
    pub seen: u64,
}

/// A file on its way.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Transfer {
    pub id: u64,
    pub name: String,
    /// Bytes.
    #[serde(default)]
    pub done: u64,
    #[serde(default)]
    pub total: u64,
    /// The connection is gone; it goes on when that is back.
    #[serde(default)]
    pub waiting: bool,
    /// It arrived: where it is now, on the other computer.
    #[serde(default)]
    pub path: Option<String>,
    /// It didn't.
    #[serde(default)]
    pub error: Option<String>,
    /// Counts what happened.
    #[serde(default)]
    pub step: u64,
}

impl Transfer {
    pub fn ended(&self) -> bool {
        self.path.is_some() || self.error.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_on_boxes_have_names() {
        let a = on_box("dev-1", "/home/a/x y.zip");
        assert_eq!(from_box(&a), Some(("dev-1", "/home/a/x y.zip")));
        assert_eq!(from_box("/home/a"), None);
        assert_eq!(from_box("box://dev-1"), None);
    }
}
