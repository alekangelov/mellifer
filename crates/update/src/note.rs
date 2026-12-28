//! `update.json`: what a release offers. The text that counts is signed with
//! our own ed25519 key, whose public half is built in, so whoever can change
//! the download page still can't make anybody install something else.

use std::collections::BTreeMap;

use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{Error, Result, version};

/// Signed before the text, so that a signature for something else is none.
const WHAT: &[u8] = b"mellifer update 1\n";
/// `update.json` is never larger.
pub const MAX: u64 = 64 << 10;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    pub size: u64,
    /// Of all in it, unpacked.
    pub unpacked: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// [`crate::ID`]: a test build's update is none for the real one.
    pub product: String,
    pub version: String,
    /// When it was signed, and until when it counts as the newest word, in
    /// Unix seconds. Whoever holds the page can go on showing an old note, but
    /// not make it younger.
    #[serde(default)]
    pub made: i64,
    #[serde(default)]
    pub until: i64,
    /// By the kind of computer, [`crate::TARGET`].
    pub files: BTreeMap<String, File>,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    /// The note as text: byte for byte what was signed.
    signed: String,
    signature: String,
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// The keys in a file like `release-keys.txt`. A line that is no key is left
/// out, never taken for one.
pub fn keys(text: &str) -> Vec<VerifyingKey> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| <[u8; 32]>::try_from(unhex(l)?).ok())
        .filter_map(|k| VerifyingKey::from_bytes(&k).ok())
        .filter(|k| !k.is_weak())
        .collect()
}

fn bad<T>(why: &str) -> Result<T> {
    Err(Error::NotOurs(why.into()))
}

/// A name of a file next to the note, and nothing that leads elsewhere.
fn plain_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 100
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// A note counts this long. Before that comes a new release, or the same note
/// signed anew (docs/RELEASE.md).
pub const LASTS: i64 = 180 * 86_400;

/// Should there be a newer note than one that counts from `made` to `until`?
/// `seen`: the youngest there was. The clock may be wrong, so this is no more
/// than a reason to have a look.
pub fn stale(made: i64, until: i64, seen: i64, now: i64) -> bool {
    made < seen || (until > 0 && now > until)
}

impl Note {
    pub fn sign(&self, key: &SigningKey) -> String {
        use ed25519_dalek::Signer;
        let signed = serde_json::to_string(self).expect("a note is plain data");
        let signature = hex(&key.sign(&[WHAT, signed.as_bytes()].concat()).to_bytes());
        serde_json::to_string_pretty(&Envelope { signed, signature }).expect("plain data") + "\n"
    }

    /// The note in `text`, if one of `keys` signed it and it makes sense.
    pub fn read(text: &[u8], keys: &[VerifyingKey]) -> Result<Note> {
        let Ok(e) = serde_json::from_slice::<Envelope>(text) else {
            return bad("the answer isn’t a release note");
        };
        let sig = unhex(&e.signature).and_then(|s| Signature::from_slice(&s).ok());
        let Some(sig) = sig else {
            return bad("it has no signature");
        };
        let all = [WHAT, e.signed.as_bytes()].concat();
        if !keys.iter().any(|k| k.verify_strict(&all, &sig).is_ok()) {
            return bad("the signature is wrong");
        }
        let Ok(n) = serde_json::from_str::<Note>(&e.signed) else {
            return bad("this version can’t read it");
        };
        if n.product != crate::ID {
            return bad("it is for another program");
        }
        if version(&n.version).is_none()
            || !n.files.values().all(|f| {
                plain_name(&f.name) && f.sha256.len() == 64 && f.size > 0 && f.unpacked > 0
            })
        {
            return bad("it says something that can’t be");
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> SigningKey {
        SigningKey::from_bytes(&[n; 32])
    }

    fn note(v: &str, name: &str) -> Note {
        let f = File {
            name: name.into(),
            size: 5,
            unpacked: 9,
            sha256: "a".repeat(64),
        };
        Note {
            product: crate::ID.into(),
            version: v.into(),
            made: 100,
            until: 200,
            files: [("windows-x86_64".to_string(), f)].into(),
        }
    }

    #[test]
    fn only_our_signature_counts() {
        let ours = [key(1).verifying_key(), key(2).verifying_key()];
        let n = note("0.2.0", "a.tar.gz");
        for k in [1, 2] {
            assert_eq!(Note::read(n.sign(&key(k)).as_bytes(), &ours).unwrap(), n);
        }
        let other = n.sign(&key(3));
        assert!(Note::read(other.as_bytes(), &ours).is_err());
        assert!(Note::read(n.sign(&key(1)).as_bytes(), &[]).is_err());
        // One letter of the signed text changed, by whoever holds the page.
        let changed = n.sign(&key(1)).replace("0.2.0", "0.3.0");
        assert!(Note::read(changed.as_bytes(), &ours).is_err());
        for junk in ["", "{}", "<html>", r#"{"signed":"{}","signature":""}"#] {
            assert!(Note::read(junk.as_bytes(), &ours).is_err());
        }
    }

    #[test]
    fn a_signed_note_must_make_sense_too() {
        let ours = [key(1).verifying_key()];
        let read = |n: Note| Note::read(n.sign(&key(1)).as_bytes(), &ours);
        assert!(read(note("0.2.0", "../a.tar.gz")).is_err());
        assert!(read(note("0.2.0", "http://x/a")).is_err());
        assert!(read(note("..", "a.tar.gz")).is_err());
        let mut other = note("0.2.0", "a.tar.gz");
        other.product = "something-else".into();
        assert!(read(other).is_err());
    }

    #[test]
    fn an_old_note_is_known_for_one() {
        let n = note("0.2.0", "a.tar.gz");
        assert!(!stale(n.made, n.until, 0, 150) && !stale(n.made, n.until, 100, 150));
        assert!(stale(n.made, n.until, 0, 201));
        assert!(stale(n.made, n.until, 101, 150), "there was a newer one");
        // The clock went back to 1970, and a note from before there were dates.
        assert!(!stale(n.made, n.until, 100, 0) && !stale(0, 0, 0, 150));
        let old = r#"{"product":"x","version":"0.1.0","files":{}}"#;
        assert_eq!(serde_json::from_str::<Note>(old).unwrap().until, 0);
    }

    #[test]
    fn keys_are_read_and_comments_are_not() {
        let k = hex(key(1).verifying_key().as_bytes());
        let text = format!("# {k}\n\n{k}\nnot a key\n{}\n", &k[..60]);
        assert_eq!(keys(&text), [key(1).verifying_key()]);
        assert_eq!(unhex("0g"), None);
        assert_eq!(unhex("ffé"), None);
        // An all-zero key is a point that anybody can sign for.
        assert!(keys(&"00".repeat(32)).is_empty());
    }
}
