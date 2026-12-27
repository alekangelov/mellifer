//! The window's root: the app, and over it the layer that draws what moves.
//! The parts of the app are replayed while only the layer has news (parts.rs),
//! so an effect costs what the effect costs and not the whole window.

use gpui::{AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div};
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
        div()
            .relative()
            .size_full()
            .child(self.app.clone())
            .child(self.layer.clone())
    }
}
