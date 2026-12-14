//! 空状态。

use crate::{
    icon::{icon, Icon},
    theme::{color, muted},
    tokens::{font_size, icon_size, space},
};
use gpui::component::{
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle},
    label::Label,
};
use gpui::{prelude::*, px, IntoElement, SharedString};
use termior_theme::ResolvedPalette;

/// 居中空状态：可选图标、一句说明、可选次要说明，以及可选操作区（由调用方 `.child` 追加）。
pub fn empty_state(p: &ResolvedPalette) -> Empty {
    Empty::new()
        .size_full()
        .gap(px(space::LG))
        .text_color(color(p.foreground))
}

/// 带图标与主文案的空状态主体。操作按钮由调用方继续 `.child(...)`。
pub fn empty_state_message(
    glyph: Icon,
    title: impl Into<SharedString>,
    detail: Option<SharedString>,
    p: &ResolvedPalette,
) -> Empty {
    let header = EmptyHeader::new()
        .media(EmptyMedia::new().child(icon(glyph, icon_size::LG, muted(p))))
        .title(
            EmptyTitle::new()
                .text_size(px(font_size::EMPHASIS))
                .child(title.into()),
        );
    let header = match detail {
        Some(text) => header.description(
            EmptyDescription::new()
                .text_size(px(font_size::BODY))
                .text_color(muted(p))
                .child(text),
        ),
        None => header,
    };
    empty_state(p).header(header)
}

/// 侧栏内的低调空提示（左对齐、不占满屏）。
pub fn empty_hint(label: impl Into<SharedString>, p: &ResolvedPalette) -> impl IntoElement {
    Label::new(label)
        .p(px(space::MD))
        .text_size(px(font_size::BODY))
        .text_color(muted(p))
}
