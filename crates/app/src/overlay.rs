//! Window-wide overlays: the keyboard shortcuts sheet (`?`) and the command
//! palette (`⌘K`). Geometry from docs/prototype.html (`.help`, `.pal`).

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, SharedString, Size, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
    px, rgba,
};
use gpui_component::input::Input;
use mellifer_ui::{c, color::*, kbd, text};

use crate::model::Model;
use crate::pages::Page;
use crate::view::MainView;

/// Which overlay is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Overlay {
    #[default]
    None,
    Help,
    Palette,
    /// A sheet from `forms.rs` (New goal, New crew, …).
    Form,
}

/// What a palette item does.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Go(Page),
    /// Open a session or crew (a sidebar key).
    Select(String),
    /// Select a crew and put text in the composer.
    Compose {
        crew: String,
        text: String,
    },
    NextNeed,
    /// Open a sheet: Start an agent, New goal, Draft a pull request.
    NewAgent,
    NewGoal,
    DraftPr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub group: &'static str,
    pub label: String,
    pub keys: &'static str,
    pub action: Action,
}

/// Every palette item for the current model.
pub fn items(m: &Model) -> Vec<Item> {
    let mut v = vec![Item {
        group: "Go to",
        label: "Next session that needs you".into(),
        keys: "N",
        action: Action::NextNeed,
    }];
    let go: [(&str, &str, Page); 12] = [
        ("Sessions", "G C", Page::Session),
        ("Project board", "G P", Page::Project),
        ("Goals", "G O", Page::Goal),
        ("Swarm", "G W", Page::Swarm),
        ("Tasks: GitHub, Linear and Slack", "G I", Page::Tasks),
        ("Review", "G R", Page::Review),
        ("Ship: pull requests and merge train", "G S", Page::Ship),
        ("Boxes", "G B", Page::Boxes),
        ("Team and bots", "G T", Page::Team),
        ("Usage and budgets", "G U", Page::Usage),
        ("Access and secrets", "G A", Page::Access),
        ("Audit log", "G L", Page::Audit),
    ];
    for (label, keys, page) in go {
        v.push(Item {
            group: "Go to",
            label: label.into(),
            keys,
            action: Action::Go(page),
        });
    }
    v.push(Item {
        group: "Go to",
        label: "Settings".into(),
        keys: "G ,",
        action: Action::Go(Page::Settings),
    });
    for (group, label, keys, action) in [
        ("Start", "New agent", "C", Action::NewAgent),
        ("Goals", "New goal", "", Action::NewGoal),
        ("Actions", "Draft a pull request", "", Action::DraftPr),
    ] {
        v.push(Item {
            group,
            label: label.into(),
            keys,
            action,
        });
    }
    for b in &m.boxes {
        for p in &b.projects {
            for s in &p.sessions {
                v.push(Item {
                    group: "Sessions",
                    label: format!("Open {}", s.name),
                    keys: "",
                    action: Action::Select(s.key.clone()),
                });
            }
        }
    }
    for b in &m.boxes {
        for p in &b.projects {
            if let Some(key) = &p.key {
                v.push(Item {
                    group: "Crews",
                    label: format!("Message the {} crew", p.name),
                    keys: "",
                    action: Action::Compose {
                        crew: key.clone(),
                        text: String::new(),
                    },
                });
                v.push(Item {
                    group: "Crews",
                    label: format!("Give the {} crew a goal", p.name),
                    keys: "",
                    action: Action::Compose {
                        crew: key.clone(),
                        text: "/goal ".into(),
                    },
                });
            }
        }
    }
    v
}

/// Items whose label contains `q` (case-insensitive), in order.
pub fn filter(items: Vec<Item>, q: &str) -> Vec<Item> {
    let q = q.trim().to_lowercase();
    items
        .into_iter()
        .filter(|i| q.is_empty() || i.label.to_lowercase().contains(&q))
        .collect()
}

/// Full-window dimmer. (Relative sizes on an absolute child of the root
/// resolve to zero here, so it takes the viewport size.)
fn scrim(vp: Size<Pixels>, cx: &mut Context<MainView>) -> gpui::Stateful<gpui::Div> {
    div()
        .id("scrim")
        .absolute()
        .top_0()
        .left_0()
        .w(vp.width)
        .h(vp.height)
        .bg(rgba(0x0505_0580))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.close_overlay(window, cx);
        }))
}

fn kbds(keys: &str) -> gpui::Div {
    let d = div().flex();
    if keys.is_empty() {
        d
    } else {
        d.child(kbd(keys.to_string()))
    }
}

/// The `?` sheet.
pub fn help(vp: Size<Pixels>, cx: &mut Context<MainView>) -> AnyElement {
    let row = |label: &'static str, keys: &'static str| {
        div()
            .flex_1()
            .flex_basis(px(0.))
            .h(px(38.))
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(c(LINE))
            .child(text(label, 14., INK2))
            .child(kbds(keys))
    };
    let pair = |a: (&'static str, &'static str), b: Option<(&'static str, &'static str)>| {
        div()
            .flex()
            .gap(px(32.))
            .child(row(a.0, a.1))
            .child(match b {
                Some(b) => row(b.0, b.1),
                None => div()
                    .flex_1()
                    .flex_basis(px(0.))
                    .h(px(38.))
                    .border_b_1()
                    .border_color(c(LINE)),
            })
    };
    let h4 = |t: &'static str| {
        text(t, 13., MUTE)
            .font_weight(FontWeight::MEDIUM)
            .mt(px(14.))
            .mb(px(2.))
    };
    let sheet = div()
        .id("help")
        .absolute()
        .left(vp.width / 2. - px(340.))
        .top((vp.height / 2. - px(275.)).max(px(20.)))
        .w(px(680.))
        .bg(c(0x1C1C1A))
        .border_1()
        .border_color(c(LINE2))
        .rounded(px(16.))
        .py(px(24.))
        .px(px(28.))
        .flex()
        .flex_col()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .child(text("Keyboard shortcuts", 18., INK).font_weight(FontWeight::SEMIBOLD))
                .child(div().flex_1())
                .child(text(
                    "Shortcuts work whenever you are not typing. Esc leaves a text box.",
                    13.5,
                    MUTE,
                )),
        )
        .child(h4("Everywhere"))
        .child(pair(
            ("Command palette", "⌘K"),
            Some(("Next session that needs you", "N")),
        ))
        .child(pair(
            ("Tasks · Ship · Audit", "G I"),
            Some(("This list", "?")),
        ))
        .child(h4("Agent views"))
        .child(pair(("Session", "G C"), Some(("Project board", "G P"))))
        .child(pair(("Goals", "G O"), Some(("Swarm", "G W"))))
        .child(pair(("Go to Review", "G R"), Some(("Go to Ship", "G S"))))
        .child(pair(("Go to Boxes", "G B"), Some(("Go to Usage", "G U"))))
        .child(pair(("Go to Team", "G T"), Some(("Go to Access", "G A"))))
        .child(pair(("Go to Audit", "G L"), Some(("Settings", "G ,"))))
        .child(h4("Composer"))
        .child(pair(
            ("Send a message or a /goal", "Enter"),
            Some(("Leave the text box", "Esc")),
        ));
    scrim(vp, cx).child(sheet).into_any_element()
}

/// The `⌘K` palette.
pub fn palette(v: &MainView, vp: Size<Pixels>, cx: &mut Context<MainView>) -> AnyElement {
    let shown = v.palette_items(cx);
    let sel = v.palette_sel.min(shown.len().saturating_sub(1));
    let mut list = div()
        .id("pal-list")
        .max_h(px(420.))
        .overflow_y_scroll()
        .pt(px(6.))
        .pb(px(8.))
        .flex()
        .flex_col();
    let mut last_group = "";
    for (ix, it) in shown.iter().enumerate() {
        if it.group != last_group {
            last_group = it.group;
            list = list.child(
                text(it.group, 13., MUTE)
                    .flex_none()
                    .px(px(22.))
                    .pt(px(10.))
                    .pb(px(6.)),
            );
        }
        let on = ix == sel;
        let action = it.action.clone();
        list = list.child(
            div()
                .id(("pal", ix))
                .flex_none()
                .mx(px(6.))
                .h(px(44.))
                .px(px(16.))
                .rounded(px(10.))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(on, |d| d.bg(c(HI)))
                .hover(|d| d.bg(c(HI)))
                .child(text(SharedString::from(it.label.clone()), 15., INK).flex_1())
                .child(kbds(it.keys))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.run_action(action.clone(), window, cx);
                })),
        );
    }
    if shown.is_empty() {
        list = list.child(text("Nothing matches", 14., MUTE).px(px(22.)).py(px(14.)));
    }
    let boxed = div()
        .id("pal")
        .absolute()
        .left(vp.width / 2. - px(300.))
        .top(px(100.))
        .w(px(600.))
        .bg(c(0x1C1C1A))
        .border_1()
        .border_color(c(LINE2))
        .rounded(px(16.))
        .overflow_hidden()
        .flex()
        .flex_col()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .h(px(56.))
                .px(px(8.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(c(LINE))
                .child(
                    Input::new(&v.palette_input)
                        .appearance(false)
                        .text_size(px(16.))
                        .w_full(),
                ),
        )
        .child(list);
    scrim(vp, cx).child(boxed).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_palette_has_pages_sessions_and_crews() {
        let all = items(&Model::demo());
        assert!(all.iter().any(|i| i.action == Action::Go(Page::Review)));
        assert!(all.iter().any(|i| i.group == "Sessions"));
        let f = filter(all, "review");
        assert!(!f.is_empty());
        assert!(f.iter().all(|i| i.label.to_lowercase().contains("review")));
    }
}
