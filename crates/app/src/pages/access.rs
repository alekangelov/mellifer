//! The access page. Reference: docs/screenshots/prototype-access.png.
//!
//! Demo: the prototype's broker requests and policy file. Live: Mellifer has
//! no secret broker, but it does sandbox every run, so the page shows the
//! permission denials runs hit (each opens its run) and the sandbox rules this
//! build enforces.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_protocol::StatusResult;
use mellifer_ui::{BtnKind, Tone, button, c, ca, color::*, mono, pill_tone, px, rd, text, ts};

use super::{Page, audit::start_of_today, ctx, empty_with, kpi, kpis, lab, rank, sbody, top};
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// The demo request row under the pointer, by its sequence number; its
    /// rule lines light up.
    hover: Option<usize>,
    /// Requests that arrived since the page opened (`addAcc`).
    added: usize,
    /// Seconds since the last one arrived.
    since: f32,
}

/// A new request arrives every 1.8 s, like the prototype's `setInterval`.
const EVERY: f32 = 1.8;
/// At most this many rows show, newest first.
const MAX_ROWS: usize = 8;
/// Rows on screen before any arrive: the capture shows six.
const FIRST_ROWS: usize = 6;
/// `tr.new` rises in over 0.4 s; a blocked row's red wash fades over 1.8 s.
const RISE: f32 = 0.4;

/// Frames while the newest row rises in or fades its red wash; otherwise
/// sleep until the next request is due.
pub fn frame_interval(st: &State, reduce_motion: bool) -> Option<std::time::Duration> {
    let fading = st.added > 0 && !reduce_motion && {
        let newest = &REQS[(FIRST_ROWS + st.added - 1) % REQS.len()];
        st.since
            < if newest.tone == Tone::Red {
                EVERY
            } else {
                RISE
            }
    };
    Some(if fading {
        super::FRAME
    } else {
        std::time::Duration::from_secs_f32((EVERY - st.since).max(0.01))
    })
}

pub fn tick(st: &mut State, dt: f32, _reduce_motion: bool) {
    st.since += dt;
    if st.since >= EVERY {
        st.since = 0.;
        st.added += 1;
    }
}

/// The rows on screen, newest first: (sequence number, request).
fn rows(st: &State) -> Vec<(usize, &'static Req)> {
    let total = FIRST_ROWS + st.added;
    (0..total.min(MAX_ROWS))
        .map(|k| {
            let seq = total - 1 - k;
            (seq, &REQS[seq % REQS.len()])
        })
        .collect()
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

/// The prototype's sample requests (`REQS`), in the order they arrive. The
/// table cycles through them; the capture shows the first six arrivals.
const REQS: [Req; 5] = [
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
        session: "checkout-perf",
        method: "GET",
        url: "registry.npmjs.org/decimal.js",
        secret: "none",
        result: "Allowed",
        tone: Tone::Mute,
        lines: &[3],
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
        method: "POST",
        url: "api.stripe.com/v1/prices",
        secret: "stripe-test",
        result: "Blocked: path not allowed",
        tone: Tone::Red,
        lines: &[9],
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

/// [`SANDBOX`] on a computer without one (`LOCAL_SANDBOX` is false): the
/// lead gets no commands; claude's workers and the proof command run with the
/// user's own access. On boxes workers are sandboxed as usual.
const NO_SANDBOX: [&str; 18] = [
    "# lead runs (on this computer)",
    "tools:   Read Glob Grep",
    "bash:    none",
    "writes:  none",
    "# claude workers on this computer",
    "access:  your own, no sandbox",
    "blocked: git push, gh, git",
    "         checkout/switch/worktree",
    "# worker runs on boxes",
    "writes:  its own worktree",
    "network: proxied, unknown",
    "         hosts denied",
    "bash:    sandboxed, no retry",
    "         outside the sandbox",
    "blocked: git push, gh, git",
    "         checkout/switch/worktree",
    "# proof command",
    "access:  your own, no sandbox",
];

#[derive(Debug, Clone, PartialEq)]
struct Denial {
    run_id: i64,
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
                        run_id: r.id,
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
        live_body(v, cx)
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
        .rounded(rd(12.))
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
                .line_height(ts(24.))
                .whitespace_nowrap(),
        )
}

fn para(t: &str) -> Div {
    text(t.to_string(), 14., INK2).line_height(ts(22.4))
}

fn head_row(cols: &[(&str, Option<f32>)]) -> Div {
    let last = cols.len() - 1;
    div()
        .flex()
        .children(cols.iter().enumerate().map(|(ix, (t, w))| {
            let d = text(t.to_string(), 13., MUTE)
                .font_weight(FontWeight::MEDIUM)
                .px(px(12.))
                .when(ix == 0, |d| d.pl_0())
                .when(ix == last, |d| d.pr_0())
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
    let st = &v.pages.access;
    let rm = v.pages.settings.reduce_motion();
    for (k, (seq, r)) in rows(st).into_iter().enumerate() {
        // The newest arrival rises in and, when blocked, flashes red.
        let fresh = k == 0 && st.added > 0 && !rm;
        let rise = if fresh {
            super::ease_out(st.since / RISE)
        } else {
            1.
        };
        let wash = if fresh && r.tone == Tone::Red {
            0.16 * (1. - super::ease_out(st.since / EVERY))
        } else {
            0.
        };
        table = table.child(
            div()
                .id(("acc-row", seq))
                .flex()
                .flex_none()
                .border_t_1()
                .border_color(c(LINE))
                .when(wash > 0., |d| d.bg(ca(RED, wash)))
                .when(rise < 1., |d| d.opacity(rise))
                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                    let st = &mut this.pages.access;
                    if *h {
                        st.hover = Some(seq);
                    } else if st.hover == Some(seq) {
                        st.hover = None;
                    }
                    cx.notify();
                }))
                .child(cell(r.session, Some(162.), INK2).pl_0())
                .child(cell(format!("{} {}", r.method, r.url), Some(364.), INK))
                .child(cell(r.secret, Some(113.), INK2))
                .child(
                    div()
                        .w(px(160.))
                        .flex_none()
                        .p(px(12.))
                        .pr_0()
                        .flex()
                        .child(pill_tone(r.result, r.tone)),
                ),
        );
    }
    let main = rank("acc-body").children(tiles).child(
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
    let lit: &[usize] = hover.map(|i| REQS[i % REQS.len()].lines).unwrap_or(&[]);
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

fn live_body(v: &MainView, cx: &mut Context<MainView>) -> (&'static str, AnyElement, AnyElement) {
    let live = v.model.live.as_deref();
    let today = start_of_today();
    let (runs_today, all_runs) = live.map(|s| run_counts(s, today)).unwrap_or((0, 0));
    let list = live.map(denials).unwrap_or_default();
    let needs = live.map(|s| s.needs_you).unwrap_or(0);
    let tiles = kpis(vec![
        kpi("Runs today", runs_today.to_string(), None),
        kpi("Permission denials", list.len().to_string(), None),
        kpi("Runs on recent goals", all_runs.to_string(), None),
        kpi("Waiting on you", needs.to_string(), None),
    ]);
    let block = if list.is_empty() {
        let (body, action) = if live.is_none() {
            (
                "Can't reach Mellifer's background service, so there are no runs to show.",
                super::retry_button(cx),
            )
        } else {
            (
                "When a run asks for a tool or command its sandbox doesn't allow, it shows up here.",
                button(BtnKind::Default)
                    .id("acc-goal")
                    .cursor_pointer()
                    .child("New goal")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        crate::forms::new_goal(this, window, cx)
                    })),
            )
        };
        div()
            .flex()
            .min_h(px(300.))
            .child(empty_with("No denials", body, action))
    } else {
        div()
            .flex()
            .flex_col()
            .child(text("Recent denials · click one to open its run", 14., MUTE).mb(px(10.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(head_row(&[
                        ("Run", Some(200.)),
                        ("Denied", None),
                        ("Crew", Some(140.)),
                    ]))
                    .children(list.iter().enumerate().map(|(ix, d)| {
                        let key = format!("run:{}", d.run_id);
                        div()
                            .id(("acc-denial", ix))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.go(Page::Session, cx);
                                this.select(key.clone(), cx);
                            }))
                            .relative()
                            .group("tr")
                            .flex()
                            .border_t_1()
                            .border_color(c(LINE))
                            .child(super::row_fill())
                            .child(cell(d.run.clone(), Some(200.), INK2).pl_0())
                            .child(cell(d.what.clone(), None, INK))
                            .child(cell(d.crew.clone(), Some(140.), MUTE).pr_0())
                    })),
            )
    };
    let main = rank("acc-body").children(tiles).child(block);
    let rules: &[&str] = if mellifer_sys::LOCAL_SANDBOX {
        &SANDBOX
    } else {
        &NO_SANDBOX
    };
    let aside = ctx("acc-pol", 340.)
        .child(lab("Sandbox, in this build"))
        .child(code_block(
            rules
                .iter()
                .map(|l| code_line(l, if l.starts_with('#') { DIM } else { INK2 }, false))
                .collect(),
        ))
        .child(para(
            "These rules are built into Mellifer's background service. Mellifer never holds your Claude or GitHub keys: runs use your own claude and gh sign-ins.",
        ));
    (
        if mellifer_sys::LOCAL_SANDBOX {
            "Agents never get your keys, and run no commands outside a sandbox."
        } else {
            "What each kind of run may do, and what it was denied."
        },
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
    fn requests_arrive_newest_first_and_cap_at_eight() {
        let mut st = State::default();
        // As the capture shows it: the first six arrivals, newest first.
        let first: Vec<&str> = rows(&st).iter().map(|(_, r)| r.url).collect();
        assert_eq!(first[0], "api.stripe.com/v1/checkout/sessions");
        assert_eq!(first[1], "github.com/acme/api-server.git");
        assert_eq!(first.len(), 6);
        tick(&mut st, 1.0, false);
        assert_eq!(st.added, 0);
        tick(&mut st, 0.9, false);
        assert_eq!(st.added, 1);
        assert_eq!(rows(&st)[0].1.url, "registry.npmjs.org/decimal.js");
        for _ in 0..10 {
            tick(&mut st, EVERY, false);
        }
        assert_eq!(rows(&st).len(), MAX_ROWS);
        // Sleeps between arrivals once the newest row has settled.
        st.since = 1.;
        assert!(frame_interval(&st, false).unwrap() > super::super::FRAME);
    }

    #[test]
    fn sandbox_lines_fit_the_aside() {
        // 296px aside minus 28px padding, at about 7.8px per mono char.
        for l in SANDBOX.iter().chain(&NO_SANDBOX) {
            assert!(l.chars().count() <= 34, "{l}");
        }
    }
}
