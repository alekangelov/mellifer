//! `reach.*`: messages to the user's phone while they are away. Every method
//! answers with a [`ReachView`].

pub use mellifer_core::reach::{Quiet, Way};
use serde::{Deserialize, Serialize};

pub const STATUS: &str = "reach.status";
/// The key of the user's own bot. [`KeyParams`].
pub const TELEGRAM: &str = "reach.telegram";
/// A new code to pair with.
pub const PAIR: &str = "reach.pair";
/// [`NtfyParams`].
pub const NTFY: &str = "reach.ntfy";
/// [`SetParams`].
pub const SET: &str = "reach.set";
/// [`WayParams`]. An error says why it didn't get out.
pub const TEST: &str = "reach.test";
/// Forget the key and the paired account. [`WayParams`].
pub const OFF: &str = "reach.off";

/// `Debug` leaves the key out.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct KeyParams {
    pub key: String,
}

impl std::fmt::Debug for KeyParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyParams(…)")
    }
}

/// Without a `topic` it makes one nobody can guess. `Debug` leaves the token
/// out.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct NtfyParams {
    pub server: String,
    #[serde(default)]
    pub topic: String,
    /// For a server that wants one.
    #[serde(default)]
    pub token: String,
}

impl std::fmt::Debug for NtfyParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NtfyParams({})", self.server)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct WayParams {
    pub way: Way,
}

/// What isn't there stays as it is.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SetParams {
    /// The way that `content` is for.
    #[serde(default)]
    pub way: Option<Way>,
    #[serde(default)]
    pub content: Option<bool>,
    #[serde(default)]
    pub commands: Option<bool>,
    #[serde(default)]
    pub only_away: Option<bool>,
    #[serde(default)]
    pub done: Option<bool>,
    #[serde(default)]
    pub quiet: Option<Quiet>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ReachView {
    #[serde(default)]
    pub telegram: Option<TelegramView>,
    #[serde(default)]
    pub ntfy: Option<NtfyView>,
    #[serde(default)]
    pub only_away: bool,
    /// Whether this computer can tell that nobody uses it.
    #[serde(default)]
    pub knows_away: bool,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub quiet: Quiet,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TelegramView {
    pub bot: String,
    /// The account it listens to.
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub content: bool,
    #[serde(default)]
    pub commands: bool,
    #[serde(default)]
    pub code: Option<ReachCode>,
    /// Why nothing gets through right now.
    #[serde(default)]
    pub trouble: Option<String>,
    /// Messages that wait to be sent.
    #[serde(default)]
    pub waiting: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ReachCode {
    pub code: String,
    /// Opens the bot with the code in it.
    pub url: String,
    pub left: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct NtfyView {
    pub server: String,
    pub topic: String,
    #[serde(default)]
    pub content: bool,
    #[serde(default)]
    pub trouble: Option<String>,
    #[serde(default)]
    pub waiting: u32,
}
