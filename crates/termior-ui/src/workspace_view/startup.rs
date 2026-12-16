//! The workspace file is also the fallback source of the launch directory.
//! Resolve both from one snapshot, then seed authorization before starting any PTY.
use super::terminal_mgmt::{session_config, TerminalSpawn};
use super::*;

pub struct WorkspaceStartup {
    pub(super) model: WorkspaceState,
    pub(super) workspace_auth: WorkspaceAuthRegistry,
    pub(super) quick_start: bool,
    pub(super) loaded: (Settings, Option<PathBuf>, Option<String>),
    pub(super) first_terminal: Option<(TabId, PaneId, TerminalSpawn)>,
}

impl WorkspaceStartup {
    pub fn load(
        loaded: (Settings, Option<PathBuf>, Option<String>),
        resolve_root: impl FnOnce(Option<&Path>) -> PathBuf,
    ) -> Self {
        let mut quick_start = false;
        let saved = loaded.1.as_ref().and_then(|dir| {
            match std::fs::read(dir.join("Termior-workspaces.json")) {
                Ok(raw) => match serde_json::from_slice::<WorkspaceState>(&raw) {
                    Ok(state) => Some(state),
                    Err(error) => {
                        log::warn!("workspace state file is corrupt, starting fresh: {error}");
                        None
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    quick_start = true;
                    None
                }
                Err(error) => {
                    log::warn!("failed to read workspace state: {error}");
                    None
                }
            }
        });
        let root = resolve_root(saved.as_ref().map(|state| state.root.as_path()));
        let mut model = saved.unwrap_or_else(|| WorkspaceState::new(root.clone()));
        // Legacy tabs inherit the saved root even when an explicit argument overrides it.
        model.backfill_project_dirs();
        model.root = root;
        if model.tabs.is_empty() {
            model.active = None;
        }
        let mut workspace_auth =
            WorkspaceAuthRegistry::with_roots([model.root.to_string_lossy().replace('\\', "/")]);
        for tab in &model.tabs {
            if !tab.project_dir.as_os_str().is_empty() {
                workspace_auth.authorize(&tab.project_dir.to_string_lossy().replace('\\', "/"));
            }
        }
        Self {
            model,
            workspace_auth,
            quick_start,
            loaded,
            first_terminal: None,
        }
    }

    /// Give the focused local shell a head start while the platform creates the
    /// window. Signal the handoff once the display is ready, even on a silent PTY.
    pub fn begin(mut self) -> (Self, impl FnOnce()) {
        let (handoff, ready) = futures::channel::oneshot::channel();
        if self.model.tabs.is_empty() {
            self.model
                .new_tab(TabKind::Terminal, t!("ws.tab_terminal"), false);
        }
        if let Some((tab, pane, config)) = self.initial_session() {
            // The platform executor itself is not available until after graphics
            // initialization. Use the same worker to answer early shell queries.
            let scrollback = self.loaded.0.terminal.scrollback_lines as usize;
            let (tx, rx) = futures::channel::oneshot::channel();
            let launch = std::thread::Builder::new()
                .name("termior-initial-pty".into())
                .spawn(move || {
                    let result = termior_terminal::TerminalBridge::spawn(&config).map(|bridge| {
                        let mut terminal =
                            crate::terminal_view::PreparedTerminal::new(bridge, scrollback);
                        if !crate::nfr::bulk_enabled() {
                            futures::executor::block_on(terminal.read_until_handoff(ready));
                        }
                        terminal
                    });
                    let _ = tx.send(result);
                });
            match launch {
                Ok(_) => {
                    let task = Box::pin(async move {
                        let terminal = rx.await.map_err(|_| {
                            termior_terminal::SpawnError::Spawn("PTY launch worker exited".into())
                        })??;
                        Ok((terminal, None))
                    });
                    self.first_terminal = Some((tab, pane, task));
                }
                // No shell started. Normal pane restoration can still try the executor.
                Err(error) => log::warn!("could not start early PTY worker: {error}"),
            }
        }
        (self, move || {
            let _ = handoff.send(());
        })
    }

    fn initial_session(&mut self) -> Option<(TabId, PaneId, termior_terminal::PtySessionConfig)> {
        let tab = self.model.active_tab_mut()?;
        let pane = tab.layout.focused;
        if tab.kind != TabKind::Terminal
            || tab.remote.is_some()
            || tab.file_panes.contains_key(&pane.0)
            || !tab.layout.panes().contains(&pane)
        {
            return None;
        }
        let config = session_config(
            &self.loaded.0,
            &self.workspace_auth,
            Some(tab.cwd.clone()),
            tab.private_terminal,
            tab,
            None,
        );
        Some((tab.id, pane, config))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn fresh() -> WorkspaceStartup {
        WorkspaceStartup::load((Settings::default(), None, None), |_| std::env::temp_dir())
    }

    #[test]
    fn focused_split_keeps_saved_shell_private_environment_and_authorized_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let mut model = WorkspaceState::new("/saved");
        let id = model.new_tab(TabKind::Terminal, "private", true);
        let tab = model.active_tab_mut().unwrap();
        tab.project_dir.clear(); // Legacy tab with no project anchor.
        tab.cwd = "/saved/subdir".into();
        tab.native_shell = Some("chosen-shell".into());
        let pane = tab.layout.split_focused(SplitDirection::Right);
        std::fs::write(
            dir.path().join("Termior-workspaces.json"),
            serde_json::to_vec(&model).unwrap(),
        )
        .unwrap();
        let settings = Settings {
            wsl_distribution: Some("default-distro".into()),
            ..Default::default()
        };
        let mut startup =
            WorkspaceStartup::load((settings, Some(dir.path().to_owned()), None), |saved| {
                assert_eq!(saved, Some(Path::new("/saved")));
                "/override".into()
            });
        assert!(!startup.quick_start);
        let (tab_id, pane_id, config) = startup.initial_session().unwrap();
        assert_eq!((tab_id, pane_id), (id, pane));
        assert_eq!(config.cwd.as_deref(), Some("/saved/subdir"));
        assert!(!config.inherit_environment);
        assert_eq!(config.shell_program.as_deref(), Some("chosen-shell"));
        assert!(config.wsl_distribution.is_none());
        let auth = config.workspace_auth.unwrap();
        assert!(auth.is_authorized("/saved/subdir"));
        assert!(auth.is_authorized("/override"));
        assert!(!auth.is_authorized("/outside"));
    }

    #[test]
    fn never_prelaunch_remote_file_or_missing_panes() {
        let mut startup = fresh();
        startup.model.new_tab(TabKind::Editor, "editor", false);
        assert!(startup.initial_session().is_none());
        let id = startup.model.new_tab(TabKind::Terminal, "local", false);
        startup.model.tab_mut(id).unwrap().remote = Some(termior_ssh::Connection {
            profile: Default::default(),
            kind: termior_ssh::SessionKind::Shell,
            transfer: None,
        });
        assert!(startup.initial_session().is_none());
        let tab = startup.model.tab_mut(id).unwrap();
        tab.remote = None;
        tab.file_panes.insert(tab.layout.focused.0, None);
        assert!(startup.initial_session().is_none());
        startup.model.tab_mut(id).unwrap().layout.focused = PaneId(404);
        assert!(startup.initial_session().is_none());
    }

    #[gpui::test]
    fn pending_launch_attaches_once_without_waiting_for_the_shell(cx: &mut TestAppContext) {
        let mut startup = fresh();
        let id = startup.model.new_tab(TabKind::Terminal, "local", false);
        let (tx, rx) = futures::channel::oneshot::channel();
        startup.first_terminal = Some((id, PaneId(1), Box::pin(async move { rx.await.unwrap() })));
        let (view, cx) = cx.add_window_view(move |_, cx| {
            crate::updater::init(cx);
            WorkspaceView::from_prepared(startup, false, cx)
        });
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.restore_or_create_runtime(window, cx);
                assert!(ws.pending_terminals.contains(&(id, PaneId(1))));
                assert!(ws.first_terminal.is_none());
            });
        });
        assert!(tx
            .send(Err(termior_terminal::SpawnError::Spawn(
                "late error".into()
            )))
            .is_ok());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.pending_terminals.is_empty());
            assert!(matches!(&ws.tabs[0].panes[&PaneId(1)],
                PaneContent::Placeholder(message) if message.contains("late error")
            ));
        });
    }

    #[gpui::test]
    fn completed_launch_failure_is_shown_without_spawning_again(cx: &mut TestAppContext) {
        let mut startup = fresh();
        let id = startup.model.new_tab(TabKind::Terminal, "local", false);
        let failure = termior_terminal::SpawnError::Spawn("test launch failed".into());
        startup.first_terminal = Some((id, PaneId(1), Box::pin(std::future::ready(Err(failure)))));
        let (view, cx) = cx.add_window_view(move |_, cx| {
            crate::updater::init(cx);
            WorkspaceView::from_prepared(startup, false, cx)
        });
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.restore_or_create_runtime(window, cx);
                assert!(ws.pending_terminals.is_empty());
                assert!(ws.first_terminal.is_none());
                assert!(matches!(
                    &ws.tabs[0].panes[&PaneId(1)],
                    PaneContent::Placeholder(message) if message.contains("test launch failed")
                ));
            });
        });
    }
}
