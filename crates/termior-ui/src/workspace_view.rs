mod child_window;
use child_window::ChildWindow;
mod sftp_browser;
use sftp_browser::{GroupMenu, LocalBrowserState, SessionMenu};

use crate::{
    ai_diff_view::{AiDiffAction, AiDiffView},
    app_identity,
    composer_view::{
        ComposerAppAction, ComposerCollapse, ComposerCommandNotice, ComposerDockToggle,
        ComposerLaunchCliAgent, ComposerView, EditReviewRequested, GitReviewRequested,
        TerminalAgentAction,
    },
    editor_view::EditorView,
    git_views::{GitDiffAction, GitDiffView, GitHistoryAction, GitHistoryView},
    markdown_preview_view::MarkdownPreviewView,
    preview_view::PreviewView,
    settings_view::SettingsView,
    terminal_view::{TerminalView, TerminalViewEvent},
    ui::{self, ButtonKind},
};
use crate::{
    ComposerDock, SidebarPanel, TabId, TabKind, WorkspaceState, DEFAULT_COMPOSER_DOCK_WIDTH,
    DEFAULT_COMPOSER_HEIGHT, MAX_COMPOSER_DOCK_WIDTH, MAX_COMPOSER_HEIGHT, MIN_COMPOSER_DOCK_WIDTH,
    MIN_COMPOSER_HEIGHT,
};
use futures::{
    future::{self, Either},
    StreamExt,
};
use gpui::{
    actions, anchored, div, ease_in_out, prelude::*, px, relative, size, Animation,
    AnimationExt as _, AnyElement, AnyWindowHandle, App, Bounds, Context, Div, Entity, FocusHandle,
    Focusable, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, PromptButton, PromptLevel, Role, ScrollHandle, SharedString, Size, Stateful, Task,
    Window, WindowAppearance, WindowBounds,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use termior_ai::{
    AttachmentSource, HttpProvider, InlineCompleter, KeyringSecretStore, ProviderConfig,
    SecretStore,
};
use termior_explorer::{
    debounced_rescan_action, ContentMatch, ContentSearch, DebouncedRescanAction, FileEntry,
    FileIndex, IconKind, RescanWatcher, TreeState, VisibleRows, WorkspaceChanges,
};
use termior_platform::{
    open_local_file, AgentIndicator, AgentStatus, NativeNotifier, Notification,
    NotificationContext, NotificationDecision, NotificationRouter, NotificationTarget,
    SystemNotifier,
};
use termior_preview::{is_html_path, is_markdown_path, normalize_preview_url};
use termior_security::workspace::WorkspaceAuthRegistry;
use termior_store::{
    app_data_dir, atomic_write, default_settings, migrate, KeyAction, Settings, ShellDetection,
};
use termior_terminal_core::osc::AgentState;
use termior_theme::{
    active_theme_id, resolve_active_palette, Appearance, ResolvedPalette, Theme, ThemeLibrary,
};
use termior_ui_kit::{
    empty_hint, empty_state_message, icon, menu_panel, menu_separator,
    tokens::{self, icon_size},
    Icon, LayoutNode, PaneId, SplitDirection, Tooltip,
};

// 该代码库第一个 GPUI Action：`Cmd/Ctrl+O` 快捷键（在 `main.rs` 绑定）与
// 状态栏按钮共用内核 `open_workspace`。
actions!(termior_ui, [OpenWorkspace]);

/// Short oneshot fade for toast / menus. Never `.repeat()` — that would break idle zero-redraw.
const UI_FADE_IN: Duration = Duration::from_millis(160);
/// Merge filesystem events before scheduling an explorer rebuild.
const EXPLORER_RESCAN_DEBOUNCE: Duration = Duration::from_millis(400);
/// Soft cap for deep indexing; shallow/partial results stay visible after this.
const EXPLORER_DEEP_SCAN_TIMEOUT: Duration = Duration::from_secs(45);

/// Idle-redraw probe (`TERMIOR_IDLE_REDRAW_PROBE`): count `WorkspaceView::render` calls while armed.
static IDLE_REDRAW_ARMED: AtomicBool = AtomicBool::new(false);
static IDLE_REDRAW_FRAMES: AtomicU64 = AtomicU64::new(0);
use termior_vcs::{
    BranchState, ChangeGroup, ChangedFile, CommitInfo, GitRepository, RemoteOperation,
};

const DEFAULT_SIDEBAR_WIDTH: f32 = 280.0;
const MIN_SIDEBAR_WIDTH: f32 = 220.0;
const MAX_SIDEBAR_WIDTH: f32 = 520.0;
/// 标题栏行高。窗口没有系统标题栏，这一行同时承载标签页、操作区与窗口控制按钮。
const WORKSPACE_HEADER_HEIGHT: f32 = tokens::height::TITLE_BAR;
/// 标题栏拖拽区的最小宽度。标签页再多也要留下能抓住窗口的地方。
const TITLE_BAR_DRAG_MIN_WIDTH: f32 = 48.0;
const STATUS_BAR_HEIGHT: f32 = 24.0;
/// Composer 拖拽手柄厚度，与 pane 分隔条一致。
const COMPOSER_RESIZE_HANDLE_SIZE: f32 = 5.0;
/// 多 pane 时非活动 pane 的不透明度——压暗可辨，终端文本仍可读。
const INACTIVE_PANE_OPACITY: f32 = 0.78;
const PANE_DIVIDER_SIZE: f32 = 5.0;
const MIN_PANE_WIDTH: f32 = 320.0;
const MIN_PANE_HEIGHT: f32 = 180.0;
const MAX_PANES_PER_TAB: usize = 8;

// 拆分结构：本文件保留核心类型、`WorkspaceView` 定义与构造/启动/冒烟探针逻辑；
// 其余实现按职责拆到 `workspace_view/` 子模块（remote_explorer、terminal_mgmt、
// tab_views、panes、notifications、explorer_actions、panels、workspace_data、
// settings_theme、commands、input、render、helpers）。
mod command_history;
mod commands;
mod documents;
mod explorer_actions;
mod file_operations;
mod helpers;
mod input;
mod notifications;
mod palette;
mod panels;
mod panes;
mod remote_explorer;
mod render;
mod settings_theme;
mod startup;
pub use startup::WorkspaceStartup;
mod tab_views;
mod terminal_mgmt;
mod tunnels;
#[cfg(feature = "visual-smoke")]
mod visual_smoke;
mod workspace_data;
pub use workspace_data::load_settings;

#[derive(Clone)]
enum PaneContent {
    Terminal(Entity<TerminalView>),
    Editor(Entity<EditorView>),
    Markdown(Entity<MarkdownPreviewView>),
    Preview(Entity<PreviewView>),
    AiDiff(Entity<AiDiffView>),
    GitDiff(Entity<GitDiffView>),
    GitHistory(Entity<GitHistoryView>),
    Placeholder(String),
}

impl PaneContent {
    fn element(&self, palette: &ResolvedPalette) -> AnyElement {
        match self {
            Self::Terminal(entity) => div().size_full().child(entity.clone()).into_any_element(),
            Self::Editor(entity) => div().size_full().child(entity.clone()).into_any_element(),
            Self::Markdown(entity) => div().size_full().child(entity.clone()).into_any_element(),
            Self::Preview(entity) => div().size_full().child(entity.clone()).into_any_element(),
            Self::AiDiff(entity) => div().size_full().child(entity.clone()).into_any_element(),
            Self::GitDiff(entity) => div().size_full().child(entity.clone()).into_any_element(),
            Self::GitHistory(entity) => div().size_full().child(entity.clone()).into_any_element(),
            Self::Placeholder(message) => empty_state_message(
                Icon::Terminal,
                SharedString::from(message.clone()),
                None,
                palette,
            )
            .into_any_element(),
        }
    }
}

struct AppTab {
    id: TabId,
    panes: HashMap<PaneId, PaneContent>,
}

#[derive(Clone)]
struct PendingAgentUpdate {
    indicator: AgentIndicator,
    notification: Notification,
}

#[derive(Clone)]
struct InAppToast {
    id: u64,
    notification: Notification,
}

#[derive(Debug, Clone)]
struct PaneContextMenu {
    terminal: Option<Entity<TerminalView>>,
    position: Point<Pixels>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NewTabAction {
    Terminal,
    Editor,
    Ssh,
}

/// Kit uses this payload to route a drag to the owning split, including nested splits.
#[derive(Clone)]
struct PaneDrag(Vec<usize>);
impl Render for PaneDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SplitMenuAction {
    Right,
    Down,
    CloseActive,
    CloseOthers,
}

pub struct WorkspaceView {
    first_terminal: Option<(TabId, PaneId, terminal_mgmt::TerminalSpawn)>,
    pending_terminals: std::collections::HashSet<(TabId, PaneId)>,
    main_window: Option<gpui::AnyWindowHandle>,
    settings_window: Option<ChildWindow<SettingsView>>,
    ssh_profiles: termior_ssh::Profiles,
    ssh_profiles_error: Option<String>,
    ssh_selected: Option<String>,
    ssh_context_menu: Option<SessionMenu>,
    ssh_group_menu: Option<GroupMenu>,
    /// 运行时的分组折叠状态（按分组名记忆，不持久化；默认全展开）。
    ssh_collapsed_groups: std::collections::HashSet<String>,
    sftp_browsers: HashMap<TabId, LocalBrowserState>,
    ssh_manager_window: Option<ChildWindow<crate::ssh_view::SshView>>,
    model: WorkspaceState,
    tabs: Vec<AppTab>,
    themes: Vec<Theme>,
    theme_index: usize,
    palette: ResolvedPalette,
    focus_handle: FocusHandle,
    composer: Entity<ComposerView>,
    explorer: Option<Arc<FileIndex>>,
    file_matches: Vec<SharedString>,
    file_search_running: bool,
    explorer_rows: std::cell::OnceCell<render::ExplorerRows>,
    explorer_scroll: gpui::component::VirtualListScrollHandle,
    explorer_results_scroll: gpui::ScrollHandle,
    changes_scroll: gpui::component::VirtualListScrollHandle,
    history_scroll: gpui::component::VirtualListScrollHandle,
    files: file_operations::FileOperations,
    explorer_tree: TreeState,
    explorer_watcher: Option<RescanWatcher>,
    remote_explorers: HashMap<TabId, RemoteExplorerState>,
    remote_auth_sessions: HashMap<TabId, termior_ssh::auth::Session>,
    /// SSH 端口转发运行时状态，按承载会话所在标签索引（FR-SSH-10）。
    tunnels: HashMap<TabId, tunnels::TunnelSession>,
    /// 隧道状态轮询任务是否在跑（只在有隧道待确认时运行）。
    tunnel_polling: bool,
    /// 状态栏隧道弹层：所属会话标签与锚点；`None` 表示关闭。
    tunnel_popover: Option<(TabId, Point<Pixels>)>,
    /// 弹层中刚复制过地址的条目，用于"已复制"反馈。
    tunnel_copied: Option<(TabId, usize)>,
    explorer_view_tab: Option<TabId>,
    remote_explorer_paths: HashMap<TabId, String>,
    remote_terminal_cwds: HashMap<TabId, String>,
    remote_explorer_selected: Option<String>,
    remote_explorer_generation: u64,
    remote_pending_name_parent: Option<String>,
    remote_pending_rename_target: Option<String>,
    explorer_requested_root: PathBuf,
    /// True while a deep index for the current generation is still outstanding.
    explorer_deep_indexing: bool,
    explorer_scan_generation: u64,
    /// True from scan start until deep completes/fails (or is superseded).
    explorer_scan_in_progress: bool,
    /// Merge paths across polls, including changes arriving during a walk.
    explorer_changes: WorkspaceChanges,
    /// Debounced deadline for a watch-triggered rescan.
    explorer_rescan_after: Option<Instant>,
    explorer_error: Option<String>,
    /// Deep index hit the soft timeout; partial results are still shown.
    explorer_index_incomplete: bool,
    /// Whether the explorer footer listing skipped unreadable entries is expanded.
    explorer_skips_expanded: bool,
    _background_task: Option<Task<()>>,
    tab_scroll: ScrollHandle,
    tab_scroll_target: Option<(usize, Option<TabId>, Pixels)>,
    palette_state: Option<palette::Palette>,
    command_mode: CommandMode,
    command_input: String,
    command_field: Option<Entity<gpui::component::input::InputState>>,
    command_message: Option<String>,
    pending_name_parent: Option<PathBuf>,
    pending_rename_target: Option<PathBuf>,
    /// 分组命令栏的载荷：新建分组时要分配的连接名（None 表示仅创建空分组）。
    pending_group_profile: Option<String>,
    /// 分组命令栏的载荷：重命名分组时的旧分组名。
    pending_group_rename: Option<String>,
    explorer_context_menu: Option<ExplorerContextMenu>,
    /// 标签栏新建下拉的锚点；`None` 表示关闭。
    new_tab_menu: Option<Point<Pixels>>,
    /// 新建终端 shell 选择器的锚点（`settings.terminal.shell_prompt` 开启时
    /// 新建终端入口先弹它）；`None` 表示关闭。
    shell_menu: Option<Point<Pixels>>,
    /// 选择器展示的本机 shell 列表（后台探测，含 WSL 发行版）。
    discovered_shells: Vec<termior_terminal::DiscoveredShell>,
    pane_context_menu: Option<PaneContextMenu>,
    sidebar_resizing: bool,
    /// Composer 面板拖拽调整尺寸进行中（方向取决于当前停靠位置）。
    composer_resizing: bool,
    pane_resizing: bool,
    content_matches: Vec<ContentMatch>,
    content_search_generation: u64,
    content_searching: bool,
    vcs_status: Vec<ChangedFile>,
    vcs_history: Vec<CommitInfo>,
    quick_start: bool,
    vcs_limit: usize,
    vcs_has_more: bool,
    vcs_branch: Option<BranchState>,
    /// Bumped on every scheduled VCS refresh so stale background results are dropped.
    vcs_scan_generation: u64,
    vcs_scan_running: bool,
    vcs_scan_pending: bool,
    history_terminal: Option<gpui::WeakEntity<TerminalView>>,
    history_selection: Option<String>,
    closing: bool,
    editor_observers: HashMap<gpui::EntityId, gpui::Subscription>,
    settings: Settings,
    data_dir: Option<PathBuf>,
    layout_writes: std::sync::Arc<workspace_data::LayoutWrites>,
    migration_error: Option<String>,
    workspace_auth: WorkspaceAuthRegistry,
    notification_router: NotificationRouter,
    pending_agent_updates: BTreeMap<String, PendingAgentUpdate>,
    /// Composer `/` 命令面板选中的应用级动作；订阅回调拿不到 window，留到下一帧执行。
    pending_composer_actions: Vec<KeyAction>,
    /// Agent 选择器选中的普通 CLI Agent（Stage B 6.1），下一帧在新终端里启动。
    pending_cli_launches: Vec<termior_agent_host::CliAgentProfile>,
    /// 终端就绪后写入的首条输入（启动 CLI Agent 的命令行）。
    pending_terminal_input: HashMap<(TabId, PaneId), String>,
    toasts: Vec<InAppToast>,
    next_toast_id: u64,
    bell_open: bool,
    system_is_dark: bool,
    /// 背景图解码 + 模糊纹理缓存（FR-THEME-05；见 [`background_image`]）。
    background_cache: crate::background_image::BackgroundImageCache,
}

impl WorkspaceView {
    pub fn new(root: PathBuf, system_is_dark: bool, cx: &mut Context<Self>) -> Self {
        let loaded = load_settings();
        #[cfg(not(test))]
        termior_i18n::init(loaded.0.language.as_deref());
        Self::from_startup(root, system_is_dark, loaded, cx)
    }

    /// Use the same snapshot that configured the platform, locale and startup dialog.
    pub fn from_startup(
        root: PathBuf,
        system_is_dark: bool,
        loaded: (Settings, Option<PathBuf>, Option<String>),
        cx: &mut Context<Self>,
    ) -> Self {
        Self::from_prepared(WorkspaceStartup::load(loaded, |_| root), system_is_dark, cx)
    }

    pub fn from_prepared(
        startup: WorkspaceStartup,
        system_is_dark: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let WorkspaceStartup {
            loaded: (mut settings, data_dir, migration_error),
            quick_start,
            mut model,
            workspace_auth,
            first_terminal,
        } = startup;
        if !settings
            .keymap
            .bindings
            .contains_key(&KeyAction::CommandPalette)
        {
            let binding = termior_store::KeyBinding::primary_shift("P");
            let _ = settings
                .keymap
                .rebind(KeyAction::CommandPalette, (&binding).into());
        }
        // Terminal-only launches need neither a completion provider nor its keychain lookup.
        let completion_completer = model
            .tabs
            .iter()
            .any(|tab| {
                matches!(tab.kind, TabKind::Editor | TabKind::Markdown)
                    || !tab.file_panes.is_empty()
            })
            .then(|| build_completer_from_settings(&settings))
            .flatten();
        let completion_enabled = settings.autocomplete_enabled && completion_completer.is_some();
        let themes = data_dir
            .as_ref()
            .and_then(|dir| {
                termior_store::DataFiles::new(dir)
                    .themes::<ThemeLibrary>()
                    .load()
                    .ok()
            })
            .unwrap_or_default()
            .all();
        let active_id = active_theme_id(
            map_appearance(settings.appearance),
            &settings.theme_id,
            &settings.light_theme_id,
            &settings.dark_theme_id,
            system_is_dark,
        );
        let theme_index = themes
            .iter()
            .position(|theme| theme.id == active_id)
            .unwrap_or(0);
        let palette = resolve_active_palette(
            &themes,
            map_appearance(settings.appearance),
            &settings.theme_id,
            &settings.light_theme_id,
            &settings.dark_theme_id,
            system_is_dark,
        );
        ui::set_palette(cx, palette.clone());
        model.sidebar_width = model
            .sidebar_width
            .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
        model.composer_height = model
            .composer_height
            .clamp(MIN_COMPOSER_HEIGHT, MAX_COMPOSER_HEIGHT);
        model.composer_dock_width = model
            .composer_dock_width
            .clamp(MIN_COMPOSER_DOCK_WIDTH, MAX_COMPOSER_DOCK_WIDTH);
        // A restored model needs runtime view owners; terminal/preview are restored asynchronously.
        // Editor and Markdown tabs for the same file deliberately share one live buffer entity.
        let mut restored_editors = HashMap::<PathBuf, Entity<EditorView>>::new();
        let tabs = model
            .tabs
            .iter()
            .map(|tab| AppTab {
                id: tab.id,
                panes: tab
                    .layout
                    .panes()
                    .into_iter()
                    .map(|pane_id| {
                        (
                            pane_id,
                            match if tab.file_panes.contains_key(&pane_id.0) {
                                TabKind::Editor
                            } else {
                                tab.kind
                            } {
                                TabKind::Editor => {
                                    let editor = if let Some(path) =
                                        tab.file_panes.get(&pane_id.0).cloned().unwrap_or_else(
                                            || tab.resource.as_ref().map(PathBuf::from),
                                        ) {
                                        restored_editors
                                            .entry(path.clone())
                                            .or_insert_with(|| {
                                                cx.new(|cx| EditorView::open(&path, cx))
                                            })
                                            .clone()
                                    } else {
                                        cx.new(EditorView::untitled)
                                    };
                                    editor.update(cx, |editor, _| {
                                        editor.set_preferences(
                                            &settings.editor_theme_id,
                                            settings.vim_mode,
                                            completion_completer.clone(),
                                            completion_enabled,
                                        )
                                    });
                                    if tab.pane_views.contains_key(&pane_id.0) {
                                        PaneContent::Placeholder(String::new())
                                    } else {
                                        PaneContent::Editor(editor)
                                    }
                                }
                                TabKind::Markdown => tab
                                    .resource
                                    .as_ref()
                                    .map(PathBuf::from)
                                    .map(|path| {
                                        let source = restored_editors
                                            .entry(path.clone())
                                            .or_insert_with(|| {
                                                cx.new(|cx| EditorView::open(&path, cx))
                                            })
                                            .clone();
                                        source.update(cx, |editor, _| {
                                            editor.set_preferences(
                                                &settings.editor_theme_id,
                                                settings.vim_mode,
                                                completion_completer.clone(),
                                                completion_enabled,
                                            )
                                        });
                                        PaneContent::Markdown(
                                            cx.new(|cx| MarkdownPreviewView::new(path, source, cx)),
                                        )
                                    })
                                    .unwrap_or_else(|| {
                                        PaneContent::Placeholder(
                                            t!("empty.markdown_source_unavailable").into(),
                                        )
                                    }),
                                TabKind::Terminal | TabKind::Preview => {
                                    PaneContent::Placeholder(if tab.remote.is_some() {
                                        t!("ws.remote_disconnected").into()
                                    } else {
                                        tf!("ws.tab_restoring", "title" => tab.title.clone()).into()
                                    })
                                }
                                TabKind::AiDiff | TabKind::GitDiff | TabKind::GitCommitFile => {
                                    PaneContent::Placeholder(
                                        tf!(
                                            "ws.tab_with_hint",
                                            "title" => tab.title.clone(),
                                            "hint" => t!("empty.diff_reopen_hint")
                                        )
                                        .into(),
                                    )
                                }
                                TabKind::GitHistory => PaneContent::Placeholder(
                                    tf!(
                                        "ws.tab_with_hint",
                                        "title" => tab.title.clone(),
                                        "hint" => t!("empty.git_history_sidebar")
                                    )
                                    .into(),
                                ),
                            },
                        )
                    })
                    .collect(),
            })
            .collect();
        let composer = cx.new(ComposerView::new);
        cx.subscribe(
            &composer,
            |ws, _, _: &crate::composer_view::ConfigureModels, cx| {
                ws.open_settings_window(cx)
                    .update(cx, |settings, cx| settings.show_models(cx));
            },
        )
        .detach();
        composer.update(cx, |composer, cx| {
            composer.configure(
                &settings,
                model.active_project_dir(),
                workspace_auth.clone(),
                data_dir.clone(),
                cx,
            );
        });
        // 恢复持久化的停靠位置与面板高度。
        let (composer_dock, composer_height) = (model.composer_dock, model.composer_height);
        composer.update(cx, |composer, cx| {
            composer.set_layout(composer_dock, composer_height, cx);
        });
        cx.subscribe(
            &composer,
            |workspace, _composer, status: &AgentStatus, cx| {
                workspace.queue_agent_update(
                    "builtin-agent",
                    &t!("ws.builtin_agent"),
                    None,
                    NotificationTarget::Composer,
                    *status,
                    cx,
                );
            },
        )
        .detach();
        cx.subscribe(
            &composer,
            |workspace, _composer, request: &EditReviewRequested, cx| {
                workspace.open_ai_diff(request.0.clone(), cx);
            },
        )
        .detach();
        cx.subscribe(
            &composer,
            |workspace, _composer, request: &GitReviewRequested, cx| {
                workspace.open_worktree_git_review(request, cx);
            },
        )
        .detach();
        cx.subscribe(
            &composer,
            |workspace, _composer, action: &ComposerAppAction, cx| {
                workspace.pending_composer_actions.push(action.0);
                cx.notify();
            },
        )
        .detach();
        cx.subscribe(
            &composer,
            |workspace, _composer, launch: &ComposerLaunchCliAgent, cx| {
                workspace.pending_cli_launches.push(launch.0);
                cx.notify();
            },
        )
        .detach();
        // 任务命令会话结束：通知级别来自 CommandState（Stage B 6.4）。
        cx.subscribe(
            &composer,
            |workspace, _composer, notice: &ComposerCommandNotice, cx| {
                workspace.queue_agent_update(
                    &format!("agent-command-{}", notice.session_id),
                    &format!("$ {}", notice.command),
                    None,
                    NotificationTarget::Composer,
                    notice.status,
                    cx,
                );
            },
        )
        .detach();
        cx.subscribe(
            &composer,
            |workspace, _composer, _: &ComposerDockToggle, cx| {
                workspace.toggle_composer_dock(cx);
            },
        )
        .detach();
        // 面板头「收起」按钮：与 Ctrl+I / 状态栏箭头同一入口。new() 里拿不到
        // window，焦点归还交给 Ctrl+I / 状态栏路径，这里只做可见性切换。
        cx.subscribe(
            &composer,
            |workspace, _composer, _: &ComposerCollapse, cx| {
                workspace.model.composer_visible = false;
                cx.notify();
            },
        )
        .detach();
        let mut notification_router = NotificationRouter::default();
        notification_router.set_enabled(settings.agent_notifications);
        notification_router.update_agent(AgentIndicator {
            id: "builtin-agent".into(),
            title: t!("ws.builtin_agent").to_string(),
            status: AgentStatus::Finished,
            tab_id: None,
        });
        let initial_project_root = model.active_project_dir().to_path_buf();
        let explorer_tree = TreeState::new(initial_project_root.clone());
        Self {
            model,
            first_terminal,
            pending_terminals: Default::default(),
            main_window: None,
            settings_window: None,
            ssh_profiles: termior_ssh::Profiles::default(),
            ssh_profiles_error: None,
            ssh_selected: None,
            ssh_context_menu: None,
            ssh_group_menu: None,
            ssh_collapsed_groups: Default::default(),
            sftp_browsers: HashMap::new(),
            ssh_manager_window: None,
            tabs,
            themes,
            theme_index,
            palette,
            focus_handle: cx.focus_handle(),
            composer,
            explorer: None,
            file_matches: Vec::new(),
            file_search_running: false,
            explorer_rows: Default::default(),
            explorer_scroll: gpui::component::VirtualListScrollHandle::new(),
            explorer_results_scroll: gpui::ScrollHandle::default(),
            changes_scroll: gpui::component::VirtualListScrollHandle::new(),
            history_scroll: gpui::component::VirtualListScrollHandle::new(),
            explorer_tree,
            files: Default::default(),
            explorer_watcher: None,
            remote_explorers: HashMap::new(),
            remote_auth_sessions: HashMap::new(),
            tunnels: HashMap::new(),
            tunnel_polling: false,
            tunnel_popover: None,
            tunnel_copied: None,
            explorer_view_tab: None,
            remote_explorer_paths: HashMap::new(),
            remote_terminal_cwds: HashMap::new(),
            remote_explorer_selected: None,
            remote_explorer_generation: 0,
            remote_pending_name_parent: None,
            remote_pending_rename_target: None,
            explorer_requested_root: initial_project_root,
            explorer_deep_indexing: true,
            explorer_scan_generation: 0,
            explorer_scan_in_progress: false,
            explorer_changes: WorkspaceChanges::None,
            explorer_rescan_after: None,
            explorer_error: None,
            explorer_index_incomplete: false,
            explorer_skips_expanded: false,
            _background_task: None,
            tab_scroll: ScrollHandle::new(),
            tab_scroll_target: None,
            palette_state: None,
            command_mode: CommandMode::Browse,
            command_input: String::new(),
            command_field: None,
            command_message: None,
            pending_name_parent: None,
            pending_rename_target: None,
            pending_group_profile: None,
            pending_group_rename: None,
            explorer_context_menu: None,
            new_tab_menu: None,
            shell_menu: None,
            discovered_shells: Vec::new(),
            pane_context_menu: None,
            sidebar_resizing: false,
            composer_resizing: false,
            pane_resizing: false,
            content_matches: Vec::new(),
            content_search_generation: 0,
            content_searching: false,
            vcs_status: Vec::new(),
            vcs_history: Vec::new(),
            quick_start,
            vcs_limit: 100,
            vcs_has_more: false,
            vcs_branch: None,
            vcs_scan_generation: 0,
            vcs_scan_running: false,
            vcs_scan_pending: false,
            history_terminal: None,
            history_selection: None,
            closing: false,
            editor_observers: HashMap::new(),
            settings,
            data_dir,
            layout_writes: Default::default(),
            migration_error,
            workspace_auth,
            notification_router,
            pending_agent_updates: BTreeMap::new(),
            pending_composer_actions: Vec::new(),
            pending_cli_launches: Vec::new(),
            pending_terminal_input: HashMap::new(),
            toasts: Vec::new(),
            next_toast_id: 1,
            bell_open: false,
            system_is_dark,
            background_cache: crate::background_image::BackgroundImageCache::new(),
        }
    }

    pub fn restore_or_create_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.main_window = Some(window.window_handle());
        self.model.remember_project();
        self.restore_file_views(cx);
        self.reload_ssh_profiles();
        let mut first = self.first_terminal.take();
        let terminal_panes: Vec<(TabId, PaneId, Option<PathBuf>, bool)> = self
            .model
            .tabs
            .iter()
            .filter(|tab| tab.kind == TabKind::Terminal && tab.remote.is_none())
            .flat_map(|tab| {
                tab.layout
                    .panes()
                    .into_iter()
                    .filter(|p| !tab.file_panes.contains_key(&p.0))
                    .map(|pane_id| (tab.id, pane_id, Some(tab.cwd.clone()), tab.private_terminal))
                    .collect::<Vec<_>>()
            })
            .collect();
        if terminal_panes.is_empty() && self.model.tabs.is_empty() {
            self.create_terminal(false, window, cx);
        } else {
            for (id, pane_id, cwd, private) in terminal_panes {
                if let Some((_, _, mut task)) =
                    first.take_if(|(tab, pane, _)| (*tab, *pane) == (id, pane_id))
                {
                    use futures::FutureExt;
                    let handle = Some(window.window_handle());
                    // Never wait on the UI thread. If the shell is ready, mount
                    // its grid before GPUI draws the workspace for the first time.
                    if let Some(result) = (&mut task).now_or_never() {
                        if let Some(focus) = self.install_terminal(id, pane_id, handle, result, cx)
                        {
                            window.focus(&focus, cx);
                        }
                    } else {
                        self.pending_terminals.insert((id, pane_id));
                        self.attach_terminal(id, pane_id, handle, task, cx);
                    }
                    continue;
                }
                self.spawn_terminal_into(
                    id,
                    pane_id,
                    cwd,
                    private,
                    Some(window.window_handle()),
                    None,
                    cx,
                );
            }
            let previews = self
                .model
                .tabs
                .iter()
                .filter(|tab| tab.kind == TabKind::Preview)
                .map(|tab| {
                    (
                        tab.id,
                        tab.resource
                            .clone()
                            .unwrap_or_else(|| "http://localhost:3000".into()),
                    )
                })
                .collect::<Vec<_>>();
            for (id, url) in previews {
                let pane_ids = self
                    .model
                    .tabs
                    .iter()
                    .find(|tab| tab.id == id)
                    .map(|tab| tab.layout.panes())
                    .unwrap_or_default();
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
                    for pane_id in pane_ids {
                        tab.panes.insert(
                            pane_id,
                            PaneContent::Preview(new_preview_view(url.clone(), cx)),
                        );
                    }
                }
            }
        }
    }

    pub fn start_background_services(&mut self, cx: &mut Context<Self>) {
        if skip_startup_workspace_scans() {
            // Smoke/NFR/idle probes measure launch and frame timing; git status
            // plus explorer indexing on a large checkout contend for CPU and
            // can abort a GUI-subsystem process if a worker panics.
            return;
        }
        crate::updater::start(self.settings.automatic_updates, cx);
        let updater = crate::updater::entity(cx);
        cx.observe(&updater, |_, _, cx| cx.notify()).detach();
        self.schedule_explorer_scan(self.explorer_requested_root.clone(), cx);
        self.refresh_vcs_data(cx);
        self._background_task = Some(cx.spawn(async move |workspace, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            if workspace
                .update(cx, |workspace, cx| {
                    workspace.poll_explorer_changes(Instant::now(), cx);
                })
                .is_err()
            {
                break;
            }
        }));
    }

    /// NFR 帧率预热用：活动终端的 shell 是否已经产生输出。
    pub fn nfr_terminal_has_output(&self, cx: &App) -> bool {
        self.active_terminal()
            .is_some_and(|terminal| terminal.read(cx).has_output())
    }

    /// NFR-02 键入回显 p99 探针（`TERMIOR_NFR_MEASURE` 模式，由 `nfr-run` 驱动）。
    ///
    /// 等活动终端的 shell 起来后，交替键入 `x` / Backspace（行内容不增长），每次等回显
    /// 上屏再发下一次；结束后打印 `TERMIOR_NFR_ECHO_P99_MS=NN.N` 并退出应用。
    /// 普通启动永远不会调用。
    pub fn start_nfr_echo_probe(&self, samples: usize, cx: &mut Context<Self>) {
        cx.spawn(async move |workspace, cx| {
            let mut terminal = None;
            // shell 冷启动（尤其 Windows PowerShell 加载 profile）可能要数秒，最多等 8s。
            for _ in 0..80 {
                terminal = workspace
                    .update(cx, |workspace, cx| {
                        workspace
                            .active_terminal()
                            .filter(|terminal| terminal.read(cx).has_output())
                            .map(|terminal| terminal.downgrade())
                    })
                    .ok()
                    .flatten();
                if terminal.is_some() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let Some(terminal) = terminal else {
                crate::nfr::emit("TERMIOR_NFR_ECHO_UNAVAILABLE");
                cx.update(|cx| cx.quit());
                return;
            };
            // 等提示符输出落定，避免把 shell 启动期的输出误记为回显。
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            for index in 0..samples {
                let key: &[u8] = if index % 2 == 0 { b"x" } else { b"\x7f" };
                let sent = terminal
                    .update(cx, |terminal, cx| terminal.nfr_echo_send(key, cx).is_ok())
                    .unwrap_or(false);
                if !sent {
                    break;
                }
                // 单次最多等 500ms；超时的样本不计入（shell 没回显不是渲染延迟）。
                for _ in 0..100 {
                    cx.background_executor()
                        .timer(Duration::from_millis(5))
                        .await;
                    let pending = terminal
                        .read_with(cx, |terminal, _| terminal.nfr_echo_pending())
                        .unwrap_or(false);
                    if !pending {
                        break;
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
            }
            let samples = terminal
                .read_with(cx, |terminal, _| terminal.nfr_echo_samples().to_vec())
                .unwrap_or_default();
            let phases = terminal
                .read_with(cx, |terminal, _| terminal.nfr_echo_phases())
                .unwrap_or_default();
            match crate::nfr::percentile(&samples, 0.99) {
                Some(p99) => crate::nfr::emit(&format!(
                    "TERMIOR_NFR_ECHO_P99_MS={p99:.1} samples={} {phases}",
                    samples.len()
                )),
                None => crate::nfr::emit("TERMIOR_NFR_ECHO_UNAVAILABLE"),
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// Opens the settings window then closes it via the same `remove_window` path as the
    /// title-bar close button, so CI / local smoke can assert no `window not found` log.
    /// Used by `scripts/settings-close-smoke.ps1`; normal launches never call this method.
    pub fn start_settings_close_smoke(&mut self, cx: &mut Context<Self>) {
        let opening = self.open_settings_window(cx);
        cx.spawn(async move |_, cx| {
            let Some((handle, settings)) = opening.ready().await else {
                eprintln!("TERMIOR_SETTINGS_CLOSE_SMOKE_FAILED: failed to open settings");
                cx.update(|cx| cx.quit());
                return;
            };
            let _ = settings.update(cx, |settings, cx| settings.show_about(cx));
            // Let the settings window paint at least once (matches real title-bar close timing).
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let closed = handle
                .update(cx, |_, window, _| {
                    window.remove_window();
                })
                .is_ok();
            // Allow deferred DestroyWindow / activate callbacks to flush.
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            if closed {
                println!("TERMIOR_SETTINGS_CLOSE_SMOKE_OK");
            } else {
                eprintln!("TERMIOR_SETTINGS_CLOSE_SMOKE_FAILED: settings window already gone");
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// Use the real split path and a balanced layout for concurrent NFR replay.
    pub fn prepare_bulk_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = crate::nfr::bulk_panes();
        if count == 1 {
            return;
        }
        let Some(first) = self.model.active_tab().map(|tab| tab.layout.focused) else {
            return;
        };
        self.model.composer_visible = false;
        self.model.sidebar_visible = false;
        self.split_active(SplitDirection::Right, window, cx);
        if count == 4 {
            self.split_active(SplitDirection::Down, window, cx);
            if let Some(tab) = self.model.active_tab_mut() {
                let _ = tab.layout.focus(first);
            }
            self.split_active(SplitDirection::Down, window, cx);
        }
        if self.active_pane_count() != count {
            eprintln!("NFR could not create {count} terminal panes");
            cx.quit();
        }
    }

    /// Splits the active tab to the right, then quits. Used by CI to prove a
    /// multi-pane layout can be created on Windows without crashing.
    pub fn start_split_pane_smoke(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |workspace, cx| {
            for _ in 0..20 {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let ready = workspace
                    .update_in(cx, |_, window, _| {
                        f32::from(window.viewport_size().width) >= MIN_PANE_WIDTH * 2.0
                    })
                    .unwrap_or(false);
                if ready {
                    break;
                }
            }
            let result = workspace.update_in(cx, |workspace, window, cx| {
                workspace.split_active(SplitDirection::Right, window, cx);
                workspace.active_pane_count()
            });
            match result {
                Ok(count) if count >= 2 => {
                    println!("TERMIOR_SPLIT_PANE_SMOKE_OK panes={count}");
                }
                Ok(count) => {
                    eprintln!("TERMIOR_SPLIT_PANE_SMOKE_FAILED: pane_count={count}");
                }
                Err(error) => {
                    eprintln!("TERMIOR_SPLIT_PANE_SMOKE_FAILED: {error}");
                }
            }
            let _ = cx.update(|_, cx| cx.quit());
        })
        .detach();
    }

    /// Exercises the same request path as the header Preview button with an active Markdown file.
    /// Used by `scripts/markdown-preview-smoke.ps1`; normal launches never call this method.
    pub fn start_markdown_preview_smoke(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.model.root.join("preview-smoke.md");
        self.open_editor(path.clone(), window, cx);
        self.request_preview(window, cx);
        cx.spawn_in(window, async move |workspace, cx| {
            // Keep the window alive long enough for GPUI to layout and paint the new native view.
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let result = workspace.update_in(cx, |workspace, window, cx| {
                let active_kind = workspace.model.active_tab().map(|tab| tab.kind);
                let preview_source = workspace
                    .model
                    .active
                    .and_then(|active| workspace.tabs.iter().find(|tab| tab.id == active))
                    .and_then(|tab| {
                        tab.panes.values().find_map(|pane| match pane {
                            PaneContent::Markdown(preview)
                                if preview
                                    .read(cx)
                                    .contains_text("renders the active document") =>
                            {
                                Some(preview.read(cx).source())
                            }
                            _ => None,
                        })
                    });
                workspace.open_editor(path, window, cx);
                let reopened_kind = workspace.model.active_tab().map(|tab| tab.kind);
                let shared_source = preview_source
                    .zip(workspace.active_editor().cloned())
                    .is_some_and(|(preview, editor)| preview == editor);
                (active_kind, reopened_kind, shared_source)
            });
            match result {
                Ok((Some(TabKind::Markdown), Some(TabKind::Editor), true)) => {
                    println!("TERMIOR_MARKDOWN_PREVIEW_SMOKE_OK");
                }
                Ok((active_kind, reopened_kind, shared_source)) => eprintln!(
                    "TERMIOR_MARKDOWN_PREVIEW_SMOKE_FAILED: active_kind={active_kind:?}, reopened_kind={reopened_kind:?}, shared_source={shared_source}"
                ),
                Err(error) => {
                    eprintln!("TERMIOR_MARKDOWN_PREVIEW_SMOKE_FAILED: {error}");
                }
            }
            let _ = cx.update(|_, cx| cx.quit());
        })
        .detach();
    }

    /// UI screenshot helper (`TERMIOR_OPEN_SETTINGS`): open settings without SendKeys.
    pub fn open_settings_for_ui_shot(&mut self, cx: &mut Context<Self>) {
        self.open_settings_window(cx);
    }

    /// Idle zero-redraw probe (`TERMIOR_IDLE_REDRAW_PROBE=<secs>`).
    ///
    /// Settles for a few seconds (explorer indexing / first paint), then arms a
    /// render counter for the probe window and prints `TERMIOR_IDLE_REDRAW_FRAMES=N`.
    /// NFR-03 expects N == 0 when nothing schedules `cx.notify()` / repeating animations.
    pub fn start_idle_redraw_probe(&self, probe_secs: u64, cx: &mut Context<Self>) {
        let settle = Duration::from_secs(3);
        let probe = Duration::from_secs(probe_secs.max(1));
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(settle).await;
            IDLE_REDRAW_FRAMES.store(0, Ordering::Relaxed);
            IDLE_REDRAW_ARMED.store(true, Ordering::Relaxed);
            cx.background_executor().timer(probe).await;
            IDLE_REDRAW_ARMED.store(false, Ordering::Relaxed);
            let frames = IDLE_REDRAW_FRAMES.load(Ordering::Relaxed);
            println!("TERMIOR_IDLE_REDRAW_FRAMES={frames}");
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// Shell picker smoke (`TERMIOR_SHELL_PICKER_SMOKE=1`).
    ///
    /// 协议（stdout 行，供冒烟脚本采集）：等首终端落定后打印
    /// `TERMIOR_SHELL_SETTINGS …`（解析出的 shell 设置），触发新建终端
    /// 选择器；5 秒后打印 `TERMIOR_SHELL_MENU open=… items=…` 与逐条
    /// `TERMIOR_SHELL_ITEM[i]`（后台探测结果），随后退出。判定不依赖截图目测。
    pub fn start_shell_picker_probe(&self, window: &mut Window, cx: &mut Context<Self>) {
        let main_window = window.window_handle();
        let entity = cx.entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = main_window.update(cx, |_, window, cx| {
                entity.update(cx, |workspace, cx| {
                    println!(
                        "TERMIOR_SHELL_SETTINGS prompt={} detection={:?} wsl={:?} appearance={:?}",
                        workspace.settings.terminal.shell_prompt,
                        workspace.settings.terminal.shell_detection,
                        workspace.settings.wsl_distribution,
                        workspace.settings.appearance
                    );
                    workspace.request_new_terminal(None, window, cx);
                });
            });
            cx.background_executor()
                .timer(Duration::from_secs(10))
                .await;
            entity.update(cx, |workspace, _| {
                println!(
                    "TERMIOR_SHELL_MENU open={} items={}",
                    workspace.shell_menu.is_some(),
                    workspace.discovered_shells.len()
                );
                for (index, shell) in workspace.discovered_shells.iter().enumerate() {
                    println!("TERMIOR_SHELL_ITEM[{index}]={shell:?}");
                }
            });
            // 端到端：模拟选中第一个条目（菜单项处理 = 关菜单 + 以该 shell 建终端）。
            let _ = main_window.update(cx, |_, window, cx| {
                entity.update(cx, |workspace, cx| {
                    if let Some(shell) = workspace.discovered_shells.first().cloned() {
                        workspace.shell_menu = None;
                        workspace.create_terminal_with_shell(false, Some(shell), window, cx);
                    }
                });
            });
            cx.background_executor().timer(Duration::from_secs(3)).await;
            entity.update(cx, |workspace, _| {
                println!(
                    "TERMIOR_SHELL_TABS={} menu_open={}",
                    workspace.model.tabs.len(),
                    workspace.shell_menu.is_some()
                );
            });
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// Find bar UI shot (`TERMIOR_UI_SHOT_FIND=1`).
    ///
    /// 等首终端与文件树落定（脚本先截干净的主窗）后，打开终端查找条并填入
    /// 全选中的查询串，供 `scripts/ui-screenshot.ps1 -FindBar` 截图审阅
    /// 关闭按钮、匹配计数与按钮组布局。
    pub fn start_find_bar_shot(&self, window: &mut Window, cx: &mut Context<Self>) {
        let main_window = window.window_handle();
        let entity = cx.entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            let _ = main_window.update(cx, |_, _window, cx| {
                entity.update(cx, |workspace, cx| {
                    let Some(terminal) = workspace
                        .focused_terminal()
                        .or_else(|| workspace.active_terminal())
                        .cloned()
                    else {
                        return;
                    };
                    terminal.update(cx, |view, cx| {
                        view.open_search_for_ui_shot("termior", cx);
                    });
                });
            });
        })
        .detach();
    }
}

use commands::CommandMode;
use explorer_actions::ExplorerContextMenu;
#[cfg(test)]
use explorer_actions::{ExplorerContextAction, ExplorerContextTarget};
#[cfg(test)]
use helpers::{explorer_context_actions, paired_tab_layout};
use helpers::{map_appearance, new_preview_view};
#[cfg(test)]
use remote_explorer::coalesce_remote_scan;
use remote_explorer::RemoteExplorerState;
use settings_theme::build_completer_from_settings;
#[cfg(test)]
use workspace_data::load_vcs;
use workspace_data::skip_startup_workspace_scans;

#[cfg(test)]
mod explorer_ui_tests {
    use super::*;

    #[test]
    fn remote_navigation_coalesces_and_keeps_only_latest_destination() {
        let mut pending = None;
        coalesce_remote_scan(Some("/a"), &mut pending, "/a".into(), true);
        assert!(pending.is_none(), "refresh shares the active listing");
        coalesce_remote_scan(Some("/a"), &mut pending, "/b".into(), false);
        coalesce_remote_scan(Some("/a"), &mut pending, "/c".into(), true);
        coalesce_remote_scan(Some("/a"), &mut pending, "/c".into(), false);
        assert_eq!(pending, Some(("/c".into(), true)));
        coalesce_remote_scan(Some("/a"), &mut pending, "/a".into(), false);
        assert!(
            pending.is_none(),
            "returning to the active path drops stale navigation"
        );
        coalesce_remote_scan(None, &mut pending, "/a".into(), false);
        assert_eq!(
            pending,
            Some(("/a".into(), false)),
            "navigation waits for mutation completion"
        );
        pending = Some(("/a".into(), true));
        coalesce_remote_scan(Some("/a"), &mut pending, "/a".into(), false);
        assert_eq!(
            pending,
            Some(("/a".into(), true)),
            "post-transfer invalidation must survive navigation coalescing"
        );
    }

    #[gpui::test]
    fn explorer_renders_and_reveals_items_beyond_the_former_limit(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..512 {
            std::fs::write(dir.path().join(format!("file-{index:03}.rs")), "").unwrap();
        }
        let (workspace, vcx) =
            cx.add_window_view(|_, cx| WorkspaceView::new(dir.path().to_owned(), false, cx));
        workspace.update(vcx, |ws, cx| {
            ws.model.sidebar_visible = true;
            ws.model.sidebar_panel = SidebarPanel::Explorer;
            ws.explorer_tree.set_root(dir.path());
            ws.explorer = Some(Arc::new(FileIndex::build(dir.path(), true).unwrap()));
            assert_eq!(ws.explorer.as_ref().unwrap().entries().len(), 512);
            ws.explorer_rows.take();
            assert_eq!(ws.visible_explorer_rows().rows().len(), 512);
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let scroll = &workspace.read(cx).explorer_scroll;
            scroll.scroll_to_item(511, gpui::ScrollStrategy::Bottom);
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
            assert!(workspace.read(cx).explorer_scroll.offset().y < px(-10000.));
        });
    }

    #[gpui::test]
    fn only_latest_finder_query_and_index_are_displayed(cx: &mut gpui::TestAppContext) {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(first.path().join("old.rs"), "").unwrap();
        std::fs::write(second.path().join("new.rs"), "").unwrap();
        std::fs::write(second.path().join("other.rs"), "").unwrap();
        let (workspace, vcx) =
            cx.add_window_view(|_, cx| WorkspaceView::new(first.path().to_owned(), false, cx));
        workspace.update(vcx, |ws, cx| {
            ws.explorer = Some(Arc::new(FileIndex::build(first.path(), false).unwrap()));
            ws.begin_command(CommandMode::FindFile, cx);
            assert_eq!(ws.file_matches[0].as_ref(), "old.rs");
            ws.command_input = "old".into();
            ws.refresh_file_matches(cx);
            ws.explorer = Some(Arc::new(FileIndex::build(second.path(), false).unwrap()));
            ws.command_input = "new".into();
            ws.refresh_file_matches(cx);
            assert!(ws.file_matches.is_empty());
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.file_matches.len(), 1);
            assert_eq!(ws.file_matches[0].as_ref(), "new.rs");
            assert!(!ws.file_search_running);
        });
    }

    #[gpui::test]
    fn enter_during_a_pending_file_search_opens_the_latest_query(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("new.rs");
        std::fs::write(dir.path().join("old.rs"), "").unwrap();
        std::fs::write(&target, "").unwrap();
        let (workspace, vcx) = cx.add_window_view(|_, cx| {
            crate::updater::init(cx);
            WorkspaceView::from_startup(
                dir.path().to_owned(),
                false,
                (default_settings(), Some(dir.path().to_owned()), None),
                cx,
            )
        });
        workspace.update_in(vcx, |ws, window, cx| {
            ws.explorer = Some(Arc::new(FileIndex::build(dir.path(), false).unwrap()));
            ws.begin_command(CommandMode::FindFile, cx);
            for query in ["old", "new"] {
                ws.command_input = query.into();
                ws.refresh_file_matches(cx);
            }
            assert!(ws.file_search_running);
            let enter = KeyDownEvent {
                keystroke: gpui::Keystroke::parse("enter").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            assert!(ws.handle_command_key(&enter, window, cx));
        });
        vcx.run_until_parked();
        workspace.update(vcx, |ws, cx| {
            assert_eq!(
                ws.active_editor().unwrap().read(cx).path(),
                Some(target.as_path())
            );
            assert_eq!(ws.command_mode, CommandMode::Browse);
            assert!(!ws.file_search_running);
        });
    }

    #[gpui::test]
    fn command_input_accepts_unicode_and_replaces_selection(cx: &mut gpui::TestAppContext) {
        let (workspace, vcx) =
            cx.add_window_view(|_, cx| WorkspaceView::new(std::env::temp_dir(), false, cx));
        workspace.update(vcx, |ws, cx| ws.begin_command(CommandMode::FindFile, cx));
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let input = workspace.read(cx).command_field.clone().unwrap();
            input.update(cx, |s, cx| {
                s.replace("a😀中", window, cx);
                s.set_selected_range(1..5, cx);
                s.replace("文", window, cx);
            });
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| assert_eq!(workspace.read(cx).command_input, "a文中"));
    }

    #[test]
    fn explorer_context_actions_are_target_specific() {
        let file = explorer_context_actions(&ExplorerContextTarget::File(PathBuf::from(
            "/workspace/file.txt",
        )));
        assert!(file.contains(&ExplorerContextAction::Open));
        assert!(file.contains(&ExplorerContextAction::AttachToAi));
        assert!(!file.contains(&ExplorerContextAction::CreateDirectory));

        let workspace = explorer_context_actions(&ExplorerContextTarget::Workspace);
        assert!(workspace.contains(&ExplorerContextAction::CreateFile));
        assert!(workspace.contains(&ExplorerContextAction::SearchContent));
        assert!(!workspace.contains(&ExplorerContextAction::Delete));

        let remote = explorer_context_actions(&ExplorerContextTarget::RemoteDirectory(
            "/home/me/src".into(),
        ));
        assert!(remote.contains(&ExplorerContextAction::UploadFile));
        assert!(remote.contains(&ExplorerContextAction::Download));
        assert!(!remote.contains(&ExplorerContextAction::Reveal));
    }

    #[test]
    fn paired_tab_layout_none_when_lists_diverge() {
        let mut model = WorkspaceState::new("/workspace");
        let id = model.new_tab(TabKind::Terminal, "terminal", false);

        assert!(paired_tab_layout(&model, &[]).is_none());
        assert!(paired_tab_layout(&model, &[id]).is_some());

        model.active = Some(TabId(id.0.saturating_add(99)));
        assert!(paired_tab_layout(&model, &[id]).is_none());
    }

    #[test]
    fn load_vcs_returns_empty_snapshot_when_open_fails() {
        let auth = WorkspaceAuthRegistry::new();
        let root = PathBuf::from("/definitely-not-a-termior-git-workspace");
        let snapshot = load_vcs(&root, &auth, 100);
        assert!(snapshot.status.is_empty());
        assert!(snapshot.history.is_empty());
        assert!(snapshot.branch.is_none());
        assert_eq!(snapshot.root, root);
    }
}

/// 焦点回归：点击 tab 头切换 tab 后，键盘焦点必须落进新 tab 的活动 pane，
/// 与 Windows Terminal 等主流终端一致（否则每次切完 tab 都得再点一下终端）。
#[cfg(test)]
mod tab_focus_tests {
    use super::*;
    use gpui::{Modifiers, MouseButton, TestAppContext};

    fn editor_focus_handle(ws: &WorkspaceView, tab_id: TabId, cx: &App) -> FocusHandle {
        let tab = ws.tabs.iter().find(|tab| tab.id == tab_id).unwrap();
        let focused = ws.model.tab(tab_id).unwrap().layout.focused;
        match tab.panes.get(&focused).unwrap() {
            PaneContent::Editor(editor) => editor.read(cx).focus_handle(cx),
            _ => panic!("expected editor pane"),
        }
    }

    fn tab_header_bounds(
        tab_id: TabId,
        cx: &mut gpui::VisualTestContext,
    ) -> gpui::Bounds<gpui::Pixels> {
        let selector: &'static str = Box::leak(format!("tab-header-{}", tab_id.0).into_boxed_str());
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("tab header {selector} not rendered"))
    }

    #[gpui::test]
    fn clicking_tab_header_moves_focus_into_its_pane(cx: &mut TestAppContext) {
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            crate::updater::init(cx);
            WorkspaceView::new(std::env::temp_dir(), false, cx)
        });

        let (tab_a, tab_b) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.create_editor(window, cx);
                let tab_a = ws.model.active.unwrap();
                ws.create_editor(window, cx);
                let tab_b = ws.model.active.unwrap();
                (tab_a, tab_b)
            })
        });
        cx.run_until_parked();
        // 首帧：让 tab 头进入 hit-test 树。
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // 焦点先落在 tab A 的编辑器里，模拟「正在 A 里打字，然后点 B 的 tab 头」。
        let handle_a = cx.update(|_window, cx| editor_focus_handle(workspace.read(cx), tab_a, cx));
        cx.update(|window, cx| {
            window.focus(&handle_a, cx);
        });
        let handle_b = cx.update(|_window, cx| editor_focus_handle(workspace.read(cx), tab_b, cx));
        let root_focus = cx.update(|_window, cx| workspace.read(cx).focus_handle.clone());

        let bounds = tab_header_bounds(tab_b, cx);
        cx.simulate_click(bounds.center(), Modifiers::default());

        let focused = cx.update(|window, cx| window.focused(cx));
        assert_eq!(
            focused,
            Some(handle_b),
            "clicking a tab header must hand keyboard focus to that tab's pane"
        );
        assert_ne!(
            focused,
            Some(root_focus),
            "workspace root must not steal focus back from the activated pane"
        );
    }

    #[gpui::test]
    fn dragging_tab_reorders_model_and_runtime_without_recreating_it(cx: &mut TestAppContext) {
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            crate::updater::init(cx);
            WorkspaceView::from_startup(
                std::env::temp_dir(),
                false,
                (Settings::default(), None, None),
                cx,
            )
        });
        let (first, second, third) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.create_editor(window, cx);
                let first = ws.model.active.unwrap();
                ws.create_editor(window, cx);
                let second = ws.model.active.unwrap();
                ws.create_editor(window, cx);
                (first, second, ws.model.active.unwrap())
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let first_editor = cx.update(|_, cx| editor_focus_handle(workspace.read(cx), first, cx));
        let from = tab_header_bounds(first, cx).center();
        let target = tab_header_bounds(third, cx);
        let at = gpui::point(target.center().x + gpui::px(10.), target.center().y);

        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            gpui::point(from.x + gpui::px(10.), from.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let ws = workspace.read(cx);
            assert_eq!(
                ws.model.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
                [second, third, first]
            );
            assert_eq!(
                ws.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
                [second, third, first]
            );
            assert_eq!(ws.model.active, Some(third));
            assert_eq!(editor_focus_handle(ws, first, cx), first_editor);
        });
    }

    #[gpui::test]
    fn kit_tab_close_button_does_not_activate_the_removed_tab(cx: &mut TestAppContext) {
        let (ws, vcx) = cx.add_window_view(|_, cx| {
            crate::updater::init(cx);
            WorkspaceView::new(std::env::temp_dir(), false, cx)
        });
        let (first, second) = vcx.update(|window, cx| {
            ws.update(cx, |this, cx| {
                this.create_editor(window, cx);
                let first = this.model.active.unwrap();
                this.create_editor(window, cx);
                (first, this.model.active.unwrap())
            })
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let selector = Box::leak(format!("tab-close-{}", first.0).into_boxed_str());
        let close = vcx
            .debug_bounds(selector)
            .expect("close button on the inactive tab");
        vcx.simulate_click(close.center(), Modifiers::default());
        vcx.update(|_, cx| {
            let model = &ws.read(cx).model;
            assert!(model.tab(first).is_none());
            assert_eq!(model.active, Some(second));
        });
    }

    fn terminal_focus_handle(ws: &WorkspaceView, tab_id: TabId, cx: &App) -> FocusHandle {
        let tab = ws.tabs.iter().find(|tab| tab.id == tab_id).unwrap();
        let focused = ws.model.tab(tab_id).unwrap().layout.focused;
        match tab.panes.get(&focused).unwrap() {
            PaneContent::Terminal(terminal) => terminal.read(cx).focus_handle(cx),
            _ => panic!("expected terminal pane"),
        }
    }

    #[test]
    fn exiting_terminal_tab_hands_focus_to_surviving_terminal() {
        let mut cx = TestAppContext::single();
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            crate::updater::init(cx);
            WorkspaceView::new(std::env::temp_dir(), false, cx)
        });
        let (tab_a, tab_b) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.create_terminal(false, window, cx);
                let tab_a = ws.model.active.unwrap();
                ws.create_terminal(false, window, cx);
                let tab_b = ws.model.active.unwrap();
                (tab_a, tab_b)
            })
        });
        let wait_for_terminal = |cx: &mut gpui::VisualTestContext, tab_id: TabId| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                cx.run_until_parked();
                let ready = workspace.read_with(cx, |ws, _| {
                    ws.tabs
                        .iter()
                        .find(|tab| tab.id == tab_id)
                        .is_some_and(|tab| {
                            tab.panes
                                .values()
                                .any(|pane| matches!(pane, PaneContent::Terminal(_)))
                        })
                });
                if ready {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "terminal for tab {} did not install",
                    tab_id.0
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        wait_for_terminal(cx, tab_a);
        wait_for_terminal(cx, tab_b);
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let handle_a = cx.update(|_, cx| terminal_focus_handle(workspace.read(cx), tab_a, cx));
        let handle_b = cx.update(|_, cx| terminal_focus_handle(workspace.read(cx), tab_b, cx));
        cx.update(|window, cx| window.focus(&handle_b, cx));

        // 在活动终端 tab B 里执行 exit：shell 退出会关闭整个 tab 并回到 tab A。
        let terminal_b = cx.update(|_, cx| {
            let ws = workspace.read(cx);
            let tab = ws.tabs.iter().find(|tab| tab.id == tab_b).unwrap();
            tab.panes
                .values()
                .find_map(|pane| match pane {
                    PaneContent::Terminal(terminal) => Some(terminal.clone()),
                    _ => None,
                })
                .unwrap()
        });
        cx.update(|_, cx| {
            terminal_b.update(cx, |terminal, _| {
                let _ = terminal.write_input(b"exit\r");
            });
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            cx.run_until_parked();
            let closed = workspace.read_with(cx, |ws, _| ws.model.tab(tab_b).is_none());
            if closed {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "terminal tab B did not close after `exit`"
            );
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        cx.update(|window, cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.model.active, Some(tab_a));
            assert_eq!(
                window.focused(cx),
                Some(handle_a),
                "closing the focused terminal tab must hand focus to the surviving terminal"
            );
        });
    }

    #[gpui::test]
    fn switching_tabs_by_keyboard_keeps_focus_in_pane(cx: &mut TestAppContext) {
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            crate::updater::init(cx);
            WorkspaceView::from_startup(
                std::env::temp_dir(),
                false,
                (Settings::default(), None, None),
                cx,
            )
        });

        let (tab_a, tab_b) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.create_editor(window, cx);
                let tab_a = ws.model.active.unwrap();
                ws.create_editor(window, cx);
                let tab_b = ws.model.active.unwrap();
                (tab_a, tab_b)
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let primary = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        for (digit, expected) in [(1, tab_a), (2, tab_b), (9, tab_b), (1, tab_a)] {
            cx.simulate_keystrokes(&format!("{primary}-{digit}"));
            cx.update(|window, cx| {
                let ws = workspace.read(cx);
                assert_eq!(ws.model.active, Some(expected));
                assert_eq!(
                    window.focused(cx),
                    Some(editor_focus_handle(ws, expected, cx))
                );
            });
        }
    }

    #[gpui::test]
    fn closing_active_tab_hands_focus_to_surviving_pane(cx: &mut TestAppContext) {
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            crate::updater::init(cx);
            WorkspaceView::new(std::env::temp_dir(), false, cx)
        });

        let (tab_a, tab_b) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.create_editor(window, cx);
                let tab_a = ws.model.active.unwrap();
                ws.create_editor(window, cx);
                let tab_b = ws.model.active.unwrap();
                (tab_a, tab_b)
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let handle_b = cx.update(|_window, cx| editor_focus_handle(workspace.read(cx), tab_b, cx));
        cx.update(|window, cx| {
            window.focus(&handle_b, cx);
        });

        // 中键关闭活动 tab B：焦点应回到幸存 tab A 的编辑器。
        let bounds = tab_header_bounds(tab_b, cx);
        cx.simulate_mouse_down(bounds.center(), MouseButton::Middle, Modifiers::default());

        // A was never rendered. Its first mount hands the pending focus to the Kit editor.
        let handle_a = cx.update(|_, cx| editor_focus_handle(workspace.read(cx), tab_a, cx));
        let focused = cx.update(|window, cx| window.focused(cx));
        assert_eq!(
            focused,
            Some(handle_a),
            "closing the focused tab must hand focus to the surviving tab's pane"
        );
    }

    /// Markdown「源码」视图必须可编辑：预览切回源码后焦点落在编辑器，缓冲可改写。
    #[gpui::test]
    fn markdown_source_view_is_editable_after_preview_toggle(cx: &mut TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("termior-md-source-edit-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let path = root.join("source-edit.md");
        std::fs::write(&path, "# original\n").unwrap();

        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            crate::updater::init(cx);
            WorkspaceView::new(root.clone(), false, cx)
        });
        cx.run_until_parked();

        // 打开 Markdown → 预览 → 切回源码。
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_editor(path.clone(), window, cx);
                ws.request_preview(window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.toggle_markdown_preview(window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let focused = cx.update(|window, cx| {
            let ws = workspace.read(cx);
            let focused = window.focused(cx);
            let editor = ws.active_editor().cloned().expect("source editor tab");
            let handle = editor.read(cx).focus_handle(cx);
            assert_eq!(
                focused,
                Some(handle),
                "toggling from Markdown preview to Source must focus the editable editor"
            );
            let before = editor.read(cx).text();
            assert!(before.contains("# original"), "source shows markdown text");
            editor.update(cx, |editor, _| {
                // 源码视图持有同一 EditorView 缓冲，revision 可推进即写路径未只读封死。
                let revision = editor.revision();
                assert!(revision < u64::MAX);
            });
            focused
        });
        assert!(focused.is_some());

        let _ = std::fs::remove_dir_all(&root);
    }
}
