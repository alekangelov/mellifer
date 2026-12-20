//! Finish a goal: merge its task branches into one goal branch, run the
//! crew's test command as proof, push, and open a PR with the user's own `gh`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use mellifer_core::{
    Author, Crew, Goal, GoalStatus, Id, Run, RunKind, RunStatus, goal_branch, usd,
};

use crate::{Daemon, Result};

const TEST_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const TAIL_LINES: usize = 60;

/// Output of one command.
#[derive(Debug, Clone, Default)]
pub struct Cmd {
    pub ok: bool,
    pub out: String,
}

async fn run(dir: &Path, prog: &Path, args: &[&str], timeout: Duration) -> Cmd {
    let mut c = tokio::process::Command::new(prog);
    c.args(args).current_dir(dir);
    run_cmd(c, prog, timeout).await
}

/// Environment variables the proof command may see. Everything else the
/// daemon inherited (tokens, keys, agent settings) is left out.
const TEST_ENV: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TERM", "TMPDIR",
];

/// macOS sandbox profile for the proof command: no network except
/// loopback; writes only inside the goal worktree (never its `.git` file),
/// temp dirs and /dev; no reads of credential stores under HOME (the test
/// output is published in the PR body).
/// Paths come in as parameters, never spliced into the profile text.
/// Keep the network rules as they are: putting several filters in one
/// `(allow network* …)` rule let outbound connections through on macOS 26.
const TEST_SANDBOX: &str = r#"(version 1)
(allow default)
(deny network*)
(allow network-outbound (remote ip "localhost:*"))
(allow network-bind network-inbound (local ip "localhost:*"))
(deny file-write*)
(allow file-write*
  (subpath (param "WT"))
  (subpath (param "TMP"))
  (subpath "/private/tmp")
  (subpath "/private/var/folders")
  (subpath "/dev"))
(deny file-write* (literal (string-append (param "WT") "/.git")))
(deny file-read* file-write*
  (subpath (string-append (param "HOME") "/.ssh"))
  (subpath (string-append (param "HOME") "/.gnupg"))
  (subpath (string-append (param "HOME") "/.aws"))
  (subpath (string-append (param "HOME") "/.azure"))
  (subpath (string-append (param "HOME") "/.kube"))
  (subpath (string-append (param "HOME") "/.docker"))
  (subpath (string-append (param "HOME") "/.config"))
  (subpath (string-append (param "HOME") "/.mellifer"))
  (subpath (string-append (param "HOME") "/.claude"))
  (subpath (string-append (param "HOME") "/.codex"))
  (subpath (string-append (param "HOME") "/Library/Keychains"))
  (subpath (string-append (param "HOME") "/Library/Application Support"))
  (literal (string-append (param "HOME") "/.gitconfig"))
  (literal (string-append (param "HOME") "/.claude.json"))
  (literal (string-append (param "HOME") "/.netrc"))
  (literal (string-append (param "HOME") "/.npmrc"))
  (literal (string-append (param "HOME") "/.pypirc"))
  (literal (string-append (param "HOME") "/.git-credentials"))
  (literal (string-append (param "HOME") "/.cargo/credentials"))
  (literal (string-append (param "HOME") "/.cargo/credentials.toml")))
"#;

/// The base profile plus `n` extra denied paths, passed as DENY0.. params.
fn profile_with(n: usize) -> String {
    let mut p = TEST_SANDBOX.to_string();
    for i in 0..n {
        p.push_str(&format!(
            "(deny file-read* file-write* (subpath (param \"DENY{i}\")))\n"
        ));
    }
    p
}

/// Hide things that look like credentials before test output is published
/// in a PR body.
pub fn redact(text: &str) -> String {
    const PREFIXES: [&str; 14] = [
        "github_pat_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "sk-ant-",
        "sk-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "ASIA",
        "glpat-",
        "npm_",
    ];
    let tokenish = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut in_key = false;
    for line in text.split_inclusive('\n') {
        if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
            in_key = true;
        }
        if in_key {
            if line.contains("-----END") {
                in_key = false;
                out.push_str("[redacted private key]\n");
            }
            continue;
        }
        let mut rest = line;
        'scan: while !rest.is_empty() {
            // user:password@ in URLs
            if let Some(i) = rest.find("://") {
                let after = &rest[i + 3..];
                let end = after
                    .find(|c: char| c == '/' || c.is_whitespace())
                    .unwrap_or(after.len());
                if let Some(at) = after[..end].rfind('@') {
                    out.push_str(&rest[..i + 3]);
                    out.push_str("[redacted]@");
                    rest = &after[at + 1..];
                    continue 'scan;
                }
            }
            for (i, _) in rest.char_indices() {
                let boundary = i == 0 || !tokenish(rest[..i].chars().next_back().unwrap());
                if !boundary {
                    continue;
                }
                for pre in PREFIXES {
                    if rest[i..].starts_with(pre) {
                        let tail = &rest[i + pre.len()..];
                        let n = tail.find(|c: char| !tokenish(c)).unwrap_or(tail.len());
                        if n >= 12 {
                            out.push_str(&rest[..i]);
                            out.push_str(pre);
                            out.push_str("[redacted]");
                            rest = &tail[n..];
                            continue 'scan;
                        }
                    }
                }
            }
            out.push_str(rest);
            break;
        }
    }
    out
}

/// The crew's test command runs code the agents wrote, so it gets the same
/// limits as a worker: sandboxed, no network, writes confined to the goal
/// worktree, and a scrubbed environment.
///
/// `deny` adds paths it may not read or write at all: the repository's git
/// config (remote URLs can carry tokens) and the daemon's home.
pub fn test_command(wt: &Path, cmd: &str, deny: &[PathBuf]) -> tokio::process::Command {
    test_command_with_env(wt, cmd, deny, |k| std::env::var_os(k), None)
}

fn test_command_with_env(
    wt: &Path,
    cmd: &str,
    deny: &[PathBuf],
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
    home: Option<&Path>,
) -> tokio::process::Command {
    let wt = std::fs::canonicalize(wt).unwrap_or_else(|_| wt.to_path_buf());
    let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    // The real home, for the deny list (a bogus HOME must not dodge it).
    let home = home
        .map(Path::to_path_buf)
        .or_else(|| {
            nix::unistd::User::from_uid(nix::unistd::getuid())
                .ok()
                .flatten()
                .map(|u| u.dir)
        })
        .or_else(|| env("HOME").map(std::path::PathBuf::from))
        .unwrap_or_else(|| std::path::PathBuf::from("/var/empty"));
    let home = std::fs::canonicalize(&home).unwrap_or(home);
    let mut c = tokio::process::Command::new("/usr/bin/sandbox-exec");
    c.arg("-D")
        .arg(format!("WT={}", wt.display()))
        .arg("-D")
        .arg(format!("TMP={}", tmp.display()))
        .arg("-D")
        .arg(format!("HOME={}", home.display()))
        .arg("-p")
        .arg(profile_with(deny.len()));
    for (i, p) in deny.iter().enumerate() {
        let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        c.arg("-D").arg(format!("DENY{i}={}", p.display()));
    }
    c.arg("/bin/sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(&wt)
        .env_clear();
    for k in TEST_ENV {
        if let Some(v) = env(k) {
            c.env(k, v);
        }
    }
    c.env("CI", "1");
    c
}

async fn run_cmd(mut cmd: tokio::process::Command, prog: &Path, timeout: Duration) -> Cmd {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) => {
            return Cmd {
                ok: false,
                out: format!("could not run {}: {e}", prog.display()),
            };
        }
    };
    let pid = child.id();
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => {
            let mut out = String::from_utf8_lossy(&o.stdout).into_owned();
            out.push_str(&String::from_utf8_lossy(&o.stderr));
            Cmd {
                ok: o.status.success(),
                out,
            }
        }
        Ok(Err(e)) => Cmd {
            ok: false,
            out: e.to_string(),
        },
        Err(_) => {
            if let Some(pid) = pid {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(pid as i32),
                    nix::sys::signal::Signal::SIGINT,
                );
            }
            Cmd {
                ok: false,
                out: format!("timed out after {} minutes", timeout.as_secs() / 60),
            }
        }
    }
}

async fn git(dir: &Path, args: &[&str]) -> Cmd {
    run(dir, Path::new("git"), args, Duration::from_secs(300)).await
}

/// git in the goal worktree, which agent-written tests have run in: no hooks
/// or fsmonitor. Call `mellifer_worktree::verify_linked` first.
async fn git_wt(dir: &Path, args: &[&str]) -> Cmd {
    let all: Vec<&str> = mellifer_worktree::HARDENED
        .iter()
        .copied()
        .chain(args.iter().copied())
        .collect();
    git(dir, &all).await
}

fn tail(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.trim_end().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Everything the PR body needs.
#[derive(Debug, Clone)]
pub struct Proof {
    pub goal: Goal,
    pub tasks: Vec<Run>,
    pub lead_cost: f64,
    pub test_cmd: Option<String>,
    pub tests: Option<Cmd>,
    pub diff_stat: String,
    pub total_cost: f64,
}

/// The pull request body: goal, done-when, plan, per-task results and
/// cost, test output, diff stat, total cost and permission denials.
pub fn pr_body(p: &Proof) -> String {
    let g = &p.goal;
    let mut b = format!("## Goal #{}\n\n{}\n", g.id, g.text);
    if let Some(d) = &g.done_when {
        b.push_str(&format!("\n**Done when:** {d}\n"));
    }
    if let Some(s) = &g.plan_summary {
        b.push_str(&format!("\n## Plan\n\n{s}\n"));
    }
    b.push_str("\n## Tasks\n\n| # | Task | Result | Cost |\n|---|---|---|---|\n");
    for t in &p.tasks {
        let summary = t
            .result_text
            .as_deref()
            .unwrap_or("")
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .replace('|', "\\|");
        let summary: String = summary.chars().take(140).collect();
        b.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            t.id,
            t.title.replace('|', "\\|"),
            summary,
            usd(t.cost_usd)
        ));
    }
    b.push_str("\n## Proof\n\n");
    match (&p.test_cmd, &p.tests) {
        (Some(cmd), Some(t)) => {
            b.push_str(&format!(
                "`{cmd}` {}\n\n```\n{}\n```\n",
                if t.ok { "passed ✅" } else { "**failed** ❌" },
                tail(&t.out, TAIL_LINES)
            ));
        }
        _ => b.push_str("No test command is set for this crew, so nothing was run.\n"),
    }
    if !p.diff_stat.trim().is_empty() {
        b.push_str(&format!(
            "\n## Diff\n\n```\n{}\n```\n",
            p.diff_stat.trim_end()
        ));
    }
    b.push_str(&format!(
        "\n## Cost\n\n{} total ({} planning, {} across {} task run(s)).\n",
        usd(p.total_cost),
        usd(p.lead_cost),
        usd(p.total_cost - p.lead_cost),
        p.tasks.len()
    ));
    let denials: Vec<String> = p
        .tasks
        .iter()
        .flat_map(|t| {
            t.denials
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |d| {
                    let input = d
                        .get("tool_input")
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    let input: String = input.chars().take(120).collect();
                    format!(
                        "- run {}: {} `{}`",
                        t.id,
                        d.get("tool_name").and_then(|v| v.as_str()).unwrap_or("?"),
                        input.replace('`', "'")
                    )
                })
        })
        .collect();
    if !denials.is_empty() {
        b.push_str(&format!(
            "\n## Permission denials\n\n{}\n",
            denials.join("\n")
        ));
    }
    b.push_str("\n---\nOpened by a Mellifer crew. Each task ran in its own worktree.\n");
    b
}

fn say(d: &Daemon, g: &Goal, author: Author, text: &str) -> Result<()> {
    d.db(|s| s.add_checkin(g.crew_id, Some(g.id), author, text))?;
    Ok(())
}

async fn fail(d: &Daemon, g: &Goal, why: &str) -> Result<()> {
    d.db(|s| s.set_goal_status(g.id, GoalStatus::Failed, Some(why)))?;
    say(
        d,
        g,
        Author::Lead,
        &format!("✗ Couldn't finish goal #{}: {why}", g.id),
    )
}

/// The goal's merged tasks: the succeeded run for each task title, in plan order.
fn task_runs(runs: &[Run]) -> Vec<Run> {
    let mut titles: Vec<&str> = Vec::new();
    for r in runs.iter().filter(|r| r.kind == RunKind::Worker) {
        if !titles.contains(&r.title.as_str()) {
            titles.push(&r.title);
        }
    }
    titles
        .into_iter()
        .filter_map(|t| {
            runs.iter()
                .rev()
                .find(|r| {
                    r.kind == RunKind::Worker && r.title == t && r.status == RunStatus::Succeeded
                })
                .cloned()
        })
        .collect()
}

pub async fn merge_goal(d: &Daemon, goal_id: Id) -> Result<()> {
    let (goal, crew, runs) = d.db(|s| {
        let g = s.goal(goal_id)?;
        let c = s.crew(g.crew_id)?;
        let r = s.runs_for_goal(goal_id)?;
        Ok((g, c, r))
    })?;
    let tasks = task_runs(&runs);
    let branch = goal_branch(goal.id, &goal.text);
    say(
        d,
        &goal,
        Author::Lead,
        &format!("All {} task(s) done. Merging into {branch}.", tasks.len()),
    )?;

    let wt_path = mellifer_worktree::default_root(&crew.repo).join(branch.replace('/', "-"));
    // Always build the goal worktree fresh. A leftover one may have had
    // agent-written tests run in it, which could have rewritten its git
    // pointers; never run git inside it again. Its branch never got pushed
    // (that happens only after a clean run), so start that over too.
    if std::fs::symlink_metadata(&wt_path).is_ok() {
        let _ = std::fs::remove_dir_all(&wt_path).or_else(|_| std::fs::remove_file(&wt_path));
        git(&crew.repo, &["worktree", "prune"]).await;
        git(&crew.repo, &["branch", "-D", &branch]).await;
    }
    let wt = match mellifer_worktree::create_at(&crew.repo, &branch, None, &wt_path) {
        Ok(w) => w.path,
        Err(e) => {
            return fail(d, &goal, &format!("could not make the goal worktree: {e}")).await;
        }
    };
    let base = git_wt(&wt, &["rev-parse", "HEAD"])
        .await
        .out
        .trim()
        .to_string();

    for t in &tasks {
        let Some(b) = &t.branch else { continue };
        let msg = format!("Merge task #{}: {}", t.id, t.title);
        let m = git_wt(&wt, &["merge", "--no-ff", "--no-edit", "-m", &msg, b]).await;
        if !m.ok {
            git_wt(&wt, &["merge", "--abort"]).await;
            return fail(
                d,
                &goal,
                &format!("merging {b} conflicted:\n{}", tail(&m.out, 15)),
            )
            .await;
        }
    }

    let tests = match crew.test_cmd.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(cmd) => {
            say(
                d,
                &goal,
                Author::Crew,
                &format!("Running `{cmd}` on the merged branch…"),
            )?;
            Some({
                let mut deny = vec![d.inner.cfg.home.clone()];
                if let Ok(common) = mellifer_worktree::common_dir(&crew.repo) {
                    deny.push(common.join("config"));
                }
                let mut out = run_cmd(
                    test_command(&wt, cmd, &deny),
                    Path::new("sandbox-exec"),
                    TEST_TIMEOUT,
                )
                .await;
                out.out = redact(&out.out);
                out
            })
        }
        None => None,
    };
    // The tests ran agent-written code in the goal worktree, so git is not run
    // inside it from here on; the main checkout knows the branch.
    let diff_stat = git(
        &crew.repo,
        &["diff", "--stat", &format!("{base}..{branch}")],
    )
    .await
    .out;
    let lead_cost: f64 = runs
        .iter()
        .filter(|r| r.kind == RunKind::Lead)
        .map(|r| r.cost_usd)
        .sum();
    let total_cost: f64 = runs.iter().map(|r| r.cost_usd).sum();
    let proof = Proof {
        goal: d.db(|s| s.goal(goal_id))?,
        tasks: tasks.clone(),
        lead_cost,
        test_cmd: crew.test_cmd.clone(),
        tests: tests.clone(),
        diff_stat,
        total_cost,
    };
    d.db(|s| s.set_goal_branch(goal_id, &branch))?;
    let tests_ok = tests.as_ref().is_none_or(|t| t.ok);

    let pr = open_pr(d, &crew, &branch, &proof, tests_ok).await;
    let mut msg = match &pr {
        Ok(url) => {
            d.db(|s| s.set_goal_pr(goal_id, url))?;
            format!("Goal #{} is ready for review: {url}", goal.id)
        }
        Err(why) => format!(
            "Goal #{} is merged on branch {branch}, but I didn't open a PR: {why}",
            goal.id
        ),
    };
    match &tests {
        Some(t) if t.ok => msg.push_str("\nTests passed."),
        Some(_) => msg.push_str("\nTests FAILED: the PR is a draft. See the proof section."),
        None => msg.push_str("\nNo test command set, so no proof was run."),
    }
    msg.push_str(&format!("\nTotal cost {}.", usd(total_cost)));
    // Worker worktrees are done with; their branches stay for the record.
    // (Workers that ran on a box had theirs removed there already.)
    let on_boxes = d.db(|s| s.run_boxes())?;
    for t in &tasks {
        if on_boxes.contains_key(&t.id) {
            continue;
        }
        if let Some(p) = &t.worktree {
            let _ = git(
                &crew.repo,
                &["worktree", "remove", "--force", &p.to_string_lossy()],
            )
            .await;
        }
    }
    let _ = git(
        &crew.repo,
        &["worktree", "remove", "--force", &wt.to_string_lossy()],
    )
    .await;

    d.db(|s| {
        s.set_goal_status(
            goal_id,
            GoalStatus::Done,
            pr.as_ref().err().map(String::as_str),
        )?;
        s.add_checkin(goal.crew_id, Some(goal_id), Author::Lead, &msg)
    })?;
    Ok(())
}

async fn open_pr(
    d: &Daemon,
    crew: &Crew,
    branch: &str,
    proof: &Proof,
    tests_ok: bool,
) -> std::result::Result<String, String> {
    let remote = git(&crew.repo, &["remote", "get-url", "origin"]).await;
    if !remote.ok {
        return Err("the repo has no `origin` remote".into());
    }
    // Push from the main checkout so remote URLs resolve as the user set them.
    let push = git(&crew.repo, &["push", "-u", "origin", branch]).await;
    if !push.ok {
        return Err(format!("git push failed: {}", tail(&push.out, 5)));
    }
    let body_path = d
        .inner
        .cfg
        .home
        .join(format!("pr-body-{}.md", proof.goal.id));
    std::fs::write(&body_path, pr_body(proof)).map_err(|e| e.to_string())?;
    let mut title: String = format!("Goal #{}: {}", proof.goal.id, proof.goal.text);
    if title.chars().count() > 72 {
        title = title.chars().take(71).collect::<String>() + "…";
    }
    let body = body_path.to_string_lossy().into_owned();
    let mut args = vec![
        "pr",
        "create",
        "--head",
        branch,
        "--title",
        &title,
        "--body-file",
        &body,
    ];
    if !tests_ok {
        args.push("--draft");
    }
    let gh = run(
        &crew.repo,
        &d.inner.cfg.gh_bin,
        &args,
        Duration::from_secs(120),
    )
    .await;
    let _ = std::fs::remove_file(&body_path);
    if !gh.ok {
        return Err(format!("gh pr create failed: {}", tail(&gh.out, 5)));
    }
    gh.out
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with("https://") && l.chars().all(|c| c.is_ascii_graphic()))
        .map(str::to_string)
        .ok_or_else(|| format!("gh printed no PR URL: {}", tail(&gh.out, 3)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::Agent;

    async fn sandboxed(wt: &Path, cmd: &str) -> Cmd {
        run_cmd(
            test_command(wt, cmd, &[]),
            Path::new("sandbox-exec"),
            Duration::from_secs(30),
        )
        .await
    }

    #[tokio::test]
    async fn proof_command_is_confined() {
        // Outside /tmp so the temp-dir allowance doesn't cover it.
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sbx-test")
            .join(std::process::id().to_string());
        let wt = base.join("wt");
        let outside = base.join("outside");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let ok = sandboxed(&wt, "echo hi > inside.txt && cat inside.txt").await;
        assert!(ok.ok, "{}", ok.out);
        assert!(wt.join("inside.txt").exists());

        let target = outside.join("escape.txt");
        let bad = sandboxed(&wt, &format!("echo x > '{}'", target.display())).await;
        assert!(!bad.ok, "write outside the worktree was allowed");
        assert!(!target.exists());

        // The worktree's .git file is off limits.
        std::fs::write(wt.join(".git"), "gitdir: /somewhere\n").unwrap();
        let tamper = sandboxed(&wt, "echo 'gitdir: /evil' > .git").await;
        assert!(!tamper.ok, "rewriting .git was allowed");
        let gone = sandboxed(&wt, "rm -f .git").await;
        assert!(!gone.ok, "removing .git was allowed");
        assert_eq!(
            std::fs::read_to_string(wt.join(".git")).unwrap(),
            "gitdir: /somewhere\n"
        );

        // Credential stores under HOME can't be read.
        let home = base.join("home");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "PRIVATE").unwrap();
        std::fs::write(home.join("notes.txt"), "fine").unwrap();
        let c = test_command_with_env(
            &wt,
            "cat \"$1\"/notes.txt; cat \"$1\"/.ssh/id_ed25519",
            &[],
            |k| std::env::var_os(k),
            Some(&home),
        );
        let mut c = c;
        c.arg("sh").arg(&home);
        let out = run_cmd(c, Path::new("sandbox-exec"), Duration::from_secs(30)).await;
        assert!(out.out.contains("fine"), "{}", out.out);
        assert!(!out.out.contains("PRIVATE"), "{}", out.out);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn proof_command_env_is_scrubbed() {
        let fake = |k: &str| match k {
            "PATH" => Some("/usr/bin:/bin".into()),
            "ANTHROPIC_API_KEY" | "GH_TOKEN" => Some("secret".into()),
            _ => None,
        };
        let c = test_command_with_env(
            &std::env::temp_dir(),
            "echo \"[$ANTHROPIC_API_KEY$GH_TOKEN]\" \"$PATH\" \"$CI\"",
            &[],
            fake,
            None,
        );
        let out = run_cmd(c, Path::new("sandbox-exec"), Duration::from_secs(30)).await;
        assert!(out.ok, "{}", out.out);
        assert_eq!(out.out.trim(), "[] /usr/bin:/bin 1");
    }

    fn run_of(id: Id, title: &str, cost: f64) -> Run {
        Run {
            id,
            crew_id: 1,
            goal_id: Some(1),
            kind: RunKind::Worker,
            agent: Agent::Claude,
            title: title.into(),
            prompt: String::new(),
            status: RunStatus::Succeeded,
            session_id: None,
            worktree: None,
            branch: Some(format!("mellifer/{id}-x")),
            cost_usd: cost,
            result_text: Some("Added | the toggle.\nMore.".into()),
            denials: serde_json::json!([{"tool_name": "Bash", "tool_input": {"command": "rm `x`"}}]),
            error: None,
            attempt: 1,
            created_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn body_has_everything() {
        let goal = Goal {
            id: 4,
            crew_id: 1,
            text: "Dark mode".into(),
            done_when: Some("toggle persists".into()),
            budget_usd: 10.0,
            spent_usd: 0.0,
            status: GoalStatus::Merging,
            plan_summary: Some("Two tasks.".into()),
            branch: None,
            pr_url: None,
            note: None,
            created_at: 0,
            updated_at: 0,
        };
        let p = Proof {
            goal,
            tasks: vec![run_of(2, "Theme tokens", 0.5), run_of(3, "Toggle", 0.25)],
            lead_cost: 0.1,
            test_cmd: Some("cargo test".into()),
            tests: Some(Cmd {
                ok: true,
                out: "test result: ok. 3 passed".into(),
            }),
            diff_stat: " a.rs | 2 +-\n".into(),
            total_cost: 0.85,
        };
        let b = pr_body(&p);
        for want in [
            "## Goal #4",
            "**Done when:** toggle persists",
            "Two tasks.",
            "| 2 | Theme tokens | Added \\| the toggle. | $0.50 |",
            "`cargo test` passed",
            "test result: ok. 3 passed",
            "a.rs | 2 +-",
            "$0.85 total ($0.10 planning, $0.75 across 2 task run(s))",
            "- run 2: Bash",
        ] {
            assert!(b.contains(want), "missing {want:?} in\n{b}");
        }
    }

    #[test]
    fn latest_success_per_title() {
        let mut a = run_of(2, "A", 0.1);
        a.status = RunStatus::Failed;
        let t = task_runs(&[a, run_of(3, "B", 0.1), run_of(4, "A", 0.1)]);
        assert_eq!(t.iter().map(|r| r.id).collect::<Vec<_>>(), [4, 3]);
    }

    #[test]
    fn tails() {
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(tail("a", 5), "a");
    }

    #[tokio::test]
    async fn extra_denied_paths_are_hidden() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sbx-deny")
            .join(std::process::id().to_string());
        let wt = base.join("wt");
        let state = base.join("state");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("db"), "SECRET").unwrap();
        let c = test_command(
            &wt,
            &format!("cat '{}'/db", state.display()),
            std::slice::from_ref(&state),
        );
        let out = run_cmd(c, Path::new("sandbox-exec"), Duration::from_secs(30)).await;
        assert!(!out.out.contains("SECRET"), "{}", out.out);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn redacts_credentials() {
        let tok = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0");
        let input = format!(
            "ok {tok} done\nurl https://user:pw123@github.com/x.git\nkey sk-ant-api03-ABCDEFGHIJKLMNOP\n-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\nplain line ghp_short\n"
        );
        let out = redact(&input);
        assert!(!out.contains(&tok), "{out}");
        assert!(out.contains("ok ghp_[redacted] done"), "{out}");
        assert!(out.contains("https://[redacted]@github.com/x.git"), "{out}");
        assert!(!out.contains("pw123"), "{out}");
        assert!(!out.contains("ABCDEFGHIJKLMNOP"), "{out}");
        assert!(out.contains("[redacted private key]"), "{out}");
        assert!(!out.contains("\nabc\n"), "{out}");
        assert!(out.contains("plain line ghp_short"), "{out}");
    }
}
