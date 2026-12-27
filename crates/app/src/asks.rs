//! What an agent asks before it acts: a card over the message box with
//! exactly what it wants to do, and the answers it offers.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_core::Id;
use mellifer_protocol::agents::{self as proto, AskKind, Choice, FileEdit, Means, Question};
use mellifer_ui::{BtnKind, button_sm, c, color::*, mono_text, px, rd, text, ts};
use serde_json::json;

use crate::model::Model;
use crate::view::{MainView, tip};

/// Lines of a file that are drawn; the card scrolls.
const LINES: usize = 600;
/// Unchanged lines around a change.
const AROUND: usize = 3;
/// A key pressed before the user can have read the question isn't meant for it.
const UNREAD: Duration = Duration::from_millis(600);

#[derive(Default)]
pub struct State {
    /// Answered here, and not yet gone from the service's list.
    answered: HashSet<(Id, String)>,
    /// The questions on screen, and since when.
    shown: HashMap<(Id, String), Instant>,
}

/// The questions of chat `id`, oldest first.
pub fn of(m: &Model, id: Id) -> impl Iterator<Item = &Question> {
    let all = m.fleet.iter().flat_map(|f| &f.questions);
    all.filter(move |q| q.session == id)
}

/// Text from an agent, without what could hide or reorder a part of it.
fn plain(t: &str) -> String {
    t.chars()
        .map(|ch| match ch {
            '\t' => ' ',
            ch if ch.is_control() || hides(ch) => '\u{fffd}',
            ch => ch,
        })
        .collect()
}

/// The same for several lines. `None`: there is nothing to read.
fn plain_lines(t: &str) -> Option<String> {
    let all: Vec<String> = t.trim().lines().take(200).map(plain).collect();
    (!t.trim().is_empty()).then(|| all.join("\n"))
}

/// Letters that take no room, or turn the ones around them.
fn hides(ch: char) -> bool {
    matches!(ch, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// What it wants, after its name.
fn wants(q: &Question) -> String {
    let files = q.edits.len().max(q.paths.len());
    match q.kind {
        AskKind::Command => "wants to run a command".into(),
        AskKind::Edit if files > 1 => format!("wants to change {files} files"),
        AskKind::Edit => "wants to change a file".into(),
        AskKind::Read if files > 1 => format!("wants to read {files} files"),
        AskKind::Read => "wants to read a file".into(),
        AskKind::Other => "asks before it goes on".into(),
    }
}

/// What a choice says on its button. Two of the same kind keep the agent's
/// own words, or nobody could tell them apart.
fn says(ch: &Choice, all: &[Choice]) -> String {
    let own = || plain(&ch.name);
    if ch.means != Means::Unclear && all.iter().filter(|o| o.means == ch.means).count() > 1 {
        return own();
    }
    match ch.means {
        Means::Once => "Allow once".into(),
        Means::Always => "Allow for this chat".into(),
        Means::No => "Don't allow".into(),
        Means::Never => "Never allow".into(),
        Means::Unclear => own(),
    }
}

/// A line of a change: `+`, `-` or a space, and its text.
type Line = (char, String);

/// What turns `old` into `new`, with a few lines around it.
fn lines(e: &FileEdit) -> Vec<Line> {
    let new: Vec<&str> = e.new.lines().collect();
    let Some(old) = &e.old else {
        return new.iter().map(|l| ('+', plain(l))).collect();
    };
    let old: Vec<&str> = old.lines().collect();
    let same = |a: usize, b: usize| old[a] == new[b];
    let most = old.len().min(new.len());
    let head = (0..most).take_while(|&i| same(i, i)).count();
    let tail = (0..most - head)
        .take_while(|&i| same(old.len() - 1 - i, new.len() - 1 - i))
        .count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut out: Vec<Line> = old[..head].iter().map(|l| (' ', plain(l))).collect();
    out.extend(between(a, b));
    out.extend(old[old.len() - tail..].iter().map(|l| (' ', plain(l))));
    fold(out)
}

/// The shortest way from `a` to `b`, for parts that aren't huge.
fn between(a: &[&str], b: &[&str]) -> Vec<Line> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    if a.len() * b.len() <= 1_000_000 {
        // Longest common lines from each place to the end.
        let w = b.len() + 1;
        let mut len = vec![0u32; (a.len() + 1) * w];
        for x in (0..a.len()).rev() {
            for y in (0..b.len()).rev() {
                len[x * w + y] = if a[x] == b[y] {
                    len[(x + 1) * w + y + 1] + 1
                } else {
                    len[(x + 1) * w + y].max(len[x * w + y + 1])
                };
            }
        }
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                out.push((' ', plain(a[i])));
                (i, j) = (i + 1, j + 1);
            } else if len[(i + 1) * w + j] >= len[i * w + j + 1] {
                out.push(('-', plain(a[i])));
                i += 1;
            } else {
                out.push(('+', plain(b[j])));
                j += 1;
            }
        }
    }
    out.extend(a[i..].iter().map(|l| ('-', plain(l))));
    out.extend(b[j..].iter().map(|l| ('+', plain(l))));
    out
}

/// Leave out the unchanged lines far from any change; `…` says how many.
fn fold(all: Vec<Line>) -> Vec<Line> {
    let near: Vec<bool> = (0..all.len())
        .map(|i| {
            let from = i.saturating_sub(AROUND);
            let to = (i + AROUND + 1).min(all.len());
            all[from..to].iter().any(|l| l.0 != ' ')
        })
        .collect();
    let mut out: Vec<Line> = Vec::new();
    let mut left = 0;
    for (l, near) in all.into_iter().zip(near) {
        if near {
            if left > 0 {
                out.push(('…', skipped(left)));
                left = 0;
            }
            out.push(l);
        } else {
            left += 1;
        }
    }
    if left > 0 {
        out.push(('…', skipped(left)));
    }
    out
}

fn skipped(n: usize) -> String {
    match n {
        1 => "1 line as it was".into(),
        n => format!("{n} lines as they were"),
    }
}

impl MainView {
    /// The question the chat on screen waits with, and how many there are.
    pub(crate) fn question(&self) -> Option<(&Question, usize)> {
        let (_, Some(s)) = self.model.cur_project()? else {
            return None;
        };
        let open = |q: &&Question| {
            let key = (q.session, q.id.clone());
            !self.asks.answered.contains(&key)
        };
        let n = of(&self.model, s.id).filter(open).count();
        Some((of(&self.model, s.id).find(open)?, n))
    }

    /// Remember since when the question is there. Before each frame.
    pub(crate) fn settle_question(&mut self) {
        let now = self.question().map(|(q, _)| (q.session, q.id.clone()));
        if let Some(k) = now {
            self.asks.shown.entry(k).or_insert_with(Instant::now);
        }
        let any = !self.asks.answered.is_empty() || !self.asks.shown.is_empty();
        if any && let Some(f) = &self.model.fleet {
            let there: HashSet<_> = f
                .questions
                .iter()
                .map(|q| (q.session, q.id.clone()))
                .collect();
            self.asks.answered.retain(|k| there.contains(k));
            self.asks.shown.retain(|k, _| there.contains(k));
        }
    }

    /// Answer with what `means` that, by a key.
    pub(crate) fn answer_by_key(&mut self, means: Means, cx: &mut Context<Self>) {
        let Some((q, _)) = self.question() else {
            return;
        };
        let since = self.asks.shown.get(&(q.session, q.id.clone()));
        if since.is_none_or(|t| t.elapsed() < UNREAD) {
            return;
        }
        let mut fits = q.choices.iter().filter(|ch| ch.means == means);
        // With two of a kind the user has to look.
        let (Some(ch), None) = (fits.next(), fits.next()) else {
            return;
        };
        let (id, question, choice) = (q.session, q.id.clone(), ch.id.clone());
        self.answer(id, question, choice, cx);
    }

    fn answer(&mut self, id: Id, question: String, choice: String, cx: &mut Context<Self>) {
        let key = (id, question.clone());
        if !self.asks.answered.insert(key.clone()) {
            return;
        }
        let p = proto::AnswerParams {
            id,
            question,
            choice,
        };
        self.act(proto::ANSWER, json!(p), "answer", |_| None, cx);
        // It comes back if it is still open after a while: the call failed.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |v, cx| {
                if v.asks.answered.remove(&key) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The card. It stands right above the message box.
    pub(crate) fn question_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (q, n) = self.question()?;
        let who = crate::projects::agent_label(q.agent);
        let head = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(
                div()
                    .relative()
                    .size(px(10.))
                    .flex_none()
                    .child(crate::launcher::hex_of(4.5, Some(INK), INK)),
            )
            .child(
                crate::view::clipped(
                    text(format!("{who} {}", wants(q)), 14., INK).font_weight(FontWeight::MEDIUM),
                )
                .flex_1(),
            )
            .when(n > 1, |d| {
                d.child(text(format!("1 of {n}"), 12.5, DIM).flex_none())
            });
        let mut body = div()
            .id(SharedString::from(format!("ask-{}-{}", q.session, q.id)))
            .max_h(px(260.))
            .overflow_y_scroll()
            .rounded(rd(8.))
            .bg(c(WELL))
            .border_1()
            .border_color(c(LINE))
            .flex()
            .flex_col();
        let mut any = false;
        if let Some(cmd) = &q.command {
            any = true;
            let mut all = div().px(px(12.)).py(px(9.)).flex().flex_col();
            for l in cmd.lines() {
                all = all.child(
                    mono_text(plain(l), 13., INK)
                        .line_height(ts(20.))
                        .min_h(px(20.)),
                );
            }
            body = body.child(all);
        }
        for e in &q.edits {
            any = true;
            body = body.child(change(e));
        }
        let named = |p: &&String| !q.edits.iter().any(|e| e.path == **p);
        // A command says itself which files it means.
        let rest: Vec<&String> = q.paths.iter().filter(named).collect();
        if !rest.is_empty() && q.command.is_none() {
            any = true;
            let mut all = div().px(px(12.)).py(px(9.)).flex().flex_col();
            for p in rest {
                all = all.child(mono_text(plain(p), 13., INK).line_height(ts(20.)));
            }
            body = body.child(all);
        }
        let title = plain(q.title.trim());
        // Its own words: they explain, but only what is above will happen.
        let words = (!title.is_empty() && q.command.as_deref() != Some(title.as_str()))
            // Beside what it does, it is only what the agent says about it.
            .then(|| match any {
                true => (format!("It says: {title}"), MUTE),
                false => (title, INK2),
            })
            .map(|(t, ink)| text(t, 13., ink).line_height(ts(19.)));
        let more = plain_lines(&q.detail).map(|t| {
            text(t, 13., MUTE)
                .line_height(ts(19.))
                .id("ask-detail")
                .max_h(px(96.))
                .overflow_y_scroll()
        });
        let vague = (!any && q.detail.trim().is_empty()).then(|| {
            text(
                "It doesn't say more than this. Ask it in the chat if you aren't sure.",
                12.5,
                MUTE,
            )
        });
        let outside = q.outside.then(|| {
            text(
                "Outside of the project's folder, or a hidden file in it.",
                13.,
                AMB,
            )
        });
        Some(
            div()
                .w_full()
                .max_w(crate::looks::chat_width())
                .mx_auto()
                .mb(px(8.))
                .p(px(12.))
                .rounded(rd(12.))
                .border_1()
                .border_color(c(BORDER_HOLD))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(head)
                .when(any, |d| d.child(body))
                .children(words)
                .children(more)
                .children(vague)
                .children(outside)
                .child(self.answers(q, cx)),
        )
    }

    fn answers(&self, q: &Question, cx: &mut Context<Self>) -> Div {
        // Yes first, then no; what the agent didn't explain at the end.
        let mut all: Vec<&Choice> = q.choices.iter().collect();
        all.sort_by_key(|ch| match ch.means {
            Means::Once => 0,
            Means::Always => 1,
            Means::No => 2,
            Means::Never => 3,
            Means::Unclear => 4,
        });
        let mut row = div().flex().flex_wrap().items_center().gap(px(8.));
        for (ix, ch) in all.into_iter().enumerate() {
            let label = says(ch, &q.choices);
            let key = match ch.means {
                Means::Once => self.keys.show("ask.once"),
                Means::Always => self.keys.show("ask.always"),
                Means::No => self.keys.show("ask.no"),
                _ => String::new(),
            };
            let own = plain(&ch.name);
            let mut hint = key;
            if own != label {
                let own = format!("The agent calls it “{own}”");
                hint = match hint.is_empty() {
                    true => own,
                    false => format!("{own} ({hint})"),
                };
            }
            let kind = match ch.means {
                Means::Once => BtnKind::Primary,
                _ => BtnKind::Default,
            };
            let (id, question, choice) = (q.session, q.id.clone(), ch.id.clone());
            row = row.child(
                button_sm(kind)
                    .id(("answer", ix))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.88))
                    .max_w(px(320.))
                    .overflow_hidden()
                    .when(!hint.is_empty(), |d| d.tooltip(tip(hint)))
                    .child(label)
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        v.answer(id, question.clone(), choice.clone(), cx);
                    })),
            );
        }
        // Without a way to say no, there is still a way out.
        let no = |ch: &Choice| matches!(ch.means, Means::No | Means::Never);
        if !q.choices.iter().any(no) {
            let id = q.session;
            row = row.child(
                button_sm(BtnKind::Default)
                    .id("answer-stop")
                    .cursor_pointer()
                    .child("Stop the answer")
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        v.stop_chat(id, cx);
                    })),
            );
        }
        row
    }
}

fn change(e: &FileEdit) -> AnyElement {
    let all = lines(e);
    let more = all.len().saturating_sub(LINES);
    let mut out = div().pb(px(6.)).flex().flex_col().child(
        div()
            .px(px(12.))
            .pt(px(8.))
            .pb(px(6.))
            .flex()
            .items_baseline()
            .gap(px(8.))
            .child(mono_text(plain(&e.path), 13., INK))
            .when(e.old.is_none(), |d| d.child(text("new file", 12.5, GOOD))),
    );
    for (sign, l) in all.into_iter().take(LINES) {
        let (fg, bg) = match sign {
            '+' => (INK2, Some(GOODB)),
            '-' => (INK2, Some(REDB)),
            '…' => (DIM, None),
            _ => (MUTE, None),
        };
        out = out.child(
            div()
                .px(px(12.))
                .flex()
                .gap(px(8.))
                .when_some(bg, |d, bg| d.bg(c(bg)))
                .child(
                    mono_text(sign.to_string(), 12.5, DIM)
                        .w(px(10.))
                        .flex_none(),
                )
                .child(
                    mono_text(l, 12.5, fg)
                        .flex_1()
                        .min_w_0()
                        .line_height(ts(19.)),
                ),
        );
    }
    let rest = match (more, e.cut) {
        (0, false) => None,
        (0, true) => Some("The file is longer. The rest isn't shown here.".to_string()),
        (n, _) => Some(format!("{n} more lines aren't shown here.")),
    };
    out.children(rest.map(|t| text(t, 12.5, AMB).px(px(12.)).pt(px(6.))))
        .into_any_element()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn choice(id: &str, name: &str, means: Means) -> Choice {
        Choice {
            id: id.into(),
            name: name.into(),
            means,
        }
    }

    #[test]
    fn buttons_say_what_they_do() {
        let all = [
            choice("a", "Yes, always", Means::Always),
            choice("b", "Yes", Means::Once),
            choice("c", "No", Means::No),
            choice("d", "Perhaps", Means::Unclear),
        ];
        let said: Vec<String> = all.iter().map(|ch| says(ch, &all)).collect();
        assert_eq!(
            said,
            [
                "Allow for this chat",
                "Allow once",
                "Don't allow",
                "Perhaps"
            ]
        );
        let two = [
            choice("a", "Always npm", Means::Always),
            choice("b", "Always all", Means::Always),
        ];
        assert_eq!(says(&two[0], &two), "Always npm");
    }

    #[test]
    fn nothing_hides_in_a_command() {
        // A letter that turns the text around, and an escape sequence.
        assert_eq!(plain("rm \u{202e}x\u{1b}[8m"), "rm \u{fffd}x\u{fffd}[8m");
        assert_eq!(plain("grüß 日本"), "grüß 日本");
    }

    #[test]
    fn a_change_is_shown_as_lines() {
        let e = FileEdit {
            path: "a".into(),
            old: Some("1\n2\n3\n4\n5\n6\n7\n8\n9".into()),
            new: "1\n2\n3\n4\n5\nsix\n7\n8\n9\n10".into(),
            cut: false,
        };
        let got: Vec<String> = lines(&e).iter().map(|(s, l)| format!("{s}{l}")).collect();
        assert_eq!(
            got,
            [
                "…2 lines as they were",
                " 3",
                " 4",
                " 5",
                "-6",
                "+six",
                " 7",
                " 8",
                " 9",
                "+10"
            ]
        );
        let new = FileEdit {
            old: None,
            new: "a\nb".into(),
            ..e.clone()
        };
        assert!(lines(&new).iter().all(|l| l.0 == '+'));
        let gone = FileEdit {
            old: Some("a\nb".into()),
            new: String::new(),
            ..e
        };
        assert_eq!(lines(&gone).len(), 2);
    }
}
