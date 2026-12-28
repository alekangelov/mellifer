//! What the user sets up once and uses again: saved prompts, a project's own
//! settings and commands, and prompts that are sent by the clock.

use serde::{Deserialize, Serialize};

use crate::Id;
use crate::session::{ChatOptions, SessionKind};

// ---- prompts ----

/// A message to use again. `{{words}}` in it are blanks to fill in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    #[serde(default)]
    pub id: Id,
    /// `None`: offered in every project.
    #[serde(default)]
    pub project_id: Option<Id>,
    /// Typed after `/`: no spaces.
    pub name: String,
    pub text: String,
}

/// A name that can be typed after `/`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().trim_start_matches('/').chars() {
        if ch.is_alphanumeric() || ch == '_' {
            out.extend(ch.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.chars().take(40).collect();
    out.trim_end_matches('-').to_string()
}

/// The byte range of each `{{name}}` in `text`, and its name.
fn holes(text: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(a) = text[from..].find("{{").map(|i| i + from) {
        let Some(b) = text[a..].find("}}").map(|i| i + a) else {
            break;
        };
        let name = text[a + 2..b].trim();
        // Code has double braces too: a blank is a few plain words.
        let plain = |c: char| c.is_alphanumeric() || " _-?'".contains(c);
        if !name.is_empty() && name.chars().count() <= 40 && name.chars().all(plain) {
            out.push((a..b + 2, name));
            from = b + 2;
        } else {
            from = a + 2;
        }
    }
    out
}

/// The blanks to fill in, each once, in order.
pub fn blanks(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, n) in holes(text) {
        if !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    out
}

/// `text` with its blanks replaced. What is filled in is never read again.
pub fn fill(text: &str, with: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (r, name) in holes(text) {
        out.push_str(&text[at..r.start]);
        match with.iter().find(|(n, _)| n == name) {
            Some((_, v)) => out.push_str(v),
            None => out.push_str(&text[r.clone()]),
        }
        at = r.end;
    }
    out.push_str(&text[at..]);
    out
}

// ---- projects ----

/// The longest standing instructions: they go on a command line.
pub const MAX_INSTRUCTIONS: usize = 4000;

const MAX_SETUP: usize = 2000;
const MAX_COPY_FILES: usize = 100;

/// A path like `apps/web/.env`, which leads nowhere else on any system.
fn is_inside(path: &str) -> bool {
    let word = |w: &str| !matches!(w, "" | "." | "..");
    !path
        .chars()
        .any(|c| c.is_control() || c == '\\' || c == ':')
        && path.split('/').all(word)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSettings {
    /// Told to the agent of every new chat.
    #[serde(default)]
    pub instructions: String,
    /// Who new chats are with.
    #[serde(default)]
    pub agent: Option<SessionKind>,
    /// For `agent`.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub commands: Vec<ProjectCommand>,
    /// Files that git ignores and that a chat's own copy gets, like `.env`.
    /// `None`: the user wasn't asked yet.
    #[serde(default)]
    pub copy_files: Option<Vec<String>>,
    /// Runs in each new copy before its chat begins, like `npm ci`.
    #[serde(default)]
    pub setup: String,
}

/// Runs in a terminal in the project's folder, wherever that is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCommand {
    pub name: String,
    pub command: String,
    /// The file it was found in, for one from the project's files.
    #[serde(default)]
    pub from: Option<String>,
    /// What `command` ran when the user agreed to it. If the file says
    /// something else by now, they are asked again.
    #[serde(default)]
    pub runs: Option<String>,
    /// A hash of all it may use from that file, not only what `runs` shows.
    #[serde(default)]
    pub seal: Option<String>,
}

impl ProjectSettings {
    pub fn check(&self) -> Result<(), String> {
        if self.instructions.chars().count() > MAX_INSTRUCTIONS {
            return Err(format!(
                "Keep the instructions under {MAX_INSTRUCTIONS} characters. \
                 Longer ones belong in CLAUDE.md or AGENTS.md."
            ));
        }
        if self.agent.is_some_and(|a| !a.is_chat()) {
            return Err("A terminal is not an agent.".into());
        }
        ChatOptions {
            model: self.model.clone(),
            ..Default::default()
        }
        .check()?;
        if self.setup.chars().any(char::is_control) || self.setup.len() > MAX_SETUP {
            return Err("The setup command is one line.".into());
        }
        let files = self.copy_files.as_deref().unwrap_or_default();
        if files.len() > MAX_COPY_FILES || !files.iter().all(|f| is_inside(f)) {
            return Err("Files for copies are named from the project's folder.".into());
        }
        for (i, c) in self.commands.iter().enumerate() {
            if c.name.trim().is_empty() || c.command.trim().is_empty() {
                return Err("A command needs a name and a line to run.".into());
            }
            if c.command.chars().any(char::is_control) {
                return Err(format!("{}: a command is one line.", c.name));
            }
            if self.commands[..i].iter().any(|o| o.name == c.name) {
                return Err(format!("There are two commands named {}.", c.name));
            }
        }
        Ok(())
    }
}

// ---- schedules ----

/// When a schedule sends its prompt. Clock times are this computer's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "on", rename_all = "lowercase")]
pub enum When {
    /// At this unix time.
    Once { at: i64 },
    /// Again and again, this long after the last time.
    Every { minutes: u32 },
    /// On these days (0 is Monday), `minute` minutes after midnight.
    Days { days: Vec<u8>, minute: u16 },
}

/// More often than this is not a schedule but a loop that costs money.
pub const MIN_EVERY: u32 = 15;

impl When {
    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::Once { .. } => Ok(()),
            Self::Every { minutes } if (MIN_EVERY..=60 * 24 * 31).contains(minutes) => Ok(()),
            Self::Every { .. } => Err(format!("Choose {MIN_EVERY} minutes or more.")),
            Self::Days { days, minute } => {
                if days.is_empty() || days.iter().any(|d| *d > 6) {
                    Err("Choose at least one day.".into())
                } else if *minute >= 24 * 60 {
                    Err("That is not a time of day.".into())
                } else {
                    Ok(())
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    #[serde(default)]
    pub id: Id,
    pub project_id: Id,
    pub name: String,
    pub prompt: String,
    pub kind: SessionKind,
    #[serde(default)]
    pub options: ChatOptions,
    pub when: When,
    /// Off after this much, in dollars. Codex reports no cost.
    #[serde(default)]
    pub cap_usd: Option<f64>,
    #[serde(default)]
    pub paused: bool,
    // The rest is kept by the service.
    #[serde(default)]
    pub next_at: Option<i64>,
    #[serde(default)]
    pub last_at: Option<i64>,
    /// The chat of the last time.
    #[serde(default)]
    pub last_session: Option<Id>,
    /// It is still answering.
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub spent_usd: f64,
    /// In a row.
    #[serde(default)]
    pub failures: u32,
    /// Why it is off, or what happened last.
    #[serde(default)]
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blanks_are_found_and_filled_once() {
        let t = "Review {{file}} for {{what to look for}}, then {{ file }}.";
        assert_eq!(blanks(t), ["file", "what to look for"]);
        let with = [
            ("file".to_string(), "{{what to look for}}".to_string()),
            ("what to look for".to_string(), "bugs".to_string()),
        ];
        assert_eq!(
            fill(t, &with),
            "Review {{what to look for}} for bugs, then {{what to look for}}."
        );
        // Code with braces is not a blank.
        assert!(blanks("style={{color: 'red'}} {{}} {{x").is_empty());
        assert_eq!(blanks("{{a.b}} {{name}}"), ["name"]);
        assert_eq!(fill("{{é}}!", &[("é".into(), "ü".into())]), "ü!");
    }

    #[test]
    fn prompt_names_can_be_typed() {
        assert_eq!(slug("/Review my PR!"), "review-my-pr");
        assert_eq!(slug("  "), "");
        assert_eq!(slug("Prüfen"), "prüfen");
    }

    #[test]
    fn project_settings_are_checked() {
        let cmd = |n: &str, c: &str| ProjectCommand {
            name: n.into(),
            command: c.into(),
            ..Default::default()
        };
        let with = |commands| ProjectSettings {
            commands,
            ..Default::default()
        };
        assert!(with(vec![cmd("dev", "npm run dev")]).check().is_ok());
        assert!(with(vec![cmd("dev", "a\nb")]).check().is_err());
        assert!(with(vec![cmd("a", "x"), cmd("a", "y")]).check().is_err());
        let bad = ProjectSettings {
            model: Some("--x".into()),
            ..Default::default()
        };
        assert!(bad.check().is_err());
    }

    #[test]
    fn schedules_are_not_loops() {
        assert!(When::Every { minutes: 1 }.check().is_err());
        assert!(When::Every { minutes: 60 }.check().is_ok());
        let days = |days, minute| When::Days { days, minute };
        assert!(days(vec![], 5).check().is_err());
        assert!(days(vec![7], 5).check().is_err());
        assert!(days(vec![0, 6], 1439).check().is_ok());
    }
}
