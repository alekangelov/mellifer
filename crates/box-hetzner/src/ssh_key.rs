//! The user's ssh public key. Only `*.pub` files are ever opened.

use std::path::Path;

use base64::Engine as _;
use md5::{Digest, Md5};

use crate::error::{Error, Result};

/// An OpenSSH public key line, e.g. `ssh-ed25519 AAAA... me@mac`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    /// `ssh-ed25519`, `ssh-rsa`, `ecdsa-sha2-nistp256`, ...
    pub algo: String,
    /// The base64 key blob.
    pub blob: String,
    /// The trailing comment, if any.
    pub comment: Option<String>,
}

const ALGOS: &[&str] = &[
    "ssh-ed25519",
    "ssh-rsa",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
];

impl PublicKey {
    /// Read a public key file. Refuses any path that does not end in `.pub`, so a
    /// private key is never opened by mistake.
    pub fn read(path: &Path) -> Result<Self> {
        if path.extension().and_then(|e| e.to_str()) != Some("pub") {
            return Err(Error::NotPublicKeyPath(path.to_owned()));
        }
        let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(&text).map_err(|reason| Error::BadPublicKey {
            path: path.to_owned(),
            reason,
        })
    }

    /// Parse one OpenSSH public key line.
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        if text.contains("PRIVATE KEY") {
            return Err("this looks like a private key".into());
        }
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .ok_or("the file is empty")?;
        let mut parts = line.split_whitespace();
        let algo = parts.next().unwrap_or_default();
        if !ALGOS.contains(&algo) {
            return Err(format!("unknown key type {algo:?}"));
        }
        let blob = parts.next().ok_or("no key data after the key type")?;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(blob)
            .map_err(|_| "the key data is not base64")?;
        // The blob starts with the algorithm name as an ssh string.
        let n = raw
            .get(..4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
        if n.and_then(|n| raw.get(4..4 + n)) != Some(algo.as_bytes()) {
            return Err("the key data does not match the key type".into());
        }
        let comment = parts.collect::<Vec<_>>().join(" ");
        Ok(PublicKey {
            algo: algo.to_owned(),
            blob: blob.to_owned(),
            comment: (!comment.is_empty()).then_some(comment),
        })
    }

    /// The key as one line, as Hetzner and `authorized_keys` want it.
    pub fn line(&self) -> String {
        match &self.comment {
            Some(c) => format!("{} {} {}", self.algo, self.blob, c),
            None => format!("{} {}", self.algo, self.blob),
        }
    }

    /// The MD5 fingerprint (`aa:bb:...`), which is what Hetzner filters ssh keys by.
    pub fn md5_fingerprint(&self) -> String {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(&self.blob)
            .unwrap_or_default();
        Md5::digest(&raw)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // A throwaway key generated for these tests only.
    pub(crate) const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEsJHHZjTMysXhyV4B3eKTFkVQosFfm1E/QrqWxXsW6G test@mellifer";
    pub(crate) const FINGERPRINT: &str = "38:fb:25:af:47:21:4a:5d:54:d1:11:73:91:e4:64:b3";

    #[test]
    fn parses_and_fingerprints() {
        let k = PublicKey::parse(&format!("{KEY}\n")).unwrap();
        assert_eq!(k.algo, "ssh-ed25519");
        assert_eq!(k.comment.as_deref(), Some("test@mellifer"));
        assert_eq!(k.line(), KEY);
        // `ssh-keygen -l -E md5` says the same.
        assert_eq!(k.md5_fingerprint(), FINGERPRINT);
    }

    #[test]
    fn rejects_non_pub_paths_without_reading() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("id_ed25519");
        std::fs::write(&p, KEY).unwrap();
        assert!(matches!(
            PublicKey::read(&p),
            Err(Error::NotPublicKeyPath(_))
        ));
        let p = d.path().join("id_ed25519.pub.bak");
        assert!(matches!(
            PublicKey::read(&p),
            Err(Error::NotPublicKeyPath(_))
        ));
    }

    #[test]
    fn reads_pub_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("id_ed25519.pub");
        std::fs::write(&p, KEY).unwrap();
        assert_eq!(PublicKey::read(&p).unwrap().line(), KEY);
    }

    #[test]
    fn rejects_garbage() {
        assert!(PublicKey::parse("-----BEGIN OPENSSH PRIVATE KEY-----\nabc").is_err());
        assert!(PublicKey::parse("").is_err());
        assert!(PublicKey::parse("ssh-foo AAAA").is_err());
        assert!(PublicKey::parse("ssh-ed25519 !!!").is_err());
        // An ed25519 blob labelled as rsa.
        assert!(PublicKey::parse(&KEY.replace("ssh-ed25519", "ssh-rsa")).is_err());
    }
}
