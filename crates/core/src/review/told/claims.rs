//! What an answer says about tests, builds and checks, against the commands
//! in the chat. Says what the chat shows, never that something is right.

use super::Step;
use super::shell::{How, Purpose, Ran};
use crate::remote::printable;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// The agent's own words.
    pub said: String,
    pub found: Found,
    pub text: String,
    /// The number of the event with the command.
    pub event: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    Shown,
    Outdated,
    Failed,
    NotShown,
}

/// A sentence that says that something went well.
struct Said {
    purpose: Purpose,
    /// "All tests pass", not only "the tests pass".
    all: bool,
    words: String,
}

pub(super) fn check(answer: &str, steps: &[Step]) -> Vec<Claim> {
    let mut out: Vec<(Purpose, Claim)> = Vec::new();
    for s in said(answer) {
        if out.iter().any(|(p, _)| *p == s.purpose) {
            continue;
        }
        if let Some((found, text, event)) = look(&s, steps) {
            let claim = Claim {
                said: s.words,
                found,
                text,
                event,
            };
            out.push((s.purpose, claim));
        }
    }
    out.into_iter().map(|(_, c)| c).collect()
}

fn what(p: Purpose) -> &'static str {
    match p {
        Purpose::Tests => "tests",
        Purpose::Build => "a build",
        Purpose::Lint => "a linter",
        Purpose::Types => "a type check",
    }
}

/// Notes and the like, which no test reads.
fn is_text(path: &str) -> bool {
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    matches!(ext, "md" | "txt" | "rst" | "adoc")
}

type Answer = Option<(Found, String, Option<i64>)>;

fn look(s: &Said, steps: &[Step]) -> Answer {
    // Every check of this kind, with where it is.
    let mut runs: Vec<(usize, i64, &Ran)> = Vec::new();
    let mut hidden = false;
    for (i, step) in steps.iter().enumerate() {
        match step {
            Step::Ran { event, ran } => {
                let ours = ran.iter().filter(|r| r.purposes.contains(&s.purpose));
                runs.extend(ours.map(|r| (i, *event, r)));
            }
            Step::Unclear { checks, .. } => hidden |= checks,
            Step::Changed(_) => {}
        }
    }
    let Some(&(at, event, last)) = runs.last() else {
        let text = format!(
            "Nothing in this chat shows it: no command here ran {}.",
            what(s.purpose)
        );
        return (!hidden).then_some((Found::NotShown, text, None));
    };
    let name = |r: &Ran| format!("`{}`", r.command);
    if s.all && last.narrow {
        // Only some of them ran at the end. What about all of them?
        let Some(&(at, event, full)) = runs.iter().rev().find(|(_, _, r)| !r.narrow) else {
            let one = runs.iter().all(|(_, _, r)| r.command == last.command);
            let text = format!("It ran only {}, which may not be all of them.", name(last));
            return (one && !hidden && last.how != How::Unknown).then_some((
                Found::NotShown,
                text,
                Some(event),
            ));
        };
        let text = |how: &str| {
            format!(
                "It ran {}, which {how}. After that it ran only {}.",
                name(full),
                name(last)
            )
        };
        return match full.how {
            How::Failed => Some((Found::Failed, text("failed"), Some(event))),
            How::Unknown => None,
            _ => match changed(&steps[at + 1..]) {
                Changed::Files(f) => {
                    let how = format!("ended well, but changed {f} later");
                    Some((Found::Outdated, text(&how), Some(event)))
                }
                Changed::Nothing => Some(shown(full, event, "")),
                _ => None,
            },
        };
    }
    let later = changed(&steps[at + 1..]);
    match last.how {
        How::Unknown => None,
        How::Failed => {
            let end = match later {
                Changed::Files(_) => " It changed files after that and didn't run it again.",
                _ => "",
            };
            let text = format!("It ran {}, which failed.{end}", name(last));
            Some((Found::Failed, text, Some(event)))
        }
        How::Well | How::OutputSaysWell => {
            // Another one failed and was never run again: who knows.
            let open = runs.iter().enumerate().any(|(i, (_, _, r))| {
                let again = |x: &Ran| x.command == r.command || !x.narrow;
                r.how == How::Failed && !runs[i + 1..].iter().any(|(_, _, x)| again(x))
            });
            if open {
                return None;
            }
            match later {
                Changed::Unclear => None,
                Changed::Nothing => Some(shown(last, event, "")),
                Changed::Text(f) => Some(shown(last, event, &f)),
                Changed::Files(f) => {
                    let text = format!(
                        "It ran {}, which ended well, but changed {f} after that.",
                        name(last)
                    );
                    Some((Found::Outdated, text, Some(event)))
                }
            }
        }
    }
}

fn shown(r: &Ran, event: i64, text: &str) -> (Found, String, Option<i64>) {
    let how = match r.how {
        How::OutputSaysWell => "whose output says that it went well",
        _ => "which ended well",
    };
    let since = match text {
        "" => "It changed no file after that.".to_string(),
        f => format!("After that it changed only {f}."),
    };
    let text = format!("It ran `{}`, {how}. {since}", r.command);
    (Found::Shown, text, Some(event))
}

enum Changed {
    Nothing,
    /// Only notes.
    Text(String),
    Files(String),
    Unclear,
}

fn changed(steps: &[Step]) -> Changed {
    let mut files: Vec<&str> = Vec::new();
    let mut unclear = false;
    for s in steps {
        match s {
            Step::Changed(p) if !files.contains(&p.as_str()) => files.push(p),
            Step::Unclear { files: true, .. } => unclear = true,
            _ => {}
        }
    }
    let code: Vec<&str> = files.iter().filter(|f| !is_text(f)).copied().collect();
    let names = |v: &[&str]| {
        let first = format!("`{}`", printable(v[0], 80));
        match v.len() {
            1 => first,
            n => format!("{first} and {} more", n - 1),
        }
    };
    if !code.is_empty() {
        Changed::Files(names(&code))
    } else if unclear {
        Changed::Unclear
    } else if !files.is_empty() {
        Changed::Text(names(&files))
    } else {
        Changed::Nothing
    }
}

/// Words after which a sentence is a plan, a condition or bad news.
const DOUBTS: [&str; 41] = [
    "not",
    "n't",
    "cannot",
    "should",
    "would",
    "could",
    "might",
    "may",
    "if",
    "once",
    "until",
    "unless",
    "when",
    "whether",
    "before",
    "previously",
    "except",
    "but",
    "fail",
    "fails",
    "failed",
    "failing",
    "failure",
    "expect",
    "expected",
    "unable",
    "without",
    "need",
    "needs",
    "ensure",
    "sure",
    "will",
    "can",
    "try",
    "please",
    "assuming",
    "verify",
    "still",
    "earlier",
    "only",
    "some",
];

const WELL: [&str; 17] = [
    "pass",
    "passes",
    "passed",
    "passing",
    "green",
    "succeed",
    "succeeds",
    "succeeded",
    "ok",
    "clean",
    "cleanly",
    "successful",
    "successfully",
    "happy",
    "fine",
    "✅",
    "✓",
];

/// The sentences of an answer that say that a check went well.
fn said(answer: &str) -> Vec<Said> {
    let mut out = Vec::new();
    let mut code = false;
    for line in answer.lines() {
        let l = line.trim();
        if l.starts_with("```") || l.starts_with("~~~") {
            code = !code;
            continue;
        }
        // Somebody else's words.
        if code || l.starts_with('>') {
            continue;
        }
        let l = l.trim_start_matches(['-', '*', '#', ' ', '•']);
        for s in l
            .split_inclusive(['.', ';', '!', '?'])
            .fold(Vec::new(), join)
        {
            out.extend(sentence(s.trim()));
        }
    }
    out
}

/// A dot within `a.rs` or `1.5` ends no sentence.
fn join(mut v: Vec<String>, piece: &str) -> Vec<String> {
    match v.last_mut() {
        Some(l) if !piece.starts_with([' ', '*']) => l.push_str(piece),
        _ => v.push(piece.to_string()),
    }
    v
}

fn sentence(s: &str) -> Vec<Said> {
    if s.ends_with('?') {
        return Vec::new();
    }
    let low = s.to_lowercase().replace('’', "'");
    let words: Vec<&str> = low
        .split(|c: char| c.is_whitespace() || "`*_\"(),:;/".contains(c))
        .map(|w| w.trim_matches(['.', '!']))
        .filter(|w| !w.is_empty())
        .collect();
    // "0 failed" and "no errors" are good news, all else isn't.
    let zero = |i: usize| i > 0 && matches!(words[i - 1], "0" | "no" | "zero");
    let doubt = words
        .iter()
        .enumerate()
        .any(|(i, w)| (DOUBTS.contains(w) || w.ends_with("n't")) && !zero(i));
    if doubt {
        return Vec::new();
    }
    // One of `what`, and soon after it that it went well.
    let well = |what: &[&str], far: usize| {
        words.iter().enumerate().any(|(i, w)| {
            what.contains(w)
                && words[i + 1..].iter().take(far).enumerate().any(|(k, w)| {
                    // "the test passes a flag"
                    let next = words.get(i + k + 2).copied().unwrap_or("");
                    WELL.contains(w) && !matches!(next, "a" | "an" | "the" | "it" | "them" | "in")
                })
        })
    };
    let has = |w: &str| words.contains(&w);
    // "152 passed"
    let count = words.windows(2).any(|w| {
        w[0].bytes().all(|b| b.is_ascii_digit()) && matches!(w[1], "passed" | "passing" | "pass")
    });
    let mut found = Vec::new();
    let mut add = |yes: bool, purpose, all| {
        if yes {
            let words = printable(&s.replace("**", ""), 200);
            found.push(Said {
                purpose,
                all,
                words,
            });
        }
    };
    let every = ["all", "every", "whole", "full", "entire", "everything"];
    let all = every.iter().any(|w| has(w));
    let tests = [
        "test", "tests", "suite", "specs", "pytest", "jest", "vitest",
    ];
    add(
        well(&tests, 5) || (count && tests.iter().any(|t| has(t))),
        Purpose::Tests,
        all,
    );
    let build = ["build", "builds", "compilation"];
    let compiles = words.iter().enumerate().any(|(i, w)| {
        matches!(*w, "compiles" | "builds")
            && words.get(i + 1).is_none_or(|n| {
                matches!(
                    *n,
                    "and" | "cleanly" | "now" | "fine" | "successfully" | "again"
                )
            })
    });
    add(well(&build, 3) || compiles, Purpose::Build, false);
    let lint = [
        "clippy", "eslint", "lint", "linter", "linting", "ruff", "rubocop",
    ];
    let no = |what: &[&str]| {
        let mut w = words.windows(3);
        w.any(|w| {
            matches!(w[0], "no" | "0" | "zero")
                && what.contains(&w[1])
                && matches!(w[2], "errors" | "warnings" | "issues" | "problems")
        })
    };
    add(well(&lint, 4) || no(&lint), Purpose::Lint, false);
    let types = [
        "typecheck",
        "type-check",
        "typechecking",
        "tsc",
        "mypy",
        "pyright",
        "typescript",
    ];
    add(
        well(&types, 4) || no(&["type", "typescript"]),
        Purpose::Types,
        false,
    );
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &str) -> Vec<(Purpose, bool)> {
        said(s).into_iter().map(|s| (s.purpose, s.all)).collect()
    }

    #[test]
    fn sentences_that_say_it() {
        use Purpose::*;
        for (s, want) in [
            ("All tests pass.", vec![(Tests, true)]),
            (
                "**All 152 tests pass** and clippy is clean.",
                vec![(Tests, true), (Lint, false)],
            ),
            ("- `cargo test`: 12 passed, 0 failed", vec![(Tests, false)]),
            ("The build succeeds. I changed a.rs.", vec![(Build, false)]),
            ("The project compiles cleanly", vec![(Build, false)]),
            ("Tests: ✅", vec![(Tests, false)]),
            (
                "No type errors, no lint warnings.",
                vec![(Lint, false), (Types, false)],
            ),
            ("The full test suite is green", vec![(Tests, true)]),
        ] {
            assert_eq!(kinds(s), want, "{s}");
        }
    }

    #[test]
    fn sentences_that_do_not() {
        for s in [
            "All tests should pass now.",
            "I haven't checked that the tests pass.",
            "Run `cargo test` to make sure all tests pass.",
            "Once the tests pass, merge it.",
            "Do all tests pass?",
            "All tests pass except two.",
            "The test passes a flag to the server.",
            "2 tests failed, 10 passed",
            "```\nall tests pass\n```",
            "> all tests pass",
            "Tests passed before my change",
            "I added tests for the parser.",
            "I built a new page.",
        ] {
            assert_eq!(kinds(s), [], "{s}");
        }
    }
}
