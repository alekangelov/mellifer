//! Agents and terminals on a box that outlive the connection to it.
//!
//! On the box, `mellifer-box run` starts a command under a *holder*: a small
//! process of its own that writes everything the command says to a log.
//! Whoever is connected reads the log from the byte it wants, so a connection
//! that breaks loses nothing. On this side, [`link`] is started instead of
//! `ssh`: it connects again by itself and goes on where it was, and its own
//! stdout never shows the seam.

pub mod carry;
pub mod files;
pub mod frame;
#[cfg(unix)]
pub mod held;
pub mod link;
