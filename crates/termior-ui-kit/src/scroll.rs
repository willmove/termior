//! Reserved scrollbar gutter keeps the content width stable during layout.
use gpui::{
    canvas,
    component::scroll::{Scrollbar, ScrollbarMode},
    div, point,
    prelude::*,
    px, App, Bounds, DispatchPhase, MouseExitEvent, MouseMoveEvent, PlatformInput, ScrollHandle,
    Stateful, Window,
};

pub fn scrollbar(id: &'static str, scroll: &ScrollHandle) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .relative()
        .w(px(crate::tokens::space::LG))
        .h_full()
        .flex_shrink_0()
        .child(Scrollbar::vertical(scroll).mode(ScrollbarMode::Always))
}

/// Kit's `Scrollbar` tracks bar hover only from `MouseMoveEvent`. When the pointer
/// leaves the window straight off the track, GPUI delivers `MouseExitEvent` with no
/// final move, leaving the thumb visible indefinitely. Feed one out-of-window move
/// on the next effect tick so every scrollbar clears its own hover state.
pub fn hover_scrollbar_exit_guard() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window: &mut Window, _: &mut App| {
            window.on_mouse_event(
                |event: &MouseExitEvent,
                 phase: DispatchPhase,
                 window: &mut Window,
                 cx: &mut App| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let position = event.position;
                    let modifiers = event.modifiers;
                    let pressed_button = event.pressed_button;
                    let handle = window.window_handle();
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            let bounds =
                                Bounds::new(point(px(0.0), px(0.0)), window.viewport_size());
                            let center = bounds.center();
                            let mut out = position;
                            if (position.x - center.x).abs() > (position.y - center.y).abs() {
                                out.x = if position.x >= center.x {
                                    bounds.right() + px(4.0)
                                } else {
                                    bounds.left() - px(4.0)
                                };
                            } else {
                                out.y = if position.y >= center.y {
                                    bounds.bottom() + px(4.0)
                                } else {
                                    bounds.top() - px(4.0)
                                };
                            }
                            window.dispatch_event(
                                PlatformInput::MouseMove(MouseMoveEvent {
                                    position: out,
                                    modifiers,
                                    pressed_button,
                                }),
                                cx,
                            );
                        });
                    });
                },
            );
        },
    )
    .absolute()
    .w(px(0.0))
    .h(px(0.0))
}
