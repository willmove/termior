use crate::ui::{self, ButtonKind};
use gpui::{
    div, prelude::*, px, Context, MouseButton, MouseDownEvent, Render, SharedString, Window,
};
use termior_platform::open_external;
use termior_preview::{normalize_preview_url, PreviewBackend, PreviewTab};

/// Image bytes never reach the web opener. Web content stays in the system browser (ADR 0002).
pub enum PreviewView {
    Web(PreviewTab),
    Image(Option<Option<std::sync::Arc<gpui::RenderImage>>>),
}

pub(crate) fn is_image(path: &std::path::Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif"
    )
}

fn decode(path: &std::path::Path) -> Option<std::sync::Arc<gpui::RenderImage>> {
    use std::io::Read;
    const LIMIT: u64 = 16 * 1024 * 1024;
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let fmt = image::guess_format(&bytes).ok()?;
    if !matches!(
        fmt,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif
    ) {
        return None;
    }
    let reader = || image::ImageReader::with_format(std::io::Cursor::new(&bytes), fmt);
    let (w, h) = reader().into_dimensions().ok()?;
    if w.max(h) > 8192 || u64::from(w) * u64::from(h) > 16_000_000 {
        return None;
    }
    let mut rgba = reader().decode().ok()?.into_rgba8();
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(crate::background_image::render_image_from_rgba(rgba))
}

impl PreviewView {
    pub fn new(url: String, cx: &mut Context<Self>) -> Self {
        if let Some(path) = url
            .strip_prefix("image:")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute() && is_image(p))
        {
            cx.spawn(async move |view, cx| {
                let data = cx
                    .background_executor()
                    .spawn(async move { decode(&path) })
                    .await;
                let _ = view.update(cx, |v, cx| {
                    *v = Self::Image(Some(data));
                    cx.notify();
                });
            })
            .detach();
            return Self::Image(None);
        }
        let state = match normalize_preview_url(&url) {
            Ok(url) => preview_tab(url),
            Err(error) => {
                let mut state = preview_tab("http://localhost:3000");
                state
                    .fallback(tf!("preview.invalid_url", "error" => error.to_string()).to_string());
                state
            }
        };
        Self::Web(state)
    }

    fn open_browser(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let Self::Web(state) = self else { return };
        if let Err(error) = open_external(&state.url) {
            log::warn!("open browser failed: {error}");
        }
    }
}

/// `PreviewTab::new` 拒绝无法解析的地址时保留原文，并记入错误，而不是 panic。
fn preview_tab(url: impl Into<String>) -> PreviewTab {
    let url = url.into();
    match PreviewTab::new(&url) {
        Ok(tab) => tab,
        Err(error) => {
            log::warn!("preview URL rejected: {error}");
            PreviewTab {
                url,
                backend: PreviewBackend::ExternalBrowser,
                last_error: Some(error.to_string()),
                navigation_generation: 0,
            }
        }
    }
}

impl Render for PreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(cx);
        let state = match self {
            Self::Image(result) => {
                return div()
                    .size_full()
                    .flex()
                    .justify_center()
                    .items_center()
                    .bg(ui::color(p.background))
                    .p_3()
                    .child(match result {
                        None => div().child("…").into_any_element(),
                        Some(None) => div().child(t!("preview.image_error")).into_any_element(),
                        Some(Some(image)) => gpui::img(image.clone())
                            .size_full()
                            .object_fit(gpui::ObjectFit::Contain)
                            .into_any_element(),
                    })
                    .into_any_element()
            }
            Self::Web(state) => state,
        };
        let detail = Some(
            state
                .last_error
                .clone()
                .unwrap_or_else(|| t!("preview.browser_detail").to_string()),
        );

        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(ui::color(p.background))
            .text_color(ui::color(p.foreground))
            .child(t!("preview.open_hint"))
            .child(
                div()
                    .text_xs()
                    .text_color(ui::muted(&p))
                    .child(SharedString::from(state.url.clone())),
            )
            .children(detail.map(|detail| {
                div()
                    .max_w(px(640.0))
                    .text_xs()
                    .text_color(ui::muted(&p))
                    .child(SharedString::from(detail))
            }))
            .child(
                ui::button(
                    "open-preview-browser",
                    t!("action.open_in_browser"),
                    ButtonKind::Primary,
                    &p,
                )
                .px_4()
                .py_2()
                .text_sm()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::open_browser)),
            )
            .into_any_element()
    }
}

#[test]
fn image_preview_checks_format_and_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sample.png");
    std::fs::write(&path, "not an image").unwrap();
    assert!(decode(&path).is_none());
    image::RgbaImage::new(2, 3).save(&path).unwrap();
    assert!(decode(&path).is_some());
    image::RgbaImage::new(8193, 1).save(&path).unwrap();
    assert!(decode(&path).is_none());
}
