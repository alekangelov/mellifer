//! Commands a project's own files offer: package.json scripts, make and just
//! targets, cargo. They come from a repository, so nothing here runs by
//! itself: the user sees the line and what is behind it, and agrees.

use sha2::{Digest, Sha256};

use crate::library::ProjectCommand;
use crate::remote::printable;

/// One tool: the files it takes its commands from, the first one there is
/// used, and those that change what these do when they are there.
struct Tool {
    main: &'static [&'static str],
    with: &'static [&'static str],
}

const NPM: Tool = Tool {
    main: &["package.json"],
    // They choose the shell, or the package manager's own program.
    with: &[".npmrc", ".yarnrc.yml", ".yarnrc", "bunfig.toml"],
};
const JUST: Tool = Tool {
    main: &["justfile", "Justfile", ".justfile"],
    with: &[".env"],
};
const MAKE: Tool = Tool {
    main: &["GNUmakefile", "makefile", "Makefile"],
    with: &[],
};
const CARGO: Tool = Tool {
    main: &["Cargo.toml"],
    with: &[
        ".cargo/config",
        ".cargo/config.toml",
        "rust-toolchain",
        "rust-toolchain.toml",
    ],
};
const COMPOSE: Tool = Tool {
    main: &[
        "compose.yaml",
        "compose.yml",
        "docker-compose.yml",
        "docker-compose.yaml",
    ],
    with: &[
        "compose.override.yml",
        "compose.override.yaml",
        "docker-compose.override.yml",
        "docker-compose.override.yaml",
        // It can name other files, and fills in the variables.
        ".env",
    ],
};

/// Every file that is looked at.
pub fn files() -> Vec<&'static str> {
    let mut out: Vec<&str> = Vec::new();
    for t in [NPM, JUST, MAKE, CARGO, COMPOSE] {
        for f in t.main.iter().chain(t.with) {
            if !out.contains(f) {
                out.push(f);
            }
        }
    }
    out
}

/// Those that say which package manager is used.
pub const LOCKS: [(&str, &str); 5] = [
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
    ("package-lock.json", "npm"),
];
/// The most of a file that is read. Of a longer one nothing is offered: what
/// changes further down would go unnoticed.
pub const MAX_FILE: usize = 200_000;
const MOST: usize = 60;
const SHOWN: usize = 600;

/// A name from a file goes on a command line, so it must be only a name.
fn plain(name: &str) -> bool {
    name.len() <= 60
        && name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:/".contains(c))
}

fn command(from: &str, name: &str, command: String, runs: &str) -> ProjectCommand {
    ProjectCommand {
        name: name.to_string(),
        command,
        from: Some(from.to_string()),
        runs: Some(printable(&runs.replace('\n', "; "), SHOWN)).filter(|r| !r.is_empty()),
        seal: None,
    }
}

fn seal(all: &str) -> Option<String> {
    let sum = Sha256::digest(all.as_bytes());
    Some(sum.iter().map(|b| format!("{b:02x}")).collect())
}

/// `name: …` lines with the indented lines under each.
fn recipes(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            if open
                && let Some((_, body)) = out.last_mut()
                && !line.trim().is_empty()
            {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(line.trim());
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        open = false;
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        // `X := y` sets a variable; a recipe with arguments needs them.
        if !rest.starts_with('=') && plain(name.trim_end()) {
            out.push((name.trim_end().to_string(), String::new()));
            open = true;
        }
    }
    out
}

/// What a project offers. `read` gives the text of one of [`files`], if it is
/// there; `manager` runs package.json's scripts.
pub fn commands(read: impl Fn(&str) -> Option<String>, manager: &str) -> Vec<ProjectCommand> {
    [NPM, JUST, MAKE, CARGO, COMPOSE]
        .iter()
        .flat_map(|t| offered(t, &read, manager).unwrap_or_default())
        .collect()
}

fn offered(
    tool: &Tool,
    read: &impl Fn(&str) -> Option<String>,
    manager: &str,
) -> Option<Vec<ProjectCommand>> {
    let (mut file, text) = tool.main.iter().find_map(|f| Some((*f, read(f)?)))?;
    // Where case doesn't matter these are one file. It has its usual name.
    if file == "makefile" && read("Makefile").as_ref() == Some(&text) {
        file = "Makefile";
    }
    let with: Vec<(&str, String)> = tool
        .with
        .iter()
        .filter_map(|f| Some((*f, read(f)?)))
        .collect();
    if with.iter().any(|(_, t)| t.len() >= MAX_FILE) || text.len() >= MAX_FILE {
        return None;
    }
    let seal = |main: &str| {
        let mut all = main.to_string();
        for (f, t) in &with {
            // The lengths say where each begins.
            all.push_str(&format!("\0{f}\0{}\0{t}", t.len()));
        }
        seal(&all)
    };
    let mut out = Vec::new();
    match file {
        "package.json" => {
            let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
            let all = &v["scripts"];
            // One script may call another, so they are sealed together.
            let sealed = seal(&all.to_string());
            for (name, body) in all.as_object().into_iter().flatten() {
                let Some(body) = body.as_str().filter(|_| plain(name)) else {
                    continue;
                };
                // npm runs these two along with it.
                let (pre, post) = (format!("pre{name}"), format!("post{name}"));
                let runs: Vec<&str> = [all[&pre].as_str(), Some(body), all[&post].as_str()]
                    .into_iter()
                    .flatten()
                    .collect();
                let line = format!("{manager} run {name}");
                out.push(ProjectCommand {
                    seal: sealed.clone(),
                    ..command(file, name, line, &runs.join("\n"))
                });
            }
        }
        "Cargo.toml" => {
            let runs = "Builds this folder and runs its build scripts";
            let mut add = |name: &str| {
                out.push(ProjectCommand {
                    seal: seal(&text),
                    ..command(file, name, format!("cargo {name}"), runs)
                });
            };
            if text.contains("[package]") {
                add("run");
            }
            add("test");
        }
        _ if tool.main == COMPOSE.main => {
            let mut used = vec![file];
            used.extend(with.iter().map(|(f, _)| *f));
            let runs = format!("Starts the services in {}", used.join(", "));
            out.push(ProjectCommand {
                seal: seal(&text),
                ..command(file, "compose", "docker compose up".into(), &runs)
            });
        }
        _ => {
            let just = tool.main == JUST.main;
            let tool = if just { "just" } else { "make" };
            for (name, body) in recipes(&text) {
                if !name.contains(['.', '/']) {
                    // It may need other targets and variables.
                    out.push(ProjectCommand {
                        seal: seal(&text),
                        ..command(file, &name, format!("{tool} {name}"), &body)
                    });
                }
            }
        }
    }
    out.truncate(MOST);
    Some(out)
}

/// Has what `c` runs changed since the user agreed to it? `found` is what the
/// files offer now.
pub fn changed(c: &ProjectCommand, found: &[ProjectCommand]) -> bool {
    c.from.is_some()
        && !found
            .iter()
            .any(|f| f.command == c.command && f.runs == c.runs && f.seal == c.seal)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a project with these files offers.
    fn project(files: &[(&str, &str)]) -> Vec<ProjectCommand> {
        let read = |f: &str| {
            let it = files.iter().find(|(n, _)| *n == f)?;
            Some(it.1.to_string())
        };
        super::commands(read, "npm")
    }

    fn commands(file: &str, text: &str, manager: &str) -> Vec<ProjectCommand> {
        super::commands(|f| (f == file).then(|| text.to_string()), manager)
    }

    #[test]
    fn a_file_that_is_used_instead_or_as_well_is_noticed() {
        let make = "a:\n\tx\n";
        // What was there, what is changed or added, and whether it matters.
        let cases = [
            ("Makefile", make, "makefile", "a:\n\ty\n", true),
            ("Makefile", make, "GNUmakefile", "a:\n\ty\n", true),
            ("Makefile", make, "GNUmakefile", "a:\n\tx\nX := 1\n", true),
            ("GNUmakefile", make, "Makefile", "a:\n\ty\n", false),
            ("Makefile", make, "makefile", make, false),
            ("justfile", make, ".env", "A=1", true),
            ("compose.yml", "a", "compose.yml", "b", true),
            ("compose.yml", "a", "compose.yaml", "a2", true),
            ("docker-compose.yml", "a", "compose.yaml", "b", true),
            ("docker-compose.yml", "a", "compose.yml", "b", true),
            ("compose.yaml", "a", "docker-compose.yml", "b", false),
            ("compose.yaml", "a", "compose.override.yaml", "b", true),
            (
                "docker-compose.yml",
                "a",
                "docker-compose.override.yml",
                "b",
                true,
            ),
            ("docker-compose.yml", "a", ".env", "COMPOSE_FILE=b", true),
            ("Cargo.toml", "[package]", "Cargo.toml", "[package] ", true),
            ("Cargo.toml", "[package]", ".cargo/config.toml", "b", true),
            (
                "package.json",
                r#"{"scripts":{"a":"x"}}"#,
                ".npmrc",
                "b",
                true,
            ),
            (
                "package.json",
                r#"{"scripts":{"a":"x"}}"#,
                "Makefile",
                make,
                false,
            ),
        ];
        for (file, text, other, new, matters) in cases {
            let was = project(&[(file, text)]);
            // The new one first: it replaces a file with the same name.
            let now = project(&[(other, new), (file, text)]);
            assert!(!was.is_empty() && !changed(&was[0], &was));
            assert_eq!(changed(&was[0], &now), matters, "{file} and {other}");
        }
        let long = "#".repeat(MAX_FILE);
        assert!(project(&[("Makefile", make), ("GNUmakefile", &long)]).is_empty());
        assert!(project(&[("compose.yaml", "a"), (".env", &long)]).is_empty());
    }

    #[test]
    fn scripts_are_found_and_names_are_only_names() {
        let t = r#"{"scripts": {"dev": "vite --host", "x; rm -rf ~": "x", "--y": "z",
            "test:e2e": "playwright\u001b[2J test"}}"#;
        let c = commands("package.json", t, "pnpm");
        let all: Vec<_> = c.iter().map(|c| c.command.as_str()).collect();
        assert_eq!(all, ["pnpm run dev", "pnpm run test:e2e"]);
        assert_eq!(c[0].runs.as_deref(), Some("vite --host"));
        assert_eq!(c[1].runs.as_deref(), Some("playwright[2J test"));
        assert!(commands("package.json", "{", "npm").is_empty());
    }

    #[test]
    fn make_targets_with_what_they_run() {
        let t = "CC := gcc\n.PHONY: a\nbuild: x.o\n\tcc x\n\tld\n\nout/x.o: x\n\tcc\n$(X): y\n";
        let c = commands("Makefile", t, "");
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].command, "make build");
        assert_eq!(c[0].runs.as_deref(), Some("cc x; ld"));
        let j = commands("justfile", "serve:\n  npm start\nadd name:\n  x\n", "");
        assert_eq!(j.len(), 1);
    }

    #[test]
    fn a_script_that_says_something_else_is_noticed() {
        let now = commands("package.json", r#"{"scripts": {"dev": "vite"}}"#, "npm");
        assert!(!changed(&now[0], &now));
        let was = ProjectCommand {
            runs: Some("next".into()),
            ..now[0].clone()
        };
        assert!(changed(&was, &now));
        assert!(changed(&now[0], &[]));
        let mine = ProjectCommand {
            from: None,
            ..was.clone()
        };
        assert!(!changed(&mine, &now), "the user wrote that one");
    }

    #[test]
    fn what_runs_along_with_it_counts_too() {
        let npm = |t: &str| commands("package.json", t, "npm");
        let was = npm(r#"{"version": "1", "scripts": {"test": "x"}}"#);
        assert!(!changed(
            &was[0],
            &npm(r#"{"version": "2", "scripts": {"test": "x"}}"#)
        ));
        let now = npm(r#"{"scripts": {"pretest": "y", "test": "x"}}"#);
        let test = now.iter().find(|c| c.name == "test").unwrap();
        assert_eq!(test.runs.as_deref(), Some("y; x"));
        assert!(changed(&was[0], &now));
        let make = |t: &str| commands("Makefile", t, "");
        let was = make("X := a\nbuild: dep\n\t$(X)\ndep:\n\tb\n");
        let now = make("X := a\nbuild: dep\n\t$(X)\ndep:\n\tc\n");
        assert_eq!(was[0].runs, now[0].runs);
        assert!(changed(&was[0], &now));
        // Past what is shown, and past what is read.
        let long = |end: &str| {
            npm(&format!(
                r#"{{"scripts": {{"a": "{}{end}"}}}}"#,
                "x".repeat(900)
            ))
        };
        assert!(changed(&long("1")[0], &long("2")));
        assert!(make(&"#".repeat(MAX_FILE)).is_empty());
    }
}
