//! Desktop graphics bootstrap and Linux display fallback.
//!
//! 没有可访问的 DRM render node 时（QEMU Cirrus/无 3D、未加入
//! `video`/`render` 组、只有 `card*` 没有 `renderD*`），使用 Mesa
//! llvmpipe，并避开可能已失效的厂商 EGL 实现。用户显式设置的环境变量优先。

use std::path::Path;

/// A platform hook installed by the Windows and macOS entry points. Test
/// windows and other renderers keep the regular GPUI invalidation path.
#[cfg(any(windows, target_os = "macos"))]
pub struct InteractivePaint(pub fn(&gpui::Window, &mut gpui::App));
#[cfg(any(windows, target_os = "macos"))]
impl gpui::Global for InteractivePaint {}

/// Start the platform and mount the first window only after the display
/// connection succeeds. The main workspace and standalone prompts share it.
pub fn run_desktop(launch: impl FnOnce(&mut gpui::App) + 'static) {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    let environment = linux::session();
    let app = gpui::application().with_assets(termior_ui_kit::IconAssets);
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    if let Some(environment) = environment {
        return linux::connect(app, environment, launch);
    }
    // CoreText and DirectWrite can resolve families during platform launch.
    // The main thread shares the same OnceLock and still validates the result.
    #[cfg(any(windows, target_os = "macos"))]
    {
        let text = app.text_system();
        app.background_executor()
            .spawn(async move {
                crate::monospace_font::init_default(&text);
                #[cfg(target_os = "macos")]
                text.prewarm_fonts(&[gpui::font(".SystemUIFont")]);
            })
            .detach();
    }
    app.run(launch);
}

/// 在创建 GPUI/wgpu 实例之前调用。
///
/// `prefer_software` 对应设置里的 [`termior_store::Settings::prefer_software_rendering`]。
pub fn prepare(prefer_software: bool) {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    linux::prepare(prefer_software);

    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    let _ = prefer_software;
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux {
    use super::*;

    use gpui::{App, Application, GraphicalEnvironment, WindowingRequest};

    /// GPUI consumes startup tokens when it constructs the platform. Leave
    /// inherited socket FDs entirely to the original startup path.
    pub(super) fn session() -> Option<GraphicalEnvironment> {
        if std::env::var_os("WAYLAND_SOCKET").is_some()
            || std::env::var_os("ZED_HEADLESS").is_some()
        {
            return None;
        }
        let mut env = GraphicalEnvironment::detect();
        env.activation_token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
        Some(env)
    }

    pub(super) fn connect(
        app: Application,
        mut env: GraphicalEnvironment,
        launch: impl FnOnce(&mut App) + 'static,
    ) {
        // The initial connection panics on a stale socket or a compositor
        // without wl_seat. The async API reports errors before any windows
        // exist, so a second display can be tried without restarting the app.
        app.with_windowing(WindowingRequest::Headless)
            .run(move |cx| {
                let first = cx.request_windowing(WindowingRequest::Windowed(env.clone()));
                cx.spawn(async move |cx| {
                    if let Err(error) = first.await {
                        if env.wayland_display.as_ref().is_none_or(|s| s.is_empty())
                            || env.x11_display.as_ref().is_none_or(|s| s.is_empty())
                        {
                            eprintln!("Termior could not connect to the desktop: {error:#}");
                            std::process::exit(1);
                        }
                        log::warn!("Wayland connection failed ({error:#}), trying X11");
                        env.wayland_display = None;
                        env.activation_token = None;
                        let fallback =
                            cx.update(|cx| cx.request_windowing(WindowingRequest::Windowed(env)));
                        if let Err(error) = fallback.await {
                            eprintln!("Termior could not connect to X11: {error:#}");
                            std::process::exit(1);
                        }
                    }
                    cx.update(launch);
                })
                .detach();
            });
    }

    const MESA_EGL_VENDOR: &str = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";

    pub(super) fn prepare(prefer_software: bool) {
        let backend = std::env::var("WGPU_BACKEND").ok();
        let software = std::env::var("LIBGL_ALWAYS_SOFTWARE").ok();
        if !should_use_software_rendering(
            prefer_software,
            has_accessible_render_node_in(Path::new("/dev/dri")),
            backend.as_deref(),
            software.as_deref(),
        ) {
            return;
        }
        // 进程入口、GPUI 尚未起线程。edition 2021 下 `set_var` 仍是安全函数。
        if std::env::var_os("LIBGL_ALWAYS_SOFTWARE").is_none() {
            std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
        }
        if std::env::var_os("WGPU_BACKEND").is_none() {
            std::env::set_var("WGPU_BACKEND", "gl");
        }
        // llvmpipe's LLVM optimization passes cost more resident memory
        // than the desktop's small shaders save in execution time. This
        // changes JIT compilation only, preserving rasterization and blending.
        #[cfg(target_os = "linux")]
        if std::env::var_os("GALLIVM_PERF").is_none() {
            const JIT: (&str, &str) = ("GALLIVM_PERF", "nopt");
            std::env::set_var(JIT.0, JIT.1);
            termior_terminal::pty::exclude_renderer_defaults_from_ptys(&[JIT]);
        }
        if std::env::var_os("MESA_GL_VERSION_OVERRIDE").is_none() {
            std::env::set_var("MESA_GL_VERSION_OVERRIDE", "4.5");
        }
        if std::env::var_os("MESA_GLSL_VERSION_OVERRIDE").is_none() {
            std::env::set_var("MESA_GLSL_VERSION_OVERRIDE", "450");
        }
        if std::env::var_os("__EGL_VENDOR_LIBRARY_FILENAMES").is_none()
            && Path::new(MESA_EGL_VENDOR).is_file()
        {
            std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", MESA_EGL_VENDOR);
        }
        log::info!("Software rendering fallback enabled before GPUI initialization");
    }
}

// 这两个探测辅助只被上方 cfg(linux|freebsd) 的 `linux::prepare` 调用；其余平台
// 编译期就是死代码，仅由单元测试覆盖，故只在那些平台豁免 dead_code 检查。
#[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
pub(crate) fn should_use_software_rendering(
    prefer_software: bool,
    has_accessible_render_node: bool,
    backend: Option<&str>,
    software: Option<&str>,
) -> bool {
    // Do not force Mesa/EGL variables onto an explicit Vulkan backend,
    // a mixed backend list, or a driver the caller wants to run in hardware.
    if backend.is_some_and(|b| !b.is_empty() && !b.eq_ignore_ascii_case("gl")) {
        return false;
    }
    match software {
        Some(s) => s == "1" || s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("yes"),
        None => prefer_software || !has_accessible_render_node,
    }
}

#[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
pub(crate) fn has_accessible_render_node_in(dri: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dri) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        name.starts_with("renderD") && std::fs::File::open(entry.path()).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn software_rendering_is_used_without_render_node_or_when_preferred() {
        assert!(should_use_software_rendering(false, false, None, None));
        assert!(should_use_software_rendering(true, true, None, None));
        assert!(!should_use_software_rendering(false, true, None, None));
    }

    #[test]
    fn explicit_driver_choices_take_priority_over_software_heuristics() {
        for backend in ["vulkan", "vulkan,gl", "VULKAN"] {
            assert!(!should_use_software_rendering(
                true,
                false,
                Some(backend),
                None
            ));
        }
        assert!(!should_use_software_rendering(
            true,
            false,
            Some("gl"),
            Some("0")
        ));
        assert!(should_use_software_rendering(
            false,
            true,
            None,
            Some("true")
        ));
        assert!(should_use_software_rendering(true, true, Some("GL"), None));
    }

    #[test]
    fn only_openable_render_nodes_count() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_accessible_render_node_in(dir.path()));

        fs::write(dir.path().join("card0"), []).unwrap();
        assert!(!has_accessible_render_node_in(dir.path()));

        fs::write(dir.path().join("renderD128"), []).unwrap();
        assert!(has_accessible_render_node_in(dir.path()));

        assert!(!has_accessible_render_node_in(Path::new("/no/such/dri")));
    }
}
