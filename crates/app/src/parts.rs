//! The window in parts: the bar, the sidebar, each pane and so on are views of
//! their own, drawn anew only when they have news. `MainView` holds the state
//! of them all and lays them out; that much runs for every frame.
//!
//! `cx.notify()` in `MainView` draws every part again, so code that changes
//! something needs to know nothing of parts. What happens many times a second
//! says which one it is about: `redraw`.
//!
//! GPUI draws everything inside a view it draws again, also views that have no
//! news. So parts lie beside each other and never in one another.

use gpui::{
    AnyElement, App, AppContext, Context, Empty, Entity, EntityId, IntoElement, ParentElement,
    Render, StyleRefinement, Styled, WeakEntity, Window, div,
};
use mellifer_ui::fx;

use crate::view::MainView;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// The title bar, or the bar over the page where there is none.
    Bar,
    /// What is open, over its page.
    Top,
    Rail,
    Sidebar,
    /// Any page but the session's.
    Page,
    Inspector,
    Status,
    /// The tabs of a pane.
    Strip(u64),
    /// What a pane shows, but for the message box.
    Pane(u64),
    /// The message box of a pane. Words of an answer don't change it.
    Message(u64),
    /// What floats over all of it: sheets, menus, toasts.
    Over,
}

pub struct Part {
    main: WeakEntity<MainView>,
    what: What,
    #[cfg(test)]
    pub drawn: usize,
}

impl Render for Part {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.drawn += 1;
        }
        let what = self.what;
        let body = self
            .main
            .update(cx, |v, cx| v.render_part(what, window, cx))
            .unwrap_or_else(|_| Empty.into_any_element());
        div().size_full().flex().child(fx::part()).child(body)
    }
}

#[derive(Default)]
pub struct Parts {
    all: Vec<(What, Entity<Part>)>,
    /// Those in the frame being laid out, in the order they are drawn.
    shown: Vec<What>,
}

impl MainView {
    /// The part, laid out at `style`. It needs a size that doesn't come from
    /// what is in it.
    pub(crate) fn part(
        &mut self,
        what: What,
        style: StyleRefinement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.parts.shown.push(what);
        let known = self.parts.all.iter().find(|(w, _)| *w == what);
        let part = known.map(|(_, p)| p.clone()).unwrap_or_else(|| {
            let main = cx.weak_entity();
            let part = cx.new(|_| Part {
                main,
                what,
                #[cfg(test)]
                drawn: 0,
            });
            self.parts.all.push((what, part.clone()));
            part
        });
        part.cached(style).into_any_element()
    }

    /// A frame is about to be laid out.
    pub(crate) fn begin_parts(&mut self) {
        self.parts.shown.clear();
    }

    /// It is laid out: forget the parts it doesn't have.
    pub(crate) fn end_parts(&mut self, cx: &mut Context<Self>) {
        let Parts { all, shown } = &mut self.parts;
        all.retain(|(w, _)| shown.contains(w));
        let at = |w: &What| all.iter().find(|(a, _)| a == w).map(|(_, p)| p.entity_id());
        let mut views: Vec<EntityId> = vec![cx.entity_id()];
        views.extend(shown.iter().filter_map(at));
        fx::begin(self.overlay_open(), &views);
    }

    /// Draw the parts `which` accepts in the next frame.
    pub(crate) fn redraw(&self, which: impl Fn(What) -> bool, cx: &mut App) {
        for (what, part) in &self.parts.all {
            if which(*what) {
                cx.notify(part.entity_id());
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn drawn(&self, what: What, cx: &App) -> usize {
        let all = self.parts.all.iter();
        let mut all = all.filter(|(w, _)| *w == what);
        all.next().map_or(0, |(_, p)| p.read(cx).drawn)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    /// Not all of it draws in the test window, whose letters have no shape.
    #[gpui::test]
    fn news_of_one_pane_draws_only_that_pane(cx: &mut TestAppContext) {
        cx.update(crate::components);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut v = MainView::new(crate::live::Backend::demo(), window, cx);
            v.start_split(1, window, cx);
            v
        });
        let panes = view.read_with(cx, |v, _| v.panes_on_screen());
        assert_eq!(panes.len(), 2);
        let parts = [
            What::Pane(panes[0]),
            What::Pane(panes[1]),
            What::Message(panes[0]),
            What::Strip(panes[0]),
            What::Bar,
            What::Sidebar,
            What::Status,
            What::Over,
        ];
        let drawn = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            view.read_with(cx, |v, cx| parts.map(|p| v.drawn(p, cx)))
        };
        let was = drawn(cx);
        assert!(was.iter().all(|n| *n > 0), "{was:?}");
        view.update(cx, |v, cx| v.redraw(|w| w == parts[0], cx));
        let mut want = was;
        want[0] += 1;
        assert_eq!(drawn(cx), want);
        // What says no more than that something changed draws everything.
        view.update(cx, |_, cx| cx.notify());
        assert_eq!(drawn(cx), want.map(|n| n + 1));
    }
}
