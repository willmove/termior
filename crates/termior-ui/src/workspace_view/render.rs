//! 工作区视图的 GPUI 渲染、侧栏内容与背景图层。

use super::commands::CommandMode;
use super::explorer_actions::ExplorerContextTarget;
use super::helpers::{
    change_group_label, explorer_content_width, explorer_context_action_label,
    explorer_context_actions, explorer_entry_width, explorer_icon, explorer_tool_button,
    gpui_color, gpui_color_alpha, new_tab_menu_item, paired_tab_layout, shell_menu_item,
    sidebar_button, split_menu_item, status_color, status_label, terminal_menu_item,
    TerminalMenuAction,
};
use super::*;

use gpui::component::{scroll::Scrollbar, v_virtual_list};
use std::rc::Rc;

pub(super) struct ExplorerRows {
    rows: VisibleRows,
    sizes: Rc<Vec<Size<Pixels>>>,
    width: f32,
}

fn explorer_row_size() -> Size<Pixels> {
    size(px(0.), px(26.))
}

impl ExplorerRows {
    fn build(entries: &[FileEntry], tree: &TreeState) -> Self {
        let rows = VisibleRows::build(entries, tree.root(), |path| tree.is_expanded(path));
        let width =
            explorer_content_width(rows.rows().iter().map(|&entry| &entries[entry as usize]));
        Self {
            sizes: Rc::new(vec![explorer_row_size(); rows.len()]),
            rows,
            width,
        }
    }

    /// 可见行对应的条目下标，顺序即显示顺序。
    pub(super) fn rows(&self) -> &[u32] {
        self.rows.rows()
    }

    /// 条目当前的行号；不可见时为 None。
    pub(super) fn row_of(&self, entry: usize) -> Option<usize> {
        self.rows.row_of(entry)
    }

    /// 父条目下标；根级条目与不可达条目为 None。
    pub(super) fn parent_of(&self, entry: usize) -> Option<usize> {
        self.rows.parent_of(entry)
    }

    /// 按显示顺序排列的子条目。
    pub(super) fn children_of(&self, entry: usize) -> &[u32] {
        self.rows.children_of(entry)
    }

    /// 增量展开或折叠一个目录，返回可见行是否变化。
    ///
    /// 行顺序与尺寸表只拼接受影响的子树；内容宽度在展开时取最大值，折叠时只有
    /// 最宽的行被移除才整体重算。
    fn toggle(&mut self, entries: &[FileEntry], dir: usize, expanded: bool) -> bool {
        if expanded {
            let Some(range) = self.rows.expand(dir) else {
                return false;
            };
            if range.is_empty() {
                return false;
            }
            drop(Rc::make_mut(&mut self.sizes).splice(
                range.clone(),
                std::iter::repeat_n(explorer_row_size(), range.len()),
            ));
            let inserted = &self.rows.rows()[range];
            self.width = self.width.max(explorer_content_width(
                inserted.iter().map(|&entry| &entries[entry as usize]),
            ));
            true
        } else {
            let Some(removed) = self.rows.collapse(dir) else {
                return false;
            };
            if removed.is_empty() {
                return false;
            }
            let at = self.rows.row_of(dir).map_or(0, |row| row + 1);
            drop(Rc::make_mut(&mut self.sizes).drain(at..at + removed.len()));
            if removed
                .iter()
                .any(|&entry| explorer_entry_width(&entries[entry as usize]) >= self.width)
            {
                self.width = explorer_content_width(
                    self.rows
                        .rows()
                        .iter()
                        .map(|&entry| &entries[entry as usize]),
                );
            }
            true
        }
    }
}

impl WorkspaceView {
    // 可见行按展开状态增量维护；只有扫描根目录或替换索引时才整体重建。
    pub(super) fn visible_explorer_rows(&self) -> &ExplorerRows {
        self.explorer_rows.get_or_init(|| {
            let entries = self
                .explorer
                .as_ref()
                .map(|index| index.entries())
                .unwrap_or_default();
            ExplorerRows::build(entries, &self.explorer_tree)
        })
    }

    /// 切换目录展开状态，并让行缓存只拼接受影响的子树。
    ///
    /// entry 必须对应当前索引里的 path；对不上说明行元素来自被替换前的索引，
    /// 这时整表失效，下次访问时按新的展开状态重建。
    pub(super) fn toggle_explorer_dir(&mut self, entry: usize, path: PathBuf) {
        let expanded = self.explorer_tree.toggle_expanded(path.clone());
        let Some(entries) = self.explorer.as_ref().map(|index| index.entries()) else {
            return;
        };
        if !entries
            .get(entry)
            .is_some_and(|candidate| candidate.path == path)
        {
            self.explorer_rows.take();
            return;
        }
        if let Some(rows) = self.explorer_rows.get_mut() {
            rows.toggle(entries, entry, expanded);
        }
    }

    fn layout_element(
        &self,
        node: &LayoutNode,
        panes: &HashMap<PaneId, PaneContent>,
        focused: PaneId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.layout_element_at(node, panes, focused, Vec::new(), cx)
    }
    fn layout_element_at(
        &self,
        node: &LayoutNode,
        panes: &HashMap<PaneId, PaneContent>,
        focused: PaneId,
        path: Vec<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let multi_pane = panes.len() > 1;
        match node {
            LayoutNode::Pane { id } => {
                let pane_id = *id;
                let inactive = multi_pane && *id != focused;
                let content = panes
                    .get(id)
                    .map(|pane| pane.element(&self.palette))
                    .unwrap_or_else(|| {
                        empty_state_message(
                            Icon::Terminal,
                            t!("empty.pane_unavailable"),
                            None,
                            &self.palette,
                        )
                        .into_any_element()
                    });
                div()
                    .id(SharedString::from(format!("pane-{}", id.0)))
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    // 单 pane 不画焦点框；多 pane 时压暗非活动侧，活动侧不加装饰。
                    .when(inactive, |pane| pane.opacity(INACTIVE_PANE_OPACITY))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |workspace, _event, window, cx| {
                            if let Some(tab) = workspace.model.active_tab_mut() {
                                let _ = tab.layout.focus(pane_id);
                            }
                            workspace.focus_active_pane(window, cx);
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |workspace, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if let Some(tab) = workspace.model.active_tab_mut() {
                                let _ = tab.layout.focus(pane_id);
                            }
                            workspace.focus_active_pane(window, cx);
                            workspace.explorer_context_menu = None;
                            workspace.new_tab_menu = None;
                            let terminal = workspace
                                .tabs
                                .iter()
                                .find(|tab| Some(tab.id) == workspace.model.active)
                                .and_then(|tab| tab.panes.get(&pane_id))
                                .and_then(|pane| match pane {
                                    PaneContent::Terminal(terminal) => Some(terminal.clone()),
                                    _ => None,
                                });
                            workspace.pane_context_menu = Some(PaneContextMenu {
                                terminal,
                                position: event.position,
                            });
                            cx.notify();
                        }),
                    )
                    .child(content)
                    .into_any_element()
            }
            LayoutNode::Split {
                direction,
                ratio,
                first,
                second,
            } => {
                let mut first_path = path.clone();
                first_path.push(0);
                let mut second_path = path.clone();
                second_path.push(1);
                let first = self.layout_element_at(first, panes, focused, first_path, cx);
                let second = self.layout_element_at(second, panes, focused, second_path, cx);
                let ratio = ratio.clamp(0.1, 0.9);
                let horizontal = *direction == SplitDirection::Right;
                let axis = if horizontal {
                    gpui::Axis::Horizontal
                } else {
                    gpui::Axis::Vertical
                };
                let handle = gpui::component::resize_handle(
                    SharedString::from(format!("pane-divider-{path:?}")),
                    axis,
                )
                .on_drag(PaneDrag(path.clone()), |drag, _, _, cx| {
                    cx.new(|_| drag.clone())
                });
                // The model persists ratios, so use the split's own measured rectangle.
                // In particular a nested split must not divide a drag by the entire viewport.
                div()
                    .size_full()
                    .flex()
                    .when(!horizontal, |el| el.flex_col())
                    .on_drag_move(cx.listener(
                        move |ws, event: &gpui::DragMoveEvent<PaneDrag>, _, cx| {
                            if event.drag(cx).0 != path {
                                return;
                            }
                            let offset = event.event.position - event.bounds.origin;
                            let size = event.bounds.size;
                            let (delta, extent) = if horizontal {
                                (offset.x, size.width)
                            } else {
                                (offset.y, size.height)
                            };
                            if extent > px(0.) {
                                ws.resize_split_at(&path, f32::from(delta) / f32::from(extent), cx);
                            }
                        },
                    ))
                    .child(
                        div()
                            .flex_shrink_0()
                            .when(horizontal, |el| el.h_full().w(relative(ratio)))
                            .when(!horizontal, |el| el.w_full().h(relative(ratio)))
                            .child(first),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(second)
                            .child(handle),
                    )
                    .into_any_element()
            }
        }
    }
    fn explorer_row(
        &self,
        index: usize,
        active_path: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::component::list::ListItem> {
        let entry = self.explorer.as_ref()?.entries().get(index)?;
        let path = entry.path.clone();
        let right_path = path.clone();
        let selected = if self.files.selected.is_empty() {
            self.explorer_tree.selected() == Some(path.as_path())
        } else {
            self.files.selected.contains(&path)
        };
        let drag = gpui::ExternalPaths(if selected && !self.files.selected.is_empty() {
            self.files.selected.iter().cloned().collect()
        } else {
            vec![path.clone()].into()
        });
        let active = active_path == Some(path.as_path());
        let expanded = self.explorer_tree.is_expanded(&path);
        let is_dir = entry.is_dir;
        let icon = entry.icon;
        let label = entry
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&entry.relative)
            .to_owned();
        Some(
            termior_ui_kit::list_row(
                SharedString::from(format!("file-{}", entry.relative)),
                &self.palette,
                selected,
                0,
            )
            .h(px(26.))
            .pl(px(4. + entry.depth as f32 * 12.))
            .text_xs()
            .when(active, |row| row.bg(ui::alpha(self.palette.accent, 0.35)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .whitespace_nowrap()
                    .child(explorer_icon(icon, expanded, &self.palette))
                    .child(SharedString::from(label)),
            )
            .on_drag(drag, |paths, _, _, cx| {
                cx.new(|_| sftp_browser::FileDragPreview(paths.0[0].display().to_string()))
            })
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    this.explorer_context_menu = None;
                    let mods = event.modifiers();
                    if mods.control || mods.platform || mods.shift {
                        this.select_more(path.clone(), mods.shift, cx);
                        window.focus(&this.focus_handle, cx);
                        return;
                    }
                    this.files.selected.clear();
                    this.explorer_tree.select(path.clone());
                    if is_dir {
                        this.toggle_explorer_dir(index, path.clone());
                        window.focus(&this.focus_handle, cx);
                    } else {
                        this.open_editor(path.clone(), window, cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.show_explorer_context_menu(
                        if is_dir {
                            ExplorerContextTarget::Directory(right_path.clone())
                        } else {
                            ExplorerContextTarget::File(right_path.clone())
                        },
                        event.position,
                        window,
                        cx,
                    );
                }),
            ),
        )
    }
    fn sidebar_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let command_bar = if self.active_is_sftp_browser() {
            None
        } else {
            self.command_bar()
        };
        let message = self.command_message.clone().map(|message| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .child(SharedString::from(message))
        });
        let content = match self.model.sidebar_panel {
            SidebarPanel::Ssh => self.ssh_session_list(cx),

            SidebarPanel::Explorer => {
                if self.active_is_sftp_browser() {
                    div()
                        .p_2()
                        .text_xs()
                        .child(t!("ws.sftp_browser_hint"))
                        .into_any_element()
                } else if let Some(remote) = self.remote_explorer_content(cx) {
                    remote
                } else {
                    let toolbar = div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .mb_1()
                        .child(explorer_tool_button(
                            "explorer-find",
                            Icon::Search,
                            t!("explorer.find"),
                            &self.palette,
                            cx,
                            |this, cx| this.begin_command(CommandMode::FindFile, cx),
                        ))
                        .child(explorer_tool_button(
                            "explorer-search",
                            Icon::FileText,
                            t!("explorer.search"),
                            &self.palette,
                            cx,
                            |this, cx| this.begin_command(CommandMode::SearchContent, cx),
                        ))
                        .child(explorer_tool_button(
                            "explorer-new-file",
                            Icon::File,
                            t!("explorer.new_file"),
                            &self.palette,
                            cx,
                            |this, cx| this.begin_command(CommandMode::CreateFile, cx),
                        ))
                        .child(explorer_tool_button(
                            "explorer-new-dir",
                            Icon::Folder,
                            t!("explorer.new_directory"),
                            &self.palette,
                            cx,
                            |this, cx| this.begin_command(CommandMode::CreateDirectory, cx),
                        ))
                        .child(explorer_tool_button(
                            "explorer-refresh",
                            Icon::Refresh,
                            t!("explorer.refresh"),
                            &self.palette,
                            cx,
                            |this, cx| this.refresh_workspace_data(cx),
                        ));

                    let root_label = self
                        .explorer_requested_root
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| self.explorer_requested_root.display().to_string());
                    let active_path = self
                        .model
                        .active_tab()
                        .and_then(|tab| tab.resource.as_deref())
                        .map(PathBuf::from);
                    let rows = if self.command_mode == CommandMode::FindFile {
                        self.explorer
                            .as_ref()
                            .map(|index| {
                                index
                                    .fuzzy(&self.command_input, 80)
                                    .into_iter()
                                    .map(|hit| {
                                        let path = index.root().join(&hit.path);
                                        div()
                                            .id(SharedString::from(format!("find-{}", hit.path)))
                                            .px_2()
                                            .py_1()
                                            .text_xs()
                                            .cursor_pointer()
                                            .child(SharedString::from(hit.path))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.open_editor(path.clone(), window, cx)
                                                }),
                                            )
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default()
                            .into_iter()
                            .map(IntoElement::into_any_element)
                            .collect::<Vec<_>>()
                    } else if self.command_mode == CommandMode::SearchContent {
                        self.content_matches
                            .iter()
                            .map(|hit| {
                                let path = hit.path.clone();
                                div()
                                    .id(SharedString::from(format!(
                                        "search-{}-{}",
                                        path.display(),
                                        hit.line_number
                                    )))
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .child(SharedString::from(format!(
                                        "{}:{}  {}",
                                        path.strip_prefix(&self.explorer_requested_root)
                                            .unwrap_or(&path)
                                            .display(),
                                        hit.line_number,
                                        hit.line
                                    )))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            this.open_editor(path.clone(), window, cx)
                                        }),
                                    )
                            })
                            .map(IntoElement::into_any_element)
                            .collect()
                    } else {
                        let layout = self.visible_explorer_rows();
                        let rows = v_virtual_list(
                            cx.entity(),
                            "explorer-rows",
                            layout.sizes.clone(),
                            move |ws, range, _, cx| {
                                range
                                    .filter_map(|row| {
                                        let entry = *ws.visible_explorer_rows().rows().get(row)?;
                                        ws.explorer_row(entry as usize, active_path.as_deref(), cx)
                                    })
                                    .collect()
                            },
                        )
                        .track_scroll(&self.explorer_scroll)
                        .size_full();
                        if layout.rows().is_empty() {
                            vec![]
                        } else {
                            vec![div()
                                .relative()
                                .w_full()
                                .h_full()
                                .min_w(px(layout.width))
                                .child(rows)
                                .child(Scrollbar::vertical(&self.explorer_scroll))
                                .into_any_element()]
                        }
                    };
                    let background_target = ExplorerContextTarget::Workspace;
                    div()
                        .flex()
                        .flex_col()
                        .size_full()
                        .child(toolbar)
                        .when(self.quick_start, |view| {
                            view.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .flex_shrink_0()
                                    .text_sm()
                                    .mb_2()
                                    .p_2()
                                    .border_1()
                                    .border_color(ui::border(&self.palette))
                                    .rounded(px(tokens::radius::MD))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(t!("ws.quick_start"))
                                            .child(
                                                ui::icon_button(
                                                    "dismiss-start",
                                                    Icon::Close,
                                                    t!("ws.dismiss"),
                                                    &self.palette,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.quick_start = false;
                                                    cx.notify();
                                                })),
                                            ),
                                    )
                                    .child(
                                        ui::button(
                                            "start-folder",
                                            t!("ws.open_workspace"),
                                            ButtonKind::Primary,
                                            &self.palette,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.open_workspace(window, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        ui::button(
                                            "start-editor",
                                            t!("explorer.new_file"),
                                            ButtonKind::Subtle,
                                            &self.palette,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.quick_start = false;
                                                this.create_editor(window, cx);
                                            }),
                                        ),
                                    )
                                    .child(sidebar_button(
                                        t!("slash.settings"),
                                        "start-settings",
                                        &self.palette,
                                        cx,
                                        |this, cx| {
                                            let _ = this.open_settings_window(cx);
                                        },
                                    )),
                            )
                        })
                        .child(
                            div()
                                .px_1()
                                .pb_1()
                                .text_xs()
                                .text_color(ui::muted(&self.palette))
                                .child(SharedString::from(if self.explorer_deep_indexing {
                                    format!("{root_label}{}", t!("ws.explorer_footer_indexing"))
                                } else if self.explorer_index_incomplete {
                                    format!("{root_label}{}", t!("ws.explorer_footer_incomplete"))
                                } else {
                                    root_label.clone()
                                })),
                        )
                        .children(self.explorer_error.clone().map(|error| {
                            div()
                                .px_1()
                                .py_1()
                                .text_xs()
                                .text_color(gpui_color(self.palette.status[3]))
                                .child(SharedString::from(error))
                        }))
                        .children(
                            (self.explorer_index_incomplete && self.explorer_error.is_none()).then(
                                || {
                                    div()
                                        .px_1()
                                        .py_1()
                                        .text_xs()
                                        .text_color(ui::muted(&self.palette))
                                        .child(t!("explorer.index_incomplete"))
                                },
                            ),
                        )
                        .child({
                            let results_mode = matches!(
                                self.command_mode,
                                CommandMode::FindFile | CommandMode::SearchContent
                            );
                            div()
                                .relative()
                                .flex_1()
                                .min_h(px(0.0))
                                .w_full()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .id("explorer-scroll")
                                        .flex_1()
                                        .min_h(px(0.0))
                                        .overflow_x_scroll()
                                        .when(results_mode, |el| {
                                            el.overflow_y_scroll()
                                                .track_scroll(&self.explorer_results_scroll)
                                        })
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(
                                                move |this, event: &MouseDownEvent, window, cx| {
                                                    this.show_explorer_context_menu(
                                                        background_target.clone(),
                                                        event.position,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ),
                                        )
                                        .children(rows)
                                        .children(
                                            (self.explorer.is_some()
                                                && !self.explorer_deep_indexing
                                                && self.explorer.as_ref().is_some_and(|index| {
                                                    index.entries().is_empty()
                                                }))
                                            .then(|| {
                                                empty_hint(
                                                    t!("empty.no_visible_files"),
                                                    &self.palette,
                                                )
                                            }),
                                        ),
                                )
                                .when(results_mode, |el| {
                                    el.child(Scrollbar::vertical(&self.explorer_results_scroll))
                                })
                        })
                        .children(self.explorer_skipped_footer(cx))
                        .into_any_element()
                }
            }
            SidebarPanel::SourceControl => {
                let branch = self
                    .vcs_branch
                    .as_ref()
                    .and_then(|state| state.name.clone())
                    .unwrap_or_else(|| t!("ws.no_repository").to_string());
                let toolbar = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .mb_1()
                    .child(sidebar_button(
                        t!("git.stage_all"),
                        "git-stage-all",
                        &self.palette,
                        cx,
                        |this, cx| this.stage_all(cx),
                    ))
                    .child(sidebar_button(
                        t!("git.commit"),
                        "git-commit",
                        &self.palette,
                        cx,
                        |this, cx| this.begin_command(CommandMode::GitCommit, cx),
                    ))
                    .child(sidebar_button(
                        t!("git.fetch"),
                        "git-fetch",
                        &self.palette,
                        cx,
                        |this, cx| this.run_remote(RemoteOperation::Fetch, cx),
                    ))
                    .child(sidebar_button(
                        t!("git.pull"),
                        "git-pull",
                        &self.palette,
                        cx,
                        |this, cx| this.run_remote(RemoteOperation::PullFfOnly, cx),
                    ))
                    .child(sidebar_button(
                        t!("git.push"),
                        "git-push",
                        &self.palette,
                        cx,
                        |this, cx| this.run_remote(RemoteOperation::Push, cx),
                    ))
                    .child(sidebar_button(
                        t!("git.new_branch"),
                        "git-new-branch",
                        &self.palette,
                        cx,
                        |this, cx| this.begin_command(CommandMode::GitCreateBranch, cx),
                    ))
                    .child(sidebar_button(
                        t!("git.switch_branch"),
                        "git-switch-branch",
                        &self.palette,
                        cx,
                        |this, cx| this.begin_command(CommandMode::GitSwitchBranch, cx),
                    ));
                let sizes = Rc::new(vec![size(px(0.), px(28.)); self.vcs_status.len()]);
                let rows =
                    v_virtual_list(cx.entity(), "sidebar-changes", sizes, |ws, range, _, cx| {
                        range
                            .filter_map(|i| {
                                let file = ws.vcs_status.get(i)?;
                                let path = file.path.clone();
                                let group = file.group;
                                Some(
                                    termior_ui_kit::list_row(
                                        SharedString::from(format!("git-{group:?}-{path}")),
                                        &ws.palette,
                                        false,
                                        0,
                                    )
                                    .h(px(28.))
                                    .text_xs()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(SharedString::from(format!(
                                        "{}  {}",
                                        change_group_label(group),
                                        path
                                    )))
                                    .on_click(cx.listener(
                                        move |ws, _, _, cx| {
                                            ws.open_git_diff(path.clone(), group, cx)
                                        },
                                    )),
                                )
                            })
                            .collect()
                    })
                    .track_scroll(&self.changes_scroll)
                    .size_full();
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(tf!("ws.branch_label", "branch" => branch))
                    .child(toolbar)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(rows)
                            .child(Scrollbar::vertical(&self.changes_scroll)),
                    )
                    .into_any_element()
            }
            SidebarPanel::GitHistory => {
                let sizes = Rc::new(vec![size(px(0.), px(28.)); self.vcs_history.len()]);
                let rows =
                    v_virtual_list(cx.entity(), "sidebar-history", sizes, |ws, range, _, _| {
                        range
                            .filter_map(|i| {
                                let commit = ws.vcs_history.get(i)?;
                                Some(
                                    gpui::component::label::Label::new(SharedString::from(
                                        format!(
                                            "{}  {}",
                                            &commit.id[..7.min(commit.id.len())],
                                            commit.summary
                                        ),
                                    ))
                                    .h(px(28.))
                                    .text_xs()
                                    .whitespace_nowrap()
                                    .overflow_hidden(),
                                )
                            })
                            .collect()
                    })
                    .track_scroll(&self.history_scroll)
                    .size_full();
                let empty = self.vcs_history.is_empty().then(|| {
                    empty_hint(t!("empty.no_git_history"), &self.palette).into_any_element()
                });
                div()
                    .flex()
                    .flex_col()
                    .child(sidebar_button(
                        t!("git.open_full_history"),
                        "git-open-history",
                        &self.palette,
                        cx,
                        |this, cx| this.open_git_history(cx),
                    ))
                    .when(self.vcs_has_more, |el| {
                        el.child(sidebar_button(
                            t!("git.load_more"),
                            "git-load-more",
                            &self.palette,
                            cx,
                            |this, cx| this.more_history(cx),
                        ))
                    })
                    .size_full()
                    .when(empty.is_none(), |view| {
                        view.child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .child(rows)
                                .child(Scrollbar::vertical(&self.history_scroll)),
                        )
                    })
                    .children(empty)
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .children(command_bar)
            .children(message)
            .child(content)
            .into_any_element()
    }
    fn sync_terminal_context(&mut self, cx: &mut Context<Self>) -> (String, Option<String>) {
        if let Some((tab_id, remote)) = self
            .model
            .active_tab()
            .and_then(|tab| tab.remote.as_ref().map(|remote| (tab.id, remote.clone())))
        {
            // A remote OSC 7 is session-scoped metadata only: it follows this
            // tab's SFTP Explorer and never mutates local cwd/project_dir.
            let reported_cwd = self
                .active_terminal()
                .and_then(|terminal| terminal.read(cx).latest_cwd().map(str::to_owned));
            if let Some(path) = reported_cwd.filter(|path| path.starts_with('/')) {
                let changed = self.remote_terminal_cwds.get(&tab_id) != Some(&path);
                if changed && termior_ssh::quote_sftp_path(&path).is_ok() {
                    self.remote_terminal_cwds.insert(tab_id, path.clone());
                    self.remote_explorer_paths.insert(tab_id, path.clone());
                    self.schedule_remote_explorer_scan(tab_id, remote.profile.clone(), path, cx);
                }
            }
            let label = tf!(
                "ws.remote_context",
                "kind" => format!("{:?}", remote.kind),
                "user" => remote.profile.user.clone(),
                "host" => remote.profile.host.clone()
            )
            .to_string();
            self.composer.update(cx, |composer, _| {
                composer.update_terminal_context(String::new(), String::new(), None)
            });
            return (label, None);
        }
        let terminal = self.active_terminal().cloned();
        let cwd = terminal
            .as_ref()
            .and_then(|terminal| terminal.read(cx).latest_cwd().map(str::to_owned));
        let preview = terminal
            .as_ref()
            .and_then(|terminal| terminal.read(cx).localhost_urls().last().cloned());
        let recent_output = terminal
            .as_ref()
            .map(|terminal| terminal.read(cx).recent_text())
            .unwrap_or_default();
        let command_reference = terminal
            .as_ref()
            .and_then(|terminal| terminal.read(cx).recent_commands().last().cloned());
        if let Some(cwd) = &cwd {
            // 只同步 shell 当前目录；Explorer/Git 跟随的是 project_dir，
            // shell 的 cd 漂移不得拖动项目锚点。
            // OSC 7 inside WSL reports Linux paths. Never persist a bare
            // "/tmp" as the cwd of a Windows process or use it as a grant.
            let tab = self.model.active_tab();
            let path = if cwd.starts_with('/') && tab.is_some_and(|t| t.wsl.is_some()) {
                let project = self.model.active_project_dir();
                termior_terminal_core::shell_integration::wsl_project(project)
                    .map(|(name, _)| {
                        PathBuf::from(format!(r"\\wsl.localhost\{name}{}", cwd.replace('/', r"\")))
                    })
                    .filter(|p| self.workspace_auth.is_authorized(&p.to_string_lossy()))
                    .unwrap_or_else(|| project.to_owned())
            } else {
                PathBuf::from(cwd)
            };
            self.model.set_active_cwd(path);
        }
        let resolved_cwd = cwd.unwrap_or_else(|| {
            self.model
                .active_project_dir()
                .to_string_lossy()
                .into_owned()
        });
        self.composer.update(cx, |composer, _| {
            composer.update_terminal_context(resolved_cwd.clone(), recent_output, command_reference)
        });
        (resolved_cwd, preview)
    }
}

impl WorkspaceView {
    /// 计算当前背景图层（FR-THEME-05）。渲染帧同步调用，不阻塞。
    ///
    /// - 无有效路径 → [`BackgroundLayer::None`]（优雅回退到 `palette.background` 纯色）。
    /// - `blur == 0` → [`BackgroundLayer::Path`]：直接交给 `gpui::img(path)`，走 gpui 自带资源缓存。
    /// - `blur > 0` → [`BackgroundLayer::Blurred`]：用 [`BackgroundImageCache`] 的离屏模糊纹理；
    ///   若缓存未就绪则返回 `Blurred(None)`（首帧先留白，后台解码完成后 `cx.notify` 触发重绘）。
    ///
    /// 调用方应在渲染前先调 [`Self::request_background_decode`] 触发后台解码（键变化才真正跑）。
    fn background_layer(&self) -> BackgroundLayer {
        let Some(path) = self
            .settings
            .background
            .image_path
            .as_ref()
            .map(PathBuf::from)
            .filter(|path| path.is_file())
        else {
            return BackgroundLayer::None;
        };
        let opacity = self.settings.background.opacity.clamp(0.0, 1.0);
        let blur = self.settings.background.blur.clamp(0.0, 64.0);
        if blur <= 0.0 {
            BackgroundLayer::Path { path, opacity }
        } else {
            BackgroundLayer::Blurred {
                opacity,
                texture: self.background_cache.current(),
            }
        }
    }

    /// 若背景键（路径/模糊半径）变化，启动后台解码 + 模糊，完成后回填缓存并重绘。
    /// 键不变则空操作（满足 spec「解码一次缓存」「不做逐帧后处理」）。
    fn request_background_decode(&mut self, cx: &mut Context<Self>) {
        let path = match self
            .settings
            .background
            .image_path
            .as_ref()
            .map(PathBuf::from)
            .filter(|path| path.is_file())
        {
            Some(path) => path,
            None => {
                // 无背景图：清空缓存键，下次配置了图才会解码。
                if self.background_cache.current_key().is_some() {
                    self.background_cache.begin(PathBuf::new(), 0.0);
                }
                return;
            }
        };
        let blur = self.settings.background.blur.clamp(0.0, 64.0);
        if !self.background_cache.needs(&path, blur) {
            return;
        }
        self.background_cache.begin(path.clone(), blur);
        let path_for_task = path.clone();
        // 后台线程解码 + 模糊（CPU 密集，不阻塞 UI 线程）；完成后回填缓存并重绘。
        // oneshot channel 适合「线程 → async 单次回传」；线程侧 `send` 不阻塞。
        cx.spawn(async move |this, cx| {
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let result = crate::background_image::decode_and_blur(&path_for_task, blur);
                let _ = tx.send(result);
            });
            let result = rx.await.ok().flatten();
            this.update(cx, |this, cx| {
                let blur = this.settings.background.blur.clamp(0.0, 64.0);
                if this.background_cache.store(&path, blur, result) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

/// 背景图层计算结果（见 [`WorkspaceView::background_layer`]）。
enum BackgroundLayer {
    /// 无背景图：渲染层只保留纯色背景。
    None,
    /// 未模糊：直接用文件路径，由 gpui 资源缓存异步加载（现有路径）。
    Path { path: PathBuf, opacity: f32 },
    /// 已模糊：用离屏缓存的 [`gpui::RenderImage`] 纹理；`texture` 为 `None` 表示尚未解码完成。
    Blurred {
        opacity: f32,
        texture: Option<std::sync::Arc<gpui::RenderImage>>,
    },
}

/// 把 [`BackgroundLayer`] 转成可绘制的背景元素（铺满、Cover、按透明度叠加）。
/// `None` / 未就绪的 `Blurred(None)` 返回 `None`，由渲染层保留纯色背景（优雅回退）。
fn background_layer_element(layer: BackgroundLayer) -> Option<gpui::AnyElement> {
    match layer {
        BackgroundLayer::None => None,
        BackgroundLayer::Path { path, opacity } => Some(
            gpui::img(path)
                .absolute()
                .size_full()
                .object_fit(gpui::ObjectFit::Cover)
                .opacity(opacity)
                .into_any_element(),
        ),
        BackgroundLayer::Blurred { opacity, texture } => texture.map(|image| {
            gpui::img(image)
                .absolute()
                .size_full()
                .object_fit(gpui::ObjectFit::Cover)
                .opacity(opacity)
                .into_any_element()
        }),
    }
}

impl gpui::Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if IDLE_REDRAW_ARMED.load(Ordering::Relaxed) {
            IDLE_REDRAW_FRAMES.fetch_add(1, Ordering::Relaxed);
        }
        let system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        if self.system_is_dark != system_is_dark {
            self.system_is_dark = system_is_dark;
            if self.settings.appearance == termior_store::settings::Appearance::FollowSystem {
                self.sync_theme_index();
                self.recompute_palette(cx);
            }
        }
        self.observe_documents(cx);
        self.prepare_command_field(window, cx);
        self.process_agent_updates(window, cx);
        for action in std::mem::take(&mut self.pending_composer_actions) {
            cx.defer_in(window, move |this, window, cx| {
                this.perform_key_action(action, window, cx)
            });
        }
        for agent in std::mem::take(&mut self.pending_cli_launches) {
            cx.defer_in(window, move |this, window, cx| {
                this.launch_cli_agent(agent, window, cx)
            });
        }
        let (cwd, preview_url) = self.sync_terminal_context(cx);
        let p = self.palette.clone();
        let active = self.model.active;
        // 焦点 pane 是 Markdown 编辑器时才显示“预览”，与 request_markdown_preview 的判定一致
        // （分栏时标签资源与焦点 pane 可能不同，避免出现点了没反应的按钮）。
        let markdown_source_active = self
            .active_editor()
            .is_some_and(|editor| editor.read(cx).path().is_some_and(is_markdown_path));
        let markdown_preview_active = active
            .and_then(|id| self.model.tabs.iter().find(|tab| tab.id == id))
            .is_some_and(|tab| tab.kind == TabKind::Markdown);
        // 焦点 pane 是 HTML 文档时提供“在浏览器打开”入口（文件路径来自用户自己的工作区）。
        let html_file_path = self
            .active_editor()
            .and_then(|editor| editor.read(cx).path())
            .filter(|path| is_html_path(path))
            .map(|path| path.to_path_buf());
        use gpui::component::{
            tab::{Tab, TabBar},
            Sizable, TitleBar,
        };
        let selected_index = self
            .model
            .tabs
            .iter()
            .position(|tab| Some(tab.id) == active)
            .unwrap_or_default();
        let target = (selected_index, active, window.viewport_size().width);
        if self.tab_scroll_target != Some(target) {
            self.tab_scroll_target = Some(target);
            self.tab_scroll.scroll_to_item(selected_index);
        }
        let viewport = f32::from(window.viewport_size().width);
        let tab_buttons = self
            .model
            .tabs
            .iter()
            .map(|tab| {
                let id = tab.id;
                let close_id = SharedString::from(format!("tab-close-{}", id.0));
                let close = ui::icon_button(close_id, Icon::Close, t!("chrome.close_tab"), &p)
                    .xsmall()
                    .debug_selector(move || format!("tab-close-{}", id.0))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_tab(id, window, cx);
                    }));
                Tab::new()
                    .debug_selector(move || format!("tab-header-{}", id.0))
                    .label(SharedString::from(if self.tab_dirty(id, cx) {
                        format!("● {}", tab.title)
                    } else {
                        tab.title.clone()
                    }))
                    .suffix(close)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_runtime(id, cx);
                        this.focus_active_pane(window, cx);
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(id, window, cx);
                        }),
                    )
            })
            .collect::<Vec<_>>();
        let workspace_handle = cx.entity();
        let new_tab_button = gpui::component::h_flex()
            .flex_none()
            .ml_1()
            .child(
                ui::icon_button("new-tab", Icon::Plus, t!("chrome.new_terminal_tab"), &p).on_click(
                    cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.request_new_terminal(Some(event.position()), window, cx);
                    }),
                ),
            )
            .child(
                ui::icon_button(
                    "new-tab-menu-toggle",
                    Icon::ChevronDown,
                    t!("ws.open_new_tab_menu"),
                    &p,
                )
                .aria_expanded(self.new_tab_menu.is_some())
                .xsmall()
                .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.explorer_context_menu = None;
                    this.pane_context_menu = None;
                    this.new_tab_menu = this.new_tab_menu.is_none().then(|| event.position());
                    cx.notify();
                })),
            );
        let (sidebar_icon, sidebar_label) = if self.model.sidebar_visible {
            (Icon::PanelLeftClose, t!("ws.hide_sidebar"))
        } else {
            (Icon::PanelLeft, t!("ws.show_sidebar"))
        };
        let toggle_sidebar_button = ui::icon_button(
            "titlebar-toggle-sidebar",
            sidebar_icon,
            self.settings
                .keymap
                .bindings
                .get(&KeyAction::ToggleSidebar)
                .map_or_else(
                    || sidebar_label.to_string(),
                    |binding| {
                        format!(
                            "{}  ({})",
                            sidebar_label,
                            binding.display(termior_store::Platform::current())
                        )
                    },
                ),
            &p,
        )
        .accessibility_label(sidebar_label)
        .aria_expanded(self.model.sidebar_visible)
        .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)));

        // 源码/预览上下文按钮：按当前文档类型出现在标题栏右上方，而非藏在“+”下拉里。
        let preview_controls = {
            let mut buttons: Vec<AnyElement> = Vec::new();
            if markdown_source_active || markdown_preview_active {
                let (glyph, label) = if markdown_source_active {
                    (Icon::FileCode, t!("ws.preview"))
                } else {
                    (Icon::FileText, t!("ws.source"))
                };
                let hover_bg = ui::hover_wash(&p);
                let id = "preview-toggle-markdown";
                buttons.push(
                    div()
                        .id(id)
                        .group(id)
                        .aria_label(label.clone())
                        .h(px(tokens::height::REGULAR))
                        .px(px(tokens::space::SM))
                        .flex()
                        .items_center()
                        .gap(px(tokens::space::XS))
                        .rounded(px(tokens::radius::MD))
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_bg))
                        .child(ui::icon(
                            glyph,
                            icon_size::SM,
                            gpui_color_alpha(p.foreground, 0.72),
                        ))
                        .child(label.clone())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _event, window, cx| {
                                this.toggle_markdown_preview(window, cx);
                            }),
                        )
                        .into_any_element(),
                );
            }
            if let Some(url) = preview_url.clone() {
                let hover_bg = ui::hover_wash(&p);
                let id = "preview-toggle-web";
                buttons.push(
                    div()
                        .id(id)
                        .group(id)
                        .aria_label(t!("ws.web_preview"))
                        .h(px(tokens::height::REGULAR))
                        .px(px(tokens::space::SM))
                        .flex()
                        .items_center()
                        .gap(px(tokens::space::XS))
                        .rounded(px(tokens::radius::MD))
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_bg))
                        .child(ui::icon(
                            Icon::FileText,
                            icon_size::SM,
                            gpui_color_alpha(p.foreground, 0.72),
                        ))
                        .child(t!("ws.web_preview"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _event, window, cx| {
                                this.create_preview_url(url.clone(), window, cx);
                            }),
                        )
                        .into_any_element(),
                );
            }
            if let Some(path) = html_file_path {
                let hover_bg = ui::hover_wash(&p);
                let id = "preview-toggle-browser";
                buttons.push(
                    div()
                        .id(id)
                        .group(id)
                        .aria_label(t!("action.open_in_browser"))
                        .h(px(tokens::height::REGULAR))
                        .px(px(tokens::space::SM))
                        .flex()
                        .items_center()
                        .gap(px(tokens::space::XS))
                        .rounded(px(tokens::radius::MD))
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_bg))
                        .child(ui::icon(
                            Icon::FileCode,
                            icon_size::SM,
                            gpui_color_alpha(p.foreground, 0.72),
                        ))
                        .child(t!("ws.open_in_browser"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_this, _event, _window, _cx| {
                                let _ = open_local_file(&path);
                            }),
                        )
                        .into_any_element(),
                );
            }
            if buttons.is_empty() {
                None
            } else {
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .children(buttons)
                        .into_any_element(),
                )
            }
        };

        let active_layout = {
            let runtime_ids: Vec<TabId> = self.tabs.iter().map(|tab| tab.id).collect();
            paired_tab_layout(&self.model, &runtime_ids).cloned()
        };
        let active_content = if self.active_is_sftp_browser() {
            self.sftp_browser_content(cx)
        } else {
            active_layout
                .and_then(|layout| {
                    let id = self.model.active?;
                    let tab = self.tabs.iter().find(|tab| tab.id == id)?;
                    Some(self.layout_element(&layout.root, &tab.panes, layout.focused, cx))
                })
                .unwrap_or_else(|| {
                    empty_state_message(
                        Icon::Terminal,
                        t!("empty.no_tabs"),
                        Some(t!("empty.no_tabs_detail")),
                        &p,
                    )
                    .into_any_element()
                })
        };
        let sidebar = if self.model.sidebar_visible {
            div()
                .flex()
                .flex_row()
                .w(px(self.model.sidebar_width))
                .h_full()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w(px(44.0))
                        .items_center()
                        .gap_2()
                        .pt_2()
                        .bg(gpui_color(p.panel))
                        .border_r_1()
                        .border_color(ui::border(&p))
                        .children(
                            [
                                (Icon::Terminal, SidebarPanel::Ssh, t!("activity.ssh")),
                                (Icon::Files, SidebarPanel::Explorer, t!("activity.explorer")),
                                (
                                    Icon::GitBranch,
                                    SidebarPanel::SourceControl,
                                    t!("activity.source_control"),
                                ),
                                (
                                    Icon::GitCommit,
                                    SidebarPanel::GitHistory,
                                    t!("activity.git_history"),
                                ),
                            ]
                            .into_iter()
                            .map(|(glyph, panel, label)| {
                                let selected = self.model.sidebar_panel == panel;
                                let tint = if selected {
                                    gpui_color(p.accent)
                                } else {
                                    ui::muted(&p)
                                };
                                div()
                                    .id(SharedString::from(format!("sidebar-{panel:?}")))
                                    .aria_label(label.clone())
                                    .tooltip({
                                        let palette = p.clone();
                                        let tooltip_label = label.clone();
                                        move |_window, cx| {
                                            Tooltip::view(tooltip_label.clone(), &palette, cx)
                                        }
                                    })
                                    .w(px(32.0))
                                    .h(px(32.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .when(selected, |button| button.bg(ui::selected_wash(&p)))
                                    .when(!selected, |button| {
                                        let wash = ui::hover_wash(&p);
                                        button.hover(move |style| style.bg(wash))
                                    })
                                    .child(ui::icon(glyph, icon_size::MD, tint))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _event, _window, cx| {
                                            this.model.sidebar_panel = panel;
                                            this.model.sidebar_visible = true;
                                            cx.notify();
                                        }),
                                    )
                            }),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .p_2()
                        .child(self.sidebar_content(cx)),
                )
                .child(
                    div().relative().w(px(5.0)).h_full().flex_shrink_0().child(
                        gpui::component::resize_handle::<(), PaneDrag>(
                            "sidebar-resize-handle",
                            gpui::Axis::Horizontal,
                        )
                        .inside(gpui::component::resizable::HandleEdge::Trailing)
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::start_sidebar_resize)),
                    ),
                )
                .into_any_element()
        } else {
            div().w(px(0.0)).into_any_element()
        };

        // 触发后台解码（键变化才真正跑）；再同步取当前图层（命中即用，否则优雅回退）。
        self.request_background_decode(cx);
        let background_layer = self.background_layer();
        let agent_indicators = self
            .notification_router
            .bell_items()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let bell_count = agent_indicators
            .iter()
            .filter(|i| !matches!(i.status, AgentStatus::Finished | AgentStatus::Exited))
            .count();
        let bell_needs_attention = agent_indicators.iter().any(|indicator| {
            matches!(
                indicator.status,
                AgentStatus::Attention | AgentStatus::Error
            )
        });
        let ai_status = agent_indicators
            .iter()
            .find(|indicator| {
                matches!(
                    indicator.status,
                    AgentStatus::Working
                        | AgentStatus::Started
                        | AgentStatus::Attention
                        | AgentStatus::Error
                )
            })
            .map(|indicator| indicator.status)
            .or_else(|| agent_indicators.first().map(|indicator| indicator.status))
            .unwrap_or(AgentStatus::Finished);
        let ai_tools_running = agent_indicators
            .iter()
            .filter(|indicator| {
                matches!(
                    indicator.status,
                    AgentStatus::Working | AgentStatus::Started
                )
            })
            .count();
        self.model.ai_tools_running = ai_tools_running;
        let git_branch_label = self
            .vcs_branch
            .as_ref()
            .and_then(|branch| {
                branch
                    .name
                    .clone()
                    .or_else(|| branch.detached.then(|| t!("ws.git_detached").to_string()))
            })
            .unwrap_or_else(|| t!("ws.git_no_branch").to_string());
        let status_left = self.active_editor().map_or_else(
            || self.status_context_label(&cwd, cx),
            |editor| {
                let v = editor.read(cx);
                let (line, col) = v.cursor_line_col();
                format!("{}:{}  ·  {}", line + 1, col + 1, v.title())
            },
        );
        let tunnel_chip = self.render_tunnel_chip(&p, cx);
        let tunnel_popover = self.render_tunnel_popover(&p, cx);
        let workspace_name = self
            .model
            .active_project_dir()
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| t!("ws.workspace").into());
        let width = f32::from(window.viewport_size().width);
        let compact = width < 760.;
        let root = self.model.active_project_dir();
        let project_host =
            termior_terminal_core::shell_integration::wsl_project(root).map(|(d, _)| d);
        let shell_host = self.model.active_tab().and_then(|tab| tab.wsl.as_ref());
        let host = match (&project_host, shell_host) {
            (Some(d), _) => format!("WSL · {d}"),
            (None, Some(d)) => format!("{} / WSL · {d}", t!("ws.local_host")),
            _ => t!("ws.local_host").to_string(),
        };
        let project_hint = SharedString::from(format!(
            "{host} · {}\n{}",
            root.display(),
            t!("ws.open_workspace_hint")
        ));
        let workspace_name = format!("{host} · {workspace_name}");
        let bell_rows = agent_indicators
            .into_iter()
            .map(|indicator| {
                let tab_id = indicator.tab_id;
                div()
                    .id(SharedString::from(format!("agent-state-{}", indicator.id)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .cursor_pointer()
                    .border_b_1()
                    .border_color(ui::border(&p))
                    .child(SharedString::from(indicator.title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(gpui_color(status_color(&p, indicator.status)))
                            .child(status_label(indicator.status)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |workspace, _event, window, cx| {
                            workspace.open_agent_surface(tab_id, window, cx)
                        }),
                    )
            })
            .collect::<Vec<_>>();
        let bell_panel = self.bell_open.then(|| {
            div()
                .id("agent-bell-panel")
                .flex()
                .flex_col()
                .bg(gpui_color(p.overlay))
                .border_b_1()
                .border_color(ui::border(&p))
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .text_sm()
                        .child(t!("chrome.agent_activity")),
                )
                .children(bell_rows)
                .with_animation(
                    "bell-panel-fade-in",
                    Animation::new(UI_FADE_IN).with_easing(ease_in_out),
                    |style, delta| style.opacity(delta),
                )
        });
        let toast_elements = self
            .toasts
            .clone()
            .into_iter()
            .map(|toast| {
                let id = toast.id;
                let target = toast.notification.target;
                let color = status_color(&p, toast.notification.status);
                div()
                    .id(SharedString::from(format!("agent-toast-{id}")))
                    .mx_3()
                    .mt_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(gpui_color(color))
                    .bg(gpui_color(p.elevated))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(SharedString::from(toast.notification.title))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(gpui_color(color))
                                    .child(status_label(toast.notification.status)),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .child(SharedString::from(toast.notification.body)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |workspace, _event, window, cx| {
                            workspace.toasts.retain(|toast| toast.id != id);
                            workspace.open_notification_target(target, window, cx);
                        }),
                    )
                    .with_animation(
                        SharedString::from(format!("toast-fade-{id}")),
                        Animation::new(UI_FADE_IN).with_easing(ease_in_out),
                        |style, delta| style.opacity(delta),
                    )
            })
            .collect::<Vec<_>>();
        let ssh_context_menu = self.ssh_session_menu(cx);
        let ssh_group_menu = self.ssh_group_menu(cx);
        let explorer_context_menu = self.explorer_context_menu.clone().map(|menu| {
            anchored().position(menu.position).child(
                menu_panel(&p)
                    .id("explorer-context-menu")
                    .w(px(220.0))
                    .children(explorer_context_actions(&menu.target).iter().copied().map(
                        |action| {
                            div()
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .hover({
                                    let wash = ui::hover_wash(&p);
                                    move |style| style.bg(wash)
                                })
                                .child(explorer_context_action_label(action))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _event, window, cx| {
                                        cx.stop_propagation();
                                        this.handle_explorer_context_action(action, window, cx);
                                    }),
                                )
                        },
                    ))
                    .with_animation(
                        "explorer-menu-fade-in",
                        Animation::new(UI_FADE_IN).with_easing(ease_in_out),
                        |style, delta| style.opacity(delta),
                    ),
            )
        });
        let can_split_right = self.can_split_active(SplitDirection::Right, window);
        let can_split_down = self.can_split_active(SplitDirection::Down, window);
        let has_multiple_panes = self.active_pane_count() > 1;
        let new_tab_menu = self.new_tab_menu.map(|position| {
            anchored().position(position).child(
                menu_panel(&p)
                    .id("new-tab-menu")
                    .w(px(220.0))
                    .child(new_tab_menu_item(
                        t!("ws.tab_terminal"),
                        "new-tab-terminal",
                        true,
                        NewTabAction::Terminal,
                        &p,
                        cx,
                    ))
                    .child(new_tab_menu_item(
                        t!("ws.tab_editor"),
                        "new-tab-editor",
                        true,
                        NewTabAction::Editor,
                        &p,
                        cx,
                    ))
                    .child(new_tab_menu_item(
                        t!("ws.new_tab_ssh"),
                        "new-tab-ssh",
                        true,
                        NewTabAction::Ssh,
                        &p,
                        cx,
                    ))
                    .with_animation(
                        "new-tab-menu-fade-in",
                        Animation::new(UI_FADE_IN).with_easing(ease_in_out),
                        |style, delta| style.opacity(delta),
                    ),
            )
        });
        // 新建终端 shell 选择器（`shell_prompt` 开启时替代直接创建）：默认项 +
        // 后台探测到的 shell（含 WSL 发行版）。列表异步刷新，先渲染已有缓存。
        let shell_menu =
            self.shell_menu.map(|position| {
                anchored().position(position).child(
                    menu_panel(&p)
                        .id("shell-picker-menu")
                        .w(px(280.0))
                        .child(
                            div()
                                .id("shell-picker-title")
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(ui::muted(&p))
                                .child(t!("ws.choose_shell")),
                        )
                        .child(shell_menu_item(
                            crate::shell_select::ShellOption::Default,
                            "shell-menu-default",
                            &p,
                            cx,
                        ))
                        .children(self.discovered_shells.iter().enumerate().map(
                            |(index, shell)| {
                                shell_menu_item(
                                    crate::shell_select::ShellOption::from(shell),
                                    SharedString::from(format!("shell-menu-{index}")),
                                    &p,
                                    cx,
                                )
                            },
                        ))
                        .with_animation(
                            "shell-menu-fade-in",
                            Animation::new(UI_FADE_IN).with_easing(ease_in_out),
                            |style, delta| style.opacity(delta),
                        ),
                )
            });
        let pane_context_menu = self.pane_context_menu.clone().map(|menu| {
            anchored().position(menu.position).child(
                menu_panel(&p)
                    .id("pane-context-menu")
                    .w(px(240.0))
                    .when_some(menu.terminal, |panel, terminal| {
                        let can_copy = terminal.read(cx).has_selection();
                        let has_failed = terminal.read(cx).has_failed_command();
                        panel
                            .child(terminal_menu_item(
                                t!("ws.copy"),
                                "terminal-copy",
                                can_copy,
                                TerminalMenuAction::Copy,
                                terminal.clone(),
                                &p,
                                cx,
                            ))
                            .child(terminal_menu_item(
                                t!("ws.paste"),
                                "terminal-paste",
                                true,
                                TerminalMenuAction::Paste,
                                terminal.clone(),
                                &p,
                                cx,
                            ))
                            .child(terminal_menu_item(
                                t!("ws.select_all"),
                                "terminal-select-all",
                                true,
                                TerminalMenuAction::SelectAll,
                                terminal.clone(),
                                &p,
                                cx,
                            ))
                            .child(terminal_menu_item(
                                t!("ws.find"),
                                "terminal-find",
                                true,
                                TerminalMenuAction::Find,
                                terminal.clone(),
                                &p,
                                cx,
                            ))
                            .child(terminal_menu_item(
                                t!("terminal.history"),
                                "command-history",
                                !terminal.read(cx).recent_commands().is_empty(),
                                TerminalMenuAction::History,
                                terminal.clone(),
                                &p,
                                cx,
                            ))
                            .child(menu_separator(&p))
                            .child(terminal_menu_item(
                                t!("ws.ask_ai_selection"),
                                "terminal-ask-ai",
                                can_copy,
                                TerminalMenuAction::AskAi,
                                terminal.clone(),
                                &p,
                                cx,
                            ))
                            .child(terminal_menu_item(
                                t!("ws.ask_ai_last_failed"),
                                "terminal-ask-ai-failed",
                                has_failed,
                                TerminalMenuAction::AskAiLastFailed,
                                terminal.clone(),
                                &p,
                                cx,
                            ))
                            .child(terminal_menu_item(
                                t!("ws.explain_last_failed"),
                                "terminal-explain-failed",
                                has_failed,
                                TerminalMenuAction::ExplainLastFailed,
                                terminal.clone(),
                                &p,
                                cx,
                            ))
                            .child(terminal_menu_item(
                                t!("ws.fix_last_failed"),
                                "terminal-fix-failed",
                                has_failed,
                                TerminalMenuAction::FixLastFailed,
                                terminal,
                                &p,
                                cx,
                            ))
                            .child(menu_separator(&p))
                    })
                    .child(split_menu_item(
                        t!("ws.split_right"),
                        "pane-menu-split-right",
                        can_split_right,
                        SplitMenuAction::Right,
                        &p,
                        cx,
                    ))
                    .child(split_menu_item(
                        t!("ws.split_down"),
                        "pane-menu-split-down",
                        can_split_down,
                        SplitMenuAction::Down,
                        &p,
                        cx,
                    ))
                    .child(menu_separator(&p))
                    .child(split_menu_item(
                        t!("ws.close_focused_pane"),
                        "pane-menu-close",
                        has_multiple_panes,
                        SplitMenuAction::CloseActive,
                        &p,
                        cx,
                    ))
                    .child(split_menu_item(
                        t!("ws.keep_only_focused_pane"),
                        "pane-menu-close-others",
                        has_multiple_panes,
                        SplitMenuAction::CloseOthers,
                        &p,
                        cx,
                    ))
                    .with_animation(
                        "pane-menu-fade-in",
                        Animation::new(UI_FADE_IN).with_easing(ease_in_out),
                        |style, delta| style.opacity(delta),
                    ),
            )
        });
        // Composer 停靠区：右侧停靠挂在内容行末尾，底部停靠排在内容行之下；
        // 分隔线由拖拽手柄承担，手柄双击恢复默认尺寸。
        let terminal_hidden = self.terminal_area_hidden();
        self.composer.update(cx, |composer, cx| {
            composer.set_fill_workspace(terminal_hidden, cx)
        });
        let composer_section_right = (!terminal_hidden
            && self.model.composer_visible
            && self.model.composer_dock == ComposerDock::Right)
            .then(|| {
                div()
                    .flex()
                    .flex_row()
                    .h_full()
                    .flex_shrink_0()
                    .child(
                        div()
                            .relative()
                            .w(px(COMPOSER_RESIZE_HANDLE_SIZE))
                            .h_full()
                            .flex_shrink_0()
                            .child(
                                gpui::component::resize_handle::<(), PaneDrag>(
                                    "composer-resize-handle",
                                    gpui::Axis::Horizontal,
                                )
                                .inside(gpui::component::resizable::HandleEdge::Trailing)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(Self::start_composer_resize),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .w(px(self.model.composer_dock_width))
                            .h_full()
                            .flex_shrink_0()
                            .child(self.composer.clone()),
                    )
            });
        let composer_section_bottom = (!terminal_hidden
            && self.model.composer_visible
            && self.model.composer_dock == ComposerDock::Bottom)
            .then(|| {
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(COMPOSER_RESIZE_HANDLE_SIZE))
                            .flex_shrink_0()
                            .child(
                                gpui::component::resize_handle::<(), PaneDrag>(
                                    "composer-resize-handle",
                                    gpui::Axis::Vertical,
                                )
                                .inside(gpui::component::resizable::HandleEdge::Trailing)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(Self::start_composer_resize),
                                ),
                            ),
                    )
                    .child(self.composer.clone())
            });
        div()
            .id("workspace-root")
            .relative()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &OpenWorkspace, window, cx| {
                this.open_workspace(window, cx);
            }))
            .capture_key_down(cx.listener(|ws, event: &KeyDownEvent, window, cx| {
                if ws.palette_key(event,window,cx) ||
                    (ws.palette_state.is_none() && event.keystroke.key == "escape" && ws.handle_command_key(event, window, cx)) {
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(Self::global_key))
            .on_mouse_move(cx.listener(Self::resize_panels))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::stop_panel_resizes))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    let closed_ssh = this.ssh_context_menu.take().is_some();
                    let closed_group = this.ssh_group_menu.take().is_some();
                    let closed_explorer = this.explorer_context_menu.take().is_some();
                    let closed_new_tab = this.new_tab_menu.take().is_some();
                    let closed_shell = this.shell_menu.take().is_some();
                    let closed_pane = this.pane_context_menu.take().is_some();
                    let closed_tunnels = this.tunnel_popover.take().is_some();
                    if closed_tunnels
                        || closed_ssh
                        || closed_group
                        || closed_explorer
                        || closed_new_tab
                        || closed_shell
                        || closed_pane
                    {
                        cx.notify();
                    }
                }),
            )
            .flex()
            .flex_col()
            .size_full()
            .bg(gpui_color(p.background))
            .text_color(gpui_color(p.foreground))
            .when_some(
                background_layer_element(background_layer),
                |root, element| root.child(element),
            )
            .child(termior_ui_kit::hover_scrollbar_exit_guard())
            .child(
                // Kit owns platform hit testing, drag, double click and window controls.
                // Occlude the interactive groups and keep a dedicated drag gap.
                TitleBar::new()
                    .on_close_window(
                        cx.listener(|this, _, window, cx| this.close_workspace(window, cx)),
                    )
                    .h(px(WORKSPACE_HEADER_HEIGHT))
                    .bg(gpui_color(p.chrome))
                    // On macOS preserve Kit's native traffic-light and fullscreen insets.
                    .when(!cfg!(target_os = "macos"), |bar| bar.pl_0())
                    .child(
                        gpui::component::h_flex()
                            .occlude()
                            .flex_none()
                            .child(toggle_sidebar_button),
                    )
                    .child(
                        gpui::component::h_flex()
                            .occlude()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .when(!tab_buttons.is_empty(), |el| {
                                // Reserve the native window controls and a draggable title area.
                                let reserve = if preview_controls.is_some(){ 510. }else{428.};
                                let room = (viewport-reserve).max(68.);
                                let overflow = tab_buttons.len() as f32 * 114. > room;
                                el.child(div().min_w_0().max_w(px(room)).h_full().overflow_hidden().child(
                                    TabBar::new("workspace-tabs")
                                        .track_scroll(&self.tab_scroll)
                                        .folder()
                                        .menu(overflow)
                                        .max_width(px(if overflow {118.}else{210.}))
                                        .selected_index(selected_index)
                                        .on_reorder(move |from, to, _, cx| {
                                            workspace_handle.update(cx, |workspace, cx| {
                                                workspace.reorder_tab(from, to, cx);
                                            });
                                        })
                                        .children(tab_buttons),
                                ))
                            })
                            .child(new_tab_button),
                    )
                    .child(div().flex_1().min_w(px(TITLE_BAR_DRAG_MIN_WIDTH)).h_full())
                    .child(
                        // 标题栏操作区：打开工作区 + 通知 + 设置。
                        div()
                            .occlude()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_shrink_0()
                            .gap_1()
                            .px_2()
                            .when_some(preview_controls, |area, controls| area.child(controls))
                            .child(ui::icon_button("titlebar-palette",Icon::Search,
                                self.settings.keymap.bindings.get(&KeyAction::CommandPalette)
                                    .map_or_else(||t!("palette.title").to_string(),|b|format!("{}  ({})", t!("palette.title"),b.display(termior_store::Platform::current()))),&p)
                                .on_click(cx.listener(|this,_,window,cx|this.open_palette(false,window,cx))))
                            .child(
                                ui::icon_button(
                                    "titlebar-open-workspace",
                                    Icon::FolderOpen,
                                    t!("ws.open_workspace_hint"),
                                    &p,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.open_workspace(window, cx),
                                )),
                            )
                            .child({
                                ui::icon_button(
                                    "agent-bell",
                                    Icon::Bell,
                                    t!("chrome.agent_activity"),
                                    &p,
                                )
                                .when(bell_needs_attention, |button| {
                                    button.text_color(gpui_color(p.status[2]))
                                })
                                .when(bell_count > 0, |button| {
                                    button.label(SharedString::from(bell_count.to_string()))
                                })
                                .on_click(cx.listener(Self::toggle_bell))
                            })
                            .child(
                                ui::icon_button(
                                    "settings",
                                    Icon::Settings,
                                    t!("chrome.settings"),
                                    &p,
                                )
                                .debug_selector(|| "workspace-settings".into())
                                .on_click(cx.listener(Self::open_settings)),
                            )
                            .when(crate::updater::ready(cx), |bar| {
                                bar.child(
                                    ui::button(
                                        "update-ready",
                                        t!("ws.update_available"),
                                        ui::ButtonKind::Subtle,
                                        &p,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.open_settings_window(cx)
                                                .update(cx, |settings, cx| settings.show_about(cx));
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .children(bell_panel)
            .children(toast_elements)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .child(sidebar)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .size_full()
                            .flex()
                            .flex_col()
                            .when(
                                self.model
                                    .active_tab()
                                    .is_some_and(|tab| tab.remote.is_some()),
                                |area| {
                                    let running = self
                                        .model
                                        .active
                                        .is_some_and(|id| self.remote_runtime_connected(id, cx));
                                    area.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .px_2()
                                            .py_1()
                                            .child({
                                                // 会话状态以圆点颜色表达：绿=运行中/已连接，
                                                // 灰=未连接或已正常结束，红=失败/异常。
                                                let (state, dot_color) = if running {
                                                    (
                                                        t!("ws.remote_state_running"),
                                                        ui::color(p.status[1]),
                                                    )
                                                } else {
                                                    match self.active_terminal().and_then(
                                                        |terminal| terminal.read(cx).exit_code(),
                                                    ) {
                                                        Some(0) => (
                                                            t!("ws.remote_state_finished"),
                                                            ui::alpha(p.foreground, 0.35),
                                                        ),
                                                        Some(_) => (
                                                            t!("ws.remote_state_failed"),
                                                            ui::color(p.status[3]),
                                                        ),
                                                        None => (
                                                            t!("ws.remote_state_disconnected"),
                                                            ui::alpha(p.foreground, 0.35),
                                                        ),
                                                    }
                                                };
                                                div()
                                                    .id("remote-status-dot")
                                                    .size_2()
                                                    .rounded_full()
                                                    .bg(dot_color)
                                                    .tooltip({
                                                        let palette = p.clone();
                                                        move |_window, cx| {
                                                            Tooltip::view(
                                                                state.clone(),
                                                                &palette,
                                                                cx,
                                                            )
                                                        }
                                                    })
                                            })
                                            .child(
                                                ui::button(
                                                    "remote-reconnect",
                                                    if self
                                                        .model
                                                        .active_tab()
                                                        .and_then(|tab| tab.remote.as_ref())
                                                        .is_some_and(|remote| {
                                                            remote.transfer.is_some()
                                                        })
                                                    {
                                                        t!("ws.new_transfer")
                                                    } else {
                                                        t!("ws.reconnect")
                                                    },
                                                    ButtonKind::Subtle,
                                                    &p,
                                                )
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.reconnect_remote(window, cx)
                                                })),
                                            )
                                            .child(
                                                ui::button(
                                                    "remote-disconnect",
                                                    t!("ws.disconnect"),
                                                    ButtonKind::Ghost,
                                                    &p,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(id) = this.model.active {
                                                        this.close_remote_explorer(id);
                                                        cx.notify();
                                                    }
                                                    if let Some(terminal) =
                                                        this.active_terminal().cloned()
                                                    {
                                                        terminal.update(cx, |terminal, _| {
                                                            terminal.disconnect()
                                                        });
                                                    }
                                                })),
                                            )
                                            .child(
                                                ui::button(
                                                    "remote-manager",
                                                    t!("ws.connection_manager"),
                                                    ButtonKind::Ghost,
                                                    &p,
                                                )
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.open_ssh_manager(window, cx)
                                                })),
                                            ),
                                    )
                                },
                            )
                            .when(!terminal_hidden, |area| {
                                area.child(div().flex_1().min_h_0().child(active_content))
                            })
                            .when(terminal_hidden && self.model.composer_visible, |area| {
                                area.child(self.composer.clone())
                            }),
                    )
                    .children(composer_section_right),
            )
            .children(composer_section_bottom)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(STATUS_BAR_HEIGHT))
                    .overflow_hidden()
                    .px(px(if compact {6.}else{12.}))
                    .gap(px(if compact {4.}else{12.}))
                    .bg(gpui_color(p.chrome))
                    .border_t_1()
                    .border_color(ui::border(&p))
                    .text_xs()
                    .text_color(ui::muted(&p))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(SharedString::from(status_left)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(if compact {4.}else{12.}))
                            .flex_shrink_0()
                            .children(tunnel_chip)
                            .child({
                                let wash = ui::hover_wash(&p);
                                let tint = gpui_color_alpha(p.foreground, 0.72);
                                div()
                                    .id("status-open-workspace")
                                    .aria_label(t!("ws.open_workspace"))
                                    .tooltip({
                                        let palette = p.clone();
                                        move |_window, cx| {
                                            Tooltip::view(
                                                project_hint.clone(),
                                                &palette,
                                                cx,
                                            )
                                        }
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(tokens::space::XS))
                                    .h(px(tokens::height::REGULAR))
                                    .px(px(tokens::space::SM))
                                    .rounded(px(tokens::radius::MD))
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(wash))
                                    .child(ui::icon(Icon::FolderOpen, icon_size::SM, tint))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(tint)
                                            .max_w(px((width*0.27).min(330.))).truncate()
                                            .child(SharedString::from(workspace_name)),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(Self::open_workspace_picker),
                                    )
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(ui::icon(Icon::GitBranch, icon_size::SM, ui::muted(&p)))
                                    .child(div().max_w(px((width*0.17).min(190.))).truncate().child(SharedString::from(git_branch_label))),
                            )
                            .when(bell_count>0,|row|row.child(
                                div().text_color(gpui_color(status_color(&p,ai_status)))
                                .child(if compact{status_label(ai_status).to_string()}else{tf!("ws.ai_status","status"=>status_label(ai_status)).to_string()})))
                            .when(ai_tools_running > 0, |row| {
                                row.child(tf!(
                                    "ws.ai_tools_running",
                                    "count" => ai_tools_running
                                ))
                            })
                            .when_some(preview_url.filter(|_|width>=960.), |row, url| {
                                let label = tf!("ws.open_web_preview", "url" => url.chars().take(30).collect::<String>());
                                row.child(
                                    ui::button(
                                        "open-detected-preview",
                                        label,
                                        ButtonKind::Subtle,
                                        &p,
                                    )
                                    .on_click(cx.listener(
                                        move |workspace, _, window, cx| {
                                            workspace.create_preview_url(url.clone(), window, cx)
                                        },
                                    )),
                                )
                            })
                            .when(
                                self.model
                                    .active_tab()
                                    .is_some_and(|tab| tab.kind == TabKind::Terminal)
                                    && !self.active_is_sftp_browser(),
                                |row| {
                                    row.child(
                                        ui::icon_button(
                                            "terminal-toggle",
                                            Icon::Terminal,
                                            if terminal_hidden {
                                                t!("ws.show_terminal")
                                            } else {
                                                t!("ws.hide_terminal")
                                            },
                                            &p,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.toggle_terminal_area(window, cx);
                                            }),
                                        ),
                                    )
                                },
                            )
                            .child(
                                ui::icon_button(
                                    "composer-toggle",
                                    if self.model.composer_visible {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronUp
                                    },
                                    if self.model.composer_visible {
                                        t!("ws.hide_agent_panel")
                                    } else {
                                        t!("ws.show_agent_panel")
                                    },
                                    &p,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_chrome_menus();
                                        this.set_composer_visible(
                                            !this.model.composer_visible,
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
            )
            .children(tunnel_popover)
            .children(ssh_context_menu)
            .children(ssh_group_menu)
            .children(explorer_context_menu)
            .children(new_tab_menu)
            .children(shell_menu)
            .children(pane_context_menu)
            .children(self.command_history(window,cx))
            .children(self.palette_overlay(window,cx))
    }
}
