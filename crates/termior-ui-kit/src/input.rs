//! SSH 密码、口令及认证应答的输入框外观。
//!
//! 普通表单使用 Kit Input。敏感字段由 SSH 视图保存可擦除的缓冲区，
//! 这里只接收外观参数，调用方将掩码和光标绘制在子元素中。

use crate::{
    theme::{border, color},
    tokens::{font_size, radius, space},
};
use gpui::{div, prelude::*, px, Div};
use termior_theme::ResolvedPalette;

/// 单行输入框外壳。
///
/// `focused` 为真时边框切到 accent；否则用通用分隔线色。
pub fn input_field(p: &ResolvedPalette, focused: bool) -> Div {
    div()
        .px(px(space::LG))
        .py(px(space::MD))
        .rounded(px(radius::MD))
        .border_1()
        .border_color(if focused { color(p.accent) } else { border(p) })
        .bg(color(p.elevated))
        .text_size(px(font_size::BODY))
        .text_color(color(p.foreground))
        .cursor_text()
}
