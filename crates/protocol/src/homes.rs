//! The always-on home: Mellifer's service running on one of the user's boxes,
//! with work of its own. What it does is there also when this computer is off.
//!
//! On this computer each has a folder, `homes/<box>` in Mellifer's own. An app
//! or a command with that folder as its `MELLIFER_HOME` talks to the service
//! on the box: the socket there leads through ssh. No service runs in it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Id;

pub mod method {
    pub const LIST: &str = "home.list";
    /// Put the service on the box and start it, or the newer one. Answers at
    /// once; [`super::HomeView::state`] says how it goes.
    pub const SET_UP: &str = "home.set_up";
    /// End the service there. What it knows stays on the box.
    pub const REMOVE: &str = "home.remove";
    /// The user has read what happened there.
    pub const SEEN: &str = "home.seen";
    /// Between two services only: a folder of the box's own work.
    pub const PLACE: &str = "home.place";
}

/// In the folder of a home here: which box it is.
pub const FILE: &str = "home.json";
/// In the data folder of a service that runs on a box for another computer.
pub const MARK: &str = "melliferd.always-on";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HomeFile {
    pub box_name: String,
    /// It worked once.
    pub set_up: bool,
    /// What happened there until then is no news.
    pub seen_at: i64,
    /// Why it wouldn't start by itself after the box restarts.
    pub lasting: Option<String>,
}

impl HomeFile {
    /// Of the folder `home`, if that belongs to a home on a box.
    pub fn read(home: &Path) -> Option<HomeFile> {
        let f: HomeFile = serde_json::from_slice(&std::fs::read(home.join(FILE)).ok()?).ok()?;
        (!f.box_name.is_empty()).then_some(f)
    }
}

/// Mellifer's own folder, when `home` is that of a home on a box.
pub fn owner(home: &Path) -> Option<PathBuf> {
    HomeFile::read(home)?;
    Some(home.parent()?.parent()?.to_path_buf())
}

pub fn folder(home: &Path, box_name: &str) -> PathBuf {
    home.join("homes").join(box_name)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HomeParams {
    #[serde(rename = "box")]
    pub box_name: String,
    /// Remove it here also if the box can't be reached. The service there
    /// goes on then.
    #[serde(default)]
    pub anyway: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PlaceParams {
    /// A project, or below zero a chat, see [`crate::files::of_chat`].
    pub project_id: Id,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeState {
    SettingUp,
    /// Setting it up didn't work.
    Failed,
    /// Connected to its service.
    Up,
    /// The box can't be reached from here. It may well be at work.
    Away,
    /// The box answers, but Mellifer doesn't run there.
    Down,
    #[default]
    #[serde(other)]
    Connecting,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HomeView {
    pub box_name: String,
    /// The `MELLIFER_HOME` of a window of it.
    pub folder: PathBuf,
    pub state: HomeState,
    /// What setting it up does right now, or what is wrong.
    pub note: Option<String>,
    pub lasting: Option<String>,
    /// The service there is another build than the one that came with this.
    pub old: bool,
    /// When it last said how it is.
    pub heard_at: Option<i64>,
    /// Chats and goals that wait for the user.
    pub needs: u32,
    pub working: u32,
    pub schedules: u32,
    pub next_at: Option<i64>,
    /// What ended since the user last looked, newest first.
    pub news: Vec<HomeNews>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HomeNews {
    pub at: i64,
    pub how: mellifer_core::ends::How,
    /// The chat's name or the goal.
    pub title: String,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_says_whose_it_is() {
        let t = tempfile::tempdir().unwrap();
        let dir = folder(t.path(), "hz1");
        assert_eq!(owner(&dir), None);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), r#"{"box_name":"hz1","later":1}"#).unwrap();
        assert_eq!(owner(&dir).as_deref(), Some(t.path()));
        assert_eq!(HomeFile::read(&dir).unwrap().box_name, "hz1");
        assert_eq!(owner(t.path()), None);
        // A state from a newer service.
        let v: HomeView = serde_json::from_str(r#"{"box_name":"a","state":"resting"}"#).unwrap();
        assert_eq!(v.state, HomeState::Connecting);
    }
}
