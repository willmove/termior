use super::*;
use gpui::component::scroll::ScrollableElement as _;

impl WorkspaceView {
    pub(super) fn command_history(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let terminal = self.history_terminal.as_ref()?.upgrade()?;
        let current = self.history_selection.as_ref();
        let view = terminal.read(cx);
        let p = &self.palette;
        let wash = ui::hover_wash(p);
        let rows = view
            .recent_commands()
            .iter()
            .rev()
            .map(|r| {
                let id = r.id.clone();
                let selected = Some(&id) == current;
                let exit = r
                    .exit_code
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".into());
                let command = r.command.clone().unwrap_or_default();
                let mut row = div()
                    .id(SharedString::from(id.clone()))
                    .flex()
                    .flex_col()
                    .p_2()
                    .gap_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |el| el.bg(wash))
                    .when(selected, |el| el.bg(ui::selected_wash(p)))
                    .child(
                        gpui::component::h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(ui::color(if r.exit_code == Some(0) {
                                        p.status[1]
                                    } else {
                                        p.status[3]
                                    }))
                                    .child(exit),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(command.clone())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(ui::muted(p))
                            .truncate()
                            .child(r.cwd.clone()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.history_selection = if selected { None } else { Some(id.clone()) };
                        cx.notify();
                    }));
                if selected {
                    if let Some(a) = view.command_attachment(&r.id) {
                        let attachment = a.clone();
                        let fix = a.clone();
                        let dest = terminal.clone();
                        let cmd = command.clone();
                        row = row
                            .child(div().text_xs().child(a.label))
                            .child(
                                div()
                                    .id("history-tail")
                                    .max_h(px(160.))
                                    .overflow_y_scrollbar()
                                    .font_family(crate::monospace_font::default_family())
                                    .text_xs()
                                    .child(a.text),
                            )
                            .child(
                                gpui::component::h_flex()
                                    .gap_1()
                                    .flex_wrap()
                                    .when(!cmd.is_empty(), |el| {
                                        el.child(
                                            ui::button(
                                                "copy-command",
                                                t!("ws.copy"),
                                                ButtonKind::Ghost,
                                                p,
                                            )
                                            .on_click(
                                                cx.listener(move |_, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let text = cmd.clone();
                                                    cx.defer(move |cx| {
                                                        cx.write_to_clipboard(
                                                            gpui::ClipboardItem::new_string(text),
                                                        )
                                                    });
                                                }),
                                            ),
                                        )
                                        .when(
                                            !command.chars().any(char::is_control),
                                            |bar| {
                                                bar.child(
                                                    ui::button(
                                                        "insert-command",
                                                        t!("terminal.history_insert"),
                                                        ButtonKind::Ghost,
                                                        p,
                                                    )
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            cx.stop_propagation();
                                                            let inserted =
                                                                dest.update(cx, |terminal, cx| {
                                                                    terminal
                                                                        .insert_draft(&command, cx)
                                                                });
                                                            if inserted {
                                                                this.history_terminal = None;
                                                                window.focus(
                                                                    &dest.focus_handle(cx),
                                                                    cx,
                                                                );
                                                                cx.notify();
                                                            }
                                                        },
                                                    )),
                                                )
                                            },
                                        )
                                    })
                                    .child(
                                        ui::button(
                                            "attach-command",
                                            t!("ws.ctx_attach"),
                                            ButtonKind::Subtle,
                                            p,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.history_terminal = None;
                                                this.attach_terminal_output(attachment.clone(), cx);
                                                window.focus(&this.composer.focus_handle(cx), cx);
                                            }),
                                        ),
                                    )
                                    .when(
                                        r.exit_code.is_some_and(|c| c != 0) && r.command.is_some(),
                                        |bar| {
                                            bar.child(
                                                ui::button(
                                                    "fix-command",
                                                    t!("terminal.history_fix"),
                                                    ButtonKind::Subtle,
                                                    p,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.history_terminal = None;
                                                    this.run_terminal_agent_action(
                                                        TerminalAgentAction::FixAndRerun,
                                                        fix.clone(),
                                                        cx,
                                                    );
                                                })),
                                            )
                                        },
                                    ),
                            );
                    }
                }
                row
            })
            .collect::<Vec<_>>();
        let width = (f32::from(window.viewport_size().width) - 32.).clamp(200., 700.);
        let height = (f32::from(window.viewport_size().height) - 110.).max(120.);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .items_center()
                .bg(gpui::black().opacity(0.35))
                .child(
                    div()
                        .id("command-history-popup")
                        .w(px(width))
                        .rounded_lg()
                        .shadow_lg()
                        .bg(ui::color(p.overlay))
                        .text_color(ui::color(p.foreground))
                        .text_sm()
                        .p_3()
                        .border_1()
                        .border_color(ui::border(p))
                        .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                            this.history_terminal = None;
                            this.focus_active_pane(window, cx);
                            cx.notify()
                        }))
                        .child(
                            gpui::component::h_flex()
                                .justify_between()
                                .child(t!("terminal.history"))
                                .child(
                                    ui::icon_button(
                                        "history-close",
                                        Icon::Close,
                                        t!("find.close"),
                                        p,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.history_terminal = None;
                                            this.focus_active_pane(window, cx);
                                            cx.notify()
                                        },
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .id("history-list")
                                .max_h(px(height))
                                .overflow_y_scrollbar()
                                .children(rows),
                        ),
                )
                .into_any_element(),
        )
    }
}
