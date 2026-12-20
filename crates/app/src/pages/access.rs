//! The access page. Reference: docs/screenshots/prototype-access.png.
//!
//! Demo: the prototype's broker requests and policy file. Live: Mellifer has
//! no secret broker, but it does sandbox every run, so the page shows the
//! permission denials runs hit and the sandbox rules this build enforces.

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use mellifer_protocol::StatusResult;
use mellifer_ui::{Tone, c, ca, color::*, mono, pill_tone, text};

use super::{audit::start_of_today, ctx, empty, kpi, kpis, lab, rank, sbody, top};
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// The demo request row under the pointer; its rule lines light up.
    hover: Option<usize>,
}

struct Req {
    session: &'static str,
    method: &'static str,
    url: &'static str,
    secret: &'static str,
    result: &'static str,
    tone: Tone,
    /// Policy lines that decided it.
    lines: &'static [usize],
}

/// The rows as the capture shows them, newest first.
const REQS: [Req; 6] = [
    Req {
        session: "fix-auth-redirect",
        method: "POST",
        url: "api.stripe.com/v1/checkout/sessions",
        secret: "stripe-test",
        result: "Waiting on you",
        tone: Tone::Amb,
        lines: &[6, 7, 8, 9, 10],
    },
    Req {
        session: "fix-auth-redirect",
        method: "GET",
        url: "github.com/acme/api-server.git",
        secret: "github-bot",
        result: "Allowed",
        tone: Tone::Mute,
        lines: &[4],
    },
    Req {
        session: "checkout-perf",
        method: "POST",
        url: "api.stripe.com/v1/prices",
        secret: "stripe-test",
        result: "Blocked: path not allowed",
        tone: Tone::Red,
        lines: &[9],
    },
    Req {
        session: "migrate-to-vite",
        method: "GET",
        url: "raw.githubusercontent.com/…/install.sh",
        secret: "none",
        result: "Blocked: not on allowlist",
        tone: Tone::Red,
        lines: &[1, 2],
    },
    Req {
        session: "checkout-perf",
        method: "GET",
        url: "registry.npmjs.org/decimal.js",
        secret: "none",
        result: "Allowed",
        tone: Tone::Mute,
        lines: &[3],
    },
    Req {
        session: "fix-auth-redirect",
        method: "POST",
        url: "api.stripe.com/v1/checkout/sessions",
        secret: "stripe-test",
        result: "Waiting on you",
        tone: Tone::Amb,
        lines: &[6, 7, 8, 9, 10],
    },
];

const POL: [&str; 15] = [
    "# .mellifer/policy.yaml",
    "egress:",
    "  allow:",
    "    - registry.npmjs.org",
    "    - github.com/acme/*",
    "secrets:",
    "  stripe-test:",
    "    hosts: [api.stripe.com]",
    "    methods: [POST]",
    "    paths: [/v1/checkout/*]",
    "    approve: once",
    "  aws-prod:",
    "    approve: two people",
    "paths:",
    "  deny_write: [infra/prod/**]",
];

/// What this build enforces: crates/daemon/src/exec.rs (claude's sandbox
/// settings and tool lists) and merge.rs (`TEST_SANDBOX`).
const SANDBOX: [&str; 24] = [
    "# worker runs (claude sandbox)",
    "writes:  its own worktree",
    "network: proxied, unknown",
    "         hosts denied",
    "bash:    sandboxed, no retry",
    "         outside the sandbox",
    "blocked: git push, gh, git",
    "         checkout/switch/worktree",
    "# lead runs",
    "tools:   Read Glob Grep,",
    "         git ls-files/status",
    "writes:  none",
    "# proof command (sandbox-exec)",
    "writes:  goal worktree, tmp",
    "network: loopback only",
    "env:     cleared, allowlist",
    "hidden:  ~/.ssh ~/.gnupg ~/.aws",
    "         ~/.azure ~/.kube",
    "         ~/.docker ~/.config",
    "         ~/.claude ~/.codex",
    "         ~/.mellifer .gitconfig",
    "         ~/Library/Keychains",
    "         .netrc .npmrc .pypirc",
    "         .git-credentials",
];

#[derive(Debug, Clone, PartialEq)]
struct Denial {
    run: String,
    what: String,
    crew: String,
    at: i64,
}

/// "Bash rm -rf /", "Write /etc/hosts", or the tool name and its raw input.
fn denial_text(d: &serde_json::Value) -> String {
    let name = d.get("tool_name").and_then(|v| v.as_str()).unwrap_or("?");
    let input = d.get("tool_input");
    let arg = input.and_then(|i| {
        ["command", "file_path", "path", "url", "pattern", "query"]
            .iter()
            .find_map(|k| i.get(*k).and_then(|v| v.as_str()))
            .map(str::to_string)
    });
    match (arg, input) {
        (Some(a), _) => format!("{name} {}", a.lines().next().unwrap_or("")),
        (None, Some(i)) if !i.is_null() && i.as_object().is_none_or(|o| !o.is_empty()) => {
            format!("{name} {i}")
        }
        _ => name.to_string(),
    }
}

/// Every denial across the runs in `status`, newest run first.
fn denials(s: &StatusResult) -> Vec<Denial> {
    let mut v = Vec::new();
    for cv in &s.crews {
        for g in &cv.goals {
            for r in &g.runs {
                for d in r.denials.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                    v.push(Denial {
                        run: r.title.clone(),
                        what: denial_text(d),
                        crew: cv.crew.name.clone(),
                        at: r.created_at,
                    });
                }
            }
        }
    }
    v.sort_by_key(|d| std::cmp::Reverse(d.at));
    v
}

/// (runs today, all runs) across the status.
fn run_counts(s: &StatusResult, today: i64) -> (usize, usize) {
    let runs = s
        .crews
        .iter()
        .flat_map(|c| c.goals.iter())
        .flat_map(|g| g.runs.iter());
    let mut t = 0;
    let mut all = 0;
    for r in runs {
        all += 1;
        if r.created_at >= today {
            t += 1;
        }
    }
    (t, all)
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let (sub, main, aside) = if v.model.demo {
        demo_body(v, cx)
    } else {
        live_body(v)
    };
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(top("Access & secrets", Some(sub.into()), div()))
        .child(sbody().child(main).child(aside))
        .into_any_element()
}

fn code_block(lines: Vec<Div>) -> Div {
    div()
        .bg(c(KBD))
        .border_1()
        .border_color(c(LINE))
        .rounded(px(12.))
        .py(px(12.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .children(lines)
}

fn code_line(s: &str, color: u32, lit: bool) -> Div {
    div()
        .px(px(14.))
        .h(px(24.))
        .flex()
        .items_center()
        .when(lit, |d| d.bg(ca(SAGE, 0.14)))
        .child(
            text(s.to_string(), 13., color)
                .font_family(mono())
                .line_height(px(24.))
                .whitespace_nowrap(),
        )
}

fn para(t: &str) -> Div {
    text(t.to_string(), 14., INK2).line_height(px(22.4))
}

fn head_row(cols: &[(&str, Option<f32>)]) -> Div {
    div().flex().children(cols.iter().map(|(t, w)| {
        let d = text(t.to_string(), 13., MUTE)
            .font_weight(FontWeight::MEDIUM)
            .px(px(12.))
            .pb(px(10.))
            .whitespace_nowrap();
        match w {
            Some(w) => d.w(px(*w)).flex_none(),
            None => d.flex_1().min_w_0(),
        }
    }))
}

fn cell(t: impl Into<SharedString>, w: Option<f32>, color: u32) -> Div {
    let d = text(t, 13.5, color)
        .font_family(mono())
        .p(px(12.))
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis();
    match w {
        Some(w) => d.w(px(w)).flex_none(),
        None => d.flex_1().min_w_0(),
    }
}

fn demo_body(v: &MainView, cx: &mut Context<MainView>) -> (&'static str, AnyElement, AnyElement) {
    let hover = v.pages.access.hover;
    let tiles = kpis(vec![
        kpi("Requests today", "2,914", None),
        kpi("Blocked", "37", None),
        kpi("Secret uses", "212", None),
        kpi("Waiting on you", "1", None),
    ]);
    let mut table = div().flex().flex_col().overflow_hidden().child(head_row(&[
        ("Session", Some(162.)),
        ("Request", Some(364.)),
        ("Secret", Some(113.)),
        ("Result", Some(160.)),
    ]));
    for (ix, r) in REQS.iter().enumerate() {
        table = table.child(
            div()
                .id(("acc-row", ix))
                .flex()
                .flex_none()
                .border_t_1()
                .border_color(c(LINE))
                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                    let st = &mut this.pages.access;
                    if *h {
                        st.hover = Some(ix);
                    } else if st.hover == Some(ix) {
                        st.hover = None;
                    }
                    cx.notify();
                }))
                .child(cell(r.session, Some(162.), INK2))
                .child(cell(format!("{} {}", r.method, r.url), Some(364.), INK))
                .child(cell(r.secret, Some(113.), INK2))
                .child(
                    div()
                        .w(px(160.))
                        .flex_none()
                        .p(px(12.))
                        .flex()
                        .child(pill_tone(r.result, r.tone)),
                ),
        );
    }
    let main = rank("acc-body").child(tiles).child(
        div()
            .flex()
            .flex_col()
            .child(
                text(
                    "Live requests · hover one to see the rule that decided it",
                    14.,
                    MUTE,
                )
                .mb(px(10.)),
            )
            .child(table),
    );
    let lit: &[usize] = hover.map(|i| REQS[i].lines).unwrap_or(&[]);
    let aside = ctx("acc-pol", 340.)
        .child(lab("Policy, in the repo"))
        .child(code_block(
            POL.iter()
                .enumerate()
                .map(|(i, l)| code_line(l, if i == 0 { DIM } else { INK2 }, lit.contains(&i)))
                .collect(),
        ))
        .child(para(
            "Changes to this file are reviewed like code. Production secrets need two people.",
        ));
    (
        "Agents never hold keys. Every request goes through the broker.",
        main.into_any_element(),
        aside.into_any_element(),
    )
}

fn live_body(v: &MainView) -> (&'static str, AnyElement, AnyElement) {
    let live = v.model.live.as_deref();
    let today = start_of_today();
    let (runs_today, all_runs) = live.map(|s| run_counts(s, today)).unwrap_or((0, 0));
    let list = live.map(denials).unwrap_or_default();
    let needs = live.map(|s| s.needs_you).unwrap_or(0);
    let tiles = kpis(vec![
        kpi("Runs today", runs_today.to_string(), None),
        kpi("Permission denials", list.len().to_string(), None),
        kpi("Sandboxed runs", all_runs.to_string(), None),
        kpi("Waiting on you", needs.to_string(), None),
    ]);
    let block = if list.is_empty() {
        div().flex().min_h(px(300.)).child(empty(
            "No denials",
            if live.is_none() {
                "Can't reach melliferd, so there are no runs to show."
            } else {
                "When a run asks for a tool or command its sandbox doesn't allow, it shows up here."
            },
        ))
    } else {
        div()
            .flex()
            .flex_col()
            .child(text("Recent denials", 14., MUTE).mb(px(10.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(head_row(&[
                        ("Run", Some(200.)),
                        ("Denied", None),
                        ("Crew", Some(140.)),
                    ]))
                    .children(list.iter().map(|d| {
                        div()
                            .flex()
                            .border_t_1()
                            .border_color(c(LINE))
                            .child(cell(d.run.clone(), Some(200.), INK2))
                            .child(cell(d.what.clone(), None, INK))
                            .child(cell(d.crew.clone(), Some(140.), MUTE))
                    })),
            )
    };
    let main = rank("acc-body").child(tiles).child(block);
    let aside = ctx("acc-pol", 340.)
        .child(lab("Sandbox, in this build"))
        .child(code_block(
            SANDBOX
                .iter()
                .map(|l| code_line(l, if l.starts_with('#') { DIM } else { INK2 }, false))
                .collect(),
        ))
        .child(para(
            "These rules are built into the daemon and can't be changed yet. Mellifer never holds your Claude or GitHub keys: runs use your own claude and gh sign-ins.",
        ));
    (
        "Agents never get your keys. Runs are sandboxed.",
        main.into_any_element(),
        aside.into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn denial_text_prefers_the_command_or_path() {
        assert_eq!(
            denial_text(&json!({"tool_name":"Bash","tool_input":{"command":"git push origin\nx"}})),
            "Bash git push origin"
        );
        assert_eq!(
            denial_text(&json!({"tool_name":"Write","tool_input":{"file_path":"/etc/hosts"}})),
            "Write /etc/hosts"
        );
        assert_eq!(denial_text(&json!({"tool_name":"WebFetch"})), "WebFetch");
        assert_eq!(
            denial_text(&json!({"tool_name":"X","tool_input":{"n":1}})),
            "X {\"n\":1}"
        );
    }

    #[test]
    fn sandbox_lines_fit_the_aside() {
        // 296px aside minus 28px padding, at about 7.8px per mono char.
        for l in SANDBOX {
            assert!(l.chars().count() <= 34, "{l}");
        }
    }
}
