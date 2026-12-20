//! The cloud-init `user_data` every rented box boots with.
//!
//! It creates the `mellifer` user with the user's public key, installs git, curl,
//! build-essential and nodejs, then installs `claude` and `codex` from their official
//! installers, unmodified. Agents run as `mellifer`, which has no sudo: nothing an
//! agent runs gets root on the box. bubblewrap and socat are installed (with an
//! AppArmor profile so Ubuntu 24.04 lets bubblewrap make user namespaces) because
//! claude's sandbox needs them on Linux; the daemon runs claude with
//! `sandbox.failIfUnavailable`, so a box without a working sandbox fails loudly
//! instead of running agents unsandboxed. Nothing signs in: the user runs `claude` and `codex` on the
//! box once and signs in there (docs/BUILD_GUIDE.md, "Rented boxes run Claude Code
//! under the Commercial Terms"). Inbound traffic is limited to ssh; security updates
//! install unattended.

use crate::ssh_key::PublicKey;

/// Login user on every box.
pub const BOX_USER: &str = "mellifer";

/// Written when setup finishes; a health check can test for it.
pub const READY_MARKER: &str = "/var/lib/mellifer/ready";

/// Official installers, run as the `mellifer` user, piped straight to the shell.
/// Claude: <https://code.claude.com/docs/en/setup> (native install, auto-updates,
/// installs to `~/.local/bin/claude`).
pub const CLAUDE_INSTALL: &str = "curl -fsSL https://claude.ai/install.sh | bash";
/// Codex: <https://github.com/openai/codex> README.
pub const CODEX_INSTALL: &str = "curl -fsSL https://chatgpt.com/codex/install.sh | sh";
/// Official npm packages, used only if an installer above fails.
pub const CLAUDE_NPM: &str = "@anthropic-ai/claude-code";
pub const CODEX_NPM: &str = "@openai/codex";

const MOTD: &str = r#"#!/bin/sh
cat <<'MOTD'

  This is a Mellifer box.

  Sign in once, here, before giving it work:
      claude     # then follow the sign-in prompts
      codex      # then follow the sign-in prompts

  Mellifer never sees or copies your sign-in. Every sign-in method
  claude and codex offer is available.

MOTD
"#;

/// AppArmor profile letting `/usr/bin/bwrap` create user namespaces. Ubuntu 24.04
/// restricts unprivileged user namespaces, which stops bubblewrap (and so claude's
/// sandbox). Text from <https://code.claude.com/docs/en/sandbox-troubleshooting>
/// ("Add an AppArmor profile for bubblewrap").
pub const BWRAP_APPARMOR: &str = "abi <abi/4.0>,
include <tunables/global>

profile bwrap /usr/bin/bwrap flags=(unconfined) {
  userns,
  include if exists <local/bwrap>
}
";

/// The setup script. Kept separate from the YAML so it is readable and testable.
fn setup_script() -> String {
    format!(
        r#"#!/bin/bash
# Mellifer box setup. Installs the official, unmodified claude and codex for {user}.
set -u
exec >>/var/log/mellifer-setup.log 2>&1
echo "== mellifer setup $(date -u +%FT%TZ)"

# Inbound: ssh only.
ufw default deny incoming
ufw default allow outgoing
ufw allow OpenSSH
ufw --force enable

as_user() {{ su - {user} -c "$1"; }}

# claude's sandbox on Linux is bubblewrap; let it make user namespaces.
systemctl reload apparmor || apparmor_parser -r /etc/apparmor.d/bwrap || true
as_user 'bwrap --ro-bind / / --dev /dev true' \
  && echo "bubblewrap works" \
  || echo "WARNING: bubblewrap cannot start; claude will refuse to run here"

# claude: official native installer, as {user}.
as_user '{claude}' || {{
  echo "claude installer failed; using npm {claude_npm}"
  npm install -g {claude_npm}
}}
# codex: official installer, as {user}.
as_user '{codex}' || {{
  echo "codex installer failed; using npm {codex_npm}"
  npm install -g {codex_npm}
}}

# Commands run over ssh (ssh box -- claude ...) do not read ~/.profile, so put the
# user's installs on the system PATH with symlinks. The binaries are untouched and
# keep auto-updating in place.
for bin in claude codex; do
  p=$(as_user "command -v $bin" 2>/dev/null || true)
  if [ -n "$p" ] && [ "$p" != "/usr/local/bin/$bin" ] && [ "$p" != "/usr/bin/$bin" ]; then
    ln -sf "$p" /usr/local/bin/$bin
  fi
done

as_user 'claude --version' && as_user 'codex --version' || echo "WARNING: claude or codex missing"
mkdir -p "$(dirname {ready})"
date -u +%FT%TZ > {ready}
echo "== mellifer setup done"
"#,
        user = BOX_USER,
        claude = CLAUDE_INSTALL,
        codex = CODEX_INSTALL,
        claude_npm = CLAUDE_NPM,
        codex_npm = CODEX_NPM,
        ready = READY_MARKER,
    )
}

/// Indent every line of `s` by `n` spaces (for YAML block scalars).
fn indent(s: &str, n: usize) -> String {
    let pad = " ".repeat(n);
    s.lines()
        .map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("{pad}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `#cloud-config` document for a box that `key` can log in to as `mellifer`.
pub fn user_data(key: &PublicKey) -> String {
    // A JSON string is a valid YAML double-quoted scalar, so any comment is safe.
    let key_yaml = serde_json::Value::String(key.line()).to_string();
    format!(
        r#"#cloud-config
# Written by Mellifer. Nothing here signs in to anything.
disable_root: true
ssh_pwauth: false
users:
  - name: {user}
    gecos: Mellifer
    shell: /bin/bash
    lock_passwd: true
    ssh_authorized_keys:
      - {key_yaml}
package_update: true
package_upgrade: true
packages:
  - git
  - curl
  - ca-certificates
  - build-essential
  - nodejs
  - npm
  - bubblewrap
  - socat
  - ufw
  - unattended-upgrades
write_files:
  - path: /etc/apt/apt.conf.d/20auto-upgrades
    permissions: "0644"
    content: |
      APT::Periodic::Update-Package-Lists "1";
      APT::Periodic::Unattended-Upgrade "1";
  - path: /etc/apparmor.d/bwrap
    permissions: "0644"
    content: |
{bwrap}
  - path: /etc/update-motd.d/99-mellifer
    permissions: "0755"
    content: |
{motd}
  - path: /usr/local/sbin/mellifer-setup
    permissions: "0755"
    content: |
{script}
runcmd:
  - [systemctl, enable, --now, unattended-upgrades]
  - [/usr/local/sbin/mellifer-setup]
"#,
        user = BOX_USER,
        motd = indent(MOTD, 6),
        bwrap = indent(BWRAP_APPARMOR, 6),
        script = indent(&setup_script(), 6),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh_key::tests::KEY;

    fn doc() -> String {
        user_data(&PublicKey::parse(KEY).unwrap())
    }

    #[test]
    fn has_user_key_and_packages() {
        let d = doc();
        assert!(d.starts_with("#cloud-config\n"));
        assert!(d.contains("  - name: mellifer\n"));
        assert!(d.contains(&format!("      - \"{KEY}\"\n")));
        for p in [
            "git",
            "curl",
            "build-essential",
            "nodejs",
            "unattended-upgrades",
            "ufw",
            "bubblewrap",
            "socat",
        ] {
            assert!(d.contains(&format!("  - {p}\n")), "package {p}");
        }
        assert!(d.contains("ssh_pwauth: false"));
    }

    #[test]
    fn installs_official_binaries_and_signs_in_to_nothing() {
        let d = doc();
        assert!(d.contains(CLAUDE_INSTALL));
        assert!(d.contains(CODEX_INSTALL));
        assert!(d.contains("claude     # then follow the sign-in prompts"));
        let lower = d.to_lowercase();
        for banned in [
            "api_key",
            "anthropic_api_key",
            "openai_api_key",
            "login",
            "token",
        ] {
            assert!(!lower.contains(banned), "user_data mentions {banned}");
        }
    }

    #[test]
    fn box_user_has_no_sudo_and_bwrap_may_use_user_namespaces() {
        let d = doc();
        let lower = d.to_lowercase();
        assert!(!lower.contains("sudo"), "the box user must not get sudo");
        assert!(!lower.contains("nopasswd"));
        assert!(!d.contains("groups:"));
        assert!(d.contains("  - path: /etc/apparmor.d/bwrap\n"));
        assert!(d.contains("      profile bwrap /usr/bin/bwrap flags=(unconfined) {\n"));
        assert!(d.contains("        userns,\n"));
        assert!(d.contains("systemctl reload apparmor"));
    }

    #[test]
    fn firewall_allows_only_ssh_inbound() {
        let d = doc();
        assert!(d.contains("ufw default deny incoming"));
        let allows: Vec<_> = d.lines().filter(|l| l.contains("ufw allow")).collect();
        assert_eq!(allows, vec!["      ufw allow OpenSSH"]);
    }

    #[test]
    fn yaml_block_scalars_are_indented() {
        // Every line under a `content: |` must be indented at least 6 spaces or empty,
        // until the next top-level or list key.
        let d = doc();
        let mut in_block = false;
        for l in d.lines() {
            if l.trim_end().ends_with("content: |") {
                in_block = true;
                continue;
            }
            if in_block {
                if l.starts_with("  - path:") || l.starts_with("runcmd:") {
                    in_block = false;
                } else {
                    assert!(l.is_empty() || l.starts_with("      "), "bad line {l:?}");
                }
            }
        }
    }

    #[test]
    fn fits_hetzner_user_data_limit() {
        assert!(doc().len() < 32 * 1024);
    }
}
