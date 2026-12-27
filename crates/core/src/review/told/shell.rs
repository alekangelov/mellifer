//! What a command that an agent ran was for, and how that ended.

use crate::remote::printable;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Tests,
    Build,
    Lint,
    Types,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum How {
    Well,
    /// The exit code is that of another program behind it (`| tail`), but the
    /// output says so.
    OutputSaysWell,
    Failed,
    Unknown,
}

/// One check that a command ran.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Ran {
    pub purposes: &'static [Purpose],
    /// To show: one line, without the variables set for it.
    pub command: String,
    /// Not all tests, but those of a package or with a name.
    pub narrow: bool,
    pub how: How,
}

/// A command line, read.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Read {
    pub ran: Vec<Ran>,
    /// It may change files before its checks, or without any.
    pub before: bool,
    /// It may change files after its first check.
    pub after: bool,
    /// It may run checks nobody recognises here.
    pub opaque: bool,
}

/// `bash -lc '…'`: codex runs everything that way.
pub(super) fn unwrap(command: &str) -> &str {
    let Some((shell, rest)) = command.split_once(" -lc ").or(command.split_once(" -c ")) else {
        return command;
    };
    let shell = shell.rsplit('/').next().unwrap_or(shell);
    if !matches!(shell, "bash" | "sh" | "zsh") {
        return command;
    }
    let rest = rest.trim();
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
    let inner = quote.and_then(|q| rest.strip_prefix(q)?.strip_suffix(q));
    inner.unwrap_or(rest)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Next {
    End,
    /// `&&`
    And,
    /// `||`
    Or,
    /// `;` or a new line
    Then,
    /// `|`
    Pipe,
    /// `&`
    Behind,
}

/// The commands of a line, with what follows each.
fn split(line: &str) -> Vec<(String, Next)> {
    let mut out = Vec::new();
    let mut now = String::new();
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            now.push(c);
            if c == '\\' && q == '"' {
                now.extend(chars.next());
            } else if c == q {
                quote = None;
            }
            continue;
        }
        let next = match c {
            '"' | '\'' | '`' => {
                quote = Some(c);
                now.push(c);
                continue;
            }
            '\\' => {
                // A line that goes on.
                if chars.next_if_eq(&'\n').is_none() {
                    now.push(c);
                    now.extend(chars.next());
                }
                continue;
            }
            ';' | '\n' => Next::Then,
            '|' if chars.next_if_eq(&'|').is_some() => Next::Or,
            '|' => {
                chars.next_if_eq(&'&');
                Next::Pipe
            }
            '&' if chars.next_if_eq(&'&').is_some() => Next::And,
            // `2>&1`, `&>file`
            '&' if now.ends_with('>') || chars.peek() == Some(&'>') => {
                now.push(c);
                continue;
            }
            '&' => Next::Behind,
            c => {
                now.push(c);
                continue;
            }
        };
        out.push((std::mem::take(&mut now), next));
    }
    out.push((now, Next::End));
    out.retain(|(c, _)| !c.trim().is_empty());
    if let Some(l) = out.last_mut()
        && l.1 == Next::Then
    {
        l.1 = Next::End;
    }
    out
}

/// Words, without their quotes.
fn words(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut now = String::new();
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => now.push(c),
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c.is_whitespace() => {
                if !now.is_empty() {
                    out.push(std::mem::take(&mut now));
                }
            }
            None => now.push(c),
        }
    }
    if !now.is_empty() {
        out.push(now);
    }
    out
}

/// Without variables and programs that only start another one.
fn bare(words: &[String]) -> &[String] {
    let mut w = words;
    loop {
        let two = (w.first().map(String::as_str), w.get(1).map(String::as_str));
        let skip = match two {
            (
                Some("env" | "time" | "nice" | "sudo" | "npx" | "bunx" | "command" | "exec" | "("),
                _,
            ) => 1,
            (Some("pnpm" | "yarn" | "npm"), Some("exec" | "dlx")) => 2,
            (Some("uv" | "poetry" | "pipenv" | "hatch" | "rye"), Some("run")) => 2,
            (Some("bundle"), Some("exec")) => 2,
            (Some("python" | "python3" | "py"), Some("-m")) => 2,
            (Some("timeout"), Some(_)) => 2,
            (Some(v), _) if v.split_once('=').is_some_and(|(n, _)| is_name(n)) => 1,
            _ => return w,
        };
        w = &w[skip.min(w.len())..];
    }
}

fn is_name(n: &str) -> bool {
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

use Purpose::{Build, Lint, Tests, Types};

/// What a command checks, and whether only a part of it.
fn purposes(w: &[String]) -> Option<(&'static [Purpose], bool)> {
    let w: Vec<&str> = w.iter().map(String::as_str).collect();
    let (&first, rest) = w.split_first()?;
    let program = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let program = program.strip_suffix(".exe").unwrap_or(program);
    let program = program.strip_suffix(".cmd").unwrap_or(program);
    let has = |f: &[&str]| {
        rest.iter().any(|a| {
            f.contains(a)
                || f.iter().any(|f| {
                    f.starts_with("--") && a.strip_prefix(f).is_some_and(|r| r.starts_with('='))
                })
        })
    };
    // The first word that is no option, and whether there are more.
    let mut plain = rest
        .iter()
        .filter(|a| !a.starts_with(['-', '+', '>', '2', '<']));
    let sub = plain.next().copied().unwrap_or("");
    let more = plain.next().is_some();
    if has(&[
        "--help",
        "--version",
        "--no-run",
        "--list",
        "--collect-only",
        "--watch",
    ]) {
        return None;
    }
    Some(match program {
        "cargo" => match sub {
            "test" | "nextest" | "t" => {
                let part = [
                    "-p",
                    "--package",
                    "--test",
                    "--lib",
                    "--bin",
                    "--doc",
                    "--exclude",
                ];
                // After `run` of nextest, or a name of a test.
                let named = if sub == "nextest" { false } else { more };
                (&[Tests, Build], has(&part) || named)
            }
            "clippy" => (&[Lint, Build], has(&["-p", "--package"])),
            "build" | "check" | "b" | "c" => (&[Build], has(&["-p", "--package"])),
            "fmt" if has(&["--check"]) => (&[], false),
            _ => return None,
        },
        "npm" | "pnpm" | "yarn" | "bun" => {
            let at = rest.iter().position(|a| *a == sub).unwrap_or(0);
            let name = match sub {
                "run" => rest[at + 1..].iter().find(|a| !a.starts_with('-'))?,
                s => s,
            };
            let part = rest.contains(&"--") || has(&["--filter", "-w", "--workspace", "-t"]);
            match name.split(':').next().unwrap_or(name) {
                "test" | "tests" | "t" | "vitest" | "jest" => (
                    &[Tests],
                    part || name.contains(':') || (sub != "run" && more),
                ),
                "build" if program != "bun" || sub == "run" => (&[Build], part),
                "lint" | "eslint" => (&[Lint], part),
                "typecheck" | "type-check" | "tsc" => (&[Types, Build], part),
                _ => return None,
            }
        }
        "vitest" | "jest" | "mocha" | "ava" | "playwright" => {
            let runs = matches!(sub, "" | "run" | "test");
            (
                &[Tests],
                !runs || more || has(&["-t", "--testNamePattern", "-g", "--grep"]),
            )
        }
        "tsc" | "vue-tsc" => (&[Types, Build], false),
        "mypy" | "pyright" => (&[Types], false),
        "pytest" | "unittest" | "tox" | "nox" => {
            let part = has(&["-k", "-m", "--lf", "--last-failed", "-e"]);
            (
                &[Tests],
                part || !matches!(sub, "" | "tests" | "tests/" | "test" | "discover" | "."),
            )
        }
        "go" => match sub {
            "test" => (&[Tests, Build], has(&["-run"]) || !rest.contains(&"./...")),
            "build" | "vet" => (&[Build], !rest.contains(&"./...")),
            _ => return None,
        },
        "mvn" | "mvnw" | "gradle" | "gradlew" => {
            let all: Vec<&str> = rest
                .iter()
                .map(|a| a.rsplit(':').next().unwrap_or(a))
                .collect();
            let part = has(&["-pl", "--tests"]) || rest.iter().any(|a| a.contains(":test"));
            if all
                .iter()
                .any(|a| matches!(*a, "test" | "verify" | "check" | "install"))
            {
                (&[Tests, Build], part)
            } else if all
                .iter()
                .any(|a| matches!(*a, "compile" | "package" | "build" | "assemble"))
            {
                (&[Build], part)
            } else {
                return None;
            }
        }
        "dotnet" => match sub {
            "test" => (&[Tests, Build], has(&["--filter"]) || more),
            "build" => (&[Build], more),
            _ => return None,
        },
        "rspec" | "phpunit" | "pest" => (&[Tests], !sub.is_empty()),
        "rails" | "rake" if sub == "test" => (&[Tests], more),
        "deno" if sub == "test" => (&[Tests], more),
        "composer" if sub == "test" => (&[Tests], false),
        "make" | "just" => match sub {
            "test" | "tests" => (&[Tests], false),
            "" | "all" | "build" if program == "make" => (&[Build], false),
            "build" => (&[Build], false),
            "lint" => (&[Lint], false),
            _ => return None,
        },
        "ctest" => (&[Tests], has(&["-R", "-L"])),
        "next" | "vite" | "webpack" if matches!(sub, "build" | "") => (&[Build], false),
        "eslint" | "ruff" | "flake8" | "pylint" | "golangci-lint" | "rubocop" | "phpstan"
        | "biome" => {
            let writes =
                has(&["--fix", "--write", "-a", "-A", "--unsafe-fixes"]) || sub == "format";
            if writes {
                return None;
            }
            (&[Lint], false)
        }
        _ => return None,
    })
}

/// It changes no file of the project.
fn is_quiet(w: &[String], raw: &str) -> bool {
    // `> /dev/null` and `2>&1` don't count.
    let mut to = raw.split('>').skip(1).map(str::trim_start);
    if to.any(|t| !t.starts_with('&') && !t.starts_with("/dev/null") && !t.is_empty()) {
        return false;
    }
    let Some(first) = w.first() else { return true };
    let second = w.get(1).map_or("", String::as_str);
    let program = first.rsplit('/').next().unwrap_or(first);
    const READS: [&str; 41] = [
        "ls", "cat", "head", "tail", "grep", "rg", "egrep", "find", "fd", "wc", "echo", "printf",
        "cd", "pwd", "sleep", "which", "type", "true", "false", "exit", "test", "[", "date",
        "sort", "uniq", "cut", "tr", "diff", "jq", "ps", "stat", "file", "tree", "du", "df",
        "less", "nl", "export", "set", "uname", "whoami",
    ];
    match program {
        "sed" => !w
            .iter()
            .any(|a| a.starts_with("-i") || a.starts_with("--in-place")),
        "find" | "fd" => !w
            .iter()
            .any(|a| matches!(a.as_str(), "-exec" | "-delete" | "-execdir" | "-x" | "-ok")),
        "awk" => !w.iter().any(|a| a.contains("inplace")),
        "git" => matches!(
            second,
            "status"
                | "diff"
                | "log"
                | "show"
                | "add"
                | "commit"
                | "push"
                | "branch"
                | "blame"
                | "rev-parse"
                | "ls-files"
                | "remote"
                | "fetch"
                | "grep"
        ),
        "gh" => true,
        p => READS.contains(&p),
    }
}

/// `3 failed`, `2 errors`: a number that isn't 0 before one of `words`.
fn counted(line: &str, words: &[&str]) -> Option<bool> {
    let w: Vec<&str> = line
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut found = None;
    for p in w.windows(2) {
        if let (Ok(n), true) = (p[0].parse::<u64>(), words.contains(&p[1])) {
            found = Some(found.unwrap_or(false) || n > 0);
        }
    }
    found
}

/// What the output says by itself.
fn verdict(out: &str, purposes: &[Purpose]) -> Option<bool> {
    let mut well = None;
    for l in out.lines() {
        let l = l.trim();
        let bad = l.starts_with("test result: FAILED")
            || l.starts_with("error: ")
            || l.starts_with("error[")
            || l.starts_with("FAIL")
            || l.starts_with("--- FAIL")
            || l.starts_with("npm ERR!")
            || l.starts_with("ERROR")
            || l.contains("BUILD FAIL")
            || l.contains(": error TS")
            || counted(
                l,
                &[
                    "failed", "failing", "failures", "failure", "errors", "error",
                ],
            ) == Some(true)
            || l.contains("failures=")
            || l.contains("errors=");
        if bad {
            return Some(false);
        }
        let tests = purposes.contains(&Tests)
            && (l.starts_with("test result: ok")
                || l == "OK"
                || l.starts_with("ok  \t")
                || counted(l, &["passed", "passing", "pass"]) == Some(true));
        let build = !purposes.contains(&Tests)
            && (l.starts_with("Finished `") || l.contains("BUILD SUCCESS"));
        if tests || build {
            well = Some(true);
        }
    }
    well
}

/// `code`: how the whole line ended, if anybody knows.
pub(super) fn read(command: &str, code: Option<i64>, out: &str) -> Read {
    let mut r = Read::default();
    // What follows is the text of a file.
    let (line, here) = match command.split_once("<<") {
        Some((a, _)) => (a, true),
        None => (command, false),
    };
    let parts = split(line);
    let strict = line.contains("pipefail");
    let said = verdict_words(out);
    for (i, (raw, _)) in parts.iter().enumerate() {
        let all = words(raw.trim());
        let w = bare(&all);
        let Some((purposes, narrow)) = purposes(w) else {
            if is_quiet(w, raw) {
                continue;
            }
            if r.ran.is_empty() {
                r.before = true;
            } else {
                r.after = true;
            }
            let low = raw.to_lowercase();
            r.opaque |= [
                "test", "spec", "check", "build", "lint", "verify", "ci", "make", ".",
            ]
            .iter()
            .any(|n| low.contains(n));
            continue;
        };
        if purposes.is_empty() {
            continue;
        }
        // Its own exit code is that of the line.
        let ends = parts[i..]
            .iter()
            .all(|(_, n)| matches!(n, Next::And | Next::End) || (strict && *n == Next::Pipe));
        let first = parts[..i].iter().all(|(p, _)| is_quiet(bare(&words(p)), p));
        let last = i + 1 == parts.len() || parts[i].1 == Next::Pipe && strict;
        let by_output = |says: Option<bool>| match says {
            Some(true) => How::OutputSaysWell,
            Some(false) => How::Failed,
            None => How::Unknown,
        };
        let alone = parts.iter().filter(|(p, _)| is_check(p)).count() == 1;
        let how = match code {
            None => How::Unknown,
            Some(0) if ends => How::Well,
            Some(n) if n != 0 && ends && first && last => How::Failed,
            // With more than one, nobody knows whose words these are.
            Some(_) if parts[i].1 != Next::Behind && alone && !said => {
                by_output(verdict(out, purposes))
            }
            Some(_) => How::Unknown,
        };
        r.ran.push(Ran {
            purposes,
            command: shown(w),
            narrow,
            how,
        });
    }
    if here {
        r.after = true;
        r.opaque = true;
    }
    r
}

fn is_check(raw: &str) -> bool {
    purposes(bare(&words(raw))).is_some_and(|(p, _)| !p.is_empty())
}

/// The output isn't whole.
fn verdict_words(out: &str) -> bool {
    out.contains("characters truncated") || out.contains("lines truncated")
}

fn shown(w: &[String]) -> String {
    let words = w
        .iter()
        .filter(|a| !matches!(a.as_str(), "2>&1" | "2>/dev/null"));
    let line = words.cloned().collect::<Vec<_>>().join(" ");
    let mut s = printable(&line, 80);
    if line.chars().count() > 80 {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(command: &str, code: i64, out: &str) -> (How, bool, String) {
        let r = read(command, Some(code), out);
        assert_eq!(r.ran.len(), 1, "{command}: {r:?}");
        let x = &r.ran[0];
        (x.how, x.narrow, x.command.clone())
    }

    #[test]
    fn a_pipe_hides_how_it_ended() {
        let ok = "running 3 tests\ntest result: ok. 3 passed; 0 failed; 0 ignored";
        let bad = "test result: FAILED. 2 passed; 1 failed; 0 ignored";
        assert_eq!(one("cargo test", 0, "").0, How::Well);
        assert_eq!(one("cargo test", 101, "").0, How::Failed);
        assert_eq!(
            one("cargo test 2>&1 | tail -5", 0, ok).0,
            How::OutputSaysWell
        );
        assert_eq!(one("cargo test 2>&1 | tail -5", 0, bad).0, How::Failed);
        assert_eq!(one("cargo test 2>&1 | tail -1", 0, "").0, How::Unknown);
        assert_eq!(
            one("set -o pipefail; cargo test | tail -1", 0, "").0,
            How::Well
        );
        assert_eq!(one("cargo test || true", 0, "").0, How::Unknown);
        assert_eq!(one("cargo test; echo done", 0, "").0, How::Unknown);
        assert_eq!(one("cd web && npm test", 1, "").0, How::Failed);
        assert_eq!(one("npm test && git commit -m x", 0, "").0, How::Well);
        // The commit may be what failed.
        assert_eq!(one("npm test && git commit -m x", 1, "").0, How::Unknown);
        assert_eq!(
            one("pytest -q | tail -3", 0, "== 2 failed, 9 passed in 1s").0,
            How::Failed
        );
    }

    #[test]
    fn only_some_of_the_tests() {
        for all in [
            "cargo test",
            "cargo test --workspace",
            "npm test",
            "pytest",
            "go test ./...",
        ] {
            assert!(!one(all, 0, "").1, "{all}");
        }
        for some in [
            "cargo test -p core",
            "cargo test the_name",
            "pytest tests/test_a.py",
            "pytest -k name",
            "go test ./pkg",
            "npx vitest run src/a.test.ts",
        ] {
            assert!(one(some, 0, "").1, "{some}");
        }
    }

    #[test]
    fn what_may_change_files() {
        let r = |c: &str| {
            let r = read(c, Some(0), "");
            (r.before, r.after)
        };
        assert_eq!(r("cargo test 2>&1 | tail -3"), (false, false));
        assert_eq!(r("sed -i s/a/b/ x && cargo test"), (true, false));
        assert_eq!(r("cargo test && cargo fmt"), (false, true));
        assert_eq!(r("git status > out.txt"), (true, false));
        assert_eq!(r("cargo test > /dev/null"), (false, false));
        assert_eq!(r("cat > a.rs <<'E'\nx\nE"), (true, true));
    }

    #[test]
    fn the_command_is_shown_without_its_secrets() {
        let (_, _, c) = one("API_TOKEN=abc cargo test 2>&1", 0, "");
        assert_eq!(c, "cargo test");
        assert_eq!(unwrap("bash -lc 'cargo test'"), "cargo test");
        assert_eq!(unwrap("/bin/zsh -lc \"npm test\""), "npm test");
        assert_eq!(unwrap("cargo test"), "cargo test");
        assert_eq!(read("npx jest --watch", Some(0), "").ran, []);
    }
}
