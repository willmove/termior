use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Started,
    Working,
    Attention,
    Finished,
    Exited,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentIndicator {
    pub id: String,
    pub title: String,
    pub status: AgentStatus,
    pub tab_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
    pub target: NotificationTarget,
    pub status: AgentStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationTarget {
    Tab(u64),
    Composer,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationContext {
    pub window_focused: bool,
    pub active_tab: Option<u64>,
    pub composer_visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationDecision {
    Suppress,
    InAppToast,
    System,
}

pub trait SystemNotifier: Send + Sync {
    fn notify(&self, notification: &Notification) -> Result<(), String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NativeNotifier;

#[cfg(windows)]
fn windows_toast(
    notification: &Notification,
) -> windows::core::Result<windows::UI::Notifications::ToastNotification> {
    use windows::core::{h, HSTRING};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::ToastNotification;

    let doc = XmlDocument::new()?;
    doc.LoadXml(h!(
        r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>"#
    ))?;
    let text = doc.GetElementsByTagName(h!("text"))?;
    text.Item(0)?
        .SetInnerText(&HSTRING::from(&notification.title))?;
    text.Item(1)?
        .SetInnerText(&HSTRING::from(&notification.body))?;
    ToastNotification::CreateToastNotification(&doc)
}

impl SystemNotifier for NativeNotifier {
    #[cfg(windows)]
    fn notify(&self, notification: &Notification) -> Result<(), String> {
        use windows::UI::Notifications::ToastNotificationManager;

        // Matches the AppUserModelID on the installer shortcuts.
        ToastNotificationManager::CreateToastNotifierWithId(windows::core::h!("Termior"))
            .and_then(|notifier| notifier.Show(&windows_toast(notification)?))
            .map_err(|error| error.to_string())
    }

    #[cfg(unix)]
    fn notify(&self, notification: &Notification) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        let status = Command::new("osascript")
            .args([
                "-e",
                &format!(
                    "display notification {:?} with title {:?}",
                    notification.body, notification.title
                ),
            ])
            .status();

        #[cfg(all(unix, not(target_os = "macos")))]
        let status = Command::new("notify-send")
            .args([&notification.title, &notification.body])
            .status();

        status
            .map_err(|error| error.to_string())?
            .success()
            .then_some(())
            .ok_or_else(|| "native notification command failed".to_owned())
    }
}

#[derive(Debug, Clone)]
pub struct NotificationRouter {
    enabled: bool,
    agents: BTreeMap<String, AgentIndicator>,
}

impl Default for NotificationRouter {
    fn default() -> Self {
        Self {
            enabled: true,
            agents: BTreeMap::new(),
        }
    }
}

impl NotificationRouter {
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn route(
        &self,
        notification: &Notification,
        context: NotificationContext,
    ) -> NotificationDecision {
        // Progress is already coalesced in the bell by agent ID. Only actionable
        // transitions should interrupt the user, including when the app is unfocused.
        if !self.enabled
            || matches!(
                notification.status,
                AgentStatus::Started | AgentStatus::Working
            )
        {
            return NotificationDecision::Suppress;
        }
        if context.window_focused {
            let target_visible = match notification.target {
                NotificationTarget::Tab(tab) => context.active_tab == Some(tab),
                NotificationTarget::Composer => context.composer_visible,
                NotificationTarget::Global => true,
            };
            if target_visible {
                NotificationDecision::Suppress
            } else {
                NotificationDecision::InAppToast
            }
        } else {
            NotificationDecision::System
        }
    }

    /// Updates the bell state and reports whether the visible state changed.
    pub fn update_agent(&mut self, indicator: AgentIndicator) -> bool {
        if self.agents.get(&indicator.id) == Some(&indicator) {
            return false;
        }
        self.agents.insert(indicator.id.clone(), indicator);
        true
    }

    pub fn remove_agent(&mut self, id: &str) {
        self.agents.remove(id);
    }

    pub fn bell_items(&self) -> Vec<&AgentIndicator> {
        self.agents.values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(target: NotificationTarget) -> Notification {
        Notification {
            title: "Agent".into(),
            body: "Done".into(),
            target,
            status: AgentStatus::Finished,
        }
    }

    #[cfg(windows)]
    #[test]
    fn winrt_toast_preserves_agent_text_without_interpreting_markup() -> windows::core::Result<()> {
        let notification = Notification {
            title: "任务 <A> & B".into(),
            body: "Don't parse </text><text> as markup. 🦀".into(),
            ..notice(NotificationTarget::Composer)
        };
        let doc = windows_toast(&notification)?.Content()?;
        let text = doc.GetElementsByTagName(windows::core::h!("text"))?;
        assert_eq!(text.Length()?, 2);
        assert_eq!(text.Item(0)?.InnerText()?.to_string(), notification.title);
        assert_eq!(text.Item(1)?.InnerText()?.to_string(), notification.body);
        Ok(())
    }

    fn context(
        window_focused: bool,
        active_tab: Option<u64>,
        composer_visible: bool,
    ) -> NotificationContext {
        NotificationContext {
            window_focused,
            active_tab,
            composer_visible,
        }
    }

    #[test]
    fn routing_matches_visibility_matrix() {
        let router = NotificationRouter::default();
        assert_eq!(
            router.route(
                &notice(NotificationTarget::Tab(1)),
                context(true, Some(1), false),
            ),
            NotificationDecision::Suppress
        );
        assert_eq!(
            router.route(
                &notice(NotificationTarget::Tab(2)),
                context(true, Some(1), false),
            ),
            NotificationDecision::InAppToast
        );
        assert_eq!(
            router.route(
                &notice(NotificationTarget::Tab(1)),
                context(false, Some(1), false),
            ),
            NotificationDecision::System
        );
        assert_eq!(
            router.route(
                &notice(NotificationTarget::Composer),
                context(true, Some(1), false),
            ),
            NotificationDecision::InAppToast
        );
        assert_eq!(
            router.route(
                &notice(NotificationTarget::Composer),
                context(true, Some(1), true),
            ),
            NotificationDecision::Suppress
        );
    }

    #[test]
    fn progress_updates_stay_in_the_bell_without_interrupting_the_user() {
        let mut router = NotificationRouter::default();
        for status in [AgentStatus::Started, AgentStatus::Working] {
            let indicator = AgentIndicator {
                id: "root-task".into(),
                title: "Parallel task".into(),
                status,
                tab_id: None,
            };
            assert!(router.update_agent(indicator.clone()));
            assert!(!router.update_agent(indicator));
            assert_eq!(router.bell_items().len(), 1);
            assert_eq!(router.bell_items()[0].status, status);
            for target in [
                NotificationTarget::Composer,
                NotificationTarget::Tab(2),
                NotificationTarget::Global,
            ] {
                let notification = Notification {
                    status,
                    ..notice(target)
                };
                for focused in [true, false] {
                    assert_eq!(
                        router.route(&notification, context(focused, Some(1), false)),
                        NotificationDecision::Suppress
                    );
                }
            }
        }
        for status in [
            AgentStatus::Attention,
            AgentStatus::Finished,
            AgentStatus::Error,
        ] {
            let notification = Notification {
                status,
                ..notice(NotificationTarget::Composer)
            };
            assert_eq!(
                router.route(&notification, context(false, None, false)),
                NotificationDecision::System
            );
            assert_eq!(
                router.route(&notification, context(true, None, false)),
                NotificationDecision::InAppToast
            );
        }
    }

    #[test]
    fn disabled_router_suppresses_every_surface() {
        let mut router = NotificationRouter::default();
        router.set_enabled(false);
        assert_eq!(
            router.route(
                &notice(NotificationTarget::Global),
                context(false, None, false),
            ),
            NotificationDecision::Suppress
        );
    }

    #[test]
    fn bell_tracks_both_agent_kinds() {
        let mut router = NotificationRouter::default();
        assert!(router.update_agent(AgentIndicator {
            id: "builtin".into(),
            title: "Composer".into(),
            status: AgentStatus::Working,
            tab_id: None,
        }));
        assert!(!router.update_agent(AgentIndicator {
            id: "builtin".into(),
            title: "Composer".into(),
            status: AgentStatus::Working,
            tab_id: None,
        }));
        assert!(router.update_agent(AgentIndicator {
            id: "terminal-1".into(),
            title: "Claude Code".into(),
            status: AgentStatus::Attention,
            tab_id: Some(1),
        }));
        assert_eq!(router.bell_items().len(), 2);
    }
}
