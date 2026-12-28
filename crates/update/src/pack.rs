//! The archives of a release (`.tar.gz`), and the one that is part of the
//! Windows installer: there it lies behind the program's own sections, where a
//! signature put on the file later doesn't move it.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path};

use sha2::{Digest, Sha256};

use crate::note::hex;
use crate::{Doing, Error, Result};

/// More than this no version of ours is, whatever an archive says.
pub const MAX_UNPACKED: u64 = 2 << 30;

pub fn sha256(path: &Path) -> io::Result<String> {
    let mut h = Sha256::new();
    let mut f = File::open(path)?;
    let mut buf = vec![0; 1 << 16];
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(hex(&h.finalize())),
            n => h.update(&buf[..n]),
        }
    }
}

fn add(t: &mut tar::Builder<impl Write>, dir: &Path, at: &Path) -> io::Result<u64> {
    let mut all = Vec::new();
    for e in std::fs::read_dir(dir)? {
        all.push(e?);
    }
    all.sort_by_key(|e| e.file_name());
    let mut size = 0;
    for e in all {
        let (path, at) = (e.path(), at.join(e.file_name()));
        let kind = e.file_type()?;
        if kind.is_dir() {
            size += add(t, &path, &at)?;
        } else if kind.is_file() {
            let mut f = File::open(&path)?;
            let len = f.metadata()?.len();
            let mut h = tar::Header::new_gnu();
            h.set_size(len);
            h.set_mode(mode(&f)?);
            // The same files make the same archive.
            h.set_mtime(1);
            t.append_data(&mut h, &at, &mut f)?;
            size += len;
        } else {
            return Err(io::Error::other(format!("{} is a link", path.display())));
        }
    }
    Ok(size)
}

#[cfg(unix)]
fn mode(f: &File) -> io::Result<u32> {
    use std::os::unix::fs::PermissionsExt;
    Ok(f.metadata()?.permissions().mode() & 0o755)
}

#[cfg(not(unix))]
fn mode(_: &File) -> io::Result<u32> {
    Ok(0o755)
}

/// Pack all in `dir` into `to`. How large it is unpacked.
pub fn pack(dir: &Path, to: &Path) -> io::Result<u64> {
    let gz = flate2::write::GzEncoder::new(
        BufWriter::new(File::create(to)?),
        flate2::Compression::best(),
    );
    let mut t = tar::Builder::new(gz);
    let size = add(&mut t, dir, Path::new(""))?;
    t.into_inner()?.finish()?.flush()?;
    Ok(size)
}

/// Unpack into `to`, a folder that isn't there yet. Only files and folders,
/// all of them inside it, each on the disk when this returns.
pub fn unpack(from: impl Read, to: &Path, at_most: u64) -> Result<()> {
    let odd = || Error::NotOurs("the archive holds something odd".into());
    let read = |e: io::Error| match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::PermissionDenied => Error::Io {
            what: "Couldn’t unpack the new version".into(),
            source: e,
        },
        _ => Error::NotOurs(format!("the archive can’t be read ({e})")),
    };
    std::fs::create_dir_all(to).doing(|| format!("Couldn’t make {}", to.display()))?;
    let mut t = tar::Archive::new(flate2::read::GzDecoder::new(BufReader::new(from)));
    let mut left = at_most.min(MAX_UNPACKED);
    for e in t.entries().map_err(read)? {
        let mut e = e.map_err(read)?;
        let path = e.path().map_err(read)?.into_owned();
        if !path.components().all(|c| matches!(c, Component::Normal(_)))
            || !e.header().entry_type().is_file()
        {
            return Err(odd());
        }
        left = left.checked_sub(e.size()).ok_or_else(odd)?;
        let out = to.join(&path);
        let wrote = (|| {
            if let Some(d) = out.parent() {
                std::fs::create_dir_all(d)?;
            }
            let mut f = File::options().write(true).create_new(true).open(&out)?;
            io::copy(&mut e, &mut f)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = e.header().mode()? & 0o755;
                f.set_permissions(std::fs::Permissions::from_mode(mode | 0o600))?;
            }
            // Else a power cut right after could leave empty programs.
            f.sync_all()
        })();
        wrote.map_err(read)?;
    }
    Ok(())
}

// ------------------------------------------------- inside the installer

const MARK: &[u8; 16] = b"MELLIFER-PACKAGE";

/// Where the sections of a Windows program end. What is behind them Windows
/// doesn't load.
fn end_of_program(f: &mut File) -> io::Result<u64> {
    let odd = || io::Error::other("not a Windows program");
    let mut head = vec![0; 4096];
    f.seek(SeekFrom::Start(0))?;
    f.read_exact(&mut head)?;
    let u16_at = |i: usize| {
        let b = head.get(i..i + 2)?;
        Some(u16::from_le_bytes([b[0], b[1]]) as usize)
    };
    let u32_at = |i: usize| {
        let b = head.get(i..i + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let pe = u32_at(0x3c).filter(|_| head.starts_with(b"MZ"));
    let pe = pe.ok_or_else(odd)?;
    if head.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err(odd());
    }
    let sections = u16_at(pe + 6).ok_or_else(odd)?;
    let table = pe + 24 + u16_at(pe + 20).ok_or_else(odd)?;
    let mut end = 0;
    for i in 0..sections {
        let at = table + i * 40;
        let size = u32_at(at + 16).ok_or_else(odd)?;
        let from = u32_at(at + 20).ok_or_else(odd)?;
        end = end.max(from + size);
    }
    Ok(end as u64)
}

/// `program` may be signed. Its signature lay behind the sections and is cut
/// off; what still points there would keep anybody from signing the whole.
fn forget_signature(f: &mut File) -> io::Result<()> {
    let odd = || io::Error::other("not a Windows program");
    let mut head = vec![0; 4096];
    f.seek(SeekFrom::Start(0))?;
    f.read_exact(&mut head)?;
    let pe = u32::from_le_bytes(head[0x3c..0x40].try_into().map_err(|_| odd())?) as usize;
    let optional = pe + 24;
    // 32 bits, or 64: how far its list of tables is.
    let tables = match head.get(optional..optional + 2) {
        Some([0x0b, 1]) => optional + 96,
        Some([0x0b, 2]) => optional + 112,
        _ => return Err(odd()),
    };
    // The fifth; the sum over all of the file doesn't fit either any more.
    for (at, n) in [(tables + 4 * 8, 8), (optional + 64, 4)] {
        f.seek(SeekFrom::Start(at as u64))?;
        f.write_all(&[0; 8][..n])?;
    }
    Ok(())
}

/// The names of the libraries that the Windows program in `b` wants from the
/// system, so that a release that needs one a clean PC lacks isn't made.
/// `None` if it isn't one for 64 bits.
pub fn imports(b: &[u8]) -> Option<Vec<String>> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize);
    let u32_at = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize);
    let pe = u32_at(0x3c)?;
    if b.get(pe..pe + 4)? != b"PE\0\0" || u16_at(pe + 24)? != 0x20b {
        return None;
    }
    let sections = pe + 24 + u16_at(pe + 20)?;
    // Where in the file lies what is loaded at `rva`?
    let at = |rva: usize| {
        (0..u16_at(pe + 6)?).find_map(|i| {
            let s = sections + i * 40;
            let (from, size) = (u32_at(s + 12)?, u32_at(s + 16)?);
            (from..from + size)
                .contains(&rva)
                .then(|| Some(rva - from + u32_at(s + 20)?))?
        })
    };
    let mut names = Vec::new();
    // The ones that are loaded at the start, and those on first use.
    for (table, step, name) in [(1, 20, 12), (13, 32, 4)] {
        let rva = u32_at(pe + 24 + 112 + table * 8)?;
        if rva == 0 {
            continue;
        }
        let mut i = at(rva)?;
        while u32_at(i + name)? != 0 {
            let n = at(u32_at(i + name)?)?;
            let end = b.get(n..)?.iter().position(|c| *c == 0)?;
            names.push(String::from_utf8_lossy(&b[n..n + end]).to_lowercase());
            i += step;
        }
    }
    Some(names)
}

/// The installer: `program` with the archive `package` behind it.
pub fn join(program: &Path, package: &Path, to: &Path) -> io::Result<()> {
    std::fs::copy(program, to)?;
    let mut f = File::options().read(true).write(true).open(to)?;
    let end = end_of_program(&mut f)?;
    f.set_len(end)?;
    forget_signature(&mut f)?;
    f.seek(SeekFrom::Start(end))?;
    let mut p = File::open(package)?;
    f.write_all(MARK)?;
    f.write_all(&p.metadata()?.len().to_le_bytes())?;
    io::copy(&mut p, &mut f)?;
    // Signing pads to eight bytes; do it here so it has nothing to add.
    let n = f.stream_position()?;
    f.write_all(&vec![0; (8 - n % 8) as usize % 8])?;
    f.sync_all()
}

/// The archive inside `program`, if it has one.
pub fn inside(program: &Path) -> io::Result<Option<impl Read + use<>>> {
    let mut f = File::open(program)?;
    let Ok(end) = end_of_program(&mut f) else {
        return Ok(None);
    };
    f.seek(SeekFrom::Start(end))?;
    let (mut mark, mut len) = ([0; 16], [0; 8]);
    if f.read_exact(&mut mark).is_err() || &mark != MARK {
        return Ok(None);
    }
    f.read_exact(&mut len)?;
    Ok(Some(f.take(u64::from_le_bytes(len))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some_files(d: &Path) {
        std::fs::create_dir_all(d.join("box")).unwrap();
        std::fs::write(d.join("a.txt"), "one").unwrap();
        std::fs::write(d.join("box/b é.txt"), "two!").unwrap();
    }

    #[test]
    fn what_is_packed_comes_out() {
        let t = tempfile::tempdir().unwrap();
        let (d, gz, out) = (
            t.path().join("d"),
            t.path().join("x.gz"),
            t.path().join("o"),
        );
        some_files(&d);
        assert_eq!(pack(&d, &gz).unwrap(), 7);
        unpack(File::open(&gz).unwrap(), &out, 7).unwrap();
        let b = std::fs::read_to_string(out.join("box/b é.txt")).unwrap();
        assert_eq!(b, "two!");
        // More in it than was said.
        let e = unpack(File::open(&gz).unwrap(), &t.path().join("p"), 6);
        assert!(matches!(e, Err(Error::NotOurs(_))));
        // Cut off in the middle.
        let half = std::fs::read(&gz).unwrap();
        let half = &half[..half.len() / 2];
        assert!(unpack(half, &t.path().join("q"), 7).is_err());
    }

    #[test]
    fn nothing_gets_out_of_the_folder() {
        let t = tempfile::tempdir().unwrap();
        let make = |name: &[u8], kind: tar::EntryType| {
            let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut b = tar::Builder::new(gz);
            let mut h = tar::Header::new_gnu();
            h.as_old_mut().name[..name.len()].copy_from_slice(name);
            h.set_entry_type(kind);
            if kind == tar::EntryType::Symlink {
                h.set_link_name("/etc").unwrap();
            }
            h.set_size(0);
            h.set_mode(0o644);
            h.set_cksum();
            b.append(&h, io::empty()).unwrap();
            b.into_inner().unwrap().finish().unwrap()
        };
        use tar::EntryType::{Regular, Symlink};
        for (i, (name, kind)) in [
            (&b"../out"[..], Regular),
            (b"/abs", Regular),
            (b"a/../../out", Regular),
            (b"link", Symlink),
        ]
        .into_iter()
        .enumerate()
        {
            let to = t.path().join(i.to_string());
            assert!(unpack(&make(name, kind)[..], &to, 100).is_err(), "{i}");
        }
        unpack(&make(b"fine", Regular)[..], &t.path().join("f"), 100).unwrap();
        assert!(!t.path().join("out").exists());
    }

    #[cfg(windows)]
    #[test]
    fn what_a_program_needs_is_read() {
        let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let all = imports(&me).unwrap();
        assert!(all.iter().any(|n| n == "kernel32.dll"), "{all:?}");
        assert!(all.iter().all(|n| n.ends_with(".dll")), "{all:?}");
        assert_eq!(imports(b"MZ no"), None);
    }

    /// Also with bytes behind the archive, as a signature puts them there.
    #[cfg(windows)]
    #[test]
    fn an_installer_carries_its_package() {
        let t = tempfile::tempdir().unwrap();
        let (d, gz) = (t.path().join("d"), t.path().join("x.gz"));
        some_files(&d);
        pack(&d, &gz).unwrap();
        let me = std::env::current_exe().unwrap();
        assert!(inside(&me).unwrap().is_none());
        let exe = t.path().join("setup.exe");
        // Signed: an entry in its head says where the signature is.
        let signed = t.path().join("signed.exe");
        let mut b = std::fs::read(&me).unwrap();
        let pe = u32::from_le_bytes(b[0x3c..0x40].try_into().unwrap()) as usize;
        let entry = pe + 24 + 112 + 32..pe + 24 + 112 + 40;
        let len = b.len() as u32;
        b[entry.clone()][..4].copy_from_slice(&len.to_le_bytes());
        b[entry.clone()][4..].copy_from_slice(&512u32.to_le_bytes());
        b.extend([1; 512]);
        std::fs::write(&signed, b).unwrap();
        join(&signed, &gz, &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap()[entry], [0; 8]);
        assert_eq!(std::fs::metadata(&exe).unwrap().len() % 8, 0);
        let mut f = File::options().append(true).open(&exe).unwrap();
        f.write_all(&[7; 4096]).unwrap();
        drop(f);
        let mut got = Vec::new();
        inside(&exe)
            .unwrap()
            .unwrap()
            .read_to_end(&mut got)
            .unwrap();
        assert_eq!(got, std::fs::read(&gz).unwrap());
        let c = std::process::Command::new(&exe).arg("--list").output();
        assert!(c.unwrap().status.success(), "it still runs");
    }
}
