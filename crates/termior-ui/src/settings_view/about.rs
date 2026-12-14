//! 关于页：版本、迁移状态与更新控件。

use super::*;
use termior_agent_host::{PlatformSandbox, SandboxBackend, SandboxCapability, TrustLevel};

impl SettingsView {
    pub(super) fn refresh_isolation(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |view,cx|{
            let report=cx.background_executor().spawn(async {PlatformSandbox.probe()}).await;
            let _=view.update(cx,|v,cx|{
                let level=|cap:SandboxCapability| match report.get(&cap) {
                    Some(TrustLevel::Verified)=> t!("settings.about.verified"),
                    Some(TrustLevel::Reported)=> t!("settings.about.reported"),
                    Some(TrustLevel::Unsupported)=>t!("settings.about.unsupported"),
                    _=>t!("settings.about.unknown"),
                };
                v.isolation=Some(tf!("settings.about.isolation_values","file"=>level(SandboxCapability::Filesystem),
                  "net"=>level(SandboxCapability::Network),"creds"=>level(SandboxCapability::Credentials),
                  "process"=>level(SandboxCapability::ProcessTree)));
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn about_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let (shown, accepted) = crate::editor_view::session_completions();
        self.section(
            t!("settings.page.about"),
            t!("settings.about.description"),
            [
                div()
                    .text_sm()
                    .child(tf!(
                        "settings.about.version",
                        "version" => env!("CARGO_PKG_VERSION")
                    ))
                    .into_any_element(),
                self.update_controls(cx),
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_sm()
                    .when(shown > 0, |row| {
                        row.child(tf!(
                            "settings.about.completions",
                            "accepted"=>accepted,
                            "shown"=>shown,
                            "rate"=>100*accepted/shown
                        ))
                    })
                    .child(tf!("settings.about.isolation","name"=>PlatformSandbox.name()))
                    .child(
                        div().text_color(crate::ui::muted(&self.palette)).child(
                            self.isolation
                                .clone()
                                .unwrap_or_else(|| t!("settings.about.unknown")),
                        ),
                    )
                    .into_any_element(),
                div()
                    .text_sm()
                    .text_color(crate::ui::muted(&self.palette))
                    .child(t!("settings.about.principles"))
                    .into_any_element(),
                div()
                    .text_xs()
                    .text_color(crate::ui::muted(&self.palette))
                    .child(tf!(
                        "settings.about.migration_status",
                        "value" => self
                            .migration_error
                            .as_deref()
                            .map(SharedString::from)
                            .unwrap_or_else(|| t!("settings.about.migration_ok"))
                    ))
                    .into_any_element(),
            ],
        )
    }

    pub(super) fn update_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let updater = crate::updater::entity(cx);
        let state = updater.read(cx);
        let ready = state.ready.is_some();
        let busy = state.busy;
        let opened = state.installer_opened;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                gpui::component::switch::Switch::new("automatic-updates")
                    .checked(self.settings.automatic_updates)
                    .label(tf!(
                        "settings.about.automatic_updates",
                        "state" => on_off(self.settings.automatic_updates)
                    ))
                    .on_change(cx.listener(|this, _, _, cx| {
                        this.settings.automatic_updates = !this.settings.automatic_updates;
                        crate::updater::set_enabled(this.settings.automatic_updates, cx);
                        this.schedule_save(cx);
                        cx.notify();
                    })),
            )
            .child(div().text_sm().child(state.status.clone()))
            .when_some(state.progress.as_ref(), |view, progress| {
                let mut detail = tf!(
                    "updater.progress",
                    "downloaded" => crate::updater::format_bytes(progress.downloaded),
                    "total" => crate::updater::format_bytes(progress.total),
                    "percent" => (progress.fraction() * 100.0).floor() as u32
                )
                .to_string();
                if let (Some(speed), Some(eta)) = (progress.speed(), progress.eta()) {
                    detail.push_str(" · ");
                    detail.push_str(&tf!(
                        "updater.progress_eta",
                        "speed" => crate::updater::format_bytes(speed as u64),
                        "eta" => crate::updater::format_eta(eta)
                    ));
                }
                view.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            gpui::component::progress::Progress::new("updater-download")
                                .accessibility_label(detail.clone())
                                .value(100. * progress.fraction()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(crate::ui::muted(&self.palette))
                                .child(detail),
                        ),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(crate::ui::muted(&self.palette))
                    .child(t!("settings.about.updates_description")),
            )
            .when(!busy && !opened, |view| {
                view.child(
                    Self::button(
                        if ready {
                            t!("settings.about.install_update")
                        } else {
                            t!("settings.about.check_updates")
                        },
                        "check-update",
                        &self.palette,
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        crate::updater::entity(cx).update(cx, |updater, cx| {
                            if ready {
                                updater.install(cx);
                            } else {
                                updater.check(cx);
                            }
                        });
                    })),
                )
            })
            .child(
                Self::button(
                    t!("settings.about.release_notes"),
                    "release-downloads",
                    &self.palette,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pending_tasks.push(cx.spawn(async move |this, cx| {
                        let result = cx
                            .background_executor()
                            .spawn(async {
                                termior_platform::open_external(
                                    termior_platform::update::RELEASES_URL,
                                )
                            })
                            .await;
                        if let Err(error) = result {
                            let _ = this.update(cx, |this, cx| {
                                this.status = error.to_string();
                                cx.notify();
                            });
                        }
                    }));
                })),
            )
            .into_any_element()
    }
}
