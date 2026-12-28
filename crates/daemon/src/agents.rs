//! Which agents there are, here and on boxes, and what is known of them: the
//! built-in descriptions, the user's own, and what each said about itself
//! when it last ran. Listing starts none of them.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mellifer_core::agents::{built_in, id_for};
use mellifer_core::remote::{REMOTE_PATH, printable, program_word};
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{Agent, AgentHere, AgentInfo, BoxHost, How, OwnAgent, Session, SessionKind};
use mellifer_protocol::agents::{
    ALLOWED, ALLOWED_STARTS, ANSWER, AgentOpenParams, AgentParams, AgentTest, AgentsParams,
    AllowedParams, AnswerParams, FORGET, FORGET_STARTS, FolderParams, ForgetParams, LIST, OPEN,
    REMOVE, SAVE, START, TEST,
};
use mellifer_protocol::{AgentOptions, ChatMessage, CommandInfo, ModelInfo, RpcError};
use mellifer_runner_acp::{About, End, Error as RunError, RunConfig};
use mellifer_store::AgentSeen;
use serde_json::Value;

use crate::api::{R, ok, params};
use crate::{Daemon, Error, Result, boxes, chats, gate};

/// What was found on a box is good for this long.
const KEEP: Duration = Duration::from_secs(60);

/// The programs found on boxes, by box name and program.
pub(crate) type Found = Mutex<HashMap<(String, String), (Instant, Option<String>)>>;

pub(crate) async fn handle(d: &Daemon, m: &str, p: &Value) -> Option<R> {
    let p = p.clone();
    Some(match m {
        LIST => answer(list(d, p).await),
        SAVE => answer(save(d, p).await),
        REMOVE => answer(params(p).map(|p: AgentParams| remove(d, &p.id))),
        TEST => answer(test(d, p).await),
        OPEN => answer(params(p).map(|p| open(d, &p))),
        ANSWER => answer(
            params(p).map(|p: AnswerParams| match p.question.starts_with(START) {
                true => gate::answer(d, p.id, p.goal, &p.question, &p.choice, &p.by),
                false => crate::asks::answer(d, &p),
            }),
        ),
        FORGET_STARTS => {
            answer(params(p).map(|p: FolderParams| gate::forget(d, Path::new(&p.path))))
        }
        ALLOWED_STARTS => {
            answer(params(p).map(|p: FolderParams| gate::list(d, Path::new(&p.path))))
        }
        ALLOWED => answer(params(p).map(|p: AllowedParams| d.db(|s| s.allowed(p.project_id)))),
        FORGET => answer(params(p).map(|p: ForgetParams| d.db(|s| s.forget_allowed(p.id)))),
        _ => return None,
    })
}

type Step<T> = std::result::Result<Result<T>, RpcError>;

fn answer<T: serde::Serialize>(r: Step<T>) -> R {
    ok(r??)
}

/// Every agent, claude and codex first, the user's own last.
fn all(d: &Daemon) -> Result<Vec<AgentInfo>> {
    let own = d.db(|s| s.own_agents())?;
    let mut all = built_in().to_vec();
    all.extend(own.iter().map(OwnAgent::info));
    Ok(all)
}

/// The description of the agent of a chat, if it can hold one.
pub(crate) fn of_chat(d: &Daemon, kind: SessionKind) -> Result<AgentInfo> {
    let bad = |e: String| Err(Error::Invalid(e));
    let Some(agent) = kind.agent() else {
        return bad("a terminal has no agent".into());
    };
    let Some(info) = all(d)?.into_iter().find(|a| a.id == agent) else {
        return bad(format!(
            "This chat's agent, {agent}, isn't in the list of agents any more. Add it again, or \
             pick another one."
        ));
    };
    if !info.can.chat {
        return bad(format!("{} only runs in a terminal.", info.name));
    }
    Ok(info)
}

/// What `kind` does here, or on a box, in a chat that is set to `mode`. The
/// app hears the same from [`look`].
pub(crate) fn fit(d: &Daemon, kind: SessionKind, on_box: bool, mode: ChatMode) -> ChatMode {
    let Some(agent) = kind.agent() else {
        return mode;
    };
    let mut can = agent.can();
    if !on_box {
        can.on_this_computer(agent, codex_waits(d));
    }
    can.fit(mode)
}

fn codex_waits(d: &Daemon) -> bool {
    let order = std::sync::atomic::Ordering::Relaxed;
    d.inner.codex_waits.load(order)
}

/// Only what can be stopped, continued and held in a sandbox works where
/// nobody watches.
pub(crate) fn for_crew(agent: Agent) -> Result<()> {
    if agent.can().crew {
        return Ok(());
    }
    let can: Vec<_> = built_in().iter().filter(|a| a.can.crew).collect();
    let can: Vec<_> = can.iter().map(|a| a.name.as_str()).collect();
    Err(Error::Invalid(format!(
        "{} can't work in a crew: nobody watches there, and Mellifer can't hold it in a sandbox. \
         These can: {}.",
        agent.label(),
        can.join(", ")
    )))
}

fn known(seen: &AgentSeen) -> About {
    serde_json::from_str(&seen.json).unwrap_or_default()
}

/// `info` with what the agent said about itself.
fn here(mut info: AgentInfo, seen: &AgentSeen) -> AgentHere {
    let about = known(seen);
    if info.how == How::Acp && about.protocol > 0 {
        let c = &mut info.can;
        c.known = true;
        c.models = !about.model.picks.is_empty();
        c.effort = !about.effort.picks.is_empty();
        c.plan = about.plan_mode().is_some();
        c.cost = about.cost;
        c.tokens = about.tokens;
        c.images = about.images;
        c.commands = !about.commands.is_empty();
        c.resume = about.goes_on();
        let mut say = |yes: bool, t: &str| {
            if !yes {
                c.notes.push(t.into());
            }
        };
        say(
            about.plan_mode().is_some(),
            "No \"plan only\": it has no mode that only reads.",
        );
        say(about.images, "Pictures can't be sent to it.");
        say(
            about.goes_on(),
            "It can't continue its own sessions, so it is told the conversation again each time.",
        );
        say(
            !about.is_unasked(),
            "It is set to a mode in which it doesn't ask before it acts.",
        );
    }
    AgentHere {
        agent: info,
        path: None,
        version: about.version,
        problem: None,
        tried_at: seen.tried_at,
    }
}

/// The box a project is on. `None`: this computer.
fn place(d: &Daemon, project: Option<i64>) -> Result<Option<BoxHost>> {
    d.db(|s| {
        let Some(p) = project else { return Ok(None) };
        let name = s.project(p)?.box_name;
        name.map(|n| s.box_named(&n)).transpose()
    })
}

/// The program of `a` on this computer. Tests and the user can have another
/// `claude` and `codex`.
fn program(d: &Daemon, a: &AgentInfo) -> std::path::PathBuf {
    match a.how {
        How::Claude => d.inner.cfg.claude_bin.clone(),
        How::Codex => d.inner.cfg.codex_bin.clone(),
        _ => mellifer_sys::expand_home(a.command.first().map_or("", String::as_str)),
    }
}

fn find_here(d: &Daemon, a: &mut AgentHere) {
    match mellifer_sys::program::installed(&program(d, &a.agent)) {
        Some(Ok(p)) => a.path = Some(p.to_string_lossy().into_owned()),
        Some(Err(e)) => a.problem = Some(e.to_string()),
        None => {}
    }
}

/// Where each of `bins` is on a box, in order. `Err`: it can't be reached.
async fn find_on(
    d: &Daemon,
    host: &BoxHost,
    bins: &[&str],
) -> std::result::Result<Vec<Option<String>>, String> {
    let key = |b: &str| (host.name.clone(), b.to_string());
    let kept = |bins: &[&str]| -> Option<Vec<Option<String>>> {
        let all = d.inner.agents.lock().unwrap_or_else(|p| p.into_inner());
        bins.iter()
            .map(|b| {
                let (at, p) = all.get(&key(b))?;
                (at.elapsed() < KEEP).then(|| p.clone())
            })
            .collect()
    };
    if let Some(k) = kept(bins) {
        return Ok(k);
    }
    let words: Vec<String> = bins.iter().map(|b| program_word(b)).collect();
    // A line for each, whatever the box itself prints around them.
    let script = format!(
        "{REMOTE_PATH}; for b in {}; do printf 'mellifer-at %s\\n' \"$(command -v -- \"$b\")\"; done",
        words.join(" ")
    );
    let out = boxes::ssh_sh(d, host, &script, Duration::from_secs(20)).await;
    let lines = out.stdout.lines();
    let found: Vec<_> = lines
        .filter_map(|l| l.strip_prefix("mellifer-at"))
        // Not an alias or a function: a file.
        .map(|p| Some(printable(p.trim(), 500)).filter(|p| p.starts_with('/')))
        .collect();
    if !out.ok() || found.len() != bins.len() {
        return Err(format!("{} can't be reached.", host.name));
    }
    let mut all = d.inner.agents.lock().unwrap_or_else(|p| p.into_inner());
    all.retain(|_, (at, _)| at.elapsed() < KEEP);
    for (b, p) in bins.iter().zip(&found) {
        all.insert(key(b), (Instant::now(), p.clone()));
    }
    Ok(found)
}

/// Whether the agent's program is on that box.
pub(crate) async fn is_on(d: &Daemon, host: &BoxHost, a: &AgentInfo) -> Result<bool> {
    let bin = a.command.first().map_or("", String::as_str);
    let r = find_on(d, host, &[bin]).await.map_err(Error::Invalid)?;
    Ok(r.first().is_some_and(Option::is_some))
}

async fn look(d: &Daemon, infos: Vec<AgentInfo>, host: Option<&BoxHost>) -> Result<Vec<AgentHere>> {
    let on = host.map(|h| h.name.as_str());
    let mut out = d.db(|s| {
        let one = |a: AgentInfo| Ok(here(a.clone(), &s.agent_seen(a.id, on)?));
        infos
            .into_iter()
            .map(one)
            .collect::<mellifer_store::Result<Vec<_>>>()
    })?;
    let Some(host) = host else {
        for a in &mut out {
            find_here(d, a);
            a.agent.can.on_this_computer(a.agent.id, codex_waits(d));
        }
        return Ok(out);
    };
    let bins: Vec<String> = out
        .iter()
        .map(|a| a.agent.command.first().cloned().unwrap_or_default())
        .collect();
    let bins: Vec<&str> = bins.iter().map(String::as_str).collect();
    match find_on(d, host, &bins).await {
        Ok(found) => out.iter_mut().zip(found).for_each(|(a, p)| a.path = p),
        Err(e) => out.iter_mut().for_each(|a| a.problem = Some(e.clone())),
    }
    Ok(out)
}

async fn list(d: &Daemon, p: Value) -> Step<Vec<AgentHere>> {
    let p: AgentsParams = params(p)?;
    let host = place(d, p.project_id)?;
    Ok(look(d, all(d)?, host.as_ref()).await)
}

async fn one(d: &Daemon, id: &str, host: Option<&BoxHost>) -> Result<AgentHere> {
    let agent = Agent::read(id);
    let info = all(d)?.into_iter().find(|a| a.id == agent);
    let info = info.ok_or_else(|| Error::Invalid(format!("there is no agent called {id}")))?;
    let mut found = look(d, vec![info], host).await?;
    found
        .pop()
        .ok_or_else(|| Error::Invalid(format!("there is no agent called {id}")))
}

async fn save(d: &Daemon, p: Value) -> Step<AgentHere> {
    let mut a: OwnAgent = params(p)?;
    a.check().map_err(Error::Invalid)?;
    let a = d.db(|s| {
        let own = s.own_agents()?;
        if a.id.is_empty() {
            // Nor one that old chats still have.
            let used = s.sessions()?;
            let mut taken: Vec<&str> = used.iter().map(|c| c.kind.as_str()).collect();
            taken.extend(own.iter().map(|o| o.id.as_str()));
            taken.extend(built_in().iter().map(|b| b.id.as_str()));
            a.id = id_for(&a.name, &taken);
        } else if !own.iter().any(|o| o.id == a.id) {
            return Err(mellifer_store::Error::Invalid(
                "this agent isn't one of your own".into(),
            ));
        }
        s.save_own_agent(&a)?;
        Ok(a)
    })?;
    d.wake();
    Ok(one(d, &a.id, None).await)
}

fn remove(d: &Daemon, id: &str) -> Result<bool> {
    let r = d.db(|s| s.remove_own_agent(id));
    d.wake();
    r
}

/// The chats, models and commands an agent named when it last ran there.
pub(crate) fn options(d: &Daemon, a: &AgentInfo, on: Option<&str>) -> Result<AgentOptions> {
    let about = known(&d.db(|s| s.agent_seen(a.id, on))?);
    let efforts: Vec<String> = about.effort.picks.iter().map(|p| p.id.clone()).collect();
    let mut models = vec![ModelInfo {
        id: String::new(),
        name: "Default".into(),
        about: format!("What your {} is set to", a.name),
        efforts: efforts.clone(),
    }];
    models.extend(about.model.picks.into_iter().map(|m| ModelInfo {
        id: m.id,
        name: m.name,
        about: m.about,
        efforts: efforts.clone(),
    }));
    let commands = about.commands.into_iter().map(|c| CommandInfo {
        name: format!("/{}", c.id),
        about: c.about,
    });
    Ok(AgentOptions {
        models,
        commands: commands.collect(),
    })
}

/// Keep what an agent said about itself.
pub(crate) fn note(d: &Daemon, a: Agent, on: Option<&str>, about: &About, worked: bool) {
    let r = d.db(|s| {
        if about.protocol > 0 {
            let mut about = about.clone();
            // Costs are only told once there are some.
            let old = known(&s.agent_seen(a, on)?);
            if old.version == about.version {
                about.cost |= old.cost;
                about.tokens |= old.tokens;
                // Not told again when a session goes on.
                if about.commands.is_empty() {
                    about.commands.clone_from(&old.commands);
                }
            }
            if about != old {
                s.see_agent(a, on, &serde_json::to_string(&about).unwrap_or_default())?;
            }
        }
        if worked { s.tried_agent(a, on) } else { Ok(()) }
    });
    if let Err(e) = r {
        eprintln!("melliferd: agent {a}: {e}");
    }
}

/// Start it once, without a message, in a folder with nothing in it.
async fn test(d: &Daemon, p: Value) -> Step<AgentTest> {
    let p: AgentParams = params(p)?;
    let host = place(d, p.project_id)?;
    let host = host.as_ref();
    let a = one(d, &p.id, host).await?;
    let name = a.agent.name.clone();
    let on = host.map_or("this computer", |h| h.name.as_str());
    let (good, text) = if let Some(e) = &a.problem {
        (false, e.clone())
    } else if a.path.is_none() {
        let bin = a.agent.command.first().map_or("", String::as_str);
        let bin = printable(bin, 200);
        (false, format!("There is no program called {bin} on {on}."))
    } else if a.agent.how != How::Acp {
        (true, format!("{name} is installed on {on}."))
    } else {
        match probe(d, &a.agent, host).await {
            Err(e) => (false, printable(&e.to_string(), 2000)),
            Ok((End::Done, about)) => {
                note(d, a.agent.id, host.map(|h| h.name.as_str()), &about, true);
                (true, found_out(&name, &about))
            }
            Ok((end, _)) => (
                false,
                match end {
                    End::Failed(e) => printable(&e, 2000),
                    _ => format!("{name} stopped before it said anything."),
                },
            ),
        }
    };
    Ok(one(d, &p.id, host).await.map(|agent| AgentTest {
        ok: good,
        text,
        agent,
    }))
}

fn found_out(name: &str, about: &About) -> String {
    let mut has = Vec::new();
    match about.model.picks.len() {
        0 => {}
        1 => has.push("1 model".to_string()),
        n => has.push(format!("{n} models")),
    }
    if about.plan_mode().is_some() {
        has.push("a mode that only reads".into());
    }
    if about.images {
        has.push("pictures".into());
    }
    if about.goes_on() {
        has.push("sessions it can continue".into());
    }
    let has = match has.is_empty() {
        true => String::new(),
        false => format!(" It has {}.", has.join(", ")),
    };
    let version = about.version.as_deref().unwrap_or_default();
    let version = match version.is_empty() {
        true => String::new(),
        false => format!(" {version}"),
    };
    format!("{name}{version} answers.{has} No message was sent to its model.")
}

async fn probe(d: &Daemon, a: &AgentInfo, host: Option<&BoxHost>) -> Result<(End, About)> {
    let bad = |e: RunError| Error::Invalid(e.to_string());
    let empty = tempfile::tempdir()?;
    let mut cfg = RunConfig::new(a.id, a.command.clone(), empty.path());
    if let Some(h) = host {
        let script = "mkdir -p -- \"$HOME/.mellifer/agent-test\" && cd -- \"$HOME/.mellifer/agent-test\" && pwd -P";
        let out = boxes::ssh_sh(d, h, script, Duration::from_secs(20)).await;
        let dir = out.stdout.trim().lines().last().unwrap_or("").to_string();
        if !out.ok() || !dir.starts_with('/') {
            return Err(Error::Invalid(format!("{} can't be reached.", h.name)));
        }
        let mut r = boxes::remote_for(d, h, &dir);
        // Nothing that has to survive a cut.
        r.link = None;
        cfg.cwd = dir.into();
        cfg.remote = Some(r);
    }
    cfg.name = a.name.clone();
    cfg.patience = Duration::from_secs(40);
    let run = gate::acp(d, &cfg).await?;
    let handle = run.handle();
    let out = run.wait().await.map_err(bad)?;
    handle.stop_group();
    Ok((out.end, out.about))
}

/// A terminal that runs the agent, or its sign-in, instead of the shell. The
/// app starts it.
fn open(d: &Daemon, p: &AgentOpenParams) -> Result<Session> {
    let agent = Agent::read(&p.id);
    let a = all(d)?.into_iter().find(|a| a.id == agent);
    let a = a.ok_or_else(|| Error::Invalid(format!("there is no agent called {}", p.id)))?;
    let on = place(d, Some(p.project_id))?;
    let mut run = match a.how {
        How::Terminal => a.command.clone(),
        _ if p.sign_in && !a.sign_in.is_empty() => a.sign_in.clone(),
        // Its arguments are for talking to Mellifer.
        _ => a.command.iter().take(1).cloned().collect(),
    };
    if let (None, Some(bin)) = (&on, run.first_mut()) {
        let own = match a.how {
            How::Claude | How::Codex => program(d, &a),
            _ => mellifer_sys::expand_home(bin),
        };
        if Path::new(bin.as_str()) != own {
            *bin = own.to_string_lossy().into_owned();
        }
    }
    let (kind, none) = (SessionKind::Terminal, ChatMessage::default());
    let s = chats::create(d, p.project_id, kind, ChatOptions::default(), none)?;
    let s = d.db(|st| {
        st.rename_session(s.id, &a.name)?;
        st.set_session_run(s.id, &run)?;
        st.session(s.id)
    })?;
    d.wake();
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_it_said_decides_what_it_can() {
        let gemini = Agent::read("gemini").info().unwrap().clone();
        let a = here(gemini.clone(), &AgentSeen::default());
        assert!(!a.agent.can.known && a.version.is_none());
        let seen = |json: &str| AgentSeen {
            json: json.into(),
            tried_at: Some(5),
        };
        let a = here(
            gemini.clone(),
            &seen(r#"{"protocol":1,"version":"9","load":true,"new":[]}"#),
        );
        let c = &a.agent.can;
        assert!(c.known && c.resume && !c.images && !c.crew);
        assert!(c.notes.iter().any(|n| n.contains("Pictures")));
        assert_eq!((a.version.as_deref(), a.tried_at), (Some("9"), Some(5)));
        // Another version of us wrote it.
        assert!(!here(gemini, &seen("no json")).agent.can.known);
        // Nobody changes what claude can do.
        let claude = Agent::Claude.info().unwrap().clone();
        assert_eq!(
            here(claude.clone(), &seen(r#"{"protocol":1}"#)).agent,
            claude
        );
    }

    #[test]
    fn crews_are_for_those_that_can_be_held() {
        assert!(for_crew(Agent::Claude).is_ok() && for_crew(Agent::Codex).is_ok());
        let e = for_crew(Agent::read("gemini")).unwrap_err().to_string();
        assert!(e.starts_with("Gemini CLI can't") && e.contains("Claude, Codex"));
        assert!(for_crew(Agent::read("mine")).is_err());
    }
}
