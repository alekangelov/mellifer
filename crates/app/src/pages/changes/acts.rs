//! What the buttons and keys of the changes do.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext, Context, SharedString, Window};
use gpui_component::input::TextareaState;
use mellifer_core::Agent;
use mellifer_protocol::Id;
use mellifer_protocol::review::{
    CommentParams, CommitParams, Committed, DiffLine, LineKind, ProofLook, ProofParams,
    ProveParams, RedoParams, Review, ReviewComment, ReviewOf, SecondLookParams, SeenParams,
    SendCommentsParams, Since, UndoParams, Undone, method,
};
use mellifer_ui::px;
use serde_json::json;

use super::rows::{self, Row, STEP, Spot};
use super::{Draft, Job, Look, Panel, TAB_CHANGES, ask, call, chat, front, goal, src, writer};
use crate::layout::Zone;
use crate::pages::Page;
use crate::toast;
use crate::view::MainView;

/// What a key does here (`keys.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    Next,
    Prev,
    NextFile,
    PrevFile,
    Seen,
    Comment,
    Undo,
    UndoFile,
    Send,
    Why,
    Unfold,
    OpenFile,
    Two,
    Wrap,
    Down,
    Up,
    PageDown,
    PageUp,
}

fn look(v: &mut MainView, of: ReviewOf) -> Option<&mut Look> {
    v.pages.changes.looks.get_mut(&of)
}

pub fn press(v: &mut MainView, what: Do, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(of) = front(v) else { return };
    let Some(l) = look(v, of) else { return };
    let line = mellifer_ui::cs(super::LINE_H);
    let page = l.list.viewport_bounds().size.height - line * 2.;
    let cur = l.cur_place();
    match what {
        Do::Next => go(l, true),
        Do::Prev => go(l, false),
        Do::NextFile => go_file(l, true),
        Do::PrevFile => go_file(l, false),
        Do::Down => l.list.scroll_by(line * 2.),
        Do::Up => l.list.scroll_by(line * -2.),
        Do::PageDown => l.list.scroll_by(page),
        Do::PageUp => l.list.scroll_by(-page),
        Do::Two => two(v, cx),
        Do::Wrap => wrap(v, cx),
        Do::Seen => seen_and_on(v, of, cx),
        Do::Comment => comment_here(v, of, window, cx),
        Do::Send => send(v, of, cx),
        Do::Why => why(v, of, None, cx),
        Do::Undo | Do::UndoFile => {
            let Some((f, n)) = cur else { return };
            undo(v, of, f, n.filter(|_| what == Do::Undo), cx);
        }
        Do::Unfold => {
            let Some((f, n)) = cur else { return };
            let n = n.unwrap_or_default();
            unfold(v, of, f, n, Open::Up, cx);
            unfold(v, of, f, n + 1, Open::Down, cx);
        }
        Do::OpenFile => {
            let Some((f, _)) = cur else { return };
            open_file(v, of, f, window, cx);
        }
    }
    cx.notify();
}

// ---------------------------------------------------------------- opening

/// The changes of the chat, crew or goal the user is in.
pub fn open(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.model.demo {
        return v.go(Page::Changes, cx);
    }
    let key = v.model.selected.clone();
    let of = key.and_then(|k| super::of_key(v, &k));
    if let (Some(ReviewOf::Goal(id)), true) = (of, v.page != Page::Session) {
        return open_goal(v, id, cx);
    }
    v.go(Page::Session, cx);
    v.set_tab(TAB_CHANGES, cx);
}

/// From a finished answer: only what is new since the message before it.
pub fn open_answer(v: &mut MainView, cx: &mut Context<MainView>) {
    open(v, cx);
    if let Some(of) = front(v) {
        let looks = &mut v.pages.changes.looks;
        let l = looks.entry(of).or_insert_with(|| Look::new(of));
        since(l, Since::Answer);
    }
    cx.notify();
}

/// At this file, from the list of changes.
pub fn open_at(v: &mut MainView, path: &str, cx: &mut Context<MainView>) {
    v.pages.changes.want = Some(path.to_string());
    open(v, cx);
    cx.notify();
}

/// In a pane beside the chat, to talk to the agent while reading.
pub fn open_beside(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.model.demo {
        return v.go(Page::Changes, cx);
    }
    v.go(Page::Session, cx);
    // It is on screen already: go there.
    let key = v.model.selected.clone();
    let there = v.panes_with(TAB_CHANGES);
    if let Some(p) = there.into_iter().find(|p| v.key_in(*p) == key) {
        v.focus_pane(p);
        return cx.notify();
    }
    v.set_tab(TAB_CHANGES, cx);
    v.front_beside(Zone::Right, cx);
}

pub fn open_goal(v: &mut MainView, id: Id, cx: &mut Context<MainView>) {
    v.pages.changes.goal = Some(id);
    v.go(Page::Changes, cx);
}

/// The chat again, for a review that is a page of its own.
pub fn back(v: &mut MainView, cx: &mut Context<MainView>) {
    let page = match v.model.demo {
        true => Page::Session,
        false => Page::Goal,
    };
    v.go(page, cx);
}

// ------------------------------------------------------------ moving about

fn go(l: &mut Look, down: bool) {
    // The first press goes to the part that is marked already, if it isn't
    // on screen.
    let at = l.cur_row();
    if let Some(i) = at
        && l.list.bounds_for_item(i).is_none()
        && down
    {
        return l.reveal(i);
    }
    let to = rows::step(&l.rows, l.all_files(), at, down, false);
    go_to(l, to);
}

fn go_file(l: &mut Look, down: bool) {
    let at = l.cur_row();
    let to = rows::step_file(&l.rows, at, down);
    let Some(Row::File(f)) = to.map(|i| l.rows[i].clone()) else {
        return;
    };
    // Its first part, with the file's name in sight.
    let first = l.all_files()[f].hunks.first().map(|_| 0);
    let first = first.filter(|n| rows::find(&l.rows, f, Some(*n)) != to);
    l.set_cur(f, first);
    if let Some(i) = to {
        l.reveal(i);
    }
}

fn go_to(l: &mut Look, to: Option<usize>) {
    let Some((i, (f, n))) = to.and_then(|i| Some((i, rows::place(&l.rows[i])?))) else {
        return;
    };
    l.set_cur(f, n);
    // The file's name stays in sight for its first part.
    l.reveal(match n {
        Some(0) if i > 0 => rows::find(&l.rows, f, None)
            .filter(|x| i - x < 6)
            .unwrap_or(i),
        _ => i,
    });
}

/// To a file from the list, or to a part that stands out.
pub fn show(l: &mut Look, f: usize, n: Option<usize>) {
    let Some(file) = l.all_files().get(f) else {
        return;
    };
    let path = file.path.clone();
    let id = n.map(|n| file.hunks[n].id.clone());
    if l.show.is_shut(file) {
        l.show.shut.insert(path, false);
    }
    if let Some(id) = id {
        l.show.again.insert(id);
    }
    l.relay();
    l.set_cur(f, n.or_else(|| l.all_files()[f].hunks.first().map(|_| 0)));
    if let Some(i) = rows::find(&l.rows, f, n) {
        l.list.scroll_to(gpui::ListOffset {
            item_ix: i,
            offset_in_item: px(0.),
        });
    }
}

pub fn fold_file(l: &mut Look, f: usize) {
    let Some(file) = l.all_files().get(f) else {
        return;
    };
    let shut = l.show.is_shut(file);
    let ids: Vec<String> = file.hunks.iter().map(|h| h.id.clone()).collect();
    let path = file.path.clone();
    // Opening a file that was read shows what is in it.
    if shut && file.hunks.iter().all(|h| h.seen) {
        l.show.again.extend(ids);
    }
    l.show.shut.insert(path, !shut);
    l.relay();
}

pub fn fold_part(l: &mut Look, id: &str) {
    if !l.show.again.remove(id) {
        l.show.again.insert(id.to_string());
    }
    l.relay();
}

/// Open or shut all files.
pub fn fold_all(l: &mut Look, shut: bool) {
    let all: Vec<String> = l.all_files().iter().map(|f| f.path.clone()).collect();
    l.show.shut = all.into_iter().map(|p| (p, shut)).collect();
    l.relay();
}

fn keep(v: &mut MainView, def: &'static crate::prefs::Def, to: serde_json::Value) {
    if let Err(e) = crate::prefs::set(def, to) {
        toast::error(v, format!("Can’t save this setting: {e}"));
    }
}

pub fn two(v: &mut MainView, cx: &mut Context<MainView>) {
    let on = crate::prefs::DIFF.is("two");
    keep(
        v,
        &crate::prefs::DIFF,
        json!(if on { "one" } else { "two" }),
    );
    let look = front(v).and_then(|of| v.pages.changes.looks.get(&of));
    if !on && look.is_some_and(|l| !l.fits_two()) {
        toast::push(
            v,
            "Side by side once there is room: this is too narrow for it",
        );
    }
    cx.notify();
}

pub fn wrap(v: &mut MainView, cx: &mut Context<MainView>) {
    let on = crate::prefs::DIFF_WRAP.on();
    keep(v, &crate::prefs::DIFF_WRAP, json!(!on));
    for l in v.pages.changes.looks.values_mut() {
        l.x = 0.;
        l.list.remeasure();
    }
    cx.notify();
}

pub fn ignore_space(v: &mut MainView, cx: &mut Context<MainView>) {
    let on = crate::prefs::DIFF_SPACE.on();
    keep(v, &crate::prefs::DIFF_SPACE, json!(!on));
    for l in v.pages.changes.looks.values_mut() {
        again(l);
    }
    cx.notify();
}

/// Ask anew: it is about other changes now.
pub(super) fn again(l: &mut Look) {
    l.stale = true;
    l.follow = None;
}

pub fn since(l: &mut Look, since: Since) {
    if l.since != since {
        l.since = since;
        l.sent = 0;
        again(l);
    }
}

pub fn retry(l: &mut Look) {
    l.failed = None;
    l.follow = None;
}

// ------------------------------------------------------------------- seen

/// Space: this part was read, on to the next. On one that was read already
/// it takes that back.
fn seen_and_on(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    let Some((f, n)) = l.cur_place() else {
        return go(l, true);
    };
    let Some(n) = n else {
        // A file without lines: there is nothing to mark.
        return go(l, true);
    };
    let h = &l.all_files()[f].hunks[n];
    let (id, seen) = (h.id.clone(), h.seen);
    mark(v, of, vec![id], !seen, cx);
}

/// Mark parts, and go on to the next that wasn't read.
pub fn mark(
    v: &mut MainView,
    of: ReviewOf,
    ids: Vec<String>,
    seen: bool,
    cx: &mut Context<MainView>,
) {
    let Some(l) = look(v, of) else { return };
    let at = l.cur_row();
    set_seen(l, &ids, seen);
    let cur = l.cur.as_ref().and_then(|c| c.1.clone());
    if seen && cur.is_some_and(|c| ids.contains(&c)) {
        // Rows above it are where they were.
        let from = at.map(|a| a.min(l.rows.len() - 1));
        let to = rows::step(&l.rows, l.all_files(), from, true, true)
            .or_else(|| rows::step(&l.rows, l.all_files(), None, true, true));
        go_to(l, to);
    }
    for id in &ids {
        l.marking.insert(id.clone(), seen);
    }
    let p = SeenParams {
        review: of,
        hunks: ids.clone(),
        seen,
    };
    let then =
        move |v: &mut MainView, r: Result<serde_json::Value, String>, _: &mut Context<MainView>| {
            let Err(e) = r else { return };
            toast::error(v, e);
            let Some(l) = look(v, of) else { return };
            l.marking.retain(|id, _| !ids.contains(id));
            set_seen(l, &ids, !seen);
        };
    ask(v, of, method::SEEN, p, then, cx);
    cx.notify();
}

fn set_seen(l: &mut Look, ids: &[String], seen: bool) {
    let Some(r) = &mut l.review else { return };
    let hunks = Arc::make_mut(r).files.iter_mut().flat_map(|f| &mut f.hunks);
    for h in hunks.filter(|h| ids.contains(&h.id)) {
        h.seen = seen;
        l.show.again.remove(&h.id);
    }
    if seen {
        // One that was opened by hand folds when it is done.
        let r = r.clone();
        let done = |f: &&mellifer_protocol::review::ReviewFile| f.hunks.iter().all(|h| h.seen);
        for f in r.files.iter().filter(done) {
            if f.hunks.iter().any(|h| ids.contains(&h.id)) {
                l.show.shut.remove(&f.path);
            }
        }
    }
    l.relay();
}

pub fn mark_file(v: &mut MainView, of: ReviewOf, f: usize, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    let Some(file) = l.all_files().get(f) else {
        return;
    };
    let seen = file.hunks.iter().any(|h| !h.seen);
    let ids = file.hunks.iter().filter(|h| h.seen != seen);
    let ids = ids.map(|h| h.id.clone()).collect();
    mark(v, of, ids, seen, cx);
}

// ------------------------------------------------------------ taking back

/// Take back a part, or the whole file.
pub fn undo(
    v: &mut MainView,
    of: ReviewOf,
    f: usize,
    n: Option<usize>,
    cx: &mut Context<MainView>,
) {
    let Some(l) = look(v, of) else { return };
    let Some(r) = l.review.clone().filter(|_| !l.stale) else {
        return;
    };
    let Some(file) = r.files.get(f) else { return };
    let hunk = n.and_then(|n| file.hunks.get(n)).map(|h| h.id.clone());
    let mark = hunk.clone().unwrap_or_else(|| file.path.clone());
    if !l.going.insert(mark.clone()) {
        return;
    }
    let p = UndoParams {
        review: of,
        since: l.since,
        ignore_space: l.ignores_space(),
        version: r.version.clone(),
        files: match hunk {
            Some(_) => Vec::new(),
            None => vec![file.path.clone()],
        },
        hunks: hunk.iter().cloned().collect(),
    };
    let name = crate::box_files::shown(file.path.rsplit('/').next().unwrap_or(&file.path));
    let what = match hunk {
        Some(_) => format!("Took back a part of {name}"),
        None => format!("Took back {name}"),
    };
    let what = format!("{what}. {}", copies(super::on_box(v, of).as_deref()));
    let then = move |v: &mut MainView, r: Result<Undone, String>, cx: &mut Context<MainView>| {
        let Some(l) = look(v, of) else { return };
        // It leaves the list when the next version comes.
        if !matches!(r, Ok(Undone::Done { .. })) {
            l.going.remove(&mark);
        }
        match r {
            Ok(Undone::Done { id }) => {
                // Ask now, without waiting for the files to be noticed.
                l.follow = None;
                let redo = l.redo.clone();
                let act: toast::Action = Rc::new(move |_| redo.set(Some(id)));
                toast::push_act(v, what, "Put back", act);
            }
            Ok(Undone::Changed) => changed(v),
            Ok(Undone::Busy) => busy(v, of),
            Err(e) => toast::error(v, e),
        }
        cx.notify();
    };
    ask(v, of, method::UNDO, p, then, cx);
}

/// Where the files are as they were before an undo.
fn copies(on: Option<&str>) -> String {
    match on {
        Some(b) => format!("A copy stays for 30 days in ~/.mellifer/undo on {b}."),
        None => {
            let dir = mellifer_protocol::home_dir().join("undo");
            format!("A copy stays for 30 days in {}.", dir.display())
        }
    }
}

fn changed(v: &mut MainView) {
    toast::error(
        v,
        "The files have changed since. Nothing was done; look again.",
    );
}

fn busy(v: &mut MainView, of: ReviewOf) {
    let who = writer(v, of);
    let say = format!("{who} is working in this folder. Nothing was done; try again after.");
    toast::error(v, say);
}

/// "Put back" in the toast.
pub fn put_back(v: &mut MainView, of: ReviewOf, id: Id, cx: &mut Context<MainView>) {
    let then = move |v: &mut MainView, r: Result<Undone, String>, _: &mut Context<MainView>| match r
    {
        Ok(Undone::Done { .. }) => {
            if let Some(l) = look(v, of) {
                l.follow = None;
            }
            toast::push(v, "Put back");
        }
        Ok(Undone::Changed) => {
            toast::error(v, "The files have changed since, so it can’t be put back.");
        }
        Ok(Undone::Busy) => busy(v, of),
        Err(e) => toast::error(v, e),
    };
    ask(v, of, method::REDO, RedoParams { id }, then, cx);
}

// --------------------------------------------------------------- comments

/// What the rows `from..=to` say on one side.
pub fn spot(l: &Look, from: usize, to: usize, removed: bool) -> Option<Spot> {
    let files = l.all_files();
    let mut out: Option<Spot> = None;
    let (from, to) = (from.min(to), from.max(to));
    for row in l.rows.get(from..=to)? {
        let (f, line) = match row {
            Row::Line(f, n, i) => (*f, Some(&files[*f].hunks[*n].lines[*i])),
            Row::Pair(f, n, a, b) => {
                let i = if removed { a } else { b };
                (*f, i.map(|i| &files[*f].hunks[*n].lines[i]))
            }
            Row::Open(f, n, no) => {
                let file = &files[*f];
                let read = l.show.opened.get(&file.path)?;
                let text = read.lines.get(*no as usize - 1)?;
                let shift = rows::gap(file, *n, Some(read))?.shift;
                let no = match removed {
                    true => u32::try_from(i64::from(*no) + shift).ok()?,
                    false => *no,
                };
                if !grow(&mut out, &file.path, no, text, removed) {
                    break;
                }
                continue;
            }
            // The lines behind it aren't next to these.
            Row::Gap(..) | Row::File(_) if out.is_some() => break,
            _ => continue,
        };
        let no = line.and_then(|d| if removed { d.old } else { d.new });
        if let (Some(d), Some(no)) = (line, no)
            && !grow(&mut out, &files[f].path, no, &d.text, removed)
        {
            break;
        }
    }
    out
}

fn grow(out: &mut Option<Spot>, path: &str, no: u32, text: &str, removed: bool) -> bool {
    match out {
        None => {
            *out = Some(Spot {
                path: path.to_string(),
                line: Some(no),
                removed,
                quote: text.to_string(),
            });
            true
        }
        Some(s) => {
            let next = s.line.unwrap_or_default() + s.quote.split('\n').count() as u32;
            if s.path != path || no != next {
                return false;
            }
            s.quote.push('\n');
            s.quote.push_str(text);
            true
        }
    }
}

/// The key: about the lines that are picked, else the current part.
fn comment_here(v: &mut MainView, of: ReviewOf, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    let picked = l.sel.and_then(|s| spot(l, s.from, s.to, s.removed));
    let spot = picked.or_else(|| {
        let (f, n) = l.cur_place()?;
        let file = &l.all_files()[f];
        let Some(h) = n.map(|n| &file.hunks[n]) else {
            return Some(Spot {
                path: file.path.clone(),
                ..Default::default()
            });
        };
        // The last line of the first change: the box opens under it.
        let first = h.lines.iter().position(|d| d.kind != LineKind::Same)?;
        let run = h.lines[first..].iter();
        let run: Vec<_> = run.take_while(|d| d.kind != LineKind::Same).collect();
        let words = |d: &&&DiffLine| d.kind == LineKind::Added && !d.text.trim().is_empty();
        let new = run.iter().rev().find(words);
        let d = new.or(run.last())?;
        let removed = d.kind == LineKind::Removed;
        Some(Spot {
            path: file.path.clone(),
            line: if removed { d.old } else { d.new },
            removed,
            quote: d.text.clone(),
        })
    });
    if let Some(s) = spot {
        write(v, of, s, None, window, cx);
    }
}

/// Open the box for a comment, new or one that is there.
pub fn write(
    v: &mut MainView,
    of: ReviewOf,
    spot: Spot,
    old: Option<(Id, String)>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let who = writer(v, of);
    stop_writing(v, of, cx);
    let Some(l) = look(v, of) else { return };
    let (id, mut text) = old.unwrap_or_default();
    if let Some((s, t)) = &l.kept
        && *s == spot
        && text.is_empty()
    {
        text = t.clone();
    }
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .placeholder(format!("What should {who} do here?"))
            .auto_grow(2, 12)
            .default_value(text)
    });
    input.update(cx, |i, cx| i.focus(window, cx));
    l.show.draft = Some(spot);
    l.show.editing = (id != 0).then_some(id);
    l.draft = Some(Draft { id, input });
    l.sel = None;
    l.relay();
    if let Some(i) = l.rows.iter().position(|r| *r == Row::Draft) {
        // Not on screen: with two lines of what it is about.
        let above = l.list.bounds_for_item(i.saturating_sub(1));
        let end = l.list.viewport_bounds().bottom() - px(130.);
        if above.is_none_or(|b| b.bottom() > end) {
            l.reveal(i.saturating_sub(2));
        }
    }
    cx.notify();
}

/// Put the box away. What was written is kept for the same lines.
pub fn stop_writing(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    let Some(d) = l.draft.take() else { return };
    let text = d.input.read(cx).value().to_string();
    let spot = l.show.draft.take();
    l.show.editing = None;
    if d.id == 0 && !text.trim().is_empty() {
        l.kept = spot.map(|s| (s, text));
    }
    l.relay();
    cx.notify();
}

/// Add the comment that is being written. It isn't sent yet.
pub fn save(v: &mut MainView, of: ReviewOf, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    let (Some(d), Some(s)) = (&l.draft, &l.show.draft) else {
        return;
    };
    let text = d.input.read(cx).value().trim().to_string();
    let old = l.review.iter().flat_map(|r| &r.comments);
    let old = old.into_iter().find(|c| c.id == d.id && d.id != 0);
    if text.is_empty() {
        return stop_writing(v, of, cx);
    }
    let comment = ReviewComment {
        id: d.id,
        path: s.path.clone(),
        line: s.line,
        removed: s.removed,
        quote: s.quote.clone(),
        text,
        by_agent: old.is_some_and(|c| c.by_agent),
        ..Default::default()
    };
    // The letters are keys again.
    v.focus_page(window, cx);
    let p = CommentParams {
        review: of,
        comment,
        remove: false,
    };
    let then =
        move |v: &mut MainView, r: Result<ReviewComment, String>, _: &mut Context<MainView>| {
            let c = match r {
                Ok(c) => c,
                // It stays open, with the words in it.
                Err(e) => return toast::error(v, e),
            };
            let Some(l) = look(v, of) else { return };
            l.draft = None;
            l.show.draft = None;
            l.show.editing = None;
            l.kept = None;
            have(l, c);
        };
    ask(v, of, method::COMMENT, p, then, cx);
}

/// `c` is stored. It is shown before the service tells of it.
fn have(l: &mut Look, c: ReviewComment) {
    let Some(r) = &mut l.review else { return };
    let all = &mut Arc::make_mut(r).comments;
    match all.iter_mut().find(|x| x.id == c.id) {
        Some(x) => *x = c,
        None => all.push(c),
    }
    l.relay();
}

/// Done with it, or it goes away.
pub fn close_comment(
    v: &mut MainView,
    of: ReviewOf,
    c: ReviewComment,
    remove: bool,
    cx: &mut Context<MainView>,
) {
    let comment = ReviewComment { done: true, ..c };
    if let Some(l) = look(v, of) {
        have(l, comment.clone());
    }
    let p = CommentParams {
        review: of,
        comment,
        remove,
    };
    let then =
        move |v: &mut MainView, r: Result<serde_json::Value, String>, _: &mut Context<MainView>| {
            if let Err(e) = r {
                if let Some(l) = look(v, of) {
                    again(l);
                }
                toast::error(v, e);
            }
        };
    ask(v, of, method::COMMENT, p, then, cx);
    cx.notify();
}

/// All comments go to the agent as one message.
pub fn send(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let Some(c) = chat(v, of) else {
        return toast::push(v, "No agent is left on this goal to read comments");
    };
    let Some(l) = look(v, of) else { return };
    let n = l.unsent();
    if n == 0 {
        return toast::push(v, "No comments to send. Click a line’s number, or press M.");
    }
    if l.show.draft.is_some() {
        return toast::push(v, "Finish the comment you are writing first");
    }
    let who = crate::projects::agent_label(c.kind);
    let p = SendCommentsParams {
        review: of,
        ids: Vec::new(),
    };
    let then =
        move |v: &mut MainView, r: Result<serde_json::Value, String>, _: &mut Context<MainView>| {
            if let Err(e) = r {
                return toast::error(v, e);
            }
            let Some(l) = look(v, of) else { return };
            // From here on: what it did about them.
            l.since = Since::Answer;
            again(l);
            l.sent = n;
            toast::push(v, format!("Sent {} to {who}", count(n, "comment")));
        };
    ask(v, of, method::SEND, p, then, cx);
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

// ------------------------------------------------------ the chat and files

/// To the moment in the chat that wrote a part (`None`: the current one).
pub fn why(
    v: &mut MainView,
    of: ReviewOf,
    part: Option<(usize, usize)>,
    cx: &mut Context<MainView>,
) {
    let Some(l) = look(v, of) else { return };
    let part = part.or_else(|| {
        let (f, n) = l.cur_place()?;
        Some((f, n?))
    });
    let Some((f, n)) = part else { return };
    let Some(w) = l.all_files()[f].hunks[n].why.clone() else {
        return toast::push(v, "The chat doesn’t show for certain which step wrote this");
    };
    jump(v, of, w.event, w.run, cx);
}

pub fn jump(
    v: &mut MainView,
    of: ReviewOf,
    event: Id,
    run: Option<Id>,
    cx: &mut Context<MainView>,
) {
    if v.model.demo {
        return toast::push(v, "Opens the chat at that step");
    }
    let key = run.map(|r| format!("run:{r}"));
    let Some(key) = key.or_else(|| Some(chat(v, of)?.key)) else {
        return;
    };
    v.jump_to(key, Some(event), cx);
}

pub fn open_file(
    v: &mut MainView,
    of: ReviewOf,
    f: usize,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let Some(l) = look(v, of) else { return };
    let Some(file) = l.all_files().get(f) else {
        return;
    };
    let path = file.path.clone();
    let gone = file.state == mellifer_protocol::review::FileState::Deleted;
    if gone {
        return toast::push(v, "This file was deleted");
    }
    if v.page == Page::Session {
        crate::editor::open(v, &path, window, cx);
    }
}

/// Which of the folded lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    /// The ones under the part above.
    Down,
    /// The ones above the part below.
    Up,
    All,
}

pub fn unfold(
    v: &mut MainView,
    of: ReviewOf,
    f: usize,
    n: usize,
    how: Open,
    cx: &mut Context<MainView>,
) {
    let src = src(v, of);
    let demo = v.model.demo;
    let Some(l) = look(v, of) else { return };
    let Some(file) = l.all_files().get(f).cloned() else {
        return;
    };
    if rows::gap(&file, n, l.show.opened.get(&file.path)).is_none() {
        return;
    }
    let read = l.show.opened.entry(file.path.clone()).or_default();
    let first = read.open.is_empty() && read.lines.is_empty();
    let o = read.open.entry(n).or_default();
    match how {
        Open::Down => o.0 = o.0.saturating_add(STEP),
        Open::Up => o.1 = o.1.saturating_add(STEP),
        Open::All => o.0 = u32::MAX,
    }
    if !read.lines.is_empty() {
        l.relay();
        return cx.notify();
    }
    if !first {
        // It is being read.
        return;
    }
    let path = file.path.clone();
    if demo {
        let lines = v.pages.changes.demo.file(&path);
        return opened(v, of, &path, lines.ok_or("it isn’t there".into()), cx);
    }
    let Some(src) = src else { return };
    let read = cx.background_executor().spawn({
        let path = path.clone();
        async move {
            let text = crate::editor::load(&src, &path)?.text;
            let lines: Vec<SharedString> = text.lines().map(|t| t.to_string().into()).collect();
            match rows::fits(&file, &lines) {
                true => Ok(lines),
                false => Err("it has changed since".to_string()),
            }
        }
    });
    cx.spawn(async move |this, cx| {
        let r = read.await;
        let _ = this.update(cx, |v, cx| opened(v, of, &path, r, cx));
    })
    .detach();
}

fn opened(
    v: &mut MainView,
    of: ReviewOf,
    path: &str,
    r: Result<Vec<SharedString>, String>,
    cx: &mut Context<MainView>,
) {
    let Some(l) = look(v, of) else { return };
    match r {
        Ok(lines) => {
            if let Some(o) = l.show.opened.get_mut(path) {
                o.lines = Arc::new(lines);
            }
            l.relay();
        }
        Err(e) => {
            l.show.opened.remove(path);
            toast::error(v, format!("Can’t show the rest of this file: {e}"));
        }
    }
    cx.notify();
}

// ----------------------------------------- the tests, another agent, commit

pub fn shut_panel(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    if l.picks() && crate::prefs::DIFF_SPACE.on() {
        again(l);
    }
    l.panel = Panel::None;
    l.hooks = None;
    l.skip.clear();
    cx.notify();
}

pub fn tests_panel(
    v: &mut MainView,
    of: ReviewOf,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    shut_panel(v, of, cx);
    let project = chat(v, of).map(|c| c.project);
    let known = match of {
        ReviewOf::Goal(id) => goal(v, id).and_then(|(c, _)| c.test_cmd.clone()),
        _ if v.model.demo => Some("cargo test --test auth".into()),
        _ => None,
    };
    let empty = known.is_none();
    let input = super::text_input("cargo test", known.unwrap_or_default(), window, cx);
    let Some(l) = look(v, of) else { return };
    l.panel = Panel::Tests(input.clone());
    cx.notify();
    // What the project's own files say, unless something was typed.
    let Some(id) = project.filter(|_| empty && !v.model.demo) else {
        return;
    };
    let read = cx.background_executor().spawn(async move {
        let p = json!({"id": id});
        call::<Vec<mellifer_core::library::ProjectCommand>>(
            mellifer_protocol::library::method::PROJECT_COMMANDS,
            &p,
        )
    });
    cx.spawn_in(window, async move |_, cx| {
        let Ok(all) = read.await else { return };
        let test = all.iter().find(|c| c.name == "test");
        let test = test.or_else(|| all.iter().find(|c| c.name.to_lowercase().contains("test")));
        let Some(cmd) = test.map(|c| c.command.clone()) else {
            return;
        };
        let _ = input.update_in(cx, |i, window, cx| {
            if i.value().is_empty() {
                i.set_value(cmd, window, cx);
            }
        });
    })
    .detach();
}

pub fn ask_panel(v: &mut MainView, of: ReviewOf, who: Agent, cx: &mut Context<MainView>) {
    shut_panel(v, of, cx);
    if let Some(l) = look(v, of) {
        l.panel = Panel::Ask(who);
    }
}

pub fn commit_panel(
    v: &mut MainView,
    of: ReviewOf,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let Some(c) = chat(v, of) else { return };
    shut_panel(v, of, cx);
    let title = c.title.lines().next().unwrap_or_default().to_string();
    let input = super::text_input("What this commit does", title, window, cx);
    let Some(l) = look(v, of) else { return };
    // A commit takes what is new since the last one, spaces too.
    if l.since != Since::Base || l.ignores_space() {
        l.since = Since::Base;
        l.sent = 0;
        again(l);
    }
    l.panel = Panel::Commit(input);
    cx.notify();
}

pub fn run_tests(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    let Panel::Tests(input) = &l.panel else {
        return;
    };
    let command = input.read(cx).value().trim().to_string();
    if command.is_empty() {
        return toast::push(v, "Type the command that runs the tests");
    }
    let p = ProveParams {
        review: of,
        since: l.since,
        command,
    };
    start_job(v, of, None, method::PROVE, p, cx);
}

pub fn second_look(v: &mut MainView, of: ReviewOf, agent: Agent, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    let p = SecondLookParams {
        review: of,
        since: l.since,
        agent,
    };
    start_job(v, of, Some(agent), method::SECOND_LOOK, p, cx);
}

fn start_job(
    v: &mut MainView,
    of: ReviewOf,
    asks: Option<Agent>,
    method: &'static str,
    p: impl serde::Serialize + Send + 'static,
    cx: &mut Context<MainView>,
) {
    let Some(l) = look(v, of) else { return };
    if l.job.as_ref().is_some_and(|j| j.look.running) {
        return toast::push(v, "One check at a time: the other is still running");
    }
    l.panel = Panel::None;
    l.job = Some(Job {
        asks,
        look: ProofLook {
            running: true,
            ..Default::default()
        },
        open: false,
        follow: None,
    });
    let then = move |v: &mut MainView, r: Result<ProofLook, String>, cx: &mut Context<MainView>| {
        let failed = r.is_err();
        let now = r.unwrap_or_else(|e| ProofLook {
            error: Some(e),
            ..Default::default()
        });
        let id = now.id;
        let running = now.running;
        if let Some(j) = look(v, of).and_then(|l| l.job.as_mut()) {
            j.look = now;
        }
        if running && !failed && !v.model.demo {
            follow_job(v, of, id, cx);
        }
    };
    ask(v, of, method, p, then, cx);
    cx.notify();
}

fn follow_job(v: &mut MainView, of: ReviewOf, id: u64, cx: &mut Context<MainView>) {
    let Some(j) = look(v, of).and_then(|l| l.job.as_mut()) else {
        return;
    };
    let mut p = ProofParams {
        id,
        seen: j.look.step,
        stop: false,
    };
    let (tx, rx) = async_channel::bounded(1);
    let _ = std::thread::Builder::new()
        .name("mellifer-proof".into())
        .spawn(move || {
            loop {
                let r: Result<ProofLook, String> = call(method::PROOF, &p);
                let on = r.as_ref().is_ok_and(|l| l.running);
                p.seen = r.as_ref().map_or(p.seen, |l| l.step);
                if tx.send_blocking(r).is_err() || !on {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        });
    j.follow = Some(cx.spawn(async move |this, cx| {
        while let Ok(r) = rx.recv().await {
            let go = this.update(cx, |v, cx| {
                let Some(j) = look(v, of).and_then(|l| l.job.as_mut()) else {
                    return;
                };
                match r {
                    Ok(now) => j.look = now,
                    Err(e) => {
                        j.look.running = false;
                        j.look.error = Some(e);
                    }
                }
                cx.notify();
            });
            if go.is_err() {
                break;
            }
        }
    }));
}

pub fn stop_job(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let Some(j) = look(v, of).and_then(|l| l.job.as_ref()) else {
        return;
    };
    let p = ProofParams {
        id: j.look.id,
        seen: j.look.step,
        stop: true,
    };
    let then =
        move |v: &mut MainView, r: Result<ProofLook, String>, _: &mut Context<MainView>| match r {
            Ok(now) => {
                if let Some(j) = look(v, of).and_then(|l| l.job.as_mut()) {
                    j.look = now;
                }
            }
            Err(e) => toast::error(v, e),
        };
    ask(v, of, method::PROOF, p, then, cx);
}

/// What a commit would take: parts, and whole files. Both empty: all of it.
pub fn picked(r: &Review, skip: &HashSet<String>) -> (Vec<String>, Vec<String>) {
    let (mut hunks, mut files) = (Vec::new(), Vec::new());
    if skip.is_empty() {
        return (hunks, files);
    }
    for f in &r.files {
        if skip.contains(&f.path) {
            continue;
        }
        if f.hunks.iter().all(|h| !skip.contains(&h.id)) {
            files.push(f.path.clone());
            continue;
        }
        let some = f.hunks.iter().filter(|h| !skip.contains(&h.id));
        hunks.extend(some.map(|h| h.id.clone()));
    }
    (hunks, files)
}

/// Untick the changes git was told to ignore: often settings that are only for
/// this computer. Once for each, so what the user ticks stays ticked.
pub fn keep_out(r: &Review, done: &mut HashSet<String>, skip: &mut HashSet<String>) {
    for f in r.files.iter().filter(|f| f.hidden) {
        let ids = f.hunks.iter().map(|h| &h.id);
        let whole = f.hunks.is_empty().then_some(&f.path);
        for id in ids.chain(whole) {
            if done.insert(id.clone()) {
                skip.insert(id.clone());
            }
        }
    }
}

/// Is it in the commit? `Some(true)`: all of the file, `None`: some of it.
pub fn file_picked(
    f: &mellifer_protocol::review::ReviewFile,
    skip: &HashSet<String>,
) -> Option<bool> {
    if skip.contains(&f.path) {
        return Some(false);
    }
    let out = f.hunks.iter().filter(|h| skip.contains(&h.id)).count();
    match out {
        0 => Some(true),
        n if n == f.hunks.len() => Some(false),
        _ => None,
    }
}

pub fn pick_file(l: &mut Look, f: usize) {
    let Some(file) = l.all_files().get(f).cloned() else {
        return;
    };
    let on = file_picked(&file, &l.skip) == Some(true);
    l.skip.remove(&file.path);
    for h in &file.hunks {
        match on {
            true => l.skip.insert(h.id.clone()),
            false => l.skip.remove(&h.id),
        };
    }
    if on && file.hunks.is_empty() {
        l.skip.insert(file.path);
    }
}

pub fn pick_part(l: &mut Look, id: &str) {
    if !l.skip.remove(id) {
        l.skip.insert(id.to_string());
    }
}

/// In `Look::going` while a commit is made. No part has this name.
pub const COMMITTING: &str = "\0commit";

/// `anyway`: the user saw which hooks are new.
pub fn commit(v: &mut MainView, of: ReviewOf, anyway: bool, cx: &mut Context<MainView>) {
    let Some(l) = look(v, of) else { return };
    let Panel::Commit(input) = &l.panel else {
        return;
    };
    let message = input.read(cx).value().trim().to_string();
    let Some(r) = l.review.clone().filter(|_| !l.stale) else {
        return;
    };
    let (hunks, files) = picked(&r, &l.skip);
    if r.files.is_empty() || (!l.skip.is_empty() && hunks.is_empty() && files.is_empty()) {
        return toast::push(v, "Pick what goes in first");
    }
    if message.is_empty() {
        return toast::push(v, "Say what this commit does first");
    }
    let p = CommitParams {
        review: of,
        version: r.version.clone(),
        message,
        hunks,
        files,
        hooks: l
            .hooks
            .clone()
            .filter(|_| anyway)
            .map_or(String::new(), |h| h.1),
    };
    // Hooks can take a while, and Enter twice is one commit.
    if !l.going.insert(COMMITTING.into()) {
        return;
    }
    let then = move |v: &mut MainView, r: Result<Committed, String>, cx: &mut Context<MainView>| {
        if let Some(l) = look(v, of) {
            l.going.remove(COMMITTING);
        }
        match r {
            Ok(Committed::Done {
                commit,
                left,
                more,
                note,
            }) => {
                shut_panel(v, of, cx);
                if let Some(l) = look(v, of) {
                    l.follow = None;
                }
                let short: String = commit.chars().take(7).collect();
                let mut said = format!("Committed as {short}. Nothing was pushed.");
                let named = |all: &[String]| {
                    let some = all.iter().take(3).map(String::as_str);
                    let mut names = some.collect::<Vec<_>>().join(", ");
                    if all.len() > 3 {
                        names += &format!(" and {} more", all.len() - 3);
                    }
                    names
                };
                if !left.is_empty() {
                    let names = named(&left);
                    said += &format!(" Left out, as git was told to ignore it: {names}.");
                }
                if !more.is_empty() {
                    let names = named(&more);
                    said += &format!(
                        " A script of this project put something in that you left out: {names}."
                    );
                }
                if !note.is_empty() {
                    said += " Something went differently than usual: the chat says what.";
                }
                match more.is_empty() && note.is_empty() {
                    true => toast::push(v, said),
                    false => toast::error(v, said),
                }
            }
            Ok(Committed::Changed) => changed(v),
            Ok(Committed::Busy) => busy(v, of),
            // Asked again when they changed while the user looked.
            Ok(Committed::Hooks { names, print }) => {
                if let Some(l) = look(v, of) {
                    l.hooks = Some((names.join(", "), print));
                }
            }
            Err(e) => toast::error(v, e),
        }
        cx.notify();
    };
    ask(v, of, method::COMMIT, p, then, cx);
}

/// Move lines that are wider than the window sideways.
pub fn scroll_x(l: &mut Look, by: f32) {
    let most = l.longest as f32 * 7.5 - 120.;
    l.x = (l.x + by).clamp(0., most.max(0.));
}

#[cfg(test)]
mod tests {

    use mellifer_protocol::review::{Hunk, ReviewFile};

    use super::*;

    fn file(path: &str, ids: &[&str]) -> ReviewFile {
        ReviewFile {
            path: path.into(),
            hunks: ids
                .iter()
                .map(|id| Hunk {
                    id: id.to_string(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_commit_takes_what_was_picked() {
        let r = Review {
            files: vec![file("a", &["1", "2"]), file("b", &["3"]), file("pic", &[])],
            ..Default::default()
        };
        let none: (Vec<String>, Vec<String>) = Default::default();
        let pick = |skip: &[&str]| {
            let skip: HashSet<String> = skip.iter().map(|s| s.to_string()).collect();
            picked(&r, &skip)
        };
        assert_eq!(pick(&[]), none, "all of it");
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pick(&["2"]), (v(&["1"]), v(&["b", "pic"])));
        assert_eq!(pick(&["pic", "3"]), (v(&[]), v(&["a"])));
        assert_eq!(pick(&["1", "2", "3", "pic"]), none, "nothing: not sent");
        let skip: HashSet<String> = ["1".to_string()].into();
        assert_eq!(file_picked(&r.files[0], &skip), None);
        assert_eq!(file_picked(&r.files[1], &skip), Some(true));
    }

    #[test]
    fn what_git_was_told_to_ignore_has_to_be_picked() {
        let mut own = file("local", &["2"]);
        own.hidden = true;
        let r = |own: &ReviewFile| Review {
            files: vec![file("a", &["1"]), own.clone()],
            ..Default::default()
        };
        let (mut done, mut skip) = Default::default();
        keep_out(&r(&own), &mut done, &mut skip);
        assert_eq!(picked(&r(&own), &skip), (vec![], vec!["a".to_string()]));
        // The user picks it, and it stays so when the changes are read again.
        skip.remove("2");
        keep_out(&r(&own), &mut done, &mut skip);
        assert!(skip.is_empty());
        // Another edit in it is a new question.
        own.hunks[0].id = "3".into();
        keep_out(&r(&own), &mut done, &mut skip);
        assert_eq!(picked(&r(&own), &skip), (vec![], vec!["a".to_string()]));
    }

    #[test]
    fn lines_that_follow_each_other_make_one_comment() {
        let mut s = None;
        assert!(grow(&mut s, "a", 4, "x", false));
        assert!(grow(&mut s, "a", 5, "y", false));
        assert!(!grow(&mut s, "a", 9, "z", false));
        assert!(!grow(&mut s, "b", 6, "z", false));
        let s = s.unwrap();
        assert_eq!((s.line, s.quote.as_str()), (Some(4), "x\ny"));
    }
}
