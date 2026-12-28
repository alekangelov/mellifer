//! Files that go to an agent with a chat message.
//!
//! Images and PDFs are handed over as they are. Text files are quoted in the
//! message, so they reach an agent on a box too, which can't see this disk.
//! Any other file goes to the box first (`box_files.rs`) and is named here.

use std::path::Path;

use mellifer_core::session::Media;
use mellifer_core::{SessionKind, session};
use mellifer_keep::files::is_login;
use mellifer_protocol::{ChatMessage, files::from_box};

use crate::{Error, Result};

/// The box that is this computer, for files another one sent here. No box can
/// have that name.
pub const HERE: &str = "-";
/// What the agents' APIs take for one image, before base64.
const MAX_IMAGE: u64 = 3_900_000;
const MAX_PDF: u64 = 20_000_000;
const MAX_TEXT: u64 = 400_000;

/// By content, not by name: a wrong type makes the API refuse the message.
fn media_type(head: &[u8]) -> Option<&'static str> {
    match head {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        [b'%', b'P', b'D', b'F', ..] => Some("application/pdf"),
        _ => None,
    }
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for ch in bytes.chunks(3) {
        let n = ch
            .iter()
            .chain(&[0, 0])
            .take(3)
            .fold(0u32, |n, b| n << 8 | u32::from(*b));
        for i in 0..4 {
            out.push(if i <= ch.len() {
                ABC[(n >> (18 - 6 * i)) as usize & 63] as char
            } else {
                '='
            });
        }
    }
    out
}

fn file_name(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// A chat's name from its first message, or from what came with it.
pub fn title(m: &ChatMessage) -> String {
    let t = session::title_from(&m.text);
    match m.attachments.first() {
        Some(p) if t.is_empty() => session::title_from(file_name(p)),
        _ => t,
    }
}

/// The folders on the box that files sent there with `m` are in.
pub fn folders(m: &ChatMessage) -> Vec<String> {
    let sent = m.attachments.iter().filter_map(|a| Some(from_box(a)?.1));
    let dir = |p: &str| p.rsplit_once('/').map(|(d, _)| d.to_string());
    sent.filter_map(dir).collect()
}

/// The prompt for `m`, and the media that goes with it. `on` is the box the
/// chat runs on.
pub fn load(m: &ChatMessage, kind: SessionKind, on: Option<&str>) -> Result<(String, Vec<Media>)> {
    let mut prompt = String::new();
    let mut media = Vec::new();
    for path in &m.attachments {
        let name = file_name(path);
        let bad = |why: &str| Error::Invalid(format!("{name}: {why}"));
        if let Some((there, path)) = from_box(path) {
            // `HERE`: this is a home on a box, and the user's computer sent it.
            if on != Some(there) && (there != HERE || on.is_some()) {
                return Err(bad(&format!("it was sent to {there}; attach it again")));
            }
            // Only what `box_files::send` made.
            if path.contains(char::is_control)
                || path.contains("/../")
                || !path.contains("/.mellifer/uploads/")
            {
                return Err(bad("not a file Mellifer sent"));
            }
            prompt.push_str(&format!(
                "\n\n<attached-file name={name:?} path={path:?}>\nThe user attached this file. \
                 It is on this computer, at that path.\n</attached-file>"
            ));
            continue;
        }
        let p = Path::new(path);
        if is_login(p) {
            return Err(bad("this is a sign-in, which Mellifer never reads"));
        }
        let meta = std::fs::metadata(p).map_err(|e| bad(&e.to_string()))?;
        if !meta.is_file() {
            return Err(bad("not a file"));
        }
        if meta.len() > MAX_PDF {
            return Err(bad("too big to send"));
        }
        let bytes = std::fs::read(p).map_err(|e| bad(&e.to_string()))?;
        let size = bytes.len() as u64;
        match media_type(&bytes) {
            Some("application/pdf") if !kind.agent().is_some_and(|a| a.can().pdfs) => {
                let name = kind.agent().map_or("a terminal", |a| a.label());
                return Err(bad(&format!("{name} can't read PDFs; Claude can")));
            }
            Some(t) => {
                if t != "application/pdf" && size > MAX_IMAGE {
                    return Err(bad("the image is too big to send"));
                }
                media.push(Media {
                    media_type: t.into(),
                    base64: base64(&bytes),
                });
            }
            None if size > MAX_TEXT => return Err(bad("too long to quote in a message")),
            None => {
                let text = String::from_utf8(bytes)
                    .ok()
                    .filter(|t| !t.contains('\0'))
                    .ok_or_else(|| bad("not an image, a PDF or a text file"))?;
                prompt.push_str(&format!(
                    "\n\n<attached-file name={name:?}>\n{}\n</attached-file>",
                    text.trim_end()
                ));
            }
        }
    }
    // The user's words first: a command like /review must start the message.
    Ok((format!("{}{prompt}", m.text).trim().to_string(), media))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_pads() {
        for (a, b) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(a.as_bytes()), b);
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn files_go_by_what_is_in_them() {
        let t = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let p = t.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            p.to_string_lossy().into_owned()
        };
        let msg = |text: &str, attachments: Vec<String>| ChatMessage {
            text: text.into(),
            attachments,
        };
        // A PNG called .txt is still a PNG.
        let png = file("shot.txt", b"\x89PNG\r\n\x1a\n");
        let log = file("a.log", b"boom\n");
        let m = msg("/review this", vec![png.clone(), log]);
        let (prompt, media) = load(&m, SessionKind::Claude, None).unwrap();
        assert_eq!(media[0].media_type, "image/png");
        assert!(prompt.starts_with("/review this\n\n<attached-file name=\"a.log\">\nboom\n<"));
        assert_eq!(title(&m), "/review this");
        assert_eq!(title(&msg(" ", vec![png])), "shot.txt");

        let pdf = msg("", vec![file("d.pdf", b"%PDF-1.7")]);
        assert_eq!(load(&pdf, SessionKind::Claude, None).unwrap().1.len(), 1);
        assert!(load(&pdf, SessionKind::Codex, None).is_err());
        let zip = msg("x", vec![file("z.zip", b"PK\x03\x04\0\0\xff")]);
        assert!(load(&zip, SessionKind::Claude, None).is_err());
        let gone = msg("x", vec!["/no/such/file".into()]);
        assert!(load(&gone, SessionKind::Claude, None).is_err());
    }

    #[test]
    fn files_on_the_box_are_named() {
        let at = "box://dev/home/a/.mellifer/uploads/up-1/it's a.zip";
        let m = |a: &str| ChatMessage {
            text: "unpack".into(),
            attachments: vec![a.into()],
        };
        let load = |a: &str, on| load(&m(a), SessionKind::Codex, on);
        let (p, media) = load(at, Some("dev")).unwrap();
        assert!(p.starts_with("unpack\n\n<attached-file name=\"it's a.zip\" path=\"/home/a/"));
        assert!(media.is_empty());
        assert_eq!(folders(&m(at)), ["/home/a/.mellifer/uploads/up-1"]);
        assert_eq!(title(&m(at)), "unpack");
        // The chat moved, or somebody made the name up.
        assert!(load(at, None).is_err() && load(at, Some("other")).is_err());
        for bad in [
            "box://dev/etc/passwd",
            "box://dev/home/a/.mellifer/uploads/../../.ssh/id",
            "box://dev/home/a/.mellifer/uploads/x\ny",
        ] {
            assert!(load(bad, Some("dev")).is_err(), "{bad}");
        }
    }

    #[test]
    fn sign_ins_are_never_read() {
        let t = tempfile::tempdir().unwrap();
        for (dir, name) in [(".claude", ".credentials.json"), (".codex", "auth.json")] {
            let p = t.path().join(dir).join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "{}").unwrap();
            let m = ChatMessage {
                text: "x".into(),
                attachments: vec![p.to_string_lossy().into_owned()],
            };
            assert!(load(&m, SessionKind::Claude, None).is_err());
        }
    }
}
