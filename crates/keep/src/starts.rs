//! Files of a project that make a coding agent start programs by itself, or
//! say what it may do. `claude -p` runs a project's hooks and servers without
//! asking whether it is trusted, so work from another computer must not bring
//! such a file unseen.

use std::collections::HashSet;
use std::path::Path;

use crate::carry::{Change, Git, words};

type Result<T> = std::result::Result<T, String>;

/// Folders with an agent's settings, hooks, skills, commands and servers, from
/// the agents' own documentation (December 2026). Many read each other's.
pub const DIRS: &[&str] = &[
    ".claude",
    ".claude-plugin",
    ".codex",
    ".agents",
    ".agent",
    "_agents",
    "_agent",
    ".gemini",
    ".qwen",
    ".cursor",
    ".opencode",
    ".copilot",
    ".kiro",
    ".goose",
    ".kimi",
    ".kimi-code",
    ".cline",
    ".clinerules",
    ".augment",
    ".junie",
    ".vibe",
    ".qoder",
    ".grok",
    ".antigravity",
];
pub const FILES: &[&str] = &[".mcp.json", "mcp.json", "opencode.json", "opencode.jsonc"];
/// Copilot's, in `.github`.
pub const GITHUB: &[&str] = &[
    "copilot",
    "hooks",
    "extensions",
    "agents",
    "skills",
    "mcp.json",
    "lsp.json",
];
/// Settings are read up to here, for the scripts they name.
const MAX: usize = 1 << 20;

/// What came and would start something here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Starts {
    pub files: Vec<String>,
    /// All their names and git's ids of their content: the user's yes is for
    /// these alone. Not a short sum: a box could prepare two sets with the same.
    pub print: String,
}

/// A part of a name as the disk takes it: Windows drops the end of `.claude.`
/// and of `.claude::$DATA`, and a Mac takes the long s for an s.
fn plain(part: &str) -> String {
    let p = part.split(':').next().unwrap_or_default();
    let p = p.trim_end_matches(['.', ' ']).to_lowercase();
    p.replace('\u{17f}', "s")
}

/// `CLAUDE~1` is another name for `.claude` on Windows.
fn is_short(part: &str) -> bool {
    let p = part.split('.').next().unwrap_or_default();
    p.rsplit_once('~').is_some_and(|(a, n)| {
        a.len() <= 6 && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Is `name`, from git, such a file or in such a folder?
fn is_one(name: &[u8]) -> bool {
    let name = String::from_utf8_lossy(name);
    let mut last = String::new();
    name.split(['/', '\\']).any(|part| {
        let p = plain(part);
        let hit = DIRS.contains(&&*p)
            || FILES.contains(&&*p)
            || is_short(&p)
            || (last == ".config" && p == "goose")
            || (last == ".github" && GITHUB.contains(&&*p));
        last = p;
        hit
    })
}

/// Folders in `top` that a link with an agent's name leads to, as git names
/// them. Git may not know of the link.
fn linked(top: &Path) -> Vec<String> {
    let Ok(real) = mellifer_sys::canonicalize(top) else {
        return Vec::new();
    };
    let to = |d: &&str| {
        let at = mellifer_sys::canonicalize(&top.join(d)).ok()?;
        let at = at.strip_prefix(&real).ok()?.to_string_lossy().into_owned();
        let at = at.replace('\\', "/").to_lowercase();
        (!at.is_empty() && at != **d).then_some(at)
    };
    DIRS.iter().chain(FILES).filter_map(to).collect()
}

/// Those of `changes` that would start something: such files, and scripts
/// that the settings in the commits `all` name. `top`: the folder they go to.
pub(crate) fn of(
    g: &Git,
    top: &Path,
    all: &[String],
    changes: &[Change],
) -> Result<Option<Starts>> {
    let (mut said, mut links) = (String::new(), linked(top));
    let mut seen = HashSet::new();
    for commit in all {
        for w in words(&g.bytes(&["ls-tree", "-r", "-l", "-z", commit], b"")?) {
            // `<mode> <kind> <id> <size>`, then the name.
            let Some(tab) = w.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let (info, name) = (String::from_utf8_lossy(&w[..tab]), &w[tab + 1..]);
            let info: Vec<&str> = info.split_whitespace().collect();
            let [mode, "blob", id, size] = info[..] else {
                continue;
            };
            let small = size.parse().is_ok_and(|n: usize| n <= MAX);
            if !small || !is_one(name) || !seen.insert(id.to_string()) {
                continue;
            }
            let link = mode == "120000";
            if !link
                && ![&b".json"[..], b".jsonc", b".toml"]
                    .iter()
                    .any(|e| name.ends_with(e))
            {
                continue;
            }
            let text = g.bytes(&["cat-file", "blob", id], b"")?;
            let text = String::from_utf8_lossy(&text).to_lowercase();
            if link {
                let end = text.rsplit(['/', '\\']).find(|p| !p.is_empty());
                links.extend(end.map(String::from));
            } else {
                said.push_str(&text);
            }
        }
    }
    let hit = |c: &&Change| {
        let name = String::from_utf8_lossy(&c.name).to_lowercase();
        let file = name.rsplit('/').next().unwrap_or_default();
        is_one(&c.name)
            || said.contains(file)
            || links
                .iter()
                .any(|l| format!("/{name}/").contains(&format!("/{l}/")))
    };
    let mut hits: Vec<&Change> = changes.iter().filter(hit).collect();
    if hits.is_empty() {
        return Ok(None);
    }
    hits.sort_by(|a, b| (&a.name, &a.entry).cmp(&(&b.name, &b.entry)));
    let line = |c: &&Change| {
        let (kind, entry) = (char::from(c.kind), c.entry.trim());
        format!("{kind} {entry} {}\n", c.name.escape_ascii())
    };
    let print = hits.iter().map(line).collect();
    let show = |c: &&Change| String::from_utf8_lossy(&c.name).into_owned();
    let mut files: Vec<String> = hits.iter().map(show).collect();
    files.dedup();
    Ok(Some(Starts { files, print }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_knows_them_however_they_are_spelled() {
        for n in [
            ".claude/settings.json",
            "app/.Claude/hooks/x.sh",
            "app/.claude/skills/a/SKILL.md",
            ".claude./settings.json",
            ".claude /settings.json",
            "CLAUDE~1/settings.json",
            "MCP~1.JSO",
            ".MCP.json",
            ".mcp.j\u{17f}on",
            ".github/hooks/a.json",
            ".codex/config.toml",
            "opencode.json",
            ".claude",
            "app\\.claude\\settings.json",
        ] {
            assert!(is_one(n.as_bytes()), "{n}");
        }
        for n in [
            "claude/a",
            "src/hooks/a.rs",
            ".github/workflows/a.yml",
            "CLAUDE.md",
            "notes~",
            "a~b",
        ] {
            assert!(!is_one(n.as_bytes()), "{n}");
        }
    }
}
