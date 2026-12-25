//! 主题 token → GPUI 样式的映射层。
//!
//! 所有视图（含独立的设置窗口）通过 [`palette`] 读取当前色板，主题切换时
//! [`set_palette`] 更新全局并刷新全部窗口，保证浅色/深色主题下每个界面都能正确
//! 着色 —— 禁止在视图里硬编码 rgba 颜色。

use gpui::{App, Global, Rgba};
use termior_theme::{Color, ResolvedPalette};

/// 当前生效的主题色板（GPUI 全局）。
pub struct ActiveTheme(pub ResolvedPalette);

impl Global for ActiveTheme {}

/// 读取当前色板；主题尚未初始化时退回默认深色，避免 panic。
pub fn palette(cx: &App) -> ResolvedPalette {
    cx.try_global::<ActiveTheme>()
        .map(|theme| theme.0.clone())
        .unwrap_or_else(|| termior_theme::default_theme().palette().clone())
}

/// 更新全局色板并重绘所有窗口（设置窗口与主窗口同步换肤）。
pub fn set_palette(cx: &mut App, palette: ResolvedPalette) {
    use gpui::component::{Theme, ThemeMode};
    crate::init(cx);
    let p = &palette;
    let dark = luminance(p.background) < luminance(p.foreground);
    if Theme::global(cx).mode.is_dark() != dark {
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            None,
            cx,
        );
    }
    // Theme::update also synchronizes Base's semantic tokens (scrollbars, splitters).
    Theme::update(cx, |theme| {
        theme.scrollbar_mode = gpui::component::scroll::ScrollbarMode::Hover;
        let t = &mut theme.colors;
        t.background = color(p.background).into();
        t.foreground = color(p.foreground).into();
        t.border = border(p).into();
        t.input = t.border;
        t.ring = focus_ring(p).into();
        t.caret = t.foreground;
        t.selection = selected_wash(p).into();
        t.secondary = color(p.elevated).into();
        t.secondary_foreground = t.foreground;
        t.muted = color(p.panel).into();
        t.muted_foreground = muted(p).into();
        t.popover = color(p.overlay).into();
        t.popover_foreground = t.foreground;
        t.accent = hover_wash(p).into();
        t.accent_foreground = t.foreground;
        t.sidebar = t.muted;
        t.sidebar_foreground = t.foreground;
        t.sidebar_border = t.border;
        t.title_bar = color(p.chrome).into();
        t.title_bar_border = t.border;
        t.tab_bar = t.title_bar;
        t.tab = t.tab_bar;
        t.tab_active = t.background;
        t.tab_foreground = t.muted_foreground;
        t.tab_active_foreground = t.foreground;
        t.list = t.background;
        t.list_hover = t.accent;
        t.list_active = t.selection;
        t.list_active_border = t.ring;
        t.list_highlight_foreground = color(p.accent).into();
        t.button = t.secondary;
        t.button_hover = color(blend(p.elevated, p.foreground, 0.08)).into();
        t.button_active = color(blend(p.elevated, p.foreground, 0.14)).into();
        t.button_foreground = t.foreground;
        t.scrollbar_thumb = alpha(p.foreground, 0.28).into();
        t.scrollbar_thumb_hover = alpha(p.foreground, 0.48).into();
        t.scrollbar = alpha(p.foreground, 0.04).into();
        t.drag_border = color(p.accent).into();
        t.drop_target = t.selection;
        t.link = t.drag_border;
        t.progress_bar = t.drag_border;
        t.primary = color(p.accent).into();
        t.primary_foreground = on_color(p.accent).into();
        t.primary_hover = color(hover_shade(p.accent)).into();
        t.primary_active = color(hover_shade(hover_shade(p.accent))).into();
        t.button_primary = t.primary;
        t.button_primary_foreground = t.primary_foreground;
        t.button_primary_hover = t.primary_hover;
        t.button_primary_active = t.primary_active;
        t.info = color(p.status[0]).into();
        t.info_foreground = on_color(p.status[0]).into();
        t.info_hover = color(hover_shade(p.status[0])).into();
        t.info_active = color(hover_shade(hover_shade(p.status[0]))).into();
        t.button_info = t.info;
        t.button_info_foreground = t.info_foreground;
        t.button_info_hover = t.info_hover;
        t.button_info_active = t.info_active;
        t.success = color(p.status[1]).into();
        t.success_foreground = on_color(p.status[1]).into();
        t.success_hover = color(hover_shade(p.status[1])).into();
        t.success_active = color(hover_shade(hover_shade(p.status[1]))).into();
        t.button_success = t.success;
        t.button_success_foreground = t.success_foreground;
        t.button_success_hover = t.success_hover;
        t.button_success_active = t.success_active;
        t.warning = color(p.status[2]).into();
        t.warning_foreground = on_color(p.status[2]).into();
        t.warning_hover = color(hover_shade(p.status[2])).into();
        t.warning_active = color(hover_shade(hover_shade(p.status[2]))).into();
        t.button_warning = t.warning;
        t.button_warning_foreground = t.warning_foreground;
        t.button_warning_hover = t.warning_hover;
        t.button_warning_active = t.warning_active;
        t.danger = color(p.status[3]).into();
        t.danger_foreground = on_color(p.status[3]).into();
        t.danger_hover = color(hover_shade(p.status[3])).into();
        t.danger_active = color(hover_shade(hover_shade(p.status[3]))).into();
        t.button_danger = t.danger;
        t.button_danger_foreground = t.danger_foreground;
        t.button_danger_hover = t.danger_hover;
        t.button_danger_active = t.danger_active;
    });
    cx.set_global(ActiveTheme(palette));
}

/// 主题色 → GPUI 不透明色。
pub fn color(value: Color) -> Rgba {
    gpui::rgba(((value.r as u32) << 24) | ((value.g as u32) << 16) | ((value.b as u32) << 8) | 0xff)
}

/// 主题色 → 带透明度的 GPUI 色（弱化文字、分隔线、悬浮蒙层等）。
pub fn alpha(value: Color, opacity: f32) -> Rgba {
    let a = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
    gpui::rgba(((value.r as u32) << 24) | ((value.g as u32) << 16) | ((value.b as u32) << 8) | a)
}

/// 次要文字色（说明、路径、时间戳）。
pub fn muted(p: &ResolvedPalette) -> Rgba {
    alpha(p.foreground, 0.62)
}

/// 通用边框/分隔线色：以前景色低透明度实现，浅深主题均成立。
pub fn border(p: &ResolvedPalette) -> Rgba {
    alpha(p.foreground, 0.14)
}

/// 鼠标悬浮蒙层。
pub fn hover_wash(p: &ResolvedPalette) -> Rgba {
    alpha(p.foreground, 0.08)
}

/// 按下态蒙层。比悬浮更重一档，让点击有即时反馈。
pub fn active_wash(p: &ResolvedPalette) -> Rgba {
    alpha(p.foreground, 0.14)
}

/// 选中/激活行背景（基于 accent）。
pub fn selected_wash(p: &ResolvedPalette) -> Rgba {
    alpha(p.accent, 0.20)
}

/// 键盘焦点描边色。
pub fn focus_ring(p: &ResolvedPalette) -> Rgba {
    alpha(p.accent, 0.9)
}

fn blend(a: Color, b: Color, amount: f32) -> Color {
    let mix = |x: u8, y: u8| {
        (x as f32 * (1.0 - amount) + y as f32 * amount)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color::rgb(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b))
}

fn luminance(value: Color) -> f32 {
    (0.2126 * value.r as f32 + 0.7152 * value.g as f32 + 0.0722 * value.b as f32) / 255.0
}

/// 实色背景上的可读文字色（黑或白，按亮度选择）。
pub fn on_color(value: Color) -> Rgba {
    if luminance(value) > 0.6 {
        gpui::rgba(0x1a1a1aff)
    } else {
        gpui::rgba(0xffffffff)
    }
}

/// 实色按钮悬浮时的提亮/压暗色。
pub fn hover_shade(value: Color) -> Color {
    if luminance(value) > 0.6 {
        blend(value, Color::rgb(0, 0, 0), 0.12)
    } else {
        blend(value, Color::rgb(255, 255, 255), 0.12)
    }
}
