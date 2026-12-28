//! What this build is called. A build for trying out installs and updates gets
//! another name and id when it is compiled (`MELLIFER_BUILD_NAME`,
//! `MELLIFER_BUILD_ID`), and with them folders, registry entries and a data
//! folder of its own: it can't touch the Mellifer somebody uses.

/// The name people see.
pub const NAME: &str = match option_env!("MELLIFER_BUILD_NAME") {
    Some(n) => n,
    None => "Mellifer",
};

/// Lower case, for files and folders.
pub const ID: &str = match option_env!("MELLIFER_BUILD_ID") {
    Some(n) => n,
    None => "mellifer",
};

/// What Windows calls the app: the taskbar, the start menu and notifications
/// must agree on it, or a pinned button is another app after an update.
pub const WINDOWS_ID: &str = match option_env!("MELLIFER_BUILD_ID") {
    Some(n) => n,
    None => "Mellifer.Desktop",
};

pub const VERSION: &str = match option_env!("MELLIFER_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// The data folder under the user's home.
pub fn data_folder() -> String {
    format!(".{ID}")
}
