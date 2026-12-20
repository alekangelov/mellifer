//! Crew-chat commands: `/goal`, `/status`, `/pause`, `/resume`, `/budget`.
//! Anything else is a note.

use crate::Id;

/// Which goal a command acts on: one by number, or the crew's open goals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalTarget {
    All,
    One(Id),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChatCommand {
    Goal {
        text: String,
        done_when: Option<String>,
        budget_usd: Option<f64>,
    },
    Status,
    Pause(GoalTarget),
    Resume(GoalTarget),
    Budget {
        target: GoalTarget,
        usd: f64,
    },
    Note(String),
    /// A slash command we couldn't read, with a hint.
    Invalid(String),
}

fn target(arg: Option<&str>) -> Result<GoalTarget, String> {
    match arg {
        None => Ok(GoalTarget::All),
        Some(a) => a
            .trim_start_matches('#')
            .parse()
            .map(GoalTarget::One)
            .map_err(|_| format!("expected a goal number like #3, got {a:?}")),
    }
}

fn money(s: &str) -> Option<f64> {
    s.trim()
        .trim_start_matches('$')
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Split `"... done when: X budget: N"` into its parts. Labels are case-insensitive
/// and may come in either order.
fn goal_parts(rest: &str) -> Result<(String, Option<String>, Option<f64>), String> {
    let lower = rest.to_ascii_lowercase();
    let dw = lower.find("done when:");
    let bu = lower.find("budget:");
    let text_end = [dw, bu].into_iter().flatten().min().unwrap_or(rest.len());
    let text = rest[..text_end]
        .trim()
        .trim_end_matches(['.', ',', ';'])
        .trim();
    let section = |start: Option<usize>, label: usize| {
        start.map(|s| {
            let end = [dw, bu]
                .into_iter()
                .flatten()
                .filter(|&o| o > s)
                .min()
                .unwrap_or(rest.len());
            rest[s + label..end]
                .trim()
                .trim_end_matches(['.', ',', ';'])
                .trim()
                .to_string()
        })
    };
    let done_when = section(dw, "done when:".len()).filter(|s| !s.is_empty());
    let budget = match section(bu, "budget:".len()) {
        Some(b) => Some(money(&b).ok_or_else(|| format!("budget must be a number, got {b:?}"))?),
        None => None,
    };
    if text.is_empty() {
        return Err("usage: /goal <what to do> [done when: …] [budget: 10]".into());
    }
    Ok((text.to_string(), done_when, budget))
}

/// Parse one chat line.
pub fn parse_chat(line: &str) -> ChatCommand {
    let line = line.trim();
    let Some(cmd) = line.strip_prefix('/') else {
        return ChatCommand::Note(line.to_string());
    };
    let (name, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
    let rest = rest.trim();
    let mut words = rest.split_whitespace();
    let r = match name {
        "goal" => goal_parts(rest).map(|(text, done_when, budget_usd)| ChatCommand::Goal {
            text,
            done_when,
            budget_usd,
        }),
        "status" => Ok(ChatCommand::Status),
        "pause" => target(words.next()).map(ChatCommand::Pause),
        "resume" => target(words.next()).map(ChatCommand::Resume),
        "budget" => {
            let usage = || "usage: /budget [#goal] <usd>".to_string();
            let a: Vec<&str> = words.collect();
            let (t, amount) = match a.as_slice() {
                [amt] => (None, *amt),
                [t, amt] => (Some(*t), *amt),
                _ => return ChatCommand::Invalid(usage()),
            };
            target(t).and_then(|target| {
                money(amount)
                    .map(|usd| ChatCommand::Budget { target, usd })
                    .ok_or_else(usage)
            })
        }
        other => Err(format!(
            "unknown command /{other}; try /goal, /status, /pause, /resume or /budget"
        )),
    };
    r.unwrap_or_else(ChatCommand::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_with_parts() {
        assert_eq!(
            parse_chat("/goal Add dark mode. done when: toggle works and tests pass budget: $12.5"),
            ChatCommand::Goal {
                text: "Add dark mode".into(),
                done_when: Some("toggle works and tests pass".into()),
                budget_usd: Some(12.5),
            }
        );
        assert_eq!(
            parse_chat("/goal fix login Budget: 3 Done When: it works"),
            ChatCommand::Goal {
                text: "fix login".into(),
                done_when: Some("it works".into()),
                budget_usd: Some(3.0),
            }
        );
        assert!(matches!(parse_chat("/goal"), ChatCommand::Invalid(_)));
        assert!(matches!(
            parse_chat("/goal x budget: lots"),
            ChatCommand::Invalid(_)
        ));
    }

    #[test]
    fn others() {
        assert_eq!(parse_chat("/status"), ChatCommand::Status);
        assert_eq!(parse_chat("/pause"), ChatCommand::Pause(GoalTarget::All));
        assert_eq!(
            parse_chat("/pause #4"),
            ChatCommand::Pause(GoalTarget::One(4))
        );
        assert_eq!(
            parse_chat("/resume 4"),
            ChatCommand::Resume(GoalTarget::One(4))
        );
        assert_eq!(
            parse_chat("/budget 20"),
            ChatCommand::Budget {
                target: GoalTarget::All,
                usd: 20.0
            }
        );
        assert_eq!(
            parse_chat("/budget #2 $5"),
            ChatCommand::Budget {
                target: GoalTarget::One(2),
                usd: 5.0
            }
        );
        assert!(matches!(parse_chat("/budget"), ChatCommand::Invalid(_)));
        assert!(matches!(parse_chat("/pause abc"), ChatCommand::Invalid(_)));
        assert!(matches!(parse_chat("/dance"), ChatCommand::Invalid(_)));
        assert_eq!(
            parse_chat("  looks good "),
            ChatCommand::Note("looks good".into())
        );
    }
}
