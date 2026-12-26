//! Nothing here yet. On macOS a notification that can be clicked needs a
//! signed app bundle and its own permission.

use std::io;
use std::path::Path;

/// The app hides its setting where this is false.
pub const NOTIFIES: bool = false;

pub fn register_notifications(_name: &str, _picture: &Path) -> io::Result<()> {
    Ok(())
}

pub fn notify(_key: &str, _title: &str, _text: &str) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn take_back(_key: &str) {}

pub fn notification_clicked() -> Option<String> {
    None
}
