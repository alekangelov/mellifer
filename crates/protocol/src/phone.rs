//! `phone.*`: letting the user's phone in, and which phones may come.

use mellifer_core::Id;
pub use mellifer_core::phone::{Address, Way};
use serde::{Deserialize, Serialize};

/// `phone.on`: one of [`PhoneView::choices`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PhoneOnParams {
    pub ip: String,
}

/// What every `phone.*` method answers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PhoneView {
    /// Switched on by the user. `None`: off.
    #[serde(default)]
    pub on: Option<Way>,
    /// What a phone opens, while it can: `http://100.101.102.103:7345`.
    #[serde(default)]
    pub url: Option<String>,
    /// Why it is on and can't be reached, or why it went off by itself.
    #[serde(default)]
    pub trouble: Option<String>,
    /// The addresses it can be switched on for, Tailscale first.
    #[serde(default)]
    pub choices: Vec<Address>,
    #[serde(default)]
    pub phones: Vec<PhoneInfo>,
    /// The code to pair one more, after `phone.pair`.
    #[serde(default)]
    pub code: Option<PairCode>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PhoneInfo {
    pub id: Id,
    pub name: String,
    pub added_at: i64,
    #[serde(default)]
    pub last_seen: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PairCode {
    /// As it is read out: `7KQ2-M9XD`.
    pub code: String,
    /// What the QR code holds.
    pub url: String,
    /// Seconds it still works.
    pub left: i64,
}
