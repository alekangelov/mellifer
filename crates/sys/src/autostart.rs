//! Opening the app when the user signs in to Windows: a value under the
//! user's own `Run` key, which Task Manager also shows and can switch off.

use std::io;
use std::path::Path;

/// Where the value goes; a test uses a key of its own.
const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Start `app` at sign-in, or stop doing so.
pub fn start_at_login(app: &Path, on: bool) -> io::Result<()> {
    change(RUN, crate::product::NAME, app, on)
}

#[cfg(windows)]
fn reg(args: &[&str]) -> io::Result<std::process::Output> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut c = std::process::Command::new(Path::new(&root).join(r"System32\reg.exe"));
    c.args(args);
    crate::quiet(&mut c).output()
}

#[cfg(windows)]
fn change(key: &str, name: &str, app: &Path, on: bool) -> io::Result<()> {
    let there = || reg(&["query", key, "/v", name]).map(|o| o.status.success());
    if !on && !there()? {
        return Ok(());
    }
    let out = if on {
        let cmd = format!("\"{}\"", app.display());
        reg(&["add", key, "/v", name, "/t", "REG_SZ", "/d", &cmd, "/f"])?
    } else {
        reg(&["delete", key, "/v", name, "/f"])?
    };
    if out.status.success() {
        return Ok(());
    }
    Err(io::Error::other(
        String::from_utf8_lossy(&out.stderr).trim().to_string(),
    ))
}

#[cfg(not(windows))]
fn change(_: &str, _: &str, _: &Path, _: bool) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_value_comes_and_goes() {
        let key = format!(r"HKCU\Software\mellifer-test-{}", std::process::id());
        let app = Path::new(r"C:\Program Files\My Apps\mellifer-app.exe");
        let read = || {
            let o = reg(&["query", &key, "/v", "Mellifer"]).unwrap();
            String::from_utf8_lossy(&o.stdout).into_owned()
        };
        change(&key, "Mellifer", app, true).unwrap();
        change(&key, "Mellifer", app, true).unwrap();
        assert!(read().contains("\"C:\\Program Files\\My Apps\\mellifer-app.exe\""));
        change(&key, "Mellifer", app, false).unwrap();
        assert!(!read().contains("Mellifer"));
        // Off when it is off already.
        change(&key, "Mellifer", app, false).unwrap();
        reg(&["delete", &key, "/f"]).unwrap();
    }
}
