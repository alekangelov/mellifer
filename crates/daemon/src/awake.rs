//! Keep the Mac awake while runs are live: hold `caffeinate -s -w <daemon pid>`.
//! `-s` is honoured only on AC power; `-w` ends it if the daemon dies.

use std::process::{Child, Command, Stdio};

#[derive(Default)]
pub struct KeepAwake {
    child: Option<Child>,
}

impl KeepAwake {
    pub fn is_held(&mut self) -> bool {
        match &mut self.child {
            Some(c) => match c.try_wait() {
                Ok(None) => true,
                _ => {
                    self.child = None;
                    false
                }
            },
            None => false,
        }
    }

    /// Hold or release to match `want`.
    pub fn set(&mut self, want: bool) {
        if want && !self.is_held() {
            self.child = Command::new("caffeinate")
                .args(["-s", "-w", &std::process::id().to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
        } else if !want {
            self.release();
        }
    }

    pub fn release(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(c.id() as i32),
                nix::sys::signal::Signal::SIGINT,
            );
            let _ = c.wait();
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn hold_and_release() {
        let mut k = KeepAwake::default();
        k.set(true);
        assert!(k.is_held());
        k.set(true);
        assert!(k.is_held());
        k.set(false);
        assert!(!k.is_held());
    }
}
