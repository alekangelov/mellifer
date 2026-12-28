//! The words of a command, to find the files that it starts. This is no shell:
//! it doesn't know which one will read the command, so it takes more words for
//! files than there are, and says which it can't follow. Tools that only read
//! or format files are known, as an agent changes such files all the time.

/// What stands for a variable, or for the output of a command.
pub(super) const VAR: char = '\u{1}';

/// What a word is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum At {
    /// The program of a command, or what an interpreter is given to run.
    Runs,
    /// A module of python's.
    Module,
    /// A script of `package.json`.
    Npm,
    /// The folder that is worked in from here on.
    Dir,
    /// The target of `>`.
    Written,
    /// Given to a program that isn't known here.
    Plain,
    /// Given to one that reads files and doesn't run them, or runs the
    /// project's own code, such as its tests.
    Arg,
    /// Cut out of a text without regard to what it says.
    Guess,
    /// No file: words for what can't be followed.
    Unclear,
    /// A command that was hidden in a code, as text.
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Word {
    pub w: String,
    pub at: At,
}

/// A word as it is typed. `quoted`: a part of it was.
#[derive(Default, Clone)]
struct Raw {
    w: String,
    /// It has begun, though it can be empty.
    any: bool,
    quoted: bool,
    written: bool,
    read: bool,
}

const DEEP: usize = 4;

/// Programs that run the file they are given.
const RUNNERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ash",
    "ksh",
    "fish",
    "pwsh",
    "powershell",
    "node",
    "nodejs",
    "deno",
    "bun",
    "tsx",
    "ts-node",
    "python",
    "python3",
    "pythonw",
    "py",
    "ruby",
    "perl",
    "php",
    "lua",
    "java",
    "rscript",
    "osascript",
    "cscript",
    "wscript",
    "cmd",
    "source",
    ".",
    "eval",
    "iex",
    "run-parts",
];
/// Shells: they run what they read, and take `-o` with a word.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ash", "ksh"];
/// What these are given is read, checked or formatted, or is the project's
/// own code.
const TOOLS: &[&str] = &[
    "eslint",
    "prettier",
    "tsc",
    "biome",
    "oxlint",
    "stylelint",
    "rollup",
    "webpack",
    "esbuild",
    "vite",
    "next",
    "turbo",
    "nx",
    "vitest",
    "jest",
    "mocha",
    "ava",
    "playwright",
    "cypress",
    "cargo",
    "rustfmt",
    "rustc",
    "ruff",
    "black",
    "isort",
    "flake8",
    "pylint",
    "mypy",
    "pyright",
    "pytest",
    "unittest",
    "tox",
    "coverage",
    "pip",
    "go",
    "gofmt",
    "goimports",
    "golangci-lint",
    "dotnet",
    "mvn",
    "gradle",
    "swift",
    "swiftlint",
    "rubocop",
    "rspec",
    "shellcheck",
    "shfmt",
    "git",
    "gh",
    "docker",
    "make",
    "gmake",
    "just",
    "task",
    "rake",
    "find",
    "ls",
    "cat",
    "gc",
    "get-content",
    "type",
    "head",
    "tail",
    "wc",
    "grep",
    "rg",
    "findstr",
    "sed",
    "awk",
    "gawk",
    "mawk",
    "jq",
    "yq",
    "sort",
    "uniq",
    "cut",
    "tr",
    "diff",
    "echo",
    "printf",
    "write-host",
    "write-output",
    "date",
    "touch",
    "mkdir",
    "rm",
    "cp",
    "mv",
    "chmod",
    "test",
    "[",
    "[[",
    "true",
    "false",
    "export",
    "set",
    "curl",
    "wget",
    "code",
    "open",
    "notify-send",
    "afplay",
];
/// Programs that run what follows, as a command of its own.
const BEFORE: &[&str] = &[
    "env",
    "sudo",
    "nohup",
    "time",
    "timeout",
    "exec",
    "command",
    "builtin",
    "start",
    "call",
    "cross-env",
    "xargs",
    "npx",
    "bunx",
    "pnpx",
    "uvx",
    "pipx",
    "uv",
    "poetry",
    "nice",
    "stdbuf",
    "then",
    "do",
    "else",
    "if",
    "elif",
    "while",
    "until",
    "!",
];
const MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun", "corepack"];
/// Options of interpreters whose value is a file that is run.
const RUN_FLAGS: &[&str] = &["-file", "-f", "-r"];
/// The same, of any program.
const LONG_FLAGS: &[&str] = &[
    "--require",
    "--import",
    "--loader",
    "--experimental-loader",
    "--init-file",
    "--rcfile",
    "--config",
    "--plugin",
    "--rulesdir",
];
/// Options whose value is a command.
const CODE_FLAGS: &[&str] = &[
    "-c", "-lc", "-ec", "-ic", "-e", "-p", "-pe", "--eval", "--print", "-command", "/c", "/k", "/s",
];
const DIR_FLAGS: &[&str] = &[
    "--prefix",
    "--cwd",
    "--dir",
    "--directory",
    "--project-directory",
    "--workdir",
];

/// Every word of `text` that can name a file.
pub(super) fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    line(text, 0, &mut out);
    let mut seen = std::collections::HashSet::new();
    out.retain(|w: &Word| !w.w.is_empty() && seen.insert(w.clone()));
    out
}

/// What PowerShell is given with `-EncodedCommand`.
fn decoded(code: &str) -> Option<String> {
    let (mut bits, mut held, mut out) = (0u32, 0, Vec::new());
    for c in code.trim_end_matches('=').bytes() {
        let n = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6 | u32::from(n)) & 0xffff;
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    let two = out.as_chunks::<2>().0.iter();
    let all: Vec<u16> = two.map(|p| u16::from_le_bytes(*p)).collect();
    let text = String::from_utf16(&all).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

fn name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn line(text: &str, deep: usize, out: &mut Vec<Word>) {
    if deep > DEEP {
        return;
    }
    let c: Vec<char> = text.chars().collect();
    let (mut all, mut cur) = (Vec::<Raw>::new(), Raw::default());
    let (mut quote, mut i) = (None::<char>, 0);
    // How the word that comes next is used.
    let (mut written, mut read) = (false, false);
    // Where the words of the command before a `|` begin in `out`.
    let mut fed = None::<usize>;
    macro_rules! end {
        () => {
            if cur.any {
                cur.written = std::mem::take(&mut written);
                cur.read = std::mem::take(&mut read);
                all.push(std::mem::take(&mut cur));
            }
        };
    }
    while i < c.len() {
        let ch = c[i];
        let next = c.get(i + 1).copied();
        i += 1;
        match ch {
            '\\' if quote != Some('\'') && matches!(next, Some(' ' | '"' | '\'' | '$' | '`')) => {
                cur.w.extend(next);
                cur.any = true;
                i += 1;
            }
            '\\' if next == Some('\n') => i += 1,
            // Windows' paths.
            '\\' => {
                cur.w.push('/');
                cur.any = true;
            }
            '"' | '\'' if quote == Some(ch) => quote = None,
            '"' | '\'' if quote.is_none() => {
                quote = Some(ch);
                (cur.quoted, cur.any) = (true, true);
            }
            '$' if next == Some('(') => {
                let end = close(&c, i, '(', ')');
                let inner: String = c[(i + 1).min(end)..end].iter().collect();
                line(&inner, deep + 1, out);
                cur.w.push(VAR);
                cur.any = true;
                i = end + 1;
            }
            '$' if next == Some('{') => {
                let end = close(&c, i, '{', '}');
                let inner: String = c[(i + 1).min(end)..end].iter().collect();
                if let Some((_, other)) = inner.split_once(['-', '=', '+']) {
                    line(other, deep + 1, out);
                }
                cur.w.push(VAR);
                cur.any = true;
                i = end + 1;
            }
            '$' if next.is_some_and(name) => {
                let mut n = i;
                while n < c.len() && name(c[n]) {
                    n += 1;
                }
                let env: String = c[i..n].iter().collect();
                // `$env:NAME` of PowerShell.
                if env.eq_ignore_ascii_case("env") && c.get(n) == Some(&':') {
                    n += 1;
                    while n < c.len() && name(c[n]) {
                        n += 1;
                    }
                }
                cur.w.push(VAR);
                cur.any = true;
                i = n;
            }
            '%' => {
                let mut n = i;
                while n < c.len() && (name(c[n]) || "~:".contains(c[n])) {
                    n += 1;
                }
                // `%NAME%` and `%~dp0`.
                let own = c.get(i) == Some(&'~');
                cur.w.push(if n > i && (own || c.get(n) == Some(&'%')) {
                    i = if own { n } else { n + 1 };
                    VAR
                } else {
                    ch
                });
                cur.any = true;
            }
            '`' if quote != Some('\'') => {
                let rest = &c[i..];
                match rest.iter().position(|c| *c == '`') {
                    Some(n) => {
                        let inner: String = rest[..n].iter().collect();
                        line(&inner, deep + 1, out);
                        cur.w.push(VAR);
                        cur.any = true;
                        i += n + 1;
                    }
                    // PowerShell's sign for "as it is".
                    None => continue,
                }
            }
            _ if quote.is_some() => {
                cur.w.push(ch);
                cur.any = true;
            }
            '>' => {
                if cur.w.chars().all(|c| c.is_ascii_digit()) {
                    cur = Raw::default();
                }
                end!();
                while matches!(c.get(i), Some('>' | '|' | '&')) {
                    i += 1;
                }
                written = true;
            }
            '<' => {
                end!();
                while c.get(i) == Some(&'<') {
                    i += 1;
                }
                read = c.get(i) != Some(&'(');
            }
            ';' | '&' | '|' | '(' | ')' | '\n' | '\r' => {
                end!();
                // `&>` writes both.
                if ch != '&' || next != Some('>') {
                    let from = out.len();
                    fed_to(&all, fed.take(), out);
                    command(std::mem::take(&mut all), deep, out);
                    fed = (ch == '|').then_some(from);
                }
            }
            c if c.is_whitespace() => end!(),
            '{' | '}' if cur.w.is_empty() => {}
            _ => {
                cur.w.push(ch);
                cur.any = true;
            }
        }
    }
    end!();
    fed_to(&all, fed, out);
    command(all, deep, out);
}

fn is_runner(w: &str) -> bool {
    RUNNERS.contains(&&*program(w))
}

/// An interpreter without a script of its own runs what it reads.
fn reads_code<'a>(mut words: impl Iterator<Item = &'a String>) -> bool {
    words.any(|w| is_runner(w)) && words.all(|w| w.starts_with('-'))
}

/// `cat x.txt | sh` runs x.txt.
fn fed_to(all: &[Raw], fed: Option<usize>, out: &mut [Word]) {
    let own = all.iter().filter(|r| !r.written && !r.read);
    if let Some(from) = fed.filter(|_| reads_code(own.map(|r| &r.w))) {
        let given = |w: &&mut Word| matches!(w.at, At::Plain | At::Arg);
        for w in out[from..].iter_mut().filter(given) {
            w.at = At::Runs;
        }
    }
}

/// Where the bracket that opens at `from` ends, or the text.
fn close(c: &[char], from: usize, open: char, shut: char) -> usize {
    let mut depth = 0;
    for (n, ch) in c.iter().enumerate().skip(from) {
        if *ch == open {
            depth += 1;
        } else if *ch == shut {
            depth -= 1;
            if depth == 0 {
                return n;
            }
        }
    }
    c.len()
}

/// The program's own name.
fn program(w: &str) -> String {
    let n = w.rsplit('/').next().unwrap_or(w).to_lowercase();
    let n = n.strip_suffix(".exe").unwrap_or(&n);
    n.strip_suffix(".cmd").unwrap_or(n).to_string()
}

fn command(all: Vec<Raw>, deep: usize, out: &mut Vec<Word>) {
    let begin = out.len();
    let mut push = |w: &str, at| {
        out.push(Word {
            w: w.trim().into(),
            at,
        })
    };
    let (mut inner, mut words, mut reads) = (Vec::new(), Vec::new(), Vec::new());
    for r in all {
        if r.written {
            push(&r.w, At::Written);
            continue;
        }
        // A command in a command, or a path with a space.
        let more = |c: char| c.is_whitespace() || "(;|&".contains(c);
        let script = super::look::is_script(&r.w);
        // As the program it is a path, whatever is in it.
        if r.quoted && r.w.contains(more) && !(words.is_empty() && script) {
            inner.push(r.w.clone());
        }
        if r.read {
            reads.push(r.w);
            continue;
        }
        words.push(r.w);
    }
    let code = reads_code(words.iter());
    for r in reads {
        push(&r, if code { At::Runs } else { At::Arg });
    }
    let skip = words.iter().take_while(|w| w.contains('=')).count();
    let me = words.get(skip).map(|w| program(w)).unwrap_or_default();
    run(&words, true, &mut push);
    // Only these take a command as a word.
    let tool = TOOLS.contains(&&*me);
    let code = !tool
        && words
            .iter()
            .any(|w| is_runner(w) || BEFORE.contains(&&*program(w)));
    for t in inner {
        let from = out.len();
        line(&t, deep + 1, out);
        for w in out[from..].iter_mut().filter(|_| !code) {
            w.at = match w.at {
                _ if tool => At::Arg,
                At::Runs => At::Plain,
                at => at,
            };
        }
    }
    let hidden = out[begin..].iter().filter(|w| w.at == At::Code);
    let hidden: Vec<String> = hidden.map(|w| w.w.clone()).collect();
    if deep < DEEP {
        hidden.iter().for_each(|h| line(h, deep + 1, out));
    }
}

/// `first`: the first word is a program.
fn run(words: &[String], first: bool, push: &mut impl FnMut(&str, At)) {
    let set = |w: &&String| {
        let name_of = w.split_once('=').map(|w| w.0);
        name_of.is_some_and(|a| a.chars().all(name))
    };
    let skip = words.iter().take_while(set).count();
    // What a variable is set to can be a file as well, or the folder of one.
    for w in &words[..skip] {
        let v = w.split_once('=').map_or("", |w| w.1);
        push(v, At::Plain);
        push(v, At::Dir);
    }
    let Some((p, rest)) = words[skip..].split_first() else {
        return;
    };
    let me = program(p);
    if first {
        push(p, At::Runs);
    }
    let flag = |w: &str| w.starts_with('-') && w.len() > 1;
    if BEFORE.contains(&&*me) || (first && p.starts_with(VAR) && !p.contains('/')) {
        // Its own options, and how long `timeout` waits.
        let mine = |w: &&String| flag(w) || w.starts_with(|c: char| c.is_ascii_digit());
        let own = rest.iter().take_while(mine).count();
        rest[..own].iter().for_each(|w| push(w, At::Plain));
        let mut rest = &rest[own..];
        if matches!(rest.first().map(|w| &**w), Some("run" | "exec" | "x")) {
            rest = &rest[1..];
        }
        if me == "xargs" && reads_code(rest.iter()) {
            push("what xargs is given", At::Unclear);
        }
        // A package from the web is no file of the project's.
        let web = matches!(&*me, "npx" | "bunx" | "pnpx" | "uvx" | "pipx");
        let web = web && rest.first().is_some_and(|w| !w.starts_with('.'));
        let file = rest.first().is_some_and(|w| {
            let end = w.rsplit('/').next().unwrap_or(w);
            super::look::is_script(end)
        });
        return run(rest, !web || file, push);
    }
    if matches!(
        &*me,
        "cd" | "pushd" | "chdir" | "set-location" | "push-location"
    ) {
        let to = rest.iter().filter(|w| !flag(w));
        return to.for_each(|w| push(w, At::Dir));
    }
    if me == "for" {
        // What is done with them comes in another command.
        return rest.iter().for_each(|w| push(w, At::Runs));
    }
    if matches!(
        &*me,
        "tee" | "tee-object" | "out-file" | "set-content" | "add-content"
    ) {
        return rest
            .iter()
            .filter(|w| !flag(w))
            .for_each(|w| push(w, At::Written));
    }
    if me == "run-parts" {
        let all = rest.iter().filter(|w| !flag(w));
        return all.for_each(|w| match w.contains('*') {
            true => push(w, At::Runs),
            false => push(&format!("{w}/*"), At::Runs),
        });
    }
    let sub = rest.iter().find(|w| !flag(w)).map(|w| &**w).unwrap_or("");
    let manager = MANAGERS.contains(&&*me);
    // Its own tests, and the like.
    let tests = matches!(&*me, "bun" | "deno")
        && matches!(
            sub,
            "test" | "lint" | "fmt" | "check" | "install" | "add" | "i"
        )
        || rest.iter().any(|w| w == "--test");
    let runner = RUNNERS.contains(&&*me) && !tests;
    let tool = tests || TOOLS.contains(&&*me) || (manager && !runner);
    if !runner && !tool {
        // Another program can start one that is known.
        let known = |w: &String| w != "." && is_runner(w);
        if let Some(n) = rest.iter().position(known) {
            rest[..n].iter().for_each(|w| push(w, At::Plain));
            return run(&rest[n..], true, push);
        }
    }
    match &*me {
        "make" | "gmake" | "just" | "task" | "rake" => {
            const OWN: [&str; 9] = [
                "Makefile",
                "makefile",
                "GNUmakefile",
                "justfile",
                "Justfile",
                ".justfile",
                "Taskfile.yml",
                "Taskfile.yaml",
                "Rakefile",
            ];
            OWN.iter().for_each(|w| push(w, At::Runs));
        }
        "go" if sub == "run" => {
            let own = rest.iter().filter(|w| !flag(w)).nth(1);
            own.iter().for_each(|w| push(w, At::Runs));
        }
        "find" => {
            let exec = |w: &String| matches!(&**w, "-exec" | "-execdir" | "-ok" | "-okdir");
            if let Some(n) = rest.iter().position(exec) {
                let all: Vec<String> = rest[n + 1..].iter().map(|w| w.replace("{}", "-")).collect();
                if reads_code(all.iter()) {
                    push("what find finds", At::Unclear);
                }
                run(&all, true, push);
            }
        }
        // Settings of git can start programs.
        "git" => {
            for w in rest.windows(2).filter(|w| w[0] == "-c") {
                let low = w[1].to_lowercase();
                let starts = [
                    "hookspath",
                    "command",
                    "editor",
                    "pager",
                    "alias.",
                    "monitor",
                    "helper",
                    "textconv",
                    "driver",
                    "program",
                ];
                if starts.iter().any(|s| low.contains(s)) {
                    push(&format!("what git starts with {}", w[1]), At::Unclear);
                }
            }
        }
        _ => {}
    }
    if manager {
        let dir = |n: usize| n > 0 && DIR_FLAGS.contains(&&*rest[n - 1]);
        let own = rest.iter().enumerate();
        let mut own = own.filter(|(n, w)| !flag(w) && !dir(*n)).map(|w| w.1);
        let sub = own.next().map(String::as_str).unwrap_or_default();
        match sub {
            "run" | "run-script" | "rum" => {
                push(own.next().map_or("*", |w| w), At::Npm);
            }
            "exec" | "x" | "dlx" => {
                let at = rest.iter().position(|w| w == sub).unwrap_or_default();
                return run(&rest[at + 1..], false, push);
            }
            "t" | "tst" => push("test", At::Npm),
            // The project's own scripts are part of this.
            "" | "i" | "in" | "ci" | "cit" | "it" | "install" | "add" | "update" | "up"
            | "rebuild" | "link" | "pack" | "publish" => {
                for s in ["install", "prepare", "prepublish", sub] {
                    push(s, At::Npm);
                }
            }
            sub => push(sub, At::Npm),
        }
    }
    let given = if tool { At::Arg } else { At::Plain };
    let shell = SHELLS.contains(&&*me);
    let power = matches!(&*me, "powershell" | "pwsh");
    let script = matches!(&*me, "awk" | "gawk" | "mawk" | "sed");
    let (mut next, mut done) = (None, !runner);
    for (n, w) in rest.iter().enumerate() {
        let low = w.to_lowercase();
        if let Some(at) = next.take() {
            match decoded(w).filter(|_| at == At::Code) {
                Some(code) => push(&code, At::Code),
                None => push(w, if at == At::Code { At::Runs } else { at }),
            }
        } else if let Some((f, v)) = low.starts_with('-').then(|| w.split_once('=')).flatten() {
            let f = f.to_lowercase();
            let at = match () {
                _ if LONG_FLAGS.contains(&&*f) => At::Runs,
                _ if runner && RUN_FLAGS.contains(&&*f) => At::Runs,
                _ if DIR_FLAGS.contains(&&*f) => At::Dir,
                _ => given,
            };
            push(v, at);
        } else if DIR_FLAGS.contains(&&*low) || w == "-C" {
            next = Some(At::Dir);
        } else if LONG_FLAGS.contains(&&*low) || (script && low == "-f") {
            next = Some(At::Runs);
        } else if shell && !done && matches!(&*low, "-o" | "+o") {
            next = Some(At::Arg);
        } else if power && !done && low.len() > 1 && "-encodedcommand".starts_with(&*low)
            || (power && !done && low == "-ec")
        {
            next = Some(At::Code);
            done = true;
        } else if runner && !done && low == "-m" && me.starts_with("py") {
            let tool = rest
                .get(n + 1)
                .is_some_and(|m| TOOLS.contains(&&*program(m)));
            if tool {
                return run(&rest[n + 1..], false, push);
            }
            next = Some(At::Module);
            done = true;
        } else if runner && !done && CODE_FLAGS.contains(&&*low) {
            if me == "cmd" {
                let more = |w: &&String| w.starts_with('/') && w.len() < 4;
                let skip = n + 1 + rest[n + 1..].iter().take_while(more).count();
                return run(&rest[skip..], true, push);
            }
            // One word. With more in it, it is read as a command of its own.
            next = Some(At::Runs);
            done = true;
        } else if runner && !done && RUN_FLAGS.contains(&&*low) {
            next = Some(At::Runs);
            done = low == "-file";
        } else if flag(w) || (me == "cmd" && w.starts_with('/')) {
            push(w, given);
        } else if !done && w == "run" && matches!(&*me, "bun" | "deno") {
        } else {
            push(w, if done { given } else { At::Runs });
            done = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, at: At) -> Vec<String> {
        let all = words(text).into_iter().filter(|w| w.at == at);
        all.map(|w| w.w.replace(VAR, "$")).collect()
    }

    #[test]
    fn what_is_run_is_found_however_it_is_written() {
        for (text, runs) in [
            ("sh \"$DIR\"/scripts/a.sh", &["sh", "$/scripts/a.sh"][..]),
            ("sh \"${DIR}\"/a.sh x.txt", &["sh", "$/a.sh"]),
            ("sh \"$DIR/my scripts/a.sh\"", &["sh", "$/my scripts/a.sh"]),
            ("cd scripts && sh ./a.sh", &["cd", "sh", "./a.sh"]),
            ("node scripts/lint --fix", &["node", "scripts/lint"]),
            ("node --require ./x.js y.js", &["node", "./x.js", "y.js"]),
            ("A=1 env B=2 ./x >> log.txt", &["env", "./x"]),
            ("cat a.txt | bash -s", &["cat", "a.txt", "bash"]),
            ("bash < a.txt", &["a.txt", "bash"]),
            ("npx tsx tools/a.ts", &["npx", "tools/a.ts"]),
            ("npx -y @acme/db-server --local", &["npx"]),
            ("timeout 10 bash go", &["timeout", "bash", "go"]),
            ("busybox sh go", &["busybox", "sh", "go"]),
            ("flock l bash -eu go", &["bash", "go"]),
            ("bash run", &["bash", "run"]),
            ("bash -o pipefail -c s/go", &["bash", "s/go"]),
            ("awk -f run.txt x", &["awk", "run.txt"]),
            ("python -c \"exec(open('run.txt').read())\"", &["run.txt"]),
            ("find s -name '*.sh' -exec sh {} ;", &["sh"]),
        ] {
            let got = at(text, At::Runs);
            assert!(
                runs.iter().all(|r| got.contains(&r.to_string())),
                "{text}: {got:?}"
            );
        }
        let git = at("sh \"$(git rev-parse --show-toplevel)\"/x.sh", At::Runs);
        assert!(git.contains(&"$/x.sh".into()), "{git:?}");
        let ps = at("powershell -File \"$env:DIR\\scripts\\a.ps1\"", At::Runs);
        assert!(ps.contains(&"$/scripts/a.ps1".into()), "{ps:?}");
        let sh = at("bash -lc \"cd x; node 'a b.js'\"", At::Runs);
        assert!(sh.contains(&"a b.js".into()), "{sh:?}");
        let web = at("npx -y @acme/db-server", At::Runs);
        assert!(!web.contains(&"@acme/db-server".into()));
        // An agent changes these all the time.
        for text in [
            "eslint \"src/**/*.ts\" --fix",
            "npx prettier --write 'src/a.ts'",
            "cargo fmt -- src/a.rs",
            "python -m pytest tests/a.py",
            "node --test tests/a.js",
            "node fmt.js < src/a.ts",
            "cat src/a.ts | node fmt.js",
            "git commit -m 'run src/a.sh'",
        ] {
            let all = words(text).into_iter();
            let bad = all.filter(|w| w.w.contains("/a.") || w.w.contains('*'));
            let bad: Vec<_> = bad.filter(|w| w.at != At::Arg).collect();
            assert!(bad.is_empty(), "{text}: {bad:?}");
        }
        // `& ./s/b.ps1`
        let code = "powershell -NoProfile -enc JgAgAC4ALwBzAC8AYgAuAHAAcwAxAA==";
        assert_eq!(at(code, At::Code), ["& ./s/b.ps1"]);
        assert!(at(code, At::Runs).contains(&"./s/b.ps1".into()));
        for text in ["git -c core.hooksPath=s commit", "find . -exec sh {} ;"] {
            assert_eq!(at(text, At::Unclear).len(), 1, "{text}");
        }
        assert!(at("npm ci", At::Npm).contains(&"install".into()));
        assert_eq!(at("D=s; bash \"$D/go\"", At::Dir), ["s"]);
        assert_eq!(at("python -m tools.a", At::Module), ["tools.a"]);
        assert_eq!(at("npm --prefix app run lint", At::Dir), ["app"]);
        assert_eq!(at("npm run lint -- --fix", At::Npm), ["lint"]);
        assert_eq!(
            at("date >> \"$D\"/hook.log 2>&1", At::Written)[0],
            "$/hook.log"
        );
    }

    #[test]
    fn it_ends_whatever_is_given() {
        for t in [
            "$(",
            "${",
            "`",
            "\"",
            "%",
            "$",
            "a>",
            "((",
            "$($($($($($(x))))))",
        ] {
            words(t);
        }
        words(&"$(".repeat(5000));
        words(&"a.b ".repeat(200_000));
    }
}
