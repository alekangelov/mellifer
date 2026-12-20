//! JSON-RPC method dispatch.

use mellifer_core::{Author, ChatCommand, GoalStatus, GoalTarget, RunStatus, parse_chat};
use mellifer_protocol::{
    APP_ERROR, ChatListParams, ChatSendParams, CrewAddParams, CrewInfo, CrewUpdateParams, CrewView,
    EventView, GoalBudgetParams, GoalCreateParams, GoalView, INVALID_PARAMS, METHOD_NOT_FOUND,
    PingResult, RpcError, RunEventsParams, RunParams, StatusResult, TargetParams, method,
};
use mellifer_store::NewCrew;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{Daemon, Error, lifecycle};

type R = Result<Value, RpcError>;

fn params<T: DeserializeOwned>(v: Value) -> Result<T, RpcError> {
    let v = if v.is_null() {
        Value::Object(Default::default())
    } else {
        v
    };
    serde_json::from_value(v).map_err(|e| RpcError::new(INVALID_PARAMS, format!("bad params: {e}")))
}

/// A crew with its agent, as `crew.*` methods return it.
fn crew_info(
    s: &mellifer_store::Store,
    crew: mellifer_core::Crew,
) -> mellifer_store::Result<CrewInfo> {
    Ok(CrewInfo {
        agent: s.crew_agent(crew.id)?,
        crew,
    })
}

fn ok<T: Serialize>(v: T) -> R {
    serde_json::to_value(v).map_err(|e| RpcError::new(APP_ERROR, e.to_string()))
}

impl From<Error> for RpcError {
    fn from(e: Error) -> Self {
        RpcError::new(APP_ERROR, e.to_string())
    }
}

pub fn handle(d: &Daemon, m: &str, p: Value) -> R {
    match m {
        method::PING => ok(PingResult {
            version: mellifer_protocol::VERSION.into(),
            pid: std::process::id(),
        }),
        method::CREW_ADD => {
            let p: CrewAddParams = params(p)?;
            let repo = mellifer_worktree::repo_root(&p.repo)
                .map_err(|e| RpcError::new(APP_ERROR, e.to_string()))?;
            let mut c = NewCrew::new(p.name, repo);
            c.test_cmd = p.test_cmd.filter(|s| !s.trim().is_empty());
            c.model = p.model.filter(|s| !s.trim().is_empty());
            c.agent = p.agent.unwrap_or_default();
            if let Some(v) = p.checkin_minutes {
                c.checkin_minutes = v.max(1);
            }
            if let Some(v) = p.max_parallel {
                c.max_parallel = v.max(1);
            }
            if let Some(v) = p.default_budget_usd {
                c.default_budget_usd = v;
            }
            ok(d.db(|s| {
                let crew = s.add_crew(&c)?;
                crew_info(s, crew)
            })?)
        }
        method::CREW_LIST => ok(d.db(|s| {
            s.crews()?
                .into_iter()
                .map(|c| crew_info(s, c))
                .collect::<mellifer_store::Result<Vec<_>>>()
        })?),
        method::CREW_UPDATE => {
            let p: CrewUpdateParams = params(p)?;
            let crew = d.db(|s| {
                let mut c = s
                    .crew_by_name(&p.name)?
                    .ok_or_else(|| mellifer_store::Error::NotFound(format!("crew {:?}", p.name)))?;
                if let Some(t) = p.test_cmd {
                    c.test_cmd = Some(t).filter(|s| !s.trim().is_empty());
                }
                if let Some(m) = p.model {
                    c.model = Some(m).filter(|s| !s.trim().is_empty());
                }
                if let Some(v) = p.checkin_minutes {
                    c.checkin_minutes = v.max(1);
                }
                if let Some(v) = p.max_parallel {
                    c.max_parallel = v.max(1);
                }
                if let Some(v) = p.default_budget_usd {
                    c.default_budget_usd = v;
                }
                if let Some(a) = p.agent {
                    s.set_crew_agent(c.id, a)?;
                }
                let crew = s.update_crew(&c)?;
                crew_info(s, crew)
            })?;
            d.wake();
            ok(crew)
        }
        method::GOAL_CREATE => {
            let p: GoalCreateParams = params(p)?;
            ok(lifecycle::create_goal(
                d,
                &p.crew,
                &p.text,
                p.done_when.as_deref(),
                p.budget_usd,
                true,
            )?)
        }
        method::GOAL_BUDGET => {
            let p: GoalBudgetParams = params(p)?;
            ok(lifecycle::set_budget(d, p.goal_id, p.usd)?)
        }
        method::STATUS => ok(status(d)?),
        method::PAUSE | method::RESUME => {
            let p: TargetParams = params(p)?;
            let goals = lifecycle::resolve_targets(d, p.crew.as_deref(), p.goal_id)?;
            let mut out = Vec::new();
            for g in goals {
                out.push(if m == method::PAUSE {
                    lifecycle::pause_goal(d, g, "paused by you")?
                } else {
                    lifecycle::resume_goal(d, g)?
                });
            }
            ok(out)
        }
        method::RUN_STOP => {
            let p: RunParams = params(p)?;
            ok(lifecycle::stop_run(d, p.run_id)?)
        }
        method::RUN_EVENTS => {
            let p: RunEventsParams = params(p)?;
            let evs = d.db(|s| s.events(p.run_id, p.after_seq, p.limit.min(5000)))?;
            ok(evs
                .into_iter()
                .map(|e| EventView {
                    seq: e.seq,
                    at: e.at,
                    event: serde_json::from_str(&e.json).unwrap_or(Value::String(e.json)),
                })
                .collect::<Vec<_>>())
        }
        method::CHAT_LIST => {
            let p: ChatListParams = params(p)?;
            let crew = lifecycle::crew_named(d, &p.crew)?;
            ok(d.db(|s| s.checkins(crew.id, p.after_id, p.limit.min(5000)))?)
        }
        method::CHAT_SEND => {
            let p: ChatSendParams = params(p)?;
            ok(chat_send(d, &p.crew, &p.text)?)
        }
        method::SHUTDOWN => {
            d.request_shutdown();
            ok(true)
        }
        other => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("unknown method {other:?}"),
        )),
    }
}

/// Handle one crew-chat line. Returns the check-ins it posted.
pub fn chat_send(
    d: &Daemon,
    crew_name: &str,
    text: &str,
) -> Result<Vec<mellifer_core::CheckIn>, Error> {
    let crew = lifecycle::crew_named(d, crew_name)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::Invalid("message is empty".into()));
    }
    let mut posted = vec![d.db(|s| s.add_checkin(crew.id, None, Author::You, text))?];
    let mut say = |msg: String| -> Result<(), Error> {
        posted.push(d.db(|s| s.add_checkin(crew.id, None, Author::Crew, &msg))?);
        Ok(())
    };
    let target = |t: GoalTarget| match t {
        GoalTarget::All => lifecycle::resolve_targets(d, Some(&crew.name), None),
        GoalTarget::One(id) => lifecycle::resolve_targets(d, Some(&crew.name), Some(id)),
    };
    match parse_chat(text) {
        ChatCommand::Note(_) => {}
        ChatCommand::Invalid(e) => say(e)?,
        ChatCommand::Status => say(lifecycle::standup_text(d, &crew)?)?,
        ChatCommand::Goal {
            text,
            done_when,
            budget_usd,
        } => {
            // create_goal posts its own check-in; don't echo "you" twice.
            lifecycle::create_goal(
                d,
                &crew.name,
                &text,
                done_when.as_deref(),
                budget_usd,
                false,
            )?;
        }
        ChatCommand::Pause(t) => {
            let goals = target(t)?;
            if goals.is_empty() {
                say("No open goals to pause.".into())?;
            }
            for g in goals {
                lifecycle::pause_goal(d, g, "paused by you")?;
            }
        }
        ChatCommand::Resume(t) => {
            let goals = target(t)?;
            let goals: Vec<_> = goals
                .into_iter()
                .filter(|g| g.status == GoalStatus::Paused || has_stopped_runs(d, g.id))
                .collect();
            if goals.is_empty() {
                say("Nothing to resume.".into())?;
            }
            for g in goals {
                lifecycle::resume_goal(d, g)?;
            }
        }
        ChatCommand::Budget { target: t, usd } => {
            let goals = target(t)?;
            if goals.is_empty() {
                say("No open goals to change.".into())?;
            }
            for g in goals {
                lifecycle::set_budget(d, g.id, usd)?;
            }
        }
    }
    // Pick up what the lifecycle posted after our own line.
    let first = posted[0].id;
    let all = d.db(|s| s.checkins(crew.id, first - 1, 1000))?;
    Ok(all)
}

fn has_stopped_runs(d: &Daemon, goal_id: i64) -> bool {
    d.db(|s| s.runs_for_goal(goal_id))
        .map(|rs| rs.iter().any(|r| r.status == RunStatus::Stopped))
        .unwrap_or(false)
}

fn start_of_today() -> i64 {
    use chrono::{Local, TimeZone};
    let today = Local::now().date_naive();
    today
        .and_hms_opt(0, 0, 0)
        .and_then(|t| Local.from_local_datetime(&t).earliest())
        .map(|t| t.timestamp())
        .unwrap_or(0)
}

pub fn status(d: &Daemon) -> Result<StatusResult, Error> {
    let day_ago = mellifer_store::now() - 86_400;
    let (crews, today_usd) = d.db(|s| {
        let mut out = Vec::new();
        for crew in s.crews()? {
            let mut goals = Vec::new();
            for goal in s.goals(Some(crew.id), false)? {
                if goal.status.is_open() || goal.updated_at >= day_ago {
                    let runs = s.runs_for_goal(goal.id)?;
                    goals.push(GoalView { goal, runs });
                }
            }
            out.push(CrewView { crew, goals });
        }
        Ok((out, s.spent_since(start_of_today())?))
    })?;
    let (mut running, mut queued, mut needs_you) = (0, 0, 0);
    for g in crews.iter().flat_map(|c| &c.goals) {
        if g.goal.status == GoalStatus::Paused {
            needs_you += 1;
        }
        if !g.goal.status.is_open() {
            continue;
        }
        for r in &g.runs {
            match r.status {
                RunStatus::Running => running += 1,
                RunStatus::Queued => queued += 1,
                RunStatus::Stopped if g.goal.status != GoalStatus::Paused => needs_you += 1,
                _ => {}
            }
        }
    }
    let keeping_awake = d
        .inner
        .awake
        .lock()
        .map(|mut a| a.is_held())
        .unwrap_or(false);
    Ok(StatusResult {
        version: mellifer_protocol::VERSION.into(),
        pid: std::process::id(),
        hostname: nix::unistd::gethostname()
            .ok()
            .and_then(|h| h.into_string().ok())
            .map(|h| h.trim_end_matches(".local").to_string())
            .unwrap_or_else(|| "this-mac".into()),
        crews,
        running,
        queued,
        needs_you,
        today_usd,
        keeping_awake,
    })
}
