//! Files of a project on a box, asked for through the daemon. Every call
//! takes an ssh connection, so none belongs on the window's thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use mellifer_protocol::files::{FileRead, FileSaved, FolderLook};
use mellifer_protocol::{Client, Id, method};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::model::{FilesSrc, Tree};

/// How long the box looks out for a change before it says that there is none.
pub const WAIT: u32 = 20;

/// Call the daemon and wait.
pub fn call<T: DeserializeOwned>(method: &str, params: Value) -> Result<T, String> {
    let r = Client::connect_default().and_then(|mut c| c.call(method, params));
    r.map_err(|e| e.to_string())
}

/// `name` for the screen: what can't be seen, or turns text around, shows as
/// a mark. Names on a box, or from an agent, can hold anything.
pub fn shown(name: &str) -> String {
    let odd = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    name.chars()
        .map(|c| if odd(c) { '\u{fffd}' } else { c })
        .collect()
}

pub fn read(project: Id, path: &str, seen: Option<&str>, wait: u32) -> Result<FileRead, String> {
    call(
        method::FILE_READ,
        json!({"project_id": project, "path": path, "seen": seen, "wait": wait}),
    )
}

pub fn save(
    project: Id,
    path: &str,
    text: &str,
    expect: Option<&str>,
) -> Result<FileSaved, String> {
    call(
        method::FILE_SAVE,
        json!({"project_id": project, "path": path, "text": text, "expect": expect}),
    )
}

pub fn diff(project: Id, path: &str) -> Result<String, String> {
    call(
        method::FILE_DIFF,
        json!({"project_id": project, "path": path}),
    )
}

/// Keeps the files of one project on a box up to date, from a thread of its
/// own that ends with it.
pub struct Follow {
    pub src: FilesSrc,
    slot: Arc<Slot>,
}

#[derive(Default)]
struct Slot {
    tree: Mutex<Option<Tree>>,
    poke: AtomicBool,
}

impl Follow {
    /// `shown`: the list is on screen, so changes should appear at once.
    pub fn start(src: FilesSrc, shown: Arc<AtomicBool>, paused: Arc<AtomicBool>) -> Follow {
        let slot = Arc::new(Slot::default());
        if let FilesSrc::Box { project, .. } = src {
            let (s, from) = (Arc::downgrade(&slot), src.clone());
            let _ = std::thread::Builder::new()
                .name("mellifer-box-files".into())
                .spawn(move || follow(project, &from, &s, &shown, &paused));
        }
        Follow { src, slot }
    }

    /// The agent did something: look again soon.
    pub fn poke(&self) {
        self.slot.poke.store(true, Ordering::Relaxed);
    }

    /// What was read since the last call.
    pub fn take(&self) -> Option<Tree> {
        lock(&self.slot.tree).take()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn follow(project: Id, src: &FilesSrc, slot: &Weak<Slot>, shown: &AtomicBool, paused: &AtomicBool) {
    let mut seen: Option<String> = None;
    let mut failed = 0u32;
    while slot.strong_count() > 0 {
        // Off screen nobody waits for news.
        let live = shown.load(Ordering::Relaxed) && seen.is_some();
        let r: Result<FolderLook, String> = call(
            method::PROJECT_CHANGES,
            json!({"project_id": project, "seen": seen, "wait": if live { WAIT } else { 0 }}),
        );
        let new = match r {
            Ok(l) if l.same => None,
            Ok(l) => {
                seen = Some(l.version.clone());
                failed = 0;
                Some(crate::changes::from_box(src, l))
            }
            Err(e) => {
                failed += 1;
                // What was read before stays; that is better than nothing.
                (failed == 1 && seen.is_none()).then(|| Tree {
                    src: src.clone(),
                    base: None,
                    paths: Vec::new(),
                    changed: Vec::new(),
                    note: Some(e),
                })
            }
        };
        let Some(s) = slot.upgrade() else { return };
        if new.is_some() {
            *lock(&s.tree) = new;
        }
        drop(s);
        let rest = Duration::from_secs(match failed {
            0 => 60,
            n => 5 << n.min(3),
        });
        let since = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let Some(s) = slot.upgrade() else { return };
            if paused.load(Ordering::Relaxed) {
                continue;
            }
            let poked = failed == 0
                && since.elapsed() > Duration::from_secs(3)
                && s.poke.swap(false, Ordering::Relaxed);
            let live = failed == 0 && shown.load(Ordering::Relaxed);
            if live || poked || since.elapsed() > rest {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_names_can_be_seen() {
        assert_eq!(shown("a b\u{fc}.rs"), "a b\u{fc}.rs");
        assert_eq!(shown("a\nb"), "a\u{fffd}b");
        assert_eq!(shown("a\u{202e}gpj.exe"), "a\u{fffd}gpj.exe");
    }

    #[test]
    fn what_was_read_is_taken_once() {
        let src = FilesSrc::Dir {
            repo: "r".into(),
            dir: "r".into(),
        };
        let f = Follow::start(src.clone(), Arc::default(), Arc::default());
        assert!(f.take().is_none());
        *lock(&f.slot.tree) = Some(crate::changes::from_box(&src, FolderLook::default()));
        assert!(f.take().is_some() && f.take().is_none());
    }
}
