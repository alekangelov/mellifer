//! What the user's codex offers: its models and skills, asked of
//! `codex app-server` itself so the list is right for their account and
//! version.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use mellifer_runner_acp::wire;
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::{Error, Remote, Result};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub about: String,
    pub is_default: bool,
    /// Lowest first.
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Skill {
    pub name: String,
    pub about: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    pub models: Vec<Model>,
    pub skills: Vec<Skill>,
}

const TIMEOUT: Duration = Duration::from_secs(20);

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn models(result: &Value) -> Vec<Model> {
    let all = result["data"].as_array().into_iter().flatten();
    all.filter(|m| m["hidden"] != true && m["model"].is_string())
        .map(|m| Model {
            id: text(&m["model"]),
            name: text(&m["displayName"]),
            about: text(&m["description"]),
            is_default: m["isDefault"] == true,
            efforts: m["supportedReasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| Some(e["reasoningEffort"].as_str()?.to_string()))
                .collect(),
        })
        .collect()
}

fn skills(result: &Value) -> Vec<Skill> {
    let mut out: Vec<Skill> = result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["skills"].as_array().into_iter().flatten())
        .filter(|s| s["enabled"] != false && s["name"].is_string())
        .map(|s| Skill {
            name: text(&s["name"]),
            about: text(match &s["shortDescription"] {
                Value::String(_) => &s["shortDescription"],
                _ => &s["description"],
            }),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Ask codex for its models and the skills it sees in `cwd`.
pub async fn catalog(bin: &Path, cwd: &Path, remote: Option<&Remote>) -> Result<Catalog> {
    let mut first = Vec::new();
    let (program, args, dir) = match remote {
        None => {
            let p = mellifer_sys::program::program(bin)?;
            first = p.first;
            (p.bin, vec!["app-server".to_string()], cwd)
        }
        Some(r) => {
            // A short question: nothing to keep running for it.
            let plain = Remote {
                link: None,
                ..r.clone()
            };
            let (p, a) = plain.launch(&bin.to_string_lossy(), &["app-server".into()]);
            (p, a, Path::new("/"))
        }
    };
    let mut cmd = Command::new(&program);
    cmd.args(first)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(false);
    mellifer_sys::isolate(cmd.as_std_mut());
    let mut child = cmd.spawn().map_err(|source| {
        let bin = program.display().to_string();
        match source.kind() {
            std::io::ErrorKind::NotFound if remote.is_none() => Error::NotInstalled { bin },
            _ => Error::Spawn { bin, source },
        }
    })?;
    let pid = child.id().unwrap_or_default();
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let lines = BufReader::new(child.stdout.take().expect("stdout is piped"));
    let mut lines = wire::Lines::new(lines, wire::MAX_LINE);
    let ask = async {
        let mut out = Catalog::default();
        let hello = json!({"id": 0, "method": "initialize", "params": {"clientInfo": {
            "name": "mellifer", "title": "Mellifer", "version": env!("CARGO_PKG_VERSION"),
        }}});
        stdin.write_all(format!("{hello}\n").as_bytes()).await?;
        let mut left = 2;
        while left > 0 {
            let Some(line) = lines.next().await? else {
                break;
            };
            // On a box the wrapper's pid line comes first.
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["method"].is_string() {
                continue;
            }
            match v["id"].as_i64() {
                Some(0) => {
                    for m in [
                        json!({"method": "initialized", "params": {}}),
                        json!({"id": 1, "method": "model/list", "params": {}}),
                        json!({"id": 2, "method": "skills/list", "params": {"cwds": [cwd]}}),
                    ] {
                        stdin.write_all(format!("{m}\n").as_bytes()).await?;
                    }
                }
                Some(1) => {
                    out.models = models(&v["result"]);
                    left -= 1;
                }
                Some(2) => {
                    out.skills = skills(&v["result"]);
                    left -= 1;
                }
                _ => {}
            }
        }
        Ok::<_, std::io::Error>(out)
    };
    let r = tokio::time::timeout(TIMEOUT, ask).await;
    // The server exits when its stdin closes; if not, SIGINT.
    drop(stdin);
    if tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .is_err()
    {
        let _ = mellifer_sys::interrupt_group(pid);
    }
    match r {
        Ok(r) => Ok(r?),
        Err(_) => Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "codex did not list its models in time",
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shapes from codex-cli 0.179.0.
    #[test]
    fn reads_models_and_skills() {
        let m = models(&json!({"data": [
            {"model": "a", "displayName": "A", "description": "best", "isDefault": true, "hidden": false,
             "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "high"}]},
            {"model": "b", "hidden": true},
        ]}));
        assert_eq!(m.len(), 1);
        assert!(m[0].is_default);
        assert_eq!(m[0].efforts, ["low", "high"]);
        let s = skills(&json!({"data": [{"cwd": "/w", "errors": [], "skills": [
            {"name": "z", "description": "long", "shortDescription": "short", "enabled": true},
            {"name": "a", "description": "d", "shortDescription": null, "enabled": true},
            {"name": "off", "description": "d", "enabled": false},
        ]}]}));
        let s: Vec<_> = s
            .iter()
            .map(|s| (s.name.as_str(), s.about.as_str()))
            .collect();
        assert_eq!(s, [("a", "d"), ("z", "short")]);
    }
}
