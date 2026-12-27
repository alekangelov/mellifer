//! How the conversation moves: messages rise in as they arrive, the feed
//! glides to what is new, and the comb around the message box shows what the
//! agent does. The effects themselves are in `mellifer_ui::{motion, fx}`; what
//! they show comes from `moods`.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, ParentElement, Pixels, SharedString, Styled,
    Window, div, linear_color_stop, linear_gradient, point,
};
use mellifer_ui::fx::{Mood, Scene};
use mellifer_ui::{ca, color::*, dn, fx, glass, motion, px, rd, text, zoom};

use crate::model::{FeedItem, ToolState};
use crate::moods;
use crate::pages::Page;
use crate::parts::What;
use crate::view::MainView;

/// Milliseconds between things that arrive together.
const STAGGER: u64 = 45;
/// Closer to the end than this, the feed follows what arrives.
pub const NEAR: f32 = 60.;
/// How far the comb goes above the message box.
const COMB: f32 = 104.;
/// How far above the box the feed starts to blur: behind the comb, about six
/// lines, and when there is no comb.
const BAND: f32 = 160.;
const EDGE: f32 = 96.;
/// How soft words are when they reach the box: smudges of their colour.
const HAZE: f32 = 10.;
/// How much darker they get on the way there. The blur does most of it.
const SHADE: [f32; 6] = [0., 0.02, 0.06, 0.12, 0.18, 0.24];
/// The message box, until it was on screen once.
pub(crate) const BOX: Pixels = gpui::px(102.);
/// The comb keeps its room for this long after the work, for its last wave.
const REST: Duration = Duration::from_millis(1250);
/// So long at most does an ending wait for the feed to say how it was.
const HOLD: Duration = Duration::from_millis(900);
/// Helpers listed under the working line.
const HELPERS: usize = 5;

/// Of one pane.
#[derive(Default)]
pub struct State {
    /// What the feed was drawn for: selection, tab, page, and whether the
    /// session had been read. Anything else is another feed.
    of: Option<(Option<String>, usize, Page, bool)>,
    /// Items the feed opened with; they don't rise one by one.
    base: usize,
    /// How long each item after those waits before it rises.
    delays: Vec<u64>,
    /// What the message box moves for.
    scene: Scene,
    /// When it ended, while the feed doesn't say how.
    ended: Option<Instant>,
    /// What the working line says; its last words stay while it closes.
    said: SharedString,
    /// 0..=1: how open the working line is, and the comb's room under the feed.
    line: f32,
    room: f32,
    /// The work ended: until then the comb keeps its room.
    rest: Option<Instant>,
    /// Helpers listed.
    helpers: usize,
    last: Option<Instant>,
    /// Gliding to the end of the feed: where the last step put it.
    glide: Option<Glide>,
}

struct Glide {
    y: f32,
    /// When it last had somewhere to go.
    moved: Instant,
}

impl State {
    /// Note what the feed holds now, so what is new can rise.
    fn see(&mut self, len: usize) {
        self.base = self.base.min(len);
        self.delays.truncate(len - self.base);
        let new = len - self.base - self.delays.len();
        for i in 0..new as u64 {
            self.delays.push(i.min(6) * STAGGER);
        }
    }

    /// Its agent is busy: news of it comes many times a second.
    pub fn works(&self) -> bool {
        self.scene.mood.is_work()
    }

    /// The comb's room is on its way to open or closed.
    pub fn opening(&self) -> bool {
        self.room > 0. && self.room < 1.
    }

    /// When its pane was drawn last.
    pub fn drawn(&self) -> Option<Instant> {
        self.last
    }

    pub fn drawn_lately(&self) -> bool {
        self.last.is_some_and(|at| at.elapsed() < TURN)
    }

    pub fn gliding(&self) -> bool {
        self.glide.is_some()
    }
}

/// How long a pane waits for its turn when many are written in. The words
/// that light up in it (`TextView::stream_fade`) are drawn a bit more often.
const TURN: Duration = Duration::from_millis(45);

impl MainView {
    /// Before each frame, for the loaded pane.
    pub(crate) fn settle_motion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let still = self.pages.settings.reduce_motion();
        motion::set_still(still);
        cx.set_reduce_motion(still);

        let pane = self.pane_id();
        let here = move |w| w == What::Pane(pane) || w == What::Message(pane);
        let now = Instant::now();
        let dt = self
            .motion
            .last
            .replace(now)
            .map_or(0., |l| (now - l).as_secs_f32().min(0.1));
        let len = self.model.session.as_ref().map_or(0, |s| s.feed.len());
        let mut scene = self.model.scene();
        // How it ended is not known before the feed says so.
        let ending = matches!(scene.mood, Mood::Done | Mood::Stopped)
            && self.motion.scene.mood.moves()
            && self
                .motion
                .of
                .as_ref()
                .is_some_and(|o| o.0 == self.model.selected)
            && self.model.cut().is_none()
            && self
                .model
                .selected
                .as_deref()
                .is_some_and(|k| k.starts_with("chat:"));
        if !ending {
            self.motion.ended = None;
        } else if self.motion.ended.is_none() {
            self.motion.ended = Some(now);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HOLD).await;
                this.update(cx, |v, cx| v.redraw(here, cx)).ok();
            })
            .detach();
        }
        if self.motion.ended.is_some_and(|at| now - at < HOLD) {
            scene = self.motion.scene.clone();
        }
        let busy = scene.mood.moves();
        // A card in the feed says already what needs the user.
        let speaks = busy && scene.mood != Mood::Needs;
        if speaks {
            self.motion.said = self.doing().into();
        }
        let helpers = self.model.errands().len();
        let of = Some((
            self.model.selected.clone(),
            self.tab,
            self.page,
            self.model.session.is_some(),
        ));
        let m = &mut self.motion;
        if m.of != of {
            m.of = of;
            m.base = len;
            m.delays.clear();
            m.rest = None;
            m.glide = None;
            m.line = if speaks { 1. } else { 0. };
            m.room = if busy { 1. } else { 0. };
        } else if m.scene.mood.moves() && !busy && !still {
            m.rest = Some(now + REST);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REST).await;
                this.update(cx, |v, cx| v.redraw(here, cx)).ok();
            })
            .detach();
        }
        if busy || m.rest.is_some_and(|at| at <= now) {
            m.rest = None;
        }
        let room = (busy || m.rest.is_some()) && fx::strength() > 0;
        let grew = helpers > m.helpers;
        m.scene = scene;
        m.helpers = helpers;
        let mut moving = false;
        for (at, on, rate) in [(&mut m.line, speaks, 7.), (&mut m.room, room, 6.)] {
            let to = if on { 1. } else { 0. };
            if *at == to {
                continue;
            }
            *at = motion::approach(*at, to, rate, dt);
            if still || (*at - to).abs() < 0.01 {
                *at = to;
            }
            moving = true;
        }
        if moving {
            window.request_animation_frame();
        }
        // The end of the feed moves up for them: keep it in sight.
        if ((moving && busy) || grew) && self.feed_below() < NEAR {
            self.glide_to_end();
        }
        self.motion.see(len);
        self.glide(dt, now, window);
    }

    /// How much of the feed is below what is on screen.
    pub(crate) fn feed_below(&self) -> f32 {
        f32::from(self.feed_scroll.max_offset().y + self.feed_scroll.offset().y)
    }

    /// Scroll smoothly to the end of the feed.
    pub(crate) fn glide_to_end(&mut self) {
        // Each step draws the whole pane again: too dear for many at once.
        if motion::still() || self.writing > 2 {
            self.motion.glide = None;
            self.feed_scroll.scroll_to_bottom();
            return;
        }
        let y = f32::from(self.feed_scroll.offset().y);
        let moved = Instant::now();
        match &mut self.motion.glide {
            Some(g) => g.moved = moved,
            None => self.motion.glide = Some(Glide { y, moved }),
        }
    }

    /// With many chats written in, nothing glides: stay at the end in the same
    /// frame the words arrive in, so it takes no second one (`keep_end`).
    pub(crate) fn hold_end(&mut self) {
        if self.writing > 2 && self.feed_below() < 1. {
            self.feed_scroll.scroll_to_bottom();
        }
    }

    fn glide(&mut self, dt: f32, now: Instant, window: &Window) {
        let Some(g) = &mut self.motion.glide else {
            return;
        };
        let at = self.feed_scroll.offset();
        let y = f32::from(at.y);
        let end = -f32::from(self.feed_scroll.max_offset().y);
        // The user took the wheel, up. Further down it can be `keep_end` too.
        let theirs = y > g.y + 1.5;
        // What just arrived is measured by the frame being drawn, so wait a
        // little at the end before stopping.
        let settled = now - g.moved > Duration::from_millis(200);
        if theirs || (settled && y <= end + 0.5) {
            self.motion.glide = None;
            return;
        }
        if y > end + 0.5 {
            g.moved = now;
        }
        let mut next = motion::approach(y, end, 13., dt);
        if (next - end).abs() < 0.5 {
            next = end;
        }
        g.y = next;
        self.feed_scroll.glide_to(point(at.x, gpui::px(next)));
        window.request_animation_frame();
    }

    /// Item `ix` of the feed, rising in if it arrived while the feed was open.
    pub(crate) fn arrive(&self, key: &str, ix: usize, el: AnyElement) -> AnyElement {
        let m = &self.motion;
        match ix.checked_sub(m.base).and_then(|n| m.delays.get(n)) {
            Some(delay) => {
                let id = SharedString::from(format!("in:{}:{key}:{ix}", self.pane_id()));
                motion::rise(div().child(el), id, *delay, 14.).into_any_element()
            }
            None => el,
        }
    }

    /// The same for one message box as long as it shows one session.
    fn motion_id(&self) -> (usize, String) {
        let key = self.model.selected.clone();
        (self.pane_id() as usize, key.unwrap_or_default())
    }

    /// What the agent does right now, and each helper it has at work, at the
    /// end of the feed. It opens and closes slowly, so the feed doesn't jump.
    pub(crate) fn working_line(&self) -> Option<Div> {
        let m = &self.motion;
        let k = m.line;
        if k <= 0. || !self.pages.settings.show_working() {
            return None;
        }
        let id = self.motion_id();
        let n = m.scene.bees.len();
        // Its last movement stays while it closes.
        let mood = match m.scene.mood {
            mood if mood.moves() => mood,
            _ => Mood::Done,
        };
        let since = self.model.session.as_ref().and_then(|s| s.since);
        let line = div()
            .mt(px(14. * k))
            .h(px(28. * k))
            .overflow_hidden()
            .opacity(k)
            .flex()
            .items_center()
            .gap(px(11.))
            .pl(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .child(fx::comb(&id, mood, n, 22., k))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .child(fx::shimmer(&id, m.said.clone(), 14.)),
            )
            .children(
                since
                    .filter(|_| k >= 1.)
                    .map(|at| fx::since(&id, at, 13., DIM)),
            );
        let all = self.model.errands();
        let more = all.len().saturating_sub(HELPERS);
        let rows = all.into_iter().take(HELPERS).map(|e| {
            let row = div()
                .h(dn(24.))
                .pl(px(20.))
                .pr(px(16.))
                .flex()
                .items_center()
                .gap(px(17.))
                .child(fx::mark((&id, e.key), e.look.0, e.look.1, 10.))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(text(e.title, 13., INK2).flex_none())
                        .children(e.what.map(|w| {
                            text(w, 13., DIM)
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                        })),
                );
            let el = SharedString::from(format!("helper:{}:{}", id.0, e.key));
            motion::rise(row, el, 180, 6.)
        });
        Some(
            div()
                .child(line)
                .children(rows)
                .children((more > 0).then(|| {
                    text(format!("{more} more"), 13., DIM)
                        .h(dn(24.))
                        .pl(px(47.))
                })),
        )
    }

    /// What it does, as reported; else the tool call that is open; else just
    /// that it works.
    fn doing(&self) -> String {
        let who = self.agent_here();
        let s = self.model.session.as_ref();
        let key = self.model.selected.as_deref().unwrap_or_default();
        let now = s
            .and_then(|s| s.now.as_ref())
            .or_else(|| self.model.now(key));
        let bees = self.model.errands().len();
        now.and_then(|n| moods::sentence(n, who))
            .or_else(|| (bees > 1).then(|| format!("{bees} agents at work")))
            .or_else(|| activity(s.map_or(&[][..], |s| &s.feed)))
            .unwrap_or_else(|| format!("{who} is working"))
    }

    /// The agent on screen, by name.
    fn agent_here(&self) -> &'static str {
        if let Some((_, Some(s))) = self.model.cur_project() {
            return crate::projects::agent_label(s.kind);
        }
        match self.model.cur_run() {
            Some((_, _, r)) => crate::live::agent_name(r.agent),
            None => "Claude",
        }
    }

    /// Below the feed's last line: the message box, which stands over the feed's
    /// end, and enough of the haze above it that the line stays sharp.
    pub(crate) fn feed_end(&self) -> Pixels {
        px(self.haze() * 0.8) + self.under_box()
    }

    /// How much of the feed lies under the message box.
    fn under_box(&self) -> Pixels {
        let tall = self.box_tall.borrow().get(&self.pane_id()).copied();
        match self.has_box() {
            true => tall.unwrap_or(BOX),
            false => px(0.),
        }
    }

    /// How far above the message box the feed starts to blur.
    fn haze(&self) -> f32 {
        EDGE + (BAND - EDGE) * self.motion.room
    }

    /// Where something that floats over the feed's end stands: above the haze,
    /// which would blur it.
    pub(crate) fn above_comb(&self) -> Pixels {
        px(self.haze() + 4.) + self.under_box()
    }

    /// The comb around the message box, for a `relative` parent of the box.
    /// What is written behind it and the box gets softer line by line on its
    /// way down, and a little darker.
    pub(crate) fn comb_around(&self) -> Vec<AnyElement> {
        let high = self.haze();
        let part = high / (SHADE.len() - 1) as f32;
        let dark = SHADE[SHADE.len() - 1];
        let wide = |d: gpui::Div| d.absolute().left_0().right_0();
        let mut all = vec![
            glass::fade(px(HAZE), px(high))
                .left_0()
                .right_0()
                .top(px(-high))
                .bottom_0()
                .into_any_element(),
            wide(div())
                .top_0()
                .bottom_0()
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(ca(PAN, dark), 0.),
                    linear_color_stop(ca(PAN, 0.55), 1.),
                ))
                .into_any_element(),
        ];
        all.extend(SHADE.windows(2).enumerate().map(|(i, a)| {
            wide(div())
                .top(px(part * i as f32 - high))
                .h(px(part))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(ca(PAN, a[0]), 0.),
                    linear_color_stop(ca(PAN, a[1]), 1.),
                ))
                .into_any_element()
        }));
        if fx::strength() == 0 {
            return all;
        }
        let stage = fx::stage(self.motion_id(), self.motion.scene.clone())
            .left_0()
            .right_0()
            .bottom_0()
            .top(px(-COMB));
        all.push(stage.into_any_element());
        all
    }

    /// The ground of the message box. While there is light behind, it is dark
    /// glass that lets a little of it through.
    pub(crate) fn box_ground(&self) -> gpui::Rgba {
        ca(RAI, 0.88 - 0.2 * self.motion.room)
    }

    /// The light on the message box's edge, for a `relative` parent of its size.
    pub(crate) fn box_edge(&self) -> Option<impl IntoElement + use<>> {
        let round = f32::from(rd(12.)) / zoom();
        (fx::strength() > 0).then(|| fx::edge(self.motion_id(), round))
    }
}

/// "Bash cargo test", for the last tool call without a result.
fn activity(feed: &[FeedItem]) -> Option<String> {
    const MOST: usize = 72;
    feed.iter().rev().find_map(|it| match it {
        FeedItem::Tool {
            state: ToolState::Running,
            name,
            target,
            ..
        } => {
            let s = format!("{name} {target}");
            let s = s.trim();
            Some(match s.char_indices().nth(MOST) {
                Some((at, _)) => format!("{}…", &s[..at]),
                None => s.to_string(),
            })
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_working_line_says_what_is_open() {
        let tool = |state, target: &str| FeedItem::Tool {
            state,
            name: "Bash".into(),
            target: target.into(),
            meta: "".into(),
        };
        assert_eq!(activity(&[tool(ToolState::Ok, "ls")]), None);
        let feed = [
            tool(ToolState::Running, "cargo test"),
            tool(ToolState::Ok, "ls"),
        ];
        assert_eq!(activity(&feed).as_deref(), Some("Bash cargo test"));
        let long = activity(&[tool(ToolState::Running, &"é".repeat(200))]).unwrap();
        assert_eq!(long.chars().count(), 73);
    }

    #[test]
    fn only_what_arrives_later_rises() {
        let mut m = State {
            base: 5,
            ..State::default()
        };
        m.see(5);
        assert!(m.delays.is_empty());
        m.see(6);
        m.see(9);
        // One by itself, then three together.
        assert_eq!(m.delays, [0, 0, STAGGER, 2 * STAGGER]);
        m.see(9);
        assert_eq!(m.delays.len(), 4);
        // A shorter feed is followed too.
        m.see(3);
        assert_eq!((m.base, m.delays.len()), (3, 0));
        m.see(4);
        assert_eq!(m.delays, [0]);
    }
}
