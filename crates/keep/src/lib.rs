//! Agents and terminals on a box that outlive the connection to it.
//!
//! On the box, `mellifer-box run` starts a command under a *holder*: a small
//! process of its own that writes everything the command says to a log.
//! Whoever is connected reads the log from the byte it wants, so a connection
//! that breaks loses nothing. On this side, [`link`] is started instead of
//! `ssh`: it connects again by itself and goes on where it was, and its own
//! stdout never shows the seam.

pub mod aside;
pub mod carry;
pub mod commit;
pub mod copy;
pub mod edit;
pub mod files;
pub mod frame;
#[cfg(unix)]
pub mod held;
mod large;
pub mod link;
pub mod look;
mod moves;
pub mod port;
#[cfg(target_os = "linux")]
pub mod proof;
pub mod prove;
mod put;
pub mod review;
pub mod room;
pub mod shelf;
pub mod ship;
pub mod snap;
mod spread;
pub mod starts;
pub mod staying;
pub mod undo;
