//! JSON-RPC method dispatch.

use mellifer_core::{Author, ChatCommand, GoalStatus, GoalTarget, RunStatus, parse_chat};
use mellifer_protocol::files::TransferParams;
use mellifer_protocol::phone::PhoneOnParams;
use mellifer_protocol::review;
use mellifer_protocol::ship;
use mellifer_protocol::{
    APP_ERROR, AgentOptionsParams, AwayParams, BoxAddParams, BoxAutoPortsParams, BoxConnectParams,
    BoxConnectingParams, BoxForwardParams, BoxNameParams, BoxReleaseParams, BoxRentParams,
    BoxTrustParams, BoxUnforwardParams, BoxView, ChatListParams, ChatMessage, ChatSendParams,
    CrewAddParams, CrewBoxes, CrewInfo, CrewUpdateParams, CrewView, EventView, GoalBudgetParams,
    GoalCreateParams, GoalView, INVALID_PARAMS, IdParams, METHOD_NOT_FOUND, PingResult,
    ProjectAddParams, RpcError, RunEventsParams, RunParams, SessionCreateParams,
    SessionEventsParams, SessionMoveParams, SessionSeenParams, SessionSendParams,
    SessionTextParams, SessionUnqueueParams, SessionUpdateParams, StatusInfo, StatusResult,
    TargetParams, method,
};
use mellifer_store::NewCrew;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    Daemon, Error, box_files, boxes, carry, catalog, chats, connect, ends, homes, lifecycle, phone,
    ports, rent,
};

pub(crate) type R = Result<Value, RpcError>;

pub(crate) fn params<T: DeserializeOwned>(v: Value) -> Result<T, RpcError> {
    let v = if v.is_null() {
        Value::Object(Default::default())
    } else {
        v
    };
    serde_json::from_value(v).map_err(|e| RpcError::new(INVALID_PARAMS, format!("bad params: {e}")))
}

/// A crew with its agent and boxes, as `crew.*` methods return it.
fn crew_info(
    s: &mellifer_store::Store,
    crew: mellifer_core::Crew,
) -> mellifer_store::Result<CrewInfo> {
    let (boxes, run_mode) = s.crew_boxes(crew.id)?;
    Ok(CrewInfo {
        agent: s.crew_agent(crew.id)?,
        boxes,
        run_mode,
        crew,
    })
}

/// Box names for a crew: each must be a box that exists; no repeats.
fn crew_box_list(
    s: &mellifer_store::Store,
    names: &[String],
) -> mellifer_store::Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for n in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        if s.box_by_name(n)?.is_none() {
            return Err(mellifer_store::Error::Invalid(format!(
                "no box named {n:?}; add it with `mellifer box add {n} <ssh-destination>`"
            )));
        }
        if !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    Ok(out)
}

pub(crate) fn ok<T: Serialize>(v: T) -> R {
    serde_json::to_value(v).map_err(|e| RpcError::new(APP_ERROR, e.to_string()))
}

/// [`ok`] without a copy of every event: they are most of it.
fn feed(mut f: mellifer_protocol::SessionFeed) -> R {
    let events = std::mem::take(&mut f.events);
    let events: Vec<Value> = events
        .into_iter()
        .map(|e| {
            let mut o = serde_json::Map::new();
            o.insert("seq".into(), e.seq.into());
            o.insert("at".into(), e.at.into());
            o.insert("event".into(), e.event);
            Value::Object(o)
        })
        .collect();
    let mut v = ok(f)?;
    v["events"] = events.into();
    Ok(v)
}

/// The whole answer to `session.events`, as one line. Events are stored as
/// JSON and go out as they are, not read and written again: a long chat has
/// thousands. `None`: the usual way answers it, also when something is wrong.
pub(crate) fn events_line(d: &Daemon, req: &mellifer_protocol::Request) -> Option<String> {
    if req.method != method::SESSION_EVENTS || req.jsonrpc != "2.0" {
        return None;
    }
    if d.inner.always_on && homes::there::refused(&req.method) {
        return None;
    }
    let id = req.id.as_ref()?;
    let p: SessionEventsParams = serde_json::from_value(req.params.clone()).ok()?;
    if p.after_seq == 0 {
        crate::carry::opened(d, p.id);
    }
    let (feed, events) = chats::stored_feed(d, p.id, p.after_seq, p.limit.min(5000)).ok()?;
    events_answer(id, &feed, &events)
}

/// `feed` has no events of its own.
fn events_answer(
    id: &Value,
    feed: &mellifer_protocol::SessionFeed,
    events: &[mellifer_store::StoredEvent],
) -> Option<String> {
    use std::fmt::Write;
    let feed = serde_json::to_string(feed).ok()?;
    let rest = feed.strip_prefix("{\"events\":[]")?;
    let size: usize = events.iter().map(|e| e.json.len() + 64).sum();
    let mut out = String::with_capacity(size + feed.len() + 64);
    write!(
        out,
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"events\":["
    )
    .ok()?;
    for (i, e) in events.iter().enumerate() {
        let comma = if i > 0 { "," } else { "" };
        let (seq, at) = (e.seq, e.at);
        write!(out, "{comma}{{\"seq\":{seq},\"at\":{at},\"event\":").ok()?;
        match chats::goes_as_it_is(&e.json) {
            true => out.push_str(&e.json),
            false => write!(out, "{}", chats::event_of(&e.json)).ok()?,
        }
        out.push('}');
    }
    out.push(']');
    out.push_str(rest);
    out.push_str("}\n");
    Some(out)
}

impl From<Error> for RpcError {
    fn from(e: Error) -> Self {
        RpcError::new(APP_ERROR, e.to_string())
    }
}

/// Every method: the box methods that talk to boxes over ssh run here,
/// everything else goes to [`handle`].
pub async fn handle_async(d: &Daemon, m: &str, p: Value) -> R {
    if d.inner.always_on && homes::there::refused(m) {
        return Err(RpcError::new(
            APP_ERROR,
            "This Mellifer runs on a box. Do that on your own computer.",
        ));
    }
    match m {
        _ if m.starts_with("home.") => homes::handle(d, m, p).await,
        method::BOX_ADD => {
            let p: BoxAddParams = params(p)?;
            d.db(|s| s.add_box(p.name.trim(), p.destination.trim()))?;
            boxes::check(d, p.name.trim()).await?;
            d.wake();
            ok(box_view(d, p.name.trim())?)
        }
        method::BOX_CHECK => {
            let p: BoxNameParams = params(p)?;
            boxes::check(d, &p.name).await?;
            d.wake();
            ok(box_view(d, &p.name)?)
        }
        method::BOX_HOSTS => ok(connect::hosts(d)?),
        method::BOX_CONNECT => {
            let p: BoxConnectParams = params(p)?;
            ok(connect::start(d, p.name.as_deref(), p.destination.trim())?)
        }
        method::BOX_CONNECTING => {
            let p: BoxConnectingParams = params(p)?;
            ok(connect::follow(d, &p.name, p.seen).await?)
        }
        method::BOX_TRUST => {
            let p: BoxTrustParams = params(p)?;
            connect::trust(d, &p.name, &p.fingerprint).await?;
            ok(true)
        }
        method::BOX_FACTS => {
            let p: BoxNameParams = params(p)?;
            connect::look(d, &p.name).await?;
            ok(box_view(d, &p.name)?)
        }
        method::BOX_REMOVE => {
            let p: BoxNameParams = params(p)?;
            let host = d.db(|s| s.box_named(&p.name))?;
            let busy = box_running(d, &p.name);
            if busy > 0 {
                return Err(RpcError::new(
                    APP_ERROR,
                    format!(
                        "box {} has {busy} run(s) going; pause or stop them first",
                        p.name
                    ),
                ));
            }
            if homes::is_home(d, &p.name) {
                return Err(RpcError::new(
                    APP_ERROR,
                    format!(
                        "Mellifer is always on there. Stop using {} for that first.",
                        p.name
                    ),
                ));
            }
            ports::disconnect(d, &host).await;
            d.db(|s| s.remove_box(&p.name))?;
            ok(true)
        }
        method::BOX_FORWARD => {
            let p: BoxForwardParams = params(p)?;
            ok(ports::forward(
                d,
                &p.name,
                p.remote_port,
                p.local_port.unwrap_or(p.remote_port),
            )
            .await?)
        }
        method::BOX_UNFORWARD => {
            let p: BoxUnforwardParams = params(p)?;
            ok(ports::unforward(d, &p.name, p.local_port).await?)
        }
        method::BOX_AUTO_PORTS => {
            let p: BoxAutoPortsParams = params(p)?;
            ports::set_auto(d, &p.name, p.on).await?;
            ok(box_view(d, &p.name)?)
        }
        method::PROJECT_ADD => {
            let p: ProjectAddParams = params(p)?;
            ok(chats::add_project(d, &p.path, p.box_name.as_deref()).await?)
        }
        method::PROJECT_REMOVE => {
            let p: IdParams = params(p)?;
            chats::remove_project(d, p.id)?;
            ok(true)
        }
        method::SESSION_CREATE => {
            let p: SessionCreateParams = params(p)?;
            let first = ChatMessage {
                text: p.text.unwrap_or_default(),
                attachments: p.attachments,
            };
            ok(chats::create_in(
                d,
                p.project_id,
                p.kind,
                p.options,
                first,
                p.copy,
                p.beside,
            )?)
        }
        method::SESSION_SEND => {
            let p: SessionSendParams = params(p)?;
            crate::history::before_message(d, p.id).await?;
            ok(chats::send(d, p.id, p.message, p.now)?)
        }
        method::SESSION_STOP => {
            let p: IdParams = params(p)?;
            ok(chats::stop(d, p.id))
        }
        method::SESSION_UNQUEUE => {
            let p: SessionUnqueueParams = params(p)?;
            ok(chats::unqueue(d, p.id, p.n)?)
        }
        method::SESSION_UPDATE => {
            let p: SessionUpdateParams = params(p)?;
            ok(chats::update(d, p.id, p.kind, p.options)?)
        }
        method::AGENT_OPTIONS => {
            let p: AgentOptionsParams = params(p)?;
            ok(catalog::options(d, p.project_id, p.kind).await?)
        }
        method::PROJECT_FILES => {
            let p: IdParams = params(p)?;
            ok(catalog::files(d, p.id).await?)
        }
        method::PROJECT_CHANGES => ok(box_files::changes(d, params(p)?).await?),
        review::method::LOOK => ok(crate::review::look(d, params(p)?).await?),
        review::method::COMMENT => ok(crate::review::comment(d, params(p)?)?),
        review::method::SEEN => ok(crate::review::seen(d, params(p)?)?),
        review::method::UNDO => ok(crate::acts::undo(d, params(p)?).await?),
        review::method::REDO => ok(crate::acts::redo(d, params(p)?).await?),
        review::method::COMMIT => ok(crate::acts::commit(d, params(p)?).await?),
        review::method::PROVE => ok(crate::prove::prove(d, params(p)?).await?),
        review::method::PROOF => ok(crate::prove::follow(d, params(p)?).await?),
        review::method::SECOND_LOOK => ok(crate::second_look::second_look(d, params(p)?).await?),
        review::method::SEND => ok(crate::review::send(d, params(p)?).await?),
        ship::method::PLAN => ok(crate::ship::plan(d, params(p)?).await?),
        ship::method::GO => ok(crate::ship::go(d, params(p)?).await?),
        ship::method::LOOK => ok(crate::ship::look(d, params(p)?).await?),
        ship::method::FIX => ok(crate::ship::fix(d, params(p)?).await?),
        ship::method::REMARKS => ok(crate::ship::remarks(d, params(p)?).await?),
        ship::method::MERGE => ok(crate::ship::merge(d, params(p)?).await?),
        ship::method::DONT_MERGE => ok(crate::ship::dont_merge(d, params(p)?).await?),
        ship::method::FORGET => ok(crate::ship::forget(d, params(p)?)?),
        method::FILE_READ => ok(box_files::read(d, params(p)?).await?),
        method::FILE_SAVE => ok(box_files::save(d, params(p)?).await?),
        method::FILE_DIFF => ok(box_files::diff(d, params(p)?).await?),
        method::FILE_SEND => ok(box_files::send(d, params(p)?)?),
        method::FILE_FETCH => ok(box_files::fetch(d, params(p)?)?),
        method::FILE_TRANSFER => ok(box_files::follow(d, params(p)?).await?),
        method::FILE_CANCEL => {
            let p: TransferParams = params(p)?;
            box_files::cancel(d, p.id);
            ok(true)
        }
        method::SESSION_MOVE => {
            let p: SessionMoveParams = params(p)?;
            carry::move_chat(d, p.id, p.box_name.as_deref())?;
            ok(true)
        }
        method::SESSION_REMOVE => {
            let p: IdParams = params(p)?;
            chats::remove(d, p.id)?;
            ok(true)
        }
        method::SESSION_RENAME => {
            let p: SessionTextParams = params(p)?;
            let title = mellifer_core::session::title_from(&p.text);
            if title.is_empty() {
                return Err(RpcError::new(APP_ERROR, "the name is empty"));
            }
            d.db(|s| s.rename_session(p.id, &title))?;
            ok(d.db(|s| s.session(p.id))?)
        }
        method::SESSION_EVENTS => {
            let p: SessionEventsParams = params(p)?;
            if p.after_seq == 0 {
                crate::carry::opened(d, p.id);
            }
            feed(chats::feed(d, p.id, p.after_seq, p.limit.min(5000))?)
        }
        method::SESSION_SEEN => {
            let p: SessionSeenParams = params(p)?;
            d.db(|s| s.see_chat(p.id, p.end))?;
            crate::carry::opened(d, p.id);
            ok(true)
        }
        method::AWAY => {
            let p: AwayParams = params(p)?;
            ok(ends::away(d, p.since, p.until)?)
        }
        method::PHONE => ok(phone::view(d)?),
        method::PHONE_ON => {
            let p: PhoneOnParams = params(p)?;
            ok(phone::turn_on(d, &p.ip).await?)
        }
        method::PHONE_OFF => ok(phone::turn_off(d).await?),
        method::PHONE_PAIR => ok(phone::pair(d)?),
        method::PHONE_REMOVE => {
            let p: IdParams = params(p)?;
            ok(phone::remove(d, p.id)?)
        }
        method::KEPT => ok(crate::kept::list(d).await?),
        method::KEPT_DROP => ok(crate::kept::remove(d, params(p)?).await?),
        _ if m.starts_with("copy.") => match crate::copies::handle(d, m, &p).await {
            Some(r) => r,
            None => handle(d, m, p),
        },
        _ if m.starts_with("reach.") => match crate::reach::handle(d, m, &p).await {
            Some(r) => r,
            None => handle(d, m, p),
        },
        _ if m.starts_with("start.") || m.starts_with("history.") => {
            match crate::start::handle(d, m, &p).await {
                Some(r) => r,
                None => handle(d, m, p),
            }
        }
        method::BOX_PRICES => ok(rent::prices(d).await?),
        method::BOX_RENT => {
            let p: BoxRentParams = params(p)?;
            ok(rent::rent(d, p).await?)
        }
        method::BOX_RELEASE => {
            let p: BoxReleaseParams = params(p)?;
            ok(rent::release(d, p).await?)
        }
        _ if m.starts_with("agents.")
            || m == mellifer_protocol::agents::ANSWER
            || m == mellifer_protocol::agents::FORGET_STARTS
            || m == mellifer_protocol::agents::ALLOWED_STARTS =>
        {
            match crate::agents::handle(d, m, &p).await {
                Some(r) => r,
                None => handle(d, m, p),
            }
        }
        _ => match crate::library::handle(d, m, &p).await {
            Some(r) => r,
            None => handle(d, m, p),
        },
    }
}

/// Runs live on box `name` right now.
pub(crate) fn box_running(d: &Daemon, name: &str) -> u32 {
    d.inner
        .live
        .lock()
        .map(|l| {
            l.values()
                .filter(|r| r.box_name.as_deref() == Some(name))
                .count() as u32
        })
        .unwrap_or(0)
        + chats::running_on(d, name)
}

fn box_view(d: &Daemon, name: &str) -> Result<BoxView, Error> {
    let (host, r, auto) = d.db(|s| {
        Ok((
            s.box_named(name)?,
            s.box_rental(name)?,
            s.auto_port_boxes()?.contains(name),
        ))
    })?;
    let fw = ports::forwards(d)
        .into_iter()
        .filter(|f| f.box_name == name)
        .collect();
    Ok(BoxView::from_host(host, box_running(d, name), fw)
        .with_auto_ports(auto)
        .with_rental(r.hetzner_id, r.provision))
}

pub fn box_views(d: &Daemon) -> Result<Vec<BoxView>, Error> {
    let (hosts, mut rentals, auto) =
        d.db(|s| Ok((s.boxes()?, s.box_rentals()?, s.auto_port_boxes()?)))?;
    let fw = ports::forwards(d);
    let mut v: Vec<BoxView> = hosts
        .into_iter()
        .map(|h| {
            let mine = fw
                .iter()
                .filter(|f| f.box_name == h.name)
                .cloned()
                .collect();
            let running = box_running(d, &h.name);
            let r = rentals.remove(&h.name).unwrap_or_default();
            let auto = auto.contains(&h.name);
            BoxView::from_host(h, running, mine)
                .with_auto_ports(auto)
                .with_rental(r.hetzner_id, r.provision)
        })
        .collect();
    // Boxes Hetzner is still creating (not in the store yet).
    for p in rent::pending_views(d) {
        if !v.iter().any(|b| b.name == p.name) {
            v.push(p);
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(v)
}

/// `status`: the plain status plus boxes, where each run is, and each
/// crew's box settings.
pub fn status_info(d: &Daemon) -> Result<StatusInfo, Error> {
    let status = status(d)?;
    let (run_boxes, crew_boxes) = d.db(|s| {
        let mut cb = std::collections::BTreeMap::new();
        for c in s.crews()? {
            let (boxes, run_mode) = s.crew_boxes(c.id)?;
            cb.insert(c.id, CrewBoxes { boxes, run_mode });
        }
        Ok((s.run_boxes()?, cb))
    })?;
    Ok(StatusInfo {
        status,
        boxes: box_views(d)?,
        run_boxes,
        crew_boxes,
        projects: chats::views(d)?,
        unread: d.db(|s| s.unread())?,
        library: crate::library::view(d)?,
        history: crate::history::view(d),
        chats_now: chats::now(d)?,
        runs_now: crate::now::runs(d),
        questions: crate::acp::questions(d),
        homes: homes::views(d),
    })
}

pub fn handle(d: &Daemon, m: &str, p: Value) -> R {
    match m {
        method::PING => ok(PingResult {
            version: mellifer_protocol::VERSION.into(),
            pid: std::process::id(),
        }),
        method::CREW_ADD => {
            let p: CrewAddParams = params(p)?;
            let repo = mellifer_sys::expand_home(&p.repo.to_string_lossy());
            let repo = mellifer_worktree::repo_root(&repo)
                .map_err(|e| RpcError::new(APP_ERROR, e.to_string()))?;
            let mut c = NewCrew::new(p.name, repo);
            c.test_cmd = p.test_cmd.filter(|s| !s.trim().is_empty());
            c.model = p.model.filter(|s| !s.trim().is_empty());
            c.agent = p.agent.unwrap_or_default();
            crate::agents::for_crew(c.agent)?;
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
                if let Some(b) = &p.boxes {
                    c.boxes = crew_box_list(s, b)?;
                }
                c.run_mode = p.run_mode.unwrap_or_default();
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
            if let Some(a) = p.agent {
                crate::agents::for_crew(a)?;
            }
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
                if p.boxes.is_some() || p.run_mode.is_some() {
                    let (old_boxes, old_mode) = s.crew_boxes(c.id)?;
                    let boxes = match &p.boxes {
                        Some(b) => crew_box_list(s, b)?,
                        None => old_boxes,
                    };
                    s.set_crew_boxes(c.id, &boxes, p.run_mode.unwrap_or(old_mode))?;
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
        method::STATUS => ok(status_info(d)?),
        method::BOX_LIST => ok(box_views(d)?),
        method::BOX_FORWARDS => ok(ports::forwards(d)),
        method::PAUSE | method::RESUME => {
            let p: TargetParams = params(p)?;
            let goals = lifecycle::resolve_targets(d, p.crew.as_deref(), p.goal_id)?;
            let mut out = Vec::new();
            for g in goals {
                out.push(if m == method::PAUSE {
                    lifecycle::pause_goal(d, g, mellifer_core::stop::BY_YOU_NOTE)?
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
            // Older callers send nothing with it.
            let p: mellifer_protocol::ShutdownParams =
                serde_json::from_value(p).unwrap_or_default();
            if p.go_on {
                crate::pause::go_on_later(d);
            }
            d.request_shutdown();
            ok(true)
        }
        method::BUSY => ok(crate::pause::busy(d)),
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
                lifecycle::pause_goal(d, g, mellifer_core::stop::BY_YOU_NOTE)?;
            }
        }
        ChatCommand::Resume(t) => {
            let goals = target(t)?;
            let goals: Vec<_> = goals
                .into_iter()
                .filter(|g| {
                    // A failed goal is only here when it was named.
                    matches!(g.status, GoalStatus::Paused | GoalStatus::Failed)
                        || has_stopped_runs(d, g.id)
                })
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
        hostname: mellifer_sys::hostname()
            .map(|h| h.trim_end_matches(".local").to_string())
            .unwrap_or_else(|| mellifer_sys::THIS_MACHINE.replace(' ', "-")),
        crews,
        running,
        queued,
        needs_you,
        today_usd,
        keeping_awake,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_protocol::{EventView, SessionFeed};

    #[test]
    fn a_feed_sent_without_a_copy_is_the_same() {
        let event = serde_json::json!({"type": "user", "message": {"content": [1, "two"]}});
        let f = SessionFeed {
            events: vec![EventView {
                seq: 3,
                at: 7,
                event,
            }],
            partial: "so far".into(),
            working: true,
            ..Default::default()
        };
        assert_eq!(feed(f.clone()).unwrap(), ok(f).unwrap());
    }

    /// What is stored may be anything. The window has to be able to read the
    /// answer, and see the same as when each event is read and written again.
    #[test]
    fn stored_events_go_out_as_they_would_the_long_way() {
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        let stored = [
            r#"{"type":"assistant","n":1.5,"t":"a \u00e9 \ud83d\ude00 \"q\" \n"}"#,
            "{\"two\":\n  \"lines\"}",
            r#"{"half a pair":"\ud83d"}"#,
            r#"{"too large":1e999}"#,
            "no JSON",
            "",
            r#"{"source":{"type":"base64","data":"AAAA"},"file":{"base64":"BBBB"}}"#,
            "null",
            &deep,
        ];
        let events: Vec<_> = stored
            .iter()
            .zip(1..)
            .map(|(json, seq)| mellifer_store::StoredEvent {
                seq,
                at: 7,
                json: json.to_string(),
            })
            .collect();
        let mut f = SessionFeed {
            partial: "so far".into(),
            working: true,
            left: vec!["npm run dev".into()],
            ..Default::default()
        };
        let line = events_answer(&Value::from(4), &f, &events).unwrap();
        assert_eq!(line.matches('\n').count(), 1, "one line for each answer");
        assert!(!line.contains("AAAA") && !line.contains("BBBB"));
        let got: mellifer_protocol::Response = serde_json::from_str(&line).unwrap();
        assert_eq!(got.id, 4);
        f.events = events
            .iter()
            .map(|e| EventView {
                seq: e.seq,
                at: e.at,
                event: chats::event_of(&e.json),
            })
            .collect();
        assert_eq!(got.result.unwrap(), ok(f).unwrap());
        // No events, and the commas are still right.
        let none = events_answer(&Value::from("a"), &SessionFeed::default(), &[]).unwrap();
        let none: mellifer_protocol::Response = serde_json::from_str(&none).unwrap();
        assert_eq!(none.result.unwrap(), ok(SessionFeed::default()).unwrap());
    }
}
