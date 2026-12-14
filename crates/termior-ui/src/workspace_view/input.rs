//! 键盘事件分发、快捷键映射与输入法（IME）处理。

use super::commands::CommandMode;
use super::*;

impl WorkspaceView {
    pub(super) fn start_content_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.content_search_generation = self.content_search_generation.saturating_add(1);
        let generation = self.content_search_generation;
        self.content_matches.clear();
        self.content_searching = true;
        self.command_message = Some(t!("ws.searching_workspace").to_string());
        let paths = self
            .explorer
            .as_ref()
            .map(|index| {
                index
                    .entries()
                    .iter()
                    .filter(|entry| !entry.is_dir)
                    .map(|entry| entry.path.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let (sender, mut receiver) = futures::channel::mpsc::unbounded::<ContentMatch>();
        let search = cx.background_executor().spawn(async move {
            let mut sent = 0usize;
            ContentSearch::default()
                .search_paths(&query, paths, |hit| {
                    sent += 1;
                    sender.unbounded_send(hit).is_ok() && sent < 200
                })
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |workspace, cx| {
            while let Some(hit) = receiver.next().await {
                let accepted = workspace
                    .update(cx, |workspace, cx| {
                        if generation != workspace.content_search_generation {
                            return false;
                        }
                        workspace.content_matches.push(hit);
                        workspace.command_message = Some(
                            tn!(workspace.content_matches.len(), "ws.searching_progress")
                                .to_string(),
                        );
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !accepted {
                    break;
                }
            }
            let result = search.await;
            let _ = workspace.update(cx, |workspace, cx| {
                if generation != workspace.content_search_generation {
                    return;
                }
                workspace.content_searching = false;
                workspace.command_message = Some(match result {
                    Ok(_) if workspace.content_matches.is_empty() => {
                        t!("ws.no_content_matches").to_string()
                    }
                    Ok(_) => tn!(workspace.content_matches.len(), "ws.content_matches").to_string(),
                    Err(error) => error,
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn git_repository(&self) -> Result<GitRepository, String> {
        GitRepository::open(self.model.active_project_dir(), &self.workspace_auth)
            .map_err(|error| error.to_string())
    }
    pub(super) fn stage_all(&mut self, cx: &mut Context<Self>) {
        let result = self.git_repository().and_then(|repo| {
            for file in self
                .vcs_status
                .iter()
                .filter(|file| file.group != ChangeGroup::Staged)
            {
                repo.stage_file(&file.path)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        });
        self.command_message = result.err();
        self.refresh_workspace_data(cx);
        cx.notify();
    }
    pub(super) fn run_remote(&mut self, operation: RemoteOperation, cx: &mut Context<Self>) {
        let root = self.model.active_project_dir().to_path_buf();
        let auth = self.workspace_auth.clone();
        let task = cx.background_executor().spawn(async move {
            GitRepository::open(root, &auth).and_then(|repo| repo.remote(operation))
        });
        self.command_message =
            Some(tf!("ws.running_remote_op", "operation" => format!("{operation:?}")).to_string());
        cx.spawn(async move |workspace, cx| {
            let result = task.await;
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.command_message = Some(match result {
                    Ok(output) if output.trim().is_empty() => {
                        tf!("ws.remote_op_completed", "operation" => format!("{operation:?}"))
                            .to_string()
                    }
                    Ok(output) => output.trim().to_owned(),
                    Err(error) => error.to_string(),
                });
                workspace.refresh_workspace_data(cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn handle_explorer_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.command_mode != CommandMode::Browse
            || (!self.active_is_sftp_browser()
                && (self.model.sidebar_panel != SidebarPanel::Explorer
                    || !self.model.sidebar_visible))
            || !self.focus_handle.is_focused(window)
        {
            return false;
        }
        if let Some((tab_id, profile, path)) = self.active_remote_explorer_context() {
            // Never route remote Explorer navigation into the retained local tree.
            let key = event.keystroke.key.as_str();
            if key == "escape" {
                self.cancel_remote_explorer(tab_id, cx);
                return true;
            }
            if key == "left" {
                if let Some(parent) = termior_ssh::sftp::parent(&path) {
                    self.schedule_remote_explorer_scan(tab_id, profile, parent, cx);
                }
                return true;
            }
            let entries = self
                .remote_explorers
                .get(&tab_id)
                .and_then(|state| state.listing.as_ref())
                .filter(|listing| listing.cwd == path || path == ".")
                .map(|listing| listing.entries.clone())
                .unwrap_or_default();
            if entries.is_empty() {
                return matches!(
                    key,
                    "up" | "down" | "home" | "end" | "right" | "enter" | "return" | "space"
                );
            }
            let selected = self
                .remote_explorer_selected
                .as_ref()
                .and_then(|path| entries.iter().position(|entry| &entry.path == path))
                .unwrap_or(0);
            let index = match key {
                "up" => selected.saturating_sub(1),
                "down" => (selected + 1).min(entries.len() - 1),
                "home" => 0,
                "end" => entries.len() - 1,
                "right" | "enter" | "return" | "space" => {
                    if entries[selected].is_dir {
                        self.schedule_remote_explorer_scan(
                            tab_id,
                            profile,
                            entries[selected].path.clone(),
                            cx,
                        );
                    }
                    return true;
                }
                _ => return false,
            };
            self.remote_explorer_selected = Some(entries[index].path.clone());
            cx.notify();
            return true;
        }
        let mods = event.keystroke.modifiers;
        if (mods.control || mods.platform) && !mods.alt && !mods.shift {
            match event.keystroke.key.as_str() {
                "c" => self.copy_files(false, cx),
                "x" => self.copy_files(true, cx),
                "v" => {
                    let path = self
                        .explorer_tree
                        .selected()
                        .unwrap_or(self.explorer_tree.root());
                    let dir = if path.is_dir() {
                        path
                    } else {
                        path.parent().unwrap_or(self.explorer_tree.root())
                    };
                    self.paste_files(dir.to_owned(), window, cx);
                }
                "z" => self.undo_files(cx),
                _ => return false,
            }
            return true;
        }
        if matches!(
            event.keystroke.key.as_str(),
            "up" | "down" | "home" | "end" | "left" | "right"
        ) {
            self.files.selected.clear();
        }
        let Some(index) = self.explorer.as_ref() else {
            return false;
        };
        let visible = self.visible_explorer_rows().indices.clone();
        let entries = visible
            .iter()
            .map(|&i| &index.entries()[i])
            .collect::<Vec<_>>();
        if entries.is_empty() {
            return false;
        }
        let selected = self
            .explorer_tree
            .selected()
            .and_then(|path| entries.iter().position(|entry| entry.path == path))
            .unwrap_or(0);
        match event.keystroke.key.as_str() {
            "up" => self
                .explorer_tree
                .select(entries[selected.saturating_sub(1)].path.clone()),
            "down" => self
                .explorer_tree
                .select(entries[(selected + 1).min(entries.len() - 1)].path.clone()),
            "home" => self.explorer_tree.select(entries[0].path.clone()),
            "end" => {
                if let Some(entry) = entries.last() {
                    self.explorer_tree.select(entry.path.clone());
                }
            }
            "right" => {
                let entry = &entries[selected];
                if entry.is_dir && !self.explorer_tree.is_expanded(&entry.path) {
                    self.explorer_rows.take();
                    self.explorer_tree.toggle_expanded(entry.path.clone());
                } else if entry.is_dir {
                    if let Some(child) = entries
                        .iter()
                        .skip(selected + 1)
                        .find(|child| child.path.parent() == Some(entry.path.as_path()))
                    {
                        self.explorer_tree.select(child.path.clone());
                    }
                }
            }
            "left" => {
                let entry = &entries[selected];
                if entry.is_dir && self.explorer_tree.is_expanded(&entry.path) {
                    self.explorer_rows.take();
                    self.explorer_tree.toggle_expanded(entry.path.clone());
                } else if let Some(parent) = entry.path.parent() {
                    if let Some(parent_entry) = entries.iter().find(|item| item.path == parent) {
                        self.explorer_tree.select(parent_entry.path.clone());
                    }
                }
            }
            "enter" | "return" | "space" => {
                let entry = entries[selected].clone();
                if entry.is_dir {
                    self.explorer_rows.take();
                    self.explorer_tree.toggle_expanded(entry.path);
                } else {
                    self.open_editor(entry.path, window, cx);
                    return true;
                }
            }
            _ => return false,
        }
        if let Some(row) = self
            .explorer_tree
            .selected()
            .and_then(|path| entries.iter().position(|e| e.path == path))
        {
            self.explorer_scroll
                .scroll_to_item(row, gpui::ScrollStrategy::Nearest);
        }
        cx.notify();
        true
    }
    pub(super) fn global_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.history_terminal.is_some() {
            if event.keystroke.key == "escape" {
                self.history_terminal = None;
                self.focus_active_pane(window, cx);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape"
            && (self.ssh_context_menu.take().is_some() | self.ssh_group_menu.take().is_some())
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.handle_command_key(event, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.handle_sftp_local_key(event, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.handle_explorer_key(event, window, cx) {
            cx.stop_propagation();
            return;
        }
        let Some(action) = self.configured_action(event) else {
            return;
        };
        self.perform_key_action(action, window, cx);
        cx.stop_propagation();
    }

    /// 执行一个应用级动作；快捷键与 Composer `/` 命令面板（FR-AGENT-05）共用。
    pub(super) fn perform_key_action(
        &mut self,
        action: KeyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            KeyAction::NewTerminalTab => self.request_new_terminal(None, window, cx),
            KeyAction::NewPrivateTerminal => self.create_terminal(true, window, cx),
            KeyAction::NewEditorTab => self.create_editor(window, cx),
            KeyAction::NewPreviewTab => self.request_preview(window, cx),
            KeyAction::ClosePaneOrTab => self.close_active(window, cx),
            KeyAction::GotoTab1 => {
                let _ = self.model.switch_index(1);
                if let Some(active) = self.model.active {
                    self.activate_runtime(active, cx);
                    self.focus_active_pane(window, cx);
                }
            }
            KeyAction::CycleTabs | KeyAction::CycleTabsReverse => {
                self.model.cycle_tab(action == KeyAction::CycleTabsReverse);
                if let Some(active) = self.model.active {
                    self.activate_runtime(active, cx);
                    self.focus_active_pane(window, cx);
                }
            }
            KeyAction::SplitRight => self.split_active(SplitDirection::Right, window, cx),
            KeyAction::SplitDown => self.split_active(SplitDirection::Down, window, cx),
            KeyAction::FocusPanePrev | KeyAction::FocusPaneNext => {
                if let Some(tab) = self.model.active_tab_mut() {
                    tab.layout
                        .focus_relative(if action == KeyAction::FocusPanePrev {
                            -1
                        } else {
                            1
                        });
                }
                self.focus_active_pane(window, cx);
            }
            KeyAction::InlineSearch => {
                if let Some(editor) = self.active_editor().cloned() {
                    editor.update(cx, EditorView::open_search);
                } else if let Some(terminal) = self.active_terminal().cloned() {
                    terminal.update(cx, TerminalView::open_search);
                }
            }
            KeyAction::ToggleSidebar => self.toggle_sidebar(cx),
            KeyAction::FocusExplorer => {
                self.model.sidebar_panel = SidebarPanel::Explorer;
                self.model.sidebar_visible = true;
                window.focus(&self.focus_handle, cx);
            }
            KeyAction::FileFinder => {
                self.model.sidebar_panel = SidebarPanel::Explorer;
                self.model.sidebar_visible = true;
                self.begin_command(CommandMode::FindFile, cx);
            }
            KeyAction::SourceControlPanel => {
                self.model.sidebar_panel = SidebarPanel::SourceControl;
                self.model.sidebar_visible = true;
            }
            KeyAction::ToggleComposer => {
                self.set_composer_visible(!self.model.composer_visible, window, cx);
            }
            KeyAction::AskAiAboutSelection => self.attach_active_selection(cx),
            KeyAction::CommitStaged => {
                self.model.sidebar_panel = SidebarPanel::SourceControl;
                self.model.sidebar_visible = true;
                self.begin_command(CommandMode::GitCommit, cx);
            }
            KeyAction::OpenSettings => {
                let _ = self.open_settings_window(cx);
            }
            KeyAction::Undo | KeyAction::Redo => {
                if let Some(editor) = self.active_editor().cloned() {
                    if action == KeyAction::Undo {
                        editor.update(cx, EditorView::undo);
                    } else {
                        editor.update(cx, EditorView::redo);
                    }
                }
            }
        }
        cx.notify();
    }
    fn configured_action(&self, event: &KeyDownEvent) -> Option<KeyAction> {
        let modifiers = event.keystroke.modifiers;
        self.settings
            .keymap
            .bindings
            .iter()
            .find_map(|(action, binding)| {
                let primary_matches = if binding.primary {
                    if cfg!(target_os = "macos") {
                        modifiers.platform && !modifiers.control
                    } else {
                        modifiers.control
                    }
                } else {
                    modifiers.control && !modifiers.platform
                };
                (primary_matches
                    && modifiers.shift == binding.shift
                    && modifiers.alt == binding.alt
                    && event.keystroke.key.eq_ignore_ascii_case(&binding.key))
                .then_some(*action)
            })
    }
}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
