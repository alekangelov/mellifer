//! What an agent asks before it acts, and who answers: the chat's mode, or
//! the user.

use serde::{Deserialize, Serialize};

use crate::session::ChatMode;
use crate::{Id, SessionKind};

/// In a chat's feed: an agent's question, and how it was answered.
pub const ASKED: &str = "mellifer_question";
pub const ANSWERED: &str = "mellifer_answer";
/// In a chat's feed: something Mellifer has to say about the agent.
pub const NOTE: &str = "mellifer_note";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AskKind {
    /// Run a command.
    Command,
    /// Write, move or delete files.
    Edit,
    Read,
    #[default]
    #[serde(other)]
    Other,
}

/// What a choice does, by the agent's own word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Means {
    Once,
    /// Yes, and don't ask again.
    Always,
    No,
    /// No, and don't ask again.
    Never,
    /// The agent didn't say. Never chosen for the user.
    #[default]
    #[serde(other)]
    Unclear,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// The agent's own id for it.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub means: Means,
}

/// What a file would look like.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileEdit {
    pub path: String,
    /// `None` for a new file.
    #[serde(default)]
    pub old: Option<String>,
    #[serde(default)]
    pub new: String,
    /// The texts are longer than what is here.
    #[serde(default)]
    pub cut: bool,
}

/// A question that waits for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Unique in its chat.
    pub id: String,
    #[serde(default)]
    pub session: Id,
    /// The chat's name.
    #[serde(default)]
    pub chat: String,
    pub agent: SessionKind,
    /// The agent's words for it.
    #[serde(default)]
    pub title: String,
    /// What else it says about it, several lines.
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub kind: AskKind,
    /// The exact command, for [`AskKind::Command`].
    #[serde(default)]
    pub command: Option<String>,
    /// Every path it named.
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub edits: Vec<FileEdit>,
    /// A path leads out of the project's folder, or to a hidden file in it.
    #[serde(default)]
    pub outside: bool,
    /// In the agent's order.
    pub choices: Vec<Choice>,
    /// Unix seconds.
    #[serde(default)]
    pub at: i64,
}

impl Question {
    /// What it asks, in one line.
    pub fn words(&self) -> String {
        let path = self.paths.first().map_or("a file", String::as_str);
        match (self.kind, &self.command) {
            (AskKind::Command, Some(c)) => format!("Asks to run {c}"),
            (AskKind::Edit, _) => format!("Asks to change {path}"),
            (AskKind::Read, _) => format!("Asks to read {path}"),
            _ if self.title.is_empty() => "Asks before it goes on".into(),
            _ => format!("Asks: {}", self.title),
        }
    }
}

/// What the chat's mode says to a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rule {
    /// Yes, this once: the id of the choice.
    Yes(String),
    /// No: the id of the choice, or `None` when the agent offers no way to
    /// say it.
    No(Option<String>),
    Ask,
}

/// `inside`: every path it named was looked at on the disk and is in the
/// project's folder, and there was at least one.
///
/// The user chose "can edit": files of the project, one at a time. Commands
/// and everything else are theirs to answer. In "plan only" nothing that
/// changes something is let through or even asked.
pub fn rule(mode: ChatMode, kind: AskKind, inside: bool, choices: &[Choice]) -> Rule {
    let with = |m: Means| choices.iter().find(|c| c.means == m).map(|c| c.id.clone());
    match (mode, kind) {
        (ChatMode::Edit, AskKind::Edit) | (_, AskKind::Read) if inside => {
            with(Means::Once).map_or(Rule::Ask, Rule::Yes)
        }
        (ChatMode::Edit, _) | (ChatMode::Plan, AskKind::Read) => Rule::Ask,
        (ChatMode::Plan, _) => Rule::No(with(Means::No)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Choice> {
        [("a", Means::Always), ("o", Means::Once), ("n", Means::No)]
            .map(|(id, means)| Choice {
                id: id.into(),
                name: id.into(),
                means,
            })
            .into()
    }

    #[test]
    fn the_mode_answers_only_what_it_was_chosen_for() {
        use AskKind::{Command, Other, Read};
        use ChatMode::{Edit, Plan};
        let r = |m, k, inside| rule(m, k, inside, &all());
        assert_eq!(r(Edit, AskKind::Edit, true), Rule::Yes("o".into()));
        assert_eq!(r(Edit, AskKind::Edit, false), Rule::Ask);
        assert_eq!(r(Edit, Command, true), Rule::Ask);
        assert_eq!(r(Edit, Other, true), Rule::Ask);
        assert_eq!(r(Plan, Read, true), Rule::Yes("o".into()));
        assert_eq!(r(Plan, Read, false), Rule::Ask);
        for k in [AskKind::Edit, Command, Other] {
            assert_eq!(r(Plan, k, true), Rule::No(Some("n".into())));
        }
        // Never "always", and never a choice that doesn't say what it is.
        let odd = [Choice {
            id: "x".into(),
            name: "Allow".into(),
            means: Means::Unclear,
        }];
        assert_eq!(rule(Edit, AskKind::Edit, true, &odd), Rule::Ask);
        assert_eq!(rule(Edit, AskKind::Edit, true, &all()[..1]), Rule::Ask);
        assert_eq!(rule(Plan, Command, true, &odd), Rule::No(None));
    }

    #[test]
    fn a_newer_question_can_be_read() {
        let q: Question = serde_json::from_str(
            r#"{"id":"1","session":2,"agent":"new-one","kind":"holo","choices":[{"id":"a","name":"A","means":"maybe"}],"more":1}"#,
        )
        .unwrap();
        assert_eq!(
            (q.kind, q.choices[0].means),
            (AskKind::Other, Means::Unclear)
        );
    }
}
