//! What an agent says about itself: which protocol it speaks, what it can do,
//! its models, modes and commands.

use mellifer_core::session::ChatMode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::clean;

const MOST: usize = 300;

/// One of the values a setting can have.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pick {
    pub id: String,
    pub name: String,
    pub about: String,
}

/// How a setting is changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// `session/set_config_option` with this option.
    Option(String),
    /// `session/set_mode`
    Mode,
    /// `session/set_model`: gone from the protocol, still spoken by some.
    Model,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setting {
    pub via: Option<Via>,
    pub now: String,
    pub picks: Vec<Pick>,
}

impl Setting {
    pub fn has(&self, id: &str) -> bool {
        self.picks.iter().any(|p| p.id == id)
    }
}

/// The agent has no mode that only reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoPlan;

/// Everything that is known about an agent on one computer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct About {
    pub protocol: u64,
    pub version: Option<String>,
    /// `session/resume`: goes on without telling the history again.
    pub resume: bool,
    /// `session/load`: goes on, and tells the history first.
    pub load: bool,
    pub images: bool,
    pub system_prompt: bool,
    pub model: Setting,
    pub effort: Setting,
    pub mode: Setting,
    pub commands: Vec<Pick>,
    /// It has said what the conversation cost, or how long it is.
    pub cost: bool,
    pub tokens: bool,
}

fn s(v: &Value, k: &str) -> String {
    clean::line(v[k].as_str().unwrap_or_default(), MOST)
}

/// The end of a mode's name, without case and separators: some agents use
/// addresses, `https://…/session-modes#plan`.
fn word(id: &str) -> String {
    let end = id.rsplit(['#', '/', ':']).next().unwrap_or(id);
    end.chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// Reads and answers, changes nothing.
fn only_reads(id: &str) -> bool {
    matches!(
        word(id).as_str(),
        "plan" | "planning" | "planmode" | "readonly"
    )
}

/// Acts without asking.
fn never_asks(id: &str) -> bool {
    let w = word(id);
    matches!(
        w.as_str(),
        "yolo" | "auto" | "autopilot" | "dontask" | "fullaccess" | "fullauto" | "never"
    ) || w.contains("bypass")
        || w.contains("autoapprove")
        || w.contains("alwaysapprove")
        || w.contains("skippermission")
}

/// Modes in which agents ask before they act, by the names in use.
const ASKING: &[&str] = &[
    "default",
    "ask",
    "approve",
    "alwaysask",
    "askpermissions",
    "manual",
    "normal",
    "agent",
    "code",
    "build",
];

impl About {
    /// `initialize` was answered.
    pub fn hello(&mut self, r: &Value) {
        self.protocol = r["protocolVersion"].as_u64().unwrap_or(1);
        let two = self.protocol >= 2;
        let info = &r[if two { "info" } else { "agentInfo" }];
        self.version = Some(s(info, "version")).filter(|v| !v.is_empty());
        // In version 2 an empty object says yes.
        let yes = |v: &Value| v.is_object() || *v == true;
        if two {
            let c = &r["capabilities"]["session"];
            self.resume = true;
            self.images = yes(&c["prompt"]["image"]);
            self.system_prompt = yes(&c["systemPrompt"]);
        } else {
            let c = &r["agentCapabilities"];
            self.load = yes(&c["loadSession"]);
            self.images = yes(&c["promptCapabilities"]["image"]);
            self.resume = yes(&c["sessionCapabilities"]["resume"]);
            self.system_prompt = yes(&c["sessionCapabilities"]["systemPrompt"]);
        }
    }

    pub fn goes_on(&self) -> bool {
        self.resume || self.load
    }

    /// A session was started or gone on with.
    pub fn session(&mut self, r: &Value) {
        let old = |v: &Value, all: &str, id: &str, now: &str, via: Via| {
            let picks: Vec<Pick> = v[all]
                .as_array()
                .into_iter()
                .flatten()
                .take(MOST)
                .filter_map(|m| pick(m, id))
                .collect();
            (!picks.is_empty()).then(|| Setting {
                via: Some(via),
                now: v[now].as_str().unwrap_or_default().into(),
                picks,
            })
        };
        if let Some(m) = old(
            &r["modes"],
            "availableModes",
            "id",
            "currentModeId",
            Via::Mode,
        ) {
            self.mode = m;
        }
        if let Some(m) = old(
            &r["models"],
            "availableModels",
            "modelId",
            "currentModelId",
            Via::Model,
        ) {
            self.model = m;
        }
        self.options(&r["configOptions"]);
        if r["availableCommands"].is_array() {
            self.commands(&r["availableCommands"]);
        }
    }

    /// The complete list of settings, as it is sent every time. Where there
    /// is one, it stands above the older `modes` and `models`.
    pub fn options(&mut self, all: &Value) {
        let Some(all) = all.as_array() else { return };
        let mut found = [false; 3];
        for o in all.iter().take(MOST) {
            let id_key = if o["configId"].is_string() {
                "configId"
            } else {
                "id"
            };
            let Some(id) = o[id_key].as_str() else {
                continue;
            };
            let (at, to) = match o["category"].as_str().unwrap_or(id) {
                "model" => (0, &mut self.model),
                "thought_level" => (1, &mut self.effort),
                "mode" => (2, &mut self.mode),
                _ => continue,
            };
            // The first of a kind is the one that counts.
            if found[at] || !matches!(o["type"].as_str(), Some("select") | None) {
                continue;
            }
            let flat = o["options"].as_array().into_iter().flatten();
            let picks = flat.flat_map(|p| match p["options"].as_array() {
                Some(group) => group.iter().collect::<Vec<_>>(),
                None => vec![p],
            });
            *to = Setting {
                via: Some(Via::Option(id.into())),
                now: o["currentValue"].as_str().unwrap_or_default().into(),
                picks: picks.take(MOST).filter_map(|p| pick(p, "value")).collect(),
            };
            found[at] = true;
        }
    }

    pub fn commands(&mut self, all: &Value) {
        let all = all.as_array().into_iter().flatten().take(MOST);
        self.commands = all.filter_map(|c| pick(c, "name")).collect();
    }

    /// The mode in which it changes nothing.
    pub fn plan_mode(&self) -> Option<&str> {
        let mut all = self.mode.picks.iter().map(|p| p.id.as_str());
        all.find(|id| only_reads(id))
    }

    /// Which mode it has to be in for `mode`: `None` when it is right as it
    /// is. `Err`: there is none.
    pub fn mode_for(&self, mode: ChatMode) -> Result<Option<&str>, NoPlan> {
        let now = self.mode.now.as_str();
        if mode == ChatMode::Plan {
            let plan = self.plan_mode().ok_or(NoPlan)?;
            return Ok((plan != now).then_some(plan));
        }
        // One that asks for commands but not for files has a name of its own.
        let asks = mode != ChatMode::Ask || ASKING.contains(&word(now).as_str());
        if !only_reads(now) && !never_asks(now) && asks {
            return Ok(None);
        }
        let ids = || self.mode.picks.iter().map(|p| p.id.as_str());
        let asking = ASKING.iter().find_map(|a| ids().find(|id| word(id) == *a));
        let other = || ids().find(|id| !only_reads(id) && !never_asks(id));
        // One that never asks and has no other mode stays as the user set it.
        Ok(asking.or_else(other).filter(|m| *m != now))
    }

    /// It acts without asking, and there is no mode in which it would.
    pub fn is_unasked(&self) -> bool {
        never_asks(&self.mode.now)
    }

    /// The request that changes a setting, for `session`.
    pub fn change(&self, session: &str, of: &Setting, to: &str) -> Option<(&'static str, Value)> {
        Some(match of.via.as_ref()? {
            Via::Mode => (
                "session/set_mode",
                json!({"sessionId": session, "modeId": to}),
            ),
            Via::Model => (
                "session/set_model",
                json!({"sessionId": session, "modelId": to}),
            ),
            Via::Option(id) => {
                let mut p = json!({"sessionId": session, "configId": id, "value": to});
                if self.protocol >= 2 {
                    p["type"] = json!("id");
                }
                ("session/set_config_option", p)
            }
        })
    }
}

fn pick(v: &Value, id: &str) -> Option<Pick> {
    // The id goes back as it came.
    let id = v[id]
        .as_str()
        .filter(|i| !i.is_empty() && i.len() <= MOST)?;
    let name = s(v, "name");
    Some(Pick {
        id: id.into(),
        name: if name.is_empty() {
            clean::line(id, MOST)
        } else {
            name
        },
        about: s(v, "description"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modes(now: &str, ids: &[&str]) -> About {
        let all: Vec<_> = ids.iter().map(|i| json!({"id": i, "name": i})).collect();
        let mut a = About::default();
        a.session(&json!({"modes": {"currentModeId": now, "availableModes": all}}));
        a
    }

    #[test]
    fn a_mode_for_what_the_user_chose() {
        use ChatMode::{Ask, Edit, Plan};
        let a = modes("auto-edit", &["default", "auto-edit"]);
        assert_eq!(a.mode_for(Edit), Ok(None));
        assert_eq!(a.mode_for(Ask), Ok(Some("default")));
        assert_eq!(modes("own", &["own"]).mode_for(Ask), Ok(None));
        let a = modes("default", &["default", "yolo", "plan"]);
        assert_eq!(a.mode_for(Plan), Ok(Some("plan")));
        assert_eq!(a.mode_for(Edit), Ok(None));
        // One that never asks wasn't chosen in Mellifer.
        let a = modes("yolo", &["yolo", "auto-edit", "default"]);
        assert_eq!(a.mode_for(Edit), Ok(Some("default")));
        assert_eq!(a.mode_for(Plan), Err(NoPlan));
        // Nothing else to choose: it is said.
        let a = modes("auto", &["auto"]);
        assert_eq!(a.mode_for(Edit), Ok(None));
        assert!(a.is_unasked());
        let url = "https://agentclientprotocol.com/protocol/session-modes#";
        let ids = ["agent", "plan", "autopilot"].map(|m| format!("{url}{m}"));
        let ids: Vec<_> = ids.iter().map(String::as_str).collect();
        assert_eq!(modes(ids[0], &ids).mode_for(Plan), Ok(Some(ids[1])));
        assert_eq!(modes(ids[1], &ids).mode_for(Edit), Ok(Some(ids[0])));
        // Its plan mode was left on, and all others have names of their own.
        let a = modes("plan", &["plan", "wild"]);
        assert_eq!(a.mode_for(Edit), Ok(Some("wild")));
        assert_eq!(About::default().mode_for(Edit), Ok(None));
        assert_eq!(About::default().mode_for(Plan), Err(NoPlan));
    }

    #[test]
    fn settings_of_both_kinds() {
        let mut a = About::default();
        a.session(&json!({
            "modes": {"currentModeId": "x", "availableModes": [{"id": "x"}]},
            "models": {"currentModelId": "m1", "availableModels": [{"modelId": "m1", "name": "One"}, {}]},
            "configOptions": [
                {"id": "m", "category": "model", "type": "select", "currentValue": "b", "options": [
                    {"group": "g", "name": "G", "options": [{"value": "a", "name": "A"}]},
                    {"value": "b", "name": "B\u{1b}[31m", "description": "best"}]},
                {"id": "t", "category": "thought_level", "type": "select", "currentValue": "low",
                 "options": [{"value": "low"}, {"value": "high"}]},
                {"id": "brave", "type": "boolean", "currentValue": true}, 7, {"id": 3}]
        }));
        assert_eq!(a.model.via, Some(Via::Option("m".into())));
        assert!(a.model.has("a") && a.model.picks[1].name == "B");
        assert_eq!(a.effort.picks.len(), 2);
        assert_eq!(a.mode.via, Some(Via::Mode));
        let (m, p) = a.change("s", &a.model, "a").unwrap();
        assert_eq!(m, "session/set_config_option");
        assert_eq!(p, json!({"sessionId": "s", "configId": "m", "value": "a"}));
        a.protocol = 2;
        assert_eq!(a.change("s", &a.model, "a").unwrap().1["type"], "id");
        assert_eq!(a.change("s", &a.mode, "y").unwrap().0, "session/set_mode");
    }

    #[test]
    fn both_versions_say_hello() {
        let mut a = About::default();
        a.hello(
            &json!({"protocolVersion": 1, "agentInfo": {"version": "1.2"},
            "agentCapabilities": {"loadSession": true, "promptCapabilities": {"image": true},
            "sessionCapabilities": {"resume": {}}}}),
        );
        assert!(a.resume && a.load && a.images && !a.system_prompt);
        assert_eq!(a.version.as_deref(), Some("1.2"));
        let mut a = About::default();
        a.hello(&json!({"protocolVersion": 2, "info": {"version": "3"},
            "capabilities": {"session": {"prompt": {"image": {}}}}}));
        assert!(a.resume && !a.load && a.images);
        let mut a = About::default();
        a.hello(&json!(null));
        assert_eq!((a.protocol, a.goes_on()), (1, false));
    }
}
