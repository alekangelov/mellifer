//! Which agents there are, as the service describes them: what each is
//! called, whether it is on this computer or on a box, what it can do, and
//! its mark. The rest of the app asks here and never for an agent by name.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use gpui::{Context, Div, FontWeight, ParentElement, Styled, div};
use mellifer_core::{Agent, Id, Session, SessionKind, agents as known, usd};
use mellifer_protocol::ProjectView;
use mellifer_protocol::agents::{self as proto, AgentHere, Can};
use mellifer_ui::{c, ca, px, text};
use serde_json::json;

use crate::composer::QUIET;
use crate::view::MainView;

/// How long a list is used before it is asked for again when a menu opens.
const FRESH: Duration = Duration::from_secs(60);

/// What the service said, by box; "" is this computer.
type Lists = HashMap<String, Arc<Vec<AgentHere>>>;
static LISTS: LazyLock<RwLock<Lists>> = LazyLock::new(Default::default);

fn lists() -> std::sync::RwLockReadGuard<'static, Lists> {
    LISTS.read().unwrap_or_else(|p| p.into_inner())
}

pub fn set(place: &str, all: Vec<AgentHere>) {
    let mut l = LISTS.write().unwrap_or_else(|p| p.into_inner());
    l.insert(place.into(), Arc::new(all));
}

/// Every agent at `place`, once the service said. Until then the two that
/// were always there, so that nothing waits for the answer.
pub fn at(place: &str) -> Arc<Vec<AgentHere>> {
    static FIRST: LazyLock<Arc<Vec<AgentHere>>> = LazyLock::new(|| {
        let two = known::built_in().iter().take(2);
        let here = |a: &known::AgentInfo| AgentHere {
            agent: a.clone(),
            path: Some(String::new()),
            version: None,
            problem: None,
            tried_at: None,
        };
        Arc::new(two.map(here).collect())
    });
    // The service runs on this computer too, and will say the same.
    static HERE: LazyLock<Arc<Vec<AgentHere>>> = LazyLock::new(|| {
        let mut all = FIRST.to_vec();
        for a in &mut all {
            let id = a.agent.id;
            a.agent.can.on_this_computer(id, mellifer_sys::WINDOWS);
        }
        Arc::new(all)
    });
    if let Some(l) = lists().get(place) {
        return l.clone();
    }
    match place.is_empty() {
        true => HERE.clone(),
        false => FIRST.clone(),
    }
}

pub fn find(a: Agent, place: &str) -> Option<AgentHere> {
    at(place).iter().find(|x| x.agent.id == a).cloned()
}

/// Its program is there and nothing stands in its way.
pub fn ready(a: &AgentHere) -> bool {
    a.path.is_some() && a.problem.is_none()
}

/// What to call an agent. Names live as long as the program: there are a
/// handful, and they are used in every frame.
pub fn label(a: Agent) -> &'static str {
    let own = lists()
        .values()
        .flat_map(|l| l.iter())
        .find(|x| x.agent.id == a)
        .map(|x| x.agent.name.clone());
    match own {
        Some(n) if n != a.label() => kept(n),
        _ => a.label(),
    }
}

fn kept(name: String) -> &'static str {
    static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut all = NAMES.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(n) = all.get(name.as_str()) {
        return n;
    }
    let n: &'static str = Box::leak(name.into_boxed_str());
    all.insert(n);
    n
}

/// What it can do at `place`: more is known where it has run.
pub fn can(a: Agent, place: &str) -> Can {
    find(a, place).map_or_else(|| a.can(), |x| x.agent.can)
}

/// Says what an answer costs, wherever it runs.
pub fn reports_cost(a: Agent) -> bool {
    a.can().cost
        || lists()
            .values()
            .flat_map(|l| l.iter())
            .any(|x| x.agent.id == a && x.agent.can.cost)
}

/// What `spent` with this agent looks like. Nothing when it never says.
pub fn cost(a: Agent, spent: f64) -> Option<String> {
    (spent >= 0.005 || reports_cost(a)).then(|| usd(spent))
}

/// `first` and the cost, if there is one, with a dot between them.
pub fn with_cost(first: impl Into<String>, a: Agent, spent: f64) -> String {
    let all: Vec<String> = [Some(first.into()), cost(a, spent)]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    all.join(" · ")
}

/// Those that `able` says can do something at `place`, installed ones only.
pub fn able(place: &str, able: impl Fn(&Can) -> bool) -> Vec<Agent> {
    let all = at(place);
    let ok = all.iter().filter(|a| ready(a) && able(&a.agent.can));
    ok.map(|a| a.agent.id).collect()
}

/// The agents a crew's workers can be, here or on one of its boxes.
pub fn for_crews() -> Vec<Agent> {
    let known = known::built_in().iter().filter(|a| a.can.crew);
    known.map(|a| a.id).collect()
}

/// The box a project is on; "" for this computer.
pub fn place_of(p: &ProjectView) -> &str {
    p.project.box_name.as_deref().unwrap_or("")
}

/// The usable ones, the last used first, and all others.
pub fn sorted(place: &str, projects: &[ProjectView]) -> (Vec<AgentHere>, Vec<AgentHere>) {
    let mut used: HashMap<Agent, i64> = HashMap::new();
    let chats = projects.iter().flat_map(|p| &p.sessions);
    for (a, at) in chats.filter_map(|s: &Session| Some((s.kind.agent()?, s.created_at))) {
        let t = used.entry(a).or_default();
        *t = at.max(*t);
    }
    let (mut on, off): (Vec<_>, Vec<_>) = at(place).iter().cloned().partition(ready);
    // Stable: those never used stay in the service's order.
    on.sort_by_key(|a| std::cmp::Reverse(used.get(&a.agent.id).copied().unwrap_or(0)));
    (on, off)
}

/// Whether `q` finds it: by name, maker, id or program.
pub fn found(a: &AgentHere, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    let i = &a.agent;
    let program = i.command.first().map_or("", String::as_str);
    let all = format!("{} {} {} {program}", i.name, i.maker, i.id).to_lowercase();
    q.split_whitespace().all(|w| all.contains(w))
}

/// Why it can't be used at `place`.
pub fn missing(a: &AgentHere, place: &str) -> String {
    match (&a.problem, place) {
        (Some(p), _) => p.clone(),
        (None, "") => format!("Not found on {}.", mellifer_sys::THIS_MACHINE),
        (None, b) => format!("Not found on {b}."),
    }
}

// ------------------------------------------------------------------- marks

/// Colours that can be told apart at 14 px, one for each we know. Everyone
/// else gets one by its name.
const TINTS: [u32; 10] = [
    0x8AB4F8, 0xA8D08D, 0xC9A6F5, 0xF2B66D, 0x7FD1C7, 0xF29BB2, 0xD6CF7A, 0x9FB0C8, 0xE59A7A,
    0x9BC7F0,
];

fn tint(a: Agent) -> u32 {
    if let Some(ix) = known::built_in().iter().position(|k| k.id == a) {
        return TINTS[ix.saturating_sub(2) % TINTS.len()];
    }
    let n = a
        .as_str()
        .bytes()
        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    TINTS[n as usize % TINTS.len()]
}

/// A cell of the comb with the first letter in it, for those whose logo isn't
/// ours to use.
pub fn letter_mark(a: Agent, size: f32) -> Div {
    let color = tint(a);
    let first = label(a).chars().find(|ch| ch.is_alphanumeric());
    let first: String = first.unwrap_or('?').to_uppercase().collect();
    div()
        .relative()
        .size(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .child(crate::launcher::cell(
            size / 2. + 0.5,
            ca(color, 0.2),
            ca(color, 0.55),
        ))
        .child(
            text(first, size * 0.58, color)
                .text_color(c(color))
                .line_height(px(size))
                .font_weight(FontWeight::BOLD),
        )
}

// ------------------------------------------------------------------ asking

#[derive(Default)]
pub struct State {
    /// When each place was asked last.
    asked: HashMap<String, Instant>,
    /// The agents that aren't installed are listed too.
    pub more: bool,
    /// The marked row of the menu.
    pub sel: usize,
    pub settings: crate::pages::settings::agents::State,
}

impl State {
    pub fn was_asked(&self, place: &str) -> bool {
        self.asked.contains_key(place)
    }
}

impl MainView {
    /// The box of the project on screen, "" for this computer.
    pub(crate) fn place_here(&self) -> &str {
        self.model.cur_project().map_or("", |(p, _)| place_of(p))
    }

    /// What the agent of `kind` can do in the project on screen.
    pub(crate) fn can(&self, kind: SessionKind) -> Can {
        let a = kind.agent();
        a.map_or_else(Can::default, |a| can(a, self.place_here()))
    }

    pub(crate) fn agents_here(&self) -> (Vec<AgentHere>, Vec<AgentHere>) {
        self.agents_at(self.place_here())
    }

    pub(crate) fn agents_at(&self, place: &str) -> (Vec<AgentHere>, Vec<AgentHere>) {
        let f = self.model.fleet.as_deref();
        sorted(place, f.map_or(&[], |f| &f.projects))
    }

    /// The place of project `id`.
    pub(crate) fn place_in(&self, id: Id) -> String {
        let f = self.model.fleet.as_deref();
        let p = f.and_then(|f| f.projects.iter().find(|p| p.project.id == id));
        p.map_or(String::new(), |p| place_of(p).into())
    }

    /// Ask for the agents of the project on screen, once.
    pub(crate) fn settle_agents(&mut self, cx: &mut Context<Self>) {
        if self.model.demo || self.model.fleet.is_none() {
            return;
        }
        if !self.agents.asked.contains_key("") {
            self.ask_agents(None, true, cx);
        }
        let on = self.model.cur_project().map(|(p, _)| p.project.clone());
        if let Some(p) = on
            && let Some(b) = &p.box_name
            && !self.agents.asked.contains_key(b)
        {
            self.ask_agents(Some(p.id), true, cx);
        }
    }

    /// Look which agents are where project `id` is (`None`: here). Without
    /// `now` only if the last look is a while ago.
    pub(crate) fn ask_agents(&mut self, id: Option<Id>, now: bool, cx: &mut Context<Self>) {
        let place = id.map_or(String::new(), |id| self.place_in(id));
        let fresh = |t: &Instant| t.elapsed() < FRESH;
        if !now && self.agents.asked.get(&place).is_some_and(fresh) {
            return;
        }
        self.agents.asked.insert(place.clone(), Instant::now());
        let id = id.filter(|_| !place.is_empty());
        self.act_then(
            proto::LIST,
            json!(proto::AgentsParams { project_id: id }),
            // An older service doesn't know the call: then it is claude and
            // codex, as before.
            QUIET,
            None,
            move |_, v, _, cx| {
                if let Ok(all) = serde_json::from_value::<Vec<AgentHere>>(v.clone())
                    && !all.is_empty()
                {
                    set(&place, all);
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// Run an agent or its sign-in in a terminal of project `id`.
    pub(crate) fn open_agent(
        &mut self,
        id: Id,
        agent: Agent,
        sign_in: bool,
        cx: &mut Context<Self>,
    ) {
        let p = proto::AgentOpenParams {
            project_id: id,
            id: agent.as_str().into(),
            sign_in,
        };
        self.pages.menu = None;
        self.act_then(
            proto::OPEN,
            json!(p),
            "terminal",
            None,
            |this, v, _, cx| {
                let Some(id) = v["id"].as_i64() else { return };
                this.go(crate::pages::Page::Session, cx);
                this.select(crate::projects::session_key(id, SessionKind::Terminal), cx);
            },
            cx,
        );
    }

    /// A new chat in project `id`, with the list of all agents open.
    pub(crate) fn more_agents(
        &mut self,
        id: Id,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.blank_chat(id, window, cx);
        self.pages.menu = None;
        self.toggle_picker(window, cx);
        self.show_more(window, cx);
    }

    /// Who can chat in project `id`, and `now` even if it no longer can.
    pub(crate) fn chat_kinds(&self, id: Id, now: Option<SessionKind>) -> Vec<SessionKind> {
        let (on, _) = self.agents_at(&self.place_in(id));
        let on = on.iter().filter(|a| a.agent.can.chat);
        let mut all: Vec<SessionKind> = on.map(|a| a.agent.id.into()).collect();
        if let Some(k) = now
            && !all.contains(&k)
        {
            all.push(k);
        }
        all
    }

    /// Who a new schedule in project `id` is for: the last used one there.
    pub(crate) fn usual_for_schedules(&self, id: Id) -> SessionKind {
        let first = self.chat_kinds(id, None).first().copied();
        first.unwrap_or(SessionKind::Claude)
    }

    /// Start with `agent` in project `id`: an empty chat, or its program in a
    /// terminal when that is all it has.
    pub(crate) fn start_with(
        &mut self,
        id: Id,
        agent: Agent,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if can(agent, &self.place_in(id)).chat {
            self.blank_with(id, agent.into(), window, cx);
        } else {
            self.open_agent(id, agent, false, cx);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The known agents, of which `on` are installed.
    pub fn some(on: &[&str]) -> Vec<AgentHere> {
        let all = known::built_in().iter();
        all.map(|a| AgentHere {
            agent: a.clone(),
            path: on.contains(&a.id.as_str()).then(|| "/bin/x".into()),
            version: None,
            problem: None,
            tried_at: None,
        })
        .collect()
    }

    fn ids(v: &[AgentHere]) -> Vec<&'static str> {
        v.iter().map(|a| a.agent.id.as_str()).collect()
    }

    #[test]
    fn the_last_used_come_first() {
        set("t-order", some(&["claude", "codex", "gemini", "goose"]));
        let p: Vec<ProjectView> = serde_json::from_value(json!([{
            "id": 1, "name": "x", "path": "/x",
            "sessions": [
                {"id": 1, "project_id": 1, "kind": "goose", "title": "", "state": "idle",
                 "created_at": 9, "updated_at": 9},
                {"id": 2, "project_id": 1, "kind": "codex", "title": "", "state": "idle",
                 "created_at": 5, "updated_at": 50},
                {"id": 3, "project_id": 1, "kind": "terminal", "title": "", "state": "idle",
                 "created_at": 99, "updated_at": 99}]
        }]))
        .unwrap();
        let (on, off) = sorted("t-order", &p);
        assert_eq!(ids(&on), ["goose", "codex", "claude", "gemini"]);
        assert_eq!(on.len() + off.len(), known::built_in().len());
        assert!(off.iter().all(|a| missing(a, "gpu") == "Not found on gpu."));
    }

    #[test]
    fn one_with_a_problem_is_not_offered() {
        let mut all = some(&["claude", "codex"]);
        all[1].problem = Some("Too old.".into());
        assert_eq!(missing(&all[1], ""), "Too old.");
        set("t-problem", all);
        assert_eq!(able("t-problem", |c| c.chat), [Agent::Claude]);
    }

    #[test]
    fn typing_finds_by_name_maker_and_program() {
        let all = some(&[]);
        let hits = |q: &str| {
            let v: Vec<AgentHere> = all.iter().filter(|a| found(a, q)).cloned().collect();
            ids(&v)
        };
        assert_eq!(hits("cop"), ["copilot"]);
        assert_eq!(hits("agy"), ["antigravity"]);
        assert_eq!(hits("google gem"), ["gemini"]);
        assert_eq!(hits("").len(), all.len());
    }

    #[test]
    fn no_dollars_from_who_never_says() {
        assert_eq!(cost(Agent::Codex, 0.), None);
        assert_eq!(cost(Agent::Claude, 0.).as_deref(), Some("$0.00"));
        assert_eq!(cost(Agent::Codex, 0.2).as_deref(), Some("$0.20"));
        assert_eq!(with_cost("done", Agent::Codex, 0.), "done");
        assert_eq!(with_cost("done", Agent::Claude, 1.), "done · $1.00");
    }

    #[test]
    fn an_own_agent_has_the_name_it_was_given() {
        let own = known::OwnAgent {
            id: "t-mine".into(),
            name: "My helper".into(),
            how: known::How::Acp,
            command: vec!["x".into()],
        };
        let a = Agent::read("t-mine");
        assert_eq!(label(a), "t-mine");
        let here = AgentHere {
            agent: own.info(),
            path: None,
            version: None,
            problem: None,
            tried_at: None,
        };
        set("t-own", vec![here]);
        assert_eq!(label(a), "My helper");
        assert_eq!(label(Agent::Claude), "Claude");
    }
}
