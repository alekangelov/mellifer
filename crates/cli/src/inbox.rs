//! `mellifer inbox`: what needs you, and the command to run for each.

use std::collections::BTreeMap;
use std::fmt::Write;

use mellifer_core::attention::{
    Group, Item, NextStep, attention, clean_line, with_chats, with_questions,
};
use mellifer_protocol::{CrewView, StatusInfo};
use serde_json::{Value, json};

use crate::{Res, span};

pub const HELP: &str = "\
Each goal is listed once, under its most important reason, and each chat whose
last answer nobody has looked at: blocked work first, then finished work to
review, then notes. Oldest first within each. Opening a chat in the app takes it
off the list.

Limits:
  The daemon only reports goals that finished or failed in the last 24 hours,
  so a larger --days cannot bring back older ones. Open goals (paused, or with
  a stopped run) are always listed.
  Mellifer doesn't know whether a PR is a draft or already merged.
  The amount in a suggested `mellifer budget` command is only a suggestion.

JSON (--json) is an array in the same order, [] when nothing needs you:
  group        blocked | review | info
  kind         goal_failed | budget_reached | goal_paused | run_stopped |
               pr_ready | branch_ready | permission_denials |
               chat_asks | chat_failed | chat_done
  crew         crew name, or null
  goal_id      goal number, or null
  goal         the goal's text, one line, or null
  chat_id      chat number, or null
  chat         the chat's name, or null
  project      the chat's project, or null
  reason       why it is listed, one line
  age_seconds  how long it has needed you
  url          the PR, or null
  command      the suggested next command, or null";

/// The inbox for the crews and chats in a status reply, or only for `crew`.
pub fn items(st: &StatusInfo, crew: Option<&str>, now: i64, days: u32) -> Res<Vec<Item>> {
    let crews = &st.status.crews;
    if let Some(name) = crew
        && !crews.iter().any(|c| c.crew.name == name)
    {
        return Err(format!("no crew named {name:?}; see: mellifer crew list").into());
    }
    let shown = || {
        crews
            .iter()
            .filter(|c| crew.is_none_or(|name| c.crew.name == name))
    };
    let names: BTreeMap<_, _> = shown().map(|c| (c.crew.id, c.crew.name.clone())).collect();
    let goals = || shown().flat_map(|c| &c.goals);
    let items = attention(
        goals().map(|g| &g.goal),
        goals().flat_map(|g| &g.runs),
        &names,
        now,
        days,
    );
    if crew.is_some() {
        return Ok(items);
    }
    let chat = |id| {
        st.projects.iter().find_map(|p| {
            let s = p.sessions.iter().find(|s| s.id == id)?;
            Some((&p.project, s))
        })
    };
    let items = with_chats(items, &st.unread, chat, now);
    Ok(with_questions(items, &st.questions, chat, now))
}

/// Goal numbers go without `#`: a shell reads `resume #3` as a comment after
/// `resume`, which would resume every goal.
fn command(i: &Item, crews: &[CrewView]) -> Option<String> {
    Some(match &i.next {
        NextStep::AllowStart { .. } => "mellifer allow".into(),
        NextStep::Resume { goal_id } => format!("mellifer resume {goal_id}"),
        NextStep::RaiseBudget { goal_id, usd } => format!("mellifer budget {goal_id} {usd:.0}"),
        NextStep::OpenPr { url } => format!("open {url}"),
        NextStep::ReviewBranch { branch } => {
            let repo = crews
                .iter()
                .find(|c| Some(c.crew.id) == i.crew_id)
                .map(|c| {
                    let path = clean_line(&c.crew.repo.to_string_lossy());
                    format!(" -C {}", quote(&path))
                })
                .unwrap_or_default();
            format!("git{repo} diff {}", quote(&format!("HEAD...{branch}")))
        }
        NextStep::ReadLogs { run_id } => format!("mellifer logs {run_id}"),
        // Chats are read in the app.
        NextStep::ReadChat { .. } => return None,
    })
}

/// `s` as one shell word.
fn quote(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-".contains(c);
    if !s.is_empty() && s.chars().all(plain) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

pub fn text(items: &[Item], crews: &[CrewView]) -> String {
    if items.is_empty() {
        return "Nothing needs you.\n".into();
    }
    let mut out = String::new();
    let mut group = None;
    for i in items {
        let g = i.kind.group();
        if group != Some(g) {
            let gap = if group.is_some() { "\n" } else { "" };
            let title = match g {
                Group::Blocked => "Blocked",
                Group::Review => "To review",
                Group::Info => "For your information",
            };
            let _ = writeln!(out, "{gap}{title}");
            group = Some(g);
        }
        let n = match i.chat_id {
            Some(_) => "chat".to_string(),
            None => format!("#{}", i.goal_id),
        };
        let _ = writeln!(
            out,
            "  {n} {} · {} · {}",
            i.place,
            span(i.age_secs),
            crate::short(&i.title, 70),
        );
        if !i.reason.is_empty() {
            let _ = writeln!(out, "     {}", i.reason);
        }
        let _ = match command(i, crews) {
            Some(c) => writeln!(out, "     → {c}"),
            None => writeln!(out, "     → open it in the app"),
        };
    }
    out
}

pub fn json(items: &[Item], crews: &[CrewView]) -> Value {
    items
        .iter()
        .map(|i| {
            json!({
                "group": match i.kind.group() {
                    Group::Blocked => "blocked",
                    Group::Review => "review",
                    Group::Info => "info",
                },
                "kind": i.kind.as_str(),
                "crew": i.crew_id.map(|_| &i.place),
                "goal_id": i.crew_id.map(|_| i.goal_id),
                "goal": i.crew_id.map(|_| &i.title),
                "chat_id": i.chat_id,
                "chat": i.chat_id.map(|_| &i.title),
                "project": i.chat_id.map(|_| &i.place),
                "reason": i.reason,
                "age_seconds": i.age_secs,
                "url": match &i.next {
                    NextStep::OpenPr { url } => Some(url),
                    _ => None,
                },
                "command": command(i, crews),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Cmd};
    use clap::{CommandFactory, Parser};

    const NOW: i64 = 1_000_000;

    /// A status as the daemon sends it: the crew `web` with one goal of each
    /// group, `api` with a paused goal, and a chat with a question.
    fn status() -> StatusInfo {
        let crew = |id: i64, name: &str, repo: &str| {
            json!({"id": id, "name": name, "repo": repo, "test_cmd": null,
                "checkin_minutes": 240, "max_parallel": 2, "default_budget_usd": 5.0,
                "model": null, "created_at": 0})
        };
        let goal = |id: i64, crew_id: i64, status: &str, note: Value| {
            json!({"id": id, "crew_id": crew_id, "text": format!("Goal\n{id}"),
                "done_when": null, "budget_usd": 5.0, "spent_usd": 5.5, "status": status,
                "plan_summary": null, "branch": null, "pr_url": null, "note": note,
                "created_at": 0, "updated_at": NOW - 7200})
        };
        let mut pr = goal(1, 1, "done", Value::Null);
        pr["pr_url"] = json!("https://github.com/a/b/pull/9");
        let mut branch = goal(2, 1, "done", json!("no `gh`\nfound"));
        branch["branch"] = json!("mellifer/goal-2-x");
        let run = json!({"id": 12, "crew_id": 1, "goal_id": 4, "kind": "worker",
            "agent": "claude", "title": "tests", "prompt": "", "status": "succeeded",
            "session_id": null, "worktree": null, "branch": null, "cost_usd": 0.1,
            "result_text": null, "denials": [{"tool_name": "Bash"}], "error": null,
            "attempt": 1, "created_at": 0, "started_at": 0, "finished_at": NOW - 60});
        let crews = json!([
            {"crew": crew(1, "web", "/src/my web"), "goals": [
                {"goal": goal(4, 1, "running", Value::Null), "runs": [run]},
                {"goal": goal(3, 1, "failed", json!("\u{1b}[31mtests\u{1b}[0m broke")), "runs": []},
                {"goal": branch, "runs": []},
                {"goal": pr, "runs": []}]},
            {"crew": crew(2, "api", "/src/api"), "goals": [
                {"goal": goal(5, 2, "paused", json!("budget reached")), "runs": []}]}
        ]);
        serde_json::from_value(json!({
            "version": "x", "pid": 1, "hostname": "pc", "running": 0, "queued": 0,
            "needs_you": 0, "today_usd": 0.0, "keeping_awake": false, "crews": crews,
            "projects": [{"id": 1, "name": "shop", "path": "/shop", "sessions": [
                {"id": 7, "project_id": 1, "kind": "claude", "title": "fix login",
                 "state": "idle", "created_at": 0, "updated_at": 0}]}],
            "unread": [{"id": 1, "session_id": 7, "at": NOW - 30, "how": "asks",
                "text": "Commit it?"}],
        }))
        .unwrap()
    }

    #[test]
    fn arguments() {
        let parse = |args: &[&str]| {
            let all = ["mellifer", "inbox"].iter().chain(args);
            match Cli::try_parse_from(all).map(|c| c.cmd) {
                Ok(Cmd::Inbox { crew, days, json }) => Some((crew, days, json)),
                Ok(_) => panic!("wrong command"),
                Err(_) => None,
            }
        };
        assert_eq!(parse(&[]), Some((None, 7, false)));
        assert_eq!(
            parse(&["--crew", "web", "--days", "2", "--json"]),
            Some((Some("web".into()), 2, true))
        );
        for bad in ["0", "-1", "x", "99999999999"] {
            assert_eq!(parse(&["--days", bad]), None, "{bad}");
        }
        assert_eq!(parse(&["web"]), None);
    }

    #[test]
    fn plain_output() {
        let st = status();
        let items = items(&st, None, NOW, 7).unwrap();
        assert_eq!(
            text(&items, &st.status.crews),
            "\
Blocked
  #3 web · 2h · Goal 3
     failed: tests broke
     → mellifer resume 3
  #5 api · 2h · Goal 5
     budget reached: $5.50 spent of $5.00
     → mellifer budget 5 9
  chat shop · 30s · fix login
     Commit it?
     → open it in the app

To review
  #1 web · 2h · Goal 1
     PR ready for review: https://github.com/a/b/pull/9
     → open https://github.com/a/b/pull/9
  #2 web · 2h · Goal 2
     branch mellifer/goal-2-x is ready, no PR: no `gh` found
     → git -C '/src/my web' diff HEAD...mellifer/goal-2-x

For your information
  #4 web · 1m · Goal 4
     run 12 succeeded with 1 permission denial: tests
     → mellifer logs 12
"
        );
    }

    #[test]
    fn empty_output() {
        let mut st = status();
        st.status.crews[1].goals.clear();
        let items = items(&st, Some("api"), NOW, 7).unwrap();
        assert_eq!(text(&items, &st.status.crews), "Nothing needs you.\n");
        assert_eq!(json(&items, &st.status.crews), json!([]));
    }

    #[test]
    fn crew_filter() {
        let st = status();
        let ids = |crew| {
            let items = items(&st, crew, NOW, 7).unwrap();
            items.iter().map(|i| i.goal_id).collect::<Vec<_>>()
        };
        assert_eq!(ids(Some("api")), [5]);
        assert_eq!(ids(Some("web")), [3, 1, 2, 4]);
        let e = items(&st, Some("nope"), NOW, 7).unwrap_err();
        assert!(e.to_string().contains("no crew named \"nope\""));
    }

    #[test]
    fn json_shape() {
        let st = status();
        let v = json(&items(&st, None, NOW, 7).unwrap(), &st.status.crews);
        assert_eq!(v.as_array().unwrap().len(), 6);
        assert_eq!(
            (&v[2]["chat_id"], &v[2]["project"]),
            (&json!(7), &json!("shop"))
        );
        assert_eq!(
            (&v[2]["crew"], &v[2]["command"]),
            (&Value::Null, &Value::Null)
        );
        assert_eq!(
            v[0],
            json!({"group": "blocked", "kind": "goal_failed", "crew": "web", "goal_id": 3,
                "goal": "Goal 3", "chat_id": null, "chat": null, "project": null, "reason": "failed: tests broke", "age_seconds": 7200,
                "url": null, "command": "mellifer resume 3"})
        );
        assert_eq!(v[3]["url"], "https://github.com/a/b/pull/9");
        // Every field and value is documented in the help.
        let mut cmd = Cli::command();
        let help = cmd
            .find_subcommand_mut("inbox")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(help.contains("last 24 hours"), "{help}");
        for i in v.as_array().unwrap() {
            for key in i.as_object().unwrap().keys() {
                assert!(help.contains(&format!("\n  {key} ")), "{key}");
            }
            for key in ["group", "kind"] {
                assert!(help.contains(i[key].as_str().unwrap()), "{key}");
            }
        }
    }

    #[test]
    fn shell_words() {
        assert_eq!(quote("/src/web"), "/src/web");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("$(id)'x"), r"'$(id)'\''x'");
        assert_eq!(quote(""), "''");
    }
}
