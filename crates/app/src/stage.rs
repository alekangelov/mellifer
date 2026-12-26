//! The window's root: the app, and over it the layer that draws what moves.
//! The app is replayed while only the layer has news, so an effect costs
//! what the effect costs and not the whole window.

use gpui::{
    AnyView, AppContext, Context, Entity, IntoElement, ParentElement, Render, StyleRefinement,
    Styled, Window, div,
};
use mellifer_ui::fx::Layer;

use crate::view::MainView;

pub struct Stage {
    app: Entity<MainView>,
    layer: Entity<Layer>,
}

impl Stage {
    pub fn new(app: Entity<MainView>, cx: &mut Context<Self>) -> Stage {
        Stage {
            app,
            layer: cx.new(|_| Layer::default()),
        }
    }
}

impl Render for Stage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let app = AnyView::from(self.app.clone());
        div()
            .relative()
            .size_full()
            .child(app.cached(StyleRefinement::default().size_full()))
            .child(self.layer.clone())
    }
}
