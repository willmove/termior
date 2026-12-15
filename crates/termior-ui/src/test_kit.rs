//! Test views under Kit's Root, the way application windows are mounted.
//!
//! GPUI resolves key bindings before raw `key_down` handlers, and Kit's Root
//! binds Tab, Shift-Tab and the platform copy chord for the whole window. A
//! test that calls a view's key handler directly cannot notice that the view
//! never receives a key, so views that read keys themselves are driven through
//! `VisualTestContext::simulate_keystrokes` here. The sibling tab stop stands
//! in for the controls Root's traversal would move focus to.

use gpui::{
    div, px, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, TestAppContext, VisualTestContext, Window,
};

struct KitHost<V: 'static> {
    view: Entity<V>,
    other: FocusHandle,
}

impl<V: Render> Render for KitHost<V> {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.view.clone()).child(
            div()
                .id("kit-root-sibling")
                .track_focus(&self.other)
                .size(px(10.)),
        )
    }
}

/// Builds a view under Kit's Root in a new window, with Kit initialized.
/// Returns the view, the sibling tab stop and the window's context.
pub(crate) fn in_kit_root<V: Render + 'static>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
) -> (Entity<V>, FocusHandle, &mut VisualTestContext) {
    cx.update(termior_ui_kit::init);
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let host = cx.new(|cx| KitHost {
            view: cx.new(|cx| build(window, cx)),
            other: cx.focus_handle().tab_stop(true),
        });
        gpui::base::Root::new(host, window, cx)
    });
    let (view, other) = cx.update(|window, cx| {
        let host = window
            .root::<gpui::base::Root>()
            .flatten()
            .unwrap()
            .read(cx)
            .view()
            .clone()
            .downcast::<KitHost<V>>()
            .unwrap();
        (host.read(cx).view.clone(), host.read(cx).other.clone())
    });
    (view, other, cx)
}
