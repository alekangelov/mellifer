//! Settings › Agents: what was found and where, what works with each, a test,
//! and the user's own.

use std::collections::{BTreeMap, HashMap};

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use mellifer_core::{Agent, Id};
use mellifer_protocol::agents::{self as proto, AgentHere, AgentTest, Can, How, OwnAgent};
use mellifer_ui::{BtnKind, c, color::*, icon, mono_text, px, rd, text, ts};
use serde_json::json;

use super::{btn_sm, h3, note_el, rows, scard};
use crate::agents::{missing, place_of, ready, set};
use crate::pages::{dropdown_owned, seg, text_box};
use crate::prefs;
use crate::view::{MainView, agent_logo, clipped, tip};

/// The agents of a computer asked about in a test: `agents.test` can take a
/// minute, and one at a time is enough.
const TESTING: &str = "agent-test";

#[derive(Default)]
pub struct State {
    /// The box whose agents are shown; empty for this computer.
    place: String,
    /// The row that is open.
    open: Option<Agent>,
    /// What the last test of each said, by place.
    said: HashMap<(String, Agent), (bool, String)>,
    testing: Option<Agent>,
    /// The form for one of the user's own.
    edit: Option<Edit>,
    /// Remove was pressed once.
    sure: Option<Agent>,
    /// The page was opened for this one, which comes first.
    first: Option<Agent>,
}

struct Edit {
    /// Empty for a new one.
    id: String,
    how: How,
    err: Option<String>,
}

/// What works, in a few words.
fn works(can: &Can) -> Vec<&'static str> {
    let all = [
        (can.chat, "Chats"),
        (can.models, "Models"),
        (can.effort, "Effort"),
        (can.plan, "Plan only"),
        (can.images, "Images"),
        (can.pdfs, "PDFs"),
        (can.commands, "Commands"),
        (can.asks, "Asks before it acts"),
        (can.cost, "Says what it costs"),
        (can.crew, "Crews"),
        (can.second_look, "Second look"),
    ];
    let mut out: Vec<&str> = all.into_iter().filter(|a| a.0).map(|a| a.1).collect();
    if !can.chat {
        out.push("Terminal");
    }
    out
}

/// A command as the user writes it, in parts. Quotes keep spaces together;
/// nothing else has a meaning, as no shell ever sees it.
fn split(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut part: Option<String> = None;
    let mut quote = None;
    for ch in line.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => part.get_or_insert_default().push(ch),
            None if ch == '"' || (ch == '\'' && part.as_ref().is_none_or(|p| p.is_empty())) => {
                quote = Some(ch);
                part.get_or_insert_default();
            }
            None if ch.is_whitespace() => out.extend(part.take()),
            None => part.get_or_insert_default().push(ch),
        }
    }
    if quote.is_some() {
        return Err("A quote isn't closed.".into());
    }
    out.extend(part);
    Ok(out)
}

/// `split` undone.
fn join(command: &[String]) -> String {
    let quoted = |a: &String| match a.is_empty() || a.contains([' ', '\t', '\'', '"']) {
        true if a.contains('"') => format!("'{a}'"),
        true => format!("\"{a}\""),
        false => a.clone(),
    };
    command.iter().map(quoted).collect::<Vec<_>>().join(" ")
}

/// Open the page at `a`.
pub fn show(v: &mut MainView, a: Agent, cx: &mut Context<MainView>) {
    let place = v.place_here().to_string();
    let here = crate::agents::find(a, &place).is_some_and(|a| ready(&a));
    v.agents.settings.place = place;
    v.agents.settings.open = Some(a);
    v.agents.settings.first = (!here).then_some(a);
    v.pages.settings.sec = super::Sec::Agents;
    v.go(crate::pages::Page::Settings, cx);
}

/// Save the form.
pub fn save(v: &mut MainView, cx: &mut Context<MainView>) {
    let name = v.inputs.own_name.read(cx).value().trim().to_string();
    let line = v.inputs.own_command.read(cx).value().to_string();
    let Some(e) = &mut v.agents.settings.edit else {
        return;
    };
    cx.notify();
    let own = split(&line).and_then(|command| {
        let own = OwnAgent {
            id: e.id.clone(),
            name,
            how: e.how,
            command,
        };
        own.check().map(|()| own)
    });
    let own = match own {
        Ok(o) => o,
        Err(why) => {
            e.err = Some(why);
            return;
        }
    };
    e.err = None;
    v.act_then(
        proto::SAVE,
        json!(own),
        "agent-save",
        None,
        |v, r, _, cx| {
            v.agents.settings.edit = None;
            let id = r["id"].as_str().and_then(Agent::parse);
            v.agents.settings.open = id;
            look(v, cx);
            // It is what a new one needs next: does it start at all?
            if let Some(id) = id {
                test(v, id, cx);
            }
        },
        cx,
    );
}

/// A project at `place`, through which its agents are reached.
fn project_at(v: &MainView, place: &str) -> Option<Id> {
    let f = v.model.fleet.as_deref()?;
    let p = f.projects.iter().find(|p| place_of(p) == place)?;
    Some(p.project.id)
}

/// When a chat with `a` at `place` last did something, unless it failed.
fn last_chat(v: &MainView, a: Agent, place: &str) -> Option<i64> {
    let f = v.model.fleet.as_deref()?;
    let there = f.projects.iter().filter(|p| place_of(p) == place);
    let chats = there.flat_map(|p| &p.sessions);
    chats
        .filter(|s| s.kind.agent() == Some(a) && s.state == mellifer_core::SessionState::Idle)
        .map(|s| s.updated_at)
        .max()
}

/// Look again at the place on screen.
fn look(v: &mut MainView, cx: &mut Context<MainView>) {
    let place = v.agents.settings.place.clone();
    let id = project_at(v, &place);
    v.ask_agents(id, true, cx);
}

fn test(v: &mut MainView, a: Agent, cx: &mut Context<MainView>) {
    if v.agents.settings.testing.is_some() {
        return;
    }
    let place = v.agents.settings.place.clone();
    let project = project_at(v, &place).filter(|_| !place.is_empty());
    v.agents.settings.testing = Some(a);
    v.agents.settings.open = Some(a);
    v.agents.settings.said.remove(&(place.clone(), a));
    let p = proto::AgentParams {
        id: a.as_str().into(),
        project_id: project,
    };
    v.act_then(
        proto::TEST,
        json!(p),
        TESTING,
        None,
        move |v, r, _, cx| {
            v.agents.settings.testing = None;
            if let Ok(t) = serde_json::from_value::<AgentTest>(r.clone()) {
                let mut all = crate::agents::at(&place).to_vec();
                if let Some(x) = all.iter_mut().find(|x| x.agent.id == a) {
                    *x = t.agent;
                }
                set(&place, all);
                let said = &mut v.agents.settings.said;
                said.insert((place.clone(), a), (t.ok, t.text));
            }
            cx.notify();
        },
        cx,
    );
    cx.notify();
}

fn edit(
    v: &mut MainView,
    own: Option<&AgentHere>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let name = own.map_or(String::new(), |a| a.agent.name.clone());
    let command = own.map_or(String::new(), |a| join(&a.agent.command));
    v.agents.settings.edit = Some(Edit {
        id: own.map_or(String::new(), |a| a.agent.id.as_str().into()),
        how: own.map_or(How::Acp, |a| a.agent.how),
        err: None,
    });
    let i = &v.inputs;
    i.own_command
        .update(cx, |s, cx| s.set_value(command, window, cx));
    i.own_name.update(cx, |s, cx| {
        s.set_value(name, window, cx);
        s.focus(window, cx);
    });
    cx.notify();
}

pub(super) fn section(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.agents.settings;
    let (on, off) = v.agents_at(&st.place);
    let whole = off.len();
    let more = v.agents.more;
    let mut out = div()
        .flex()
        .flex_col()
        .children(
            on.iter()
                .chain(&off)
                .find(|a| st.first == Some(a.agent.id))
                .map(|a| scard(vec![card(v, a, cx)])),
        )
        .child(h3("New chats start with").when(st.first.is_none(), |d| d.mt(px(0.))))
        .child(scard(vec![rows::row(v, &prefs::AGENT, cx)]))
        .children(places(v, cx));
    let rest = |a: &&AgentHere| st.first != Some(a.agent.id);
    out = if on.is_empty() {
        let none = "No agent was found here. Install one of those below, then look again.";
        out.child(text(none, 13., MUTE).my(px(10.)))
    } else {
        let all = on.iter().filter(rest).map(|a| card(v, a, cx)).collect();
        out.child(scard(all))
    };
    out = out.child(own_form(v, cx));
    if whole == 0 {
        return out;
    }
    let head = div()
        .id("agents-off")
        .mt(px(14.))
        .mb(px(8.))
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .child(icon(
            if more {
                "chevron-down"
            } else {
                "chevron-right"
            },
            11.,
            MUTE,
        ))
        .child(text(format!("{whole} more that aren't here"), 13., MUTE))
        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
            v.agents.more = !v.agents.more;
            cx.notify();
        }));
    out.child(head).when(more, |d| {
        let all = off.iter().filter(rest);
        d.child(scard(all.map(|a| card(v, a, cx)).collect()))
    })
}

/// Which computer is shown, and "Look again".
fn places(v: &MainView, cx: &mut Context<MainView>) -> Option<Div> {
    let mut all: BTreeMap<String, ()> = BTreeMap::new();
    let f = v.model.fleet.as_deref();
    for p in f.iter().flat_map(|f| &f.projects) {
        all.insert(place_of(p).into(), ());
    }
    all.insert(String::new(), ());
    // The empty one sorts first.
    let all: Vec<String> = all.into_keys().collect();
    let on = all.iter().position(|p| *p == v.agents.settings.place);
    let title = match all.len() {
        1 => h3("On this computer").flex_1(),
        _ => h3("Agents on").flex_none(),
    };
    let list = (all.len() > 1).then(|| {
        let name = |p: &String| match p.as_str() {
            "" => "This computer".into(),
            p => SharedString::from(p.to_string()),
        };
        dropdown_owned(
            "agents-place",
            all.iter().map(name).collect(),
            on.unwrap_or(0),
            (200., super::CTL_H),
            v,
            cx,
            std::rc::Rc::new(move |v: &mut MainView, i| {
                v.agents.settings.place = all[i].clone();
                v.agents.settings.open = None;
            }),
        )
    });
    // A place that wasn't asked yet is asked by drawing it.
    let place = v.agents.settings.place.clone();
    if !place.is_empty() && !v.agents.was_asked(&place) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, look);
        })
        .detach();
    }
    Some(
        div()
            .flex()
            .items_center()
            .mt(px(24.))
            .mb(px(8.))
            .gap(px(10.))
            .child(title.my(px(0.)))
            .when_some(list, |d, l| d.child(l).child(div().flex_1()))
            .child(
                btn_sm(BtnKind::Ghost, "Look again")
                    .id("agents-look")
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                        look(v, cx);
                        crate::toast::push(v, "Looking again");
                    })),
            ),
    )
}

/// `CC` in its box, as on the rest of the page.
fn mark(a: Agent) -> Div {
    div()
        .size(px(32.))
        .flex_none()
        .rounded(rd(9.))
        .bg(c(HI))
        .flex()
        .items_center()
        .justify_center()
        .child(agent_logo(a, 18.))
}

fn card(v: &MainView, a: &AgentHere, cx: &mut Context<MainView>) -> Div {
    let st = &v.agents.settings;
    let id = a.agent.id;
    let here = ready(a);
    let open = st.open == Some(id);
    let whose = match a.agent.own {
        true => "Added by you",
        false => a.agent.maker.as_str(),
    };
    let tried = match a.tried_at.max(last_chat(v, id, &st.place)) {
        _ if !here => None,
        Some(at) => {
            let s = match crate::away::now() - at {
                ..60 => "Used just now".to_string(),
                s => format!("Used {} ago", crate::away::span(s)),
            };
            Some(text(s, 12.5, MUTE))
        }
        None => Some(text("Not tried yet", 12.5, AMB)),
    };
    let about = match here {
        true => works(&a.agent.can).join(" · "),
        // Said below, with what to do about it.
        false if open => String::new(),
        false => missing(a, &st.place),
    };
    let head = div()
        .id(SharedString::from(format!("agent-card-{id}")))
        .flex()
        .items_center()
        .gap(px(12.))
        .py(mellifer_ui::dn(11.))
        .cursor_pointer()
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            let st = &mut v.agents.settings;
            st.open = (st.open != Some(id)).then_some(id);
            st.sure = None;
            cx.notify();
        }))
        .child(mark(id).when(!here, |d| d.opacity(0.5)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(8.))
                        .child(
                            text(a.agent.name.clone(), 14., if here { INK } else { INK2 })
                                .font_weight(FontWeight::MEDIUM)
                                .flex_none(),
                        )
                        .child(clipped(text(whose.to_string(), 12.5, DIM))),
                )
                .when(!about.is_empty(), |d| {
                    d.child(clipped(text(about, 12.5, MUTE)))
                }),
        )
        .children(tried.map(|t| t.flex_none()))
        .child(icon(
            if open { "chevron-up" } else { "chevron-down" },
            12.,
            MUTE,
        ));
    let card = div().flex().flex_col().child(head);
    if !open {
        return card;
    }
    let project = project_at(v, &st.place);
    let inside = if here {
        details(v, a, project, cx)
    } else {
        let mut d = div().child(v.how_to_get(a, &st.place, project, cx));
        if a.agent.own {
            d = d.child(own_buttons(v, a, cx).px(px(10.)));
        }
        d
    };
    // What isn't here has a margin of its own.
    card.child(inside.pl(px(if here { 44. } else { 34. })).pb(px(14.)))
}

/// Where it is, what it doesn't do, and what can be done with it.
fn details(v: &MainView, a: &AgentHere, project: Option<Id>, cx: &mut Context<MainView>) -> Div {
    let st = &v.agents.settings;
    let id = a.agent.id;
    let fact = |k: &'static str, t: String| {
        div()
            .flex()
            .gap(px(12.))
            .child(text(k, 12.5, DIM).w(px(76.)).flex_none())
            .child(
                mono_text(t, 12.5, INK2)
                    .flex_1()
                    .min_w_0()
                    .line_height(ts(18.)),
            )
    };
    let path = a.path.clone().filter(|p| !p.is_empty());
    let mut d = div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .children(path.map(|p| fact("Program", p)))
        .children(a.version.clone().map(|t| fact("Version", t)));
    if a.agent.own {
        d = d.child(fact("Runs", join(&a.agent.command)));
    }
    let can = &a.agent.can;
    let mut notes = can.notes.clone();
    if can.chat && !can.known {
        notes.push("Test it once to see what else it can do.".into());
    }
    if !can.sandbox && !notes.iter().any(|n| n.contains("sandbox")) {
        notes.push(mellifer_core::agents::NO_SANDBOX.into());
    }
    for n in notes {
        d = d.child(
            div()
                .flex()
                .gap(px(8.))
                .child(text("·", 12.5, DIM))
                .child(text(n, 12.5, MUTE).flex_1().min_w_0().line_height(ts(18.))),
        );
    }
    let said = st.said.get(&(st.place.clone(), id));
    if let Some((ok, t)) = said {
        d = d.child(text(t.clone(), 13., if *ok { GOOD } else { RED }).line_height(ts(19.)));
    }
    let testing = st.testing == Some(id) && v.busy(TESTING);
    let mut row = div().mt(px(6.)).flex().items_center().gap(px(8.));
    if can.chat {
        row = row.child(
            btn_sm(BtnKind::Default, if testing { "Testing…" } else { "Test" })
                .id(SharedString::from(format!("agent-test-{id}")))
                .when(testing, |d| d.opacity(0.6))
                .cursor_pointer()
                .tooltip(tip("Starts it once. No message is sent"))
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    if !v.busy(TESTING) {
                        v.agents.settings.testing = None;
                    }
                    test(v, id, cx);
                })),
        );
    }
    if let Some(p) = project {
        if can.chat && !a.agent.sign_in.is_empty() {
            row = row.child(
                btn_sm(BtnKind::Default, "Sign in")
                    .id(SharedString::from(format!("agent-in-{id}")))
                    .cursor_pointer()
                    .tooltip(tip("Opens its own sign-in in a terminal"))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        v.open_agent(p, id, true, cx);
                    })),
            );
        }
        if !can.chat {
            row = row.child(
                btn_sm(BtnKind::Default, "Open it in a terminal")
                    .id(SharedString::from(format!("agent-open-{id}")))
                    .cursor_pointer()
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        v.open_agent(p, id, false, cx);
                    })),
            );
        }
    }
    d.child(row)
        .when(a.agent.own, |d| d.child(own_buttons(v, a, cx).ml(px(-10.))))
}

fn own_buttons(v: &MainView, a: &AgentHere, cx: &mut Context<MainView>) -> Div {
    let id = a.agent.id;
    let sure = v.agents.settings.sure == Some(id);
    let own = a.clone();
    div()
        .mt(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            btn_sm(BtnKind::Ghost, "Change")
                .id(SharedString::from(format!("agent-edit-{id}")))
                .cursor_pointer()
                .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                    edit(v, Some(&own), window, cx);
                })),
        )
        .child(
            btn_sm(
                BtnKind::Ghost,
                if sure { "Remove it for good" } else { "Remove" },
            )
            .when(sure, |d| d.text_color(c(RED)))
            .id(SharedString::from(format!("agent-remove-{id}")))
            .cursor_pointer()
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                cx.notify();
                if v.agents.settings.sure != Some(id) {
                    v.agents.settings.sure = Some(id);
                    return;
                }
                v.agents.settings.sure = None;
                v.act_then(
                    proto::REMOVE,
                    json!({"id": id}),
                    "agent-save",
                    None,
                    |v, _, _, cx| {
                        look(v, cx);
                        crate::toast::push(v, "Removed. Its chats are still there");
                    },
                    cx,
                );
            })),
        )
        .when(sure, |d| {
            d.child(text("Its chats stay and can be read.", 12.5, MUTE))
        })
}

/// "Add your own", or the form for it.
fn own_form(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let Some(e) = &v.agents.settings.edit else {
        return div().mt(px(10.)).flex().child(
            btn_sm(BtnKind::Default, "Add your own")
                .id("agent-add")
                .cursor_pointer()
                .on_click(cx.listener(|v, _: &ClickEvent, window, cx| {
                    edit(v, None, window, cx);
                })),
        );
    };
    let how = usize::from(e.how == How::Terminal);
    let note = match e.how {
        How::Terminal => {
            "Opens in a terminal in the project. Any program that runs in a terminal works."
        }
        _ => "Gets chats like the others. It has to speak the Agent Client Protocol.",
    };
    let line = |label: &'static str, field: Div| {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(text(label, 13., INK2).w(px(84.)).flex_none())
            .child(field.flex_1().min_w_0())
    };
    let title = match e.id.is_empty() {
        true => "Add your own",
        false => "Change it",
    };
    div()
        .mt(px(12.))
        .p(px(16.))
        .rounded(rd(12.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(INSP))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(text(title, 14., INK).font_weight(FontWeight::MEDIUM))
        .child(line("Name", text_box(v, &v.inputs.own_name)))
        .child(line(
            "Command",
            text_box(v, &v.inputs.own_command).font_family(mellifer_ui::mono()),
        ))
        .child(line(
            "Opens as",
            div().flex().child(seg(
                "own-how",
                &["Chat", "Terminal"],
                how,
                28.,
                cx,
                |v, i| {
                    if let Some(e) = &mut v.agents.settings.edit {
                        e.how = [How::Acp, How::Terminal][i.min(1)];
                    }
                },
            )),
        ))
        .child(text(note, 12.5, MUTE).line_height(ts(18.)))
        .children(e.err.clone().map(|t| note_el((t, true))))
        .child(
            div()
                .flex()
                .gap(px(8.))
                .child(
                    btn_sm(BtnKind::Primary, "Save and test")
                        .id("agent-save")
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| save(v, cx))),
                )
                .child(
                    btn_sm(BtnKind::Ghost, "Cancel")
                        .id("agent-cancel")
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                            v.agents.settings.edit = None;
                            cx.notify();
                        })),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_split_like_a_person_reads_it() {
        let s = |t: &str| split(t).unwrap();
        assert_eq!(s("goose acp"), ["goose", "acp"]);
        assert_eq!(
            s(r#""C:\Program Files\x.exe"  --a="b c" '' "#),
            [r"C:\Program Files\x.exe", "--a=b c", ""]
        );
        // Not a shell: these mean nothing.
        assert_eq!(s("x $(rm) && y"), ["x", "$(rm)", "&&", "y"]);
        assert_eq!(s("don't"), ["don't"]);
        assert!(split("\"open").is_err());
        assert!(s("  ").is_empty());
        for c in [
            vec!["x", "a b", ""],
            vec![r"C:\a b\x.exe", "it's", r#"say "hi""#],
        ] {
            let c: Vec<String> = c.into_iter().map(String::from).collect();
            assert_eq!(s(&join(&c)), c);
        }
    }

    #[test]
    fn says_only_what_works() {
        assert_eq!(works(&Can::default()), ["Terminal"]);
        let claude = Agent::Claude.can();
        assert!(works(&claude).contains(&"Says what it costs"));
        assert!(!works(&Agent::Codex.can()).contains(&"Says what it costs"));
    }
}
