//! The palette owns just its query. Actions share the normal workspace handlers.
use super::*;
use crate::{FileView, NamedLayout};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::scroll::Scrollbar;

pub(super) struct Palette {
    input: Entity<InputState>,
    scroll: ScrollHandle,
    selected: usize,
    naming: bool,
    error: bool,
    locations: Option<Vec<crate::lsp::Location>>,
    lsp_error: bool,
    loading: bool,
}
#[derive(Clone)]
enum Choice {
    Action(KeyAction),
    Folder,
    Web(String),
    Inspect,
    Jump(usize, usize),
    History,
    Search,
    Save,
    Project(PathBuf),
    Layout(String),
    Remove(String),
    Tab(TabId),
    Split(SplitDirection, Target),
}
#[derive(Clone, Copy)]
enum Target {
    Terminal,
    Editor,
    Pick,
    View(FileView),
}

struct Row {
    label: String,
    hint: String,
    choice: Choice,
}

impl WorkspaceView {
    pub(super) fn open_palette(
        &mut self,
        naming: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_chrome_menus();
        self.command_mode = CommandMode::Browse;
        self.command_field = None;
        let placeholder = if naming {
            t!("palette.name")
        } else {
            t!("palette.title")
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        cx.subscribe_in(
            &input,
            window,
            |this, field, event: &InputEvent, window, cx| {
                let Some(p) = this.palette_state.as_mut().filter(|p| &p.input == field) else {
                    return;
                };
                match event {
                    InputEvent::Change => {
                        p.selected = 0;
                        p.scroll.scroll_to_item(0);
                        p.error = false;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        let selected = p.selected;
                        this.choose(selected, window, cx);
                    }
                    _ => {}
                }
            },
        )
        .detach();
        input.update(cx, |v, cx| v.focus(window, cx));
        self.palette_state = Some(Palette {
            input,
            scroll: ScrollHandle::new(),
            selected: 0,
            naming,
            error: false,
            locations: None,
            lsp_error: false,
            loading: false,
        });
        cx.notify();
    }

    #[cfg(feature = "visual-smoke")]
    pub(super) fn smoke_select(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self.palette_state.as_ref() {
            p.input
                .update(cx, |v, cx| v.set_value(query.to_owned(), window, cx));
            self.choose(0, window, cx);
        }
    }

    fn choices(&self, query: &str, cx: &App) -> Vec<Row> {
        use KeyAction::*;
        let query = query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut push = |label: String, choice: Choice| {
            let (hint, alias) = match &choice {
                Choice::Action(a) => (
                    self.settings
                        .keymap
                        .bindings
                        .get(a)
                        .map(|b| b.display(termior_store::Platform::current()))
                        .unwrap_or_default(),
                    format!("{a:?}"),
                ),
                Choice::Folder => (
                    if cfg!(target_os = "macos") {
                        "⌘O"
                    } else {
                        "Ctrl+O"
                    }
                    .to_string(),
                    "open folder".into(),
                ),
                Choice::Split(_, _) => (String::new(), "split".into()),
                Choice::Project(_) => (String::new(), "recent".into()),
                Choice::Layout(_) | Choice::Save | Choice::Remove(_) => {
                    (String::new(), "layout".into())
                }
                Choice::History => (String::new(), "git history".into()),
                _ => Default::default(),
            };
            let all = format!("{label} {hint} {alias}").to_lowercase();
            if query.split_whitespace().all(|w| all.contains(w)) {
                rows.push(Row {
                    label,
                    hint,
                    choice,
                });
            }
        };
        if let Some(locations) = self
            .palette_state
            .as_ref()
            .and_then(|s| s.locations.as_ref())
        {
            for row in locations {
                push(row.label.clone(), Choice::Jump(row.line, row.column));
            }
            return rows;
        }
        if self
            .active_editor()
            .and_then(|e| e.read(cx).path())
            .and_then(Path::extension)
            .is_some_and(|s| s == "py")
        {
            push(t!("palette.outline").to_string(), Choice::Inspect);
        }
        push(t!("ws.open_workspace").to_string(), Choice::Folder);
        for (key, label) in [
            (FileFinder, t!("slash.find")),
            (NewTerminalTab, t!("slash.terminal")),
            (NewEditorTab, t!("slash.editor")),
            (OpenSettings, t!("slash.settings")),
        ] {
            push(label.to_string(), Choice::Action(key));
        }
        push(t!("activity.git_history").to_string(), Choice::History);
        push(t!("ws.cmd_search_content").to_string(), Choice::Search);
        if self.layout_snapshot(cx).is_some() {
            push(t!("palette.save").to_string(), Choice::Save);
        }
        if let Some(terminal) = self.active_terminal() {
            for url in terminal.read(cx).localhost_urls().iter().rev().take(12) {
                if let Ok(url) = normalize_preview_url(url) {
                    push(
                        format!("{}   {url}", t!("ws.web_preview")),
                        Choice::Web(url),
                    );
                }
            }
        }
        for name in self.model.layouts.keys() {
            push(
                format!("{}   {name}", t!("palette.restore")),
                Choice::Layout(name.clone()),
            );
        }
        for path in &self.model.recent_projects {
            push(
                format!("{}   {}", t!("palette.recent"), path.display()),
                Choice::Project(path.clone()),
            );
        }
        if self.local_pane_tab() {
            let active = self.active_editor().and_then(|e| e.read(cx).path());
            for (dir, label) in [
                (SplitDirection::Right, t!("ws.split_right")),
                (SplitDirection::Down, t!("ws.split_down")),
            ] {
                let split = |name: SharedString| format!("{label}   ·   {name}");
                push(
                    split(t!("ws.tab_terminal")),
                    Choice::Split(dir, Target::Terminal),
                );
                push(split(t!("palette.file")), Choice::Split(dir, Target::Pick));
                push(
                    split(t!("ws.tab_editor")),
                    Choice::Split(dir, Target::Editor),
                );
                if let Some(path) = active {
                    if is_markdown_path(path) {
                        push(
                            split(t!("palette.preview")),
                            Choice::Split(dir, Target::View(FileView::Markdown)),
                        );
                    }
                    if path.starts_with(self.model.active_project_dir()) {
                        push(
                            split(t!("palette.changes")),
                            Choice::Split(dir, Target::View(FileView::Changes)),
                        );
                    }
                }
            }
        }
        for (key, label) in [
            (NewPrivateTerminal, t!("slash.private_terminal")),
            (NewPreviewTab, t!("ws.preview")),
            (ToggleSidebar, t!("slash.sidebar")),
            (FocusExplorer, t!("slash.explorer")),
            (SourceControlPanel, t!("slash.git")),
            (InlineSearch, t!("slash.search")),
            (ClosePaneOrTab, t!("slash.close")),
            (CommitStaged, t!("slash.commit")),
            (ToggleComposer, t!("ws.show_agent_panel")),
        ] {
            push(label.to_string(), Choice::Action(key));
        }
        for tab in self.model.tabs.iter().filter(|t| !t.private_terminal) {
            push(format!("→   {}", tab.title), Choice::Tab(tab.id));
        }
        for name in self.model.layouts.keys() {
            push(
                format!("{}   {name}", t!("palette.remove")),
                Choice::Remove(name.clone()),
            );
        }
        rows
    }

    pub(super) fn palette_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let Some(p) = &self.palette_state else {
            if self.configured_action(event) == Some(KeyAction::CommandPalette) {
                self.open_palette(false, window, cx);
                return true;
            }
            return false;
        };
        if p.input.read(cx).is_composing() {
            return false;
        }
        match key {
            "escape" => {
                self.palette_state = None;
                self.focus_active_pane(window, cx);
            }
            "up" | "down" if !p.naming => {
                let count = self.choices(&p.input.read(cx).value(), cx).len().max(1);
                let next = (p.selected + if key == "down" { 1 } else { count - 1 }) % count;
                p.scroll.scroll_to_item(next);
                if let Some(state) = self.palette_state.as_mut() {
                    state.selected = next;
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.palette_state else { return };
        let query = p.input.read(cx).value().trim().to_string();
        let choice = if p.naming {
            let Some(snapshot) = self.layout_snapshot(cx).filter(|_| {
                !query.is_empty()
                    && query.chars().count() <= 64
                    && !self.model.layouts.contains_key(&query)
            }) else {
                if let Some(state) = self.palette_state.as_mut() {
                    state.error = true;
                }
                cx.notify();
                return;
            };
            self.model.layouts.insert(query.clone(), snapshot);
            self.persist_workspace();
            self.palette_state = None;
            self.focus_active_pane(window, cx);
            cx.notify();
            return;
        } else {
            let Some(row) = self.choices(&query, cx).into_iter().nth(index) else {
                return;
            };
            row.choice
        };
        self.palette_state = None;
        self.focus_active_pane(window, cx);
        match choice {
            Choice::Action(action) => self.perform_key_action(action, window, cx),
            Choice::Jump(line, col) => {
                if let Some(e) = self.active_editor().cloned() {
                    e.update(cx, |e, cx| e.go_to(line, col, cx));
                }
            }
            Choice::Inspect => {
                let Some(editor) = self.active_editor().cloned() else {
                    return;
                };
                let Some(path) = editor.read(cx).path().map(PathBuf::from) else {
                    return;
                };
                let rev = editor.read(cx).revision();
                let text = editor.read(cx).text();
                self.open_palette(false, window, cx);
                let Some(state) = self.palette_state.as_mut() else {
                    return;
                };
                state.loading = true;
                state.locations = Some(Vec::new());
                let input = state.input.clone();
                cx.spawn(async move |this, cx| {
                    let rows = cx
                        .background_executor()
                        .spawn(async move { crate::lsp::inspect(&path, &text) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        let valid = this.active_editor() == Some(&editor)
                            && editor.read(cx).revision() == rev;
                        if let Some(state) =
                            this.palette_state.as_mut().filter(|p| p.input == input)
                        {
                            state.loading = false;
                            state.locations = Some(rows.filter(|_| valid).unwrap_or_else(|| {
                                state.lsp_error = true;
                                vec![]
                            }));
                            state.selected = 0;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Choice::Web(url) => self.create_preview_url(url, window, cx),
            Choice::Folder => self.open_workspace(window, cx),
            Choice::Search => {
                self.model.sidebar_panel = SidebarPanel::Explorer;
                self.model.sidebar_visible = true;
                self.begin_command(CommandMode::SearchContent, cx);
            }
            Choice::History => self.open_git_history(cx),
            Choice::Project(path) => {
                if path.is_dir() {
                    self.quick_start = false;
                    self.open_project_tab(path, window, cx);
                } else {
                    self.layout_error(window, cx);
                }
            }
            Choice::Save => self.open_palette(true, window, cx),
            Choice::Layout(name) => self.load_layout(&name, window, cx),
            Choice::Remove(name) => {
                self.model.layouts.remove(&name);
                self.persist_workspace();
            }
            Choice::Tab(id) => {
                self.activate_runtime(id, cx);
                self.focus_active_pane(window, cx);
            }
            Choice::Split(dir, Target::Pick) => {
                let origin = self.model.active_tab().map(|t| (t.id, t.layout.focused));
                let root = self.model.active_project_dir().to_owned();
                cx.spawn_in(window, async move |weak, cx| {
                    let Some(file) = rfd::AsyncFileDialog::new()
                        .set_directory(root)
                        .pick_file()
                        .await
                    else {
                        return;
                    };
                    let _ = weak.update_in(cx, |this, window, cx| {
                        if this.model.active_tab().map(|t| (t.id, t.layout.focused)) == origin {
                            this.add_pane(
                                dir,
                                Target::Editor,
                                Some(file.path().to_owned()),
                                window,
                                cx,
                            );
                        }
                    });
                })
                .detach();
            }
            Choice::Split(dir, target) => self.add_pane(dir, target, None, window, cx),
        }
        cx.notify();
    }

    fn layout_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(false, window, cx);
        if let Some(state) = self.palette_state.as_mut() {
            state.error = true;
        }
    }
    pub(super) fn palette_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.palette_state.as_ref()?;
        let p = &self.palette;
        let rows = if state.naming {
            Vec::new()
        } else {
            self.choices(&state.input.read(cx).value(), cx)
        };
        let width = (f32::from(window.viewport_size().width) - 32.).clamp(200., 560.);
        let height = (f32::from(window.viewport_size().height) - 150.).clamp(80., 342.);
        let selected = state.selected;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(ui::alpha(p.background, 0.48))
                .flex()
                .justify_center()
                .pt(px(50.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.palette_state = None;
                        this.focus_active_pane(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .w(px(width))
                        .h_auto()
                        .flex_none()
                        .self_start()
                        .bg(ui::color(p.chrome))
                        .rounded_lg()
                        .shadow_lg()
                        .border_1()
                        .border_color(ui::border(p))
                        .p_2()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Input::new(&state.input)
                                .cleanable(true)
                                .aria_label(t!("palette.title")),
                        )
                        .when(state.error || (!state.naming && rows.is_empty()), |el| {
                            el.child(div().p_2().child(if state.loading {
                                "…".into()
                            } else if state.lsp_error {
                                t!("palette.lsp_error")
                            } else if state.error {
                                t!("palette.unavailable")
                            } else {
                                t!("palette.empty")
                            }))
                        })
                        .when(!state.naming && !rows.is_empty(), |el| {
                            let count = rows.len();
                            let mut list = div()
                                .id("palette-list")
                                .track_scroll(&state.scroll)
                                .max_h(px(height))
                                .overflow_y_scroll();
                            for (index, row) in rows.into_iter().enumerate() {
                                list = list.child(
                                    div()
                                        .id(("palette-choice", index))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px_2()
                                        .gap_3()
                                        .h(px(34.))
                                        .rounded_md()
                                        .cursor_pointer()
                                        .when(index == selected, |el| {
                                            el.bg(ui::alpha(p.accent, 0.2))
                                        })
                                        .hover(|el| el.bg(ui::hover_wash(p)))
                                        .child(div().min_w_0().truncate().child(row.label))
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_xs()
                                                .text_color(ui::muted(p))
                                                .child(row.hint),
                                        )
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.choose(index, window, cx)
                                        })),
                                );
                            }
                            el.child(
                                div()
                                    .relative()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .child(list)
                                    .child(Scrollbar::vertical(&state.scroll)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(ui::muted(p))
                                    .px_2()
                                    .pt_1()
                                    .child(format!(
                                        "↑ ↓    ↵    Esc        {} / {count}",
                                        selected + 1
                                    )),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    fn local_pane_tab(&self) -> bool {
        self.model.active_tab().is_some_and(|t| {
            matches!(t.kind, TabKind::Terminal | TabKind::Editor)
                && !t.private_terminal
                && t.remote.is_none()
        })
    }
    pub(super) fn layout_snapshot(&self, cx: &App) -> Option<NamedLayout> {
        if !self.local_pane_tab() {
            return None;
        }
        let tab = self.model.active_tab()?;
        let mut files = tab.file_panes.clone();
        for (id, pane, editor) in self.documents(cx) {
            if id == tab.id {
                files.insert(pane.0, editor.read(cx).path().map(Path::to_owned));
            }
        }
        Some(NamedLayout {
            project: tab.project_dir.clone(),
            layout: tab.layout.clone(),
            files,
            views: tab.pane_views.clone(),
        })
    }
    pub(super) fn load_layout(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.model.layouts.get(name).cloned() else {
            return;
        };
        let panes = layout.layout.panes();
        if !layout.project.is_dir()
            || panes.len() > MAX_PANES_PER_TAB
            || !panes.contains(&layout.layout.focused)
            || layout.files.values().flatten().any(|p| !p.is_file())
            || layout
                .views
                .keys()
                .any(|id| !matches!(layout.files.get(id), Some(Some(_))))
        {
            self.layout_error(window, cx);
            return;
        }
        let kind = if panes.iter().all(|p| layout.files.contains_key(&p.0)) {
            TabKind::Editor
        } else {
            TabKind::Terminal
        };
        self.quick_start = false;
        let id = self.model.new_tab(kind, name, false);
        self.workspace_auth
            .authorize(&layout.project.to_string_lossy().replace('\\', "/"));
        self.model.set_active_project_dir(layout.project.clone());
        let Some(tab) = self.model.tab_mut(id) else {
            return;
        };
        tab.cwd = layout.project.clone();
        tab.layout = layout.layout;
        tab.file_panes = layout.files;
        tab.pane_views = layout.views;
        self.tabs.push(AppTab {
            id,
            panes: Default::default(),
        });
        self.activate_runtime(id, cx);
        for pane in panes {
            self.install_layout_pane(id, pane, Some(window), cx);
        }
        self.focus_active_pane(window, cx);
        self.persist_workspace();
        cx.notify();
    }
    fn add_pane(
        &mut self,
        dir: SplitDirection,
        target: Target,
        file: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.local_pane_tab() {
            return;
        }
        if !self.can_split_active(dir, window) {
            self.show_split_unavailable(Some(dir), cx);
            return;
        }
        let Some(snapshot) = self.layout_snapshot(cx) else {
            return;
        };
        let view = if let Target::View(view) = target {
            Some(view)
        } else {
            None
        };
        let path = if view.is_some() {
            let Some(p) = self.active_editor().and_then(|e| e.read(cx).path()) else {
                return;
            };
            Some(p.to_owned())
        } else {
            file
        };
        let Ok(pane) = self.model.split_active(dir) else {
            return;
        };
        let Some(tab) = self.model.active_tab_mut() else {
            return;
        };
        let id = tab.id;
        tab.terminal_hidden = false;
        tab.file_panes = snapshot.files;
        if matches!(target, Target::Terminal) {
            if tab.kind == TabKind::Editor {
                tab.kind = TabKind::Terminal;
                tab.resource = None;
                tab.cwd = tab.project_dir.clone();
            }
        } else {
            tab.file_panes.insert(pane.0, path);
            if let Some(view) = view {
                tab.pane_views.insert(pane.0, view);
            }
        }
        self.install_layout_pane(id, pane, Some(window), cx);
        self.focus_active_pane(window, cx);
        self.persist_workspace();
        cx.notify();
    }
    pub(super) fn restore_file_views(&mut self, cx: &mut Context<Self>) {
        let views: Vec<_> = self
            .model
            .tabs
            .iter()
            .filter(|t| t.remote.is_none())
            .flat_map(|t| t.pane_views.keys().map(|key| (t.id, PaneId(*key))))
            .collect();
        for (id, pane) in views {
            self.install_layout_pane(id, pane, None, cx);
        }
    }
    fn install_layout_pane(
        &mut self,
        id: TabId,
        pane: PaneId,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.model.tab(id) else {
            return;
        };
        let root = tab.project_dir.clone();
        let path = tab.file_panes.get(&pane.0).cloned();
        let view = tab.pane_views.get(&pane.0).copied();
        let content = match path {
            None => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    tab.panes.insert(
                        pane,
                        PaneContent::Placeholder(t!("empty.starting_terminal").into()),
                    );
                }
                self.spawn_terminal_into(
                    id,
                    pane,
                    Some(root),
                    false,
                    window.map(Window::window_handle),
                    None,
                    cx,
                );
                return;
            }
            Some(Some(path)) if view == Some(FileView::Changes) => {
                let Some(file) = path
                    .strip_prefix(&root)
                    .ok()
                    .map(|v| v.to_string_lossy().replace('\\', "/"))
                else {
                    return;
                };
                let auth = self.workspace_auth.clone();
                let worker_root = root.clone();
                let name = file.clone();
                let entity =
                    cx.new(|_| GitDiffView::working(file, ChangeGroup::Unstaged, String::new()));
                cx.subscribe(&entity, move |this, diff, action: &GitDiffAction, cx| {
                    if this.model.active_project_dir() == root {
                        this.handle_git_diff_action(&diff, action.clone(), cx);
                    }
                })
                .detach();
                let weak = entity.downgrade();
                cx.spawn(async move |_, cx| {
                    let patch = cx
                        .background_executor()
                        .spawn(async move {
                            GitRepository::open(&worker_root, &auth)
                                .and_then(|r| r.diff_file(&name, false))
                                .unwrap_or_else(|e| e.to_string())
                        })
                        .await;
                    let _ = weak.update(cx, |diff, cx| diff.set_patch(patch, cx));
                })
                .detach();
                PaneContent::GitDiff(entity)
            }
            Some(path) => {
                let existing = path.as_ref().and_then(|p| {
                    self.documents(cx)
                        .into_iter()
                        .find(|(_, _, e)| e.read(cx).path() == Some(p))
                        .map(|(_, _, e)| e)
                });
                let editor = existing.unwrap_or_else(|| {
                    let editor = match &path {
                        Some(p) => cx.new(|cx| EditorView::open(p, cx)),
                        None => cx.new(EditorView::untitled),
                    };
                    let (completer, enabled) = self.completion_config();
                    editor.update(cx, |e, _| {
                        e.set_directory(root);
                        e.set_preferences(
                            &self.settings.editor_theme_id,
                            self.settings.vim_mode,
                            completer,
                            enabled,
                        );
                    });
                    editor
                });
                if let (Some(FileView::Markdown), Some(path)) = (view, path) {
                    PaneContent::Markdown(cx.new(|cx| MarkdownPreviewView::new(path, editor, cx)))
                } else {
                    PaneContent::Editor(editor)
                }
            }
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            tab.panes.insert(pane, content);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn layout_roundtrip_shares_source_and_rejects_private_tabs(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let path = root.join("draft 中文.md");
        std::fs::write(&path, "# Heading").unwrap();
        let (ws, cx) = cx.add_window_view(|_, cx| {
            crate::updater::init(cx);
            WorkspaceView::from_startup(
                root.into(),
                false,
                (default_settings(), Some(root.to_owned()), None),
                cx,
            )
        });
        cx.simulate_resize(size(px(1400.), px(900.)));
        cx.update(|window, cx| {
            ws.update(cx, |v, cx| {
                v.open_file_at(path.clone(), Some((0, 2)), window, cx);
                v.model.sidebar_visible = false;
                v.model.composer_visible = false;
                let source = v.active_editor().unwrap().clone();
                v.add_pane(
                    SplitDirection::Right,
                    Target::View(FileView::Markdown),
                    None,
                    window,
                    cx,
                );
                let snapshot = v.layout_snapshot(cx).unwrap();
                assert_eq!(snapshot.layout.panes().len(), 2);
                assert_eq!(
                    snapshot.views.get(&snapshot.layout.focused.0),
                    Some(&FileView::Markdown)
                );
                v.model.layouts.insert("docs".into(), snapshot);
                let raw = serde_json::to_vec(&v.model).unwrap();
                let restored: WorkspaceState = serde_json::from_slice(&raw).unwrap();
                assert_eq!(restored.layouts, v.model.layouts);
                v.load_layout("docs", window, cx);
                let active = v.model.active.unwrap();
                assert_eq!(
                    v.documents(cx)
                        .into_iter()
                        .filter(|(id, _, doc)| *id == active && doc == &source)
                        .count(),
                    2
                );
                assert_eq!(v.model.recent_projects, vec![root.to_owned()]);
                assert_eq!(v.choices("git history", cx).len(), 1);
                v.model.new_tab(TabKind::Terminal, "private", true);
                v.model.set_active_project_dir(root.join("private"));
                v.model.remember_project();
                assert!(v.layout_snapshot(cx).is_none());
                assert_eq!(v.model.recent_projects, vec![root.to_owned()]);
            });
        });
    }
    #[test]
    fn repeated_switches_keep_recents_unique_and_bounded() {
        let mut state = WorkspaceState::new("base");
        state.new_tab(TabKind::Terminal, "a", false);
        for i in 0..10000 {
            state.set_active_project_dir(format!("root-{}", i % 20));
            state.remember_project();
        }
        assert_eq!(state.recent_projects.len(), 16);
        assert_eq!(state.recent_projects[0], PathBuf::from("root-19"));
        for _ in 0..100 {
            state.remember_project();
        }
        assert_eq!(state.recent_projects[1], PathBuf::from("root-18"));
    }
}
