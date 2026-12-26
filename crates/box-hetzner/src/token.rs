//! The user's Hetzner Cloud API token.
//!
//! Read from `HCLOUD_TOKEN`, else from `~/.mellifer/hcloud-token`, which must not be
//! readable by group or others. The token is never logged, never put in an error,
//! and its `Debug` prints `Token(<redacted>)`.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Environment variable checked first (the same one the `hcloud` CLI uses).
pub const TOKEN_ENV: &str = "HCLOUD_TOKEN";

/// A Hetzner Cloud API token. Opaque: no `Display`, `Debug` is redacted.
#[derive(Clone)]
pub struct Token(String);

impl Token {
    /// Wrap a token string. Whitespace around it is dropped.
    pub fn new(s: impl Into<String>) -> Self {
        Token(s.into().trim().to_owned())
    }

    /// The `Authorization` header value. Only the HTTP client calls this.
    pub(crate) fn bearer(&self) -> String {
        format!("Bearer {}", self.0)
    }

    /// Load the token: `HCLOUD_TOKEN` if set and non-empty, else the token file in
    /// `mellifer_home` (normally `~/.mellifer`).
    pub fn load(mellifer_home: &Path) -> Result<Self> {
        Self::load_from(std::env::var(TOKEN_ENV).ok(), &token_path(mellifer_home))
    }

    /// Like [`Token::load`] with the environment value passed in (for tests).
    pub fn load_from(env_value: Option<String>, file: &Path) -> Result<Self> {
        if let Some(v) = env_value
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            return Ok(Token(v));
        }
        Self::from_file(file)
    }

    /// Read the token from `path`, refusing it if group or others can read it.
    pub fn from_file(path: &Path) -> Result<Self> {
        let io = |source| Error::Io {
            path: path.to_owned(),
            source,
        };
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NoToken(path.to_owned()));
            }
            Err(e) => return Err(io(e)),
        };
        check_mode(path, &meta)?;
        let s = std::fs::read_to_string(path).map_err(io)?;
        let t = s.trim();
        if t.is_empty() {
            return Err(Error::EmptyToken(path.to_owned()));
        }
        Ok(Token(t.to_owned()))
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// `~/.mellifer/hcloud-token`, given `~/.mellifer`.
pub fn token_path(mellifer_home: &Path) -> PathBuf {
    mellifer_home.join("hcloud-token")
}

#[cfg(unix)]
fn check_mode(path: &Path, meta: &std::fs::Metadata) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(Error::TokenFileMode {
            path: path.to_owned(),
            mode,
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_mode(_path: &Path, _meta: &std::fs::Metadata) -> Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const SECRET: &str = "s3cr3t-token-value";

    fn write(dir: &Path, mode: u32, body: &str) -> PathBuf {
        let p = token_path(dir);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        p
    }

    #[test]
    fn env_wins_over_file() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), 0o644, "from-file");
        let t = Token::load_from(Some(format!(" {SECRET}\n")), &p).unwrap();
        assert_eq!(t.bearer(), format!("Bearer {SECRET}"));
    }

    #[test]
    fn empty_env_falls_back_to_file() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), 0o600, &format!("{SECRET}\n"));
        let t = Token::load_from(Some("  ".into()), &p).unwrap();
        assert_eq!(t.bearer(), format!("Bearer {SECRET}"));
    }

    #[test]
    fn file_readable_by_others_is_refused_without_leaking() {
        let d = tempfile::tempdir().unwrap();
        for mode in [0o644, 0o640, 0o604, 0o660] {
            let p = write(d.path(), mode, SECRET);
            let e = Token::from_file(&p).unwrap_err();
            assert!(matches!(e, Error::TokenFileMode { .. }), "{mode:o}: {e}");
            assert!(!e.to_string().contains(SECRET));
            assert!(!format!("{e:?}").contains(SECRET));
        }
    }

    #[test]
    fn owner_only_file_is_accepted() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), 0o600, SECRET);
        assert!(Token::from_file(&p).is_ok());
        let p = write(d.path(), 0o400, SECRET);
        assert!(Token::from_file(&p).is_ok());
    }

    #[test]
    fn missing_and_empty() {
        let d = tempfile::tempdir().unwrap();
        let p = token_path(d.path());
        assert!(matches!(Token::load_from(None, &p), Err(Error::NoToken(_))));
        let p = write(d.path(), 0o600, " \n");
        assert!(matches!(Token::from_file(&p), Err(Error::EmptyToken(_))));
    }

    #[test]
    fn debug_is_redacted() {
        let t = Token::new(SECRET);
        assert_eq!(format!("{t:?}"), "Token(<redacted>)");
        assert!(!format!("{:?}", Some(t)).contains(SECRET));
    }
}
