//! Reserved scrollbar gutter keeps the content width stable during layout.
use gpui::{component::scroll::Scrollbar, div, prelude::*, px, ScrollHandle, Stateful};

pub fn scrollbar(id: &'static str, scroll: &ScrollHandle) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .relative()
        .w(px(crate::tokens::space::LG))
        .h_full()
        .flex_shrink_0()
        .child(Scrollbar::vertical(scroll))
}
