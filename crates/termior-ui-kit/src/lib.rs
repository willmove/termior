//! Termior 的界面基础层：布局/搜索契约，以及（在 `gpui-kit` feature 下）设计
//! token、主题映射与共享控件。
//!
//! 视图层不直接书写间距、圆角、字号与颜色字面量——那些只从这里取。

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

mod layout;
mod search;
pub mod tokens;

pub use layout::{LayoutError, LayoutNode, PaneExtent, PaneId, PaneLayout, SplitDirection};
pub use search::{SearchOptions, SearchOverlay};

#[cfg(feature = "gpui-kit")]
pub use gpui as kit;
#[cfg(feature = "gpui-kit")]
mod controls;
#[cfg(feature = "gpui-kit")]
mod empty_state;
#[cfg(feature = "gpui-kit")]
mod icon;
#[cfg(feature = "gpui-kit")]
mod input;
#[cfg(feature = "gpui-kit")]
mod list;
#[cfg(feature = "gpui-kit")]
mod menu;
#[cfg(feature = "gpui-kit")]
mod scroll;
#[cfg(feature = "gpui-kit")]
pub mod theme;

#[cfg(feature = "gpui-kit")]
pub use controls::{button, icon_button, ButtonKind, Tooltip};
#[cfg(feature = "gpui-kit")]
pub use empty_state::{empty_hint, empty_state, empty_state_message};
#[cfg(feature = "gpui-kit")]
pub use icon::{icon, Icon, IconAssets};
#[cfg(feature = "gpui-kit")]
pub use input::input_field;
#[cfg(feature = "gpui-kit")]
pub use list::{list_row, list_row_meta};
#[cfg(feature = "gpui-kit")]
pub use menu::{menu_hint, menu_item, menu_panel, menu_separator};
#[cfg(feature = "gpui-kit")]
pub use scroll::scrollbar;

/// Initialize the component globals once per App (including isolated test apps).
#[cfg(feature = "gpui-kit")]
pub fn init(cx: &mut gpui::App) {
    if !cx.has_global::<gpui::component::Theme>() {
        gpui::init(cx);
    }
    gpui::component::set_locale(termior_i18n::current_locale());
}

/// Bootstrap with the known, measured terminal font. On Windows asking
/// DirectWrite about a deliberately absent family makes it reload the system
/// collection, including for each unavailable fallback. Kit accepts an
/// application-supplied Theme, so share our resolved font instead.
#[cfg(feature = "gpui-kit")]
pub fn init_with_monospace(cx: &mut gpui::App, family: gpui::SharedString) {
    use gpui::component::{Theme, ThemeMode, ThemeRegistry};
    if cx.has_global::<Theme>() || family.is_empty() || family == "monospace" {
        init(cx);
        return;
    }
    let mut theme = Theme::default();
    theme.mono_font_family = family;
    cx.set_global(theme);
    gpui::init(cx);
    // Kit only installs the registry defaults itself when it creates the
    // Theme. Preserve both configurations, including syntax highlighting.
    let registry = ThemeRegistry::global(cx);
    let light = registry.default_light_theme().clone();
    let dark = registry.default_dark_theme().clone();
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
    Theme::change(ThemeMode::Light, None, cx);
    gpui::component::set_locale(termior_i18n::current_locale());
}
