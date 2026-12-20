//! Sheets over the window (the prototype's `.modal`, `paModal()`):
//! New goal and Start an agent, New crew, New bot and Draft a pull request.
//!
//! With `--demo` each does what docs/prototype.html does (`goalModal`,
//! `newAgent`, `botModal`, `draftPR`). Live, they send the daemon the same
//! calls as the CLI: `goal.create` (`mellifer goal`) and `crew.add`
//! (`mellifer crew add`). Crews open their own pull requests when a goal is
//! done, and the daemon has no command to retry one, so Draft a pull request
//! shows the `gh` command to run instead.

use gpui::{
    AnyElement, App, AppContext, BoxShadow, ClickEvent, ClipboardItem, Context, Div, Entity,
    FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString, Size,
    Stateful, StatefulInteractiveElement, Styled, Window, div, hsla, point, prelude::FluentBuilder,
    px, rgba,
};
use gpui_component::input::{Input, InputEvent, InputState};
use mellifer_core::GoalStatus;
use mellifer_protocol::method;
use mellifer_ui::{BtnKind, SANS, button, c, color::*, icon, mono_text, text};
use serde_json::{Value, json};

use crate::live::Command;
use crate::model::Reply;
use crate::pages::{self, Page, dropdown_owned, seg, text_box};
use crate::view::MainView;

/// The open sheet.
pub enum Form {
    Goal(GoalForm),
    Crew(CrewForm),
    Bot(BotForm),
    Pr(PrForm),
}

/// New goal (`goalModal`) or Start an agent (`newAgent`).
#[derive(Debug, Default)]
pub struct GoalForm {
    /// Start an agent rather than New goal.
    agent: bool,
    /// Who works on it: an index into [`who_options`].
    who: usize,
    /// The issue it came from ("GH-231 · GitHub"), from Tasks.
    from: Option<String>,
    /// Demo: "Check in", an index into `CHECK_IN`.
    checkin: usize,
    /// Live: the crew the goal went to, while its answer is pending.
    sent: Option<String>,
    err: Option<String>,
}

/// New crew (`crew.add`).
#[derive(Debug, Default)]
pub struct CrewForm {
    /// Opened from Team › Bot orgs › New bot.
    for_bot: bool,
    /// 0 claude, 1 codex.
    agent: usize,
    /// 0 this Mac, 1 boxes only, 2 overflow.
    mode: usize,
    boxes: Vec<String>,
    sent: Option<String>,
    err: Option<String>,
}

/// New bot (demo `botModal`).
#[derive(Debug, Default)]
pub struct BotForm {
    tpl: usize,
    team: usize,
}

/// Draft a pull request.
#[derive(Debug, Default)]
pub struct PrForm {
    /// Demo: index into `ship::SESSIONS`. Live: into [`pr_candidates`].
    pick: usize,
    /// "Open as a draft".
    draft: bool,
    /// Demo: put the picked session's commit message in the box on the
    /// next frame (a dropdown pick has no window to do it with).
    refill: bool,
}

/// The sheets' text boxes (made once, in `pages::Inputs::new`).
pub struct Inputs {
    pub goal: Entity<InputState>,
    pub prompt: Entity<InputState>,
    pub done: Entity<InputState>,
    pub budget: Entity<InputState>,
    pub crew_name: Entity<InputState>,
    pub crew_repo: Entity<InputState>,
    pub crew_test: Entity<InputState>,
    pub bot_name: Entity<InputState>,
    pub bot_cap: Entity<InputState>,
    pub pr_msg: Entity<InputState>,
}

impl Inputs {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Inputs {
        let mk = |p: &str, window: &mut Window, cx: &mut Context<MainView>| {
            let p = p.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(p))
        };
        let i = Inputs {
            goal: mk("For example: Checkout p95 under 200 ms", window, cx),
            prompt: mk(
                "What should the agent do? Say what done looks like, for example: fix it and prove it with a test.",
                window,
                cx,
            ),
            done: mk(
                "All checkout tests pass; p95 under 200 ms on the benchmark",
                window,
                cx,
            ),
            budget: mk("10", window, cx),
            crew_name: mk("web", window, cx),
            crew_repo: mk("~/src/web", window, cx),
            crew_test: mk("npm test", window, cx),
            bot_name: mk("deps-bot", window, cx),
            bot_cap: mk("20", window, cx),
            pr_msg: mk("What the change does", window, cx),
        };
        let on_enter = |s: &Entity<InputState>,
                        f: fn(&mut MainView, &mut Window, &mut Context<MainView>),
                        window: &mut Window,
                        cx: &mut Context<MainView>| {
            cx.subscribe_in(s, window, move |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    f(this, window, cx);
                }
            })
            .detach();
        };
        for s in [&i.goal, &i.prompt, &i.done, &i.budget] {
            on_enter(s, submit_goal, window, cx);
        }
        for s in [&i.crew_name, &i.crew_repo, &i.crew_test] {
            on_enter(s, submit_crew, window, cx);
        }
        for s in [&i.bot_name, &i.bot_cap] {
            on_enter(s, submit_bot, window, cx);
        }
        on_enter(&i.pr_msg, submit_pr, window, cx);
        i
    }

    pub fn all(&self) -> impl Iterator<Item = &Entity<InputState>> {
        [
            &self.goal,
            &self.prompt,
            &self.done,
            &self.budget,
            &self.crew_name,
            &self.crew_repo,
            &self.crew_test,
            &self.bot_name,
            &self.bot_cap,
            &self.pr_msg,
        ]
        .into_iter()
    }
}

/// Tags of the answers in `Model::replies`.
const T_GOAL: &str = "form:goal.create";
const T_CREW: &str = "form:crew.add";

/// The demo's projects (`REPOS()`) and the box each runs on (`BOXOF`).
const DEMO_REPOS: [(&str, &str); 3] = [
    ("api-server", "gpu-box"),
    ("web", "gpu-box"),
    ("ml-evals", "build-box"),
];
/// The demo New goal's "Who works on it".
const DEMO_WHO: [&str; 5] = [
    "Platform crew",
    "Web crew",
    "ML crew",
    "One agent, now",
    "A swarm of 5",
];
const CHECK_IN: [&str; 3] = ["Every morning", "Only when it needs me", "Twice a week"];
/// `TPL`: job, what it does, when it runs.
const TPL: [(&str, &str, &str); 6] = [
    (
        "Dependency updater",
        "Keeps packages current, one PR each",
        "Every night at 02:00",
    ),
    (
        "Flaky test fixer",
        "Fixes tests that fail then pass",
        "When CI flags a flaky test",
    ),
    (
        "PR reviewer",
        "Reviews every pull request first",
        "On every pull request",
    ),
    (
        "Issue triager",
        "Labels issues, starts agents for small ones",
        "When an issue is created",
    ),
    (
        "Nightly evals",
        "Runs evals and reports drift",
        "Every night at 03:00",
    ),
    ("Custom", "Your own job and trigger", "Choose a trigger"),
];
const AGENTS: [&str; 2] = ["claude", "codex"];
const MODES: [&str; 3] = ["local", "box", "overflow"];

// ------------------------------------------------------------------ open

/// What Start an agent starts with (Tasks › Start a session from this).
pub struct Prefill {
    pub text: String,
    /// "GH-231 · GitHub".
    pub from: Option<String>,
    /// Demo project to pick.
    pub repo: Option<String>,
}

fn set(s: &Entity<InputState>, t: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let t: SharedString = t.into();
    s.update(cx, |s, cx| s.set_value(t, window, cx));
}

fn focus(s: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    s.update(cx, |s, cx| s.focus(window, cx));
}

fn value(s: &Entity<InputState>, cx: &App) -> String {
    s.read(cx).value().trim().to_string()
}

/// Forget a stale answer so an old one can't close a new sheet.
fn forget(v: &mut MainView, tag: &str) {
    v.backend.clear_reply(tag);
    v.model.replies.remove(tag);
}

/// Goal › New goal.
pub fn new_goal(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    open_goal(v, false, None, window, cx);
}

/// The sidebar's +, Tasks › New agent, `C`.
pub fn new_agent(
    v: &mut MainView,
    pre: Option<Prefill>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    open_goal(v, true, pre, window, cx);
}

fn open_goal(
    v: &mut MainView,
    agent: bool,
    pre: Option<Prefill>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    forget(v, T_GOAL);
    let i = &v.inputs.form;
    let (goal, prompt, done, budget) = (
        i.goal.clone(),
        i.prompt.clone(),
        i.done.clone(),
        i.budget.clone(),
    );
    let text = pre.as_ref().map(|p| p.text.clone()).unwrap_or_default();
    set(&goal, if agent { "" } else { text.as_str() }, window, cx);
    set(&prompt, if agent { text.as_str() } else { "" }, window, cx);
    set(&done, "", window, cx);
    set(&budget, if agent { "5" } else { "10" }, window, cx);
    let who = default_who(v, agent, pre.as_ref().and_then(|p| p.repo.as_deref()));
    v.open_form(
        Form::Goal(GoalForm {
            agent,
            who,
            from: pre.and_then(|p| p.from),
            ..Default::default()
        }),
        cx,
    );
    focus(if agent { &prompt } else { &goal }, window, cx);
}

/// Team › Bot orgs › New bot (live), or Connect a crew.
pub fn new_crew(v: &mut MainView, for_bot: bool, window: &mut Window, cx: &mut Context<MainView>) {
    forget(v, T_CREW);
    let i = &v.inputs.form;
    let (name, repo, test) = (
        i.crew_name.clone(),
        i.crew_repo.clone(),
        i.crew_test.clone(),
    );
    for s in [&name, &repo, &test] {
        set(s, "", window, cx);
    }
    v.open_form(
        Form::Crew(CrewForm {
            for_bot,
            ..Default::default()
        }),
        cx,
    );
    focus(&name, window, cx);
}

/// Team › Bot orgs › New bot (demo).
pub fn new_bot(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let (name, cap) = (
        v.inputs.form.bot_name.clone(),
        v.inputs.form.bot_cap.clone(),
    );
    set(&name, bot_name(0), window, cx);
    set(&cap, "20", window, cx);
    // `NB={t:0, team:'Web', …}`
    v.open_form(Form::Bot(BotForm { tpl: 0, team: 1 }), cx);
    focus(&name, window, cx);
}

/// Ship › Draft a pull request.
pub fn draft_pr(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let pick = if v.model.demo {
        v.model
            .selected
            .as_deref()
            .and_then(|s| pages::ship::SESSIONS.iter().position(|x| x.0 == s))
            .unwrap_or(0)
    } else {
        0
    };
    if v.model.demo {
        let msg = v.inputs.form.pr_msg.clone();
        set(&msg, commit_msg(pick), window, cx);
    }
    v.open_form(
        Form::Pr(PrForm {
            pick,
            draft: true,
            refill: false,
        }),
        cx,
    );
}

/// `tpl`'s default bot name: "dependency-bot" style (`t[0].split(' ')[0]`).
fn bot_name(tpl: usize) -> String {
    let w = TPL[tpl].0.split(' ').next().unwrap_or("new");
    format!("{}-bot", w.to_lowercase())
}

/// The crew or project the sheet starts on: the one selected in the
/// sidebar, else the first.
fn default_who(v: &MainView, agent: bool, repo: Option<&str>) -> usize {
    if v.model.demo {
        if !agent {
            return 0;
        }
        let repo = repo.map(str::to_string).or_else(|| {
            let sel = v.model.selected.as_deref()?;
            v.model
                .boxes
                .iter()
                .flat_map(|b| &b.projects)
                .find(|p| p.sessions.iter().any(|s| s.key == sel))
                .map(|p| p.name.clone())
        });
        return repo
            .and_then(|r| DEMO_REPOS.iter().position(|(n, _)| *n == r))
            .unwrap_or(0);
    }
    let Some(st) = v.model.live.as_deref() else {
        return 0;
    };
    let sel = v.model.selected.as_deref().unwrap_or("");
    if let Some(c) = sel.strip_prefix("crew:") {
        return st
            .crews
            .iter()
            .position(|cv| cv.crew.name == c)
            .unwrap_or(0);
    }
    if let Some(run) = sel.strip_prefix("run:").and_then(|r| r.parse::<i64>().ok()) {
        return st
            .crews
            .iter()
            .position(|cv| cv.goals.iter().flat_map(|g| &g.runs).any(|r| r.id == run))
            .unwrap_or(0);
    }
    0
}

fn live_crews(v: &MainView) -> Vec<String> {
    v.model
        .live
        .as_deref()
        .map(|s| s.crews.iter().map(|c| c.crew.name.clone()).collect())
        .unwrap_or_default()
}

fn who_options(v: &MainView, agent: bool) -> Vec<SharedString> {
    if v.model.demo {
        if agent {
            DEMO_REPOS.iter().map(|r| r.0.into()).collect()
        } else {
            DEMO_WHO.iter().map(|w| (*w).into()).collect()
        }
    } else {
        live_crews(v)
            .into_iter()
            .map(|n| format!("{n} crew").into())
            .collect()
    }
}

// --------------------------------------------------------------- helpers

/// The prototype's `slug()`: a session name from what it was asked.
pub fn slug(t: &str) -> String {
    let t: String = t
        .split_whitespace()
        .filter(|w| !w.starts_with('@'))
        .collect::<Vec<_>>()
        .join(" ");
    let lower = t.to_lowercase();
    let mut rest = lower.as_str();
    for p in [
        "can someone ",
        "can you ",
        "can a bot ",
        "please ",
        "the ",
        "make ",
    ] {
        if let Some(r) = rest.strip_prefix(p) {
            rest = r;
            break;
        }
    }
    let words: Vec<String> = rest
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(3)
        .map(str::to_string)
        .collect();
    if words.is_empty() {
        "task".into()
    } else {
        words.join("-")
    }
}

/// "10", "$10" or "" (none). Must be a positive number of dollars.
pub fn parse_budget(s: &str) -> Result<Option<f64>, String> {
    let t = s.trim().trim_start_matches('$').trim();
    if t.is_empty() {
        return Ok(None);
    }
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0. => Ok(Some(v)),
        _ => Err(format!("{s:?} is not a budget: use dollars, like 10")),
    }
}

/// `done when` lines from the box: split on `;`.
fn criteria(s: &str) -> Vec<String> {
    s.split(';')
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .collect()
}

/// A crew name the CLI would accept too: letters, digits, `-`, `_`, `.`.
pub fn check_crew_name(n: &str) -> Result<(), String> {
    if n.is_empty() {
        return Err("Give the crew a name.".into());
    }
    if n.starts_with('-')
        || !n
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "{n:?}: use letters, digits, - and _ only, like web or api-server."
        ));
    }
    Ok(())
}

/// `~/x` → `$HOME/x`, then the real path (the daemon wants it absolute).
fn repo_path(p: &str) -> Result<String, String> {
    if p.is_empty() {
        return Err("Say where the repository is, like ~/src/web.".into());
    }
    let full = match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if !home.is_empty() => format!("{home}/{rest}"),
        _ => p.to_string(),
    };
    std::fs::canonicalize(&full)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| format!("{p}: {e}"))
}

/// A word for a POSIX shell, in single quotes.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A finished goal without a pull request: (id, goal, crew, repo, branch,
/// the daemon's note).
#[derive(Debug, Clone, PartialEq)]
pub struct NoPr {
    pub id: i64,
    pub goal: String,
    pub crew: String,
    pub repo: String,
    pub branch: String,
    pub note: Option<String>,
}

/// Done goals with a branch and no pull request, newest first.
pub fn pr_candidates(st: &mellifer_protocol::StatusResult) -> Vec<NoPr> {
    let mut v: Vec<(i64, NoPr)> = st
        .crews
        .iter()
        .flat_map(|cv| {
            cv.goals.iter().filter_map(move |gv| {
                let g = &gv.goal;
                let branch = g.branch.clone()?;
                (g.status == GoalStatus::Done && g.pr_url.is_none()).then(|| {
                    (
                        g.updated_at,
                        NoPr {
                            id: g.id,
                            goal: g.text.clone(),
                            crew: cv.crew.name.clone(),
                            repo: cv.crew.repo.to_string_lossy().into_owned(),
                            branch,
                            note: g.note.clone(),
                        },
                    )
                })
            })
        })
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().map(|(_, c)| c).collect()
}

/// The commands that push a goal's branch and open its pull request with
/// the user's own `gh`, as the daemon would have.
pub fn gh_command(c: &NoPr, draft: bool) -> String {
    let title: String = c
        .goal
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(72)
        .collect();
    format!(
        "cd {} && git push -u origin {} && gh pr create{} --head {} --title {} --body {}",
        sh_quote(&c.repo),
        sh_quote(&c.branch),
        if draft { " --draft" } else { "" },
        sh_quote(&c.branch),
        sh_quote(&title),
        sh_quote(&format!(
            "Goal #{} of the {} crew, from Mellifer.",
            c.id, c.crew
        )),
    )
}

/// Demo: the commit message for a session (`s.asked` up to the first `.`
/// or `,`, lower-cased first letter).
fn commit_msg(pick: usize) -> String {
    let asked = pages::ship::SESSIONS.get(pick).map(|s| s.2).unwrap_or("");
    let first: String = asked
        .split(['.', ','])
        .next()
        .unwrap_or("")
        .chars()
        .take(60)
        .collect();
    let mut ch = first.chars();
    ch.next()
        .map(|f| f.to_lowercase().collect::<String>() + ch.as_str())
        .unwrap_or_default()
}

/// Demo: the pull request text written from the session's diff.
fn pr_body(pick: usize) -> Vec<String> {
    let (sess, _, asked) = pages::ship::SESSIONS[pick.min(pages::ship::SESSIONS.len() - 1)];
    let mut out = vec!["## What changed".to_string()];
    let files = pages::ship::changed_files(sess);
    out.extend(files.iter().take(5).map(|f| format!("- {f}")));
    out.extend([
        String::new(),
        "## Why".into(),
        asked.into(),
        String::new(),
        "## Proof".into(),
        "- Tests: 48 passed, 1 new".into(),
        "- Before and after screenshots attached".into(),
        "- Recorded smoke test: 0:42".into(),
    ]);
    out
}

fn rpc(v: &mut MainView, tag: &str, method: &str, params: Value) {
    v.model.replies.insert(tag.to_string(), Reply::Pending);
    v.backend.send(Command::Rpc {
        tag: tag.to_string(),
        method: method.to_string(),
        params,
    });
}

// ---------------------------------------------------------------- submit

fn submit_goal(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(Form::Goal(f)) = &v.form else {
        return;
    };
    if f.sent.is_some() {
        return;
    }
    let (agent, who) = (f.agent, f.who);
    let i = &v.inputs.form;
    let field = if agent {
        i.prompt.clone()
    } else {
        i.goal.clone()
    };
    let t = value(&field, cx);
    let done = value(&i.done, cx);
    let budget = parse_budget(&value(&i.budget, cx));
    let err = |v: &mut MainView, e: String| {
        if let Some(Form::Goal(f)) = &mut v.form {
            f.err = Some(e);
        }
    };
    if t.is_empty() {
        if agent && v.model.demo {
            crate::toast::push(v, "Say what the agent should do first");
        }
        focus(&field, window, cx);
        cx.notify();
        return;
    }
    let budget = match budget {
        Ok(b) => b,
        Err(e) => {
            err(v, e);
            cx.notify();
            return;
        }
    };
    if v.model.demo {
        demo_goal(v, agent, who, &t, &done, budget, window, cx);
        return;
    }
    let crews = live_crews(v);
    let Some(crew) = crews.get(who).cloned() else {
        err(v, "Add a crew first: Connect a crew.".into());
        cx.notify();
        return;
    };
    if let Some(Form::Goal(f)) = &mut v.form {
        f.err = None;
        f.sent = Some(crew.clone());
    }
    rpc(
        v,
        T_GOAL,
        method::GOAL_CREATE,
        json!({
            "crew": crew,
            "text": t,
            "done_when": (!done.is_empty()).then_some(done),
            "budget_usd": budget,
        }),
    );
    cx.notify();
}

#[allow(clippy::too_many_arguments)]
fn demo_goal(
    v: &mut MainView,
    agent: bool,
    who: usize,
    t: &str,
    done: &str,
    budget: Option<f64>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let crit = criteria(done);
    v.close_overlay(window, cx);
    if agent {
        // `naGo`: a session on the project's box, opened.
        let (repo, bx) = DEMO_REPOS[who.min(DEMO_REPOS.len() - 1)];
        let n = v.backend.demo_add_session(repo, &slug(t));
        v.go(Page::Session, cx);
        v.select(n.clone(), cx);
        crate::toast::push(v, format!("{n} started on {bx}"));
    } else if who < 3 {
        // A crew: the goal goes into its conversation and the lead plans.
        let b = budget.unwrap_or(10.);
        let msg = format!(
            "/goal {t}{} · budget ${b}",
            if crit.is_empty() {
                String::new()
            } else {
                format!(" done when {}", crit.join("; "))
            }
        );
        pages::team::crew_message(v, who, &msg);
        pages::team::open_orgs(v);
        v.go(Page::Team, cx);
        let team = pages::team::team_names()[who];
        let lead = pages::team::lead_of(who);
        crate::toast::push(
            v,
            format!("Sent to the {team} crew. {lead} is planning it."),
        );
    } else {
        let repo = v
            .model
            .boxes
            .iter()
            .flat_map(|b| &b.projects)
            .find(|p| {
                p.sessions
                    .iter()
                    .any(|s| Some(s.key.as_str()) == v.model.selected.as_deref())
            })
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "api-server".into());
        let n = v.backend.demo_add_session(&repo, &slug(t));
        pages::goal::add_demo(v, t, &repo, budget.unwrap_or(10.), crit, &n);
        v.go(Page::Goal, cx);
        crate::toast::push(v, format!("Goal created. {n} is working on it."));
    }
    cx.notify();
}

fn submit_crew(v: &mut MainView, _window: &mut Window, cx: &mut Context<MainView>) {
    let Some(Form::Crew(f)) = &v.form else {
        return;
    };
    if f.sent.is_some() {
        return;
    }
    let (agent, mode, boxes) = (f.agent, f.mode, f.boxes.clone());
    let i = &v.inputs.form;
    let name = value(&i.crew_name, cx);
    let repo = value(&i.crew_repo, cx);
    let test = value(&i.crew_test, cx);
    let checked = check_crew_name(&name)
        .and_then(|_| repo_path(&repo))
        .and_then(|r| {
            if mode > 0 && boxes.is_empty() {
                Err("Pick at least one box, or run on this Mac.".into())
            } else {
                Ok(r)
            }
        });
    let repo = match checked {
        Ok(r) => r,
        Err(e) => {
            if let Some(Form::Crew(f)) = &mut v.form {
                f.err = Some(e);
            }
            cx.notify();
            return;
        }
    };
    if let Some(Form::Crew(f)) = &mut v.form {
        f.err = None;
        f.sent = Some(name.clone());
    }
    let mut params = json!({
        "name": name,
        "repo": repo,
        "test_cmd": (!test.is_empty()).then_some(test),
        "agent": AGENTS[agent],
        "run_mode": MODES[mode],
    });
    if mode > 0 {
        params["boxes"] = json!(boxes);
    }
    rpc(v, T_CREW, method::CREW_ADD, params);
    cx.notify();
}

fn submit_bot(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(Form::Bot(f)) = &v.form else {
        return;
    };
    let (tpl, team) = (f.tpl, f.team);
    let raw = value(&v.inputs.form.bot_name, cx);
    let name = if raw.is_empty() {
        "new-bot".to_string()
    } else {
        raw.split_whitespace().collect::<Vec<_>>().join("-")
    };
    v.close_overlay(window, cx);
    v.go(Page::Team, cx);
    let job = TPL[tpl].1;
    let mut ch = job.chars();
    let job = ch
        .next()
        .map(|f| f.to_lowercase().collect::<String>() + ch.as_str())
        .unwrap_or_default();
    pages::team::bot_created(v, team, &name, &job);
    cx.notify();
}

fn submit_pr(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(Form::Pr(f)) = &v.form else {
        return;
    };
    let (pick, draft) = (f.pick, f.draft);
    if !v.model.demo {
        copy_command(v, cx);
        return;
    }
    let msg = value(&v.inputs.form.pr_msg, cx);
    if msg.is_empty() {
        focus(&v.inputs.form.pr_msg.clone(), window, cx);
        return;
    }
    let mut ch = msg.chars();
    let title = ch
        .next()
        .map(|f| f.to_uppercase().collect::<String>() + ch.as_str())
        .unwrap_or_default();
    let sess = pages::ship::SESSIONS[pick.min(pages::ship::SESSIONS.len() - 1)].0;
    v.close_overlay(window, cx);
    pages::ship::drafted(v, &title, sess, draft, cx);
    v.go(Page::Ship, cx);
}

/// Live: copy the `gh` command for the picked goal.
fn copy_command(v: &mut MainView, cx: &mut Context<MainView>) {
    let Some(Form::Pr(f)) = &v.form else {
        return;
    };
    let (pick, draft) = (f.pick, f.draft);
    let Some(c) = v
        .model
        .live
        .as_deref()
        .and_then(|s| pr_candidates(s).into_iter().nth(pick))
    else {
        return;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(gh_command(&c, draft)));
    crate::toast::push(
        v,
        format!("Copied. Run it in a terminal for goal #{}", c.id),
    );
    cx.notify();
}

// ---------------------------------------------------------------- settle

/// Act on the daemon's answers (and the demo PR sheet's refill) before a
/// frame: close the sheet, select what was made and say so, or show the
/// error in the sheet.
pub fn settle(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if let Some(Form::Pr(f)) = &mut v.form
        && f.refill
    {
        f.refill = false;
        let (pick, msg) = (f.pick, v.inputs.form.pr_msg.clone());
        set(&msg, commit_msg(pick), window, cx);
    }
    let goal_sent = match &v.form {
        Some(Form::Goal(f)) => f.sent.clone(),
        _ => None,
    };
    if let Some(crew) = goal_sent {
        match v.model.replies.get(T_GOAL).cloned() {
            Some(Reply::Ok(val)) => {
                forget(v, T_GOAL);
                v.close_overlay(window, cx);
                let id = val["id"].as_i64().unwrap_or_default();
                v.go(Page::Goal, cx);
                v.select(format!("crew:{crew}"), cx);
                crate::toast::push(
                    v,
                    format!("Goal #{id} given to {crew}. The lead is planning it."),
                );
            }
            Some(Reply::Err(e)) => {
                forget(v, T_GOAL);
                if let Some(Form::Goal(f)) = &mut v.form {
                    f.sent = None;
                    f.err = Some(e);
                }
            }
            _ => {}
        }
    }
    let crew_sent = match &v.form {
        Some(Form::Crew(f)) => f.sent.clone(),
        _ => None,
    };
    if let Some(name) = crew_sent {
        match v.model.replies.get(T_CREW).cloned() {
            Some(Reply::Ok(val)) => {
                forget(v, T_CREW);
                v.close_overlay(window, cx);
                let name = val["name"].as_str().map(str::to_string).unwrap_or(name);
                v.go(Page::Session, cx);
                v.select(format!("crew:{name}"), cx);
                crate::toast::push(v, format!("Crew {name} is ready. Give it a goal."));
            }
            Some(Reply::Err(e)) => {
                forget(v, T_CREW);
                if let Some(Form::Crew(f)) = &mut v.form {
                    f.sent = None;
                    f.err = Some(e);
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- render

/// The open sheet over a dimmed window, or nothing.
pub fn render(v: &MainView, vp: Size<Pixels>, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let (w, body) = match v.form.as_ref()? {
        Form::Goal(f) if f.agent => (640., agent_sheet(v, f, cx)),
        Form::Goal(f) => (620., goal_sheet(v, f, cx)),
        Form::Crew(f) => (600., crew_sheet(v, f, cx)),
        Form::Bot(f) => (640., bot_sheet(v, f, cx)),
        Form::Pr(f) => (600., pr_sheet(v, f, cx)),
    };
    // `.modal` + `.mbox`.
    let sheet = div()
        .id("form-sheet")
        .w(px(w))
        .max_h(vp.height - px(80.))
        .overflow_y_scroll()
        .bg(c(0x1C1C1A))
        .border_1()
        .border_color(c(LINE2))
        .rounded(px(16.))
        .p(px(24.))
        .shadow(vec![BoxShadow {
            color: hsla(0., 0., 0., 0.55),
            offset: point(px(0.), px(30.)),
            blur_radius: px(80.),
            spread_radius: px(0.),
            inset: false,
        }])
        .font_family(SANS)
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(body.flex().flex_col());
    Some(
        div()
            .id("form-scrim")
            .absolute()
            .top_0()
            .left_0()
            .w(vp.width)
            .h(vp.height)
            .bg(rgba(0x0808_088C))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_overlay(window, cx);
            }))
            .child(sheet)
            .into_any_element(),
    )
}

/// `.mbox h3`
fn h3(t: impl Into<SharedString>) -> Div {
    text(t, 19., INK).font_weight(FontWeight::SEMIBOLD)
}

/// `.mbox p`
fn para(t: impl Into<SharedString>) -> Div {
    text(t, 14.5, INK2).mt(px(6.)).line_height(px(23.))
}

/// `.rlab`
fn rlab(t: impl Into<SharedString>) -> Div {
    text(t, 13., MUTE)
        .font_weight(FontWeight::MEDIUM)
        .mt(px(18.))
}

/// A labelled column of a `.g2`/`.g3` row.
fn col(label: &'static str, el: impl IntoElement) -> Div {
    div()
        .flex_1()
        .flex_basis(px(0.))
        .min_w_0()
        .flex()
        .flex_col()
        .child(rlab(label))
        .child(div().mt(px(8.)).flex().flex_col().child(el))
}

fn row() -> Div {
    div().flex().gap(px(12.))
}

/// `.mrow`
fn mrow() -> Div {
    div()
        .flex()
        .justify_end()
        .items_center()
        .gap(px(8.))
        .mt(px(18.))
}

fn err_line(e: &Option<String>) -> Option<Div> {
    e.as_ref()
        .map(|e| text(e.clone(), 13., RED).mt(px(12.)).line_height(px(19.)))
}

fn cancel(cx: &mut Context<MainView>) -> Stateful<Div> {
    button(BtnKind::Ghost)
        .id("form-cancel")
        .cursor_pointer()
        .child("Cancel")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.close_overlay(window, cx);
        }))
}

fn go_button(
    id: &'static str,
    label: impl Into<SharedString>,
    busy: bool,
    cx: &mut Context<MainView>,
    f: fn(&mut MainView, &mut Window, &mut Context<MainView>),
) -> Stateful<Div> {
    let label: SharedString = label.into();
    button(BtnKind::Primary)
        .id(id)
        .when(busy, |b| b.opacity(0.6))
        .when(!busy, |b| b.cursor_pointer())
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            if !busy {
                f(this, window, cx);
            }
        }))
}

/// A `.fi` box with a `$` before it.
fn money_box(v: &MainView, s: &Entity<InputState>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(text("$", 14., MUTE))
        .child(text_box(v, s).flex_1().min_w_0())
}

/// The New goal sheet's pick of who works on it, or the crew to start an
/// agent in.
fn who_pick(v: &MainView, f: &GoalForm, w: f32, cx: &mut Context<MainView>) -> AnyElement {
    let opts = who_options(v, f.agent);
    if opts.is_empty() {
        return text("No crews yet", 14., DIM)
            .h(px(36.))
            .flex()
            .items_center()
            .into_any_element();
    }
    let on = f.who.min(opts.len() - 1);
    dropdown_owned(
        "form-who",
        opts,
        on,
        (w, 36.),
        v,
        cx,
        std::rc::Rc::new(|this: &mut MainView, i| {
            if let Some(Form::Goal(f)) = &mut this.form {
                f.who = i;
            }
        }),
    )
    .into_any_element()
}

/// Live with no crews: the sheet offers Connect a crew instead.
fn no_crews(v: &MainView) -> bool {
    !v.model.demo && live_crews(v).is_empty()
}

fn connect_instead(cx: &mut Context<MainView>) -> Stateful<Div> {
    button(BtnKind::Primary)
        .id("form-connect")
        .cursor_pointer()
        .child("Connect a crew")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            new_crew(this, false, window, cx);
        }))
}

fn goal_sheet(v: &MainView, f: &GoalForm, cx: &mut Context<MainView>) -> Div {
    let i = &v.inputs.form;
    let busy = f.sent.is_some();
    let intro = if v.model.demo {
        "The crew lead replies with a plan. Nothing starts until you press Start."
    } else {
        "The crew lead plans it, then workers do it in their own worktrees. It stops at the budget and asks you."
    };
    // Three 180px columns in the 570px inside of a 620px sheet.
    let cw = 182.;
    let mut g3 = row()
        .child(col("Who works on it", who_pick(v, f, cw, cx)))
        .child(col("Budget", money_box(v, &i.budget)));
    if v.model.demo {
        g3 = g3.child(col(
            "Check in",
            pages::dropdown(
                "form-checkin",
                &CHECK_IN,
                f.checkin,
                (cw, 36.),
                v,
                cx,
                std::rc::Rc::new(|this: &mut MainView, i| {
                    if let Some(Form::Goal(f)) = &mut this.form {
                        f.checkin = i;
                    }
                }),
            ),
        ));
    }
    let label = if v.model.demo && f.who >= 3 {
        "Create goal"
    } else if busy {
        "Sending…"
    } else {
        "Send to the crew"
    };
    div()
        .child(h3("New goal"))
        .child(para(intro))
        .child(rlab("Goal"))
        .child(text_box(v, &i.goal).mt(px(8.)))
        .child(rlab("Done when"))
        .child(text_box(v, &i.done).mt(px(8.)))
        .child(text("Separate checks with ;", 12.5, DIM).mt(px(6.)))
        .child(g3)
        .children(err_line(&f.err))
        .when(no_crews(v), |d| {
            d.child(
                text(
                    "No crews yet. A crew is a repository and the agents that work in it.",
                    13.,
                    MUTE,
                )
                .mt(px(12.)),
            )
        })
        .child(mrow().child(cancel(cx)).child(if no_crews(v) {
            connect_instead(cx)
        } else {
            go_button("form-go", label, busy, cx, submit_goal)
        }))
}

fn agent_sheet(v: &MainView, f: &GoalForm, cx: &mut Context<MainView>) -> Div {
    let i = &v.inputs.form;
    let busy = f.sent.is_some();
    let focused = v.inputs.focused == Some(i.prompt.entity_id());
    // `.na-ta`
    let prompt = div()
        .mt(px(8.))
        .h(px(96.))
        .py(px(12.))
        .px(px(14.))
        .rounded(px(11.))
        .border_1()
        .border_color(c(if focused { BORDER_HOLD } else { LINE2 }))
        .bg(c(SEG))
        .child(
            Input::new(&i.prompt)
                .appearance(false)
                .p_0()
                .h(px(23.))
                .text_size(px(15.))
                .font_family(SANS),
        );
    let est = if v.model.demo {
        let (_, bx) = DEMO_REPOS[f.who.min(DEMO_REPOS.len() - 1)];
        vec![
            ("Usually ", "12 min".to_string()),
            ("About ", "$0.40 to $1.60".to_string()),
            ("Own worktree on ", bx.to_string()),
        ]
    } else {
        let crew = live_crews(v).get(f.who).cloned().unwrap_or_default();
        vec![
            ("The lead plans it in ", crew),
            ("Each worker gets ", "its own worktree".to_string()),
        ]
    };
    let mut est_row = div()
        .flex()
        .gap(px(16.))
        .mt(px(16.))
        .py(px(12.))
        .px(px(14.))
        .rounded(px(10.))
        .bg(c(0x151514));
    for (k, b) in est {
        est_row = est_row.child(
            div()
                .flex()
                .child(text(k, 13., MUTE).whitespace_nowrap())
                .child(
                    text(b, 13., INK)
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap(),
                ),
        );
    }
    let cw = 290.;
    div()
        .child(h3("Start an agent"))
        .when_some(f.from.clone(), |d, from| {
            d.child(
                div().mt(px(10.)).flex().child(
                    div()
                        .h(px(26.))
                        .px(px(9.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(c(LINE2))
                        .bg(c(RAI))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(icon("attach", 12., MUTE))
                        .child(text(from, 12.5, INK2)),
                ),
            )
        })
        .child(prompt)
        .child(
            row()
                .child(col(
                    if v.model.demo { "Project" } else { "Crew" },
                    who_pick(v, f, cw, cx),
                ))
                .child(col(
                    "Stop at",
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(text("$", 14., MUTE))
                        .child(text_box(v, &i.budget).w(px(90.)).flex_none())
                        .child(text("then ask you", 13., MUTE)),
                )),
        )
        .child(est_row)
        .children(err_line(&f.err))
        .child(
            mrow()
                .child(
                    text("Enter to start", 12.5, MUTE)
                        .mr_auto()
                        .whitespace_nowrap(),
                )
                .child(cancel(cx))
                .child(if no_crews(v) {
                    connect_instead(cx)
                } else {
                    go_button(
                        "form-go",
                        if busy { "Starting…" } else { "Start" },
                        busy,
                        cx,
                        submit_goal,
                    )
                }),
        )
}

fn crew_sheet(v: &MainView, f: &CrewForm, cx: &mut Context<MainView>) -> Div {
    let i = &v.inputs.form;
    let busy = f.sent.is_some();
    let intro = if f.for_bot {
        "Bots are crews here. A crew's lead plans each goal and its workers do the work, each in its own worktree. Create one with Connect a crew."
    } else {
        "A crew works in one repository: its lead plans each goal, workers do the work in their own worktrees, and your test command proves it before the pull request."
    };
    let fleet: Vec<String> = v
        .model
        .fleet
        .as_deref()
        .map(|f| f.boxes.iter().map(|b| b.view.name.clone()).collect())
        .unwrap_or_default();
    let mut boxes = div().flex().flex_wrap().gap(px(8.)).mt(px(8.));
    if fleet.is_empty() {
        boxes = boxes.child(text(
            "No boxes yet. Connect one on the Boxes page, or run on this Mac.",
            13.,
            DIM,
        ));
    }
    for (ix, name) in fleet.into_iter().enumerate() {
        let on = f.boxes.contains(&name);
        let n2 = name.clone();
        boxes = boxes.child(
            div()
                .id(("form-box", ix))
                .h(px(30.))
                .px(px(11.))
                .rounded(px(8.))
                .border_1()
                .border_color(c(if on { INK } else { LINE2 }))
                .bg(c(if on { HI } else { RAI }))
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .when(on, |d| d.child(icon("check", 11., INK)))
                .child(mono_text(name, 12.5, if on { INK } else { INK2 }))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(Form::Crew(f)) = &mut this.form {
                        if let Some(p) = f.boxes.iter().position(|b| *b == n2) {
                            f.boxes.remove(p);
                        } else {
                            f.boxes.push(n2.clone());
                        }
                    }
                    cx.notify();
                })),
        );
    }
    div()
        .child(h3("New crew"))
        .child(para(intro))
        .child(
            row()
                .child(col("Name", text_box(v, &i.crew_name)))
                .child(col("Test command", text_box(v, &i.crew_test))),
        )
        .child(rlab("Repository"))
        .child(text_box(v, &i.crew_repo).mt(px(8.)))
        .child(
            row()
                .child(col(
                    "Agent",
                    div().flex().child(seg(
                        "form-agent",
                        &["Claude", "Codex"],
                        f.agent,
                        28.,
                        cx,
                        |v, i| {
                            if let Some(Form::Crew(f)) = &mut v.form {
                                f.agent = i;
                            }
                        },
                    )),
                ))
                .child(col(
                    "Workers run on",
                    div().flex().child(seg(
                        "form-mode",
                        &["This Mac", "Boxes", "Overflow"],
                        f.mode,
                        28.,
                        cx,
                        |v, i| {
                            if let Some(Form::Crew(f)) = &mut v.form {
                                f.mode = i;
                            }
                        },
                    )),
                )),
        )
        .when(f.mode > 0, |d| {
            d.child(rlab(if f.mode == 1 {
                "Boxes"
            } else {
                "Boxes for when this Mac is full"
            }))
            .child(boxes)
        })
        .child(
            text(
                "Sign in inside claude or codex yourself; Mellifer runs your own installed binaries.",
                12.5,
                DIM,
            )
            .mt(px(14.)),
        )
        .children(err_line(&f.err))
        .child(mrow().child(cancel(cx)).child(go_button(
            "form-go",
            if busy { "Connecting…" } else { "Connect a crew" },
            busy,
            cx,
            submit_crew,
        )))
}

fn bot_sheet(v: &MainView, f: &BotForm, cx: &mut Context<MainView>) -> Div {
    let i = &v.inputs.form;
    // `.tpls`: two columns of job tiles.
    let mut tpls = div().flex().flex_wrap().gap(px(10.)).mt(px(12.));
    for (ix, (job, what, _)) in TPL.iter().enumerate() {
        let on = ix == f.tpl;
        tpls = tpls.child(
            div()
                .id(("form-tpl", ix))
                .w(px(290.))
                .py(px(12.))
                .px(px(14.))
                .rounded(px(12.))
                .border_1()
                .border_color(c(if on { INK } else { LINE2 }))
                .bg(c(if on { HI } else { RAI }))
                .cursor_pointer()
                .flex()
                .flex_col()
                .child(text(*job, 14.5, INK).font_weight(FontWeight::BOLD))
                .child(text(*what, 13., MUTE).mt(px(3.)))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if let Some(Form::Bot(f)) = &mut this.form {
                        f.tpl = ix;
                    }
                    let name = this.inputs.form.bot_name.clone();
                    set(&name, bot_name(ix), window, cx);
                    cx.notify();
                })),
        );
    }
    let teams = pages::team::team_names();
    let cw = 186.;
    let trig = TPL[f.tpl].2.to_lowercase();
    div()
        .child(h3("New bot"))
        .child(rlab("Job"))
        .child(tpls)
        .child(
            row()
                .mt(px(4.))
                .gap(px(14.))
                .child(col("Name", text_box(v, &i.bot_name)))
                .child(col(
                    "Team",
                    dropdown_owned(
                        "form-team",
                        teams.iter().map(|t| SharedString::from(*t)).collect(),
                        f.team,
                        (cw, 36.),
                        v,
                        cx,
                        std::rc::Rc::new(|this: &mut MainView, i| {
                            if let Some(Form::Bot(f)) = &mut this.form {
                                f.team = i;
                            }
                        }),
                    ),
                ))
                .child(col("Monthly budget", money_box(v, &i.bot_cap))),
        )
        .child(
            div()
                .mt(px(18.))
                .flex()
                .items_center()
                .gap(px(20.))
                .py(px(14.))
                .px(px(16.))
                .rounded(px(12.))
                .bg(c(WELL))
                .border_1()
                .border_color(c(LINE))
                .child(
                    text(
                        format!(
                            "Runs {trig}. It can open pull requests but can't merge or use secrets until you allow it. Alek owns it and gets its requests."
                        ),
                        13.5,
                        INK2,
                    )
                    .flex_1()
                    .line_height(px(21.)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .flex_none()
                        .child(cancel(cx))
                        .child(go_button("form-go", "Create bot", false, cx, submit_bot)),
                ),
        )
}

fn pr_sheet(v: &MainView, f: &PrForm, cx: &mut Context<MainView>) -> Div {
    if !v.model.demo {
        return live_pr_sheet(v, f, cx);
    }
    let i = &v.inputs.form;
    let sessions = &pages::ship::SESSIONS;
    let pick = f.pick.min(sessions.len() - 1);
    let sess = sessions[pick].0;
    let mut body = div()
        .id("form-prbody")
        .mt(px(8.))
        .min_h(px(170.))
        .py(px(12.))
        .px(px(14.))
        .rounded(px(11.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(SEG))
        .flex()
        .flex_col();
    for line in pr_body(pick) {
        body = body.child(
            mono_text(line, 13., INK)
                .min_h(px(20.))
                .line_height(px(20.)),
        );
    }
    let draft = f.draft;
    div()
        .child(h3("Draft a pull request"))
        .child(
            div()
                .flex()
                .flex_wrap()
                .mt(px(6.))
                .child(text("Written from the diff in ", 14.5, INK2))
                .child(mono_text(sess, 14., INK2))
                .child(text(". Edit anything before it goes out.", 14.5, INK2)),
        )
        .child(rlab("Session"))
        .child(div().mt(px(8.)).flex().child(dropdown_owned(
            "form-sess",
            sessions.iter().map(|s| SharedString::from(s.0)).collect(),
            pick,
            (550., 36.),
            v,
            cx,
            std::rc::Rc::new(|this: &mut MainView, i| {
                if let Some(Form::Pr(f)) = &mut this.form {
                    f.pick = i;
                    f.refill = true;
                }
            }),
        )))
        .child(rlab("Commit message"))
        .child(text_box(v, &i.pr_msg).mt(px(8.)))
        .child(rlab("Pull request"))
        .child(body)
        .child(
            mrow()
                .child(draft_check(draft, cx).mr_auto())
                .child(cancel(cx))
                .child(go_button(
                    "form-go",
                    "Commit, push and open PR",
                    false,
                    cx,
                    submit_pr,
                )),
        )
}

/// "Open as a draft" checkbox.
fn draft_check(on: bool, cx: &mut Context<MainView>) -> Stateful<Div> {
    div()
        .id("form-draft")
        .flex()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .child(
            div()
                .size(px(15.))
                .rounded(px(4.))
                .border_1()
                .border_color(c(if on { INK } else { LINE2 }))
                .bg(c(if on { INK } else { SEG }))
                .flex()
                .items_center()
                .justify_center()
                .when(on, |d| d.child(icon("check", 10., 0x121211))),
        )
        .child(text("Open as a draft", 13., MUTE))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            if let Some(Form::Pr(f)) = &mut this.form {
                f.draft = !f.draft;
            }
            cx.notify();
        }))
}

fn live_pr_sheet(v: &MainView, f: &PrForm, cx: &mut Context<MainView>) -> Div {
    let cands = v
        .model
        .live
        .as_deref()
        .map(pr_candidates)
        .unwrap_or_default();
    let head = div().child(h3("Draft a pull request"));
    if cands.is_empty() {
        let any_done = v.model.live.as_deref().is_some_and(|s| {
            s.crews
                .iter()
                .flat_map(|c| &c.goals)
                .any(|g| g.goal.status == GoalStatus::Done)
        });
        return head
            .child(para(if any_done {
                "Crews open their own pull requests: when a goal is done, melliferd merges the work, runs your test command and opens the pull request with your gh. Every finished goal already has one."
            } else {
                "Crews open their own pull requests: when a goal is done, melliferd merges the work, runs your test command and opens the pull request with your gh. No goal has finished yet."
            }))
            .child(
                mrow().child(
                    button(BtnKind::Primary)
                        .id("form-close")
                        .cursor_pointer()
                        .child("Close")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.close_overlay(window, cx);
                        })),
                ),
            );
    }
    let pick = f.pick.min(cands.len() - 1);
    let cur = &cands[pick];
    let cmd = gh_command(cur, f.draft);
    let why = cur
        .note
        .clone()
        .unwrap_or_else(|| "The daemon left no note. gh may be missing or not signed in.".into());
    head.child(para(
        "Crews open their own pull requests when a goal is done, with your gh. These goals finished without one, and melliferd has no command to retry it yet, so run this yourself.",
    ))
    .child(rlab("Goal"))
    .child(div().mt(px(8.)).flex().child(dropdown_owned(
        "form-nopr",
        cands
            .iter()
            .map(|c| SharedString::from(format!("#{} {} · {}", c.id, c.goal, c.crew)))
            .collect(),
        pick,
        (550., 36.),
        v,
        cx,
        std::rc::Rc::new(|this: &mut MainView, i| {
            if let Some(Form::Pr(f)) = &mut this.form {
                f.pick = i;
            }
        }),
    )))
    .child(rlab("Why it has none"))
    .child(text(why, 13.5, INK2).mt(px(8.)).line_height(px(20.)))
    .child(rlab("Run this in a terminal"))
    .child(
        div()
            .mt(px(8.))
            .py(px(12.))
            .px(px(14.))
            .rounded(px(11.))
            .border_1()
            .border_color(c(LINE2))
            .bg(c(SEG))
            .child(mono_text(cmd, 12.5, INK).line_height(px(19.))),
    )
    .child(
        mrow()
            .child(draft_check(f.draft, cx).mr_auto())
            .child(cancel(cx))
            .child(go_button("form-go", "Copy command", false, cx, submit_pr)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_matches_the_prototype() {
        assert_eq!(slug("Make checkout 2× faster"), "checkout-2-faster");
        assert_eq!(slug("@mira please fix the login loop now"), "fix-the-login");
        assert_eq!(slug("!!!"), "task");
    }

    #[test]
    fn budgets() {
        assert_eq!(parse_budget(""), Ok(None));
        assert_eq!(parse_budget("$12.5"), Ok(Some(12.5)));
        assert!(parse_budget("0").is_err());
        assert!(parse_budget("ten").is_err());
    }

    #[test]
    fn crew_names() {
        assert!(check_crew_name("api-server").is_ok());
        assert!(check_crew_name("").is_err());
        assert!(check_crew_name("my crew").is_err());
        assert!(check_crew_name("--x").is_err());
    }

    #[test]
    fn criteria_split_on_semicolons() {
        assert_eq!(criteria("a; b ;; c"), vec!["a", "b", "c"]);
    }

    #[test]
    fn gh_command_quotes_everything() {
        let c = NoPr {
            id: 7,
            goal: "Fix Bob's loop".into(),
            crew: "api".into(),
            repo: "/src/my repo".into(),
            branch: "mellifer/goal-7-fix".into(),
            note: None,
        };
        let cmd = gh_command(&c, true);
        assert!(cmd.starts_with("cd '/src/my repo' && git push -u origin 'mellifer/goal-7-fix'"));
        assert!(cmd.contains("gh pr create --draft --head 'mellifer/goal-7-fix'"));
        assert!(cmd.contains(r"--title 'Fix Bob'\''s loop'"));
        assert!(!gh_command(&c, false).contains("--draft"));
    }

    #[test]
    fn demo_commit_message_and_body() {
        assert_eq!(commit_msg(1), "make checkout 2× faster");
        let body = pr_body(1);
        assert!(body.contains(&"- src/checkout/cart.ts".to_string()));
        assert!(body.contains(&"Make checkout 2× faster.".to_string()));
    }
}
