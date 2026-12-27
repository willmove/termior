//! `TerminalView` — GPUI 终端视图（FR-TERM-08 渲染 / FR-TERM-01 键盘）。
//!
//! 持有 alacritty `Term` 网格与 vte `Processor`，消费 PTY reader 线程过滤后的字节流。
//! 渲染用 canvas 逐 cell 绘制（背景 paint_quad + 前景文本 run），键盘经 keystroke 映射写回 PTY。
//! OSC 7/133/777 经 `OscParser` 旁路嗅探，并同步 cwd、shell integration 与代理状态。

use alacritty_terminal::{
    event::{Event as AlacrittyEvent, WindowSize as TerminalWindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point as TerminalPoint, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{
        cell::Flags, ClipboardType, Config as TermConfig, RenderableContent, Term, TermDamage,
        TermMode,
    },
    vte::ansi::{Color as VteColor, CursorShape, NamedColor, Rgb},
};
use futures::StreamExt;
use gpui::{
    canvas, div, fill, point, prelude::FluentBuilder, px, App, Bounds, ClipboardItem, Context,
    EventEmitter, FocusHandle, Focusable, Font, FontFeatures, FontStyle, FontWeight, Hsla,
    InputHandler, InteractiveElement, IntoElement, KeyDownEvent, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    ScrollEvent, SharedString, Size, StatefulInteractiveElement, StrikethroughStyle, Styled,
    Subscription, Task, TextAlign, TextRun, UTF16Selection, UnderlineStyle, WeakEntity, Window,
};
use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};
use termior_store::{TerminalSettings, UserKeymap};
use termior_terminal::{
    shared_terminal_service, CommandCreate, CommandOwner, CommandSessionId, Controller,
    LocalTerminalService, PtyData, PtySessionConfig, SpawnError, TerminalBridge,
    TerminalEventProxy, TerminalParser, TerminalService, TerminalServiceError,
};
use termior_terminal_core::{
    find_hyperlinks,
    osc::{AgentState, OscEvent},
    shell_integration::{cd_command, ShellKind},
    OscCommandTracker, OutputCursor, TerminalCommandRecord,
};
use termior_theme::{Color as ThemeColor, ResolvedPalette, TerminalPalette};
use termior_ui_kit::{tokens, Icon, SearchOverlay};

use crate::keystroke::{encode_paste, keystroke_to_pty_bytes};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use gpui::AppContext as _;

mod history_search;
use history_search::{GridSearch, Highlight};

const MAX_PTY_BATCH_BYTES: usize = 128 * 1024;
const INLINE_PTY_BYTES: usize = 8 * 1024;
static NEXT_TERMINAL_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn collect_pty_output(
    data: &mut PtyData,
    rx: &mut futures::channel::mpsc::Receiver<PtyData>,
    limit: usize,
) {
    while data.bytes.len() + data.events.len() < limit {
        let Ok(next) = rx.try_recv() else {
            break;
        };
        append_pty_output(data, next);
    }
}

fn append_pty_output(data: &mut PtyData, next: PtyData) {
    let shift = data.bytes.len();
    if shift >= INLINE_PTY_BYTES && data.bytes.capacity() < MAX_PTY_BATCH_BYTES {
        data.bytes.reserve_exact(MAX_PTY_BATCH_BYTES - shift);
    }
    data.bytes.extend_from_slice(&next.bytes);
    data.events.extend(next.events);
    data.event_offsets
        .extend(next.event_offsets.into_iter().map(|offset| offset + shift));
    data.localhost_urls.extend(next.localhost_urls);
    data.forward_notices.extend(next.forward_notices);
}

/// 终端网格四周与窗格边缘之间保留的间隙（像素）。避免文字紧贴窗格边框。
/// 取 `space::MD`——终端字号由用户设置驱动，但内边距仍落在 4px 栅格上。
const TERMINAL_PANE_PADDING: f32 = tokens::space::MD;

fn terminal_canvas<T: 'static>(
    prepaint: impl 'static + FnOnce(Bounds<Pixels>, &mut Window, &mut App) -> T,
    paint: impl 'static + FnOnce(Bounds<Pixels>, T, &mut Window, &mut App),
) -> gpui::Canvas<T> {
    canvas(prepaint, paint).size_full()
}

/// 附加到 Composer 的终端片段及其所属命令（FR-ATERM-05）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalAttachment {
    pub label: String,
    pub text: String,
    pub command: Option<termior_ai::CommandProvenance>,
}

/// 附件 chip 标签：`$ <命令>`（过长截断）加退出码。
fn command_label(record: &TerminalCommandRecord) -> String {
    const MAX_CHARS: usize = 40;
    let command = record.command.as_deref().unwrap_or("?");
    let mut label: String = command.chars().take(MAX_CHARS).collect();
    if command.chars().count() > MAX_CHARS {
        label.push('…');
    }
    match record.exit_code {
        Some(code) => format!("$ {label} · exit {code}"),
        None => format!("$ {label}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalViewEvent {
    TitleChanged(Option<String>),
    Bell,
    Exited(Option<i32>),
    /// 用户请求把接管的会话交回 Agent（Stage B 3.4）；由工作区转给 Composer。
    HandBack(CommandSessionId),
}

/// 终端 pane 的人机控制权横幅状态（Stage B 3.4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlBanner {
    /// Agent 任务持有写权限；用户可显式接管（键入同样即接管）。
    Agent,
    /// 用户接管了 Agent 曾持有的会话，可交回。
    UserTookOver,
}

/// A local Agent request may read the current grid from a worker. Never
/// retain a closed pane (and its scrollback) just for the Composer.
#[derive(Clone)]
pub(crate) struct TerminalOutputSource(std::sync::Weak<FairMutex<Term<TerminalEventProxy>>>);

impl TerminalOutputSource {
    pub(crate) fn read(&self) -> Option<String> {
        let grid = self.0.upgrade()?;
        let term = grid.lock();
        Some(terminal_buffer_tail_to_text(
            &term,
            termior_ai::context::RECENT_LINES_CAP,
        ))
    }
}

/// GPUI 终端视图。
pub struct TerminalView {
    exited: bool,
    exit_code: Option<i32>,
    bridge: TerminalBridge,
    /// spawn 时解析出的实际 shell 类型（cd 注入按此分派语法）。
    shell_kind: ShellKind,
    /// 是否为 WSL 会话（影响 cd 注入的路径形式）。
    is_wsl: bool,
    term: Arc<FairMutex<Term<TerminalEventProxy>>>,
    cached_frame: Option<Rc<TerminalFrame>>,
    scrollbar_viewport: Rc<Cell<Bounds<Pixels>>>,
    palette: ResolvedPalette,
    focus_handle: FocusHandle,
    /// PTY 字节消费任务（持有以避免被取消）。
    _consumer: Task<()>,
    pub(crate) output_group: crate::terminal_output::OutputGroup,
    bulk_probe: Option<Box<crate::nfr::BulkProbe>>,
    focus_in_subscription: Option<Subscription>,
    focus_out_subscription: Option<Subscription>,
    cols: usize,
    rows: usize,
    latest_cwd: Option<String>,
    /// shell/程序经 OSC 0/2 设置的原始标题（已清洗控制字符）。
    shell_title: Option<String>,
    /// 最近一次已 emit 的展示标题，用于去重（OSC 7 每个 prompt 都会上报）。
    emitted_title: Option<String>,
    localhost_urls: Vec<String>,
    /// OpenSSH forwarding failures reported in this (remote) session, in order.
    forward_notices: Vec<termior_ssh::forward::Notice>,
    agent_state: Option<AgentState>,
    command_tracker: OscCommandTracker,
    output_sequence: u64,
    marked_text: String,
    search_overlay: SearchOverlay,
    search_input: Option<gpui::Entity<InputState>>,
    search: GridSearch,
    /// 指针当前悬停命中的链接；仅悬停期间显示提示条，不再常驻遮挡底部行。
    hovered_link: Option<String>,
    /// 左键按下位置，用于区分"点击打开链接"与"拖拽框选"。
    mouse_down_position: Option<Point<Pixels>>,
    /// NFR-02 键入回显探针状态（仅 nfr-run 驱动的测量模式使用）。
    nfr_echo: NfrEchoProbe,
    #[cfg(any(windows, target_os = "macos"))]
    key_pending: Option<PendingEcho>,
    text_style: TerminalTextStyle,
    cell_width: f32,
    line_height_px: f32,
    viewport_origin: Point<Pixels>,
    /// 最近一帧光标单元格的窗口坐标（paint 闭包每帧刷新），IME 候选窗锚点。
    ime_cursor_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    scroll_px: f32,
    last_mouse_cell: Option<(i32, usize, Option<MouseButton>)>,
    keymap: UserKeymap,
    command_service: Arc<LocalTerminalService>,
    command_session_id: Option<CommandSessionId>,
    /// 最近持有本会话控制权的 Agent 任务；用户接管后据此提供“交还”操作，关闭横幅时清空。
    agent_controller: Option<String>,
    /// UI 线程的 PTY 写入统一走这条有界有序队列（见 `terminal_input`）。
    input_queue: Option<crate::terminal_input::TerminalInputQueue>,
}

/// The parser, its event stream and the grid move together from the launch
/// worker to the view. No second reader or competing parser touches the PTY.
pub(crate) struct PreparedTerminal {
    bridge: TerminalBridge,
    term: Term<TerminalEventProxy>,
    parser: TerminalParser,
    event_rx: futures::channel::mpsc::UnboundedReceiver<AlacrittyEvent>,
    output_rx: futures::channel::mpsc::Receiver<PtyData>,
    initial: Option<PtyData>,
}

impl PreparedTerminal {
    pub(crate) fn new(mut bridge: TerminalBridge, scrollback: usize) -> Self {
        let output_rx = bridge.take_output().unwrap_or_else(|| {
            // 不变量破坏时不 panic：已关闭的 channel 会让 UI 按 PTY EOF 处理。
            log::warn!("terminal bridge output channel already taken");
            let (tx, rx) = futures::channel::mpsc::channel(1);
            drop(tx);
            rx
        });
        let (event_proxy, event_rx) = TerminalEventProxy::new(bridge.writer());
        let size = PtySessionConfig::default();
        let term = Term::new(
            TermConfig {
                scrolling_history: scrollback,
                ..Default::default()
            },
            &TermSize {
                columns: size.cols as usize,
                screen_lines: size.rows as usize,
            },
            event_proxy,
        );
        Self {
            bridge,
            term,
            parser: TerminalParser::default(),
            event_rx,
            output_rx,
            initial: None,
        }
    }

    /// Shell plugins can wait for terminal replies before they finish loading.
    /// Parse a short prefix during platform startup. Stop at a packet boundary
    /// as soon as the UI requests the grid or the preview budget is reached.
    pub(crate) async fn read_until_handoff(
        &mut self,
        mut ready: futures::channel::oneshot::Receiver<()>,
    ) {
        loop {
            let next = futures::select_biased! {
                _ = ready => return,
                next = self.output_rx.next() => match next {
                    Some(data) => data,
                    None => return,
                },
            };
            self.parser.advance(&mut self.term, &next.bytes);
            let batch = match &mut self.initial {
                Some(batch) => {
                    append_pty_output(batch, next);
                    batch
                }
                None => self.initial.insert(next),
            };
            if batch.bytes.len() + batch.events.len() >= INLINE_PTY_BYTES {
                return;
            }
        }
    }
}

impl TerminalView {
    /// 创建终端视图：内部 spawn PTY、启动字节消费循环。
    /// 生产路径用 `from_bridge`（在 GPUI borrow 周期外 spawn，避免 RefCell 重入）；
    /// 本构造函数保留给测试/未来单测场景。PTY 启动失败时把错误交回调用方。
    #[allow(dead_code)]
    pub fn new(
        palette: ResolvedPalette,
        settings: TerminalSettings,
        keymap: UserKeymap,
        cx: &mut Context<Self>,
    ) -> Result<Self, SpawnError> {
        let bridge = TerminalBridge::spawn(&PtySessionConfig::default())?;
        Ok(Self::from_bridge(bridge, palette, settings, keymap, cx))
    }

    /// 用已 spawn 的 bridge 创建视图。
    /// bridge 在 GPUI borrow 周期外创建，避免阻塞事件循环导致 RefCell 重入。
    pub fn from_bridge(
        bridge: TerminalBridge,
        palette: ResolvedPalette,
        settings: TerminalSettings,
        keymap: UserKeymap,
        cx: &mut Context<Self>,
    ) -> Self {
        let terminal = PreparedTerminal::new(bridge, settings.scrollback_lines as usize);
        Self::from_prepared(terminal, palette, settings, keymap, Default::default(), cx)
    }

    pub(crate) fn from_prepared(
        terminal: PreparedTerminal,
        palette: ResolvedPalette,
        settings: TerminalSettings,
        keymap: UserKeymap,
        output_group: crate::terminal_output::OutputGroup,
        cx: &mut Context<Self>,
    ) -> Self {
        termior_ui_kit::init(cx);
        let PreparedTerminal {
            mut bridge,
            term,
            mut parser,
            mut event_rx,
            output_rx,
            mut initial,
        } = terminal;
        let cols = term.columns();
        let rows = term.screen_lines();
        let (bulk_probe, output_rx) = if crate::nfr::bulk_enabled() {
            match crate::nfr::BulkProbe::prepare(cx) {
                Ok((probe, rx)) => (Some(Box::new(probe)), rx),
                Err(err) => {
                    eprintln!("cannot start bulk replay: {err}");
                    std::process::exit(1)
                }
            }
        } else {
            (None, output_rx)
        };
        let exit_rx = bridge.take_exit().unwrap_or_else(|| {
            log::warn!("terminal bridge exit channel already taken");
            let (tx, rx) = futures::channel::oneshot::channel();
            drop(tx);
            rx
        });
        let command_service = shared_terminal_service();
        let pane_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let command_session_id = if bridge.is_remote() {
            None
        } else {
            command_service
                .register_pane(
                    CommandCreate {
                        owner: CommandOwner::User,
                        project_dir: pane_root.display().to_string(),
                        environment_id: "direct-pane".into(),
                        cwd: pane_root.display().to_string(),
                        shell: format!("{:?}", bridge.shell_kind()),
                        command: String::new(),
                        interactive: true,
                        rows: PtySessionConfig::default().rows,
                        cols: PtySessionConfig::default().cols,
                    },
                    bridge.writer(),
                )
                .map_err(|error| log::warn!("terminal pane registration failed: {error}"))
                .ok()
        };
        let terminal_id = command_session_id.as_ref().map_or_else(
            || {
                format!(
                    "terminal-{}",
                    NEXT_TERMINAL_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                )
            },
            |id| id.0.clone(),
        );
        let observed_service = command_service.clone();
        let observed_session = command_session_id.clone();
        // UI 线程绝不直接做 PTY 写：键入 / 粘贴 / 协议回包统一入队，
        // 由专用写线程按 FIFO 顺序写出（子进程不读 stdin 时写入会长期阻塞）。
        let input_writer = bridge.writer();
        let input_service = command_service.clone();
        let input_session = command_session_id.clone();
        let writer_clock = bridge.echo_clock().cloned();
        let input_queue = crate::terminal_input::TerminalInputQueue::spawn(move |bytes| {
            if let Some(clock) = &writer_clock {
                clock.writer_started();
            }
            if let Err(error) =
                write_user_input(&input_service, input_session.as_ref(), &input_writer, bytes)
            {
                log::warn!("terminal input write failed: {error}");
            }
        })
        .map_err(|error| log::warn!("terminal input thread failed to start: {error}"))
        .ok();
        log::info!("PTY attached: cols={cols} rows={rows}");

        let focus_handle = cx.focus_handle();
        let frame_executor = cx.background_executor().clone();

        let term = Arc::new(FairMutex::new(term));
        let output_grid = term.clone();
        let mut share = output_group.share(cx.entity().entity_id().as_non_zero_u64().get());
        // One ordered parser per pane. Keep short interactive responses on
        // the UI thread, but bound synchronous work even for a stream of tiny
        // reads. Await each bulk job before consuming the next batch.
        let mut rx = output_rx;
        // The launch worker may already have parsed a prefix. Include any
        // short tail that arrived during window creation before the first draw.
        let mut parsed_prefix = initial.as_ref().map_or(0, |data| data.bytes.len());
        if bulk_probe.is_none() {
            if initial.is_none() {
                initial = rx.try_recv().ok();
            }
            if let Some(data) = &mut initial {
                collect_pty_output(data, &mut rx, INLINE_PTY_BYTES);
                if data.bytes.len() < INLINE_PTY_BYTES {
                    parser.advance_shared(&output_grid, &data.bytes[parsed_prefix..]);
                    parsed_prefix = data.bytes.len();
                }
            }
        }
        let consumer = cx.spawn(async move |this, cx| {
            let mut inline_bytes = 0usize;
            let mut last_batch = std::time::Instant::now();
            let mut first_byte_seen = false;
            loop {
                let parsed = std::mem::take(&mut parsed_prefix);
                let mut data = match initial.take().or_else(|| rx.try_recv().ok()) {
                    Some(data) => data,
                    None => {
                        // A quiet split must never hold up its busy siblings.
                        share.idle();
                        let Some(data) = rx.next().await else {
                            break;
                        };
                        data
                    }
                };
                if parsed == 0 {
                    collect_pty_output(&mut data, &mut rx, MAX_PTY_BATCH_BYTES);
                }
                let bytes = data.bytes;
                let events = data.events;
                let event_offsets = data.event_offsets;
                let localhost_urls = data.localhost_urls;
                let forward_notices = data.forward_notices;
                if last_batch.elapsed() >= std::time::Duration::from_millis(4) {
                    inline_bytes = 0;
                }
                last_batch = std::time::Instant::now();
                inline_bytes = inline_bytes.saturating_add(bytes.len());
                let bytes = if parsed == bytes.len() {
                    bytes
                } else if inline_bytes >= INLINE_PTY_BYTES {
                    share.turn(&frame_executor).await;
                    let grid = output_grid.clone();
                    let (next, bytes) = frame_executor
                        .spawn(async move {
                            parser.advance_shared(&grid, &bytes[parsed..]);
                            (parser, bytes)
                        })
                        .await;
                    parser = next;
                    share.completed(bytes.len());
                    inline_bytes = 0;
                    bytes
                } else {
                    share.idle();
                    parser.advance_shared(&output_grid, &bytes[parsed..]);
                    bytes
                };
                let _ = this.update(cx, |view, cx| {
                    if !first_byte_seen {
                        first_byte_seen = true;
                        // A shell prompt often arrives in several packets. Let the
                        // normal invalidation below coalesce them. Forcing a layer
                        // display here can queue two transaction presents before
                        // the previous drawable is returned.
                        log::info!(
                            "first PTY bytes received ({} bytes), feeding Term grid",
                            bytes.len()
                        );
                    }
                    view.output_sequence = view.output_sequence.saturating_add(1);
                    if view.search_overlay.visible && !view.search_overlay.query.is_empty() {
                        view.update_search(cx);
                    }
                    #[cfg(windows)]
                    view.check_echo_cell();
                    if view.nfr_echo.sent_at.is_some() && view.nfr_echo.grid_at.is_none() {
                        view.nfr_echo.observe_output();
                        if let Some((write, read)) = view.bridge.echo_clock().and_then(|c| c.take())
                        {
                            view.nfr_echo.observe_io(write, read, last_batch);
                        }
                    }
                    if let Some(probe) = &mut view.bulk_probe {
                        probe.consumed(bytes.len(), cx);
                    }
                    #[cfg(any(windows, target_os = "macos"))]
                    view.request_echo_paint(&bytes, cx);
                    let output_cursor = OutputCursor {
                        sequence: view.output_sequence,
                    };
                    while let Ok(event) = event_rx.try_recv() {
                        view.handle_terminal_event(event, cx);
                    }
                    // 按事件在字节流中的位置交错喂入，命令输出捕获才能精确对齐 OSC 133 边界。
                    let mut consumed = 0;
                    for (ev, offset) in events.into_iter().zip(event_offsets) {
                        let offset = offset.clamp(consumed, bytes.len());
                        view.command_tracker
                            .observe_output(&bytes[consumed..offset]);
                        consumed = offset;
                        log::info!("OSC event: {ev:?}");
                        view.command_tracker.observe(&ev, output_cursor);
                        match ev {
                            OscEvent::Cwd { path, .. } => {
                                view.latest_cwd = Some(path);
                                view.update_display_title(cx);
                            }
                            OscEvent::AgentEvent(state) if view.agent_state != Some(state) => {
                                view.agent_state = Some(state);
                                cx.emit(state);
                            }
                            OscEvent::AgentEvent(_) => {}
                            _ => {}
                        }
                    }
                    view.command_tracker.observe_output(&bytes[consumed..]);
                    if let Some(id) = observed_session.as_ref() {
                        let _ = observed_service.observe_pane_output(id, bytes);
                    }
                    for url in localhost_urls {
                        if !view.localhost_urls.contains(&url) {
                            view.localhost_urls.push(url);
                        }
                    }
                    for notice in forward_notices {
                        if !view.forward_notices.contains(&notice) {
                            view.forward_notices.push(notice);
                        }
                    }
                    cx.notify();
                });
            }
            log::info!("PTY output stream ended");
            if let Some(id) = observed_session.as_ref() {
                let _ = observed_service.observe_pane_exit(id, None);
            }
            let exit_code = exit_rx.await.ok().flatten();
            let _ = this.update(cx, |view, cx| {
                view.exited = true;
                view.bridge.release_auth();
                view.exit_code = exit_code;
                cx.emit(TerminalViewEvent::Exited(exit_code));
                cx.notify();
            });
        });

        let text_style = TerminalTextStyle::from_settings(&settings);
        let line_height_px = text_style.font_size * text_style.line_height;
        let shell_kind = bridge.shell_kind();
        let is_wsl = bridge.is_wsl();
        Self {
            bridge,
            exited: false,
            exit_code: None,
            shell_kind,
            is_wsl,
            term,
            cached_frame: None,
            scrollbar_viewport: Rc::new(Cell::new(Bounds::default())),
            palette,
            focus_handle,
            _consumer: consumer,
            output_group,
            bulk_probe,
            focus_in_subscription: None,
            focus_out_subscription: None,
            cols,
            rows,
            latest_cwd: None,
            shell_title: None,
            emitted_title: None,
            localhost_urls: Vec::new(),
            forward_notices: Vec::new(),
            agent_state: None,
            command_tracker: OscCommandTracker::new(terminal_id, ""),
            output_sequence: 0,
            marked_text: String::new(),
            search_overlay: SearchOverlay::default(),
            search_input: None,
            search: GridSearch::default(),
            hovered_link: None,
            mouse_down_position: None,
            nfr_echo: NfrEchoProbe::default(),
            #[cfg(any(windows, target_os = "macos"))]
            key_pending: None,
            cell_width: text_style.font_size * 0.6 + text_style.letter_spacing,
            line_height_px,
            viewport_origin: Point::default(),
            ime_cursor_bounds: Rc::new(Cell::new(None)),
            scroll_px: 0.0,
            last_mouse_cell: None,
            text_style,
            keymap,
            command_service,
            command_session_id,
            agent_controller: None,
            input_queue,
        }
    }

    /// 本帧的控制权横幅：读取会话的 controller，而不是推断屏幕内容。
    fn control_banner(&mut self) -> Option<ControlBanner> {
        let id = self.command_session_id.as_ref()?;
        let session = self.command_service.session(id).ok()?;
        if session.state.is_terminal() {
            self.agent_controller = None;
            return None;
        }
        match session.controller {
            Controller::Task(task) => {
                self.agent_controller = Some(task);
                Some(ControlBanner::Agent)
            }
            Controller::User if self.agent_controller.is_some() => {
                Some(ControlBanner::UserTookOver)
            }
            Controller::User => None,
        }
    }

    /// 显式接管（横幅按钮）；与“键入即接管”走同一 writer 边界检查。
    pub fn take_over(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.take_over_user() {
            log::warn!("terminal take over failed: {error}");
        }
        cx.notify();
    }

    /// 请求交还 Agent：控制权变更由 Composer 的执行器完成，以便同时续跑等待中的任务。
    pub fn request_hand_back(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.command_session_id.clone() {
            cx.emit(TerminalViewEvent::HandBack(id));
        }
        cx.notify();
    }

    pub fn latest_cwd(&self) -> Option<&str> {
        self.latest_cwd.as_deref()
    }

    /// 应用主题切换后同步终端色板(背景/前景/16 色即时生效)。
    pub fn set_palette(&mut self, palette: ResolvedPalette, cx: &mut Context<Self>) {
        if self.palette != palette {
            self.cached_frame = None;
            self.palette = palette;
            cx.notify();
        }
    }

    /// 重新计算标签页展示标题并在变化时 emit（OSC 7 每个 prompt 都上报，必须去重）。
    fn update_display_title(&mut self, cx: &mut Context<Self>) {
        let display = display_title(self.shell_title.as_deref(), self.latest_cwd.as_deref());
        if display != self.emitted_title {
            self.emitted_title = display.clone();
            cx.emit(TerminalViewEvent::TitleChanged(display));
            cx.notify();
        }
    }

    pub fn localhost_urls(&self) -> &[String] {
        &self.localhost_urls
    }

    pub fn forward_notices(&self) -> &[termior_ssh::forward::Notice] {
        &self.forward_notices
    }

    pub(crate) fn local_output_source(&self) -> Option<TerminalOutputSource> {
        (!self.bridge.is_remote()).then(|| TerminalOutputSource(Arc::downgrade(&self.term)))
    }

    /// 已收到过 PTY 输出（shell 已起来）。
    pub fn has_output(&self) -> bool {
        self.output_sequence > 0
    }

    /// NFR-02 探针：像用户键入一样写入 `bytes`，并开始计时到回显上屏。
    pub fn nfr_echo_send(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> std::io::Result<()> {
        if let Some(clock) = self.bridge.echo_clock() {
            clock.arm();
        }
        #[cfg(windows)]
        {
            let point = self.term.lock().grid().cursor.point;
            self.nfr_echo.first_packet =
                std::env::var_os("TERMIOR_NFR_ECHO_FIRST_PACKET").is_some_and(|v| v == "1");
            if bytes == b"x" {
                self.nfr_echo.test_cell = Some(point);
            }
        }
        self.write_key(bytes, cx)?;
        self.nfr_echo.start();
        #[cfg(windows)]
        {
            self.nfr_echo.expect_x = bytes == b"x";
            self.nfr_echo.awaiting_cell = self.nfr_echo.sent_at;
            self.nfr_echo.cell_ready = None;
        }
        Ok(())
    }

    #[cfg(windows)]
    fn check_echo_cell(&mut self) {
        let Some(cell) = self.nfr_echo.test_cell else {
            return;
        };
        if self.nfr_echo.awaiting_cell.is_none() || self.nfr_echo.cell_ready.is_some() {
            return;
        }
        let term = self.term.lock();
        if cell.line.0 >= 0
            && (cell.line.0 as usize) < term.screen_lines()
            && cell.column.0 < term.columns()
            && (term.grid()[cell.line][cell.column].c == 'x') == self.nfr_echo.expect_x
        {
            self.nfr_echo.cell_ready = Some(std::time::Instant::now());
        }
    }

    /// 上一次探针键入是否还在等待回显上屏。
    pub fn nfr_echo_pending(&self) -> bool {
        self.nfr_echo.sent_at.is_some()
    }

    /// 已采集的回显延迟（ms）。
    pub fn nfr_echo_samples(&self) -> &[f64] {
        &self.nfr_echo.samples
    }

    pub(crate) fn nfr_echo_phases(&self) -> String {
        let probe = &self.nfr_echo;
        let p99 = |v: &[f64]| crate::nfr::percentile(v, 0.99).unwrap_or_default();
        let mut report = format!(
            "grid_p99_ms={:.2} frame_wait_p99_ms={:.2} echo_p50_ms={:.2} echo_p95_ms={:.2}",
            p99(&probe.grid_ms),
            p99(&probe.frame_wait_ms),
            crate::nfr::percentile(&probe.samples, 0.50).unwrap_or_default(),
            crate::nfr::percentile(&probe.samples, 0.95).unwrap_or_default(),
        );
        if let Some(io) = probe.io.as_ref() {
            report.push_str(&format!(
                " io_samples={} writer_p99_ms={:.2} pty_p99_ms={:.2} dispatch_p99_ms={:.2} parse_p99_ms={:.2}",
                io.pty.len(), p99(&io.writer), p99(&io.pty), p99(&io.dispatch), p99(&io.parse),
            ));
        }
        #[cfg(windows)]
        report.push_str(&crate::nfr::echo_submission_report());
        report
    }

    pub fn recent_commands(&self) -> &[TerminalCommandRecord] {
        self.command_tracker.records()
    }

    /// 当前选区作为 Composer 附件（FR-EXPL-06 / FR-ATERM-05）：按选中文本定位其所属命令，
    /// 定位不到时命令字段保持 unknown，不做猜测。
    pub fn selection_attachment(&self) -> Option<TerminalAttachment> {
        let text = self.term.lock().selection_to_string()?;
        if text.trim().is_empty() {
            return None;
        }
        let record = self.command_tracker.find_by_output(&text);
        Some(TerminalAttachment {
            label: record.map_or_else(
                || t!("ws.attach.terminal_selection").to_string(),
                command_label,
            ),
            command: record.map(|record| self.provenance(record)),
            text,
        })
    }

    /// 最近一条失败命令及其精确输出（去除控制序列后的尾部）。
    pub fn last_failed_attachment(&self) -> Option<TerminalAttachment> {
        let record = self.command_tracker.last_failed()?;
        self.command_attachment(&record.id)
    }

    pub(crate) fn command_attachment(&self, id: &str) -> Option<TerminalAttachment> {
        let record = self.recent_commands().iter().find(|r| r.id == id)?;
        let range = self.command_tracker.output_range(id);
        let mut label = command_label(record);
        if range.start > 0 {
            label.push_str(" · ");
            label.push_str(&tf!("terminal.history_tail","start"=>range.start+1,"end"=>range.end));
        }
        Some(TerminalAttachment {
            label,
            text: self
                .command_tracker
                .output_of(&record.id)
                .unwrap_or_default(),
            command: Some(self.provenance(record)),
        })
    }

    pub(crate) fn insert_draft(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if text.is_empty() || text.chars().any(char::is_control) {
            return false;
        }
        let mode = *self.term.lock().mode();
        if mode.contains(TermMode::ALT_SCREEN) {
            return false;
        }
        let written = self.write_input(&encode_paste(text, mode)).is_ok();
        if written {
            self.reveal_live_input(cx);
        }
        written
    }

    pub fn has_failed_command(&self) -> bool {
        self.command_tracker.last_failed().is_some()
    }

    fn provenance(&self, record: &TerminalCommandRecord) -> termior_ai::CommandProvenance {
        termior_ai::CommandProvenance {
            id: record.id.clone(),
            cwd: if record.cwd.is_empty() {
                self.latest_cwd.clone().unwrap_or_default()
            } else {
                record.cwd.clone()
            },
            command: record.command.clone(),
            exit_code: record.exit_code,
        }
    }

    /// 用户输入（键入、输入法上屏/预编辑、粘贴、拖入草稿）把视口拉回底部：
    /// 向上翻阅历史输出后重新输入时，当前输入光标必须立即可见，与 Windows
    /// Terminal 等终端一致。只由用户输入路径调用；协议回包、焦点报告、
    /// 鼠标上报与滚轮滚动本身不改变视口位置。
    fn reveal_live_input(&mut self, cx: &mut Context<Self>) {
        let mut term = self.term.lock();
        if term.grid().display_offset() == 0 {
            return;
        }
        term.scroll_display(Scroll::Bottom);
        drop(term);
        self.cached_frame = None;
        self.scroll_px = 0.0;
        cx.notify();
    }

    // Only typed input can expedite the next small echo. Focus reports,
    // mouse tracking, bulk paste and streaming output stay frame-paced.
    fn write_key(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> std::io::Result<()> {
        self.reveal_live_input(cx);
        self.write_input(bytes)?;
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.key_pending = (1..=64).contains(&bytes.len()).then(|| PendingEcho {
                sent: std::time::Instant::now(),
                #[cfg(windows)]
                allow_follow_up: !self.nfr_echo.first_packet,
            });
        }
        Ok(())
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn request_echo_paint(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let Some(pending) = self.key_pending.take() else {
            return;
        };
        let elapsed = pending.sent.elapsed();
        #[cfg(windows)]
        if bytes.is_empty() && elapsed <= std::time::Duration::from_millis(250) {
            self.key_pending = Some(pending); // OSC metadata only
            return;
        }
        if !interactive_echo(elapsed, bytes.len()) {
            return;
        }
        // ConPTY often hides the cursor, then sends the edit separately.
        // Keep the first paint fast (cursor movement may be the entire
        // response), and allow exactly one more for the actual text. Never
        // generate a local echo or wait for a timer on the input path.
        #[cfg(windows)]
        if pending.allow_follow_up && split_echo(bytes) {
            self.key_pending = Some(PendingEcho {
                allow_follow_up: false,
                ..pending
            });
        }
        self.request_focused_paint(cx);
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn request_focused_paint(&self, cx: &mut Context<Self>) {
        let Some(paint) = cx.try_global::<crate::gpu::InteractivePaint>().map(|h| h.0) else {
            return;
        };
        let Some(window) = cx.active_window() else {
            return;
        };
        let focus = self.focus_handle.clone();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                if window.is_window_active() && focus.is_focused(window) {
                    paint(window, cx);
                }
            });
        });
    }

    /// 把字节交给终端。UI 线程只入队，绝不阻塞在 PTY 写上；
    /// 队列不可用（写线程启动失败）时退回同步写。
    pub fn write_input(&self, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(queue) = self.input_queue.as_ref() {
            return queue.write(bytes);
        }
        self.write_input_blocking(bytes)
    }

    /// 协议回包与用户输入共用同一条有序队列。
    fn write_to_pty(&self, bytes: &[u8]) -> std::io::Result<()> {
        match self.input_queue.as_ref() {
            Some(queue) => queue.write(bytes),
            None => self.bridge.writer().write_all(bytes),
        }
    }

    fn write_input_blocking(&self, bytes: &[u8]) -> std::io::Result<()> {
        match self.command_session_id.as_ref() {
            Some(id) => match self
                .command_service
                .write_stdin(id, &Controller::User, bytes)
            {
                Ok(()) => Ok(()),
                Err(TerminalServiceError::ControllerMismatch { .. }) => {
                    self.take_over_user().map_err(std::io::Error::other)?;
                    self.command_service
                        .write_stdin(id, &Controller::User, bytes)
                        .map_err(std::io::Error::other)
                }
                Err(error) => Err(std::io::Error::other(error)),
            },
            None => self.bridge.writer().write_all(bytes),
        }
    }

    fn take_over_user(&self) -> Result<OutputCursor, String> {
        let id = self
            .command_session_id
            .as_ref()
            .ok_or_else(|| "terminal pane is not registered".to_owned())?;
        self.command_service
            .take_over(id)
            .map_err(|error| error.to_string())
    }

    /// 生成把本会话 shell 切到 `dir` 的注入命令（含回车），按 spawn 时解析的
    /// shell 类型与 WSL 状态选择语法（cmd 用 `cd /d`，WSL 转 `/mnt/<drive>` 路径）。
    pub fn cd_command_to(&self, dir: &std::path::Path) -> String {
        if self.bridge.is_remote() {
            return String::new();
        }
        cd_command(self.shell_kind, self.is_wsl, dir)
    }

    pub fn disconnect(&mut self) {
        let _ = self.bridge.kill();
    }

    pub fn has_exited(&self) -> bool {
        self.exited
    }
    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    fn handle_terminal_event(&mut self, event: AlacrittyEvent, cx: &mut Context<Self>) {
        match event {
            AlacrittyEvent::MouseCursorDirty
            | AlacrittyEvent::CursorBlinkingChange
            | AlacrittyEvent::Wakeup => cx.notify(),
            AlacrittyEvent::Title(title) => {
                self.shell_title = clean_terminal_title(title);
                self.update_display_title(cx);
            }
            AlacrittyEvent::ResetTitle => {
                self.shell_title = None;
                self.update_display_title(cx);
            }
            AlacrittyEvent::ClipboardStore(kind, text) => {
                let item = ClipboardItem::new_string(text);
                // Defer the clipboard access out of the current entity update: on
                // Windows, opening the clipboard can dispatch sent messages back into
                // our wndproc while this entity's RefCell is still borrowed.
                cx.defer(move |cx| match kind {
                    // GPUI's app context exposes the system clipboard everywhere.
                    // Primary selection is not portable (notably on Windows), so use
                    // the system clipboard as its fallback here.
                    ClipboardType::Clipboard | ClipboardType::Selection => {
                        cx.write_to_clipboard(item)
                    }
                });
            }
            AlacrittyEvent::ClipboardLoad(kind, formatter) => {
                // Same re-entrancy hazard as ClipboardStore above: read the clipboard
                // and reply to the PTY after the current update cycle completes.
                let writer = self.bridge.writer();
                let input_queue = self.input_queue.clone();
                cx.defer(move |cx| {
                    let text = match kind {
                        ClipboardType::Clipboard | ClipboardType::Selection => {
                            cx.read_from_clipboard()
                        }
                    }
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                    let reply = formatter(&text);
                    let result = match input_queue.as_ref() {
                        Some(queue) => queue.write(reply.as_bytes()),
                        None => writer.write_all(reply.as_bytes()),
                    };
                    if let Err(error) = result {
                        log::warn!("terminal clipboard reply failed: {error}");
                    }
                });
            }
            AlacrittyEvent::ColorRequest(index, formatter) => {
                let color = self.term.lock().colors()[index]
                    .unwrap_or_else(|| terminal_rgb_for_index(index, &self.palette));
                let reply = formatter(color);
                if let Err(error) = self.write_to_pty(reply.as_bytes()) {
                    log::warn!("terminal color reply failed: {error}");
                }
            }
            AlacrittyEvent::TextAreaSizeRequest(formatter) => {
                let size = TerminalWindowSize {
                    num_lines: self.rows.min(u16::MAX as usize) as u16,
                    num_cols: self.cols.min(u16::MAX as usize) as u16,
                    cell_width: self.cell_width.round().clamp(1.0, u16::MAX as f32) as u16,
                    cell_height: self.line_height_px.round().clamp(1.0, u16::MAX as f32) as u16,
                };
                let reply = formatter(size);
                if let Err(error) = self.write_to_pty(reply.as_bytes()) {
                    log::warn!("terminal size reply failed: {error}");
                }
            }
            AlacrittyEvent::Bell => {
                cx.emit(TerminalViewEvent::Bell);
                cx.notify();
            }
            AlacrittyEvent::Exit => {
                if let Some(id) = self.command_session_id.as_ref() {
                    let _ = self.command_service.observe_pane_exit(id, None);
                }
                cx.emit(TerminalViewEvent::Exited(None));
                cx.notify();
            }
            AlacrittyEvent::ChildExit(status) => {
                log::info!("terminal child exited: {status:?}");
                if let Some(id) = self.command_session_id.as_ref() {
                    let _ = self.command_service.observe_pane_exit(id, status.code());
                }
                cx.emit(TerminalViewEvent::Exited(status.code()));
                cx.notify();
            }
            AlacrittyEvent::PtyWrite(text) => {
                // `TerminalEventProxy` handles this synchronously; keep this branch defensive in
                // case an alternate proxy forwards it in the future.
                if let Err(error) = self.write_to_pty(text.as_bytes()) {
                    log::warn!("terminal protocol reply failed: {error}");
                }
            }
        }
    }

    /// Resize the terminal grid and PTY to the actual GPUI canvas dimensions.
    pub fn resize(
        &mut self,
        cols: usize,
        rows: usize,
        cell_width: f32,
        line_height_px: f32,
        viewport_origin: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if cols == 0 || rows == 0 {
            return;
        }
        let dimensions_changed = cols != self.cols || rows != self.rows;
        let metrics_changed = (self.cell_width - cell_width).abs() > f32::EPSILON
            || (self.line_height_px - line_height_px).abs() > f32::EPSILON;
        let origin_changed = self.viewport_origin != viewport_origin;
        if dimensions_changed {
            let pty_rows = rows.min(u16::MAX as usize) as u16;
            let pty_cols = cols.min(u16::MAX as usize) as u16;
            self.cached_frame = None;
            self.term.lock().resize(TermSize {
                columns: cols,
                screen_lines: rows,
            });
            if let Err(error) = self.bridge.resize(pty_rows, pty_cols) {
                log::warn!("PTY resize failed: {error}");
            }
            self.cols = cols;
            self.rows = rows;
            if self.search_overlay.visible {
                self.update_search(cx);
            }
        }
        if metrics_changed {
            self.cell_width = cell_width;
            self.line_height_px = line_height_px;
        }
        if origin_changed {
            self.viewport_origin = viewport_origin;
        }
        if dimensions_changed || metrics_changed || origin_changed {
            cx.notify();
        }
    }

    pub fn set_settings(
        &mut self,
        settings: &TerminalSettings,
        keymap: &UserKeymap,
        cx: &mut Context<Self>,
    ) {
        self.text_style = TerminalTextStyle::from_settings(settings);
        self.keymap = keymap.clone();
        let config = TermConfig {
            scrolling_history: settings.scrollback_lines as usize,
            ..Default::default()
        };
        self.cached_frame = None;
        self.term.lock().set_options(config);
        cx.notify();
    }

    pub fn has_selection(&self) -> bool {
        self.term
            .lock()
            .selection
            .as_ref()
            .is_some_and(|selection| !selection.is_empty())
    }

    pub fn copy_selection(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.term.lock().selection_to_string() {
            // Key listeners run inside this entity's update; defer the clipboard
            // access so Windows clipboard message pumping cannot re-enter while
            // the RefCell is borrowed (same hazard as in handle_terminal_event).
            cx.defer(move |cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        }
    }

    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        self.reveal_live_input(cx);
        let mode = *self.term.lock().mode();
        let writer = self.bridge.writer();
        let command_service = self.command_service.clone();
        let command_session_id = self.command_session_id.clone();
        let input_queue = self.input_queue.clone();
        // Same deferral as the copy path above.
        cx.defer(move |cx| {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let bytes = encode_paste(&text, mode);
                let result = match input_queue.as_ref() {
                    Some(queue) => queue.write(&bytes),
                    None => write_user_input(
                        &command_service,
                        command_session_id.as_ref(),
                        &writer,
                        &bytes,
                    ),
                };
                if let Err(error) = result {
                    log::warn!("PTY paste error: {error}");
                }
            }
        });
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let mut term = self.term.lock();
        let mut selection = Selection::new(
            SelectionType::Simple,
            TerminalPoint::new(term.topmost_line(), Column(0)),
            Side::Left,
        );
        selection.update(
            TerminalPoint::new(term.bottommost_line(), term.last_column()),
            Side::Right,
        );
        term.selection = Some(selection);
        drop(term);
        self.cached_frame = None;
        cx.notify();
    }

    pub fn open_search(&mut self, cx: &mut Context<Self>) {
        self.search_input = None;
        // A plain, link-free frame may not have needed a text index.
        self.cached_frame = None;
        self.search
            .origin
            .get_or_insert_with(|| self.term.lock().grid().display_offset());
        self.search_overlay.open();
        self.update_search(cx);
        cx.notify();
    }

    /// 查找条 UI 截图（对照 `open_settings_for_ui_shot`）：打开并填入全选中的
    /// 查询串，供 `scripts/ui-screenshot.ps1 -FindBar` 审阅布局与选区高亮。
    pub(crate) fn open_search_for_ui_shot(&mut self, query: &str, cx: &mut Context<Self>) {
        self.search_input = None;
        // A plain, link-free frame may not have needed a text index.
        self.cached_frame = None;
        self.search
            .origin
            .get_or_insert_with(|| self.term.lock().grid().display_offset());
        self.search_overlay.open();
        self.search_overlay.insert_text(query);
        self.search_overlay.select_all();
        self.update_search(cx);
        cx.notify();
    }

    /// 处理键盘输入：编码成 PTY 字节写回。
    fn handle_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let bound = self.keymap.bindings.values().any(|binding| {
            let primary_matches = if binding.primary {
                if cfg!(target_os = "macos") {
                    modifiers.platform && !modifiers.control
                } else {
                    modifiers.control
                }
            } else {
                modifiers.control && !modifiers.platform
            };
            primary_matches
                && modifiers.shift == binding.shift
                && modifiers.alt == binding.alt
                && key.eq_ignore_ascii_case(&binding.key)
        });
        // The Kit query field owns text editing, clipboard and IME while open.
        // Never forward an unhandled query keystroke into the PTY.
        if self.search_overlay.visible || !self.marked_text.is_empty() {
            // During composition the IME owns Enter, Escape and editing keys.
            // Only its committed text may reach the PTY.
            return;
        }
        if bound {
            return;
        }
        if is_copy_shortcut(&ev.keystroke) {
            self.copy_selection(cx);
            return;
        }
        if is_paste_shortcut(&ev.keystroke) {
            self.paste_clipboard(cx);
            return;
        }
        if is_select_all_shortcut(&ev.keystroke) {
            self.select_all(cx);
            return;
        }
        let bytes = keystroke_to_pty_bytes(&ev.keystroke, *self.term.lock().mode());
        if ev
            .keystroke
            .key_char
            .as_ref()
            .is_some_and(|text| !text.is_empty() && text.chars().all(|ch| !ch.is_control()))
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
        {
            // Only printable text is committed through InputHandler. macOS also
            // sets key_char for Enter ("\n") and Tab ("\t"); those must use
            // the terminal's control-key encoding instead.
            return;
        }
        if !bytes.is_empty() {
            // Tell macOS the key was handled so AppKit does not dispatch it
            // again through doCommandBySelector / the text input handler.
            cx.stop_propagation();
            if let Err(e) = self.write_key(&bytes, cx) {
                log::warn!("PTY write error: {e}");
            }
        }
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.restore(&mut self.term.lock());
        self.cached_frame = None;
        self.search_overlay.close();
        self.search_input = None;
        self.marked_text.clear();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn step_search(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.search_overlay.next(backwards);
        self.reveal_hit();
        if let Some(input) = &self.search_input {
            window.focus(&input.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::ui;
        use gpui::component::{Selectable, Sizable};
        let input = self.search_input.get_or_insert_with(|| {
            let query = self.search_overlay.query.clone();
            let len = query.len();
            let state = cx.new(|cx| InputState::new(window, cx).default_value(query));
            cx.subscribe_in(
                &state,
                window,
                |this, input, event: &InputEvent, window, cx| {
                    if this.search_input.as_ref() != Some(input) {
                        return;
                    }
                    match event {
                        InputEvent::Change => {
                            this.search_overlay.query = input.read(cx).value().to_string();
                            this.update_search(cx);
                            cx.notify();
                        }
                        InputEvent::PressEnter { shift, .. } => {
                            this.step_search(*shift, window, cx)
                        }
                        _ => {}
                    }
                },
            )
            .detach();
            state.update(cx, |input, cx| {
                input.focus(window, cx);
                input.set_selected_range(0..len, cx);
            });
            state
        });
        let p = &self.palette;
        let overlay = &self.search_overlay;
        let counter = tf!("find.counter", "current" => if overlay.total == 0 {0} else {overlay.current+1}, "total" => overlay.total);
        gpui::component::h_flex()
            .absolute()
            .top(px(8.))
            .right(px(10.))
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(ui::color(p.accent))
            .bg(ui::color(p.overlay))
            .text_color(ui::color(p.foreground))
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && !view
                        .search_input
                        .as_ref()
                        .is_some_and(|s| s.read(cx).is_composing())
                {
                    view.close_search(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .id("find-bar-input")
                    .debug_selector(|| "find-bar-input".to_owned())
                    .w(px(194.))
                    .child(Input::new(input).aria_label(t!("find.label")).small()),
            )
            .child(gpui::component::label::Label::new(counter).text_xs())
            .child(
                ui::button("find-bar-case", "Aa", ui::ButtonKind::Ghost, p)
                    .debug_selector(|| "find-bar-case".to_owned())
                    .accessibility_label(t!("find.case_sensitive"))
                    .tooltip(t!("find.case_sensitive"))
                    .selected(overlay.options.case_sensitive)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.search_overlay.options.case_sensitive =
                            !view.search_overlay.options.case_sensitive;
                        view.update_search(cx);
                        if let Some(input) = &view.search_input {
                            window.focus(&input.focus_handle(cx), cx);
                        }
                        cx.notify();
                    })),
            )
            .child(
                ui::icon_button("find-bar-prev", Icon::ChevronUp, t!("find.previous"), p)
                    .debug_selector(|| "find-bar-prev".to_owned())
                    .on_click(
                        cx.listener(|view, _, window, cx| view.step_search(true, window, cx)),
                    ),
            )
            .child(
                ui::icon_button("find-bar-next", Icon::ChevronDown, t!("find.next"), p)
                    .debug_selector(|| "find-bar-next".to_owned())
                    .on_click(
                        cx.listener(|view, _, window, cx| view.step_search(false, window, cx)),
                    ),
            )
            .child(
                ui::icon_button("find-bar-copy", Icon::WindowRestore, t!("ws.copy"), p).on_click(
                    cx.listener(|view, _, _, cx| {
                        if let Some(text) = view
                            .search
                            .copy(view.search_overlay.current, &view.term.lock())
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                    }),
                ),
            )
            .child(
                ui::icon_button("find-bar-close", Icon::Close, t!("find.close"), p)
                    .debug_selector(|| "find-bar-close".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| view.close_search(window, cx))),
            )
    }

    fn terminal_frame(&mut self) -> Rc<TerminalFrame> {
        let frame = terminal_frame_for_grid(
            &self.term,
            &self.palette,
            self.output_sequence,
            self.cached_frame.as_ref(),
        );
        self.cached_frame = Some(frame.clone());
        frame
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let pixels = event
            .delta
            .pixel_delta(px(self.line_height_px.max(1.0)))
            .y
            .as_f32();
        if self.scroll_px != 0.0 && self.scroll_px.signum() != pixels.signum() {
            self.scroll_px = 0.0;
        }
        self.scroll_px += pixels;
        let lines = (self.scroll_px / self.line_height_px.max(1.0)).trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_px -= lines as f32 * self.line_height_px.max(1.0);

        let (point, _) = self.terminal_point_for_position(event.position);
        let mode = *self.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            let button = if lines > 0 { 64 } else { 65 };
            if let Some(report) = mouse_report(point, button, true, event.modifiers, mode) {
                for _ in 0..lines.unsigned_abs() {
                    let _ = self.write_input(&report);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
            && !event.modifiers.shift
        {
            let bytes = alternate_scroll(lines);
            let _ = self.write_input(&bytes);
        } else {
            self.cached_frame = None;
            self.term.lock().scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    fn handle_focus_in(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.term.lock().mode().contains(TermMode::FOCUS_IN_OUT) {
            let _ = self.write_input(b"\x1b[I");
        }
        cx.notify();
    }

    fn handle_focus_out(&mut self, cx: &mut Context<Self>) {
        if self.term.lock().mode().contains(TermMode::FOCUS_IN_OUT) {
            let _ = self.write_input(b"\x1b[O");
        }
        cx.notify();
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let (point, side) = self.terminal_point_for_position(event.position);
        let mode = *self.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            if let Some(button) = mouse_button_code(event.button, false) {
                if let Some(report) = mouse_report(point, button, true, event.modifiers, mode) {
                    let _ = self.write_input(&report);
                }
            }
            // Mouse-aware terminal programs own right-click unless Shift is held.
            if event.button == MouseButton::Right {
                cx.stop_propagation();
            }
        } else if event.button == MouseButton::Left {
            let selection_type = match event.click_count {
                2 => SelectionType::Semantic,
                3.. => SelectionType::Lines,
                _ => SelectionType::Simple,
            };
            self.cached_frame = None;
            self.term.lock().selection = Some(Selection::new(selection_type, point, side));
            self.mouse_down_position = Some(event.position);
            cx.notify();
        }
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (point, side) = self.terminal_point_for_position(event.position);
        let mode = *self.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            let current = (point.line.0, point.column.0, event.pressed_button);
            if self.last_mouse_cell == Some(current) {
                return;
            }
            self.last_mouse_cell = Some(current);
            let should_report = mode.contains(TermMode::MOUSE_MOTION)
                || (mode.contains(TermMode::MOUSE_DRAG) && event.pressed_button.is_some());
            if should_report {
                if let Some(button) = mouse_motion_button_code(event.pressed_button) {
                    if let Some(report) = mouse_report(point, button, true, event.modifiers, mode) {
                        let _ = self.write_input(&report);
                    }
                }
            }
        } else {
            // 悬停链接检测：位置变化即刷新提示条与指针形状。
            let link = self.link_at_position(event.position);
            if link != self.hovered_link {
                self.hovered_link = link;
                cx.notify();
            }
            if event.pressed_button == Some(MouseButton::Left) {
                if let Some(selection) = self.term.lock().selection.as_mut() {
                    self.cached_frame = None;
                    selection.update(point, side);
                    cx.notify();
                }
            }
        }
    }

    fn handle_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_mouse_cell = None;
        let (point, _) = self.terminal_point_for_position(event.position);
        let mode = *self.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            if let Some(button) = mouse_button_code(event.button, false) {
                if let Some(report) = mouse_report(point, button, false, event.modifiers, mode) {
                    let _ = self.write_input(&report);
                }
            }
        } else if event.button == MouseButton::Left {
            let clicked_link = self
                .mouse_down_position
                .take()
                .is_some_and(|down| {
                    (down.x - event.position.x).abs() + (down.y - event.position.y).abs() < px(4.0)
                })
                .then(|| self.link_at_position(event.position))
                .flatten();
            if let Some(url) = clicked_link {
                // 点击（非拖选）落在链接上：打开并清掉按下时创建的空选区。
                if event.click_count == 1 {
                    self.cached_frame = None;
                    self.term.lock().selection = None;
                    let _ = termior_platform::open_external(&url);
                }
            }
            cx.notify();
        }
    }

    fn link_at_position(&self, position: Point<Pixels>) -> Option<String> {
        let (row, column, _) = self.viewport_cell(position);
        if let Some(frame) = &self.cached_frame {
            return frame.rows.get(row)?.link_at(column);
        }
        // A mouse-down invalidates selection before the next paint. A fast
        // mouse-up still needs hit testing, but only for the clicked row.
        let term = self.term.lock();
        if row >= term.screen_lines() {
            return None;
        }
        let snapshot = collect_snapshot_rows(&term, std::iter::once(row));
        drop(term);
        row_links(&snapshot.cells)
            .into_iter()
            .find(|(range, _)| range.contains(&column))
            .map(|(_, url)| url)
    }

    fn viewport_cell(&self, position: Point<Pixels>) -> (usize, usize, Side) {
        let relative_x = (position.x - self.viewport_origin.x).as_f32();
        let relative_y = (position.y - self.viewport_origin.y).as_f32();
        let raw_column = (relative_x.max(0.0) / self.cell_width.max(1.0)).floor() as usize;
        let column = raw_column.min(self.cols.saturating_sub(1));
        let cell_x = relative_x.max(0.0) % self.cell_width.max(1.0);
        let side = if cell_x >= self.cell_width.max(1.0) / 2.0 {
            Side::Right
        } else {
            Side::Left
        };
        let viewport_line = (relative_y.max(0.0) / self.line_height_px.max(1.0)).floor() as i32;
        let viewport_line = viewport_line.min(self.rows.saturating_sub(1) as i32);
        (viewport_line as usize, column, side)
    }

    fn terminal_point_for_position(&self, position: Point<Pixels>) -> (TerminalPoint, Side) {
        let (row, column, side) = self.viewport_cell(position);
        let display_offset = self
            .term
            .lock()
            .grid()
            .display_offset()
            .min(i32::MAX as usize) as i32;
        (
            TerminalPoint::new(Line(row as i32 - display_offset), Column(column)),
            side,
        )
    }
}

impl EventEmitter<AgentState> for TerminalView {}
impl EventEmitter<TerminalViewEvent> for TerminalView {}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = theme_color_to_hsla(self.palette.background);
        let fg = theme_color_to_hsla(self.palette.foreground);
        let focus = self.focus_handle.clone();
        let input_focus = focus.clone();
        if self.focus_in_subscription.is_none() {
            self.focus_in_subscription =
                Some(cx.on_focus_in(&focus, window, Self::handle_focus_in));
        }
        if self.focus_out_subscription.is_none() {
            self.focus_out_subscription = Some(cx.on_focus_out(
                &focus,
                window,
                |view, _event, _window, cx| view.handle_focus_out(cx),
            ));
        }
        let input_handler = TerminalInputHandler {
            view: cx.entity().downgrade(),
        };

        // 提前把 renderable content 收集成 owned 数据，避免 'static paint 闭包借用 &self.term。
        // render 在本帧 draw 内执行：回显输出已进网格、正在上屏，记为一次回显延迟。
        if self
            .bulk_probe
            .as_mut()
            .is_some_and(|probe| probe.render(window, cx))
        {
            self.bulk_probe = None;
        }
        self.nfr_echo.observe_render();
        #[cfg(windows)]
        if let (Some(sent), Some(ready)) =
            (self.nfr_echo.awaiting_cell, self.nfr_echo.cell_ready.take())
        {
            crate::nfr::echo_cell_drawn(sent, ready);
            self.nfr_echo.awaiting_cell = None;
        }
        let frame = self.terminal_frame();
        let search = if self.search_overlay.visible {
            self.search
                .visible(self.search_overlay.current, &self.term.lock())
        } else {
            vec![]
        };
        let hovered_link = self.hovered_link.clone();
        let control_banner = self.control_banner();
        let marked_text = self.marked_text.clone();
        let marked_col = frame.cursor.col;
        let marked_row = frame.cursor.row.max(0) as usize;
        let palette = self.palette.clone();
        let cols = self.cols;
        let rows = self.rows;
        let mut text_style = self.text_style.clone();
        // 配置里的 family 可能没装；GPUI 会静默回退到比例字体，导致 cell 宽与字形
        // advance 差近一倍。解析结果按名字缓存，逐帧调用只是一次哈希查找。
        text_style.font_family =
            crate::monospace_font::resolve(cx.text_system().as_ref(), &text_style.font_family);
        let text_style = text_style;
        let paint_style = text_style.clone();
        let view = cx.entity().downgrade();
        let marked_cell_width = self.cell_width;
        let marked_line_height = self.line_height_px;
        let current_cell_width = self.cell_width;
        let current_line_height = self.line_height_px;
        let current_origin = self.viewport_origin;
        let ime_cursor_bounds = self.ime_cursor_bounds.clone();
        let scrollbar_viewport = self.scrollbar_viewport.clone();
        let scrollbar_handle = TerminalScrollbarHandle {
            term: self.term.clone(),
            line_height_px: self.line_height_px,
            viewport: self.scrollbar_viewport.clone(),
        };

        div()
            .id("terminal-view")
            .debug_selector(|| "terminal-view".to_owned())
            .relative()
            .on_drop(
                cx.listener(|view, paths: &gpui::ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    if let Some(text) = termior_terminal_core::shell_integration::dropped_paths(
                        view.shell_kind,
                        view.is_wsl,
                        &paths.0,
                    ) {
                        if view.insert_draft(&text, cx) {
                            window.focus(&view.focus_handle, cx);
                        }
                    }
                }),
            )
            .track_focus(&focus)
            // Kit's Root binds Tab to focus traversal and the copy chord to
            // Copy. Leave both to `handle_key_down` while this pane is focused.
            .key_context(termior_ui_kit::RAW_KEYS_CONTEXT)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::handle_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::handle_mouse_up))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_scroll(cx.listener(Self::handle_scroll))
            // 指针离开终端时清掉悬停链接，避免提示条滞留。
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                if !*hovered && this.hovered_link.take().is_some() {
                    cx.notify();
                }
            }))
            .when(self.hovered_link.is_some(), |element| {
                element.cursor_pointer()
            })
            .size_full()
            .bg(bg)
            .text_color(fg)
            .child(terminal_canvas(
                move |bounds, window, _cx| {
                    scrollbar_viewport.set(bounds);
                    let line_height = px(text_style.font_size * text_style.line_height);
                    let cell_width = cell_advance_width(window, &text_style);
                    // 网格原点内移固定间隙，且可用宽高扣除两侧间隙，文字不再紧贴窗格边缘。
                    let origin = point(
                        bounds.origin.x + px(TERMINAL_PANE_PADDING),
                        bounds.origin.y + px(TERMINAL_PANE_PADDING),
                    );
                    let avail_width =
                        (bounds.size.width.as_f32() - 2.0 * TERMINAL_PANE_PADDING).max(0.0);
                    let avail_height =
                        (bounds.size.height.as_f32() - 2.0 * TERMINAL_PANE_PADDING).max(0.0);
                    let measured_cols = (avail_width / cell_width.max(1.0)).floor() as usize;
                    let measured_rows =
                        (avail_height / line_height.as_f32().max(1.0)).floor() as usize;
                    if measured_cols > 0
                        && measured_rows > 0
                        && (measured_cols != cols
                            || measured_rows != rows
                            || (current_cell_width - cell_width).abs() > f32::EPSILON
                            || (current_line_height - line_height.as_f32()).abs() > f32::EPSILON
                            || current_origin != origin)
                    {
                        let view = view.clone();
                        window.on_next_frame(move |_, cx| {
                            if let Some(view) = view.upgrade() {
                                view.update(cx, |view, cx| {
                                    view.resize(
                                        measured_cols,
                                        measured_rows,
                                        cell_width,
                                        line_height.as_f32(),
                                        origin,
                                        cx,
                                    );
                                });
                            }
                        });
                    }
                    LayoutInfo {
                        origin,
                        line_height,
                        cell_width,
                        cols: measured_cols.max(1),
                        rows: measured_rows.max(1),
                    }
                },
                move |_bounds, layout: LayoutInfo, window, cx| {
                    // Register the IME input handler only for the focused pane. With split
                    // panes, unconditional per-frame registrations from every pane fight
                    // each other, and on Windows each registration can trigger re-entrant
                    // IME/TSF (COM) message traffic. Zed's terminal element gates the same
                    // way (gpui's handle_input also checks focus internally on this rev).
                    if input_focus.is_focused(window) {
                        window.handle_input(&input_focus, input_handler, cx);
                    }
                    // IME 候选窗锚点：每帧按当前布局刷新，供 bounds_for_range 读取。
                    ime_cursor_bounds.set(Some(cursor_cell_bounds(
                        layout.origin,
                        layout.line_height,
                        layout.cell_width,
                        &frame.cursor,
                    )));
                    paint_terminal(&layout, &frame, &palette, &search, &paint_style, window, cx);
                },
            ))
            .child(
                Scrollbar::vertical(&scrollbar_handle)
                    .id("terminal-scrollbar")
                    .mode(ScrollbarMode::Hover),
            )
            // 查找条打开时预编辑串显示在查询框里，不再画到终端光标单元格上。
            .when(
                !marked_text.is_empty() && !self.search_overlay.visible,
                |element| {
                    element.child(
                        div()
                            .absolute()
                            .left(px(TERMINAL_PANE_PADDING
                                + marked_col as f32 * marked_cell_width
                                + 2.0))
                            .top(px(TERMINAL_PANE_PADDING
                                + marked_row as f32 * marked_line_height
                                + 1.0))
                            .px_1()
                            .bg(crate::ui::alpha(self.palette.accent, 0.35))
                            .child(SharedString::from(marked_text)),
                    )
                },
            )
            .when(self.search_overlay.visible, |element| {
                element.child(self.find_bar(window, cx))
            })
            .when_some(control_banner, |element, banner| {
                let p = &self.palette;
                let (message, action, primary) = match banner {
                    ControlBanner::Agent => (
                        t!("terminal.control.agent"),
                        t!("terminal.control.take_over"),
                        false,
                    ),
                    ControlBanner::UserTookOver => (
                        t!("terminal.control.user"),
                        t!("terminal.control.hand_back"),
                        true,
                    ),
                };
                element.child(
                    div()
                        .absolute()
                        .top(px(6.0))
                        .left(px(8.0))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(crate::ui::color(p.accent))
                        .bg(crate::ui::alpha(p.overlay, 0.95))
                        .text_color(crate::ui::color(p.foreground))
                        .text_xs()
                        .shadow_md()
                        .child(message)
                        .child(
                            crate::ui::button(
                                "terminal-control-action",
                                action,
                                if primary {
                                    crate::ui::ButtonKind::Primary
                                } else {
                                    crate::ui::ButtonKind::Subtle
                                },
                                p,
                            )
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |view, _, _, cx| {
                                    cx.stop_propagation();
                                    match banner {
                                        ControlBanner::Agent => view.take_over(cx),
                                        ControlBanner::UserTookOver => view.request_hand_back(cx),
                                    }
                                }),
                            ),
                        )
                        .when(banner == ControlBanner::UserTookOver, |bar| {
                            bar.child(
                                crate::ui::icon_button(
                                    "terminal-control-dismiss",
                                    Icon::Close,
                                    t!("terminal.control.dismiss"),
                                    p,
                                )
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(|view, _, _, cx| {
                                        cx.stop_propagation();
                                        view.agent_controller = None;
                                        cx.notify();
                                    }),
                                ),
                            )
                        }),
                )
            })
            .when_some(hovered_link, |element, url| {
                // 悬停提示条：仅在指针悬停于链接上时短暂出现（点击也可打开），
                // 不再常驻遮挡终端底部行。
                let target = url.clone();
                element.child(
                    div()
                        .absolute()
                        .bottom(px(6.0))
                        .left(px(6.0))
                        .flex()
                        .gap_1()
                        .child(
                            div()
                                .id("terminal-link-hover")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(crate::ui::alpha(self.palette.overlay, 0.92))
                                .border_1()
                                .border_color(crate::ui::border(&self.palette))
                                .text_color(crate::ui::color(self.palette.accent))
                                .cursor_pointer()
                                .text_xs()
                                .child(SharedString::from(url))
                                .on_mouse_down(gpui::MouseButton::Left, move |_, _, _| {
                                    let _ = termior_platform::open_external(&target);
                                }),
                        ),
                )
            })
    }
}

#[derive(Clone)]
struct TerminalScrollbarHandle {
    term: Arc<FairMutex<Term<TerminalEventProxy>>>,
    line_height_px: f32,
    viewport: Rc<Cell<Bounds<Pixels>>>,
}

impl TerminalScrollbarHandle {
    fn line_height(&self) -> f32 {
        self.line_height_px.max(1.0)
    }
}

impl ScrollbarHandle for TerminalScrollbarHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.viewport.get()
    }

    fn offset(&self) -> Point<Pixels> {
        let term = self.term.lock();
        let history = term.history_size();
        let display_offset = term.grid().display_offset().min(history);
        let from_top = history.saturating_sub(display_offset) as f32 * self.line_height();
        point(px(0.), px(-from_top))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let line_height = self.line_height();
        let mut term = self.term.lock();
        let history = term.history_size();
        if history == 0 {
            return;
        }
        let max_offset = history as f32 * line_height;
        let from_top_px = (-f32::from(offset.y)).clamp(0.0, max_offset);
        let from_top_lines = (from_top_px / line_height).round() as usize;
        let target_display = history.saturating_sub(from_top_lines.min(history));
        let current_display = term.grid().display_offset();
        let delta = target_display as i32 - current_display as i32;
        if delta != 0 {
            term.scroll_display(Scroll::Delta(delta));
        }
    }

    fn content_size(&self) -> Size<Pixels> {
        let viewport = self.viewport.get();
        let history = self.term.lock().history_size();
        Size {
            width: viewport.size.width,
            height: viewport.size.height + px(history as f32 * self.line_height()),
        }
    }
}

#[derive(Clone)]
struct TerminalInputHandler {
    view: WeakEntity<TerminalView>,
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        let view = self.view.upgrade()?;
        let view = view.read(cx);
        if view.search_overlay.visible {
            return None;
        }
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(
        &mut self,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<std::ops::Range<usize>> {
        let view = self.view.upgrade()?;
        let length = view.read(cx).marked_text.encode_utf16().count();
        (length > 0).then_some(0..length)
    }

    fn text_for_range(
        &mut self,
        _range: std::ops::Range<usize>,
        _actual_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<String> {
        None
    }

    fn replace_text_in_range(
        &mut self,
        _replacement_range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |view, cx| {
                if view.search_overlay.visible {
                    return;
                }
                let had_composition = !view.marked_text.is_empty();
                view.marked_text.clear();
                if let Err(error) = view.write_key(text.as_bytes(), cx) {
                    log::warn!("PTY IME write error: {error}");
                }
                // Plain text becomes visible only after the PTY responds.
                if had_composition {
                    cx.notify();
                }
            });
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _replacement_range: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_marked_range: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |view, cx| {
                view.marked_text = new_text.to_owned();
                // 预编辑一开始就把视口拉回光标所在行，IME 候选窗随之定位。
                view.reveal_live_input(cx);
                cx.notify();
            });
            // 预编辑串变化时重新上报锚点，窗口移动/缩放后候选窗仍贴住光标。
            window.invalidate_character_coordinates();
        }
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut App) {
        if let Some(view) = self.view.upgrade() {
            view.update(cx, |view, cx| {
                view.marked_text.clear();
                cx.notify();
            });
        }
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        // IME 候选窗定位（Windows 在 WM_IME_STARTCOMPOSITION 时经 GPUI 读取）：
        // 返回最近一帧光标单元格的窗口坐标，并按预编辑串 UTF-16 起点右移，
        // 与 Zed 终端行为一致。返回 None 会让各 IME 退回默认位置（小狼毫在
        // 窗口左上角、微软拼音在右下角）。
        let view = self.view.upgrade()?;
        let view = view.read(cx);
        if view.search_overlay.visible {
            return None;
        }
        let mut bounds = view.ime_cursor_bounds.get()?;
        bounds.origin.x += px(view.cell_width * range.start as f32);
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<usize> {
        None
    }
}

fn write_user_input(
    service: &LocalTerminalService,
    session_id: Option<&CommandSessionId>,
    fallback: &termior_terminal::WriterHandle,
    bytes: &[u8],
) -> std::io::Result<()> {
    match session_id {
        Some(id) => match service.write_stdin(id, &Controller::User, bytes) {
            Ok(()) => Ok(()),
            Err(TerminalServiceError::ControllerMismatch { .. }) => {
                service.take_over(id).map_err(std::io::Error::other)?;
                service
                    .write_stdin(id, &Controller::User, bytes)
                    .map_err(std::io::Error::other)
            }
            Err(error) => Err(std::io::Error::other(error)),
        },
        None => fallback.write_all(bytes),
    }
}

/// 渲染快照：owned 的 cells + 光标信息，可安全 move 进 'static paint 闭包。
struct TerminalFrame {
    cursor: CursorSnapshot,
    rows: Vec<Rc<PaintRow>>,
    display_offset: usize,
    sequence: u64,
    selection: bool,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
struct PaintRow {
    plan: TerminalPaintPlan,
    links: Vec<(std::ops::Range<usize>, String)>,
}

impl PaintRow {
    fn link_at(&self, column: usize) -> Option<String> {
        self.links
            .iter()
            .find(|(range, _)| range.contains(&column))
            .map(|(_, url)| url.clone())
    }
}

/// Consume damage exactly once per presented grid update. The parser may be
/// advancing on another thread, so snapshot and reset under the same lock.
/// A GPUI paint closure can still own the previous frame while we build this one.
fn terminal_frame_for_grid<T: alacritty_terminal::event::EventListener>(
    grid: &FairMutex<Term<T>>,
    palette: &ResolvedPalette,
    sequence: u64,
    previous: Option<&Rc<TerminalFrame>>,
) -> Rc<TerminalFrame> {
    let mut term = grid.lock();
    let display_offset = term.grid().display_offset();
    let previous = previous.filter(|frame| frame.display_offset == display_offset);
    if let Some(frame) = previous.filter(|frame| frame.sequence == sequence) {
        return frame.clone();
    }

    // Selection is managed outside the VTE damage tracker. History can shift
    // under a fixed viewport when the scrollback limit is reached.
    let selection = term.selection.is_some();
    let height = term.screen_lines();
    let reusable = previous.filter(|frame| {
        display_offset == 0 && !selection && !frame.selection && frame.rows.len() == height
    });
    let damage = match term.damage() {
        TermDamage::Partial(lines) if reusable.is_some() => {
            Some(lines.map(|line| line.line).collect::<Vec<_>>())
        }
        _ => None,
    };
    let snapshot = match &damage {
        Some(rows) => collect_snapshot_rows(&term, rows.iter().copied()),
        None => collect_snapshot(&term),
    };
    term.reset_damage();
    drop(term);

    let mut rows = match (damage, reusable) {
        (Some(_), Some(frame)) => frame.rows.clone(),
        _ => Vec::with_capacity(height),
    };
    let default_bg = theme_color_to_hsla(palette.background);
    for cells in snapshot.cells.chunk_by(|a, b| a.0 == b.0) {
        let row = cells[0].0 as usize;
        let painted = Rc::new(PaintRow {
            plan: plan_terminal_paint(cells, &snapshot.colors, palette, default_bg),
            links: row_links(cells),
        });
        if row == rows.len() {
            rows.push(painted);
        } else {
            rows[row] = painted;
        }
    }
    Rc::new(TerminalFrame {
        cursor: snapshot.cursor,
        rows,
        display_offset,
        sequence,
        selection,
    })
}

struct RenderSnapshot {
    /// (row:i32, col:usize, cell) —— 每个可见 cell。
    cells: Vec<(i32, usize, CellSnapshot)>,
    cursor: CursorSnapshot,
    colors: Vec<Option<Rgb>>,
}

/// Cell 的 owned 快照；保留组合字符和样式标志，避免把 VTE 网格降级为纯字符矩阵。
///
/// 基字符用 `char` 存，组合字符放 `zerowidth`（绝大多数 cell 为空，空 Vec 不分配），
/// 这样逐帧收集可视区时不再为每个 cell 分配一个 `String`（NFR-03 热路径）。
struct CellSnapshot {
    c: char,
    zerowidth: Vec<char>,
    fg: VteColor,
    bg: VteColor,
    underline_color: Option<VteColor>,
    flags: Flags,
    selected: bool,
}

impl CellSnapshot {
    /// 把 cell 的文本（基字符 + 组合字符）追加到 `out`。
    fn push_text(&self, out: &mut String) {
        out.push(self.c);
        out.extend(self.zerowidth.iter());
    }
}

#[cfg(any(windows, target_os = "macos"))]
struct PendingEcho {
    sent: std::time::Instant,
    #[cfg(windows)]
    allow_follow_up: bool,
}

// A short response containing DECTCEM off but not its matching on.
// The packet may include SGR, erase or cursor motion alongside it.
#[cfg(any(windows, test))]
fn split_echo(bytes: &[u8]) -> bool {
    bytes.len() <= 32
        && bytes.windows(6).any(|s| s == b"\x1b[?25l")
        && !bytes.windows(6).any(|s| s == b"\x1b[?25h")
}

#[cfg(any(windows, target_os = "macos", test))]
fn interactive_echo(elapsed: std::time::Duration, batch_len: usize) -> bool {
    // One-shot, bounded to a local echo or a short remote response. Large
    // command output still goes through the batched, vsync-paced path.
    elapsed <= std::time::Duration::from_millis(250) && (1..=4096).contains(&batch_len)
}

/// NFR-02 键入回显延迟探针：键入写入 PTY → shell 回显输出进入网格 → 包含它的那一帧
/// render。终点取在 render（本帧 draw 内）而非 present 之后，因此不含本帧剩余的
/// paint/present 耗时；那部分由帧耗时 p99 指标覆盖。
#[derive(Default)]
struct NfrEchoProbe {
    sent_at: Option<std::time::Instant>,
    grid_at: Option<std::time::Instant>,
    samples: Vec<f64>,
    grid_ms: Vec<f64>,
    frame_wait_ms: Vec<f64>,
    io: Option<Box<EchoIo>>,
    #[cfg(windows)]
    test_cell: Option<TerminalPoint>,
    #[cfg(windows)]
    expect_x: bool,
    #[cfg(windows)]
    awaiting_cell: Option<std::time::Instant>,
    #[cfg(windows)]
    cell_ready: Option<std::time::Instant>,
    #[cfg(windows)]
    first_packet: bool,
}

#[derive(Default)]
struct EchoIo {
    writer: Vec<f64>,
    pty: Vec<f64>,
    dispatch: Vec<f64>,
    parse: Vec<f64>,
}

impl NfrEchoProbe {
    fn start(&mut self) {
        self.sent_at = Some(std::time::Instant::now());
        self.grid_at = None;
    }

    fn observe_output(&mut self) {
        if self.sent_at.is_some() {
            self.grid_at.get_or_insert_with(std::time::Instant::now);
        }
    }

    fn observe_io(
        &mut self,
        write: std::time::Instant,
        read: std::time::Instant,
        dispatch: std::time::Instant,
    ) {
        let (Some(sent), Some(grid)) = (self.sent_at, self.grid_at) else {
            return;
        };
        if read > dispatch || dispatch > grid {
            return; // unrelated output already pending when the probe fired
        }
        // Keep the historical enqueue-to-render origin. If the writer
        // ran before try_send returned, the remaining queue wait is zero.
        let io = self.io.get_or_insert_with(Box::default);
        io.writer
            .push(write.saturating_duration_since(sent).as_secs_f64() * 1000.);
        io.pty.push(
            read.saturating_duration_since(write.max(sent))
                .as_secs_f64()
                * 1000.,
        );
        io.dispatch.push(
            dispatch
                .saturating_duration_since(read.max(sent))
                .as_secs_f64()
                * 1000.,
        );
        io.parse.push((grid - dispatch).as_secs_f64() * 1000.);
    }

    fn observe_render(&mut self) {
        let Some(grid) = self.grid_at.take() else {
            return;
        };
        if let Some(sent) = self.sent_at.take() {
            let now = std::time::Instant::now();
            self.samples.push((now - sent).as_secs_f64() * 1000.0);
            self.grid_ms.push((grid - sent).as_secs_f64() * 1000.0);
            self.frame_wait_ms.push((now - grid).as_secs_f64() * 1000.0);
        }
    }
}

/// 光标快照。
#[cfg_attr(test, derive(Debug, PartialEq))]
struct CursorSnapshot {
    shape: CursorShape,
    col: usize,
    row: i32,
}

/// 从 RenderableContent 收集 owned 快照（消耗 content，在 render 主线程完成）。
fn collect_snapshot<T: alacritty_terminal::event::EventListener>(term: &Term<T>) -> RenderSnapshot {
    collect_snapshot_rows(term, 0..term.screen_lines())
}

fn collect_snapshot_rows<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    rows: impl ExactSizeIterator<Item = usize>,
) -> RenderSnapshot {
    let RenderableContent {
        selection,
        cursor,
        display_offset,
        colors,
        ..
    } = term.renderable_content();
    let dynamic_colors = (0..alacritty_terminal::term::color::COUNT)
        .map(|index| colors[index])
        .collect();
    let cursor_point = cursor.point;
    let cursor_shape = cursor.shape;
    // Trim at the source, before allocating a CellSnapshot for every blank
    // column. Keep a cell even on empty lines for hyperlink row offsets.
    // A selection or OSC 11 override can paint the entire line, including
    // padding, so leave the final decision to the per-cell paint pass there.
    let trim = selection.is_none() && colors[NamedColor::Background as usize].is_none();
    let offset = display_offset.min(i32::MAX as usize) as i32;
    let mut cells = Vec::with_capacity(rows.len());
    for row in rows {
        let line = Line(row as i32 - offset);
        let columns = &term.grid()[line][..];
        let width = if trim {
            columns
                .iter()
                .rposition(|cell| {
                    cell.c != ' '
                        || !cell.flags.is_empty()
                        || cell.bg != VteColor::Named(NamedColor::Background)
                        || cell.zerowidth().is_some_and(|chars| !chars.is_empty())
                })
                .map_or(1, |col| col + 1)
        } else {
            columns.len()
        };
        cells.extend(columns[..width].iter().enumerate().map(|(col, cell)| {
            let zerowidth = cell
                .zerowidth()
                .map(|chars| chars.to_vec())
                .unwrap_or_default();
            let selected = selection.as_ref().is_some_and(|selection| {
                let indexed = alacritty_terminal::grid::Indexed {
                    point: TerminalPoint::new(line, Column(col)),
                    cell,
                };
                selection.contains_cell(&indexed, cursor_point, cursor_shape)
            });
            (
                row as i32,
                col,
                CellSnapshot {
                    c: cell.c,
                    zerowidth,
                    fg: cell.fg,
                    bg: cell.bg,
                    underline_color: cell.underline_color(),
                    flags: cell.flags,
                    selected,
                },
            )
        }));
    }
    let cursor = CursorSnapshot {
        shape: if display_offset == 0 {
            cursor_shape
        } else {
            CursorShape::Hidden
        },
        col: cursor_point.column.0,
        row: cursor_point.line.0,
    };
    RenderSnapshot {
        cells,
        cursor,
        colors: dynamic_colors,
    }
}

/// Only HTTP(S) links are recognized. Never allocate a text copy of an
/// ordinary row (including timestamps, drive letters and shell prompts).
fn row_links(cells: &[(i32, usize, CellSnapshot)]) -> Vec<(std::ops::Range<usize>, String)> {
    if !cells
        .windows(3)
        .any(|c| c[0].2.c == ':' && c[1].2.c == '/' && c[2].2.c == '/')
    {
        return Vec::new();
    }
    let mut text = String::with_capacity(cells.len());
    let mut starts = Vec::with_capacity(cells.len());
    for (_, _, cell) in cells {
        starts.push(text.len());
        if !cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            cell.push_text(&mut text);
        }
    }
    // A wide glyph's spacer has the same byte offset as the *next* glyph.
    // Use the last cell at the start offset and include both halves at the end.
    find_hyperlinks(&text)
        .into_iter()
        .map(|range| {
            let first = starts
                .partition_point(|&byte| byte <= range.start)
                .saturating_sub(1);
            let end = starts.partition_point(|&byte| byte < range.end);
            let end = if end < cells.len() && cells[end].2.flags.contains(Flags::WIDE_CHAR_SPACER) {
                end + 1
            } else {
                end
            };
            (first..end, text[range].to_owned())
        })
        .collect()
}

fn terminal_buffer_tail_to_text<T>(term: &Term<T>, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let bottom = term.bottommost_line().0;
    let requested_top = bottom.saturating_sub(max_lines.saturating_sub(1) as i32);
    let top = requested_top.max(term.topmost_line().0);
    let mut text = String::new();
    for line_index in top..=bottom {
        let line = &term.grid()[Line(line_index)];
        if line_index != top {
            text.push('\n');
        }
        let start = text.len();
        for column in 0..term.columns() {
            let cell = &line[Column(column)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            text.push(cell.c);
            if let Some(zerowidth) = cell.zerowidth() {
                text.extend(zerowidth);
            }
        }
        text.truncate(start + text[start..].trim_end().len());
    }
    text
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// 等宽字体的单字 advance 宽度（cell 宽）。
#[derive(Debug, Clone)]
struct TerminalTextStyle {
    font_family: SharedString,
    font_size: f32,
    line_height: f32,
    letter_spacing: f32,
}

impl TerminalTextStyle {
    fn from_settings(settings: &TerminalSettings) -> Self {
        Self {
            font_family: settings.font_family.clone().into(),
            font_size: settings.font_size.max(6) as f32,
            line_height: settings.line_height.max(0.8),
            letter_spacing: settings.letter_spacing,
        }
    }
}

fn cell_advance_width(window: &Window, style: &TerminalTextStyle) -> f32 {
    let run = TextRun {
        len: 1,
        font: Font {
            family: style.font_family.clone(),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            features: FontFeatures::default(),
            fallbacks: None,
        },
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(SharedString::from("M"), px(style.font_size), &[run], None);
    (line.width().as_f32() + style.letter_spacing).max(1.0)
}

/// 布局计算结果，prepaint → paint 之间传递。
struct LayoutInfo {
    origin: Point<Pixels>,
    line_height: Pixels,
    cell_width: f32,
    cols: usize,
    rows: usize,
}

/// 绘制终端：逐 cell 背景 + 按颜色分段的前景文本 run + 光标。
fn paint_terminal(
    layout: &LayoutInfo,
    frame: &TerminalFrame,
    palette: &ResolvedPalette,
    search: &[Highlight],
    text_style: &TerminalTextStyle,
    window: &mut Window,
    cx: &mut App,
) {
    let default_bg = theme_color_to_hsla(palette.background);

    let lh = layout.line_height;
    let cw = layout.cell_width;
    let origin = layout.origin;
    // The parent already fills the whole pane, including its padding.
    // Keep the original two compositing steps for translucent themes.
    if default_bg.a < 1.0 {
        let total_bounds = Bounds {
            origin,
            size: gpui::size(px(layout.cols as f32 * cw), lh * (layout.rows as f32)),
        };
        window.paint_quad(fill(total_bounds, default_bg));
    }

    // 绘制顺序必须是「全部背景 → 搜索高亮 → 全部文字 → 光标」：GPUI 按绘制先后与
    // 包围盒重叠决定层级，背景若与文字交错绘制，后一个 cell 的背景会盖住前一个 cell
    // 溢出的字形。宽字符（CJK）占两格却在自己那格就结束 run，其右半边正好被随后
    // spacer cell 的背景盖住——带背景色的行（选区、Claude Code 输入框）里中文因此只剩
    // 左半边。plan 把背景与文字分成两张表，顺序由结构保证，而不是靠循环里的时机。

    // 2) 背景层（同行连续同色已合并）
    for quad in frame.rows.iter().flat_map(|row| &row.plan.backgrounds) {
        let bounds = Bounds {
            origin: point(
                origin.x + px(quad.start_col as f32 * cw),
                origin.y + lh * quad.row as f32,
            ),
            size: gpui::size(px((quad.end_col - quad.start_col) as f32 * cw), lh),
        };
        window.paint_quad(fill(bounds, quad.color));
    }

    // 3) 搜索高亮：每个命中一个 quad（此前是逐 cell 线性扫描全部命中）。
    //    仍在文字之下，保证高亮不遮字。
    for hit in search {
        if hit.char_range.is_empty() {
            continue;
        }
        let bounds = Bounds {
            origin: point(
                origin.x + px(hit.char_range.start as f32 * cw),
                origin.y + lh * hit.line as f32,
            ),
            size: gpui::size(px(hit.char_range.len() as f32 * cw), lh),
        };
        let color = if hit.active {
            gpui::hsla(0.10, 0.85, 0.55, 0.75)
        } else {
            gpui::hsla(0.12, 0.70, 0.45, 0.45)
        };
        window.paint_quad(fill(bounds, color));
    }

    // 4) 文字层
    for run in frame.rows.iter().flat_map(|row| &row.plan.text_runs) {
        paint_text_run(run, origin, lh, cw, text_style, window, cx);
    }

    // 5) 光标块
    paint_cursor(&frame.cursor, palette, origin, lh, cw, window);
}

/// 一帧终端内容的绘制计划：背景与文字分表，由 [`paint_terminal`] 先画完全部背景再画文字。
#[cfg_attr(test, derive(Debug, PartialEq))]
struct TerminalPaintPlan {
    backgrounds: Vec<BackgroundQuad>,
    text_runs: Vec<PendingTextRun>,
}

/// 同一行内连续、同色的非默认背景段，列区间左闭右开。
#[derive(Debug, Clone, PartialEq)]
struct BackgroundQuad {
    row: i32,
    start_col: usize,
    end_col: usize,
    color: Hsla,
}

/// 纯函数：把快照拆成合并后的背景段与同样式文本 run（不依赖窗口，可单测）。
fn plan_terminal_paint(
    cells: &[(i32, usize, CellSnapshot)],
    colors: &[Option<Rgb>],
    palette: &ResolvedPalette,
    default_bg: Hsla,
) -> TerminalPaintPlan {
    let mut backgrounds: Vec<BackgroundQuad> = Vec::new();
    let mut background: Option<BackgroundQuad> = None;
    let mut text_runs: Vec<PendingTextRun> = Vec::new();
    let mut run_text = String::new();
    let mut run_style: Option<CellTextStyle> = None;
    let mut run_start_col: usize = 0;
    let mut run_next_col: usize = 0;
    let mut cur_row: i32 = cells.first().map_or(0, |first| first.0);

    // Resolve the common case of adjacent cells sharing SGR colours once.
    // Do not cache selection, inversion or dimming: those are per-cell.
    let mut previous_colors = None;
    // Skip only a row's unstyled padding. Keep the original column for
    // every interior space, combining mark, selected or decorated cell.
    let trim_padding = colors
        .get(NamedColor::Background as usize)
        .is_none_or(Option::is_none);
    let rows = cells.chunk_by(|a, b| a.0 == b.0);
    for (row, col, cell) in rows.flat_map(|mut row| {
        if trim_padding {
            while let Some((_, _, last)) = row.last() {
                if last.c != ' '
                    || !last.flags.is_empty()
                    || last.selected
                    || last.bg != VteColor::Named(NamedColor::Background)
                    || !last.zerowidth.is_empty()
                {
                    break;
                }
                row = &row[..row.len() - 1];
            }
        }
        row
    }) {
        // 换行：结束上一行的背景段与文本段
        if *row != cur_row {
            backgrounds.extend(background.take());
            if let Some(style) = run_style.take() {
                push_text_run(&mut text_runs, &mut run_text, style, run_start_col, cur_row);
            }
            cur_row = *row;
            run_start_col = *col;
            run_next_col = *col;
        }

        let (mut cell_bg, mut cell_fg) = match previous_colors {
            Some((bg, fg, resolved)) if bg == cell.bg && fg == cell.fg => resolved,
            _ => {
                let pair = (
                    resolve_color(cell.bg, palette, colors),
                    resolve_color(cell.fg, palette, colors),
                );
                previous_colors = Some((cell.bg, cell.fg, pair));
                pair
            }
        };
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut cell_fg, &mut cell_bg);
        }
        if cell.selected {
            std::mem::swap(&mut cell_fg, &mut cell_bg);
        }
        if cell.flags.contains(Flags::DIM) {
            cell_fg = cell_fg.opacity(0.7);
        }

        if cell_bg == default_bg {
            backgrounds.extend(background.take());
        } else {
            match background.as_mut() {
                Some(quad) if quad.end_col == *col && quad.color == cell_bg => {
                    quad.end_col = col + 1;
                }
                _ => {
                    backgrounds.extend(background.take());
                    background = Some(BackgroundQuad {
                        row: *row,
                        start_col: *col,
                        end_col: col + 1,
                        color: cell_bg,
                    });
                }
            }
        }

        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }

        let hidden = cell.flags.contains(Flags::HIDDEN);
        let underline = cell
            .flags
            .intersects(Flags::ALL_UNDERLINES)
            .then(|| UnderlineStyle {
                thickness: px(1.0),
                color: Some(
                    cell.underline_color
                        .map(|color| resolve_color(color, palette, colors))
                        .unwrap_or(cell_fg),
                ),
                wavy: cell.flags.contains(Flags::UNDERCURL),
            });
        let strikethrough = cell
            .flags
            .contains(Flags::STRIKEOUT)
            .then(|| StrikethroughStyle {
                thickness: px(1.0),
                color: Some(cell_fg),
            });
        let style = CellTextStyle {
            fg: cell_fg,
            weight: if cell.flags.contains(Flags::BOLD) {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            font_style: if cell.flags.contains(Flags::ITALIC) {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
            underline,
            strikethrough,
        };
        let cell_width = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        let append = !hidden && run_style.as_ref() == Some(&style) && *col == run_next_col;
        if !append {
            if let Some(previous_style) = run_style.take() {
                push_text_run(
                    &mut text_runs,
                    &mut run_text,
                    previous_style,
                    run_start_col,
                    cur_row,
                );
            }
            run_start_col = *col;
            run_style = (!hidden).then_some(style);
        }
        if !hidden {
            cell.push_text(&mut run_text);
        }
        run_next_col = col.saturating_add(cell_width);
        // 宽字符占两列，而 force_width 只会把下一个基字形吸附到 +1 个 cell 宽，
        // 表达不了这个跨度；就地结束该 run，让后面的字符从自己的真实列重新锚定。
        if cell_width == 2 {
            if let Some(wide_style) = run_style.take() {
                push_text_run(
                    &mut text_runs,
                    &mut run_text,
                    wide_style,
                    run_start_col,
                    cur_row,
                );
            }
        }
    }
    backgrounds.extend(background.take());
    if let Some(style) = run_style.take() {
        push_text_run(&mut text_runs, &mut run_text, style, run_start_col, cur_row);
    }
    TerminalPaintPlan {
        backgrounds,
        text_runs,
    }
}
/// 已合并、待绘制的一段同样式文本。
#[cfg_attr(test, derive(Debug, PartialEq))]
struct PendingTextRun {
    text: SharedString,
    style: CellTextStyle,
    start_col: usize,
    row: i32,
}

/// 结束当前文本 run：纯空白且无下划线/删除线的段不画（背景已由背景层负责）。
fn push_text_run(
    runs: &mut Vec<PendingTextRun>,
    text: &mut String,
    style: CellTextStyle,
    start_col: usize,
    row: i32,
) {
    // Plain trailing ASCII spaces have no ink. Keep decorated spaces and
    // other whitespace glyphs, and never shift the following run's column.
    if style.underline.is_none() && style.strikethrough.is_none() {
        text.truncate(text.trim_end_matches(' ').len());
    }
    if text.is_empty() {
        return;
    }
    runs.push(PendingTextRun {
        text: SharedString::from(std::mem::take(text)),
        style,
        start_col,
        row,
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CellTextStyle {
    fg: Hsla,
    weight: FontWeight,
    font_style: FontStyle,
    underline: Option<UnderlineStyle>,
    strikethrough: Option<StrikethroughStyle>,
}

/// 画一段同样式文本：shape 成 ShapedLine 后 paint。
fn paint_text_run(
    run: &PendingTextRun,
    origin: Point<Pixels>,
    lh: Pixels,
    cw: f32,
    text_style: &TerminalTextStyle,
    window: &mut Window,
    cx: &mut App,
) {
    let PendingTextRun {
        text,
        style,
        start_col,
        row,
    } = run;
    let len = text.len();
    let shared = text.clone();
    let run = TextRun {
        len,
        font: Font {
            family: text_style.font_family.clone(),
            weight: style.weight,
            style: style.font_style,
            features: FontFeatures::default(),
            fallbacks: None,
        },
        color: style.fg,
        background_color: None,
        underline: style.underline,
        strikethrough: style.strikethrough,
    };
    // force_width 让 GPUI 把每个基字形吸附到 `i * cw`（组合符号仍跟随基字形），
    // 这是终端网格该走的路径 —— 否则 fallback 字体里的字形（CJK、Nerd Font 图标）
    // advance 和 cell 宽不一致，会把同一段 run 里后面的字符整体推歪。
    let line =
        window
            .text_system()
            .shape_line(shared, px(text_style.font_size), &[run], Some(px(cw)));
    let line_x = origin.x + px(*start_col as f32 * cw);
    let baseline_y = origin.y + lh * *row as f32;
    let _ = line.paint(
        point(line_x, baseline_y),
        lh,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// 光标单元格矩形。paint_cursor 的绘制与 IME 候选窗锚点共用此几何，
/// 保证候选窗贴着用户看到的光标，而不是 IME 的默认回退位置。
fn cursor_cell_bounds(
    origin: Point<Pixels>,
    line_height: Pixels,
    cell_width: f32,
    cursor: &CursorSnapshot,
) -> Bounds<Pixels> {
    let col = cursor.col as f32;
    let row = cursor.row as f32;
    Bounds {
        origin: point(
            origin.x + px(col * cell_width),
            origin.y + line_height * row,
        ),
        size: gpui::size(px(cell_width), line_height),
    }
}

/// 绘制光标。
fn paint_cursor(
    cursor: &CursorSnapshot,
    palette: &ResolvedPalette,
    origin: Point<Pixels>,
    lh: Pixels,
    cw: f32,
    window: &mut Window,
) {
    let cell_bounds = cursor_cell_bounds(origin, lh, cw, cursor);
    let cell_origin = cell_bounds.origin;
    let color = theme_color_to_hsla(palette.foreground);
    match cursor.shape {
        CursorShape::Block => {
            // Keep the glyph legible without a second text pass by using a translucent block.
            window.paint_quad(fill(cell_bounds, color.opacity(0.55)));
        }
        CursorShape::HollowBlock => {
            let thickness = px(1.0);
            window.paint_quad(fill(
                Bounds {
                    origin: cell_origin,
                    size: gpui::size(px(cw), thickness),
                },
                color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(cell_origin.x, cell_origin.y + lh - thickness),
                    size: gpui::size(px(cw), thickness),
                },
                color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: cell_origin,
                    size: gpui::size(thickness, lh),
                },
                color,
            ));
            window.paint_quad(fill(
                Bounds {
                    origin: point(cell_origin.x + px(cw) - thickness, cell_origin.y),
                    size: gpui::size(thickness, lh),
                },
                color,
            ));
        }
        CursorShape::Underline => {
            let b = Bounds {
                origin: point(cell_origin.x, cell_origin.y + lh - px(2.0)),
                size: gpui::size(px(cw), px(2.0)),
            };
            window.paint_quad(fill(b, color));
        }
        CursorShape::Beam => {
            let b = Bounds {
                origin: cell_origin,
                size: gpui::size(px(2.0), lh),
            };
            window.paint_quad(fill(b, color));
        }
        CursorShape::Hidden => {}
    }
}

fn resolve_color(c: VteColor, palette: &ResolvedPalette, colors: &[Option<Rgb>]) -> Hsla {
    match c {
        VteColor::Spec(Rgb { r, g, b }) => theme_color_to_hsla(ThemeColor { r, g, b }),
        VteColor::Named(named) => {
            if let Some(Some(Rgb { r, g, b })) = colors.get(named as usize) {
                theme_color_to_hsla(ThemeColor {
                    r: *r,
                    g: *g,
                    b: *b,
                })
            } else if matches!(named, NamedColor::Foreground) {
                theme_color_to_hsla(palette.foreground)
            } else if matches!(named, NamedColor::Background) {
                theme_color_to_hsla(palette.background)
            } else {
                named_to_theme(named, &palette.terminal)
                    .map(theme_color_to_hsla)
                    .unwrap_or_else(|| theme_color_to_hsla(palette.foreground))
            }
        }
        VteColor::Indexed(idx) => {
            if let Some(Some(Rgb { r, g, b })) = colors.get(idx as usize) {
                theme_color_to_hsla(ThemeColor {
                    r: *r,
                    g: *g,
                    b: *b,
                })
            } else {
                indexed_to_theme(idx, &palette.terminal)
                    .map(theme_color_to_hsla)
                    .unwrap_or_else(|| theme_color_to_hsla(palette.foreground))
            }
        }
    }
}

/// 命名色（0-15）映射到主题 16 色调色板。
fn named_to_theme(named: NamedColor, pal: &TerminalPalette) -> Option<ThemeColor> {
    use NamedColor::*;
    Some(match named {
        Black => pal.black,
        Red => pal.red,
        Green => pal.green,
        Yellow => pal.yellow,
        Blue => pal.blue,
        Magenta => pal.magenta,
        Cyan => pal.cyan,
        White => pal.white,
        BrightBlack => pal.bright_black,
        BrightRed => pal.bright_red,
        BrightGreen => pal.bright_green,
        BrightYellow => pal.bright_yellow,
        BrightBlue => pal.bright_blue,
        BrightMagenta => pal.bright_magenta,
        BrightCyan => pal.bright_cyan,
        BrightWhite => pal.bright_white,
        _ => return None,
    })
}

/// 256 色索引：16-231 立方体、232-255 灰度。
fn indexed_to_theme(idx: u8, pal: &TerminalPalette) -> Option<ThemeColor> {
    if idx < 16 {
        return Some(pal.all()[idx as usize]);
    }
    if idx >= 232 {
        let g = 8 + (idx - 232) * 10;
        return Some(ThemeColor { r: g, g, b: g });
    }
    let i = (idx - 16) as u32;
    let levels = [0u8, 95, 135, 175, 215, 255];
    let r = levels[(i / 36) as usize % 6];
    let g = levels[((i / 6) % 6) as usize];
    let b = levels[(i % 6) as usize];
    Some(ThemeColor { r, g, b })
}

fn terminal_rgb_for_index(index: usize, palette: &ResolvedPalette) -> Rgb {
    let ansi = palette.terminal.all();
    let color = match index {
        0..=15 => ansi[index],
        16..=255 => indexed_to_theme(index as u8, &palette.terminal).unwrap_or(palette.foreground),
        256 => palette.foreground,
        257 => palette.background,
        258 => palette.foreground,
        259..=266 => dim_color(ansi[index - 259]),
        267 => palette.foreground,
        268 => dim_color(palette.foreground),
        _ => palette.foreground,
    };
    Rgb {
        r: color.r,
        g: color.g,
        b: color.b,
    }
}

fn is_copy_shortcut(keystroke: &gpui::Keystroke) -> bool {
    let key = keystroke.key.to_ascii_lowercase();
    let modifiers = keystroke.modifiers;
    if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control && !modifiers.alt && key == "c"
    } else {
        (modifiers.control && modifiers.shift && !modifiers.alt && key == "c")
            || (modifiers.control && !modifiers.shift && key == "insert")
    }
}

fn is_paste_shortcut(keystroke: &gpui::Keystroke) -> bool {
    let key = keystroke.key.to_ascii_lowercase();
    let modifiers = keystroke.modifiers;
    if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control && !modifiers.alt && key == "v"
    } else {
        (modifiers.control && modifiers.shift && !modifiers.alt && key == "v")
            || (!modifiers.control && modifiers.shift && key == "insert")
    }
}

fn is_select_all_shortcut(keystroke: &gpui::Keystroke) -> bool {
    let key = keystroke.key.to_ascii_lowercase();
    let modifiers = keystroke.modifiers;
    if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control && !modifiers.alt && key == "a"
    } else {
        modifiers.control && modifiers.shift && !modifiers.alt && key == "a"
    }
}

fn mouse_button_code(button: MouseButton, motion: bool) -> Option<u8> {
    match (button, motion) {
        (MouseButton::Left, false) => Some(0),
        (MouseButton::Middle, false) => Some(1),
        (MouseButton::Right, false) => Some(2),
        (MouseButton::Left, true) => Some(32),
        (MouseButton::Middle, true) => Some(33),
        (MouseButton::Right, true) => Some(34),
        (MouseButton::Navigate(_), _) => None,
    }
}

fn mouse_motion_button_code(button: Option<MouseButton>) -> Option<u8> {
    match button {
        Some(button) => mouse_button_code(button, true),
        None => Some(35),
    }
}

fn mouse_report(
    point: TerminalPoint,
    button: u8,
    pressed: bool,
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    if point.line.0 < 0 {
        return None;
    }
    let mut modifier_bits = 0;
    if modifiers.shift {
        modifier_bits |= 4;
    }
    if modifiers.alt {
        modifier_bits |= 8;
    }
    if modifiers.control {
        modifier_bits |= 16;
    }
    let button = button.saturating_add(modifier_bits);
    if mode.contains(TermMode::SGR_MOUSE) {
        let terminator = if pressed { 'M' } else { 'm' };
        return Some(
            format!(
                "\x1b[<{};{};{}{}",
                button,
                point.column.0 + 1,
                point.line.0 + 1,
                terminator
            )
            .into_bytes(),
        );
    }

    let utf8 = mode.contains(TermMode::UTF8_MOUSE);
    let max_coordinate = if utf8 { 2015 } else { 223 };
    if point.line.0 >= max_coordinate || point.column.0 >= max_coordinate as usize {
        return None;
    }
    let reported_button = if pressed { button } else { 3 + modifier_bits };
    let mut report = vec![b'\x1b', b'[', b'M', 32 + reported_button];
    append_mouse_coordinate(&mut report, point.column.0, utf8);
    append_mouse_coordinate(&mut report, point.line.0 as usize, utf8);
    Some(report)
}

fn append_mouse_coordinate(report: &mut Vec<u8>, coordinate: usize, utf8: bool) {
    let encoded = 33 + coordinate;
    if utf8 && coordinate >= 95 {
        report.push((0xc0 + encoded / 64) as u8);
        report.push((0x80 + encoded % 64) as u8);
    } else {
        report.push(encoded as u8);
    }
}

fn alternate_scroll(lines: i32) -> Vec<u8> {
    let final_character = if lines > 0 { b'A' } else { b'B' };
    let mut bytes = Vec::with_capacity(lines.unsigned_abs() as usize * 3);
    for _ in 0..lines.unsigned_abs() {
        bytes.extend_from_slice(&[b'\x1b', b'O', final_character]);
    }
    bytes
}

fn clean_terminal_title(title: String) -> Option<String> {
    let title: String = title
        .chars()
        .filter(|character| !character.is_control())
        .take(120)
        .collect();
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// 计算标签页展示标题：
/// - shell/程序设置的标题若不像路径（如 vim/ssh 设置的程序名），原样采用；
/// - 路径式标题（如 PowerShell 启动时设置的全路径 `C:\...\pwsh.exe`）退化为
///   当前目录名（OSC 7 上报的 cwd）；
/// - 还没有 cwd 时退化为路径标题的程序名（如 `pwsh`）。
fn display_title(shell_title: Option<&str>, cwd: Option<&str>) -> Option<String> {
    if let Some(title) = shell_title {
        if !looks_like_path(title) {
            return Some(title.to_owned());
        }
    }
    if let Some(dir) = cwd.and_then(dir_name) {
        return Some(dir);
    }
    shell_title.and_then(program_name_from_path)
}

/// 标题是否形如文件系统路径（`C:\...`、`/...`、`~/...`、`\\server\...`）。
fn looks_like_path(title: &str) -> bool {
    let title = title.trim_start();
    if title.starts_with('/') || title.starts_with('~') || title.starts_with("\\\\") {
        return true;
    }
    let bytes = title.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// 路径的最后一个非空分量（目录名 / 文件名）。
fn last_path_component(path: &str) -> Option<&str> {
    path.trim()
        .rsplit(['/', '\\'])
        .find(|component| !component.is_empty())
}

/// cwd → 目录名（`C:\Users\willmove` → `willmove`；根目录退回自身，如 `C:` / `/`）。
fn dir_name(cwd: &str) -> Option<String> {
    let cwd = cwd.trim();
    if cwd.is_empty() {
        return None;
    }
    Some(
        last_path_component(cwd)
            .unwrap_or(cwd)
            .trim_end_matches(['/', '\\'])
            .to_owned(),
    )
    .filter(|name| !name.is_empty())
    .or_else(|| Some(cwd.to_owned()))
}

/// 路径标题 → 程序名（去目录与扩展名：`C:\Tools\pwsh.exe` → `pwsh`）。
fn program_name_from_path(path: &str) -> Option<String> {
    let name = last_path_component(path)?;
    let stem = match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    };
    Some(stem.to_owned())
}

fn dim_color(color: ThemeColor) -> ThemeColor {
    ThemeColor {
        r: color.r / 2,
        g: color.g / 2,
        b: color.b / 2,
    }
}

/// termior Color → GPUI Hsla（打包 RGB 为 u32，不透明）。
fn theme_color_to_hsla(c: ThemeColor) -> Hsla {
    let hex = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
    gpui::rgb(hex).into()
}

/// 给 Term 构造/resize 用的尺寸适配。
struct TermSize {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }
    fn screen_lines(&self) -> usize {
        self.screen_lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::{Processor as VteProcessor, StdSyncHandler};
    use gpui::{size, TestAppContext};
    use termior_theme::default_theme;

    #[test]
    fn buffered_prompt_keeps_event_offsets_and_leaves_large_output_queued() {
        let chunk = |bytes: Vec<u8>| PtyData {
            event_offsets: vec![bytes.len()],
            bytes,
            events: vec![OscEvent::CommandExit { code: Some(0) }],
            localhost_urls: Vec::new(),
            forward_notices: Vec::new(),
        };
        let (mut tx, mut rx) = futures::channel::mpsc::channel(4);
        let mut prompt = chunk(b"user".to_vec());
        tx.try_send(chunk(b"$ ".to_vec())).unwrap();
        collect_pty_output(&mut prompt, &mut rx, INLINE_PTY_BYTES);
        assert_eq!(prompt.bytes, b"user$ ");
        assert_eq!(prompt.event_offsets, [4, 6]);
        assert_eq!(prompt.events.len(), 2);

        let mut large = chunk(vec![b'x'; INLINE_PTY_BYTES]);
        tx.try_send(chunk(b"later".to_vec())).unwrap();
        collect_pty_output(&mut large, &mut rx, INLINE_PTY_BYTES);
        assert_eq!(large.bytes.len(), INLINE_PTY_BYTES);
        assert_eq!(rx.try_recv().unwrap().bytes, b"later");
    }

    fn startup_packet(bytes: Vec<u8>) -> PtyData {
        PtyData {
            bytes,
            events: Vec::new(),
            event_offsets: Vec::new(),
            localhost_urls: Vec::new(),
            forward_notices: Vec::new(),
        }
    }

    #[test]
    fn quiet_or_flooded_shell_cannot_hold_the_startup_worker() {
        use futures::FutureExt;

        let bridge = TerminalBridge::spawn(&PtySessionConfig::default()).unwrap();
        let mut terminal = PreparedTerminal::new(bridge, 100);
        let (mut tx, rx) = futures::channel::mpsc::channel(4);
        terminal.output_rx = rx;

        let (handoff, ready) = futures::channel::oneshot::channel();
        let mut worker = Box::pin(terminal.read_until_handoff(ready));
        assert!(worker.as_mut().now_or_never().is_none());
        handoff.send(()).unwrap();
        assert!(worker.now_or_never().is_some());
        assert!(terminal.initial.is_none());

        let (_handoff, ready) = futures::channel::oneshot::channel();
        tx.try_send(startup_packet(vec![b'x'; INLINE_PTY_BYTES]))
            .unwrap();
        tx.try_send(startup_packet(b"later".to_vec())).unwrap();
        assert!(terminal.read_until_handoff(ready).now_or_never().is_some());
        assert_eq!(terminal.output_rx.try_recv().unwrap().bytes, b"later");
    }

    #[test]
    fn handoff_preserves_partial_utf8_and_escape_sequences_without_replay() {
        use futures::FutureExt;
        use gpui::AppContext;

        // Exercise both inline and background parsing of the suffix.
        for (prefix, suffix, background) in [
            (&b"A\xe4"[..], &b"\xb8\xad\x1b[31mB"[..], false),
            (&b"A\xe4\xb8\xad\x1b[31"[..], &b"mB"[..], true),
        ] {
            let mut cx = TestAppContext::single();
            let bridge = TerminalBridge::spawn(&PtySessionConfig::default()).unwrap();
            let mut terminal = PreparedTerminal::new(bridge, 100);
            let (mut tx, rx) = futures::channel::mpsc::channel(4);
            terminal.output_rx = rx;
            tx.try_send(startup_packet(prefix.to_vec())).unwrap();
            let (handoff, ready) = futures::channel::oneshot::channel();
            let mut worker = Box::pin(terminal.read_until_handoff(ready));
            assert!(worker.as_mut().now_or_never().is_none());
            let mut tail = suffix.to_vec();
            if background {
                tail.resize(INLINE_PTY_BYTES, 0);
            }
            // Both signals are ready. The worker must give priority to the UI.
            tx.try_send(startup_packet(tail)).unwrap();
            handoff.send(()).unwrap();
            assert!(worker.now_or_never().is_some());
            assert_eq!(terminal.initial.as_ref().unwrap().bytes, prefix);
            let view = cx.new(|cx| {
                TerminalView::from_prepared(
                    terminal,
                    default_theme().palette().clone(),
                    TerminalSettings::default(),
                    UserKeymap::default(),
                    Default::default(),
                    cx,
                )
            });
            cx.run_until_parked();
            view.read_with(&cx, |view, _| {
                let term = view.term.lock();
                assert_eq!(terminal_buffer_tail_to_text(&term, 24).trim(), "A中B");
                assert_eq!(
                    term.grid()[Line(0)][Column(3)].fg,
                    VteColor::Named(NamedColor::Red)
                );
                assert_eq!(view.output_sequence, 1);
            });
        }
    }

    #[cfg(unix)]
    #[test]
    fn macos_enter_with_key_char_submits_to_real_pty() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("submitted");
        let quoted_output = output.to_string_lossy().replace('\'', "'\\''");
        let command = format!("printf submitted > '{quoted_output}'");
        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig {
            shell: Some(ShellKind::Bash),
            shell_program: Some("/bin/bash".into()),
            ..Default::default()
        })
        .expect("PTY spawn");
        let window = cx.open_window(size(px(640.0), px(480.0)), move |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });
        cx.update_window(window.into(), |terminal, window, cx| {
            let terminal = terminal.downcast::<TerminalView>().unwrap();
            let mut handler = TerminalInputHandler {
                view: terminal.downgrade(),
            };
            handler.replace_text_in_range(None, &command, window, cx);
            assert!(!output.exists(), "typing alone must not submit the command");
            terminal.update(cx, |view, cx| {
                view.handle_key_down(
                    &KeyDownEvent {
                        keystroke: gpui::Keystroke {
                            modifiers: Modifiers::default(),
                            key: "enter".into(),
                            // Match gpui_macos::events, unlike simulated keys
                            // that omit the native control character.
                            key_char: Some("\n".into()),
                        },
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
            });
        })
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::fs::read(&output).ok().as_deref() != Some(b"submitted") {
            assert!(
                std::time::Instant::now() < deadline,
                "Enter did not submit to PTY"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Waits until the shell has written `expected` to `path`.
    #[cfg(unix)]
    fn wait_for_file(path: &std::path::Path, expected: &[u8], what: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::fs::read(path).ok().as_deref() != Some(expected) {
            assert!(
                std::time::Instant::now() < deadline,
                "{what}: {:?} never contained {expected:?}",
                path.file_name()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Kit's Root binds Tab / Shift-Tab to focus traversal and the copy chord
    /// to Copy, and GPUI resolves bindings before raw key-down handlers. Drive
    /// the keys through the real dispatch path, under a Root with a second tab
    /// stop, and read what the shell receives.
    #[cfg(unix)]
    #[test]
    fn keys_bound_by_kit_root_reach_the_pty_and_keep_terminal_focus() {
        struct Case {
            name: &'static str,
            keystroke: &'static str,
            bytes: usize,
            expected: &'static [u8],
        }
        let directory = tempfile::tempdir().unwrap();
        let path = |name: String| directory.path().join(name);
        let quoted = |name: String| path(name).to_string_lossy().replace('\'', "'\\''");
        // Raw mode before the marker: a key that arrives before `head` starts
        // waits in the input queue instead of being edited by the shell's
        // line editor or turned into a signal.
        let reader = |case: &Case| {
            format!(
                "stty -icanon -echo -isig; printf ok > '{}'; head -c {} > '{}'",
                quoted(format!("ready-{}", case.name)),
                case.bytes,
                quoted(format!("out-{}", case.name))
            )
        };
        let cases = [
            Case {
                name: "tab",
                keystroke: "tab",
                bytes: 1,
                expected: b"\t",
            },
            Case {
                name: "backtab",
                keystroke: "shift-tab",
                bytes: 3,
                expected: b"\x1b[Z",
            },
            #[cfg(not(target_os = "macos"))]
            Case {
                name: "interrupt",
                keystroke: "ctrl-c",
                bytes: 1,
                expected: b"\x03",
            },
        ];

        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig {
            shell: Some(ShellKind::Bash),
            shell_program: Some("/bin/bash".into()),
            ..Default::default()
        })
        .expect("PTY spawn");
        let (terminal, _, cx) = crate::test_kit::in_kit_root(&mut cx, |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });
        let focus = cx.update(|window, cx| {
            let focus = terminal.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            let _ = window.draw(cx);
            focus
        });

        for case in &cases {
            let command = reader(case);
            cx.update(|_, cx| {
                terminal.update(cx, |view, _| {
                    view.write_input(command.as_bytes()).unwrap();
                    view.write_input(b"\r").unwrap();
                });
            });
            wait_for_file(&path(format!("ready-{}", case.name)), b"ok", case.name);
            cx.simulate_keystrokes(case.keystroke);
            cx.update(|window, _| {
                assert!(
                    focus.is_focused(window),
                    "{} moved focus out of the terminal",
                    case.keystroke
                );
            });
            wait_for_file(
                &path(format!("out-{}", case.name)),
                case.expected,
                case.name,
            );
        }
    }

    /// 回归：UI 线程的终端写入只入队，绝不阻塞在 PTY 写上。
    ///
    /// 修复前 `write_input` 在 UI 线程同步写 PTY，子进程不读 stdin 时整窗冻结。
    #[test]
    fn write_input_enqueues_instead_of_blocking_on_the_pty() {
        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig {
            shell_program: Some(if cfg!(windows) {
                "cmd.exe".into()
            } else {
                "sh".into()
            }),
            ..Default::default()
        })
        .unwrap();
        let window = cx.open_window(size(px(640.), px(480.)), move |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });
        let started = std::time::Instant::now();
        cx.update_window(window.into(), |terminal, _, cx| {
            let view = terminal.downcast::<TerminalView>().unwrap().read(cx);
            assert!(view.input_queue.is_some(), "UI 写入必须走有界输入队列");
            view.write_input(&vec![b'x'; 8 * 1024 * 1024])
                .expect("入队不应失败");
        })
        .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "write_input 必须立即返回，实测 {:?}",
            started.elapsed()
        );
        println!("write_input(8 MiB) 在 {:?} 内返回", started.elapsed());
    }

    #[cfg(windows)]
    #[test]
    fn conpty_failed_command_keeps_the_output_and_exit_code_for_composer() {
        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig {
            shell: Some(ShellKind::Pwsh),
            shell_program: Some("pwsh".into()),
            shell_integration: true,
            ..Default::default()
        })
        .unwrap();
        let window = cx.open_window(size(px(800.), px(480.)), move |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });
        // Deliberately build the marker at run time so the echo of the
        // command alone cannot satisfy the captured-output assertion.
        let command = r#"pwsh -NoProfile -Command "'FAILED_' + (2+3); exit 7""#;
        cx.update_window(window.into(), |terminal, window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
            terminal
                .downcast::<TerminalView>()
                .unwrap()
                .read(cx)
                .write_input(format!("{command}\r").as_bytes())
                .unwrap();
        })
        .unwrap();
        let start = std::time::Instant::now();
        loop {
            cx.run_until_parked();
            let done = cx
                .update_window(window.into(), |terminal, _, cx| {
                    let view = terminal.downcast::<TerminalView>().unwrap();
                    let view = view.read(cx);
                    if let Some(attachment) = view.last_failed_attachment() {
                        let record = view.recent_commands().last().unwrap();
                        assert_eq!(record.exit_code, Some(7));
                        assert_eq!(record.command.as_deref(), Some(command));
                        assert!(
                            attachment.text.contains("FAILED_5"),
                            "{:?}",
                            attachment.text
                        );
                        assert!(attachment.command.is_some());
                        return true;
                    }
                    assert!(
                        start.elapsed() < std::time::Duration::from_secs(15),
                        "missing failed command, cwd={:?}, history={:?}",
                        view.latest_cwd(),
                        view.recent_commands()
                    );
                    false
                })
                .unwrap();
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }

    #[cfg(windows)]
    #[test]
    fn conpty_output_resize_and_ime_commit_do_not_lose_or_repeat_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().replace('\'', "''");
        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig {
            shell: Some(ShellKind::Pwsh),
            shell_program: Some("pwsh".into()),
            shell_integration: true,
            ..Default::default()
        })
        .unwrap();
        let window = cx.open_window(size(px(640.), px(480.)), move |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });
        // Use the wide console reader. The runner's OEM code page otherwise
        // replaces CJK input with '?' when the test process calls ReadLine.
        let command = format!(
            "[Console]::InputEncoding=[Text.Encoding]::Unicode; $d='{path}'; \
             [IO.File]::WriteAllText(\"$d/ready\",'1'); \
             for($i=0;$i -lt 100;$i++){{ [Console]::WriteLine(('日志'*32)); Start-Sleep -Milliseconds 5 }}; \
             [IO.File]::WriteAllText(\"$d/result\",[Console]::ReadLine())\r"
        );
        cx.update_window(window.into(), |terminal, window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
            terminal
                .downcast::<TerminalView>()
                .unwrap()
                .read(cx)
                .write_input(command.as_bytes())
                .unwrap();
        })
        .unwrap();
        let ready = dir.path().join("ready");
        let result = dir.path().join("result");
        let wait = |cx: &mut TestAppContext, path: &std::path::Path| {
            let start = std::time::Instant::now();
            while !path.exists() {
                cx.run_until_parked();
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(18),
                    "waiting for {}",
                    path.display()
                );
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        };
        wait(&mut cx, &ready);
        for i in 0..8 {
            cx.simulate_window_resize(
                window.into(),
                size(px(620. + (i % 2) as f32 * 200.), px(480.)),
            );
            cx.update_window(window.into(), |terminal, window, cx| {
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
                let view = terminal.downcast::<TerminalView>().unwrap();
                let mut input = TerminalInputHandler {
                    view: view.downgrade(),
                };
                input.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
                let enter = KeyDownEvent {
                    keystroke: gpui::Keystroke {
                        modifiers: gpui::Modifiers::default(),
                        key: "enter".into(),
                        key_char: None,
                    },
                    is_held: false,
                    prefer_character_input: false,
                };
                view.update(cx, |v, cx| v.handle_key_down(&enter, window, cx));
                input.replace_text_in_range(None, "中", window, cx);
                input.replace_text_in_range(None, &i.to_string(), window, cx);
                if i == 7 {
                    view.update(cx, |v, cx| v.handle_key_down(&enter, window, cx));
                }
            })
            .unwrap();
            cx.run_until_parked();
        }
        wait(&mut cx, &result);
        assert_eq!(
            std::fs::read_to_string(result).unwrap(),
            "中0中1中2中3中4中5中6中7"
        );
    }

    #[test]
    fn terminal_grid_columns_track_pane_width_across_window_resize() {
        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig::default()).expect("PTY spawn");
        let window = cx.open_window(size(px(640.0), px(480.0)), move |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });

        let draw_and_read_columns = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |terminal, window, cx| {
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
                let terminal = terminal.downcast::<TerminalView>().expect("terminal root");
                terminal.read(cx).cols
            })
            .unwrap()
        };

        let narrow_cols = draw_and_read_columns(&mut cx);
        cx.simulate_window_resize(window.into(), size(px(1_280.0), px(480.0)));
        let wide_cols = draw_and_read_columns(&mut cx);

        assert!(
            wide_cols > narrow_cols,
            "terminal grid must grow with its pane: narrow={narrow_cols}, wide={wide_cols}"
        );
        cx.read_window(&window, |terminal, cx| {
            let terminal = terminal.read(cx);
            assert_eq!(terminal.term.lock().columns(), wide_cols);
        })
        .unwrap();
    }

    #[test]
    fn ime_input_handler_anchors_candidates_at_cursor_cell() {
        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig::default()).expect("PTY spawn");
        let window = cx.open_window(size(px(640.0), px(480.0)), move |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });

        // 绘制两帧让 resize(on_next_frame) 与 paint 都收敛，再校验锚点几何。
        for scale in [1., 1.25, 1.5, 1.75, 2., 1.] {
            cx.update_window(window.into(), |terminal, window, cx| {
                window.set_scale_factor(scale);
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
                let terminal = terminal.downcast::<TerminalView>().expect("terminal root");

                // 与 GPUI Windows 平台 WM_IME_STARTCOMPOSITION 相同的调用路径。
                let mut handler = TerminalInputHandler {
                    view: terminal.downgrade(),
                };
                let anchor = handler
                    .bounds_for_range(0..0, window, cx)
                    .expect("bounds_for_range must report caret bounds after paint");

                let (origin, cell_width, line_height) = {
                    let view = terminal.read(cx);
                    (view.viewport_origin, view.cell_width, view.line_height_px)
                };
                let cursor = collect_snapshot(&terminal.read(cx).term.lock()).cursor;
                assert_eq!(
                    anchor.origin,
                    point(
                        origin.x + px(cursor.col as f32 * cell_width),
                        origin.y + px(line_height * cursor.row as f32),
                    ),
                    "IME anchor must sit on the painted cursor cell"
                );
                assert_eq!(anchor.size, gpui::size(px(cell_width), px(line_height)));

                // 预编辑串内的偏移按 UTF-16 起点右移（Zed 终端同款行为）。
                let shifted = handler
                    .bounds_for_range(2..2, window, cx)
                    .expect("shifted bounds");
                assert_eq!(shifted.origin.x, anchor.origin.x + px(cell_width * 2.0));
                assert_eq!(shifted.origin.y, anchor.origin.y);
            })
            .unwrap();
        }
    }

    #[test]
    fn control_banner_follows_the_session_controller_and_requests_hand_back() {
        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig::default()).expect("PTY spawn");
        let window = cx.open_window(size(px(640.0), px(480.0)), move |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });
        let events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = events.clone();
        let id = cx
            .update_window(window.into(), |terminal, window, cx| {
                let terminal = terminal.downcast::<TerminalView>().expect("terminal root");
                cx.subscribe(&terminal, move |_, event: &TerminalViewEvent, _| {
                    sink.borrow_mut().push(event.clone());
                })
                .detach();
                let id = terminal
                    .read(cx)
                    .command_session_id
                    .clone()
                    .expect("local pane is registered");
                terminal.update(cx, |view, _| {
                    assert_eq!(view.control_banner(), None);
                    // Agent claim 了该 pane：横幅提示 Agent 控制并可接管。
                    view.command_service
                        .hand_back(&id, Controller::Task("task-banner".into()))
                        .unwrap();
                    assert_eq!(view.control_banner(), Some(ControlBanner::Agent));
                });
                // 横幅随 controller 渲染（含按钮监听），绘制不得 panic。
                window.draw(cx).clear(cx);
                terminal.update(cx, |view, cx| {
                    view.take_over(cx);
                    assert_eq!(view.control_banner(), Some(ControlBanner::UserTookOver));
                    view.request_hand_back(cx);
                    view.agent_controller = None;
                    assert_eq!(view.control_banner(), None);
                });
                id
            })
            .unwrap();
        assert_eq!(
            events.borrow().as_slice(),
            &[TerminalViewEvent::HandBack(id)]
        );
    }

    #[test]
    fn terminal_attachments_carry_the_owning_command() {
        let mut cx = TestAppContext::single();
        let bridge = TerminalBridge::spawn(&PtySessionConfig::default()).expect("PTY spawn");
        let window = cx.open_window(size(px(640.0), px(480.0)), move |_, cx| {
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        });
        cx.update_window(window.into(), |terminal, _window, cx| {
            let terminal = terminal.downcast::<TerminalView>().expect("terminal root");
            terminal.update(cx, |view, _| {
                let output = b"\x1b[2J\x1b[Herror: \x1b[31mboom\x1b[0m\r\n";
                TerminalParser::default().advance_shared(&view.term, output);
                let cursor = OutputCursor { sequence: 1 };
                view.command_tracker
                    .observe(&OscEvent::CommandStart { cmd: "make".into() }, cursor);
                view.command_tracker.observe_output(output);
                view.command_tracker
                    .observe(&OscEvent::CommandExit { code: Some(2) }, cursor);

                assert!(view.selection_attachment().is_none(), "no selection yet");
                let mut selection = Selection::new(
                    SelectionType::Simple,
                    TerminalPoint::new(Line(0), Column(0)),
                    Side::Left,
                );
                selection.update(
                    TerminalPoint::new(Line(0), view.term.lock().last_column()),
                    Side::Right,
                );
                view.term.lock().selection = Some(selection);

                let attachment = view.selection_attachment().expect("selection");
                assert_eq!(attachment.text.trim(), "error: boom");
                assert_eq!(attachment.label, "$ make · exit 2");
                let command = attachment.command.expect("owning command resolved");
                assert_eq!(command.command.as_deref(), Some("make"));
                assert_eq!(command.exit_code, Some(2));

                let failed = view.last_failed_attachment().expect("failed command");
                assert_eq!(failed.text, "error: boom\n");
                assert!(view.has_failed_command());
            });
        })
        .unwrap();
    }

    fn parsed_term(input: &str, columns: usize, screen_lines: usize) -> Term<VoidListener> {
        let size = TermSize {
            columns,
            screen_lines,
        };
        let mut term = Term::new(TermConfig::default(), &size, VoidListener);
        let mut processor = VteProcessor::<StdSyncHandler>::default();
        processor.advance(&mut term, input.as_bytes());
        term
    }

    #[test]
    fn local_output_is_read_on_demand_and_does_not_retain_scrollback() {
        let grid = Arc::new(FairMutex::new(Term::new(
            TermConfig::default(),
            &TermSize {
                columns: 24,
                screen_lines: 2,
            },
            TerminalEventProxy::disconnected(),
        )));
        let source = TerminalOutputSource(Arc::downgrade(&grid));
        let mut parser = TerminalParser::default();
        parser.advance_shared(&grid, b"one\r\n");
        assert_eq!(source.read().as_deref(), Some("one\n"));
        parser.advance_shared(&grid, "中文e\u{301}".as_bytes());
        assert_eq!(source.read().as_deref(), Some("one\n中文e\u{301}"));
        drop(grid);
        assert!(source.read().is_none());
    }

    #[test]
    fn single_line_echo_reuses_clean_rows_and_replaces_links() {
        let palette = default_theme().palette().clone();
        let grid = FairMutex::new(parsed_term("https://top\r\nhttps://bottom", 80, 24));
        let first = terminal_frame_for_grid(&grid, &palette, 1, None);
        let mut parser = VteProcessor::<StdSyncHandler>::default();
        parser.advance(&mut *grid.lock(), b"\r\x1b[K12:34:56");
        let second = terminal_frame_for_grid(&grid, &palette, 2, Some(&first));
        for (row, (old, new)) in first.rows.iter().zip(&second.rows).enumerate() {
            assert_eq!(Rc::ptr_eq(old, new), row != 1);
        }
        assert_eq!(second.rows[0].link_at(1).as_deref(), Some("https://top"));
        assert_eq!(first.rows[1].link_at(1).as_deref(), Some("https://bottom"));
        assert!(second.rows[1].link_at(1).is_none());
    }

    #[test]
    fn incremental_frames_match_full_refresh_after_terminal_sequences() {
        let palette = default_theme().palette().clone();
        let grid = FairMutex::new(parsed_term("start", 18, 5));
        let mut parser = VteProcessor::<StdSyncHandler>::default();
        let mut frame = terminal_frame_for_grid(&grid, &palette, 0, None);
        for (i, input) in [
            "e\u{301} 中\r\nhttps://a.cn",
            "\x1b[1;2H\x1b[43m文字\x1b[m",
            "\r\n12345678901234567中文",
            "\x1b[2;4H\x1b[K",
            "\x1b[3;1Hxy",
            "\x1b[4;2H\x1b[4m  \x1b[m",
            "\x1b[2;3H\x1b[L",
            "\x1b[M",
            "\x1b[?1049h\x1b[H\x1b[2Jalternate",
            "\x1b[?1049l",
            "\x1b[?25l",
            "\x1b]11;rgb:11/22/33\x07",
            "\x1b]111\x07",
            "\x1b[?25h\x1b[5;1H",
            "last\r\nscroll\r\nagain",
            "\x1b[2J\x1b[H",
        ]
        .iter()
        .enumerate()
        {
            parser.advance(&mut *grid.lock(), input.as_bytes());
            let sequence = i as u64 + 1;
            frame = terminal_frame_for_grid(&grid, &palette, sequence, Some(&frame));
            let full = terminal_frame_for_grid(&grid, &palette, sequence, None);
            assert_eq!(frame.rows, full.rows, "{input:?}");
            assert_eq!(frame.cursor, full.cursor, "{input:?}");
        }
    }

    #[test]
    #[ignore = "local CPU benchmark, run with optimized termior-ui and --nocapture"]
    fn benchmark_single_row_frame_preparation() {
        let palette = default_theme().palette().clone();
        let text = (0..60)
            .map(|i| {
                format!(
                    "\x1b[32m12:34:56 [{i:02}]\x1b[m {} 中文",
                    "abcdef".repeat(24)
                )
            })
            .collect::<Vec<_>>()
            .join("\r\n");
        let grid = FairMutex::new(parsed_term(&text, 180, 60));
        let mut parser = VteProcessor::<StdSyncHandler>::default();
        let mut frame = terminal_frame_for_grid(&grid, &palette, 0, None);
        for round in 0..6 {
            for incremental in [round % 2 == 0, round % 2 != 0] {
                let start = std::time::Instant::now();
                for i in 1..=500 {
                    parser.advance(&mut *grid.lock(), if i % 2 == 0 { b"\rx" } else { b"\ry" });
                    frame = std::hint::black_box(terminal_frame_for_grid(
                        &grid,
                        &palette,
                        i,
                        incremental.then_some(&frame),
                    ));
                }
                eprintln!(
                    "round={round} incremental={incremental} us_per_frame={:.3}",
                    start.elapsed().as_secs_f64() * 2_000.
                );
            }
        }
    }

    #[test]
    fn sgr_mouse_reports_are_one_based_and_preserve_release() {
        let mode = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let point = TerminalPoint::new(Line(2), Column(4));
        assert_eq!(
            mouse_report(point, 0, true, Modifiers::none(), mode).unwrap(),
            b"\x1b[<0;5;3M"
        );
        assert_eq!(
            mouse_report(point, 0, false, Modifiers::none(), mode).unwrap(),
            b"\x1b[<0;5;3m"
        );
    }

    #[test]
    fn alternate_scroll_uses_application_cursor_sequences() {
        assert_eq!(alternate_scroll(2), b"\x1bOA\x1bOA");
        assert_eq!(alternate_scroll(-1), b"\x1bOB");
    }

    #[test]
    fn display_title_prefers_program_titles_over_paths() {
        // 程序设置的标题（不含路径形态）原样采用。
        assert_eq!(
            display_title(Some("vim - main.rs"), Some("C:\\Users\\willmove")),
            Some("vim - main.rs".to_owned())
        );
        // PowerShell 启动时把标题设为全路径：优先展示当前目录名。
        assert_eq!(
            display_title(
                Some("C:\\Program Files\\PowerShell\\7\\pwsh.exe"),
                Some("C:\\Users\\willmove")
            ),
            Some("willmove".to_owned())
        );
        // 还没有 cwd 时退化为程序名（去目录与扩展名）。
        assert_eq!(
            display_title(Some("C:\\Program Files\\PowerShell\\7\\pwsh.exe"), None),
            Some("pwsh".to_owned())
        );
        // Unix 风格同样处理。
        assert_eq!(
            display_title(Some("/usr/bin/bash"), Some("/home/u/proj")),
            Some("proj".to_owned())
        );
        assert_eq!(
            display_title(Some("/usr/bin/fish"), None),
            Some("fish".to_owned())
        );
        // 无标题时用目录名；都没有则 None（上层回退 "Terminal"）。
        assert_eq!(
            display_title(None, Some("~/work/termior")),
            Some("termior".to_owned())
        );
        assert_eq!(display_title(None, None), None);
    }

    #[test]
    fn dir_name_handles_roots_and_separators() {
        assert_eq!(dir_name("C:\\Users\\willmove"), Some("willmove".to_owned()));
        assert_eq!(dir_name("C:/Users/willmove/"), Some("willmove".to_owned()));
        assert_eq!(dir_name("C:\\"), Some("C:".to_owned()));
        assert_eq!(dir_name("/"), Some("/".to_owned()));
        assert_eq!(dir_name("   "), None);
    }

    #[test]
    fn render_snapshot_preserves_wide_combining_and_style_cells() {
        let term = parsed_term(
            "\x1b[1m中\x1b[22me\u{301}\x1b[3mI\x1b[23;4mU\x1b[24;7mR",
            12,
            2,
        );
        let snapshot = collect_snapshot(&term);

        let wide = &snapshot
            .cells
            .iter()
            .find(|(_, column, _)| *column == 0)
            .expect("wide cell")
            .2;
        assert!(wide.flags.contains(Flags::WIDE_CHAR));
        assert!(wide.flags.contains(Flags::BOLD));

        let spacer = &snapshot
            .cells
            .iter()
            .find(|(_, column, _)| *column == 1)
            .expect("wide spacer")
            .2;
        assert!(spacer.flags.contains(Flags::WIDE_CHAR_SPACER));

        let combining = &snapshot
            .cells
            .iter()
            .find(|(_, column, _)| *column == 2)
            .expect("combining cell")
            .2;
        let mut combining_text = String::new();
        combining.push_text(&mut combining_text);
        assert_eq!(combining_text, "e\u{301}");
        assert!(snapshot
            .cells
            .iter()
            .any(|(_, _, cell)| cell.flags.contains(Flags::ITALIC)));
        assert!(snapshot
            .cells
            .iter()
            .any(|(_, _, cell)| cell.flags.contains(Flags::UNDERLINE)));
        assert!(snapshot
            .cells
            .iter()
            .any(|(_, _, cell)| cell.flags.contains(Flags::INVERSE)));
        let mut text = String::new();
        for (_, _, cell) in &snapshot.cells {
            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                cell.push_text(&mut text);
            }
        }
        assert!(text.starts_with("中e\u{301}IUR"), "snapshot text: {text:?}");
    }

    fn plan_for(input: &str, columns: usize) -> TerminalPaintPlan {
        let term = parsed_term(input, columns, 2);
        let snapshot = collect_snapshot(&term);
        let palette = termior_theme::builtin_themes()[0].palette().clone();
        let default_bg = theme_color_to_hsla(palette.background);
        plan_terminal_paint(&snapshot.cells, &snapshot.colors, &palette, default_bg)
    }

    /// 回归：带背景色的行里 CJK 只剩左半边（Claude Code 输入框、选区）。宽字符和
    /// 它的 spacer 必须落在同一个背景段里，且背景与文字分表绘制（先背景后文字），
    /// 否则 spacer 的背景会在宽字形画完之后盖住它的右半边。
    #[test]
    fn wide_chars_on_colored_background_share_one_background_quad() {
        let plan = plan_for("\x1b[44m中文ab\x1b[0m", 10);

        let row0: Vec<_> = plan.backgrounds.iter().filter(|q| q.row == 0).collect();
        assert_eq!(row0.len(), 1, "backgrounds: {:?}", plan.backgrounds);
        assert_eq!((row0[0].start_col, row0[0].end_col), (0, 6));

        let texts: Vec<_> = plan
            .text_runs
            .iter()
            .filter(|run| run.row == 0)
            .map(|run| (run.text.trim_end(), run.start_col))
            .collect();
        assert_eq!(texts, [("中", 0), ("文", 2), ("ab", 4)]);
    }

    #[test]
    fn inverse_wide_chars_get_a_background_covering_both_cells() {
        // 选区与 INVERSE 走同一条前景/背景互换路径。
        let plan = plan_for("x\x1b[7m请分\x1b[0my", 10);

        let row0: Vec<_> = plan.backgrounds.iter().filter(|q| q.row == 0).collect();
        assert_eq!(row0.len(), 1, "backgrounds: {:?}", plan.backgrounds);
        assert_eq!((row0[0].start_col, row0[0].end_col), (1, 5));
    }

    #[test]
    fn clip_only_undecorated_trailing_spaces() {
        let plan = plan_for("a  \x1b[4m  \x1b[0mz", 16);
        let runs: Vec<_> = plan
            .text_runs
            .iter()
            .map(|run| (run.start_col, run.text.as_ref()))
            .collect();
        assert_eq!(runs, [(0, "a"), (3, "  "), (5, "z")]);
    }

    #[test]
    fn background_parser_matches_whole_input_across_chunk_boundaries() {
        let size = TermSize {
            columns: 80,
            screen_lines: 24,
        };
        let grid = Arc::new(FairMutex::new(Term::new(
            TermConfig::default(),
            &size,
            TerminalEventProxy::disconnected(),
        )));
        let mut data = vec![b'.'; 16 * 1024 - 1];
        data.extend_from_slice("中e\u{301}\r\n\x1b[32mgreen\x1b[0m".as_bytes());
        data.resize(32 * 1024 - 2, b'x');
        data.extend_from_slice(b"\x1b[31mred\x1b[0m");
        let reference = parsed_term(std::str::from_utf8(&data).unwrap(), 80, 24);
        let worker_grid = grid.clone();
        std::thread::spawn(move || {
            let mut parser = TerminalParser::default();
            parser.advance_shared(&worker_grid, &data[..data.len() - 3]);
            parser.advance_shared(&worker_grid, &data[data.len() - 3..]);
        })
        .join()
        .unwrap();
        let actual = grid.lock();
        assert_eq!(
            terminal_buffer_tail_to_text(&actual, 600),
            terminal_buffer_tail_to_text(&reference, 600)
        );
        assert_eq!(actual.grid().cursor.point, reference.grid().cursor.point);
        assert_eq!(
            actual.grid().cursor.template,
            reference.grid().cursor.template
        );
    }

    #[test]
    fn sparse_snapshot_keeps_blank_rows_and_decorated_spaces() {
        let term = parsed_term("a  中e\u{301}\r\n\r\nhttps://x\x1b[4m  \x1b[0m", 160, 48);
        let snapshot = collect_snapshot(&term);
        assert_eq!(snapshot.cells.len(), 6 + 1 + 11 + 45);
        let row = snapshot.cells.chunk_by(|a, b| a.0 == b.0).nth(2).unwrap();
        assert_eq!(row_links(row), vec![(0..9, "https://x".to_owned())]);
        let (_, col, cell) = snapshot.cells.iter().rev().find(|c| c.0 == 2).unwrap();
        assert_eq!(*col, 10);
        assert!(cell.flags.contains(Flags::UNDERLINE));
    }

    #[test]
    fn do_not_trim_selected_colored_or_underlined_padding() {
        let mut term = parsed_term(" \x1b[44m  \x1b[0;4m  \x1b[0m", 10, 2);
        let point = TerminalPoint::new(Line(0), Column(8));
        let mut selection = Selection::new(SelectionType::Simple, point, Side::Left);
        selection.update(point, Side::Right);
        term.selection = Some(selection);
        let mut snap = collect_snapshot(&term);
        assert!(snap.cells[8].2.selected);
        let palette = termior_theme::builtin_themes()[0].palette().clone();
        let bg = theme_color_to_hsla(palette.background);
        let plan = plan_terminal_paint(&snap.cells, &snap.colors, &palette, bg);
        let spans: Vec<_> = plan
            .backgrounds
            .iter()
            .map(|q| (q.start_col, q.end_col))
            .collect();
        assert_eq!(spans, [(1, 3), (8, 9)]);
        assert!(plan.text_runs.iter().any(|run| run.start_col == 3
            && run.style.underline.is_some()
            && run.text.as_ref() == "  "));
        snap.colors[NamedColor::Background as usize] = Some(Rgb { r: 1, g: 2, b: 3 });
        let plan = plan_terminal_paint(&snap.cells, &snap.colors, &palette, bg);
        assert!(plan
            .backgrounds
            .iter()
            .any(|q| q.row == 1 && q.end_col == 10));
    }

    #[test]
    fn background_runs_split_on_color_change_and_default_gaps() {
        let plan = plan_for("\x1b[41mab\x1b[42mcd\x1b[0m e\x1b[41mf\x1b[0m", 10);

        let spans: Vec<_> = plan
            .backgrounds
            .iter()
            .filter(|q| q.row == 0)
            .map(|q| (q.start_col, q.end_col))
            .collect();
        assert_eq!(spans, [(0, 2), (2, 4), (6, 7)]);
    }

    #[test]
    fn scrolled_history_is_mapped_back_into_viewport_rows() {
        let mut term = parsed_term("one\r\ntwo\r\nthree", 8, 2);
        term.scroll_display(Scroll::Delta(1));
        let snapshot = collect_snapshot(&term);

        assert_eq!(snapshot.cursor.shape, CursorShape::Hidden);
        assert!(snapshot
            .cells
            .iter()
            .all(|(row, _, _)| (0..2).contains(row)));
        let rows: Vec<String> = snapshot
            .cells
            .chunk_by(|a, b| a.0 == b.0)
            .map(|row| row.iter().map(|(_, _, cell)| cell.c).collect())
            .collect();
        assert_eq!(rows, ["one", "two"]);
    }

    #[test]
    fn links_use_grid_columns_after_wide_and_combining_glyphs() {
        let term = parsed_term("中e\u{301} https://x中 a http://b!", 40, 2);
        let snapshot = collect_snapshot_rows(&term, std::iter::once(0));
        assert_eq!(
            row_links(&snapshot.cells),
            vec![
                (4..15, "https://x中".to_owned()),
                (18..27, "http://b!".to_owned())
            ]
        );
    }

    #[test]
    fn buffer_tail_includes_scrollback_without_wide_spacers() {
        let term = parsed_term("一\r\ntwo\r\nthree\r\nfour", 8, 2);
        let tail = terminal_buffer_tail_to_text(&term, 3);

        assert_eq!(tail, "two\nthree\nfour");
        assert!(!tail.contains(' '));
    }
}

/// 查找条的端到端交互：真实鼠标/键盘事件打到渲染出的控件上（FR-TERM-04）。
#[cfg(test)]
mod find_bar_tests {
    use super::*;
    use gpui::{point, size, Modifiers, TestAppContext, VisualTestContext};
    use termior_theme::default_theme;

    fn terminal_window(cx: &mut TestAppContext) -> gpui::WindowHandle<TerminalView> {
        let bridge = TerminalBridge::spawn(&PtySessionConfig::default()).expect("PTY spawn");
        cx.open_window(size(px(640.0), px(480.0)), move |_, cx| {
            termior_ui_kit::init(cx);
            TerminalView::from_bridge(
                bridge,
                default_theme().palette().clone(),
                TerminalSettings::default(),
                UserKeymap::default(),
                cx,
            )
        })
    }

    /// 打开查找条、填入查询串、聚焦 pane，并绘制两帧让控件进入 `debug_bounds`
    /// （resize 调度 + paint 收敛，对照 `protocol_tests` 的画帧方式）。
    fn prime_find_bar(cx: &mut TestAppContext, window: gpui::AnyWindowHandle, query: &str) {
        cx.update_window(window, |terminal, window, cx| {
            let terminal = terminal.downcast::<TerminalView>().expect("terminal root");
            terminal.update(cx, |view, cx| {
                view.open_search(cx);
                view.search_overlay.insert_text(query);
                view.update_search(cx);
                cx.notify();
            });
            let focus = terminal.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
        })
        .unwrap();
    }

    fn overlay_state(
        cx: &mut TestAppContext,
        window: gpui::AnyWindowHandle,
    ) -> (bool, String, usize, Option<std::ops::Range<usize>>) {
        cx.update_window(window, |terminal, _window, cx| {
            let terminal = terminal.downcast::<TerminalView>().expect("terminal root");
            let view = terminal.read(cx);
            let Some(input) = &view.search_input else {
                return (
                    view.search_overlay.visible,
                    view.search_overlay.query.clone(),
                    0,
                    None,
                );
            };
            let input = input.read(cx);
            let range = input.selected_range();
            (
                view.search_overlay.visible,
                input.value().to_string(),
                range.end,
                (!range.is_empty()).then_some(range),
            )
        })
        .unwrap()
    }

    #[test]
    fn plain_frames_skip_text_index_but_find_and_links_remain_live() {
        let mut cx = TestAppContext::single();
        let window = terminal_window(&mut cx);
        cx.update_window(window.into(), |terminal, _, cx| {
            terminal
                .downcast::<TerminalView>()
                .unwrap()
                .update(cx, |view, cx| {
                    let mut parser = TerminalParser::default();
                    parser.advance_shared(&view.term, b"\x1b[2J\x1b[Hhttps://example.com/");
                    view.cached_frame = None;
                    assert_eq!(view.terminal_frame().rows[0].links.len(), 1);
                    parser.advance_shared(&view.term, b"\x1b[2J\x1b[Hplain text");
                    view.cached_frame = None;
                    assert!(view
                        .terminal_frame()
                        .rows
                        .iter()
                        .all(|row| row.links.is_empty()));
                    view.open_search_for_ui_shot("plain", cx);
                    view.terminal_frame();
                    assert!(view.search_overlay.visible);
                });
        })
        .unwrap();
    }

    #[test]
    fn static_frames_reuse_the_plan_and_selection_or_resize_invalidates_it() {
        let mut cx = TestAppContext::single();
        let window = terminal_window(&mut cx);
        cx.update_window(window.into(), |terminal, _, cx| {
            terminal
                .downcast::<TerminalView>()
                .unwrap()
                .update(cx, |view, cx| {
                    let first = view.terminal_frame();
                    assert!(Rc::ptr_eq(&first, &view.terminal_frame()));
                    view.select_all(cx);
                    let selected = view.terminal_frame();
                    assert!(!Rc::ptr_eq(&first, &selected));
                    view.resize(90, 27, 10.0, 20.0, point(px(0.0), px(0.0)), cx);
                    assert!(!Rc::ptr_eq(&selected, &view.terminal_frame()));
                    let mut palette = view.palette.clone();
                    std::mem::swap(&mut palette.background, &mut palette.foreground);
                    view.set_palette(palette, cx);
                    assert!(view.cached_frame.is_none());
                })
        })
        .unwrap();
    }

    #[test]
    fn close_next_prev_and_case_buttons_actually_fire() {
        let mut cx = TestAppContext::single();
        let window = terminal_window(&mut cx);
        prime_find_bar(&mut cx, window.into(), "term");
        let mut vcx = VisualTestContext::from_window(window.into(), &cx);

        // Aa：切换大小写敏感（点击后需重跑搜索，不校验命中数）。
        let case = vcx.debug_bounds("find-bar-case").expect("case toggle");
        vcx.simulate_click(case.center(), Modifiers::default());
        let case_sensitive = cx
            .update_window(window.into(), |terminal, _window, cx| {
                let terminal = terminal.downcast::<TerminalView>().expect("terminal root");
                terminal.read(cx).search_overlay.options.case_sensitive
            })
            .unwrap();
        assert!(case_sensitive, "Aa toggle must flip case sensitivity");

        // 上一处/下一处按钮：0 命中时 current 保持 0，但事件链必须到达。
        let prev = vcx.debug_bounds("find-bar-prev").expect("prev button");
        vcx.simulate_click(prev.center(), Modifiers::default());
        let next = vcx.debug_bounds("find-bar-next").expect("next button");
        vcx.simulate_click(next.center(), Modifiers::default());

        // 关闭按钮：唯一不靠 ESC 的关闭入口。
        let close = vcx.debug_bounds("find-bar-close").expect("close button");
        vcx.simulate_click(close.center(), Modifiers::default());
        let (visible, ..) = overlay_state(&mut cx, window.into());
        assert!(!visible, "close button must dismiss the find bar");
    }

    #[test]
    fn input_click_double_click_and_drag_select_query_text() {
        let mut cx = TestAppContext::single();
        let window = terminal_window(&mut cx);
        prime_find_bar(&mut cx, window.into(), "hello world");
        let mut vcx = VisualTestContext::from_window(window.into(), &cx);

        let input = vcx.debug_bounds("find-bar-input").expect("input box");
        let mid_y = input.origin.y + input.size.height / 2.0;
        let left = point(input.origin.x + px(12.0), mid_y);
        let right = point(input.origin.x + input.size.width - px(12.0), mid_y);

        // 双击选词："hello world" 的左半词。
        vcx.simulate_event(MouseDownEvent {
            position: left,
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        vcx.simulate_event(MouseUpEvent {
            position: left,
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
            click_count: 2,
        });
        let (_, _, _, selection) = overlay_state(&mut cx, window.into());
        assert_eq!(selection, Some(0..5), "double click must select the word");

        // 拖拽划选：固定端停在按下处，游标端跟随指针。
        vcx.simulate_mouse_down(left, MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_move(right, MouseButton::Left, Modifiers::default());
        vcx.simulate_mouse_up(right, MouseButton::Left, Modifiers::default());
        let (visible, query, _, selection) = overlay_state(&mut cx, window.into());
        assert!(visible);
        assert_eq!(query, "hello world", "selection must not edit the query");
        let range = selection.expect("drag must produce a selection");
        assert!(
            range.end - range.start >= 8,
            "drag across the input must span the text, got {range:?}"
        );

        // 单击折叠：选区消失，光标落到点击处（右端 = 末尾）。
        vcx.simulate_click(right, Modifiers::default());
        let (_, _, cursor, selection) = overlay_state(&mut cx, window.into());
        assert_eq!(selection, None);
        assert_eq!(cursor, "hello world".chars().count());
    }

    #[test]
    fn keyboard_edits_query_and_escape_closes() {
        let mut cx = TestAppContext::single();
        let window = terminal_window(&mut cx);
        prime_find_bar(&mut cx, window.into(), "alpha");
        let mut vcx = VisualTestContext::from_window(window.into(), &cx);

        // 全选后，IME 提交的文本替换选区而不是追加。全选键随平台变化
        // （macOS Cmd+A，其它 Ctrl+A），用 gpui 的 secondary 别名。
        vcx.simulate_keystrokes("secondary-a");
        cx.update_window(window.into(), |terminal, window, cx| {
            let terminal = terminal.downcast::<TerminalView>().expect("terminal root");
            let state = terminal.read(cx).search_input.clone().unwrap();
            state.update(cx, |input, cx| {
                assert_eq!(input.selected_range(), 0..5);
                input.replace("beta", window, cx);
            });
        })
        .unwrap();
        let (visible, query, cursor, selection) = overlay_state(&mut cx, window.into());
        assert!(visible);
        assert_eq!(query, "beta");
        assert_eq!(cursor, "beta".chars().count());
        assert_eq!(selection, None);

        // Backspace 删光标前字符。
        vcx.simulate_keystrokes("backspace");
        let (_, query, ..) = overlay_state(&mut cx, window.into());
        assert_eq!(query, "bet");

        // ESC 关闭（与关闭按钮等价的键盘入口）。
        vcx.simulate_keystrokes("escape");
        let (visible, ..) = overlay_state(&mut cx, window.into());
        assert!(!visible);
    }
}

#[cfg(test)]
mod echo_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_short_recent_echoes_request_an_early_paint() {
        assert!(interactive_echo(Duration::from_millis(8), 4));
        assert!(!interactive_echo(Duration::from_millis(10), 0));
        assert!(!interactive_echo(Duration::from_millis(10), 4097));
        assert!(!interactive_echo(Duration::from_millis(251), 4));
    }

    #[test]
    fn split_response_gets_an_extra_paint_only_for_a_short_cursor_hide() {
        assert!(split_echo(b"\x1b[?25l"));
        assert!(split_echo(b"\x1b[m\x1b[?25l"));
        assert!(split_echo(b"\x1b[?25l\x1b[D"));
        assert!(!split_echo(b""));
        assert!(!split_echo(b"x"));
        assert!(!split_echo(b"\x1b[?25lx\x1b[?25h"));
        assert!(!split_echo(b"\x1b[?25l012345678901234567890123456789"));
    }

    #[test]
    fn probe_requires_output_and_render_and_records_each_keystroke_once() {
        let mut probe = NfrEchoProbe::default();
        probe.start();
        probe.observe_render();
        assert!(probe.samples.is_empty());
        probe.observe_output();
        let grid = probe.grid_at;
        probe.observe_output();
        assert_eq!(probe.grid_at, grid);
        probe.observe_render();
        probe.observe_render();
        assert_eq!(probe.samples.len(), 1);
        assert!((probe.samples[0] - probe.grid_ms[0] - probe.frame_wait_ms[0]).abs() < 1e-6);
        probe.start();
        probe.observe_output();
        probe.start();
        probe.observe_render();
        assert_eq!(probe.samples.len(), 1);
    }
}

#[cfg(test)]
mod scrollbar_tests {
    use super::*;
    use alacritty_terminal::vte::ansi::{Processor as VteProcessor, StdSyncHandler};
    use gpui::{Entity, MouseExitEvent, PlatformInput, TestAppContext, VisualTestContext};
    use termior_theme::default_theme;

    const HANDLE_LINE_HEIGHT: f32 = 20.0;

    struct TestRoot {
        terminal: Entity<TerminalView>,
    }

    impl Render for TestRoot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(termior_ui_kit::hover_scrollbar_exit_guard())
                .child(self.terminal.clone())
        }
    }

    fn isolated_terminal(
        cx: &mut TestAppContext,
        instant_motion: bool,
    ) -> (Entity<TerminalView>, &mut VisualTestContext) {
        let bridge = TerminalBridge::spawn(&PtySessionConfig::default()).expect("PTY spawn");
        let (root, cx) = cx.add_window_view(move |_, cx| {
            termior_ui_kit::init(cx);
            let terminal = cx.new(|cx| {
                TerminalView::from_bridge(
                    bridge,
                    default_theme().palette().clone(),
                    TerminalSettings::default(),
                    UserKeymap::default(),
                    cx,
                )
            });
            TestRoot { terminal }
        });
        let view = root.read_with(cx, |root, _| root.terminal.clone());
        if instant_motion {
            cx.update(|_, cx| {
                let scrollbar = gpui::base::Theme::global_mut(cx).scrollbar.clone();
                gpui::base::Theme::global_mut(cx).scrollbar = scrollbar.with_motion(
                    gpui::base::ScrollbarMotion::default()
                        .with_idle(std::time::Duration::ZERO)
                        .with_enter(std::time::Duration::ZERO)
                        .with_exit(std::time::Duration::ZERO),
                );
            });
        }
        view.update(cx, |view, _| view._consumer = Task::ready(()));
        draw(cx);
        let (cols, rows) = view.read_with(cx, |view, _| (view.cols, view.rows));
        view.update(cx, |view, _| {
            view.term = Arc::new(FairMutex::new(Term::new(
                TermConfig {
                    scrolling_history: 500,
                    ..Default::default()
                },
                &TermSize {
                    columns: cols,
                    screen_lines: rows,
                },
                TerminalEventProxy::disconnected(),
            )));
            view.cached_frame = None;
        });
        draw(cx);
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn feed_lines(view: &Entity<TerminalView>, count: usize, cx: &mut VisualTestContext) {
        view.update(cx, |view, _| {
            let mut term = view.term.lock();
            let mut processor = VteProcessor::<StdSyncHandler>::default();
            let mut input = String::new();
            for i in 0..count {
                input.push_str(&format!("row-{i:03}\r\n"));
            }
            processor.advance(&mut *term, input.as_bytes());
        });
        draw(cx);
    }

    fn display_offset(view: &Entity<TerminalView>, cx: &VisualTestContext) -> usize {
        view.read_with(cx, |view, _| view.term.lock().grid().display_offset())
    }

    fn selection_is_some(view: &Entity<TerminalView>, cx: &VisualTestContext) -> bool {
        view.read_with(cx, |view, _| view.term.lock().selection.is_some())
    }

    fn focus_terminal(view: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        let focus = view.read_with(cx, |view, cx| view.focus_handle(cx));
        cx.update(|window, cx| window.focus(&focus, cx));
        draw(cx);
    }

    fn scroll_into_history(view: &Entity<TerminalView>, lines: i32, cx: &mut VisualTestContext) {
        view.update(cx, |view, _| {
            view.term.lock().scroll_display(Scroll::Delta(lines));
            view.cached_frame = None;
        });
        draw(cx);
        assert!(
            display_offset(view, cx) > 0,
            "expected scrolled-back viewport"
        );
    }

    #[gpui::test]
    fn user_input_returns_scrolled_viewport_to_live_bottom(cx: &mut TestAppContext) {
        let (view, cx) = isolated_terminal(cx, false);
        let rows = view.read_with(cx, |view, _| view.term.lock().screen_lines());
        feed_lines(&view, rows + 150, cx);
        focus_terminal(&view, cx);

        // 协议回包 / 焦点报告这类非用户输入不改动视口位置。
        scroll_into_history(&view, 20, cx);
        view.update(cx, |view, _| {
            view.write_input(b"\x1b[I").unwrap();
        });
        assert!(
            display_offset(&view, cx) > 0,
            "non-input writes must not pull a scrolled viewport back"
        );

        // 普通字符经平台 InputHandler 上屏：回到底部并清掉残留的滚动偏移。
        view.update(cx, |view, _| view.scroll_px = 5.0);
        cx.simulate_input("a");
        assert_eq!(display_offset(&view, cx), 0);
        view.read_with(cx, |view, _| {
            assert_eq!(view.scroll_px, 0.0);
        });

        // 控制键（Enter/Backspace 等走 handle_key_down）同样回到底部。
        scroll_into_history(&view, 20, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(display_offset(&view, cx), 0);

        // 粘贴立即回到底部（剪贴板读取延后执行）。
        scroll_into_history(&view, 20, cx);
        cx.update(|_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("pasted".into()));
        });
        view.update(cx, |view, cx| view.paste_clipboard(cx));
        assert_eq!(display_offset(&view, cx), 0);
        cx.run_until_parked();

        // 终端历史面板插入草稿回到底部。
        scroll_into_history(&view, 20, cx);
        view.update(cx, |view, cx| {
            assert!(view.insert_draft("draft", cx));
        });
        assert_eq!(display_offset(&view, cx), 0);

        // IME 预编辑开始即回到底部，候选窗锚点跟随输入光标。
        scroll_into_history(&view, 20, cx);
        cx.update(|window, cx| {
            let mut input = TerminalInputHandler {
                view: view.downgrade(),
            };
            input.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
        });
        assert_eq!(display_offset(&view, cx), 0);
        view.read_with(cx, |view, _| assert_eq!(view.marked_text, "zhong"));
    }

    #[gpui::test]
    fn scrollbar_handle_maps_offsets_and_invalidates_frame_cache(cx: &mut TestAppContext) {
        let (view, cx) = isolated_terminal(cx, false);
        feed_lines(&view, 120, cx);

        let viewport_bounds = Bounds::new(point(px(0.), px(0.)), gpui::size(px(600.), px(480.)));
        let viewport_cell = Rc::new(Cell::new(viewport_bounds));
        let handle = TerminalScrollbarHandle {
            term: view.read_with(cx, |view, _| view.term.clone()),
            line_height_px: HANDLE_LINE_HEIGHT,
            viewport: viewport_cell,
        };
        let history = view.read_with(cx, |view, _| view.term.lock().history_size());
        assert!(history > 20, "expected scrollback history, got {history}");

        let max_offset_px = history as f32 * HANDLE_LINE_HEIGHT;
        assert_eq!(
            handle.offset(),
            point(px(0.), px(-max_offset_px)),
            "bottom of scrollback maps to most negative GPUI offset"
        );
        assert_eq!(
            handle.content_size().height,
            px(480.0) + px(max_offset_px),
            "content height is viewport plus scrollable extent"
        );

        handle.set_offset(point(px(0.), px(0.)));
        assert_eq!(
            display_offset(&view, cx),
            history,
            "zero offset scrolls to top"
        );
        assert_eq!(handle.offset(), point(px(0.), px(0.)));

        handle.set_offset(point(px(0.), px(-max_offset_px / 2.0)));
        let mid_display = display_offset(&view, cx);
        assert!((mid_display as f32 - history as f32 / 2.0).abs() <= 1.0);
        assert_eq!(
            handle.offset().y,
            px(-((history - mid_display) as f32 * HANDLE_LINE_HEIGHT))
        );

        handle.set_offset(point(px(0.), px(-max_offset_px * 2.0)));
        assert_eq!(
            display_offset(&view, cx),
            0,
            "past bottom clamps to live bottom"
        );
        handle.set_offset(point(px(0.), px(100.0)));
        assert_eq!(
            display_offset(&view, cx),
            history,
            "positive offset clamps to history top"
        );

        handle.set_offset(point(px(0.), px(0.)));
        view.update(cx, |view, _| view.cached_frame = None);
        let top_frame = view.update(cx, |view, _| view.terminal_frame());
        let cached_top_frame = view.update(cx, |view, _| view.terminal_frame());
        assert!(Rc::ptr_eq(&top_frame, &cached_top_frame));

        handle.set_offset(point(px(0.), px(-max_offset_px)));
        assert_eq!(display_offset(&view, cx), 0);
        let bottom_frame = view.update(cx, |view, _| view.terminal_frame());
        assert!(
            !Rc::ptr_eq(&top_frame, &bottom_frame),
            "scrollbar-driven offset change must not reuse stale cached frame"
        );
        let cached_bottom_frame = view.update(cx, |view, _| view.terminal_frame());
        assert!(Rc::ptr_eq(&bottom_frame, &cached_bottom_frame));
    }

    #[gpui::test]
    fn scrollbar_hover_shows_and_hides_and_track_click_never_selects(cx: &mut TestAppContext) {
        let (view, cx) = isolated_terminal(cx, true);
        let rows = view.read_with(cx, |view, _| view.term.lock().screen_lines());
        feed_lines(&view, rows + 150, cx);
        let history = view.read_with(cx, |view, _| view.term.lock().history_size());
        assert!(history > 20);

        let bounds = cx
            .debug_bounds("terminal-view")
            .expect("terminal view bounds");
        let track_point = point(bounds.right() - px(6.0), bounds.top() + px(40.0));
        let away_point = point(bounds.left() + px(120.0), bounds.top() + px(200.0));

        cx.simulate_mouse_move(away_point, None, Modifiers::none());
        draw(cx);
        assert_eq!(display_offset(&view, cx), 0);
        cx.simulate_click(track_point, Modifiers::none());
        assert_eq!(
            display_offset(&view, cx),
            0,
            "hidden scrollbar must not handle track click"
        );
        assert!(
            selection_is_some(&view, cx),
            "click on hidden scrollbar should reach terminal"
        );
        view.update(cx, |view, _| view.term.lock().selection = None);
        draw(cx);

        cx.simulate_mouse_move(track_point, None, Modifiers::none());
        draw(cx);
        cx.simulate_click(track_point, Modifiers::none());
        assert!(
            display_offset(&view, cx) > 0,
            "hovering track reveals scrollbar and enables track jump"
        );
        assert!(
            !selection_is_some(&view, cx),
            "visible scrollbar track click must not select terminal text"
        );

        cx.simulate_mouse_move(away_point, None, Modifiers::none());
        draw(cx);
        let scrolled = display_offset(&view, cx);
        cx.simulate_click(track_point, Modifiers::none());
        assert_eq!(
            display_offset(&view, cx),
            scrolled,
            "moving pointer away from track hides scrollbar again"
        );
        assert!(
            selection_is_some(&view, cx),
            "after leaving track clicks reach terminal again"
        );
    }

    #[gpui::test]
    fn scrollbar_thumb_drag_scrolls_history_without_text_selection(cx: &mut TestAppContext) {
        let (view, cx) = isolated_terminal(cx, true);
        let rows = view.read_with(cx, |view, _| view.term.lock().screen_lines());
        feed_lines(&view, rows + 150, cx);
        view.update(cx, |view, _| {
            view.term.lock().scroll_display(Scroll::Bottom);
            view.cached_frame = None;
        });
        draw(cx);

        let bounds = cx
            .debug_bounds("terminal-view")
            .expect("terminal view bounds");
        let viewport_h: f32 = bounds.size.height.into();
        let (line_h, history) = view.read_with(cx, |view, _| {
            let term = view.term.lock();
            (view.line_height_px, term.history_size())
        });
        assert!(history > 20);
        let content_h = viewport_h + history as f32 * line_h;
        let logical_length = ((viewport_h / content_h) * viewport_h)
            .max(48.0)
            .min(viewport_h);
        let thumb_center = point(
            bounds.right() - px(6.0),
            bounds.top() + px(viewport_h - logical_length / 2.0),
        );

        cx.simulate_mouse_move(thumb_center, None, Modifiers::none());
        draw(cx);
        cx.simulate_mouse_down(thumb_center, MouseButton::Left, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(!selection_is_some(&view, cx));

        let target = point(thumb_center.x, thumb_center.y - px(120.0));
        cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        let dragged = display_offset(&view, cx);
        assert!(
            dragged > 0 && dragged <= history,
            "dragging thumb up should scroll into history, got display_offset {dragged}"
        );
        assert!(
            !selection_is_some(&view, cx),
            "dragging scrollbar thumb must not select terminal text"
        );
    }

    #[gpui::test]
    fn scrollbar_stays_absent_without_scrollback(cx: &mut TestAppContext) {
        let (view, cx) = isolated_terminal(cx, true);
        feed_lines(&view, 3, cx);

        assert_eq!(
            view.read_with(cx, |view, _| view.term.lock().history_size()),
            0
        );
        let bounds = cx
            .debug_bounds("terminal-view")
            .expect("terminal view bounds");
        let track_point = point(bounds.right() - px(6.0), bounds.top() + px(40.0));
        cx.simulate_mouse_move(track_point, None, Modifiers::none());
        draw(cx);
        cx.simulate_click(track_point, Modifiers::none());

        assert_eq!(display_offset(&view, cx), 0);
        assert!(
            selection_is_some(&view, cx),
            "when scrollback fits viewport, right edge clicks still reach terminal"
        );
    }

    #[gpui::test]
    fn scrollbar_hover_clears_when_pointer_leaves_window(cx: &mut TestAppContext) {
        let (view, cx) = isolated_terminal(cx, true);
        let rows = view.read_with(cx, |view, _| view.term.lock().screen_lines());
        feed_lines(&view, rows + 150, cx);

        let bounds = cx
            .debug_bounds("terminal-view")
            .expect("terminal view bounds");
        let track_point = point(bounds.right() - px(6.0), bounds.top() + px(40.0));

        cx.simulate_mouse_move(track_point, None, Modifiers::none());
        draw(cx);
        cx.simulate_click(track_point, Modifiers::none());
        assert!(
            display_offset(&view, cx) > 0,
            "hovering track reveals scrollbar before window exit"
        );

        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseExited(MouseExitEvent {
                    position: track_point,
                    modifiers: Modifiers::none(),
                    pressed_button: None,
                }),
                cx,
            );
        });
        cx.run_until_parked();
        draw(cx);

        view.update(cx, |view, _| view.term.lock().selection = None);
        cx.simulate_click(track_point, Modifiers::none());
        assert!(
            selection_is_some(&view, cx),
            "after window exit scrollbar must be hidden and click should pass to terminal"
        );
    }

    #[gpui::test]
    fn kit_theme_uses_hover_scrollbars(cx: &mut TestAppContext) {
        cx.update(|cx| {
            termior_ui_kit::init(cx);
            assert_eq!(
                gpui::component::Theme::global(cx).scrollbar_mode,
                ScrollbarMode::Hover
            );
            crate::ui::set_palette(cx, default_theme().palette().clone());
            assert_eq!(
                gpui::component::Theme::global(cx).scrollbar_mode,
                ScrollbarMode::Hover
            );
        });
    }
}
