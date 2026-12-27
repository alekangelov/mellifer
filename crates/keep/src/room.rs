//! What arrives from another computer gets as much of this disk as real
//! projects need, and no more.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

type Result<T> = std::result::Result<T, String>;

/// The largest package: all commits of a project and its files, compressed.
const MOST: u64 = 20 << 30;
/// This much of a disk stays free.
const REST: u64 = 300 << 20;
/// How often the disk is asked while something arrives.
const STEP: u64 = 16 << 20;
/// Ends a package that is whole: ssh doesn't say that it broke off.
pub(crate) const END: &[u8] = b"\nmellifer-end\n";

/// How much may come.
#[derive(Clone, Copy)]
pub struct Room {
    pub most: u64,
    /// Bytes free where a folder is; `None` when the system doesn't say.
    pub free: fn(&Path) -> Option<u64>,
}

impl Default for Room {
    fn default() -> Room {
        Room {
            most: MOST,
            free: mellifer_sys::free_space,
        }
    }
}

fn size(n: u64) -> String {
    match n >> 30 {
        0 => format!("{} MB", n.div_ceil(1 << 20)),
        g => format!("{g} GB"),
    }
}

impl Room {
    /// `need` more bytes fit on the disk that `at` is on.
    pub(crate) fn fits(&self, at: &Path, need: u64) -> Result<()> {
        let need = need.saturating_add(REST);
        match (self.free)(at) {
            Some(free) if free < need => Err(format!(
                "there isn't enough room on the disk for this project: {} are free, and it needs \
                 {}. Nothing was changed",
                size(free),
                size(need)
            )),
            _ => Ok(()),
        }
    }

    pub(crate) fn small(&self, len: u64) -> Result<()> {
        match len > self.most {
            true => Err(format!(
                "this project is too large to move: its commits and files take more than {}. \
                 Nothing was changed",
                size(self.most)
            )),
            false => Ok(()),
        }
    }

    /// Everything `from` has, into the new file `to`.
    pub(crate) fn fill(&self, mut from: impl Read, to: &Path) -> Result<u64> {
        let text = |e: io::Error| e.to_string();
        let dir = to.parent().unwrap_or(to);
        let mut file = File::create(to).map_err(text)?;
        let mut len = 0;
        loop {
            self.fits(dir, STEP)?;
            let n = io::copy(&mut from.by_ref().take(STEP), &mut file).map_err(text)?;
            len += n;
            self.small(len)?;
            if n < STEP {
                file.flush().map_err(text)?;
                return Ok(len);
            }
        }
    }

    /// A package as `carry pack` prints it. `Ok(false)`: it broke off.
    pub fn receive(&self, from: impl Read, to: &Path) -> Result<bool> {
        let len = self.fill(from, to)?;
        let text = |e: io::Error| e.to_string();
        let Some(len) = len.checked_sub(END.len() as u64) else {
            return Ok(false);
        };
        let file = File::options().read(true).write(true).open(to);
        let mut f = file.map_err(text)?;
        io::Seek::seek(&mut f, io::SeekFrom::Start(len)).map_err(text)?;
        let mut end = Vec::new();
        f.read_to_end(&mut end).map_err(text)?;
        if end != END {
            return Ok(false);
        }
        f.set_len(len).map_err(text)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_can_not_fill_the_disk() {
        let t = tempfile::tempdir().unwrap();
        let to = t.path().join("p");
        let len = || std::fs::metadata(&to).unwrap().len();
        // One that never ends.
        let room = Room {
            most: 40 << 20,
            ..Room::default()
        };
        let e = room.receive(io::repeat(7), &to).unwrap_err();
        assert!(e.contains("more than 40 MB"), "{e}");
        assert!(e.contains("Nothing was changed"), "{e}");
        assert!(len() <= 48 << 20);
        let full = Room {
            free: |_| Some(REST + 5),
            ..Room::default()
        };
        let e = full.receive(io::repeat(7), &to).unwrap_err();
        assert!(e.contains("isn't enough room"), "{e}");
        assert!(e.contains("Nothing was changed"), "{e}");
        assert_eq!(len(), 0);
        assert!(mellifer_sys::free_space(t.path()).unwrap() > 0);
    }

    #[test]
    fn a_package_that_broke_off_is_noticed() {
        let t = tempfile::tempdir().unwrap();
        let to = t.path().join("p");
        let room = Room::default();
        let all = [b"pack".as_slice(), END].concat();
        assert!(room.receive(&all[..], &to).unwrap());
        assert_eq!(std::fs::read(&to).unwrap(), b"pack");
        for n in 0..all.len() {
            assert!(!room.receive(&all[..n], &to).unwrap(), "{n}");
        }
    }
}
