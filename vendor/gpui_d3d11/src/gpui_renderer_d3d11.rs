#![cfg(target_os = "windows")]

mod directx_atlas;
mod directx_devices;
mod directx_renderer;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result};
use windows::Win32::Foundation::HWND;

use directx_devices::{DirectXDevices, try_to_recover_from_device_lost};
pub use directx_renderer::D3D11Renderer;

/// Text rendering preferences used by the D3D11 glyph shaders.
#[derive(Clone, Copy)]
pub struct FontRenderingParams {
    pub gamma_ratios: [f32; 4],
    pub grayscale_enhanced_contrast: f32,
    pub subpixel_enhanced_contrast: f32,
    pub is_bgr: bool,
}

/// Shared D3D11 devices for windows in one graphics session.
#[derive(Clone)]
pub struct D3D11Session {
    devices: DirectXDevices,
    disable_direct_composition: bool,
    invalidate_devices: Arc<AtomicBool>,
}

// Only the first session on the initiating UI thread may consume this
// result. No global device pool, and recovery always gets a fresh device.
thread_local! {
    static FRAME_PROBE: std::cell::Cell<Option<fn(bool)>> = const { std::cell::Cell::new(None) };
    static STARTUP_DEVICE: std::cell::Cell<Option<std::thread::JoinHandle<Result<DirectXDevices>>>> =
        const { std::cell::Cell::new(None) };
}

impl D3D11Session {
    /// Opt-in diagnostics for single-window runs. Called on the UI thread
    /// after draw, with true only for a successfully submitted frame.
    pub fn set_frame_probe(callback: fn(bool)) {
        FRAME_PROBE.set(Some(callback));
    }

    /// Overlap DXGI adapter selection and device creation with platform
    /// initialization. Never touch the HWND, swap chain or immediate context
    /// on this worker. Joining transfers sole ownership to the UI thread.
    pub fn prewarm() {
        if std::env::var_os("TERMIOR_D3D11_SYNC_START").is_some_and(|v| v == "1") {
            return;
        }
        STARTUP_DEVICE.with(|slot| {
            let worker = slot.take().or_else(|| {
                std::thread::Builder::new()
                    .name("termior-d3d11".into())
                    .spawn(DirectXDevices::new)
                    .ok()
            });
            slot.set(worker);
        });
    }

    fn initial_devices() -> Result<DirectXDevices> {
        let wait = std::time::Instant::now();
        if let Some(worker) = STARTUP_DEVICE.take() {
            match worker.join() {
                Ok(Ok(devices)) => {
                    log::info!("D3D11 device ready after {:?} wait", wait.elapsed());
                    return Ok(devices);
                }
                Ok(Err(e)) => log::warn!("D3D11 prewarm failed ({e:#}), retrying on UI thread"),
                Err(_) => log::warn!("D3D11 worker stopped, retrying on UI thread"),
            }
        }
        DirectXDevices::new()
    }

    /// Creates the device set shared by the windows of a platform instance.
    pub fn new(disable_direct_composition: bool) -> Result<Self> {
        Ok(Self {
            devices: Self::initial_devices().context("Creating DirectX devices")?,
            disable_direct_composition,
            invalidate_devices: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Whether windows need a DirectComposition presentation target.
    pub fn uses_direct_composition(&self) -> bool {
        !self.disable_direct_composition
    }

    /// Creates the renderer for a window with the platform's font preferences.
    pub fn create_renderer(
        &self,
        hwnd: HWND,
        font_params: FontRenderingParams,
    ) -> Result<D3D11Renderer> {
        D3D11Renderer::new(
            hwnd,
            &self.devices,
            self.disable_direct_composition,
            font_params,
            self.invalidate_devices.clone(),
        )
        .context("Creating DirectX renderer")
    }

    /// Rebuilds one window's resources using the recovered session's devices.
    pub fn recover_renderer(&self, renderer: &mut D3D11Renderer) -> Result<()> {
        renderer.handle_device_lost(&self.devices)
    }

    /// True for snapshots of the same session, including after device replacement.
    pub fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.invalidate_devices, &other.invalidate_devices)
    }

    /// Returns a check for the frame thread. On device loss the callback receives
    /// the replacement session snapshot to install before drawing again.
    pub fn device_monitor(
        &self,
        on_recovered: impl Fn(&D3D11Session) + Send + 'static,
    ) -> impl FnMut() -> Result<()> + Send + 'static {
        let mut graphics = self.clone();
        move || {
            let device_lost = unsafe { graphics.devices.device.GetDeviceRemovedReason() };
            if let Err(error) = device_lost {
                log::error!("DirectX device lost detected: {error:?}");
            } else if !graphics.invalidate_devices.swap(false, Ordering::Acquire) {
                return Ok(());
            }

            // Recreating the device too soon after loss can leave windows blank.
            std::thread::sleep(Duration::from_millis(350));
            graphics.devices = try_to_recover_from_device_lost(|| {
                DirectXDevices::new()
                    .context("Failed to recreate new DirectX devices after device lost")
            })?;
            log::info!("DirectX devices successfully recreated.");

            on_recovered(&graphics);
            Ok(())
        }
    }
}
