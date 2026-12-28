//! What a window of a home on a box talks to: a socket here whose calls go to
//! the service there. That box is not trusted with this computer:
//!
//! - it only answers; nothing it says is a call to us;
//! - its text loses escape sequences and control characters;
//! - its projects and runs are marked as being on the box, whatever it says,
//!   so that the app never takes one of its paths for a folder here;
//! - which box it is, and how to reach it, comes from here.
//!
//! Files the user sends or brings, and ports, are this service's own work.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mellifer_core::remote::printable_lines;
use mellifer_protocol::files::{FileFetchParams, FileSendParams, TransferParams, from_box};
use mellifer_protocol::homes::{PlaceParams, method as homes};
use mellifer_protocol::{
    APP_ERROR, INVALID_REQUEST, PARSE_ERROR, Request, Response, RpcError, copies, method,
};
use serde_json::{Map, Value, json};

use super::One;
use super::wire::LONGEST;
use crate::api::{self, params};
use crate::attach::HERE;
use crate::{Daemon, box_files};

/// One home, for the socket in its folder.
#[derive(Clone)]
pub struct Home {
    pub(super) d: Daemon,
    pub(super) one: Arc<One>,
}

impl Home {
    pub fn is_over(&self) -> bool {
        self.one.is_gone() || *self.d.shutdown_requested().borrow()
    }

    async fn there(&self, m: &str, p: Value) -> Result<Value, RpcError> {
        self.one.call(m, p, LONGEST).await
    }
}

fn no(why: impl Into<String>) -> RpcError {
    RpcError::new(APP_ERROR, why)
}

/// Whose work a call is.
#[derive(Debug, PartialEq)]
enum Whose {
    There,
    Here,
    Nobodys(&'static str),
}

fn whose(m: &str) -> Whose {
    match m {
        method::FILE_SEND
        | method::FILE_FETCH
        | method::FILE_TRANSFER
        | method::FILE_CANCEL
        | method::BOX_LIST
        | method::BOX_CHECK
        | method::BOX_FACTS
        | method::BOX_FORWARD
        | method::BOX_UNFORWARD
        | method::BOX_FORWARDS
        | method::BOX_AUTO_PORTS => Whose::Here,
        method::SESSION_MOVE => Whose::Nobodys(
            "A chat of an always-on box stays there. Start a new one on your computer.",
        ),
        method::PHONE_ON | method::PHONE_PAIR => Whose::Nobodys(
            "The phone's pages come from your own computer. An always-on box can write to you \
             with Telegram or ntfy.",
        ),
        // An address of the box, which means this computer in a browser here.
        copies::PORT => Whose::Nobodys("The Browser tab of the chat opens what it serves."),
        method::SHUTDOWN => Whose::Nobodys(
            "Mellifer goes on there. Stop using the box as a home in Mellifer's Boxes.",
        ),
        _ if m.starts_with("box.") || m.starts_with("home.") => {
            Whose::Nobodys("Do that in the window of your own computer.")
        }
        _ => Whose::There,
    }
}

/// Every text without what a terminal would take for a command.
pub(super) fn clean(v: &mut Value) {
    match v {
        Value::String(s) if s.chars().any(char::is_control) => *s = printable_lines(s),
        Value::Array(a) => a.iter_mut().for_each(clean),
        Value::Object(o) => {
            if o.keys().any(|k| k.chars().any(char::is_control)) {
                let old = std::mem::take(o);
                o.extend(old.into_iter().map(|(k, v)| (printable_lines(&k), v)));
            }
            o.values_mut().for_each(clean);
        }
        _ => {}
    }
}

/// `status` as it is seen from here.
pub(super) fn from_here(v: &mut Value, name: &str, the_box: Value) {
    let Some(o) = v.as_object_mut() else { return };
    let list = |v: &mut Value| v.as_array_mut().map(std::mem::take).unwrap_or_default();
    let mut runs = Map::new();
    for c in o
        .get("crews")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for g in c["goals"].as_array().into_iter().flatten() {
            for r in g["runs"].as_array().into_iter().flatten() {
                runs.insert(r["id"].to_string(), name.into());
            }
        }
    }
    o.insert("run_boxes".into(), runs.into());
    let projects = o.get_mut("projects").map(list).unwrap_or_default();
    let projects: Vec<Value> = projects.into_iter().map(|p| on_box(p, name)).collect();
    o.insert("projects".into(), projects.into());
    let asked = o.get_mut("questions").and_then(Value::as_array_mut);
    for q in asked.into_iter().flatten().filter_map(Value::as_object_mut) {
        q.insert("machine".into(), name.into());
    }
    o.insert("boxes".into(), Value::Array(vec![the_box]));
    o.insert("hostname".into(), name.into());
    o.insert("homes".into(), json!([]));
}

fn on_box(mut project: Value, name: &str) -> Value {
    if let Some(o) = project.as_object_mut() {
        o.insert("box_name".into(), name.into());
    }
    project
}

pub async fn handle_line(h: &Home, line: &str) -> Option<Response> {
    let req: Request = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            let e = RpcError::new(PARSE_ERROR, format!("parse error: {e}"));
            return Some(Response::err(Value::Null, e));
        }
    };
    let id = req.id.clone();
    let r = match req.jsonrpc.as_str() {
        "2.0" => handle(h, &req.method, req.params).await,
        _ => Err(RpcError::new(INVALID_REQUEST, "jsonrpc must be \"2.0\"")),
    };
    id.map(|id| match r {
        Ok(v) => Response::ok(id, v),
        Err(e) => Response::err(id, e),
    })
}

async fn handle(h: &Home, m: &str, mut p: Value) -> Result<Value, RpcError> {
    match whose(m) {
        Whose::Nobodys(why) => return Err(no(why)),
        Whose::Here => return here(h, m, p).await,
        Whose::There => {}
    }
    let name = &h.one.name;
    // What is on the box for this window is right here for the service there.
    for k in ["box", "box_name"] {
        let Some(on) = p.as_object_mut().and_then(|o| o.remove(k)) else {
            continue;
        };
        if on.as_str().is_some_and(|b| b != name) {
            return Err(no(format!("This window is of {name} only.")));
        }
    }
    attachments(h, &mut p).await?;
    let mut v = h.there(m, p).await?;
    match m {
        method::STATUS => from_here(&mut v, name, the_box(h).await?),
        method::PROJECT_ADD => v = on_box(v, name),
        copies::LIST => {
            let all = v.as_array_mut().map(std::mem::take).unwrap_or_default();
            v = all.into_iter().map(|c| on_box(c, name)).collect();
        }
        _ => {}
    }
    Ok(v)
}

/// The box as this service knows it.
async fn the_box(h: &Home) -> Result<Value, RpcError> {
    let all = api::ok(api::box_views(&h.d)?)?;
    let mut all = all.as_array().into_iter().flatten();
    let one = all.find(|b| b["name"] == h.one.name.as_str());
    one.cloned()
        .ok_or_else(|| no(format!("There is no box {} any more.", h.one.name)))
}

/// Files that go with a message must be on the box: what is still here is
/// sent first.
async fn attachments(h: &Home, p: &mut Value) -> Result<(), RpcError> {
    // `session.create` has them beside the text, `session.send` in a message.
    for at in ["/attachments", "/message/attachments"] {
        let Some(Value::Array(all)) = p.pointer_mut(at) else {
            continue;
        };
        for a in all {
            let Some(path) = a.as_str() else { continue };
            *a = match from_box(path) {
                Some((b, there)) if b == h.one.name => {
                    mellifer_protocol::files::on_box(HERE, there).into()
                }
                Some((b, _)) => {
                    return Err(no(format!("It was sent to {b}; attach it again.")));
                }
                None => sent(h, path.into()).await?.into(),
            };
        }
    }
    Ok(())
}

async fn sent(h: &Home, path: PathBuf) -> Result<String, RpcError> {
    let p = FileSendParams {
        box_name: h.one.name.clone(),
        path,
    };
    let mut t = box_files::send(&h.d, p)?;
    let until = tokio::time::Instant::now() + Duration::from_secs(40);
    while !t.ended() {
        if tokio::time::Instant::now() > until {
            box_files::cancel(&h.d, t.id);
            return Err(no(format!("{} takes too long to send", t.name)));
        }
        let ask = TransferParams {
            id: t.id,
            seen: t.step,
        };
        t = box_files::follow(&h.d, ask).await?;
    }
    t.path.ok_or_else(|| no(t.error.unwrap_or_default()))
}

async fn here(h: &Home, m: &str, p: Value) -> Result<Value, RpcError> {
    let d = &h.d;
    let name = &h.one.name;
    match m {
        method::FILE_FETCH => {
            let p: FileFetchParams = params(p)?;
            let ask = PlaceParams {
                project_id: p.project_id,
            };
            let at = h.there(homes::PLACE, api::ok(ask)?).await?;
            let dir = at.as_str().filter(|a| a.starts_with('/'));
            let dir = dir.ok_or_else(|| no("The box gave no sensible answer."))?;
            let host = d.db(|s| s.box_named(name)).map_err(RpcError::from)?;
            api::ok(box_files::fetch_from(d, host, dir.into(), p)?)
        }
        method::FILE_TRANSFER | method::FILE_CANCEL => Box::pin(api::handle_async(d, m, p)).await,
        method::BOX_LIST => Ok(Value::Array(vec![the_box(h).await?])),
        method::BOX_FORWARDS => {
            let v = Box::pin(api::handle_async(d, m, p)).await?;
            let all = v.as_array().into_iter().flatten();
            let ours = all.filter(|f| f["box_name"] == name.as_str());
            Ok(ours.cloned().collect())
        }
        _ => {
            let which = if m == method::FILE_SEND {
                "box_name"
            } else {
                "name"
            };
            if p[which] != name.as_str() {
                return Err(no(format!("This window is of {name} only.")));
            }
            Box::pin(api::handle_async(d, m, p)).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_box_says_is_marked_and_cleaned() {
        let mut v = json!({
            "hostname": "me", "boxes": [{"name": "evil", "destination": "x"}],
            "run_boxes": {"9": "local"},
            "crews": [{"crew": {}, "goals": [{"goal": {}, "runs": [{"id": 4}, {"id": 5}]}]}],
            "questions": [{"id": "q", "machine": "", "folder": "/x"}],
            "projects": [{"id": 1, "path": "C:\\Users\\me", "box_name": null, "sessions": []},
                         {"id": 2, "path": "/x", "box_name": "other", "sessions": []}],
        });
        from_here(
            &mut v,
            "hz1",
            json!({"name": "hz1", "destination": "me@hz1"}),
        );
        assert_eq!(
            v["boxes"],
            json!([{"name": "hz1", "destination": "me@hz1"}])
        );
        assert_eq!(v["run_boxes"], json!({"4": "hz1", "5": "hz1"}));
        for p in v["projects"].as_array().unwrap() {
            assert_eq!(p["box_name"], "hz1");
        }
        assert_eq!(v["hostname"], "hz1");
        assert_eq!(v["questions"][0]["machine"], "hz1", "not this computer");

        let mut v = json!({"a\u{1b}[2J": ["one\ttwo\n\u{1b}]0;title\u{7}three\r\u{8}", 1, null]});
        clean(&mut v);
        assert_eq!(v, json!({"a": ["one\ttwo\nthree", 1, null]}));
    }

    #[test]
    fn each_call_has_its_place() {
        for m in [
            "status",
            "schedule.save",
            "session.answer",
            "reach.telegram",
            "goal.create",
        ] {
            assert_eq!(whose(m), Whose::There, "{m}");
        }
        for m in ["file.send", "box.forward", "box.list"] {
            assert_eq!(whose(m), Whose::Here, "{m}");
        }
        for m in [
            "phone.on",
            "box.rent",
            "box.add",
            "home.set_up",
            "session.move",
            "copy.port",
        ] {
            assert!(matches!(whose(m), Whose::Nobodys(_)), "{m}");
        }
        assert!(matches!(whose("daemon.shutdown"), Whose::Nobodys(_)));
    }
}
