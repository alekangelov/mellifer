//! Install melliferd as a launchd agent so crews survive logout and reboots.

use std::path::{Path, PathBuf};

pub const LABEL: &str = "dev.mellifer.daemon";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The plist: runs `melliferd run` at load, restarts it if it crashes, and
/// bakes in PATH so it finds the user's `claude`, `git` and `gh`.
pub fn plist(exe: &Path, path_env: &str, log: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>run</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>EnvironmentVariables</key>
  <dict><key>PATH</key><string>{path}</string></dict>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
  <key>ProcessType</key><string>Background</string>
</dict>
</plist>
"#,
        exe = xml_escape(&exe.to_string_lossy()),
        path = xml_escape(path_env),
        log = xml_escape(&log.to_string_lossy()),
    )
}

pub fn plist_path() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    home.join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_shape() {
        let p = plist(
            Path::new("/opt/m & d/melliferd"),
            "/opt/homebrew/bin:/usr/bin",
            Path::new("/Users/x/.mellifer/melliferd.log"),
        );
        assert!(p.contains("<string>dev.mellifer.daemon</string>"));
        assert!(p.contains("<string>/opt/m &amp; d/melliferd</string>"));
        assert!(p.contains("<string>/opt/homebrew/bin:/usr/bin</string>"));
        assert!(p.contains("<key>SuccessfulExit</key><false/>"));
    }
}
