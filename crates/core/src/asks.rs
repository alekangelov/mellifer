//! What an agent asks before it acts, and who answers: the chat's mode, or
//! the user.

use serde::{Deserialize, Serialize};

use crate::session::ChatMode;
use crate::{Id, SessionKind};

/// In a chat's feed: an agent's question, and how it was answered.
pub const ASKED: &str = "mellifer_question";
pub const ANSWERED: &str = "mellifer_answer";
/// In the error of a chat whose agent died with the message, without a word.
/// Nobody but the user can say whether it should be sent again.
pub const UNSURE: &str = "It may have done a part of your message already.";
/// In the error of a chat whose message certainly never reached its box.
pub const NOT_SENT: &str = "Your message was not sent: the box never got it.";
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
    /// Every place that looks like `old`, not only one.
    #[serde(default)]
    pub everywhere: bool,
}

/// How the id of a question about what a project's files start begins. It has
/// to be read, so no key says yes to it, and only somebody at the computer can.
pub const START: &str = "start-";

/// The note of a goal that waits until the user allowed what the project's
/// files start.
pub const START_NOTE: &str =
    "waits for your yes: this project's files can start programs on this computer";

/// A question that waits for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Unique in its chat.
    pub id: String,
    #[serde(default)]
    pub session: Id,
    /// A goal waits with it, not a chat; `session` is 0 then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<Id>,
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
    /// What reads the command, by its name for people: the same words do
    /// something else in another shell. Empty: the command says it, or nobody
    /// knows.
    #[serde(default)]
    pub shell: String,
    /// Where a command starts. Empty: not known.
    #[serde(default)]
    pub folder: String,
    /// The box it would happen on. Empty: this computer.
    #[serde(default)]
    pub machine: String,
    /// Not all of it is here. Nobody can say yes to what they can't read.
    #[serde(default)]
    pub cut: bool,
    /// The agent's maker asks for a second look: no yes by a key.
    #[serde(default)]
    pub careful: bool,
    /// A "no" can say why, and the agent hears it.
    #[serde(default)]
    pub reasons: bool,
}

impl Question {
    /// Whether the choice `id` can be given at all.
    pub fn takes(&self, id: &str) -> bool {
        let c = self.choices.iter().find(|c| c.id == id);
        c.is_some_and(|c| !self.cut || matches!(c.means, Means::No | Means::Never))
    }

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
/// and everything else are theirs to answer. In "asks first" the files are too.
/// In "plan only" nothing that
/// changes something is let through or even asked.
pub fn rule(mode: ChatMode, kind: AskKind, inside: bool, choices: &[Choice]) -> Rule {
    let with = |m: Means| choices.iter().find(|c| c.means == m).map(|c| c.id.clone());
    match (mode, kind) {
        (ChatMode::Edit, AskKind::Edit) | (_, AskKind::Read) if inside => {
            with(Means::Once).map_or(Rule::Ask, Rule::Yes)
        }
        (ChatMode::Edit | ChatMode::Ask, _) | (ChatMode::Plan, AskKind::Read) => Rule::Ask,
        (ChatMode::Plan, _) => Rule::No(with(Means::No)),
    }
}

/// A command the user allowed for good, in one chat or in a project.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Allowed {
    #[serde(default)]
    pub id: Id,
    pub project_id: Id,
    /// `None`: in every chat of the project.
    #[serde(default)]
    pub session_id: Option<Id>,
    /// `claude`, `codex`, or `claude in PowerShell`: the same words mean
    /// something else in another shell.
    pub agent: String,
    /// Where it starts, seen from the chat's folder; that folder is empty.
    #[serde(default)]
    pub folder: String,
    /// The whole command, or how it has to begin.
    pub command: String,
    #[serde(default)]
    pub prefix: bool,
    /// Unix seconds.
    #[serde(default)]
    pub at: i64,
}

impl Allowed {
    /// Whether this is a command the user meant.
    pub fn covers(&self, command: &str) -> bool {
        match self.prefix {
            true => beginning(command).is_some_and(|b| b == self.command),
            false => self.command == command,
        }
    }
}

/// A command that builds or tests the project, and everything that may come
/// after its first words. What isn't here is asked about: an option can start
/// another program, load a config, write somewhere else or leave the folder,
/// and new versions bring new ones. So npm and its like, mvn, gradle, dotnet
/// and make aren't here at all: they hand their words on to scripts, or take
/// goals, properties and shortened options.
struct Plain {
    /// `|` between names that take the same.
    first: &'static str,
    begins: &'static str,
    /// Options without a value.
    flags: &'static str,
    /// Options with one, as `-o x` or `-o=x`.
    values: &'static str,
    /// Which words it may have besides.
    words: fn(&str) -> bool,
    /// The same after `--`.
    then: Option<Then>,
}

type Then = (&'static str, &'static str, fn(&str) -> bool);

const CARGO: &str = "--lib --bins --tests --examples --benches --all-targets --workspace --all \
                     --release -r --locked --offline --frozen --all-features \
                     --no-default-features --keep-going -v -vv -q --verbose --quiet";
const CARGO_TEST: &str = "--no-run --no-fail-fast --doc --lib --bins --tests --examples --benches \
                          --all-targets --workspace --all --release -r --locked --offline \
                          --frozen --all-features --no-default-features -v -vv -q --verbose \
                          --quiet";
/// Not `--open`.
const CARGO_DOC: &str = "--no-deps --document-private-items --lib --bins --examples --workspace \
                         --all --release -r --locked --offline --frozen --all-features \
                         --no-default-features --keep-going -v -vv -q --verbose --quiet";
/// Not `--config`, `--manifest-path`, `--target`, `--target-dir` or `-Z`.
const CARGO_VALUES: &str = "-p --package --exclude --bin --test --example --bench --features -F \
                            -j --jobs";

const PYTEST: Plain = Plain {
    first: "pytest",
    begins: "",
    // Not `-p`, `-c`, `-o`, `--rootdir`, `--basetemp`, `--junitxml` or `@file`.
    flags: "-v -vv -q -qq -x -s -l --verbose --quiet --exitfirst --lf --last-failed --ff \
            --failed-first",
    values: "-k -m --maxfail --tb --durations",
    words: is_test_path,
    then: None,
};

const PLAIN: &[Plain] = &[
    Plain {
        first: "cargo",
        begins: "test|bench",
        flags: CARGO_TEST,
        values: CARGO_VALUES,
        words: is_name,
        then: Some((
            "--nocapture --ignored --include-ignored --exact --show-output",
            "--test-threads --skip",
            is_name,
        )),
    },
    Plain {
        first: "cargo",
        begins: "build|check",
        flags: CARGO,
        values: CARGO_VALUES,
        words: none,
        then: None,
    },
    Plain {
        first: "cargo",
        begins: "doc",
        flags: CARGO_DOC,
        values: CARGO_VALUES,
        words: none,
        then: None,
    },
    // Not `--fix`: it writes.
    Plain {
        first: "cargo",
        begins: "clippy",
        flags: CARGO,
        values: CARGO_VALUES,
        words: none,
        then: Some(("", "-D -W -A", none)),
    },
    // It writes, also to files outside: with `--all` in a crate it depends on
    // by path, and wherever a `#[path]` leads. `go fmt` follows links.
    Plain {
        first: "cargo",
        begins: "fmt --check|fmt --all --check",
        flags: "--all -v -q",
        values: "-p --package",
        words: none,
        then: None,
    },
    // Not `-o`, `-exec`, `-toolexec`, `-vettool`, `-C`, `-overlay`, `-modfile`,
    // `-ldflags`, `-args` or the profiles, and none with two dashes.
    Plain {
        first: "go",
        begins: "test",
        flags: "-v -race -short -failfast -cover -json",
        values: "-run -skip -bench -count -timeout -p -parallel -cpu -tags",
        words: is_go_package,
        then: None,
    },
    Plain {
        first: "go",
        begins: "build",
        flags: "-v -race",
        values: "-p -tags",
        words: is_go_package,
        then: None,
    },
    Plain {
        first: "go",
        begins: "vet",
        flags: "",
        values: "",
        words: is_go_package,
        then: None,
    },
    PYTEST,
    Plain {
        first: "python|python3",
        begins: "-m pytest",
        ..PYTEST
    },
    Plain {
        first: "uv",
        begins: "run pytest",
        ..PYTEST
    },
];

fn none(_: &str) -> bool {
    false
}

/// A name of something in the project, or several with commas. No path.
fn is_name(w: &str) -> bool {
    w.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && w.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-,:".contains(c))
}

/// A path that stays in the folder it starts from.
fn is_inside(w: &str) -> bool {
    let sign = |c: char| c.is_ascii_alphanumeric() || "_-./".contains(c);
    w.chars().all(sign) && !w.starts_with(['/', '-']) && w.split('/').all(|p| p != "..")
}

/// Not the name of a module: that can be somebody else's.
fn is_go_package(w: &str) -> bool {
    w == "." || (w.starts_with("./") && is_inside(w))
}

/// Where the project keeps its tests. pytest takes its settings from the
/// folder it is pointed at, and not every folder's are the project's own.
fn is_test_path(w: &str) -> bool {
    let (path, name) = w.split_once("::").unwrap_or((w, "x"));
    let path = path.strip_prefix("./").unwrap_or(path);
    let top = path.split('/').next().unwrap_or_default();
    matches!(top, "test" | "tests") && is_inside(path) && is_name(name)
}

/// What an option may be given. A single dot is go's word for all.
fn is_value(w: &str) -> bool {
    is_name(w) || w == "."
}

/// Whether all of `words` is in the lists.
fn fits(words: &[&str], flags: &str, values: &str, word: fn(&str) -> bool) -> bool {
    let within = |list: &str, w: &str| list.split_whitespace().any(|o| o == w);
    let mut words = words.iter();
    while let Some(w) = words.next() {
        let ok = match w.split_once('=') {
            Some((o, v)) => within(values, o) && is_value(v),
            None if within(values, w) => words.next().is_some_and(|v| is_value(v)),
            None => {
                let jobs = w.strip_prefix("-j").filter(|_| within(values, "-j"));
                within(flags, w)
                    || jobs.is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
                    || (!w.starts_with('-') && word(w))
            }
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Whether a command builds or tests: then it runs whatever the project's own
/// files say. For a word to the user, not to decide anything.
pub fn runs_project(command: &str) -> bool {
    const THESE: &str = "cargo go npm pnpm yarn bun npx deno make just cmake ninja mvn gradle \
                         gradlew dotnet pytest tox nox uv python python3 swift zig composer \
                         rake bundle mix";
    let first = within_shell(command.trim()).split(' ').next();
    let name = first.unwrap_or_default().rsplit(['/', '\\']).next();
    let name = name.unwrap_or_default();
    let name = name.split_once('.').map_or(name, |n| n.0);
    THESE.split_whitespace().any(|t| t == name)
}

/// `command` without a `cd` into `folder` at its start, where it already is.
/// claude writes `cd "C:/web" && …` before nearly every command. Whether that
/// `cd` works or not, the rest runs in `folder` or not at all.
///
/// Only a whole path is known here. A quote, a `$` or a sign that only a shell
/// understands makes it another folder.
pub fn without_cd<'a>(command: &'a str, folder: &str) -> &'a str {
    let inner = || {
        let rest = command.strip_prefix("cd ")?;
        let (to, rest) = match rest.chars().next()? {
            q @ ('"' | '\'') => rest[1..].split_once(q)?,
            _ => rest.split_at(rest.find([' ', ';', '\n'])?),
        };
        let plain = |c: char| c.is_alphanumeric() || " /\\:._-".contains(c);
        if !to.chars().all(plain) || place(to)? != place(folder)? {
            return None;
        }
        let rest = rest.trim_start_matches(' ');
        let rest = ["&&", ";", "\n"]
            .iter()
            .find_map(|s| rest.strip_prefix(s))?;
        Some(rest.trim_start())
    };
    inner().unwrap_or(command)
}

/// A whole path in one spelling: `C:\web`, `c:/web/` and `/c/web` are one
/// folder on Windows. `None` for one that starts elsewhere, and for `..`.
fn place(path: &str) -> Option<String> {
    let b = path.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let p = match drive && matches!(b[2], b'/' | b'\\') {
        true => format!("/{}{}", &path[..1], &path[2..]).replace('\\', "/"),
        false if path.starts_with('/') => path.to_string(),
        false => return None,
    };
    // Only Windows has such folders, and there the case doesn't count.
    let p = match p.as_bytes().get(2) {
        Some(b'/') => p.to_lowercase(),
        _ => p,
    };
    let odd = |s: &str| s.chars().all(|c| c == '.');
    let p = p.strip_suffix('/').unwrap_or(&p);
    (!p.strip_prefix('/')?.split('/').any(odd)).then(|| p.to_string())
}

/// How every command like this one begins, if it is one that may be allowed
/// by its beginning: a known way to build or test, with nothing after it that
/// isn't known too.
pub fn beginning(command: &str) -> Option<String> {
    let command = within_shell(command);
    let words: Vec<&str> = command.split(' ').filter(|w| !w.is_empty()).collect();
    let (first, rest) = words.split_first()?;
    let same = PLAIN
        .iter()
        .filter(|p| p.first.split('|').any(|n| n == *first));
    for p in same {
        for begins in p.begins.split('|') {
            let begins: Vec<&str> = begins.split_whitespace().collect();
            let Some(rest) = rest.strip_prefix(begins.as_slice()) else {
                continue;
            };
            let fine = match (rest.iter().position(|w| *w == "--"), &p.then) {
                (None, _) => fits(rest, p.flags, p.values, p.words),
                (Some(at), Some((flags, values, word))) => {
                    fits(&rest[..at], p.flags, p.values, p.words)
                        && fits(&rest[at + 1..], flags, values, *word)
                }
                (Some(_), None) => false,
            };
            return fine.then(|| words[..=begins.len()].join(" "));
        }
    }
    None
}

/// The command in `/bin/zsh -lc '…'`, the way codex names what it runs. The
/// same text when it is anything else, also when a shell is named by a place
/// that isn't the system's: that can be any program.
fn within_shell(command: &str) -> &str {
    let inner = || {
        let (shell, rest) = command.split_once(' ')?;
        let name = ["/usr/bin/", "/bin/"]
            .iter()
            .find_map(|p| shell.strip_prefix(p))
            .unwrap_or(shell);
        let rest = match name.strip_suffix(".exe").unwrap_or(name) {
            "sh" | "bash" | "zsh" => rest.strip_prefix("-lc ").or(rest.strip_prefix("-c "))?,
            "powershell" | "pwsh" => rest
                .strip_prefix("-NoProfile ")
                .unwrap_or(rest)
                .strip_prefix("-Command ")?,
            _ => return None,
        };
        let within = |q: char| rest.strip_prefix(q).and_then(|r| r.strip_suffix(q));
        let one = within('\'').or_else(|| within('"')).unwrap_or(rest);
        // Without quotes only the first word would be the command.
        let whole = one.len() < rest.len() || !rest.contains(' ');
        (whole && !one.contains(['\'', '"', '\\'])).then_some(one)
    };
    inner().unwrap_or(command)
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
    fn a_cd_to_where_it_is() {
        let win = r"C:\Users\Al Ek\web";
        for c in [
            r#"cd "C:/Users/Al Ek/web" && cargo test"#,
            r#"cd "c:\Users\Al Ek\web\" ; cargo test"#,
            "cd '/c/Users/Al Ek/web'\ncargo test",
        ] {
            assert_eq!(without_cd(c, win), "cargo test", "{c}");
        }
        let two = without_cd("cd /srv/web && ls; cd x", "/srv/web/");
        assert_eq!(two, "ls; cd x");
        for c in [
            "cargo test",
            "cd web && ls",
            "cd /srv/web/.. && ls",
            "cd /srv/web2 && ls",
            "cd /srv/Web && ls",
            "cd /srv/web || ls",
            "cd /srv/web & ls",
            "cd /srv/web | ls",
            "cd /srv/web",
            "cd \"/srv/$X\" && ls",
            "cd \"/srv/web\"/a && ls",
            "cd /srv/web/a;b && ls",
            "cd  /srv/web && ls",
        ] {
            assert_eq!(without_cd(c, "/srv/web"), c);
        }
        assert_eq!(without_cd("cd / && ls", "/srv"), "cd / && ls");
    }

    #[test]
    fn the_mode_answers_only_what_it_was_chosen_for() {
        use AskKind::{Command, Other, Read};
        use ChatMode::{Ask, Edit, Plan};
        let r = |m, k, inside| rule(m, k, inside, &all());
        assert_eq!(r(Edit, AskKind::Edit, true), Rule::Yes("o".into()));
        assert_eq!(r(Edit, AskKind::Edit, false), Rule::Ask);
        assert_eq!(r(Edit, Command, true), Rule::Ask);
        assert_eq!(r(Edit, Other, true), Rule::Ask);
        for k in [AskKind::Edit, Command, Other] {
            assert_eq!(r(Ask, k, true), Rule::Ask);
        }
        assert_eq!(r(Ask, Read, true), Rule::Yes("o".into()));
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
    fn only_plain_builds_and_tests_have_a_beginning() {
        for (c, want) in [
            ("cargo test", "cargo test"),
            ("cargo test -p core -j3 --  asks::", "cargo test"),
            (
                "cargo test --locked --package=core -- --skip a::b",
                "cargo test",
            ),
            ("cargo clippy --all-targets -- -D warnings", "cargo clippy"),
            ("cargo fmt --check", "cargo fmt --check"),
            ("cargo fmt --all --check -q", "cargo fmt --all --check"),
            ("/bin/zsh -lc 'cargo test -p core'", "cargo test"),
            ("bash.exe -lc 'cargo test'", "cargo test"),
            ("bash -lc pytest", "pytest"),
            ("python -m pytest -k one tests/a.py", "python -m pytest"),
            ("uv run pytest -x tests/a.py::one", "uv run pytest"),
            ("go test ./...", "go test"),
            ("go test -run=One -count 1 ./core", "go test"),
            ("go vet .", "go vet"),
        ] {
            assert_eq!(beginning(c).as_deref(), Some(want), "{c}");
        }
        for c in [
            "",
            "rm -rf x",
            "cargo",
            "cargo run",
            "cargo test; rm -rf x",
            "cargo test && x",
            "cargo test | sh",
            "cargo test $(x)",
            "cargo test `x`",
            "cargo test > /etc/x",
            "cargo test\nrm x",
            "cargo test\trm",
            "cargo test \u{202e}x",
            "cargo test 'a b'",
            "FOO=1 cargo test",
            "./cargo test",
            "/tmp/cargo test",
            "cargotest",
            "cargo test --manifest-path=/x/Cargo.toml",
            "cargo test --manifest-path x",
            "cargo test --config x.toml",
            "cargo test ../x",
            "cargo test /x",
            "cargo test C:/x",
            "cargo test -C x",
            "go test -exec sh",
            "go test -exec=sh",
            "go build -toolexec x",
            "npm run --prefix x",
            "npm test --script-shell x",
            "bash -lc cargo test",
            "bash -lc 'cargo test' x",
            "bash -lc 'cargo test'\\''; x'",
            "bash -x 'cargo test'",
            "bash -lc 'cargo test; x'",
            // They write, also to files that lie outside.
            "cargo fmt",
            "cargo fmt --all",
            "cargo fmt -p x",
            "cargo fmt --all -- --check",
            "go fmt ./...",
            // Each of these ran something else, or could.
            "go test --exec ./evil.exe .",
            "go test --exec=tools/evil .",
            "go test -run --exec",
            "go test evil.example/x",
            "go test ./a/../../x",
            "go test --C sub",
            "go test -o x",
            "go test -args x",
            "go build --toolexec evil",
            "go build --toolexec=evil",
            "go build -ldflags=x",
            "go vet --vettool=evil",
            "mvn test",
            "mvn test exec:exec --define exec.executable=evil",
            "mvn test deploy",
            "mvn test --file x",
            "gradle test publish",
            "gradle test --build-file x",
            "./gradlew build uploadArchives",
            "dotnet build --property:PreBuildEvent=evil",
            "dotnet test @x",
            "make -f x",
            "make CC=evil",
            "npm test --script-sh=evil",
            "npm test --pref=x",
            "npm test --node-options=x",
            "npm run start evil.js",
            "npm test -- --config evil.js",
            "npx eslint --rulesdir x",
            "npx jest --globalSetup=x",
            "swift test --package-path x",
            "git diff --ext-diff",
            "pytest -p evil",
            "pytest -pevil",
            "pytest -c x",
            "pytest --rootd=x",
            "pytest @x",
            "pytest vendor/x",
            "pytest tests/../x",
            "pytest -o addopts=x",
            "cargo +evil test",
            "cargo test +evil",
            "cargo test --config=x",
            "cargo test --target-dir x",
            "cargo test --target x.json",
            "cargo test @x",
            "cargo test -p",
            "cargo test -p file:///x",
            "cargo test -- --logfile x",
            "cargo build -- x",
            "cargo clippy --fix --allow-dirty",
            "cargo clippy -- @x",
            "cargo doc --open",
            "cargo fmt -- --config-path x",
            "tools/cargo test",
            "cargo test\u{a0}x",
            "cargo test\u{2028}x",
            "./bash -c 'cargo test'",
            "tools/sh -c 'cargo test'",
            "//evil.example/share/bash -c 'cargo test'",
            "https://x/pwsh -Command 'cargo test'",
            "C:\\x\\bash.exe -c 'cargo test'",
            "/bin/../tmp/sh -c 'cargo test'",
        ] {
            assert_eq!(beginning(c), None, "{c:?}");
        }
    }

    #[test]
    fn a_build_runs_the_projects_own_code() {
        for c in [
            "npm test",
            "cargo test -p a",
            "./gradlew.bat x",
            "/bin/sh -c 'make'",
        ] {
            assert!(runs_project(c), "{c}");
        }
        for c in ["git push", "ls", "", "cargox"] {
            assert!(!runs_project(c), "{c}");
        }
    }

    #[test]
    fn a_yes_for_good_is_for_that_command() {
        let mut a = Allowed {
            command: "git push".into(),
            ..Default::default()
        };
        assert!(a.covers("git push"));
        assert!(!a.covers("git push --force") && !a.covers("git push ") && !a.covers("GIT push"));
        (a.command, a.prefix) = ("cargo test".into(), true);
        assert!(a.covers("cargo test -p core") && !a.covers("cargo test; x"));
        assert!(!a.covers("cargo testy") && !a.covers("cargo build"));
        // A beginning that isn't one never covers anything.
        a.command = "git".into();
        assert!(!a.covers("git push"));
    }

    #[test]
    fn what_was_cut_takes_no_yes() {
        let mut q: Question = serde_json::from_str(
            r#"{"id":"1","agent":"claude","choices":[{"id":"y","name":"","means":"once"},
                {"id":"n","name":"","means":"no"}]}"#,
        )
        .unwrap();
        assert!(q.takes("y") && q.takes("n") && !q.takes("z"));
        q.cut = true;
        assert!(!q.takes("y") && q.takes("n"));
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
