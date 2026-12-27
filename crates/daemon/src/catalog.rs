//! What the message box offers in a project: the agent's models and commands,
//! and the files to mention.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mellifer_core::{Agent, Id, Project, SessionKind};
use mellifer_keep::files::{MAX_NAMES, walk};
use mellifer_protocol::{AgentOptions, CommandInfo, ModelInfo};
use mellifer_runner_codex as codex;

use crate::{Daemon, Error, Result, boxes};

/// Asking codex starts a process, so its answer is kept for a while.
const KEEP: Duration = Duration::from_secs(600);

pub type Cache = BTreeMap<Id, (Instant, AgentOptions)>;

fn model(id: &str, name: &str, about: &str, efforts: &[&str]) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        name: name.into(),
        about: about.into(),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
    }
}

/// claude has no command that lists models. These are its aliases for the
/// latest of each, so they don't go stale.
fn claude_models() -> Vec<ModelInfo> {
    let all = ["low", "medium", "high", "xhigh", "max"];
    vec![
        model("", "Default", "What your claude is set to", &all),
        model("fable", "Claude Fable", "The most capable", &all),
        model(
            "opus",
            "Claude Opus",
            "Best for hard bugs and big refactors",
            &all,
        ),
        model(
            "sonnet",
            "Claude Sonnet",
            "Fast and strong for most work",
            &all,
        ),
        model("haiku", "Claude Haiku", "Quick edits, cheap sweeps", &all),
    ]
}

/// The `description:` in a command's or skill's front matter.
fn description(text: &str) -> String {
    let Some(head) = text
        .trim_start_matches('\u{feff}')
        .strip_prefix("---")
        .and_then(|t| t.split("\n---").next())
    else {
        return String::new();
    };
    head.lines()
        .find_map(|l| l.strip_prefix("description:"))
        .map(|d| d.trim().trim_matches(['"', '\'']).to_string())
        .filter(|d| !matches!(d.as_str(), ">" | "|" | ">-" | "|-"))
        .unwrap_or_default()
}

/// The commands and skills in a `.claude` folder. Only these two
/// subfolders are ever looked at.
fn scan(claude_dir: &Path, out: &mut BTreeMap<String, String>) {
    let read = |p: &Path| description(&std::fs::read_to_string(p).unwrap_or_default());
    let list = |p: PathBuf| std::fs::read_dir(p).into_iter().flatten().flatten();
    for e in list(claude_dir.join("commands")) {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "md")
            && let Some(name) = p.file_stem()
        {
            out.insert(name.to_string_lossy().into_owned(), read(&p));
        }
    }
    for e in list(claude_dir.join("skills")) {
        let p = e.path().join("SKILL.md");
        if p.is_file() {
            out.insert(e.file_name().to_string_lossy().into_owned(), read(&p));
        }
    }
}

/// Commands claude named when it last ran in this project, and what their
/// files say about them.
fn claude_commands(d: &Daemon, project: &Project) -> Result<Vec<CommandInfo>> {
    let mut all: BTreeMap<String, String> = BTreeMap::new();
    if let Some(init) = d.db(|s| s.last_init(project.id))? {
        let v: serde_json::Value = serde_json::from_str(&init).unwrap_or_default();
        for c in v["slash_commands"].as_array().into_iter().flatten() {
            if let Some(c) = c.as_str() {
                all.insert(c.to_string(), String::new());
            }
        }
    }
    if project.box_name.is_none() {
        let dirs = [
            mellifer_sys::user_home(),
            Some(PathBuf::from(&project.path)),
        ];
        for dir in dirs.into_iter().flatten() {
            scan(&dir.join(".claude"), &mut all);
        }
    }
    Ok(all
        .into_iter()
        // Clearing a chat is starting a new one here.
        .filter(|(name, _)| name != "clear")
        .map(|(name, about)| CommandInfo {
            name: format!("/{name}"),
            about,
        })
        .collect())
}

async fn codex_options(d: &Daemon, project: &Project) -> Result<AgentOptions> {
    let kept = {
        let all = d.inner.catalog.lock().unwrap_or_else(|p| p.into_inner());
        all.get(&project.id).cloned()
    };
    if let Some((at, o)) = kept
        && at.elapsed() < KEEP
    {
        return Ok(o);
    }
    let cwd = Path::new(&project.path);
    let c = match &project.box_name {
        None => codex::catalog(&d.inner.cfg.codex_bin, cwd, None).await,
        Some(name) => {
            let host = d.db(|s| s.box_named(name))?;
            boxes::checked(&host)?;
            let r = boxes::remote_for(d, &host, &project.path);
            codex::catalog(&boxes::box_bin(Agent::Codex), cwd, Some(&r)).await
        }
    }
    .map_err(|e| Error::Invalid(e.to_string()))?;
    let default = c.models.iter().find(|m| m.is_default);
    let mut models = vec![ModelInfo {
        id: String::new(),
        name: "Default".into(),
        about: "What your codex is set to".into(),
        efforts: default.map(|m| m.efforts.clone()).unwrap_or_default(),
    }];
    models.extend(c.models.into_iter().map(|m| ModelInfo {
        id: m.id,
        name: m.name,
        about: m.about,
        efforts: m.efforts,
    }));
    let o = AgentOptions {
        models,
        commands: c
            .skills
            .into_iter()
            .map(|s| CommandInfo {
                name: format!("${}", s.name),
                about: s.about,
            })
            .collect(),
    };
    d.inner
        .catalog
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(project.id, (Instant::now(), o.clone()));
    Ok(o)
}

pub async fn options(d: &Daemon, project: Id, kind: SessionKind) -> Result<AgentOptions> {
    let project = d.db(|s| s.project(project))?;
    match kind {
        SessionKind::Claude => Ok(AgentOptions {
            models: claude_models(),
            commands: claude_commands(d, &project)?,
        }),
        SessionKind::Codex => codex_options(d, &project).await,
        SessionKind::Terminal => Err(Error::Invalid("a terminal has no models".into())),
        SessionKind::Other(_) => {
            let a = crate::agents::of_chat(d, kind)?;
            crate::agents::options(d, &a, project.box_name.as_deref())
        }
    }
}

pub(crate) const LS: [&str; 7] = [
    "-c",
    "core.fsmonitor=false",
    "ls-files",
    "-z",
    "--cached",
    "--others",
    "--exclude-standard",
];

/// The names in a list with `\0` after each, as the message box offers them.
pub(crate) fn names(out: &str) -> Vec<String> {
    let mut v: Vec<String> = out
        .split('\0')
        .take(MAX_NAMES)
        // A line break can't be mentioned in a message.
        .filter(|p| !p.is_empty() && !p.contains(char::is_control))
        .map(str::to_string)
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The project's files, relative to its folder, `/`-separated.
pub async fn files(d: &Daemon, project: Id) -> Result<Vec<String>> {
    let project = d.db(|s| s.project(project))?;
    if project.box_name.is_some() {
        return crate::box_files::names(d, &project).await;
    }
    let root = PathBuf::from(&project.path);
    tokio::task::spawn_blocking(move || {
        let mut git = std::process::Command::new("git");
        git.args(LS).current_dir(&root);
        let out = mellifer_sys::quiet(&mut git).output();
        match out {
            Ok(o) if o.status.success() => names(&String::from_utf8_lossy(&o.stdout)),
            _ => walk(&root),
        }
    })
    .await
    .map_err(|e| Error::Invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_come_from_the_front_matter() {
        assert_eq!(
            description("---\nname: x\ndescription: \"Do it\"\n---\nbody"),
            "Do it"
        );
        assert_eq!(description("---\r\ndescription: Hi\r\n---\r\n"), "Hi");
        assert_eq!(description("---\ndescription: >\n  folded\n---\n"), "");
        assert_eq!(description("no front matter\ndescription: x"), "");
    }

    #[test]
    fn finds_commands_and_skills() {
        let t = tempfile::tempdir().unwrap();
        let put = |p: &str, s: &str| {
            let p = t.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        put("commands/ship.md", "---\ndescription: Ship it\n---\n");
        put("commands/notes.txt", "");
        put("skills/pdf/SKILL.md", "---\ndescription: PDFs\n---\n");
        put("skills/empty/readme.md", "");
        let mut m = BTreeMap::new();
        scan(t.path(), &mut m);
        let m: Vec<_> = m.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(m, [("pdf", "PDFs"), ("ship", "Ship it")]);
    }

    #[test]
    fn names_that_can_be_mentioned() {
        assert_eq!(names("b\0a\0b\0c\nd\0"), ["a", "b"]);
    }
}
