//! Errors. None of them ever carries the API token.

use std::path::PathBuf;

/// Everything that can go wrong while renting or releasing a box.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Neither `HCLOUD_TOKEN` nor the token file is set.
    #[error(
        "no Hetzner API token: set HCLOUD_TOKEN or write it to {path} (mode 0600)",
        path = .0.display()
    )]
    NoToken(PathBuf),

    /// The token file can be read by the group or others.
    #[error(
        "{path} must be readable only by you (chmod 600 {path}); it is mode {mode:o}",
        path = .path.display()
    )]
    TokenFileMode { path: PathBuf, mode: u32 },

    /// The token file exists but holds nothing usable.
    #[error("{} is empty", .0.display())]
    EmptyToken(PathBuf),

    /// Only public keys (`*.pub`) are ever read.
    #[error("{} is not a public key file: the path must end in .pub", .0.display())]
    NotPublicKeyPath(PathBuf),

    /// The `.pub` file does not hold one OpenSSH public key.
    #[error("{} does not hold an OpenSSH public key: {reason}", .path.display())]
    BadPublicKey { path: PathBuf, reason: String },

    /// The box name is not a valid hostname.
    #[error(
        "box name {0:?} must be 1-63 lowercase letters, digits or '-', and not start or end with '-'"
    )]
    BadName(String),

    /// Reading a local file failed.
    #[error("reading {}: {source}", .path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// Hetzner answered with an error.
    #[error("Hetzner API {status}: {code}: {message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },

    /// The request never got an answer (DNS, TLS, timeout, ...).
    #[error("talking to Hetzner: {0}")]
    Http(String),

    /// Hetzner's answer did not have the shape we expected.
    #[error("unexpected answer from Hetzner: {0}")]
    Decode(String),

    /// No price for this server type in this location.
    #[error("Hetzner has no {server_type} in {location}")]
    NoSuchOffer {
        server_type: String,
        location: String,
    },

    /// The server is not one Mellifer rented (no `mellifer=1` label); refusing to touch it.
    #[error("server {0} was not rented by Mellifer (no mellifer=1 label); not touching it")]
    NotOurs(u64),

    /// The server was created (and is costing money) but did not come up in time.
    #[error(
        "server {id} was created but is still {status:?} after {waited_secs}s; \
         release it with `mellifer box release` if you do not want it"
    )]
    NotRunning {
        id: u64,
        status: String,
        waited_secs: u64,
    },

    /// The server is running but has no public IPv4 address.
    #[error("server {0} has no public IPv4 address")]
    NoIpv4(u64),
}

/// Result with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;
