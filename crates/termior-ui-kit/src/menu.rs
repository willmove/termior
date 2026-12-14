//! 弹出菜单 chrome。
//!
//! 定位仍由调用方用 `anchored()` 负责；这里只统一面板与菜单项的外观，
//! 避免三个菜单各写一套 `p_1 / rounded_md / shadow_md`。

use crate::{
    theme::{border, color},
    tokens::{font_size, radius, space},
};
use gpui::{div, prelude::*, px, Div, SharedString};
use termior_theme::ResolvedPalette;

/// 菜单面板外壳。调用方自行 `.children(...)` 填入菜单项。
pub fn menu_panel(p: &ResolvedPalette) -> Div {
    div()
        .occlude()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .p(px(space::XS))
        .rounded(px(radius::MD))
        .border_1()
        .border_color(border(p))
        .bg(color(p.overlay))
        .shadow_md()
}

/// 菜单的可交互行，禁用时由 Kit 同时阻止指针和键盘触发。
pub fn menu_item(
    id: impl Into<gpui::ElementId>,
    p: &ResolvedPalette,
    selected: bool,
    enabled: bool,
) -> gpui::component::list::ListItem {
    gpui::component::list::ListItem::new(id)
        .disabled(!enabled)
        .selected(selected)
        .text_color(color(p.foreground))
        .text_size(px(font_size::BODY))
        .px(px(space::MD))
        .py(px(space::XS))
}

/// 菜单内部分隔线。
pub fn menu_separator(p: &ResolvedPalette) -> Div {
    div()
        .my(px(space::XS))
        .child(gpui::component::separator::Separator::horizontal().color(border(p)))
}

/// 禁用态提示行（不可点击）。
pub fn menu_hint(label: impl Into<SharedString>, p: &ResolvedPalette) -> Div {
    div()
        .px(px(space::MD))
        .py(px(space::XS))
        .mb(px(space::XS))
        .text_size(px(font_size::BODY))
        .opacity(0.65)
        .text_color(crate::theme::muted(p))
        .child(gpui::component::label::Label::new(label))
}
