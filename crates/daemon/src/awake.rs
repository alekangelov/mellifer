//! Keep the computer awake while runs are live, on AC power only.
//!
//! macOS: hold `caffeinate -s -w <daemon pid>`. `-s` is honoured only on AC
//! power; `-w` ends it if the daemon dies. Windows: a power request that ends
//! with the daemon.

#[cfg(windows)]
#[derive(Default)]
pub struct KeepAwake {
    held: Option<mellifer_sys::KeepAwake>,
}

#[cfg(windows)]
impl KeepAwake {
    pub fn is_held(&mut self) -> bool {
        self.held.is_some()
    }

    /// Hold or release to match `want`.
    pub fn set(&mut self, want: bool) {
        if !want {
            self.release();
        } else if self.held.is_none() {
            self.held = mellifer_sys::KeepAwake::hold();
        }
    }

    pub fn release(&mut self) {
        self.held = None;
    }
}

#[cfg(not(windows))]
use std::process::{Child, Command, Stdio};

#[cfg(not(windows))]
#[derive(Default)]
pub struct KeepAwake {
    child: Option<Child>,
}

#[cfg(not(windows))]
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
            let _ = mellifer_sys::interrupt(c.id());
            let _ = c.wait();
        }
    }
}

#[cfg(not(windows))]
impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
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
