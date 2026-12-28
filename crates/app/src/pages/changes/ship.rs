//! From the changes of a chat to a merged pull request: the panel that shows
//! what would go out and sends it, and the line above the message box that
//! says how the pull request stands.
//!
//! What goes out is decided by the service (`daemon/src/ship.rs`): it sends
//! only what the user saw here, and says so when that is different by now.

use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, Entity, InteractiveElement, IntoElement,
    ParentElement, Stateful, StatefulInteractiveElement, Styled, Task, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::Sizable;
use gpui_component::input::{Escape, InputState, Textarea, TextareaState};
use mellifer_protocol::Id;
use mellifer_protocol::review::{ReviewOf, Since};
use mellifer_protocol::ship::{
    CheckState, CommitPart, FixParams, GoParams, LookParams, MergeParams, Merging, PlanParams,
    PrPart, PrState, PullRequest, RemarksParams, ShipLook, ShipPlan, Shipped, StopParams, Verdict,
    Warning, Way, method,
};
use mellifer_ui::{BtnKind, button_sm, c, color::*, dn, icon, mono_text, px, rd, text, ts};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::acts::{self, count};
use super::draw::quiet;
use super::{Look, Panel, call, chat, front, of_key};
use crate::box_files::shown;
use crate::context::{self, Item, RightClick, item};
use crate::pages::{self, Page};
use crate::toast;
use crate::view::{MainView, tip};

/// How long the service looks out for news of a pull request.
const WAIT: u32 = 25;
/// Commits that are named; the rest is counted.
const NAMED: usize = 6;

/// What is asked before something is sent.
pub struct Form {
    plan: Option<ShipPlan>,
    failed: Option<String>,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    branch: Entity<InputState>,
    /// What was put in there, so that the user's own words are never replaced.
    filled: [String; 3],
    remote: Option<String>,
    target: usize,
    draft: bool,
    only_push: bool,
    /// The user picked the branch everybody shares.
    stay: bool,
    hooks: Option<(Vec<String>, String)>,
    secrets: Option<(Vec<Warning>, String)>,
    /// Why GitHub didn't answer, once that was asked.
    unsure: Option<(String, String)>,
    /// What came of the last try.
    note: Option<String>,
    going: bool,
}

impl Form {
    fn new_branch(&self) -> Option<&String> {
        self.plan
            .as_ref()?
            .new_branch
            .as_ref()
            .filter(|_| !self.stay)
    }

    /// A pull request is to be opened, not only pushed.
    fn opens(&self) -> bool {
        let Some(p) = &self.plan else { return false };
        // From the shared branch into itself there is none.
        p.pr.is_none() && !p.targets.is_empty() && !self.only_push && !self.stay
    }
}

/// The pull request of a chat, as far as this window knows.
#[derive(Default)]
pub struct Ship {
    look: ShipLook,
    /// Its checks and comments are listed.
    open: bool,
    /// "Merge anyway?"
    ask: Option<(String, Way)>,
    going: bool,
    follow: Option<Task<()>>,
}

impl Ship {
    pub(super) fn shown(&self) -> Option<&PullRequest> {
        self.look.pr.as_ref()
    }

    /// For the demo.
    pub(super) fn show(&mut self, pr: Option<PullRequest>) {
        self.look.pr = pr;
    }
}

// ---------------------------------------------------------------- asking

fn form(v: &mut MainView, of: ReviewOf) -> Option<&mut Form> {
    match &mut v.pages.changes.looks.get_mut(&of)?.panel {
        Panel::Ship(f) => Some(f),
        _ => None,
    }
}

/// Call the service, then go on with its answer and the window.
fn ask<T: DeserializeOwned + Send + 'static>(
    v: &mut MainView,
    method: &'static str,
    params: impl Serialize + Send + 'static,
    then: impl FnOnce(&mut MainView, Result<T, String>, &mut Window, &mut Context<MainView>) + 'static,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    if v.model.demo {
        let r = super::wire(&params).and_then(|p| super::demo::ship(v, method, p));
        let r = r.and_then(|a| serde_json::from_value(a).map_err(|e| e.to_string()));
        then(v, r, window, cx);
        return cx.notify();
    }
    let (tx, rx) = async_channel::bounded(1);
    let started = std::thread::Builder::new()
        .name("mellifer-ship".into())
        .spawn(move || {
            let _ = tx.send_blocking(call::<T>(method, &params));
        });
    if let Err(e) = started {
        return then(v, Err(e.to_string()), window, cx);
    }
    cx.spawn_in(window, async move |this, cx| {
        let r = rx.recv().await;
        let r = r.unwrap_or_else(|_| Err("The background service didn’t answer.".into()));
        let _ = this.update_in(cx, |v, window, cx| {
            then(v, r, window, cx);
            cx.notify();
        });
    })
    .detach();
}

/// From anywhere in a chat: its changes, with the panel open.
pub fn open_ship(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    acts::open(v, cx);
    let Some(of) = front(v).filter(|of| matches!(of, ReviewOf::Session(_))) else {
        return;
    };
    let looks = &mut v.pages.changes.looks;
    looks.entry(of).or_insert_with(|| Look::new(of));
    panel_open(v, of, window, cx);
}

pub(super) fn panel_open(
    v: &mut MainView,
    of: ReviewOf,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    if chat(v, of).is_none() {
        return;
    }
    acts::shut_panel(v, of, cx);
    let title = super::text_input("What this change does", String::new(), window, cx);
    let branch = cx.new(|cx| InputState::new(window, cx).placeholder("Name of the branch"));
    let body = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(3, 9)
            .placeholder("What others should know about it")
    });
    let f = Form {
        plan: None,
        failed: None,
        title,
        body,
        branch,
        filled: Default::default(),
        remote: None,
        target: 0,
        draft: false,
        only_push: false,
        stay: false,
        hooks: None,
        secrets: None,
        unsure: None,
        note: None,
        going: false,
    };
    let Some(l) = v.pages.changes.looks.get_mut(&of) else {
        return;
    };
    // What isn't committed goes into a commit, as git sees it.
    if l.since != Since::Base || l.ignores_space() {
        l.since = Since::Base;
        l.sent = 0;
        acts::again(l);
    }
    l.panel = Panel::Ship(Box::new(f));
    plan(v, of, window, cx);
    cx.notify();
}

fn id_of(of: ReviewOf) -> Id {
    match of {
        ReviewOf::Session(id) | ReviewOf::Goal(id) => id,
    }
}

/// Find out what would go out.
fn plan(v: &mut MainView, of: ReviewOf, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(f) = form(v, of) else { return };
    (f.plan, f.failed) = (None, None);
    (f.hooks, f.secrets, f.unsure) = (None, None, None);
    let p = PlanParams {
        session: id_of(of),
        remote: f.remote.clone(),
    };
    let then = move |v: &mut MainView,
                     r: Result<ShipPlan, String>,
                     window: &mut Window,
                     cx: &mut Context<MainView>| {
        let Some(f) = form(v, of) else { return };
        let p = match r {
            Ok(p) => p,
            Err(e) => {
                f.failed = Some(e);
                return;
            }
        };
        let now = [
            p.title.clone(),
            p.body.clone(),
            p.new_branch.clone().unwrap_or_default(),
        ];
        let had = std::mem::replace(&mut f.filled, now.clone());
        let (title, body, branch) = (f.title.clone(), f.body.clone(), f.branch.clone());
        let mine = |t: &str, had: &str| t.trim().is_empty() || t == had;
        let [a, b, c] = now;
        title.update(cx, |i, cx| {
            if mine(&i.value(), &had[0]) {
                i.set_value(a, window, cx);
            }
        });
        body.update(cx, |i, cx| {
            if mine(&i.value(), &had[1]) {
                i.set_value(b, window, cx);
            }
        });
        branch.update(cx, |i, cx| {
            if mine(&i.value(), &had[2]) {
                i.set_value(c, window, cx);
            }
        });
        f.target = f.target.min(p.targets.len().saturating_sub(1));
        f.plan = Some(p);
    };
    ask(v, method::PLAN, p, then, window, cx);
}

/// Does something that isn't committed go in?
fn commits(l: &Look) -> bool {
    let files = l.all_files().iter();
    files
        .filter(|f| acts::file_picked(f, &l.skip) != Some(false))
        .count()
        > 0
}

/// The one button. Only ever a click: Enter sends nothing.
fn go(v: &mut MainView, of: ReviewOf, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(l) = v.pages.changes.looks.get(&of) else {
        return;
    };
    let commits = commits(l);
    let (review, skip) = (l.review.clone().filter(|_| !l.stale), l.skip.clone());
    let Some(f) = form(v, of).filter(|f| !f.going) else {
        return;
    };
    let Some(plan) = f.plan.clone() else { return };
    let title = f.title.read(cx).value().trim().to_string();
    let branch = f.branch.read(cx).value().trim().to_string();
    let new = f.new_branch().is_some();
    if title.is_empty() && (commits || f.opens()) {
        return toast::push(v, "Say what this change does first");
    }
    if new && branch.is_empty() {
        return toast::push(v, "Give the new branch a name first");
    }
    let commit = match (commits, review) {
        (false, Some(_)) => None,
        (true, Some(r)) => {
            let (hunks, files) = acts::picked(&r, &skip);
            Some(CommitPart {
                version: r.version.clone(),
                message: title.clone(),
                hunks,
                files,
            })
        }
        (_, None) => return toast::push(v, "The changes are still being read"),
    };
    let pr = plan.targets.get(f.target).filter(|_| f.opens());
    let pr = pr.map(|t| PrPart {
        title,
        body: f.body.read(cx).value().to_string(),
        repo: t.repo.clone(),
        base: t.base.clone(),
        draft: f.draft,
    });
    let p = GoParams {
        session: id_of(of),
        print: plan.print.clone(),
        remote: Some(plan.remote.clone()),
        branch: new.then_some(branch),
        commit,
        pr,
        onto_default: f.stay,
        hooks: f.hooks.clone().map(|h| h.1).unwrap_or_default(),
        secrets: f.secrets.clone().map(|h| h.1).unwrap_or_default(),
        unsure: f.unsure.clone().map(|h| h.1).unwrap_or_default(),
    };
    f.going = true;
    f.note = None;
    let then = move |v: &mut MainView,
                     r: Result<Shipped, String>,
                     window: &mut Window,
                     cx: &mut Context<MainView>| {
        if let Some(l) = v.pages.changes.looks.get_mut(&of) {
            // Whatever happened, the folder is looked at again.
            l.follow = None;
        }
        if let Some(s) = v.pages.changes.ships.get_mut(&id_of(of)) {
            s.follow = None;
        }
        // The panel was shut meanwhile: say it all the same.
        if form(v, of).is_none() {
            return said_late(v, r);
        }
        let Some(f) = form(v, of) else { return };
        f.going = false;
        let again = match r {
            Ok(Shipped::Done {
                branch,
                pr,
                page,
                auto_off,
                ..
            }) => {
                acts::shut_panel(v, of, cx);
                v.focus_page(window, cx);
                return done(v, &branch, pr.as_deref(), page, auto_off);
            }
            Ok(Shipped::Part { done, why }) => {
                f.note = Some(format!("{done} The rest didn’t work: {why}"));
                true
            }
            Ok(Shipped::Changed { why }) => {
                f.note = Some(format!("{why} Nothing was sent. This is how it is now."));
                true
            }
            Ok(Shipped::Busy) => {
                f.note = Some(
                    "An agent works in this folder. Nothing was sent. Try again when it is done."
                        .into(),
                );
                false
            }
            Ok(Shipped::Hooks { names, print }) => {
                f.hooks = Some((names, print));
                false
            }
            Ok(Shipped::Secrets { warnings, print }) => {
                f.secrets = Some((warnings, print));
                false
            }
            Ok(Shipped::Unsure { why, print }) => {
                f.unsure = Some((why, print));
                false
            }
            Ok(Shipped::Default { branch }) => {
                f.note = Some(format!(
                    "{branch} is the branch everybody shares. Nothing was pushed. Make a new \
                     branch, or pick “Push to {branch} itself” under Options."
                ));
                true
            }
            Err(e) => {
                f.note = Some(e);
                true
            }
        };
        if again {
            plan_again(v, of, window, cx);
        }
    };
    ask(v, method::GO, p, then, window, cx);
    cx.notify();
}

fn plan_again(v: &mut MainView, of: ReviewOf, window: &mut Window, cx: &mut Context<MainView>) {
    if let Some(l) = v.pages.changes.looks.get_mut(&of) {
        acts::again(l);
    }
    plan(v, of, window, cx);
}

fn done(
    v: &mut MainView,
    branch: &str,
    pr: Option<&PullRequest>,
    page: Option<String>,
    auto_off: bool,
) {
    match (pr, page) {
        (Some(p), _) => {
            let mut say = format!("Pull request #{} has it now", p.number);
            if auto_off {
                say += ". It isn’t merged by itself any more";
            }
            open_from(v, say, &p.url);
        }
        (None, Some(url)) => open_from(v, "Pushed. Its page opens a request".into(), &url),
        (None, None) => toast::push(v, format!("Pushed {}", shown(branch))),
    }
}

fn open_from(v: &mut MainView, say: String, url: &str) {
    match pages::is_web_url(url) {
        true => toast::push_open(v, say, url.to_string()),
        false => toast::push(v, say),
    }
}

fn said_late(v: &mut MainView, r: Result<Shipped, String>) {
    match r {
        Ok(Shipped::Done {
            branch,
            pr,
            page,
            auto_off,
            ..
        }) => done(v, &branch, pr.as_deref(), page, auto_off),
        Ok(Shipped::Part { done, why }) => toast::error(v, format!("{done} {why}")),
        Ok(Shipped::Changed { why }) => toast::error(v, format!("{why} Nothing was sent.")),
        Ok(_) => toast::error(v, "Nothing was sent. Open the panel again to see why."),
        Err(e) => toast::error(v, e),
    }
}

// ------------------------------------------------------------- the panel

fn label(t: &'static str) -> Div {
    text(t, 13., DIM).w(px(64.)).flex_none()
}

fn line(name: &'static str, what: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .min_h(px(26.))
        .gap(px(10.))
        .child(label(name))
        .child(what)
}

/// What the button says, or `None` if there is nothing to send.
fn verb(l: &Look, f: &Form) -> Option<String> {
    let p = f.plan.as_ref()?;
    let (commit, push) = (commits(l), p.count > 0);
    let what = match (commit, push) {
        (true, _) => "Commit and push",
        (false, true) => "Push",
        (false, false) if f.opens() && f.new_branch().is_none() => {
            return Some("Open pull request".into());
        }
        (false, false) => return None,
    };
    Some(match &p.pr {
        _ if f.opens() && commit => "Commit, push and open pull request".into(),
        _ if f.opens() => "Push and open pull request".into(),
        Some(pr) if f.new_branch().is_none() => format!("{what} to #{}", pr.number),
        _ => what.into(),
    })
}

fn options(v: &MainView, of: ReviewOf) -> Vec<Item> {
    let mut out = Vec::new();
    let Some(Panel::Ship(f)) = v.pages.changes.looks.get(&of).map(|l| &l.panel) else {
        return out;
    };
    let Some(p) = &f.plan else { return out };
    let set = move |label: String, on: bool, f: fn(&mut Form)| {
        item(label, move |v, _, cx| {
            if let Some(form) = form(v, of) {
                f(form);
                (form.hooks, form.secrets, form.unsure) = (None, None, None);
            }
            cx.notify();
        })
        .picked(on)
    };
    if p.pr.is_none() && !p.targets.is_empty() {
        out.push(set("Open it as a draft".into(), f.draft, |f| {
            f.draft = !f.draft
        }));
        out.push(set("Only push the branch".into(), f.only_push, |f| {
            f.only_push = !f.only_push
        }));
    }
    if let (Some(b), Some(_)) = (&p.branch, &p.new_branch) {
        out.push(
            set(format!("Push to {} itself", shown(b)), f.stay, |f| {
                f.stay = !f.stay
            })
            .sep(),
        );
    }
    let many = p.targets.len() > 1;
    for (ix, t) in p.targets.iter().enumerate().filter(|_| many) {
        let to = item(format!("Into {}", shown(&t.repo)), move |v, _, cx| {
            if let Some(f) = form(v, of) {
                f.target = ix;
            }
            cx.notify();
        });
        let to = to.picked(f.target == ix);
        out.push(if ix == 0 { to.sep() } else { to });
    }
    out
}

fn remotes(v: &MainView, of: ReviewOf) -> Vec<Item> {
    let Some(Panel::Ship(f)) = v.pages.changes.looks.get(&of).map(|l| &l.panel) else {
        return Vec::new();
    };
    let all = f
        .plan
        .iter()
        .flat_map(|p| p.remotes.iter().map(move |r| (r, &p.remote)));
    all.map(|(r, now)| {
        let name = r.clone();
        item(shown(r), move |v, window, cx| {
            if let Some(f) = form(v, of) {
                f.remote = Some(name.clone());
                f.stay = false;
            }
            plan(v, of, window, cx);
            cx.notify();
        })
        .picked(r == now)
    })
    .collect()
}

pub(super) fn panel(
    v: &MainView,
    l: &Look,
    f: &Form,
    close: Stateful<Div>,
    cx: &mut Context<MainView>,
) -> Div {
    let of = l.of;
    let mut body = div().flex_1().min_w_0().flex().flex_col().gap(px(6.));
    let note = |t: &str, ink: u32| text(shown_lines(t), 13., ink).whitespace_normal();
    body = body.children(f.note.as_deref().map(|n| note(n, RED)));
    let frame = |body: Div| {
        super::frame::strip()
            .items_start()
            .own_menu()
            .capture_action(cx.listener(move |v, _: &Escape, window, cx| {
                cx.stop_propagation();
                acts::shut_panel(v, of, cx);
                v.focus_page(window, cx);
            }))
            .child(body.id("ship-body").max_h(px(560.)).overflow_y_scroll())
    };
    let Some(p) = &f.plan else {
        let say = match &f.failed {
            Some(e) => note(e, RED),
            None => note("Looking what would go out…", MUTE),
        };
        return frame(body.child(say)).child(close);
    };
    let pick = |id: &'static str, t: String| quiet(id, t).child(icon("chevron-down", 11., MUTE));
    if p.remotes.len() > 1 || p.stuck.is_none() {
        let place = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .child(text(shown(&p.place), 13., INK).min_w_0())
            .when(p.remotes.len() > 1, |d| {
                let name = match p.remote.is_empty() {
                    true => "Pick a server".into(),
                    false => shown(&p.remote),
                };
                d.child(pick("ship-remote", name).on_click(cx.listener(
                    move |v, e: &ClickEvent, _, cx| {
                        let items = remotes(v, of);
                        context::open_left_of(v, e.position(), items, cx);
                    },
                )))
            });
        body = body.child(line("Goes to", place));
    }
    if p.elsewhere {
        let say = format!(
            "The project gets its work from another place. What you send goes to {}.",
            p.url
        );
        body = body.child(note(&say, RED));
    }
    if let Some(why) = &p.stuck {
        return frame(body.child(note(why, INK2))).child(close);
    }
    body = body.children(p.unasked.as_deref().map(|m| note(m, INK2)));
    let into = p.targets.get(f.target).filter(|_| f.opens());
    let into = into.map(|t| match p.targets.len() {
        1 => format!("into {}", shown(&t.base)),
        _ => format!("into {} of {}", shown(&t.base), shown(&t.repo)),
    });
    let now = p.branch.as_deref().map(shown).unwrap_or_default();
    let branch = match f.new_branch() {
        Some(_) => div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                pages::text_box(v, &f.branch)
                    .h(px(28.))
                    .w(px(280.))
                    .max_w_full(),
            )
            .child(
                text(
                    format!(
                        "new{}. {}",
                        into.map(|t| format!(", {t}")).unwrap_or_default(),
                        shown(&p.why_new)
                    ),
                    13.,
                    MUTE,
                )
                .min_w_0(),
            ),
        None => div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .child(text(now.clone(), 13., INK))
            .children(into.map(|t| text(t, 13., MUTE)))
            .when(f.stay, |d| {
                d.child(text("the branch everybody shares", 13., RED))
            })
            .children(p.pr.as_ref().map(|pr| {
                text(
                    format!("part of #{} {}", pr.number, shown(&pr.title)),
                    13.,
                    MUTE,
                )
                .min_w_0()
            })),
    };
    body = body.child(line("Branch", branch));

    // The commits, by name.
    let files = l.all_files().iter();
    let files = files.filter(|f| acts::file_picked(f, &l.skip) != Some(false));
    let files = files.count();
    let mut list = div().flex_1().min_w_0().flex().flex_col();
    if files > 0 {
        list = list.child(
            text(
                format!(
                    "A new commit with {}. Untick below what stays out.",
                    count(files, "changed file")
                ),
                13.,
                INK2,
            )
            .whitespace_normal(),
        );
    }
    for x in p.commits.iter().take(NAMED) {
        let id: String = x.id.chars().take(7).collect();
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(mono_text(id, 12., DIM).flex_none())
                .child(text(shown(&x.title), 13., INK2).min_w_0().truncate()),
        );
    }
    if p.count > NAMED {
        list = list.child(text(format!("and {} more", p.count - NAMED), 13., DIM));
    }
    if files == 0 && p.count == 0 {
        list = list.child(text("Nothing that isn’t there already", 13., MUTE));
    }
    body = body.child(line("Commits", list).items_start().pt(px(3.)));
    if files > 0 || f.opens() {
        let name = if f.opens() { "Title" } else { "Message" };
        body = body.child(line(
            name,
            div().flex_1().min_w_0().child(pages::text_box(v, &f.title)),
        ));
    }
    if f.opens() {
        let area = div()
            .flex_1()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .rounded(rd(9.))
            .border_1()
            .border_color(c(LINE2))
            .child(
                Textarea::new(&f.body)
                    .appearance(false)
                    .xsmall()
                    .p_0()
                    .text_size(ts(13.5))
                    .line_height(ts(20.))
                    .font_family(mellifer_ui::sans()),
            );
        body = body.child(line("Text", area).items_start());
    }
    // The question below says it too.
    let missing = p.missing.as_deref().filter(|_| f.unsure.is_none());
    body = body.children(missing.map(|m| note(m, INK2)));
    let on = p.pr.as_ref().filter(|pr| pr.auto.is_some());
    if let Some(pr) = on.filter(|_| f.new_branch().is_none()) {
        let say = format!(
            "“Merge when checks pass” is on for #{}. It is switched off before this goes there. \
             You can switch it on again afterwards.",
            pr.number
        );
        body = body.child(note(&say, INK));
    }

    // What should make the user stop.
    let warned = f.secrets.as_ref().map_or(&p.warnings, |s| &s.0);
    if !warned.is_empty() {
        let sure = f.secrets.is_some();
        let title = match sure {
            true => "Nothing was sent yet. Should this really go out?",
            false => "Look at this before it goes out:",
        };
        // A file is named once, with the first of its reasons.
        let first = |(i, w): &(usize, &Warning)| {
            w.path.is_empty() || !warned[..*i].iter().any(|x| x.path == w.path)
        };
        body = body.child(warning(
            title,
            warned
                .iter()
                .enumerate()
                .filter(first)
                .map(|(_, w)| match w.path.is_empty() {
                    true => shown(&w.text),
                    false => format!("{}: {}", shown(&w.path), shown(&w.text)),
                }),
        ));
    }
    // This one comes first: with the other question there, it is answered.
    if let Some((names, _)) = f.hooks.as_ref().filter(|_| f.secrets.is_none()) {
        body = body.child(warning(
            "Nothing was sent yet. Git would run or use these, which are new since this chat \
             began. Look at them first:",
            names.iter().map(|n| shown(n)),
        ));
    }

    let ship = v.pages.changes.ships.get(&id_of(of));
    let doing = ship.and_then(|s| s.look.doing.clone());
    // The last question of all: the others are answered.
    if let Some((why, _)) = &f.unsure {
        body = body.child(warning(
            "Nothing was sent yet. GitHub couldn’t be asked about this branch:",
            [shown(why)].into_iter(),
        ));
    }
    let sure = f.hooks.is_some() || f.secrets.is_some();
    let verb = verb(l, f);
    let can = verb.is_some() && !f.going && !l.stale && l.review.is_some();
    let say = match verb {
        _ if f.going => format!("{}…", shown(&doing.unwrap_or("Sending".into()))),
        _ if f.unsure.is_some() => "Push anyway".into(),
        _ if sure => "Send it anyway".into(),
        Some(v) => v,
        None => "Nothing to send".into(),
    };
    let yes = button_sm(BtnKind::Primary)
        .id("ship-yes")
        .flex_none()
        .child(say)
        .when(!can, |d| d.opacity(0.5))
        .when(can, |d| {
            d.cursor_pointer()
                .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| go(v, of, window, cx)))
        });
    let has = !options(v, of).is_empty();
    let buttons = div()
        .pt(px(6.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .child(yes)
        .child(close)
        .when(has && !f.going, |d| {
            d.child(pick("ship-options", "Options".into()).on_click(cx.listener(
                move |v, e: &ClickEvent, _, cx| {
                    let items = options(v, of);
                    context::open_left_of(v, e.position(), items, cx);
                },
            )))
        });
    frame(body.child(buttons))
}

fn warning(title: &'static str, all: impl Iterator<Item = String>) -> Div {
    let all: Vec<String> = all.collect();
    let more = all.len().saturating_sub(8);
    div()
        .my(px(2.))
        .px(px(12.))
        .py(px(8.))
        .rounded(rd(9.))
        .border_1()
        .border_color(c(RED))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(text(title, 13., RED).whitespace_normal())
        .children(
            all.into_iter()
                .take(8)
                .map(|t| text(t, 13., INK2).whitespace_normal()),
        )
        .when(more > 0, |d| {
            d.child(text(format!("and {more} more"), 13., DIM))
        })
}

fn shown_lines(t: &str) -> String {
    t.lines().map(shown).collect::<Vec<_>>().join("\n")
}

// ----------------------------------------------------------- following it

/// Before a frame: the pull request of the chat on screen is kept up to date.
pub(super) fn settle(v: &mut MainView, cx: &mut Context<MainView>) {
    let mut on: Vec<Id> = Vec::new();
    if v.page == Page::Session {
        let key = v.model.selected.as_deref();
        if let Some(ReviewOf::Session(id)) = key.and_then(|k| of_key(v, k)) {
            on.push(id);
        }
    }
    // A panel shows the step it is at.
    let looks = v.pages.changes.looks.iter();
    for (of, _) in looks.filter(|(_, l)| matches!(l.panel, Panel::Ship(_))) {
        on.push(id_of(*of));
    }
    if v.model.demo {
        return;
    }
    let ships = &mut v.pages.changes.ships;
    for (id, s) in ships.iter_mut() {
        if !on.contains(id) {
            s.follow = None;
        }
    }
    for id in on {
        let s = v.pages.changes.ships.entry(id).or_default();
        if s.follow.is_none() {
            s.follow = Some(follow(id, s.look.version, cx));
        }
    }
}

fn follow(id: Id, version: u64, cx: &mut Context<MainView>) -> Task<()> {
    let mut p = LookParams {
        session: id,
        // Something is known here already.
        seen: (version > 0).then_some(version),
        ..LookParams::default()
    };
    let (tx, rx) = async_channel::bounded(1);
    let _ = std::thread::Builder::new()
        .name("mellifer-ship-look".into())
        .spawn(move || {
            let mut failed = 0u32;
            loop {
                let r: Result<ShipLook, String> = call(method::LOOK, &p);
                match &r {
                    Ok(r) => {
                        failed = 0;
                        p.seen = Some(r.version);
                        p.wait = WAIT;
                    }
                    Err(_) => failed += 1,
                }
                // Nobody wants to know any more.
                if tx.is_closed() || r.is_ok_and(|r| !r.same && tx.send_blocking(r).is_err()) {
                    return;
                }
                let rest = 150u64 << (failed.min(8));
                std::thread::sleep(std::time::Duration::from_millis(rest));
                if tx.is_closed() {
                    return;
                }
            }
        });
    cx.spawn(async move |this, cx| {
        while let Ok(now) = rx.recv().await {
            let go = this.update(cx, |v, cx| {
                have(v, id, now);
                cx.notify();
            });
            if go.is_err() {
                break;
            }
        }
    })
}

fn have(v: &mut MainView, id: Id, now: ShipLook) {
    let s = v.pages.changes.ships.entry(id).or_default();
    let head = |l: &ShipLook| l.pr.as_ref().map(|p| (p.head.clone(), p.state));
    if head(&now) != head(&s.look) {
        // The question was about something else.
        s.ask = None;
    }
    s.look = now;
}

/// A button of the line was pressed.
fn act<T: DeserializeOwned + Send + 'static>(
    v: &mut MainView,
    id: Id,
    method: &'static str,
    p: impl Serialize + Send + 'static,
    then: impl FnOnce(&mut MainView, T) + 'static,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let s = v.pages.changes.ships.entry(id).or_default();
    if std::mem::replace(&mut s.going, true) {
        return;
    }
    s.ask = None;
    let then =
        move |v: &mut MainView, r: Result<T, String>, _: &mut Window, _: &mut Context<MainView>| {
            if let Some(s) = v.pages.changes.ships.get_mut(&id) {
                s.going = false;
                // The news is there already.
                s.follow = None;
            }
            match r {
                Ok(r) => then(v, r),
                Err(e) => toast::error(v, e),
            }
        };
    ask(v, method, p, then, window, cx);
    cx.notify();
}

fn merge(
    v: &mut MainView,
    id: Id,
    way: Way,
    (later, anyway): (bool, bool),
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let pr = v.pages.changes.ships.get(&id);
    let Some(pr) = pr.and_then(|s| s.look.pr.as_ref()) else {
        return;
    };
    let p = MergeParams {
        session: id,
        way,
        head: pr.head.clone(),
        later,
        anyway,
    };
    let n = pr.number;
    let then = move |v: &mut MainView, r: Merging| match r {
        Merging::Done if later => toast::push(v, "GitHub merges it when the checks pass"),
        Merging::Done => toast::push(v, format!("Merged #{n}")),
        Merging::Ask { text } => {
            if let Some(s) = v.pages.changes.ships.get_mut(&id) {
                s.ask = Some((text, way));
            }
        }
    };
    act(v, id, method::MERGE, p, then, window, cx);
}

/// The ways to merge: picking one is the click that does it.
fn ways(pr: &PullRequest, id: Id, later: bool) -> Vec<Item> {
    let all = pr.ways.iter().copied();
    all.map(|w| {
        item(w.label(), move |v, window, cx| {
            merge(v, id, w, (later, false), window, cx)
        })
        .icon("branch")
    })
    .collect()
}

/// How it stands, in a few words.
fn standing(pr: &PullRequest) -> (String, &'static str, u32) {
    let checks = |n: usize| count(n, "check");
    if pr.state == PrState::Merged {
        return (format!("Merged into {}", shown(&pr.base)), "check", GOOD);
    }
    if pr.state == PrState::Closed {
        return ("Closed without a merge".into(), "close", MUTE);
    }
    let more = match pr.verdict {
        Verdict::Changes => ", a reviewer wants changes",
        Verdict::Approved => ", approved",
        _ => "",
    };
    let (failed, pending) = (pr.failed(), pr.pending());
    let (t, i, ink) = match (failed, pending) {
        (0, 0) if pr.checks.is_empty() => ("No checks".to_string(), "clock", MUTE),
        (0, 0) => (
            format!("{} passed", checks(pr.count(CheckState::Passed))),
            "check",
            GOOD,
        ),
        (0, n) => (format!("{} running", checks(n)), "clock", INK2),
        (n, 0) => (format!("{} failed", checks(n)), "close", RED),
        (n, m) => (format!("{} failed, {m} running", checks(n)), "close", RED),
    };
    let t = if pr.draft { format!("Draft. {t}") } else { t };
    (format!("{t}{more}"), i, ink)
}

/// Above the message box: the chat's pull request.
pub fn strip(v: &MainView, cx: &mut Context<MainView>) -> Option<Div> {
    let of = of_key(v, v.model.selected.as_deref()?)?;
    let ReviewOf::Session(id) = of else {
        return None;
    };
    let s = v.pages.changes.ships.get(&id)?;
    let frame = || {
        div()
            .w_full()
            .max_w(crate::looks::chat_width())
            .mx_auto()
            .mb(px(8.))
            .pl(px(14.))
            .pr(px(8.))
            .py(px(5.))
            .rounded(rd(10.))
            .border_1()
            .border_color(c(LINE))
            .flex()
            .flex_col()
    };
    let doing = s.look.doing.as_deref().map(|t| {
        text(format!("{}…", shown(t)), 13., INK2)
            .min_h(dn(24.))
            .flex()
            .items_center()
    });
    let Some(pr) = &s.look.pr else {
        return doing.map(|t| frame().child(t));
    };
    let act_btn = |id: &'static str, label: String, ink: u32| {
        text(label, 12.5, ink)
            .id(id)
            .flex_none()
            .px(px(7.))
            .py(px(2.))
            .rounded(rd(6.))
            .cursor_pointer()
            .whitespace_nowrap()
            .hover(|s| s.bg(mellifer_ui::hover()))
    };
    let mut row = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .min_h(dn(24.))
        .gap(px(4.));
    if let Some((say, way)) = &s.ask {
        let way = *way;
        return Some(
            frame().child(
                row.child(text(shown(say), 13., INK).flex_1().min_w_0())
                    .child(
                        act_btn("pr-anyway", "Merge anyway".into(), RED).on_click(cx.listener(
                            move |v, _: &ClickEvent, window, cx| {
                                merge(v, id, way, (false, true), window, cx)
                            },
                        )),
                    )
                    .child(
                        act_btn("pr-wait", "Cancel".into(), MUTE).on_click(cx.listener(
                            move |v, _: &ClickEvent, _, cx| {
                                if let Some(s) = v.pages.changes.ships.get_mut(&id) {
                                    s.ask = None;
                                }
                                cx.notify();
                            },
                        )),
                    ),
            ),
        );
    }
    let (say, mark, ink) = standing(pr);
    let open = pr.state == PrState::Open;
    let url = pr.url.clone();
    let details = !pr.checks.is_empty() || !pr.remarks.is_empty();
    row = row.child(icon(mark, 13., ink)).child(
        div()
            .id("pr-open")
            .flex_1()
            .min_w(px(140.))
            .flex()
            .gap(px(8.))
            .cursor_pointer()
            .child(text(format!("#{}", pr.number), 13., INK).flex_none())
            .child(text(shown(&say), 13., INK2).flex_none())
            .child(text(shown(&pr.title), 13., DIM).min_w_0().truncate())
            .tooltip(tip(format!("Open {}", shown(&pr.url))))
            .on_click(move |_, _, cx| pages::open_web_url(&url, cx)),
    );
    let (failed, unsent) = (pr.failed(), pr.unsent());
    if s.going {
        row = row.child(text("One moment…", 12.5, MUTE).px(px(7.)));
    } else if open {
        if failed > 0 && !s.look.fix_sent {
            row = row.child(
                act_btn("pr-fix", "Fix what failed".into(), INK)
                    .tooltip(tip("The agent gets the part of the log that failed"))
                    .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                        let p = FixParams { session: id };
                        let then = |v: &mut MainView, _: ShipLook| {
                            toast::push(v, "The agent looks at what failed")
                        };
                        act(v, id, method::FIX, p, then, window, cx);
                    })),
            );
        }
        if unsent > 0 && !s.open {
            // Pages can hide text that an agent reads, so the user sees it here.
            row = row.child(
                act_btn("pr-read", format!("Read {}", count(unsent, "comment")), INK)
                    .tooltip(tip("Then you can send them to the agent"))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        if let Some(s) = v.pages.changes.ships.get_mut(&id) {
                            s.open = true;
                        }
                        cx.notify();
                    })),
            );
        } else if unsent > 0 {
            // Those that are listed, not one that came a moment ago.
            let mine = pr.remarks.iter().filter(|r| !r.sent && !r.settled);
            let ids: Vec<String> = mine.map(|r| r.id.clone()).collect();
            row = row.child(
                act_btn("pr-said", format!("Send {}", count(unsent, "comment")), INK)
                    .tooltip(tip("To the agent, marked as words of others"))
                    .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                        let p = RemarksParams {
                            session: id,
                            ids: ids.clone(),
                        };
                        let then = move |v: &mut MainView, _: ShipLook| {
                            toast::push(v, format!("Sent {}", count(unsent, "comment")))
                        };
                        act(v, id, method::REMARKS, p, then, window, cx);
                    })),
            );
        }
        let menu = |later: bool| {
            move |v: &mut MainView, e: &ClickEvent, _: &mut Window, cx: &mut Context<MainView>| {
                let s = v.pages.changes.ships.get(&id);
                let items = s.and_then(|s| Some(ways(s.look.pr.as_ref()?, id, later)));
                context::open_left_of(v, e.position(), items.unwrap_or_default(), cx);
            }
        };
        if pr.auto.is_some() {
            row = row
                .child(text("Merges when the checks pass", 12.5, MUTE).px(px(4.)))
                .child(act_btn("pr-not", "Don’t".into(), INK).on_click(cx.listener(
                    move |v, _: &ClickEvent, window, cx| {
                        let p = StopParams { session: id };
                        let then = |v: &mut MainView, _: ShipLook| {
                            toast::push(v, "It isn’t merged by itself any more")
                        };
                        act(v, id, method::DONT_MERGE, p, then, window, cx);
                    },
                )));
        } else if pr.can_merge {
            let merge = act_btn("pr-merge", "Merge…".into(), INK);
            row = row.child(merge.on_click(cx.listener(menu(false))));
        } else if pr.can_auto && (failed == 0 || pr.pending() > 0) {
            // With all of them done and one failed there is nothing to wait for.
            let later = act_btn("pr-later", "Merge when checks pass…".into(), INK)
                .tooltip(tip("GitHub does it, also when this computer is off"));
            row = row.child(later.on_click(cx.listener(menu(true))));
        }
    }
    let small = |id: &'static str, name: &'static str, t: &'static str| {
        div()
            .id(id)
            .p(px(5.))
            .rounded(rd(6.))
            .cursor_pointer()
            .hover(|s| s.bg(mellifer_ui::hover()))
            .child(icon(name, 12., MUTE))
            .tooltip(tip(t))
    };
    // Stays in the corner when the rest needs a second line.
    let mut corner = div().flex_none().flex();
    if details {
        let name = if s.open { "chevron-down" } else { "chevron-up" };
        let t = "Checks and comments";
        corner = corner.child(small("pr-more", name, t).on_click(cx.listener(
            move |v, _: &ClickEvent, _, cx| {
                if let Some(s) = v.pages.changes.ships.get_mut(&id) {
                    s.open = !s.open;
                }
                cx.notify();
            },
        )));
    }
    let t = "Hide it here. It stays as it is on GitHub";
    corner = corner.child(small("pr-off", "close", t).on_click(cx.listener(
        move |v, _: &ClickEvent, window, cx| {
            let p = StopParams { session: id };
            let then = move |v: &mut MainView, _: serde_json::Value| {
                v.pages.changes.ships.remove(&id);
            };
            act(v, id, method::FORGET, p, then, window, cx);
        },
    )));
    let quiet_line = |t: String| text(t, 12.5, MUTE).whitespace_normal().pb(px(3.));
    // Why it can't be merged is only worth a line when the checks don't say it.
    let why = open && !pr.can_merge && failed + pr.pending() == 0 && pr.auto.is_none();
    let why = Some(shown(&pr.merge_note)).filter(|n| why && !n.is_empty());
    Some(
        frame()
            .children(doing)
            .child(div().flex().items_start().child(row).child(corner))
            .children(why.map(quiet_line))
            .children(
                s.look
                    .trouble
                    .as_deref()
                    .filter(|_| open)
                    .map(|t| quiet_line(format!("This may be old. {}", shown(t)))),
            )
            .when(s.open && details, |d| d.child(list(pr))),
    )
}

/// The checks and what others wrote.
fn list(pr: &PullRequest) -> Stateful<Div> {
    let row = |id: (&'static str, usize), url: Option<String>| {
        let url = url.filter(|u| pages::is_web_url(u));
        div()
            .id(id)
            .px(px(6.))
            .py(px(3.))
            .flex()
            .items_start()
            .gap(px(8.))
            .rounded(rd(6.))
            .when_some(url, |d, url| {
                d.cursor_pointer()
                    .hover(|d| d.bg(mellifer_ui::hover()))
                    .on_click(move |_, _, cx| pages::open_web_url(&url, cx))
            })
    };
    let checks = pr.checks.iter().enumerate().map(|(i, x)| {
        let (mark, ink, say) = match x.state {
            CheckState::Passed => ("check", GOOD, ""),
            CheckState::Failed => ("close", RED, "failed"),
            CheckState::Skipped => ("info", DIM, "skipped"),
            CheckState::Running => ("clock", INK2, "running"),
            CheckState::Waiting => ("clock", MUTE, "waiting"),
        };
        row(("pr-check", i), x.url.clone())
            .child(icon(mark, 12., ink).mt(px(3.)))
            .child(text(shown(&x.name), 13., INK2).min_w_0())
            .child(text(say, 12., DIM).flex_none())
            .into_any_element()
    });
    let said = pr.remarks.iter().enumerate().map(|(i, r)| {
        let at = match (&r.path, r.line) {
            (Some(p), Some(n)) => format!(", {}:{n}", shown(p)),
            (Some(p), None) => format!(", {}", shown(p)),
            _ => String::new(),
        };
        let state = match (r.sent, r.settled) {
            (_, true) => ", settled",
            (true, _) => ", sent to the agent",
            _ => "",
        };
        row(("pr-said", i), r.url.clone())
            .child(icon("pencil", 12., MUTE).mt(px(3.)))
            .child(
                div()
                    .min_w_0()
                    .child(text(format!("{}{at}{state}", shown(&r.by)), 12., DIM))
                    .child(text(shown_lines(&r.text), 13., INK2).whitespace_normal()),
            )
            .into_any_element()
    });
    let (checks, said): (Vec<AnyElement>, Vec<AnyElement>) = (checks.collect(), said.collect());
    // What is to be read first is on top.
    let all = match pr.unsent() {
        0 => [checks, said],
        _ => [said, checks],
    };
    div()
        .id("pr-list")
        .max_h(px(240.))
        .overflow_y_scroll()
        .mt(px(4.))
        .pt(px(4.))
        .border_t_1()
        .border_color(c(LINE))
        .children(all.into_iter().flatten())
}

#[cfg(test)]
mod tests {
    use mellifer_protocol::ship::Check;

    use super::*;

    fn pr(states: &[CheckState]) -> PullRequest {
        let check = |s: &CheckState| Check {
            state: *s,
            ..Check::default()
        };
        PullRequest {
            base: "main".into(),
            checks: states.iter().map(check).collect(),
            ..PullRequest::default()
        }
    }

    #[test]
    fn how_it_stands_in_a_few_words() {
        use CheckState::*;
        let say = |p: &PullRequest| standing(p).0;
        assert_eq!(say(&pr(&[])), "No checks");
        assert_eq!(say(&pr(&[Passed, Skipped])), "1 check passed");
        assert_eq!(say(&pr(&[Running, Waiting, Passed])), "2 checks running");
        assert_eq!(say(&pr(&[Failed, Running])), "1 check failed, 1 running");
        let mut p = pr(&[Passed]);
        p.verdict = Verdict::Changes;
        assert_eq!(say(&p), "1 check passed, a reviewer wants changes");
        p.state = PrState::Merged;
        assert_eq!(say(&p), "Merged into main");
    }
}
