//! Termior desktop application entry point.

// Windows: GUI subsystem — no console window; closing a terminal won't kill the app.
// Smoke/NFR scripts that redirect stdout still receive println! via inherited pipes.
#![windows_subsystem = "windows"]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

// 视图层已实现于 `termior-ui` crate（spec §5.2）；入口只保留进程装配、
// smoke/NFR 探针与崩溃日志。

#[cfg(windows)]
mod windows_fonts;

use gpui::{
    px, size, App, AppContext, Bounds, Entity, KeyBinding, Window, WindowAppearance, WindowBounds,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use termior_ui::workspace_view::{self, OpenWorkspace, WorkspaceStartup, WorkspaceView};

/// Queue a native paint without dispatching into GPUI re-entrantly. Multiple
/// invalidations coalesce in the window's update region. GPUI still owns
/// drawing, presentation, frame throttling, and device-loss recovery.
#[cfg(windows)]
fn request_interactive_paint(window: &Window, _: &mut App) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::Win32(native) = handle.as_raw() {
        // SAFETY: the non-null HWND is borrowed from this live GPUI window
        // on its UI thread, never stored. A null rect means the client area.
        unsafe { InvalidateRect(native.hwnd.get() as _, std::ptr::null(), 0) };
    }
}

/// Borrow the view only while the GPUI window is alive. Calling into
/// AppKit while GPUI still holds an App borrow would re-enter its frame handler.
#[cfg(target_os = "macos")]
fn backing_layer(window: &Window) -> Option<objc2::rc::Retained<objc2_quartz_core::CALayer>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: AppKitWindowHandle points to the live window's NSView. GPUI
    // runs this callback on the main thread. The borrowed view never escapes.
    let view = unsafe { handle.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
    view.layer()
}

#[cfg(target_os = "macos")]
fn present_pending_layer(layer: &objc2_quartz_core::CALayer) {
    layer.setNeedsDisplay();
    layer.displayIfNeeded();
}

#[cfg(target_os = "macos")]
fn request_interactive_paint(window: &Window, cx: &mut App) {
    // On the demand-driven CoreVideo backend, deliver the PTY invalidation
    // on the existing main-queue frame source. Avoid a second layer transaction.
    if gpui_macos::request_interactive_frame(window) {
        return;
    }
    // Run on the foreground executor after GPUI has flushed the PTY update.
    // Resolve the weak window handle again in case it closed while queued.
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let layer = handle.update(cx, |_, window, _| {
            if window.is_window_active() {
                backing_layer(window)
            } else {
                None
            }
        });
        if let Ok(Some(layer)) = layer {
            present_pending_layer(&layer);
        }
    })
    .detach();
}

fn main() {
    let process_start = std::time::Instant::now();
    #[cfg(windows)]
    termior_ui::monospace_font::set_system_font_lookup(windows_fonts::installed);
    if std::env::var_os("TERMIOR_SSH_ASKPASS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        let prefer_software = workspace_view::load_settings().0.prefer_software_rendering;
        termior_ui::gpu::prepare(prefer_software);
        termior_ui::ssh_askpass::run();
    }
    install_panic_log();
    // Start both independent system queries before reading the profile or
    // launching the shell. The UI and GPUI still choose the actual font/device.
    #[cfg(target_os = "macos")]
    {
        let _ = std::thread::Builder::new()
            .name("termior-fonts".into())
            .spawn(termior_ui::monospace_font::prewarm_family_names);
        let _ = std::thread::Builder::new()
            .name("termior-metal".into())
            .spawn(|| {
                let _ = objc2_metal::MTLCopyAllDevices();
            });
    }
    let _ = env_logger::try_init();
    #[cfg(windows)]
    if std::env::var_os("ZED_HEADLESS").is_none() {
        gpui_renderer_d3d11::D3D11Session::prewarm();
    }
    let smoke_test = std::env::var_os("TERMIOR_SMOKE_TEST").is_some();
    let nfr_measure = std::env::var_os("TERMIOR_NFR_MEASURE").is_some();
    // NFR-01 分阶段计时：从 main 入口起算（不含进程加载/动态链接，那部分由
    // harness 的「spawn → 首帧」总时长覆盖），用于定位冷启动耗时花在哪一段。
    let phase = move |name: &str| {
        if nfr_measure {
            termior_ui::nfr::emit(&format!(
                "TERMIOR_NFR_PHASE {name}={:.1}",
                process_start.elapsed().as_secs_f64() * 1000.0
            ));
        }
    };
    let markdown_preview_smoke_test =
        std::env::var_os("TERMIOR_MARKDOWN_PREVIEW_SMOKE_TEST").is_some();
    let settings_close_smoke_test = std::env::var_os("TERMIOR_SETTINGS_CLOSE_SMOKE_TEST").is_some();
    let split_pane_smoke_test = std::env::var_os("TERMIOR_SPLIT_PANE_SMOKE").is_some();
    let open_settings = std::env::var_os("TERMIOR_OPEN_SETTINGS").is_some();
    let nfr_echo_samples = std::env::var("TERMIOR_NFR_ECHO_SAMPLES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|samples| *samples > 0);
    #[cfg(windows)]
    if nfr_measure && nfr_echo_samples.is_some() {
        gpui_renderer_d3d11::D3D11Session::set_frame_probe(termior_ui::nfr::echo_frame_complete);
    }
    let shell_picker_smoke = std::env::var_os("TERMIOR_SHELL_PICKER_SMOKE").is_some();
    let idle_redraw_probe_secs = std::env::var("TERMIOR_IDLE_REDRAW_PROBE")
        .ok()
        .and_then(|value| value.parse::<u64>().ok());
    let headless = smoke_test
        || markdown_preview_smoke_test
        || settings_close_smoke_test
        || split_pane_smoke_test
        || nfr_measure
        || idle_redraw_probe_secs.is_some();
    let load_workspace = move || {
        // wgpu 会同时探测 Vulkan 和 GLES。无 DRM render node 的 Linux（虚拟机、
        // 未加入 video/render 组）需要在创建 GPUI 实例之前选择 Mesa 软件 OpenGL，
        // 避免失效的厂商 EGL 实现让窗口无法创建。
        let loaded = workspace_view::load_settings();
        let preset = &loaded.0;
        termior_ui::gpu::prepare(preset.prefer_software_rendering);
        // 在首个视图创建前初始化界面语言。
        termior_i18n::init(preset.language.as_deref());
        phase("settings");
        let file = workspace_from_args(std::env::args_os().skip(1)).and_then(file_target);
        let startup = WorkspaceStartup::load(loaded, |saved| {
            file.as_ref()
                .and_then(|(p, _)| p.parent())
                .map(PathBuf::from)
                .unwrap_or_else(|| resolve_workspace_root(headless, saved))
        });
        phase("workspace_root");
        (file, startup)
    };
    // CoreText/DirectWrite and native windowing can start on the main
    // thread while the profile, CLI paths and authorized PTY are prepared.
    // The worker is joined before any localized views are constructed.
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    let prepared = {
        let prepare = move || {
            let (file, startup) = load_workspace();
            let startup = startup.begin();
            phase("profile_ready");
            (file, startup)
        };
        let worker = std::thread::Builder::new()
            .name("termior-profile".into())
            .spawn(prepare);
        move || match worker {
            Ok(worker) => worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            Err(_) => prepare(),
        }
    };
    // Mesa configuration must precede threads, and the PTY must wait for
    // display selection (including a possible Wayland to X11 retry).
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    let prepared = {
        let (file, startup) = load_workspace();
        move || (file, startup.begin())
    };
    phase("platform_start");
    termior_ui::gpu::run_desktop(move |cx: &mut App| {
        phase("platform_connected");
        let (file, (startup, hand_off_terminal)) = prepared();
        phase("event_loop");
        hand_off_terminal();
        #[cfg(any(windows, target_os = "macos"))]
        cx.set_global(termior_ui::gpu::InteractivePaint(request_interactive_paint));

        // 必须在建窗前解析：GPUI 找不到 family 时会静默回退到比例字体，
        // 终端网格宽和字形 advance 就会对不上（见 monospace_font 模块注释）。
        let text_system = cx.text_system().clone();
        // A window can present successfully with GPUI's NoopTextSystem while
        // every label and terminal glyph is invisible. Make the existing
        // launch smoke reject that configuration before reporting success.
        if smoke_test && text_system.all_font_names().is_empty() {
            eprintln!("TERMIOR_SMOKE_FAILED: text backend exposes no fonts");
            std::process::exit(1);
        }
        termior_ui::monospace_font::init_default(&text_system);
        phase("fonts");
        termior_ui_kit::init_with_monospace(cx, termior_ui::monospace_font::default_family());
        phase("app_init");
        let bounds = Bounds::centered(None, size(px(1180.0), px(760.0)), cx);
        phase("before_window");
        let open_result = gpui::open_window(
            termior_ui::app_identity::main_window_options(WindowBounds::Windowed(bounds)),
            cx,
            move |window, cx| {
                let system_is_dark = matches!(
                    window.appearance(),
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                );
                phase("window_created");
                let workspace: Entity<WorkspaceView> =
                    cx.new(|cx| WorkspaceView::from_prepared(startup, system_is_dark, cx));
                phase("workspace_view");
                workspace.update(cx, |workspace, cx| {
                    #[cfg(target_os = "macos")]
                    if nfr_measure && !window.is_window_active() {
                        // Observe activation without forcing a second synchronous
                        // layer display. GPUI already invalidates the window here.
                        let mut awaiting_focus = true;
                        cx.observe_window_activation(window, move |_, window, _| {
                            if awaiting_focus && window.is_window_active() {
                                awaiting_focus = false;
                                phase("initial_focus");
                            }
                        })
                        .detach();
                    }
                    workspace.restore_or_create_runtime(window, cx);
                    if let Some((path, position)) = file.clone() {
                        workspace.open_file_at(path, position, window, cx);
                    }
                    workspace.start_background_services(cx);
                    #[cfg(feature = "visual-smoke")]
                    if let Some(dir) = std::env::var_os("TERMIOR_VISUAL_SMOKE") {
                        workspace.visual_smoke(PathBuf::from(dir), window, cx);
                    }
                    if markdown_preview_smoke_test {
                        workspace.start_markdown_preview_smoke(window, cx);
                    }
                });
                let weak = workspace.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    weak.update(cx, |workspace, cx| workspace.close_workspace(window, cx))
                        .is_err()
                });
                phase("runtime_restored");
                if settings_close_smoke_test {
                    workspace.update(cx, |workspace, cx| {
                        workspace.start_settings_close_smoke(cx);
                    });
                } else if split_pane_smoke_test {
                    workspace.update(cx, |workspace, cx| {
                        workspace.start_split_pane_smoke(window, cx);
                    });
                } else if open_settings {
                    workspace.update(cx, |workspace, cx| {
                        workspace.open_settings_for_ui_shot(cx);
                    });
                }
                if shell_picker_smoke {
                    workspace.update(cx, |workspace, cx| {
                        workspace.start_shell_picker_probe(window, cx);
                    });
                }
                if let Some(secs) = idle_redraw_probe_secs {
                    workspace.update(cx, |workspace, cx| {
                        workspace.start_idle_redraw_probe(secs, cx);
                    });
                }
                if std::env::var_os("TERMIOR_OPEN_SSH_MANAGER").is_some() {
                    let workspace = workspace.clone();
                    window.on_next_frame(move |window, cx| {
                        workspace
                            .update(cx, |workspace, cx| workspace.open_ssh_manager(window, cx));
                    });
                }
                if std::env::var_os("TERMIOR_UI_SHOT_FIND").is_some() {
                    workspace.update(cx, |workspace, cx| {
                        workspace.start_find_bar_shot(window, cx);
                    });
                }
                workspace
            },
        );
        cx.spawn(async move |cx| {
            let (handle, workspace) = open_result.await.unwrap_or_else(|error| {
                eprintln!("failed to open Termior window: {error}");
                std::process::exit(1);
            });
            phase("window_ready");
            cx.update(|cx| cx.activate(true));
            // GPUI Kit mounts the Root asynchronously. Register frame probes
            // after the platform window is ready to request presentations.
            let _layer = handle.update(cx, |_, window, _| {
                if smoke_test
                    && !markdown_preview_smoke_test
                    && !settings_close_smoke_test
                    && !split_pane_smoke_test
                {
                    schedule_smoke_exit(window);
                } else if nfr_measure {
                    schedule_nfr_measurement(window, workspace, nfr_echo_samples, process_start);
                }
                // App::open_window_sync has already drawn the initial scene.
                // On macOS displayIfNeeded presents it, and GPUI redraws if
                // e.g. a PTY update has since dirtied the window.
                #[cfg(not(target_os = "macos"))]
                window.refresh();
                if nfr_measure {
                    window.on_next_frame(move |_, _| phase("first_draw_callback"));
                }
                #[cfg(target_os = "macos")]
                backing_layer(window)
            });
            // The initial scene is ready. Let Core Animation drive GPUI's own
            // draw/present callback now, without waiting for the display link
            // to start. GPUI also schedules a frame for pending presentation.
            #[cfg(target_os = "macos")]
            if let Ok(Some(layer)) = _layer {
                present_pending_layer(&layer);
                phase("layer_displayed");
            }
        })
        .detach();
        // 跨平台：macOS 用 `cmd-o`，Windows/Linux 用 `ctrl-o`。两条显式绑定
        // 与 Zed 自身 keymap 风格一致；action 挂在 `workspace-root` 上，
        // 窗口焦点在 app 内任意位置都触发。
        cx.bind_keys([
            KeyBinding::new("cmd-o", OpenWorkspace, None),
            KeyBinding::new("ctrl-o", OpenWorkspace, None),
        ]);
    });
}

/// NFR 测量模式（`TERMIOR_NFR_MEASURE=1`，由 `termior-bench` 的 `nfr-run` 驱动）。
///
/// 协议（stdout 行，供 harness 采集）：
/// - `TERMIOR_NFR_PHASE name=ms`：冷启动各阶段相对 main 入口的时间戳（NFR-01 定位用）。
/// - `TERMIOR_NFR_FIRST_FRAME`：首帧**上屏之后**打印 → 冷启动终点（NFR-01）。
///   GPUI 的 next-frame 回调在同一 tick 的 draw 之前执行，所以在第二次回调里打印，
///   才能保证第一帧已经 draw + present（最多多计一个刷新间隔，偏保守）。
/// - `TERMIOR_NFR_WARMUP_MS=NN shell_ready=0|1`：首帧后强制重绘预热，直到 shell 有输出
///   且稳定（上限 8s），再进入采样。
/// - `TERMIOR_NFR_FPS=NN` / `TERMIOR_NFR_FPS_WINDOWS=a,b,..` / `TERMIOR_NFR_FRAME_P99_MS=NN.N`：
///   采样期间**每个 tick 都强制整窗重绘**（`window.refresh()` 绕过视图缓存），按 1s 窗口
///   统计真实 draw 的帧率，报告窗口中位数，并给出逐窗口值与全程帧间隔 p99（NFR-03）。
///   只数 next-frame 回调而不重绘，量到的是显示器刷新节拍而非渲染开销——空闲零重绘下
///   根本没有帧被画出来。
/// - `TERMIOR_NFR_WINDOW_ACTIVE=0|1`：GPUI 对非前台窗口把帧间隔限到 ~33ms，
///   CI 上窗口拿不到前台时帧率上限约 30fps，据此判读。
/// - 可选 `TERMIOR_NFR_ECHO_P99_MS`：`TERMIOR_NFR_ECHO_SAMPLES=N` 时帧率采样后接着跑
///   键入回显探针（NFR-02），由 workspace 打印结果并退出；否则直接 `cx.quit()`。
///
/// RSS 由 harness 用 sysinfo 旁路采集（NFR-04）。绝对值依赖硬件，门禁只看相对基线
/// 回归（见 docs/process/nfr-baselines.md）。
///
/// `on_next_frame` 只在注册的下一帧触发一次；要持续采样就用共享状态自重注册。
fn schedule_nfr_measurement(
    window: &mut Window,
    workspace: Entity<WorkspaceView>,
    echo_samples: Option<usize>,
    process_start: std::time::Instant,
) {
    if termior_ui::nfr::bulk_enabled() {
        fn refresh(window: &mut Window, _: &mut App) {
            window.refresh();
            window.on_next_frame(refresh);
        }
        window.on_next_frame(move |window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.prepare_bulk_layout(window, cx)
            });
            refresh(window, cx);
        });
        return;
    }
    let state = std::rc::Rc::new(std::cell::RefCell::new(NfrFrameState::start(process_start)));
    nfr_next_frame(window, state, workspace, echo_samples);
}

fn nfr_next_frame(
    window: &mut Window,
    state: std::rc::Rc<std::cell::RefCell<NfrFrameState>>,
    workspace: Entity<WorkspaceView>,
    echo_samples: Option<usize>,
) {
    window.on_next_frame(move |window, cx| {
        let shell_ready = workspace.read(cx).nfr_terminal_has_output(cx);
        let action = state.borrow_mut().on_frame(
            std::time::Instant::now(),
            window.is_window_active(),
            shell_ready,
        );
        match action {
            NfrAction::Continue { redraw } => {
                if redraw {
                    window.refresh();
                }
                nfr_next_frame(window, state, workspace, echo_samples);
            }
            NfrAction::Done => match echo_samples {
                Some(samples) => workspace.update(cx, |workspace, cx| {
                    workspace.start_nfr_echo_probe(samples, cx);
                }),
                None => cx.quit(),
            },
        }
    });
}

/// 预热下限：即便 shell 已就绪，也先强制重绘这么久（填字形图集、渲染管线缓存）。
const NFR_WARMUP_MIN_SECS: f64 = 1.0;
/// shell 首次输出后再等这么久，避开 profile 加载 / 提示符绘制的突发输出。
const NFR_WARMUP_SETTLE_SECS: f64 = 1.0;
/// 预热上限：shell 迟迟不出输出也按时开始采样，避免测量挂死。
const NFR_WARMUP_MAX_SECS: f64 = 8.0;
/// 采样分成若干等长窗口，报告各窗口帧率的中位数：单个窗口里的偶发卡顿
/// （runner 上的后台进程、WARP 抢 CPU）不会把整次测量拖下去，而真实的渲染退化
/// 会同时压低所有窗口。
const NFR_FPS_WINDOWS: usize = 5;
const NFR_FPS_WINDOW_SECS: f64 = 1.0;

enum NfrPhase {
    /// 等待第一次回调（其后本 tick 画出首帧）。
    AwaitFirstDraw,
    /// 首帧已 draw；下一次回调时它已上屏。
    AwaitFirstPresent,
    /// 强制重绘预热：等 shell 启动期的 CPU 与 PTY 输出峰值过去。帧率是稳态指标，
    /// 启动期由冷启动覆盖；在 GitHub-hosted Windows runner（WARP 软件光栅化）上，
    /// PowerShell 冷启动与首帧后的采样窗口重叠，会注入 100-200ms 的主线程卡顿。
    Warmup {
        start: std::time::Instant,
        shell_ready_at: Option<std::time::Instant>,
    },
    /// 强制重绘采样中。
    Sampling {
        window_start: std::time::Instant,
        window_frames: usize,
        last: std::time::Instant,
    },
}

struct NfrFrameState {
    process_start: std::time::Instant,
    phase: NfrPhase,
    intervals_ms: Vec<f64>,
    window_fps: Vec<f64>,
    window_active: bool,
}

#[derive(Debug, PartialEq)]
enum NfrAction {
    Continue { redraw: bool },
    Done,
}

impl NfrFrameState {
    fn start(process_start: std::time::Instant) -> Self {
        Self {
            process_start,
            phase: NfrPhase::AwaitFirstDraw,
            intervals_ms: Vec::new(),
            window_fps: Vec::new(),
            window_active: true,
        }
    }

    fn on_frame(
        &mut self,
        now: std::time::Instant,
        window_active: bool,
        shell_ready: bool,
    ) -> NfrAction {
        match self.phase {
            NfrPhase::AwaitFirstDraw => {
                self.phase = NfrPhase::AwaitFirstPresent;
                NfrAction::Continue { redraw: false }
            }
            NfrPhase::AwaitFirstPresent => {
                termior_ui::nfr::emit("TERMIOR_NFR_FIRST_FRAME");
                // Paired with the external spawn-to-marker measurement. Keep
                // diagnostic output after the original presentation marker.
                termior_ui::nfr::emit(&format!(
                    "TERMIOR_NFR_PHASE present_confirmed={:.1}",
                    now.saturating_duration_since(self.process_start)
                        .as_secs_f64()
                        * 1000.0
                ));
                self.phase = NfrPhase::Warmup {
                    start: now,
                    shell_ready_at: shell_ready.then_some(now),
                };
                NfrAction::Continue { redraw: true }
            }
            NfrPhase::Warmup {
                start,
                shell_ready_at,
            } => {
                let shell_ready_at = shell_ready_at.or(shell_ready.then_some(now));
                let elapsed = now.duration_since(start).as_secs_f64();
                let settled = shell_ready_at.is_some_and(|ready| {
                    elapsed >= NFR_WARMUP_MIN_SECS
                        && now.duration_since(ready).as_secs_f64() >= NFR_WARMUP_SETTLE_SECS
                });
                if settled || elapsed >= NFR_WARMUP_MAX_SECS {
                    termior_ui::nfr::emit(&format!(
                        "TERMIOR_NFR_WARMUP_MS={:.0} shell_ready={}",
                        elapsed * 1000.0,
                        u8::from(shell_ready_at.is_some())
                    ));
                    self.phase = NfrPhase::Sampling {
                        window_start: now,
                        window_frames: 0,
                        last: now,
                    };
                } else {
                    self.phase = NfrPhase::Warmup {
                        start,
                        shell_ready_at,
                    };
                }
                NfrAction::Continue { redraw: true }
            }
            NfrPhase::Sampling {
                mut window_start,
                mut window_frames,
                last,
            } => {
                self.intervals_ms
                    .push(now.duration_since(last).as_secs_f64() * 1000.0);
                self.window_active &= window_active;
                window_frames += 1;
                let window_elapsed = now.duration_since(window_start).as_secs_f64();
                if window_elapsed >= NFR_FPS_WINDOW_SECS {
                    self.window_fps.push(window_frames as f64 / window_elapsed);
                    window_start = now;
                    window_frames = 0;
                }
                self.phase = NfrPhase::Sampling {
                    window_start,
                    window_frames,
                    last: now,
                };
                if self.window_fps.len() < NFR_FPS_WINDOWS {
                    return NfrAction::Continue { redraw: true };
                }
                self.emit_frame_report();
                NfrAction::Done
            }
        }
    }

    fn emit_frame_report(&self) {
        let fps = termior_ui::nfr::percentile(&self.window_fps, 0.5).unwrap_or(0.0);
        termior_ui::nfr::emit(&format!("TERMIOR_NFR_FPS={fps:.0}"));
        let windows = self
            .window_fps
            .iter()
            .map(|fps| format!("{fps:.1}"))
            .collect::<Vec<_>>()
            .join(",");
        termior_ui::nfr::emit(&format!("TERMIOR_NFR_FPS_WINDOWS={windows}"));
        if let Some(p99) = termior_ui::nfr::percentile(&self.intervals_ms, 0.99) {
            termior_ui::nfr::emit(&format!("TERMIOR_NFR_FRAME_P99_MS={p99:.1}"));
        }
        termior_ui::nfr::emit(&format!(
            "TERMIOR_NFR_WINDOW_ACTIVE={}",
            u8::from(self.window_active)
        ));
    }
}

fn schedule_smoke_exit(window: &mut Window) {
    window.on_next_frame(|window, _| {
        window.refresh();
        window.on_next_frame(|window, _| {
            window.refresh();
            window.on_next_frame(|_, cx| {
                println!("TERMIOR_SMOKE_OK");
                let _ = std::io::Write::flush(&mut std::io::stdout());
                cx.quit();
            });
        });
    });
}

fn resolve_workspace_root(smoke_test: bool, saved: Option<&Path>) -> PathBuf {
    if let Some(path) = workspace_from_args(std::env::args_os().skip(1))
        .or_else(|| std::env::var_os("TERMIOR_WORKSPACE").map(PathBuf::from))
        .and_then(valid_workspace)
    {
        return path;
    }

    if let Ok(current) = std::env::current_dir() {
        let looks_like_project = current.join(".git").exists()
            || current.join("Cargo.toml").is_file()
            || current.join("package.json").is_file()
            || current.join("pyproject.toml").is_file();
        if looks_like_project || smoke_test {
            return normal_path(current.canonicalize().unwrap_or(current));
        }
    }

    if let Some(root) = saved.and_then(|path| valid_workspace(path.to_owned())) {
        return root;
    }

    // First run has no project yet. Keep its default authorization narrow and
    // let the user open a real folder from Quick start when ready.
    if let Ok(dir) = termior_store::app_data_dir() {
        let scratch = dir.join("Workspace");
        if std::fs::create_dir_all(&scratch).is_ok() {
            return scratch;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn workspace_from_args(args: impl IntoIterator<Item = OsString>) -> Option<PathBuf> {
    let mut args = args.into_iter();
    while let Some(argument) = args.next() {
        if argument == "--workspace" || argument == "-w" {
            return args.next().map(PathBuf::from);
        }
        if let Some(value) = argument.to_string_lossy().strip_prefix("--workspace=") {
            return Some(PathBuf::from(value));
        }
        if !argument.to_string_lossy().starts_with('-') {
            return Some(PathBuf::from(argument));
        }
    }
    None
}

/// An existing literal filename wins over a numeric suffix (legal on Unix).
/// Parse from the right to preserve a Windows drive or a colon in the path.
fn file_target(path: PathBuf) -> Option<(PathBuf, Option<(usize, usize)>)> {
    let resolve = |p: &Path| {
        p.is_file()
            .then(|| normal_path(p.canonicalize().unwrap_or_else(|_| p.to_owned())))
    };
    if let Some(file) = resolve(&path) {
        return Some((file, None));
    }
    let (prefix, n) = path.to_str()?.rsplit_once(':')?;
    let n = n.parse::<usize>().ok()?.checked_sub(1)?;
    if let Some(file) = resolve(Path::new(prefix)) {
        return Some((file, Some((n, 0))));
    }
    let (name, line) = prefix.rsplit_once(':')?;
    let line = line.parse::<usize>().ok()?.checked_sub(1)?;
    Some((resolve(Path::new(name))?, Some((line, n))))
}

#[test]
fn file_location_handles_drive_spaces_unicode_and_invalid_offsets() {
    let file = std::env::current_exe().unwrap();
    for (suffix, loc) in [("", None), (":12", Some((11, 0))), (":12:3", Some((11, 2)))] {
        assert_eq!(
            file_target(PathBuf::from(format!("{}{suffix}", file.display())))
                .unwrap()
                .1,
            loc
        );
    }
    assert!(file_target(PathBuf::from(format!("{}:0", file.display()))).is_none());
    assert!(file_target(PathBuf::from("missing dir/中文.txt:1")).is_none());
}

fn valid_workspace(path: PathBuf) -> Option<PathBuf> {
    path.is_dir()
        .then(|| path.canonicalize().unwrap_or(path))
        .map(normal_path)
}

/// Windows 的 `canonicalize` 返回 `\\?\` 扩展长度（verbatim）路径。这种形态若作为
/// workspace root 存盘并传给 PTY 当 cwd，PowerShell 提示符会显示成
/// `Microsoft.PowerShell.Core\Filesystem::\\?\C:\...`。这里统一剥掉前缀，
/// 恢复普通 Win32 路径形态；非 Windows 平台原样返回。
fn normal_path(path: PathBuf) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn install_panic_log() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(directory) = termior_store::app_data_dir() {
            let _ = termior_store::append_crash_log(
                &directory,
                &info.to_string(),
                std::iter::empty::<String>(),
            );
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_argument_forms_are_supported() {
        assert_eq!(
            workspace_from_args([OsString::from("--workspace"), OsString::from("demo")]),
            Some(PathBuf::from("demo"))
        );
        assert_eq!(
            workspace_from_args([OsString::from("--workspace=demo")]),
            Some(PathBuf::from("demo"))
        );
        assert_eq!(
            workspace_from_args([OsString::from("demo")]),
            Some(PathBuf::from("demo"))
        );
    }

    #[test]
    fn nfr_first_frame_waits_for_present_and_sampling_forces_redraw() {
        use std::time::{Duration, Instant};
        let mut state = NfrFrameState::start(std::time::Instant::now());
        let t0 = Instant::now();
        // 第一次回调：首帧还没 draw，不打点也不强制重绘。
        assert_eq!(
            state.on_frame(t0, true, false),
            NfrAction::Continue { redraw: false }
        );
        // 第二次回调：首帧已上屏，开始强制重绘（先预热）。
        assert_eq!(
            state.on_frame(t0 + Duration::from_millis(16), true, true),
            NfrAction::Continue { redraw: true }
        );
        let mut now = t0 + Duration::from_millis(16);
        let mut action = NfrAction::Continue { redraw: true };
        while action != NfrAction::Done {
            now += Duration::from_millis(20);
            action = state.on_frame(now, false, true);
        }
        assert!(!state.window_active);
        assert_eq!(state.window_fps.len(), NFR_FPS_WINDOWS);
        assert!(state
            .intervals_ms
            .iter()
            .all(|interval| (*interval - 20.0).abs() < 0.5));
    }

    fn drive_until_sampling(
        state: &mut NfrFrameState,
        t0: std::time::Instant,
    ) -> std::time::Instant {
        use std::time::Duration;
        state.on_frame(t0, true, false);
        state.on_frame(t0, true, false);
        let mut now = t0;
        while !matches!(state.phase, NfrPhase::Sampling { .. }) {
            now += Duration::from_millis(20);
            let shell_ready = now.duration_since(t0) >= Duration::from_millis(2000);
            state.on_frame(now, true, shell_ready);
        }
        now
    }

    #[test]
    fn nfr_warmup_waits_for_shell_output_to_settle() {
        let t0 = std::time::Instant::now();
        let mut state = NfrFrameState::start(std::time::Instant::now());
        let sampling_at = drive_until_sampling(&mut state, t0);
        let warmup = sampling_at.duration_since(t0).as_secs_f64();
        assert!(
            (warmup - (2.0 + NFR_WARMUP_SETTLE_SECS)).abs() < 0.05,
            "warmup {warmup}s"
        );
        assert!(
            state.intervals_ms.is_empty(),
            "warm-up frames are not sampled"
        );
    }

    #[test]
    fn nfr_warmup_is_capped_without_shell_output() {
        use std::time::Duration;
        let t0 = std::time::Instant::now();
        let mut state = NfrFrameState::start(std::time::Instant::now());
        state.on_frame(t0, true, false);
        state.on_frame(t0, true, false);
        let mut now = t0;
        while !matches!(state.phase, NfrPhase::Sampling { .. }) {
            now += Duration::from_millis(20);
            state.on_frame(now, true, false);
        }
        let warmup = now.duration_since(t0).as_secs_f64();
        assert!(
            (warmup - NFR_WARMUP_MAX_SECS).abs() < 0.05,
            "warmup {warmup}s"
        );
    }

    #[test]
    fn nfr_fps_is_median_of_windows_so_one_stall_does_not_fail_the_gate() {
        use std::time::Duration;
        let t0 = std::time::Instant::now();
        let mut state = NfrFrameState::start(std::time::Instant::now());
        let mut now = drive_until_sampling(&mut state, t0);
        let mut frame = 0;
        let mut action = NfrAction::Continue { redraw: true };
        while action != NfrAction::Done {
            frame += 1;
            // 40ms 一帧（25fps），第二个窗口里注入一次 600ms 的卡顿。
            let step = if frame == 30 { 600 } else { 40 };
            now += Duration::from_millis(step);
            action = state.on_frame(now, true, true);
        }
        let median = termior_ui::nfr::percentile(&state.window_fps, 0.5).unwrap();
        assert!(
            (median - 25.0).abs() < 1.0,
            "median {median}, windows {:?}",
            state.window_fps
        );
        let slowest = state
            .window_fps
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        assert!(
            slowest < 15.0,
            "the stalled window is still visible: {slowest}"
        );
    }

    #[test]
    fn nfr_uniform_slowdown_still_lowers_median_fps() {
        use std::time::Duration;
        let t0 = std::time::Instant::now();
        let mut state = NfrFrameState::start(std::time::Instant::now());
        let mut now = drive_until_sampling(&mut state, t0);
        let mut action = NfrAction::Continue { redraw: true };
        while action != NfrAction::Done {
            now += Duration::from_millis(100);
            action = state.on_frame(now, true, true);
        }
        let median = termior_ui::nfr::percentile(&state.window_fps, 0.5).unwrap();
        assert!((median - 10.0).abs() < 0.5, "median {median}");
    }

    #[test]
    fn normal_path_strips_windows_verbatim_prefix() {
        assert_eq!(
            normal_path(PathBuf::from(r"\\?\C:\Coding\ToolsProjects\termior")),
            PathBuf::from(r"C:\Coding\ToolsProjects\termior")
        );
        assert_eq!(
            normal_path(PathBuf::from(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            normal_path(PathBuf::from("/home/user/project")),
            PathBuf::from("/home/user/project")
        );
    }
}
