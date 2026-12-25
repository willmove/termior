//! Termior button roles and sizing, rendered by GPUI Kit.
use crate::{
    icon::Icon,
    tokens::{font_size, height, radius},
};
use gpui::component::{
    button::{Button, ButtonVariants},
    Sizable,
};
use gpui::{prelude::*, px, AnyView, App, SharedString};
use termior_theme::ResolvedPalette;

/// 统一按钮语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// 强调操作（发送、应用）：accent 实底。
    Primary,
    /// 常规操作：浅底 + 边框。
    Subtle,
    /// 无底色，悬浮才显示背景（工具栏图标类）。
    Ghost,
    /// 成功/确认语义（status[1]）。
    Success,
    /// 危险操作（status[3]）。
    Danger,
}

fn identified_button(id: impl Into<gpui::ElementId>) -> Button {
    let id = id.into();
    let accessibility_id = match &id {
        gpui::ElementId::Name(name) => Some(name.clone()),
        gpui::ElementId::NamedInteger(name, index) => {
            Some(SharedString::from(format!("{name}-{index}")))
        }
        gpui::ElementId::Integer(index) => Some(SharedString::from(format!("button-{index}"))),
        _ => None,
    };
    Button::new(id).when_some(accessibility_id, |button, id| button.accessibility_id(id))
}

pub fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    _palette: &ResolvedPalette,
) -> Button {
    let button = identified_button(id)
        .label(label)
        .small()
        .h(px(height::REGULAR))
        .flex_shrink_0()
        .rounded(px(radius::MD))
        .text_size(px(font_size::BODY))
        .cursor_pointer();
    match kind {
        ButtonKind::Primary => button.primary(),
        ButtonKind::Success => button.success(),
        ButtonKind::Danger => button.danger(),
        ButtonKind::Subtle => button,
        ButtonKind::Ghost => button.ghost(),
    }
}

pub fn icon_button(
    id: impl Into<gpui::ElementId>,
    glyph: Icon,
    label: impl Into<SharedString>,
    _palette: &ResolvedPalette,
) -> Button {
    let label = label.into();
    identified_button(id)
        .ghost()
        .accessibility_label(label.clone())
        .tooltip(label)
        .icon(gpui::component::Icon::default().path(glyph.path()))
        .with_size(px(height::COMPACT))
        .min_w(px(height::REGULAR))
        .h(px(height::REGULAR))
        .flex_shrink_0()
        .rounded(px(radius::MD))
        .cursor_pointer()
}

/// Adapter for custom anchors that use GPUI's view-based tooltip API.
pub struct Tooltip;
impl Tooltip {
    pub fn view(label: impl Into<SharedString>, _: &ResolvedPalette, cx: &mut App) -> AnyView {
        let label = label.into();
        cx.new(|_| gpui::component::tooltip::Tooltip::new(label))
            .into()
    }
}
