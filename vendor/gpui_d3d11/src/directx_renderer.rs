use std::{
    ops::Range,
    slice,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result};
use gpui::{
    AtlasTextureId, DevicePixels, GpuSpecs, MonochromeSprite, PaintSurface, PaintedPath, PathCurve,
    PathPaint, PathTile, PlatformAtlas, PolychromeSprite, PrimitiveBatch, Quad, Scene, Shadow,
    Size, SubpixelSprite, Underline, WindowBackgroundAppearance, quad_depth, quad_depth_scale,
};
use gpui_util::ResultExt;
#[cfg(any(test, feature = "test-support"))]
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_USAGE_STAGING,
};
#[cfg(debug_assertions)]
use windows::Win32::Graphics::Direct3D11::{D3D11_RLDO_DETAIL, ID3D11Debug};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Direct3D::{D3D_PRIMITIVE_TOPOLOGY, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP},
            Direct3D11::{
                D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_DEPTH_STENCIL, D3D11_BIND_SHADER_RESOURCE,
                D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_INV_SRC1_COLOR,
                D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_SRC1_COLOR,
                D3D11_BLEND_ZERO, D3D11_BUFFER_DESC, D3D11_CLEAR_DEPTH,
                D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COLOR_WRITE_ENABLE_ALPHA,
                D3D11_COMPARISON_ALWAYS, D3D11_COMPARISON_GREATER, D3D11_CPU_ACCESS_WRITE,
                D3D11_CULL_NONE, D3D11_DEFAULT_STENCIL_READ_MASK, D3D11_DEFAULT_STENCIL_WRITE_MASK,
                D3D11_DEPTH_STENCIL_DESC, D3D11_DEPTH_STENCILOP_DESC, D3D11_DEPTH_WRITE_MASK,
                D3D11_DEPTH_WRITE_MASK_ALL, D3D11_DEPTH_WRITE_MASK_ZERO, D3D11_FILL_SOLID,
                D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FLOAT32_MAX, D3D11_MAP_WRITE_DISCARD,
                D3D11_RASTERIZER_DESC, D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, D3D11_SAMPLER_DESC,
                D3D11_STENCIL_OP_KEEP, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT, ID3D11BlendState,
                ID3D11Buffer, ID3D11DepthStencilState, ID3D11DepthStencilView, ID3D11Device,
                ID3D11DeviceContext, ID3D11DeviceContext1, ID3D11PixelShader,
                ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
                ID3D11Texture2D, ID3D11VertexShader, ID3DUserDefinedAnnotation,
            },
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget,
                IDCompositionVisual,
            },
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT,
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_D16_UNORM, DXGI_FORMAT_D32_FLOAT,
                    DXGI_SAMPLE_DESC,
                },
                DXGI_ADAPTER_FLAG_REMOTE, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_PRESENT,
                DXGI_PRESENT_PARAMETERS, DXGI_SCALING_NONE, DXGI_SCALING_STRETCH,
                DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter1, IDXGIDevice, IDXGIFactory6,
                IDXGISwapChain1,
            },
        },
    },
    core::{HSTRING, Interface},
};

use crate::FontRenderingParams;
use crate::directx_atlas::DirectXAtlas;
use crate::directx_devices::{DirectXDevices, try_to_recover_from_device_lost};
use crate::directx_renderer::shader_resources::{ShaderModule, ShaderStage, shader_bytes};

mod damage;
use damage::{Damage, History};

const RENDER_TARGET_FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
// Termior: GPUI uses constant, discrete layers rather than a 3D projection.
// At this limit adjacent layers are still almost two D16 units apart, even
// for the non-quad batch after the last quad. Use D32 for denser scenes.
const MAX_D16_QUADS: usize = (1 << 15) - 1;
const MAX_INSTANCE_BUFFER_SIZE: usize = 256 * 1024 * 1024;

/// Renders GPUI scenes into a window using Direct3D 11.
pub struct D3D11Renderer {
    hwnd: HWND,
    atlas: Arc<DirectXAtlas>,
    devices: Option<DirectXRendererDevices>,
    resources: Option<DirectXResources>,
    globals: DirectXGlobalElements,
    pipelines: DirectXRenderPipelines,
    direct_composition: Option<DirectComposition>,
    font_rendering_params: FontRenderingParams,
    invalidate_devices: Arc<AtomicBool>,

    width: u32,
    height: u32,

    history: Option<Box<History>>,

    /// Whether we want to skip drawing due to device lost events.
    ///
    /// In that case we want to discard the first frame that we draw as we got reset in the middle of a frame
    /// meaning we lost all the allocated gpu textures and scene resources.
    skip_draws: bool,
}

/// Direct3D objects
#[derive(Clone)]
pub(crate) struct DirectXRendererDevices {
    mode: RenderMode,
    pub(crate) adapter: IDXGIAdapter1,
    pub(crate) dxgi_factory: IDXGIFactory6,
    pub(crate) device: ID3D11Device,
    pub(crate) device_context: ID3D11DeviceContext,
    device_context1: Option<ID3D11DeviceContext1>,
    dxgi_device: Option<IDXGIDevice>,
    annotation: Option<ID3DUserDefinedAnnotation>,
}

/// Discrete adapters keep depth rejection. On shared-memory adapters
/// the full-window depth texture competes directly with application RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderMode {
    Hardware,
    Incremental,
    IncrementalDepth,
    Legacy,
}

impl RenderMode {
    fn select(flags: u32, name: &str, unified_memory: bool, preference: Option<&str>) -> Self {
        match preference {
            Some("incremental") => return Self::Incremental,
            Some("incremental-depth") => return Self::IncrementalDepth,
            Some("depth") => return Self::Legacy,
            Some("full") => return Self::Hardware,
            _ => {}
        }
        let virtual_flags = (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32;
        let name = name.to_ascii_lowercase();
        if unified_memory
            || flags & virtual_flags != 0
            || [
                "vmware svga",
                "virtualbox",
                "parallels display",
                "virtio",
                "microsoft hyper-v video",
                "microsoft remote display",
            ]
            .iter()
            .any(|marker| name.contains(marker))
        {
            Self::Incremental
        } else {
            Self::Hardware
        }
    }

    fn buffer_count(self) -> u32 {
        if self == Self::Legacy { 3 } else { 2 }
    }
}

struct DirectXResources {
    // Direct3D rendering objects
    swap_chain: IDXGISwapChain1,
    render_target: Option<ID3D11Texture2D>,
    render_target_view: Option<ID3D11RenderTargetView>,
    depth_stencil_texture: Option<ID3D11Texture2D>,
    depth_stencil_view: Option<ID3D11DepthStencilView>,

    // Cached viewport
    viewport: D3D11_VIEWPORT,
}

struct DirectXRenderPipelines {
    shadow_pipeline: LazyPipeline<Shadow>,
    quad_pipeline: PipelineState<Quad>,
    opaque_quad_pipeline: OpaqueQuadPipeline,
    path_tile_pipeline: PipelineState<PathTile>,
    path_curves: StructuredBuffer<PathCurve>,
    path_paints: StructuredBuffer<PathPaint>,
    underline_pipeline: LazyPipeline<Underline>,
    mono_sprites: LazyPipeline<MonochromeSprite>,
    subpixel_sprites: LazyPipeline<SubpixelSprite>,
    poly_sprites: LazyPipeline<PolychromeSprite>,
}

struct DirectXGlobalElements {
    global_params_buffer: Option<ID3D11Buffer>,
    batch_params_buffer: Option<ID3D11Buffer>,
    sampler: Option<ID3D11SamplerState>,
}

struct Annotation<'a>(&'a ID3DUserDefinedAnnotation);

impl<'a> Annotation<'a> {
    fn new(annotation: &'a ID3DUserDefinedAnnotation, label: HSTRING) -> Self {
        unsafe { annotation.BeginEvent(&label) };
        Self(annotation)
    }
}

impl Drop for Annotation<'_> {
    fn drop(&mut self) {
        unsafe { self.0.EndEvent() };
    }
}

struct DirectComposition {
    comp_device: IDCompositionDevice,
    comp_target: IDCompositionTarget,
    comp_visual: IDCompositionVisual,
}

// Query the actual memory architecture instead of guessing from the
// vendor or the advertised VRAM size. An older runtime may reject OPTIONS2.
fn unified_memory(device: &ID3D11Device) -> bool {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_FEATURE_D3D11_OPTIONS2, D3D11_FEATURE_DATA_D3D11_OPTIONS2,
    };
    let mut options = D3D11_FEATURE_DATA_D3D11_OPTIONS2::default();
    // SAFETY: the feature selector, output type and byte count match.
    let result = unsafe {
        device.CheckFeatureSupport(
            D3D11_FEATURE_D3D11_OPTIONS2,
            std::ptr::from_mut(&mut options).cast(),
            size_of_val(&options) as u32,
        )
    };
    result.is_ok() && options.UnifiedMemoryArchitecture.as_bool()
}

impl DirectXRendererDevices {
    pub(crate) fn new(
        directx_devices: &DirectXDevices,
        disable_direct_composition: bool,
    ) -> Result<Self> {
        let DirectXDevices {
            adapter,
            dxgi_factory,
            device,
            device_context,
        } = directx_devices;
        let dxgi_device = if disable_direct_composition {
            None
        } else {
            Some(device.cast().context("Creating DXGI device")?)
        };
        let annotation = device_context.cast().ok();
        let device_context1 = device_context.cast().ok();

        let desc = unsafe { adapter.GetDesc1() }.unwrap_or_default();
        let mode = RenderMode::select(
            desc.Flags,
            &String::from_utf16_lossy(&desc.Description),
            device_context1.is_some() && unified_memory(device),
            std::env::var("TERMIOR_D3D11_MODE").ok().as_deref(),
        );
        log::info!("D3D11 {mode:?}, {} swap buffers", mode.buffer_count());
        Ok(Self {
            mode,
            adapter: adapter.clone(),
            dxgi_factory: dxgi_factory.clone(),
            device: device.clone(),
            device_context: device_context.clone(),
            device_context1,
            dxgi_device,
            annotation,
        })
    }
}

impl D3D11Renderer {
    pub(crate) fn new(
        hwnd: HWND,
        directx_devices: &DirectXDevices,
        disable_direct_composition: bool,
        font_rendering_params: FontRenderingParams,
        invalidate_devices: Arc<AtomicBool>,
    ) -> Result<Self> {
        if disable_direct_composition {
            log::info!("Direct Composition is disabled.");
        }

        let devices = DirectXRendererDevices::new(directx_devices, disable_direct_composition)
            .context("Creating DirectX devices")?;
        let atlas = Arc::new(DirectXAtlas::new(&devices.device, &devices.device_context));

        let globals = DirectXGlobalElements::new(&devices.device)
            .context("Creating DirectX global elements")?;
        let pipelines = DirectXRenderPipelines::new(&devices.device)
            .context("Creating DirectX render pipelines")?;

        let direct_composition = if disable_direct_composition {
            None
        } else {
            let composition = DirectComposition::new(devices.dxgi_device.as_ref().unwrap(), hwnd)
                .context("Creating DirectComposition")?;
            Some(composition)
        };

        Ok(Self {
            hwnd,
            atlas,
            devices: Some(devices),
            resources: None,
            globals,
            pipelines,
            direct_composition,
            font_rendering_params,
            invalidate_devices,
            width: 1,
            height: 1,
            skip_draws: false,
            history: None,
        })
    }

    /// Returns the atlas used to store sprites for this renderer.
    pub fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.atlas.clone()
    }

    // GPUI constructs the renderer during window creation, before it knows
    // the final DPI and client size. Fold all initial WM_SIZE messages into
    // the first allocation. Subsequent resize, recovery and offscreen draws
    // still go through the same resource factory.
    fn ensure_targets(&mut self) -> Result<()> {
        if self.resources.is_some() {
            return Ok(());
        }
        log::debug!("First D3D11 target {}x{}", self.width, self.height);
        let resources = DirectXResources::new(
            self.devices.as_ref().context("devices missing")?,
            self.width,
            self.height,
            self.hwnd,
            self.direct_composition.is_none(),
        )
        .context("Creating DirectX resources")?;
        if let Some(composition) = &self.direct_composition {
            composition
                .set_swap_chain(&resources.swap_chain)
                .context("Setting swap chain for DirectComposition")?;
        }
        self.resources = Some(resources);
        Ok(())
    }

    fn pre_draw(
        &self,
        quads: &[Quad],
        clear_color: &[f32; 4],
        depth_scale: f32,
        dirty: Option<RECT>,
    ) -> Result<usize> {
        let resources = self.resources.as_ref().expect("resources missing");
        let device_context = &self
            .devices
            .as_ref()
            .expect("devices missing")
            .device_context;
        let FontRenderingParams {
            gamma_ratios,
            grayscale_enhanced_contrast,
            subpixel_enhanced_contrast,
            is_bgr,
        } = self.font_rendering_params;
        update_buffer(
            device_context,
            self.globals.global_params_buffer.as_ref().unwrap(),
            &[GlobalParams {
                gamma_ratios,
                viewport_size: [resources.viewport.Width, resources.viewport.Height],
                grayscale_enhanced_contrast,
                subpixel_enhanced_contrast,
                is_bgr: is_bgr as u32,
                depth_scale,
                _pad: [0; 2],
            }],
        )?;
        // Termior: clear to the frontmost full background's actual color
        // and depth. This also occludes earlier non-quad primitives without
        // rebasing the shader indices or changing the sprite depth cursor.
        let viewport = &resources.viewport;
        let (skip, color, depth) = match opaque_cover(quads, viewport.Width, viewport.Height) {
            Some((index, color)) => (
                index + 1,
                [color.r, color.g, color.b, color.a],
                quad_depth(index as u32, depth_scale),
            ),
            None => (0, *clear_color, 0.0),
        };
        unsafe {
            let target = resources
                .render_target_view
                .as_ref()
                .context("missing render target view")?;
            // Present1 requires every dirty pixel to be current and no
            // writes outside it, even when rotating through stale buffers.
            let clip = dirty.unwrap_or(RECT {
                left: 0,
                top: 0,
                right: self.width as i32,
                bottom: self.height as i32,
            });
            device_context.RSSetScissorRects(Some(slice::from_ref(&clip)));
            if dirty.is_some() {
                let context = self
                    .devices
                    .as_ref()
                    .and_then(|d| d.device_context1.as_ref())
                    .context("partial clear unavailable")?;
                context.ClearView(target, &color, Some(slice::from_ref(&clip)));
            } else {
                device_context.ClearRenderTargetView(target, &color);
            }
            if let Some(view) = &resources.depth_stencil_view {
                device_context.ClearDepthStencilView(view, D3D11_CLEAR_DEPTH.0, depth, 0);
            }
            device_context.OMSetRenderTargets(
                Some(slice::from_ref(&resources.render_target_view)),
                resources.depth_stencil_view.as_ref(),
            );
            device_context.RSSetViewports(Some(slice::from_ref(&resources.viewport)));
            device_context
                .VSSetConstantBuffers(0, Some(slice::from_ref(&self.globals.global_params_buffer)));
            device_context
                .VSSetConstantBuffers(1, Some(slice::from_ref(&self.globals.batch_params_buffer)));
            device_context
                .PSSetConstantBuffers(0, Some(slice::from_ref(&self.globals.global_params_buffer)));
        }
        Ok(skip)
    }

    fn discard_depth_buffer(&self) -> Option<()> {
        let context1 = self.devices.as_ref()?.device_context1.as_ref()?;
        let depth_stencil_view = self.resources.as_ref()?.depth_stencil_view.as_ref()?;
        unsafe { context1.DiscardView(depth_stencil_view) };
        Some(())
    }

    fn present(&self, dirty: Option<RECT>) -> windows::core::HRESULT {
        let chain = &self
            .resources
            .as_ref()
            .expect("resources missing")
            .swap_chain;
        unsafe {
            if let Some(mut rect) = dirty {
                chain.Present1(
                    0,
                    DXGI_PRESENT(0),
                    &DXGI_PRESENT_PARAMETERS {
                        DirtyRectsCount: 1,
                        pDirtyRects: &mut rect,
                        ..Default::default()
                    },
                )
            } else {
                chain.Present(0, DXGI_PRESENT(0))
            }
        }
    }

    pub(crate) fn handle_device_lost(&mut self, directx_devices: &DirectXDevices) -> Result<()> {
        try_to_recover_from_device_lost(|| {
            self.handle_device_lost_impl(directx_devices)
                .context("D3D11Renderer handling device lost")
        })
    }

    fn handle_device_lost_impl(&mut self, directx_devices: &DirectXDevices) -> Result<()> {
        self.history = None;
        let disable_direct_composition = self.direct_composition.is_none();

        unsafe {
            #[cfg(debug_assertions)]
            if let Some(devices) = &self.devices {
                report_live_objects(&devices.device)
                    .context("Failed to report live objects after device lost")
                    .log_err();
            }

            self.resources.take();
            if let Some(devices) = &self.devices {
                devices.device_context.OMSetRenderTargets(None, None);
                devices.device_context.ClearState();
                devices.device_context.Flush();
                #[cfg(debug_assertions)]
                report_live_objects(&devices.device)
                    .context("Failed to report live objects after device lost")
                    .log_err();
            }

            self.direct_composition.take();
            self.devices.take();
        }

        let devices = DirectXRendererDevices::new(directx_devices, disable_direct_composition)
            .context("Recreating DirectX devices")?;
        let resources = DirectXResources::new(
            &devices,
            self.width,
            self.height,
            self.hwnd,
            disable_direct_composition,
        )
        .context("Creating DirectX resources")?;
        let globals = DirectXGlobalElements::new(&devices.device)
            .context("Creating DirectXGlobalElements")?;
        let pipelines = DirectXRenderPipelines::new(&devices.device)
            .context("Creating DirectXRenderPipelines")?;

        let direct_composition = if disable_direct_composition {
            None
        } else {
            let composition =
                DirectComposition::new(devices.dxgi_device.as_ref().unwrap(), self.hwnd)?;
            composition.set_swap_chain(&resources.swap_chain)?;
            Some(composition)
        };

        self.atlas
            .handle_device_lost(&devices.device, &devices.device_context);

        unsafe {
            devices.device_context.OMSetRenderTargets(
                Some(slice::from_ref(&resources.render_target_view)),
                resources.depth_stencil_view.as_ref(),
            );
        }
        self.devices = Some(devices);
        self.resources = Some(resources);
        self.globals = globals;
        self.pipelines = pipelines;
        self.direct_composition = direct_composition;
        self.skip_draws = true;
        Ok(())
    }

    /// Renders and presents a scene unless drawing is paused after device recovery.
    pub fn draw(
        &mut self,
        scene: &Scene,
        background_appearance: WindowBackgroundAppearance,
    ) -> Result<()> {
        let probe = super::FRAME_PROBE.get();
        let result = self.draw_inner(scene, background_appearance);
        if let Some(callback) = probe {
            callback(matches!(&result, Ok(true)));
        }
        result.map(|_| ())
    }

    fn draw_inner(
        &mut self,
        scene: &Scene,
        background_appearance: WindowBackgroundAppearance,
    ) -> Result<bool> {
        if self.skip_draws {
            // The forced re-render recreates textures after device loss.
            return Ok(false);
        }
        let damage = self.damage(scene, background_appearance);
        log::trace!("D3D11 frame {damage:?}");
        let dirty = match damage {
            Damage::Unchanged => return Ok(false),
            Damage::Full => None,
            Damage::Region(rect) => Some(rect),
        };
        // Only a successful Present establishes a reusable frame. In
        // particular, don't reuse the scene after occlusion or device loss.
        self.render(scene, background_appearance, dirty)
            .inspect_err(|_| self.history = None)?;
        let mut status = self.present(dirty);
        if status.0 != 0 {
            self.history = None;
        }
        if status.is_err() && dirty.is_some() {
            log::warn!("Present1 failed ({status:?}), disabling partial updates");
            if let Some(devices) = &mut self.devices {
                devices.mode = RenderMode::Hardware;
            }
            self.render(scene, background_appearance, None)?;
            status = self.present(None);
        }
        status.ok().context("Presenting swap chain failed")?;
        Ok(status.0 == 0)
    }

    fn damage(&mut self, scene: &Scene, background: WindowBackgroundAppearance) -> Damage {
        if !self.devices.as_ref().is_some_and(|d| {
            matches!(
                d.mode,
                RenderMode::Incremental | RenderMode::IncrementalDepth
            ) && d.device_context1.is_some()
        }) {
            return Damage::Full;
        }
        if self.atlas.take_changed() {
            log::trace!("D3D11 atlas invalidation");
            self.history = None;
        }
        History::update(
            &mut self.history,
            scene,
            background,
            self.width,
            self.height,
        )
    }

    /// Clear the render target for `background_appearance` and encode every
    /// primitive batch of `scene` into it, without presenting. Shared by
    /// [`draw`](Self::draw) (which then presents) and
    /// [`render_to_image`](Self::render_to_image) (which reads the target back
    /// instead), so the two cannot drift.
    fn render(
        &mut self,
        scene: &Scene,
        background_appearance: WindowBackgroundAppearance,
        dirty: Option<RECT>,
    ) -> Result<()> {
        self.ensure_targets()?;
        // Use the actual target, including during recovery or after a
        // failed Present1 when the renderer retries with a full frame.
        let depth = self
            .resources
            .as_ref()
            .is_some_and(|r| r.depth_stencil_view.is_some());
        if depth && scene.quads.len() > MAX_D16_QUADS {
            let resources = self.resources.as_mut().context("resources missing")?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe {
                resources
                    .depth_stencil_texture
                    .as_ref()
                    .context("depth texture missing")?
                    .GetDesc(&mut desc)
            };
            if desc.Format != DXGI_FORMAT_D32_FLOAT {
                let device = &self.devices.as_ref().context("devices missing")?.device;
                let (texture, view) = create_depth_stencil_texture_and_view(
                    device,
                    desc.Width,
                    desc.Height,
                    DXGI_FORMAT_D32_FLOAT,
                )?;
                resources.depth_stencil_texture = Some(texture);
                resources.depth_stencil_view = view;
            }
        }
        let depth_scale = if depth {
            quad_depth_scale(scene.quads.len())
        } else {
            0.0
        };
        let skip = self.pre_draw(
            &scene.quads,
            &match background_appearance {
                WindowBackgroundAppearance::Opaque => [1.0f32; 4],
                _ => [0.0f32; 4],
            },
            depth_scale,
            dirty,
        )?;
        self.upload_scene_buffers(scene)?;

        let annotation = self
            .devices
            .as_ref()
            .and_then(|devices| devices.annotation.clone())
            .filter(|annotation| unsafe { annotation.GetStatus().as_bool() });

        if depth && skip < scene.quads.len() {
            let _annotation = annotation.as_ref().map(|annotation| {
                Annotation::new(
                    annotation,
                    HSTRING::from(format!("opaque quads ({})", scene.quads.len())),
                )
            });
            self.draw_opaque_quads(skip..scene.quads.len())?;
        }

        // pre_draw has already set the full depth range. Consecutive sprite
        // and path batches often share a layer and can reuse the viewport.
        let mut fixed_depth = false;
        let mut quad_cursor: u32 = 0;
        let mut path_tile_cursor = 0;
        for batch in scene.batches() {
            let _annotation = annotation
                .as_ref()
                .map(|annotation| Annotation::new(annotation, HSTRING::from(batch.label())));

            // Quad shaders assign each quad its own depth.
            // In every other batch type, the depth is fixed to the position of the quad cursor.
            let fixed = !matches!(&batch, PrimitiveBatch::Quads(_));
            // A clear that replaces a full-window quad also covers all
            // preceding non-quad primitives. Preserve the path tile offsets.
            if fixed && (quad_cursor as usize) < skip {
                if let PrimitiveBatch::Paths(range) = batch {
                    path_tile_cursor += scene.paths[range]
                        .iter()
                        .map(PaintedPath::tile_count)
                        .sum::<usize>();
                }
                continue;
            }
            if depth && fixed != fixed_depth {
                if fixed {
                    let depth = quad_depth(quad_cursor, depth_scale);
                    self.set_viewport_depth_range(depth, depth)?;
                } else {
                    self.set_viewport_depth_range(0.0, 1.0)?;
                }
                fixed_depth = fixed;
            }

            match batch {
                PrimitiveBatch::Shadows(range) => self.draw_shadows(range.start, range.len()),
                PrimitiveBatch::Quads(range) => {
                    quad_cursor = range.end as u32;
                    let start = range.start.max(skip);
                    if depth {
                        self.draw_quads(start, range.end.saturating_sub(start))
                    } else {
                        self.draw_ordered_quads(&scene.quads, start..range.end)
                    }
                }
                PrimitiveBatch::Paths(range) => {
                    let tiles_start = path_tile_cursor;
                    path_tile_cursor += scene.paths[range]
                        .iter()
                        .map(PaintedPath::tile_count)
                        .sum::<usize>();
                    self.draw_paths(tiles_start..path_tile_cursor)
                }
                PrimitiveBatch::Underlines(range) => self.draw_underlines(range.start, range.len()),
                PrimitiveBatch::MonochromeSprites { texture_id, range } => {
                    self.draw_monochrome_sprites(texture_id, range.start, range.len())
                }
                PrimitiveBatch::SubpixelSprites { texture_id, range } => {
                    self.draw_subpixel_sprites(texture_id, range.start, range.len())
                }
                PrimitiveBatch::PolychromeSprites { texture_id, range } => {
                    self.draw_polychrome_sprites(texture_id, range.start, range.len())
                }
                PrimitiveBatch::Surfaces(range) => self.draw_surfaces(&scene.surfaces[range]),
                // Native views are only composited on macOS.
                PrimitiveBatch::NativeViews(_) => Ok(()),
            }
            .with_context(|| {
                format!(
                    "scene too large:\
                    {} paths, {} shadows, {} quads, {} underlines, {} mono, {} subpixel, {} poly, {} surfaces",
                    scene.paths.len(),
                    scene.shadows.len(),
                    scene.quads.len(),
                    scene.underlines.len(),
                    scene.monochrome_sprites.len(),
                    scene.subpixel_sprites.len(),
                    scene.polychrome_sprites.len(),
                    scene.surfaces.len(),
                )
            })?;
        }
        self.discard_depth_buffer();
        Ok(())
    }

    /// Render `scene` to an offscreen CPU image **without presenting** so
    /// the window need never be shown or visible (the macOS headless path
    /// goes through MetalRenderer; this is the Windows analogue). Draws into
    /// the existing render target, copies it into a `D3D11_USAGE_STAGING`
    /// texture, maps it, and converts BGRA to RGBA.
    #[cfg(feature = "test-support")]
    pub fn render_to_image(
        &mut self,
        scene: &Scene,
        background_appearance: WindowBackgroundAppearance,
    ) -> Result<image::RgbaImage> {
        // A pending device-lost recovery (`skip_draws`) leaves the atlas holding
        // tile references from the previous device; drawing before the forced
        // re-render rebuilds them panics in `DirectXAtlasTextures::texture`.
        anyhow::ensure!(
            !self.skip_draws,
            "render_to_image unavailable while recovering from a lost device"
        );
        self.history = None;
        self.render(scene, background_appearance, None)?;
        let (width, height, pixels) = self.readback()?;
        image::RgbaImage::from_raw(width, height, pixels)
            .context("Failed to build RgbaImage from staging readback")
    }

    #[cfg(any(test, feature = "test-support"))]
    fn readback(&self) -> Result<(u32, u32, Vec<u8>)> {
        let devices = self.devices.as_ref().context("devices missing")?;
        let device = &devices.device;
        let context = &devices.device_context;
        let resources = self.resources.as_ref().context("resources missing")?;
        let render_target = resources
            .render_target
            .as_ref()
            .context("render target missing")?;

        // A CPU-readable copy of the render target.
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { render_target.GetDesc(&mut desc) };
        let width = desc.Width;
        let height = desc.Height;
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            MipLevels: 1,
            ArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..desc
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging))? };
        let staging = staging.context("creating staging texture")?;
        unsafe { context.CopyResource(&staging, render_target) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))? };
        let row_bytes = (width as usize) * 4;
        let mut pixels = vec![0u8; row_bytes * height as usize];
        // SAFETY: `Map` succeeded, so `pData` points at `RowPitch * height`
        // readable bytes for as long as the mapping is held, and `RowPitch >=
        // row_bytes` (it only ever adds trailing padding). `pixels` is sized
        // `row_bytes * height`, so every copy stays in bounds on both sides,
        // and the regions cannot overlap (`pixels` is a fresh allocation).
        unsafe {
            let src = mapped.pData as *const u8;
            for row in 0..height as usize {
                let s = src.add(row * mapped.RowPitch as usize);
                let d = pixels.as_mut_ptr().add(row * row_bytes);
                std::ptr::copy_nonoverlapping(s, d, row_bytes);
            }
            context.Unmap(&staging, 0);
        }
        // The render target is BGRA; image::RgbaImage expects RGBA.
        for px in pixels.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        Ok((width, height, pixels))
    }

    fn set_viewport_depth_range(&self, minimum_depth: f32, maximum_depth: f32) -> Result<()> {
        let devices = self.devices.as_ref().context("devices missing")?;
        let resources = self.resources.as_ref().context("resources missing")?;
        // Equal endpoints collapse every shader depth to the same value.
        let viewport = D3D11_VIEWPORT {
            MinDepth: minimum_depth,
            MaxDepth: maximum_depth,
            ..resources.viewport
        };
        unsafe {
            devices
                .device_context
                .RSSetViewports(Some(slice::from_ref(&viewport)))
        };
        Ok(())
    }

    fn draw_opaque_quads(&self, quads: std::ops::Range<usize>) -> Result<()> {
        let devices = self.devices.as_ref().context("devices missing")?;
        self.pipelines.opaque_quad_pipeline.draw(
            &devices.device_context,
            &self.pipelines.quad_pipeline,
            self.globals
                .batch_params_buffer
                .as_ref()
                .context("batch params buffer missing")?,
            quads.start as u32..quads.end as u32,
            self.resources
                .as_ref()
                .is_some_and(|r| r.depth_stencil_view.is_some()),
        )
    }

    // Preserve GPUI paint order across sprites, paths and translucent
    // fills. Simple opaque runs still use the tiny unblended shader,
    // instead of shading entire backgrounds through the border shader.
    fn draw_ordered_quads(&mut self, quads: &[Quad], range: Range<usize>) -> Result<()> {
        let mut start = range.start;
        // Bound draw calls even for huge alternating selections. Without
        // a depth buffer quad_vertex can also paint opaque instances.
        let mut runs = 0;
        while start < range.end {
            if runs == 8 {
                return self.draw_quads(start, range.end - start);
            }
            runs += 1;
            let opaque = is_opaque_rectangle(&quads[start]);
            let mut end = start + 1;
            while end < range.end && is_opaque_rectangle(&quads[end]) == opaque {
                end += 1;
            }
            if opaque {
                self.draw_opaque_quads(start..end)?;
            } else {
                self.draw_quads(start, end - start)?;
            }
            start = end;
        }
        Ok(())
    }

    /// Resizes the render target, requesting device recovery if the resize fails.
    pub fn resize(&mut self, new_size: Size<DevicePixels>) {
        if let Err(error) = self.try_resize(new_size) {
            log::error!("Failed to resize renderer, invalidating devices: {error}");
            // The vsync thread must recreate the devices because the window lost its render target.
            self.invalidate_devices.store(true, Ordering::Release);
        }
    }

    fn try_resize(&mut self, new_size: Size<DevicePixels>) -> Result<()> {
        let width = new_size.width.0.max(1) as u32;
        let height = new_size.height.0.max(1) as u32;
        if self.width == width && self.height == height {
            return Ok(());
        }
        self.history = None;
        self.width = width;
        self.height = height;
        if self.resources.is_none() {
            return Ok(());
        }

        // Clear the render target before resizing
        let devices = self.devices.as_ref().context("devices missing")?;
        unsafe { devices.device_context.OMSetRenderTargets(None, None) };
        let resources = self.resources.as_mut().context("resources missing")?;
        resources.render_target.take();
        resources.render_target_view.take();
        resources.depth_stencil_view.take();
        resources.depth_stencil_texture.take();

        // Resizing the swap chain requires a call to the underlying DXGI adapter, which can return the device removed error.
        // The app might have moved to a monitor that's attached to a different graphics device.
        // When a graphics device is removed or reset, the desktop resolution often changes, resulting in a window size change.
        // But here we just return the error, because we are handling device lost scenarios elsewhere.
        unsafe {
            resources
                .swap_chain
                .ResizeBuffers(
                    devices.mode.buffer_count(),
                    width,
                    height,
                    RENDER_TARGET_FORMAT,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .context("Failed to resize swap chain")?;
        }

        resources.recreate_resources(devices, width, height)?;

        unsafe {
            devices.device_context.OMSetRenderTargets(
                Some(slice::from_ref(&resources.render_target_view)),
                resources.depth_stencil_view.as_ref(),
            );
        }

        Ok(())
    }

    fn upload_scene_buffers(&mut self, scene: &Scene) -> Result<()> {
        let devices = self.devices.as_ref().context("devices missing")?;

        if !scene.shadows.is_empty() {
            self.pipelines.shadow_pipeline.update_buffer(
                &devices.device,
                &devices.device_context,
                &scene.shadows,
            )?;
        }

        if !scene.quads.is_empty() {
            self.pipelines.quad_pipeline.update_buffer(
                &devices.device,
                &devices.device_context,
                &scene.quads,
            )?;
        }

        if !scene.paths.is_empty() {
            // Reuse the data already prepared for the damage comparison.
            let packed;
            let paths = if let Some(history) = &self.history {
                &history.paths
            } else {
                packed = damage::PathData::new(scene);
                &packed
            };

            self.pipelines.path_tile_pipeline.update_buffer(
                &devices.device,
                &devices.device_context,
                &paths.tiles,
            )?;
            self.pipelines.path_curves.write(
                &devices.device,
                &devices.device_context,
                &paths.curves,
            )?;
            self.pipelines.path_paints.write(
                &devices.device,
                &devices.device_context,
                &paths.paints,
            )?;
            let buffers = [
                self.pipelines.path_curves.view.clone(),
                self.pipelines.path_paints.view.clone(),
            ];
            unsafe {
                devices
                    .device_context
                    .VSSetShaderResources(2, Some(&buffers));
                devices
                    .device_context
                    .PSSetShaderResources(2, Some(&buffers));
            }
        }

        if !scene.underlines.is_empty() {
            self.pipelines.underline_pipeline.update_buffer(
                &devices.device,
                &devices.device_context,
                &scene.underlines,
            )?;
        }

        if !scene.monochrome_sprites.is_empty() {
            self.pipelines.mono_sprites.update_buffer(
                &devices.device,
                &devices.device_context,
                &scene.monochrome_sprites,
            )?;
        }

        if !scene.subpixel_sprites.is_empty() {
            self.pipelines.subpixel_sprites.update_buffer(
                &devices.device,
                &devices.device_context,
                &scene.subpixel_sprites,
            )?;
        }

        if !scene.polychrome_sprites.is_empty() {
            self.pipelines.poly_sprites.update_buffer(
                &devices.device,
                &devices.device_context,
                &scene.polychrome_sprites,
            )?;
        }

        Ok(())
    }

    fn draw_shadows(&mut self, start: usize, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let devices = self.devices.as_ref().context("devices missing")?;
        self.pipelines.shadow_pipeline.ready()?.draw_range(
            &devices.device_context,
            self.globals
                .batch_params_buffer
                .as_ref()
                .context("batch params buffer missing")?,
            start as u32,
            len as u32,
        )
    }

    fn draw_quads(&mut self, start: usize, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let devices = self.devices.as_ref().context("devices missing")?;
        self.pipelines.quad_pipeline.draw_range(
            &devices.device_context,
            self.globals
                .batch_params_buffer
                .as_ref()
                .context("batch params buffer missing")?,
            start as u32,
            len as u32,
        )
    }

    fn draw_paths(&mut self, tile_range: Range<usize>) -> Result<()> {
        if tile_range.is_empty() {
            return Ok(());
        }
        let devices = self.devices.as_ref().context("devices missing")?;
        self.pipelines.path_tile_pipeline.draw_range(
            &devices.device_context,
            self.globals
                .batch_params_buffer
                .as_ref()
                .context("batch params buffer missing")?,
            tile_range.start as u32,
            tile_range.len() as u32,
        )
    }

    fn draw_underlines(&mut self, start: usize, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let devices = self.devices.as_ref().context("devices missing")?;
        self.pipelines.underline_pipeline.ready()?.draw_range(
            &devices.device_context,
            self.globals
                .batch_params_buffer
                .as_ref()
                .context("batch params buffer missing")?,
            start as u32,
            len as u32,
        )
    }

    fn draw_monochrome_sprites(
        &mut self,
        texture_id: AtlasTextureId,
        start: usize,
        len: usize,
    ) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let devices = self.devices.as_ref().context("devices missing")?;
        let Some(texture_view) = self.atlas.get_texture_view(texture_id) else {
            return Ok(());
        };
        self.pipelines
            .mono_sprites
            .ready()?
            .draw_range_with_texture(
                &devices.device_context,
                &texture_view,
                self.globals
                    .batch_params_buffer
                    .as_ref()
                    .context("batch params buffer missing")?,
                slice::from_ref(&self.globals.sampler),
                start as u32,
                len as u32,
            )
    }

    fn draw_subpixel_sprites(
        &mut self,
        texture_id: AtlasTextureId,
        start: usize,
        len: usize,
    ) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let devices = self.devices.as_ref().context("devices missing")?;
        let Some(texture_view) = self.atlas.get_texture_view(texture_id) else {
            return Ok(());
        };
        self.pipelines
            .subpixel_sprites
            .ready()?
            .draw_range_with_texture(
                &devices.device_context,
                &texture_view,
                self.globals
                    .batch_params_buffer
                    .as_ref()
                    .context("batch params buffer missing")?,
                slice::from_ref(&self.globals.sampler),
                start as u32,
                len as u32,
            )
    }

    fn draw_polychrome_sprites(
        &mut self,
        texture_id: AtlasTextureId,
        start: usize,
        len: usize,
    ) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        let devices = self.devices.as_ref().context("devices missing")?;
        let Some(texture_view) = self.atlas.get_texture_view(texture_id) else {
            return Ok(());
        };
        self.pipelines
            .poly_sprites
            .ready()?
            .draw_range_with_texture(
                &devices.device_context,
                &texture_view,
                self.globals
                    .batch_params_buffer
                    .as_ref()
                    .context("batch params buffer missing")?,
                slice::from_ref(&self.globals.sampler),
                start as u32,
                len as u32,
            )
    }

    fn draw_surfaces(&mut self, surfaces: &[PaintSurface]) -> Result<()> {
        if surfaces.is_empty() {
            return Ok(());
        }
        Ok(())
    }

    /// Returns the specifications of the GPU used by this renderer.
    pub fn gpu_specs(&self) -> Result<GpuSpecs> {
        let devices = self.devices.as_ref().context("devices missing")?;
        let desc = unsafe { devices.adapter.GetDesc1() }?;
        let is_software_emulated = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
        let device_name = String::from_utf16_lossy(&desc.Description)
            .trim_matches(char::from(0))
            .to_string();
        let driver_name = match desc.VendorId {
            0x10DE => "NVIDIA Corporation".to_string(),
            0x1002 => "AMD Corporation".to_string(),
            0x8086 => "Intel Corporation".to_string(),
            id => format!("Unknown Vendor (ID: {:#X})", id),
        };
        let driver_version = unsafe { devices.adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }
            .map(|version| {
                format!(
                    "{}.{}.{}.{}",
                    version >> 48,
                    (version >> 32) & 0xFFFF,
                    (version >> 16) & 0xFFFF,
                    version & 0xFFFF
                )
            })
            .context("Failed to get gpu driver info")
            .log_err()
            .unwrap_or("Unknown Driver".to_string());
        Ok(GpuSpecs {
            is_software_emulated,
            device_name,
            driver_name,
            driver_info: driver_version,
        })
    }

    /// Resumes drawing after the scene has been rebuilt with the recovered device.
    pub fn mark_drawable(&mut self) {
        self.skip_draws = false;
    }
}

impl DirectXResources {
    pub fn new(
        devices: &DirectXRendererDevices,
        width: u32,
        height: u32,
        hwnd: HWND,
        disable_direct_composition: bool,
    ) -> Result<Self> {
        let swap_chain = if disable_direct_composition {
            create_swap_chain(
                &devices.dxgi_factory,
                &devices.device,
                hwnd,
                width,
                height,
                devices.mode.buffer_count(),
            )?
        } else {
            create_swap_chain_for_composition(
                &devices.dxgi_factory,
                &devices.device,
                width,
                height,
                devices.mode.buffer_count(),
            )?
        };

        let (
            render_target,
            render_target_view,
            depth_stencil_texture,
            depth_stencil_view,
            viewport,
        ) = create_resources(devices, &swap_chain, width, height)?;
        set_rasterizer_state(&devices.device, &devices.device_context)?;

        Ok(Self {
            swap_chain,
            render_target: Some(render_target),
            render_target_view,
            depth_stencil_texture,
            depth_stencil_view,
            viewport,
        })
    }

    #[inline]
    fn recreate_resources(
        &mut self,
        devices: &DirectXRendererDevices,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let (
            render_target,
            render_target_view,
            depth_stencil_texture,
            depth_stencil_view,
            viewport,
        ) = create_resources(devices, &self.swap_chain, width, height)?;
        self.render_target = Some(render_target);
        self.render_target_view = render_target_view;
        self.depth_stencil_texture = depth_stencil_texture;
        self.depth_stencil_view = depth_stencil_view;
        self.viewport = viewport;
        Ok(())
    }
}

impl DirectXRenderPipelines {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let shadow_pipeline = LazyPipeline::new("shadow_pipeline", ShaderModule::Shadow, 4);
        let quad_pipeline = PipelineState::new(
            device,
            "quad_pipeline",
            ShaderModule::Quad,
            64,
            create_blend_state(device)?,
        )?;
        let path_tile_pipeline = PipelineState::new(
            device,
            "path_tile_pipeline",
            ShaderModule::PathTile,
            64,
            create_blend_state(device)?,
        )?;
        let path_curves = StructuredBuffer::new(device, "path_curves", 256)?;
        let path_paints = StructuredBuffer::new(device, "path_paints", 64)?;
        let underline_pipeline =
            LazyPipeline::new("underline_pipeline", ShaderModule::Underline, 4);
        let mono_sprites = LazyPipeline::new("mono_sprites", ShaderModule::MonochromeSprite, 512);
        let subpixel_sprites =
            LazyPipeline::new("subpixel_sprites", ShaderModule::SubpixelSprite, 512);
        let poly_sprites = LazyPipeline::new("poly_sprites", ShaderModule::PolychromeSprite, 16);
        let opaque_quad_pipeline = OpaqueQuadPipeline::new(device)?;
        Ok(Self {
            shadow_pipeline,
            quad_pipeline,
            opaque_quad_pipeline,
            path_tile_pipeline,
            path_curves,
            path_paints,
            underline_pipeline,
            mono_sprites,
            subpixel_sprites,
            poly_sprites,
        })
    }
}

impl DirectComposition {
    pub fn new(dxgi_device: &IDXGIDevice, hwnd: HWND) -> Result<Self> {
        let comp_device = get_comp_device(dxgi_device)?;
        let comp_target = unsafe { comp_device.CreateTargetForHwnd(hwnd, false) }?;
        let comp_visual = unsafe { comp_device.CreateVisual() }?;

        Ok(Self {
            comp_device,
            comp_target,
            comp_visual,
        })
    }

    pub fn set_swap_chain(&self, swap_chain: &IDXGISwapChain1) -> Result<()> {
        unsafe {
            self.comp_visual.SetContent(swap_chain)?;
            self.comp_target.SetRoot(&self.comp_visual)?;
            self.comp_device.Commit()?;
        }
        Ok(())
    }
}

impl DirectXGlobalElements {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let global_params_buffer = create_constant_buffer::<GlobalParams>(device)?;
        let batch_params_buffer = create_constant_buffer::<BatchParams>(device)?;

        let sampler = unsafe {
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_ALWAYS,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: D3D11_FLOAT32_MAX,
            };
            let mut output = None;
            device.CreateSamplerState(&desc, Some(&mut output))?;
            output
        };

        Ok(Self {
            global_params_buffer,
            batch_params_buffer,
            sampler,
        })
    }
}

#[derive(Debug, Default)]
#[repr(C)]
struct GlobalParams {
    gamma_ratios: [f32; 4],
    viewport_size: [f32; 2],
    grayscale_enhanced_contrast: f32,
    subpixel_enhanced_contrast: f32,
    is_bgr: u32,
    depth_scale: f32,
    _pad: [u32; 2],
}

#[derive(Clone, Copy, Debug, Default)]
#[repr(C, align(16))]
struct BatchParams {
    start_index: u32,
    _padding: [u32; 3],
}

struct StructuredBuffer<T> {
    label: &'static str,
    buffer: ID3D11Buffer,
    capacity: usize,
    view: Option<ID3D11ShaderResourceView>,
    _marker: std::marker::PhantomData<T>,
}

impl<T> StructuredBuffer<T> {
    fn new(device: &ID3D11Device, label: &'static str, capacity: usize) -> Result<Self> {
        let buffer = create_buffer(device, std::mem::size_of::<T>(), capacity)?;
        let view = create_buffer_view(device, &buffer)?;
        Ok(StructuredBuffer {
            label,
            buffer,
            capacity,
            view,
            _marker: std::marker::PhantomData,
        })
    }

    fn write(
        &mut self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        data: &[T],
    ) -> Result<()> {
        self.ensure_capacity(device, data.len())?;
        update_buffer(device_context, &self.buffer, data)
    }

    fn ensure_capacity(&mut self, device: &ID3D11Device, len: usize) -> Result<()> {
        if self.capacity < len {
            let element_size = std::mem::size_of::<T>().max(1);
            let required_size = len.checked_mul(element_size);
            anyhow::ensure!(
                required_size.is_some_and(|size| size <= MAX_INSTANCE_BUFFER_SIZE),
                "{} buffer needs {len} elements of {element_size} bytes, above the maximum of {MAX_INSTANCE_BUFFER_SIZE} bytes",
                self.label
            );
            let new_capacity = len
                .next_power_of_two()
                .min(MAX_INSTANCE_BUFFER_SIZE / element_size);
            log::debug!(
                "Updating {} buffer size from {} to {}",
                self.label,
                self.capacity,
                new_capacity
            );
            let buffer = create_buffer(device, std::mem::size_of::<T>(), new_capacity)?;
            let view = create_buffer_view(device, &buffer)?;
            self.buffer = buffer;
            self.view = view;
            self.capacity = new_capacity;
        }
        Ok(())
    }
}

// The same window rarely uses all three sprite formats. Allocate the
// uncommon shaders, blend state and buffers only once there is data to draw.
// Device recovery constructs fresh slots, just like the eager pipelines.
struct LazyPipeline<T> {
    state: Option<PipelineState<T>>,
    label: &'static str,
    shader: ShaderModule,
    capacity: usize,
}

impl<T> LazyPipeline<T> {
    fn new(label: &'static str, shader: ShaderModule, capacity: usize) -> Self {
        Self {
            state: None,
            label,
            shader,
            capacity,
        }
    }

    fn update_buffer(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        data: &[T],
    ) -> Result<()> {
        let state = match &mut self.state {
            Some(state) => state,
            slot @ None => {
                let blend = if self.shader == ShaderModule::SubpixelSprite {
                    create_blend_state_for_subpixel_rendering(device)?
                } else {
                    create_blend_state(device)?
                };
                slot.insert(PipelineState::new(
                    device,
                    self.label,
                    self.shader,
                    self.capacity,
                    blend,
                )?)
            }
        };
        state.update_buffer(device, context, data)
    }

    fn ready(&self) -> Result<&PipelineState<T>> {
        self.state.as_ref().context(self.label)
    }
}

struct PipelineState<T> {
    vertex: ID3D11VertexShader,
    fragment: ID3D11PixelShader,
    instances: StructuredBuffer<T>,
    blend_state: ID3D11BlendState,
    depth_stencil_state: ID3D11DepthStencilState,
}

impl<T> PipelineState<T> {
    fn new(
        device: &ID3D11Device,
        label: &'static str,
        shader_module: ShaderModule,
        buffer_size: usize,
        blend_state: ID3D11BlendState,
    ) -> Result<Self> {
        let vertex =
            create_vertex_shader(device, shader_bytes(shader_module, ShaderStage::Vertex)?)?;
        let fragment =
            create_fragment_shader(device, shader_bytes(shader_module, ShaderStage::Fragment)?)?;

        Ok(PipelineState {
            vertex,
            fragment,
            instances: StructuredBuffer::new(device, label, buffer_size)?,
            blend_state,
            depth_stencil_state: create_depth_stencil_state(device, D3D11_DEPTH_WRITE_MASK_ZERO)?,
        })
    }

    fn update_buffer(
        &mut self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        data: &[T],
    ) -> Result<()> {
        self.instances.write(device, device_context, data)
    }

    fn draw_range(
        &self,
        device_context: &ID3D11DeviceContext,
        batch_params_buffer: &ID3D11Buffer,
        first_instance: u32,
        instance_count: u32,
    ) -> Result<()> {
        self.ensure_range(first_instance, instance_count)?;
        update_batch_start(device_context, batch_params_buffer, first_instance)?;
        set_pipeline_state(
            device_context,
            slice::from_ref(&self.instances.view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            &self.vertex,
            &self.fragment,
            &self.blend_state,
            &self.depth_stencil_state,
        );
        unsafe {
            device_context.DrawInstanced(4, instance_count, 0, 0);
        }
        Ok(())
    }

    fn draw_range_with_texture(
        &self,
        device_context: &ID3D11DeviceContext,
        texture: &[Option<ID3D11ShaderResourceView>],
        batch_params_buffer: &ID3D11Buffer,
        sampler: &[Option<ID3D11SamplerState>],
        first_instance: u32,
        instance_count: u32,
    ) -> Result<()> {
        self.ensure_range(first_instance, instance_count)?;
        update_batch_start(device_context, batch_params_buffer, first_instance)?;
        set_pipeline_state(
            device_context,
            slice::from_ref(&self.instances.view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            &self.vertex,
            &self.fragment,
            &self.blend_state,
            &self.depth_stencil_state,
        );
        unsafe {
            device_context.PSSetSamplers(0, Some(sampler));
            device_context.VSSetShaderResources(0, Some(texture));
            device_context.PSSetShaderResources(0, Some(texture));
            device_context.DrawInstanced(4, instance_count, 0, 0);
            let unbound = [None];
            device_context.VSSetShaderResources(0, Some(&unbound));
            device_context.PSSetShaderResources(0, Some(&unbound));
        }
        Ok(())
    }

    fn ensure_range(&self, first_instance: u32, instance_count: u32) -> Result<()> {
        anyhow::ensure!(
            first_instance as usize + instance_count as usize <= self.instances.capacity,
            "DirectX instance range exceeds the {} buffer",
            self.instances.label
        );
        Ok(())
    }
}

/// Draws opaque rectangles ahead of everything else, writing depth so that
/// later passes skip the pixels they cover.
struct OpaqueQuadPipeline {
    vertex: ID3D11VertexShader,
    fragment: ID3D11PixelShader,
    blend_state: ID3D11BlendState,
    depth_stencil_state: ID3D11DepthStencilState,
}

impl OpaqueQuadPipeline {
    fn new(device: &ID3D11Device) -> Result<Self> {
        let vertex = create_vertex_shader(
            device,
            shader_bytes(ShaderModule::OpaqueQuad, ShaderStage::Vertex)?,
        )?;
        let fragment = create_fragment_shader(
            device,
            shader_bytes(ShaderModule::OpaqueQuad, ShaderStage::Fragment)?,
        )?;
        Ok(OpaqueQuadPipeline {
            vertex,
            fragment,
            blend_state: create_opaque_blend_state(device)?,
            depth_stencil_state: create_depth_stencil_state(device, D3D11_DEPTH_WRITE_MASK_ALL)?,
        })
    }

    /// Draw the visible suffix back from its last index. The vertex shader
    /// drops all but opaque rectangles.
    fn draw(
        &self,
        device_context: &ID3D11DeviceContext,
        quad_pipeline: &PipelineState<Quad>,
        batch_params_buffer: &ID3D11Buffer,
        quads: std::ops::Range<u32>,
        front_to_back: bool,
    ) -> Result<()> {
        if quads.is_empty() {
            return Ok(());
        }
        let quad_count = quads.end - quads.start;
        quad_pipeline.ensure_range(quads.start, quad_count)?;
        // Drawing front to back lets the depth test skip pixels that a later
        // quad already covers.
        let start = if front_to_back {
            quads.end - 1
        } else {
            quads.start
        };
        update_batch_start(device_context, batch_params_buffer, start)?;
        set_pipeline_state(
            device_context,
            slice::from_ref(&quad_pipeline.instances.view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            &self.vertex,
            &self.fragment,
            &self.blend_state,
            &self.depth_stencil_state,
        );
        unsafe { device_context.DrawInstanced(4, quad_count, 0, 0) };
        Ok(())
    }
}

impl Drop for D3D11Renderer {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        if let Some(devices) = &self.devices {
            report_live_objects(&devices.device).ok();
        }
    }
}

#[inline]
fn get_comp_device(dxgi_device: &IDXGIDevice) -> Result<IDCompositionDevice> {
    Ok(unsafe { DCompositionCreateDevice(dxgi_device)? })
}

fn create_swap_chain_for_composition(
    dxgi_factory: &IDXGIFactory6,
    device: &ID3D11Device,
    width: u32,
    height: u32,
    buffer_count: u32,
) -> Result<IDXGISwapChain1> {
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: RENDER_TARGET_FORMAT,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: buffer_count,
        // Composition SwapChains only support the DXGI_SCALING_STRETCH Scaling.
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        Flags: 0,
    };
    Ok(unsafe { dxgi_factory.CreateSwapChainForComposition(device, &desc, None)? })
}

fn create_swap_chain(
    dxgi_factory: &IDXGIFactory6,
    device: &ID3D11Device,
    hwnd: HWND,
    width: u32,
    height: u32,
    buffer_count: u32,
) -> Result<IDXGISwapChain1> {
    use windows::Win32::Graphics::Dxgi::DXGI_MWA_NO_ALT_ENTER;

    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: RENDER_TARGET_FORMAT,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: buffer_count,
        Scaling: DXGI_SCALING_NONE,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: 0,
    };
    let swap_chain =
        unsafe { dxgi_factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None) }?;
    unsafe { dxgi_factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER) }?;
    Ok(swap_chain)
}

#[inline]
fn create_resources(
    devices: &DirectXRendererDevices,
    swap_chain: &IDXGISwapChain1,
    width: u32,
    height: u32,
) -> Result<(
    ID3D11Texture2D,
    Option<ID3D11RenderTargetView>,
    Option<ID3D11Texture2D>,
    Option<ID3D11DepthStencilView>,
    D3D11_VIEWPORT,
)> {
    let (render_target, render_target_view) =
        create_render_target_and_its_view(swap_chain, &devices.device)?;
    let (depth_stencil_texture, depth_stencil_view) =
        if devices.mode == RenderMode::Incremental && devices.device_context1.is_some() {
            (None, None)
        } else {
            let (texture, view) = create_depth_stencil_texture_and_view(
                &devices.device,
                width,
                height,
                DXGI_FORMAT_D16_UNORM,
            )
            .or_else(|_| {
                create_depth_stencil_texture_and_view(
                    &devices.device,
                    width,
                    height,
                    DXGI_FORMAT_D32_FLOAT,
                )
            })?;
            (Some(texture), view)
        };
    let viewport = set_viewport(&devices.device_context, width as f32, height as f32);
    Ok((
        render_target,
        render_target_view,
        depth_stencil_texture,
        depth_stencil_view,
        viewport,
    ))
}

#[inline]
fn create_render_target_and_its_view(
    swap_chain: &IDXGISwapChain1,
    device: &ID3D11Device,
) -> Result<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)> {
    let render_target: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0) }?;
    let mut render_target_view = None;
    unsafe { device.CreateRenderTargetView(&render_target, None, Some(&mut render_target_view))? };
    Ok((render_target, render_target_view))
}

#[inline]
fn set_viewport(device_context: &ID3D11DeviceContext, width: f32, height: f32) -> D3D11_VIEWPORT {
    let viewport = [D3D11_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: width,
        Height: height,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }];
    unsafe { device_context.RSSetViewports(Some(&viewport)) };
    viewport[0]
}

#[inline]
fn create_depth_stencil_texture_and_view(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> Result<(ID3D11Texture2D, Option<ID3D11DepthStencilView>)> {
    let texture = unsafe {
        let mut output = None;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        device.CreateTexture2D(&desc, None, Some(&mut output))?;
        output.unwrap()
    };
    let mut view = None;
    unsafe { device.CreateDepthStencilView(&texture, None, Some(&mut view))? };
    Ok((texture, view))
}

#[inline]
fn set_rasterizer_state(device: &ID3D11Device, device_context: &ID3D11DeviceContext) -> Result<()> {
    let desc = D3D11_RASTERIZER_DESC {
        FillMode: D3D11_FILL_SOLID,
        CullMode: D3D11_CULL_NONE,
        FrontCounterClockwise: false.into(),
        DepthBias: 0,
        DepthBiasClamp: 0.0,
        SlopeScaledDepthBias: 0.0,
        DepthClipEnable: true.into(),
        ScissorEnable: true.into(),
        MultisampleEnable: true.into(),
        AntialiasedLineEnable: false.into(),
    };
    let rasterizer_state = unsafe {
        let mut state = None;
        device.CreateRasterizerState(&desc, Some(&mut state))?;
        state.unwrap()
    };
    unsafe { device_context.RSSetState(&rasterizer_state) };
    Ok(())
}

// https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ns-d3d11-d3d11_blend_desc
#[inline]
fn create_blend_state(device: &ID3D11Device) -> Result<ID3D11BlendState> {
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0].BlendEnable = true.into();
    desc.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].SrcBlend = D3D11_BLEND_SRC_ALPHA;
    desc.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
    desc.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
    desc.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA;
    desc.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
    unsafe {
        let mut state = None;
        device.CreateBlendState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}

#[inline]
fn create_opaque_blend_state(device: &ID3D11Device) -> Result<ID3D11BlendState> {
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0].BlendEnable = false.into();
    desc.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].SrcBlend = D3D11_BLEND_ONE;
    desc.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
    desc.RenderTarget[0].DestBlend = D3D11_BLEND_ZERO;
    desc.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_ZERO;
    desc.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
    unsafe {
        let mut state = None;
        device.CreateBlendState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}

#[inline]
fn create_depth_stencil_state(
    device: &ID3D11Device,
    write_mask: D3D11_DEPTH_WRITE_MASK,
) -> Result<ID3D11DepthStencilState> {
    let stencil_op = D3D11_DEPTH_STENCILOP_DESC {
        StencilFailOp: D3D11_STENCIL_OP_KEEP,
        StencilDepthFailOp: D3D11_STENCIL_OP_KEEP,
        StencilPassOp: D3D11_STENCIL_OP_KEEP,
        StencilFunc: D3D11_COMPARISON_ALWAYS,
    };
    let desc = D3D11_DEPTH_STENCIL_DESC {
        DepthEnable: true.into(),
        DepthWriteMask: write_mask,
        DepthFunc: D3D11_COMPARISON_GREATER,
        StencilEnable: false.into(),
        StencilReadMask: D3D11_DEFAULT_STENCIL_READ_MASK as u8,
        StencilWriteMask: D3D11_DEFAULT_STENCIL_WRITE_MASK as u8,
        FrontFace: stencil_op,
        BackFace: stencil_op,
    };
    unsafe {
        let mut state = None;
        device.CreateDepthStencilState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}

#[inline]
fn create_blend_state_for_subpixel_rendering(device: &ID3D11Device) -> Result<ID3D11BlendState> {
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0].BlendEnable = true.into();
    desc.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].SrcBlend = D3D11_BLEND_SRC1_COLOR;
    desc.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC1_COLOR;
    // It does not make sense to draw transparent subpixel-rendered text, since it cannot be meaningfully alpha-blended onto anything else.
    desc.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
    desc.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_ZERO;
    desc.RenderTarget[0].RenderTargetWriteMask =
        D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8 & !D3D11_COLOR_WRITE_ENABLE_ALPHA.0 as u8;

    unsafe {
        let mut state = None;
        device.CreateBlendState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}

#[inline]
fn create_vertex_shader(device: &ID3D11Device, bytes: &[u8]) -> Result<ID3D11VertexShader> {
    unsafe {
        let mut shader = None;
        device.CreateVertexShader(bytes, None, Some(&mut shader))?;
        Ok(shader.unwrap())
    }
}

#[inline]
fn create_fragment_shader(device: &ID3D11Device, bytes: &[u8]) -> Result<ID3D11PixelShader> {
    unsafe {
        let mut shader = None;
        device.CreatePixelShader(bytes, None, Some(&mut shader))?;
        Ok(shader.unwrap())
    }
}

#[inline]
fn create_constant_buffer<T>(device: &ID3D11Device) -> Result<Option<ID3D11Buffer>> {
    const { assert!(std::mem::size_of::<T>() != 0 && std::mem::size_of::<T>().is_multiple_of(16)) };
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: std::mem::size_of::<T>() as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut buffer = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer)) }?;
    Ok(buffer)
}

#[inline]
fn create_buffer(
    device: &ID3D11Device,
    element_size: usize,
    buffer_size: usize,
) -> Result<ID3D11Buffer> {
    let byte_width = element_size
        .checked_mul(buffer_size)
        .and_then(|size| u32::try_from(size).ok())
        .context("structured buffer size overflows u32")?;
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: byte_width,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
        StructureByteStride: u32::try_from(element_size)
            .context("structured buffer stride overflows u32")?,
    };
    let mut buffer = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer)) }?;
    Ok(buffer.unwrap())
}

#[inline]
fn create_buffer_view(
    device: &ID3D11Device,
    buffer: &ID3D11Buffer,
) -> Result<Option<ID3D11ShaderResourceView>> {
    let mut view = None;
    unsafe { device.CreateShaderResourceView(buffer, None, Some(&mut view)) }?;
    Ok(view)
}

#[inline]
fn update_buffer<T>(
    device_context: &ID3D11DeviceContext,
    buffer: &ID3D11Buffer,
    data: &[T],
) -> Result<()> {
    unsafe {
        let mut dest = std::mem::zeroed();
        device_context.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut dest))?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), dest.pData as _, data.len());
        device_context.Unmap(buffer, 0);
    }
    Ok(())
}

#[inline]
fn update_batch_start(
    device_context: &ID3D11DeviceContext,
    buffer: &ID3D11Buffer,
    first_instance: u32,
) -> Result<()> {
    update_buffer(
        device_context,
        buffer,
        &[BatchParams {
            start_index: first_instance,
            _padding: [0; 3],
        }],
    )
}

#[inline]
fn set_pipeline_state(
    device_context: &ID3D11DeviceContext,
    buffer_view: &[Option<ID3D11ShaderResourceView>],
    topology: D3D_PRIMITIVE_TOPOLOGY,
    vertex_shader: &ID3D11VertexShader,
    fragment_shader: &ID3D11PixelShader,
    blend_state: &ID3D11BlendState,
    depth_stencil_state: &ID3D11DepthStencilState,
) {
    unsafe {
        device_context.VSSetShaderResources(1, Some(buffer_view));
        device_context.PSSetShaderResources(1, Some(buffer_view));
        device_context.IASetPrimitiveTopology(topology);
        device_context.VSSetShader(vertex_shader, None);
        device_context.PSSetShader(fragment_shader, None);
        device_context.OMSetBlendState(blend_state, None, 0xFFFFFFFF);
        device_context.OMSetDepthStencilState(depth_stencil_state, 0);
    }
}

#[cfg(debug_assertions)]
fn report_live_objects(device: &ID3D11Device) -> Result<()> {
    let debug_device: ID3D11Debug = device.cast()?;
    unsafe {
        debug_device.ReportLiveDeviceObjects(D3D11_RLDO_DETAIL)?;
    }
    Ok(())
}

pub(crate) mod shader_resources {
    use anyhow::Result;

    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub(crate) enum ShaderModule {
        Quad,
        OpaqueQuad,
        Shadow,
        Underline,
        PathTile,
        MonochromeSprite,
        SubpixelSprite,
        PolychromeSprite,
    }

    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub(crate) enum ShaderStage {
        Vertex,
        Fragment,
    }

    macro_rules! compiled_shader {
        ($name:literal) => {
            include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".cso"))
        };
    }

    pub(crate) fn shader_bytes(module: ShaderModule, stage: ShaderStage) -> Result<&'static [u8]> {
        let bytes: &'static [u8] = match (module, stage) {
            (ShaderModule::Quad, ShaderStage::Vertex) => compiled_shader!("quad_vs"),
            (ShaderModule::Quad, ShaderStage::Fragment) => compiled_shader!("quad_ps"),
            (ShaderModule::OpaqueQuad, ShaderStage::Vertex) => compiled_shader!("opaque_quad_vs"),
            (ShaderModule::OpaqueQuad, ShaderStage::Fragment) => compiled_shader!("opaque_quad_ps"),
            (ShaderModule::Shadow, ShaderStage::Vertex) => compiled_shader!("shadow_vs"),
            (ShaderModule::Shadow, ShaderStage::Fragment) => compiled_shader!("shadow_ps"),
            (ShaderModule::Underline, ShaderStage::Vertex) => compiled_shader!("underline_vs"),
            (ShaderModule::Underline, ShaderStage::Fragment) => compiled_shader!("underline_ps"),
            (ShaderModule::PathTile, ShaderStage::Vertex) => compiled_shader!("path_tile_vs"),
            (ShaderModule::PathTile, ShaderStage::Fragment) => compiled_shader!("path_tile_ps"),
            (ShaderModule::MonochromeSprite, ShaderStage::Vertex) => {
                compiled_shader!("monochrome_sprite_vs")
            }
            (ShaderModule::MonochromeSprite, ShaderStage::Fragment) => {
                compiled_shader!("monochrome_sprite_ps")
            }
            (ShaderModule::SubpixelSprite, ShaderStage::Vertex) => {
                compiled_shader!("subpixel_sprite_vs")
            }
            (ShaderModule::SubpixelSprite, ShaderStage::Fragment) => {
                compiled_shader!("subpixel_sprite_ps")
            }
            (ShaderModule::PolychromeSprite, ShaderStage::Vertex) => {
                compiled_shader!("polychrome_sprite_vs")
            }
            (ShaderModule::PolychromeSprite, ShaderStage::Fragment) => {
                compiled_shader!("polychrome_sprite_ps")
            }
        };
        // The build script emits empty placeholders when it cannot run fxc.exe.
        anyhow::ensure!(
            !bytes.is_empty(),
            "gpui_renderer_d3d11 was built without compiled shaders; see build.rs"
        );
        Ok(bytes)
    }
}

// Must agree with is_opaque_rectangle in shaders.hlsl.
fn is_opaque_rectangle(q: &Quad) -> bool {
    q.background.as_solid().is_some_and(|c| c.a >= 1.0)
        && q.corner_radii == Default::default()
        && q.border_widths == Default::default()
}

// Keep this conservative and in sync with is_opaque_rectangle in shaders.hlsl.
// Root backgrounds occur early. Missing one only costs a normal clear.
fn opaque_cover(quads: &[Quad], width: f32, height: f32) -> Option<(usize, gpui::Rgba)> {
    let covers = |b: &gpui::Bounds<gpui::ScaledPixels>| {
        b.origin.x.0 <= 0.0 && b.origin.y.0 <= 0.0 && b.right().0 >= width && b.bottom().0 >= height
    };
    quads
        .iter()
        .take(16)
        .enumerate()
        .rev()
        .find_map(|(index, q)| {
            let color = q.background.as_solid()?;
            (color.a == 1.0
                && color.h >= 0.0
                && color.h <= 1.0
                && covers(&q.bounds)
                && covers(&q.content_mask.bounds)
                && q.corner_radii == Default::default()
                && q.border_widths == Default::default())
            .then(|| (index, color.into()))
        })
}

#[cfg(test)]
mod depth_tests {
    use super::*;

    #[test]
    fn virtual_software_and_shared_memory_adapters_use_incremental_rendering() {
        assert_eq!(
            RenderMode::select(0, "discrete", false, None),
            RenderMode::Hardware
        );
        assert_eq!(
            RenderMode::select(0, "integrated", true, None),
            RenderMode::Incremental
        );
        assert_eq!(
            RenderMode::select(0, "integrated", true, Some("full")),
            RenderMode::Hardware
        );
        assert_eq!(
            RenderMode::select(0, "VMware SVGA 3D", false, None),
            RenderMode::Incremental
        );
        assert_eq!(
            RenderMode::select(DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32, "", false, None),
            RenderMode::Incremental
        );
        assert_eq!(
            RenderMode::select(DXGI_ADAPTER_FLAG_REMOTE.0 as u32, "", false, Some("depth")),
            RenderMode::Legacy
        );
        assert_eq!(
            RenderMode::select(0, "", false, Some("incremental")),
            RenderMode::Incremental
        );
    }

    fn offscreen(dx: &DirectXDevices, mode: RenderMode) -> Result<D3D11Renderer> {
        let mut devices = DirectXRendererDevices::new(dx, false)?;
        devices.mode = mode;
        let hwnd = HWND::default();
        let resources = DirectXResources::new(&devices, 128, 64, hwnd, false)?;
        assert_eq!(
            resources.depth_stencil_view.is_some(),
            mode != RenderMode::Incremental
        );
        assert_eq!(
            unsafe { resources.swap_chain.GetDesc1()? }.BufferCount,
            mode.buffer_count()
        );
        Ok(D3D11Renderer {
            hwnd,
            atlas: Arc::new(DirectXAtlas::new(&devices.device, &devices.device_context)),
            globals: DirectXGlobalElements::new(&devices.device)?,
            pipelines: DirectXRenderPipelines::new(&devices.device)?,
            devices: Some(devices),
            resources: Some(resources),
            direct_composition: None,
            font_rendering_params: FontRenderingParams {
                gamma_ratios: [0.; 4],
                grayscale_enhanced_contrast: 0.,
                subpixel_enhanced_contrast: 0.,
                is_bgr: false,
            },
            invalidate_devices: Arc::new(AtomicBool::new(false)),
            width: 128,
            height: 64,
            skip_draws: false,
            history: None,
        })
    }

    #[test]
    fn cursor_insertion_before_a_static_path_does_not_dirty_the_rest_of_the_window() -> Result<()> {
        use gpui::{ContentMask, PathBuilder, ScaledPixels, point, px, size};
        let mut path = PathBuilder::fill();
        path.move_to(point(px(2.), px(2.)));
        path.line_to(point(px(22.), px(2.)));
        path.line_to(point(px(2.), px(22.)));
        path.close();
        let mut mask = ContentMask::default();
        mask.bounds.size = size(px(640.), px(480.));
        let path = PaintedPath::new(path.build()?, 1., mask, gpui::red().into());
        let mut scene = Scene::default();
        let mut history = None;
        let mut cursor = Quad::default();
        cursor.bounds.origin = point(ScaledPixels(28.), ScaledPixels(35.));
        cursor.bounds.size = size(ScaledPixels(2.), ScaledPixels(20.));
        cursor.content_mask.bounds = cursor.bounds;
        let mut distant = cursor;
        distant.bounds.origin = point(ScaledPixels(630.), ScaledPixels(450.));
        distant.content_mask.bounds = distant.bounds;
        for step in 0..3 {
            scene.clear();
            if step == 1 {
                scene.insert_primitive(cursor);
            }
            scene.insert_primitive(distant);
            scene.insert_primitive(path.clone());
            scene.finish();
            let damage = History::update(
                &mut history,
                &scene,
                WindowBackgroundAppearance::Opaque,
                640,
                480,
            );
            if step == 0 {
                assert_eq!(damage, Damage::Full);
            } else {
                assert_eq!(
                    damage,
                    Damage::Region(RECT {
                        left: 27,
                        top: 34,
                        right: 31,
                        bottom: 56,
                    })
                );
            }
        }
        Ok(())
    }

    #[test]
    fn warp_static_paths_allow_reuse_and_path_changes_repaint_their_tiles() -> Result<()> {
        use gpui::{ContentMask, PathBuilder, ScaledPixels, point, px, size};
        let dx = DirectXDevices::for_warp_test()?;
        let mut reference = offscreen(&dx, RenderMode::Legacy)?;
        let mut partial = offscreen(&dx, RenderMode::Incremental)?;
        let bg = WindowBackgroundAppearance::Opaque;
        let mut quad = Quad::default();
        quad.bounds.origin = point(ScaledPixels(4.), ScaledPixels(4.));
        quad.bounds.size = size(ScaledPixels(16.), ScaledPixels(16.));
        quad.content_mask.bounds = quad.bounds;
        quad.background = gpui::blue().into();
        let mut last = None;
        for (x, color, in_front) in [
            (2., gpui::red(), true),
            (2., gpui::black(), true),
            (2., gpui::black(), false),
            (25., gpui::black(), false),
        ] {
            let mut path = PathBuilder::fill();
            path.move_to(point(px(x), px(2.)));
            path.line_to(point(px(x + 25.), px(2.)));
            path.line_to(point(px(x), px(27.)));
            path.close();
            let mut mask = ContentMask::default();
            mask.bounds.size = size(px(120.), px(64.));
            let path = PaintedPath::new(path.build()?, 1., mask, color.into());
            let mut scene = Scene::default();
            if in_front {
                scene.insert_primitive(quad);
                scene.insert_primitive(path);
            } else {
                scene.insert_primitive(path);
                scene.insert_primitive(quad);
            }
            scene.finish();
            let dirty = match partial.damage(&scene, bg) {
                Damage::Full if last.is_none() => None,
                Damage::Region(r) if last.is_some() => Some(r),
                other => panic!("unexpected path damage {other:?}"),
            };
            reference.render(&scene, bg, None)?;
            partial.render(&scene, bg, dirty)?;
            let expected = reference.readback()?.2;
            let actual = partial.readback()?.2;
            assert_eq!(expected.iter().zip(&actual).position(|(x, y)| x != y), None);
            assert!(last.as_ref().is_none_or(|old| old != &actual));
            last = Some(actual);
            assert_eq!(partial.damage(&scene, bg), Damage::Unchanged);
        }
        Ok(())
    }

    #[test]
    fn warp_ordered_runs_match_depth_with_overlaps_and_mixed_fallback() -> Result<()> {
        use gpui::{ScaledPixels, point, size};
        let dx = DirectXDevices::for_warp_test()?;
        let mut depth = offscreen(&dx, RenderMode::IncrementalDepth)?;
        let mut ordered = offscreen(&dx, RenderMode::Incremental)?;
        let mut scene = Scene::default();
        for i in 0..40 {
            let mut quad = Quad::default();
            quad.bounds.origin = point(ScaledPixels(2. + i as f32 * 2.), ScaledPixels(8.));
            quad.bounds.size = size(ScaledPixels(30.), ScaledPixels(25.));
            quad.content_mask.bounds = quad.bounds;
            quad.background = match i % 3 {
                0 => gpui::red().into(),
                1 => gpui::blue().into(),
                _ => gpui::hsla(0.4, 0.5, 0.5, 0.5).into(),
            };
            scene.insert_primitive(quad);
        }
        scene.finish();
        for renderer in [&mut depth, &mut ordered] {
            renderer.render(&scene, WindowBackgroundAppearance::Transparent, None)?;
        }
        let expected = depth.readback()?.2;
        let actual = ordered.readback()?.2;
        assert_eq!(expected.len(), actual.len());
        assert!(actual.chunks_exact(4).any(|rgba| rgba[3] != 0));
        assert_eq!(expected.iter().zip(&actual).position(|(x, y)| x != y), None);
        Ok(())
    }

    #[test]
    fn warp_partial_frame_matches_full_with_clipping_overlays_and_resizes() -> Result<()> {
        use gpui::{AtlasKey, RenderSvgParams, ScaledPixels, point, size};
        use std::borrow::Cow;
        let dx = DirectXDevices::for_warp_test()?;
        let mut old = offscreen(&dx, RenderMode::Legacy)?;
        let mut new = offscreen(&dx, RenderMode::Incremental)?;
        let mut scene = Scene::default();
        let mut bg = Quad::default();
        bg.bounds.size = size(ScaledPixels(200.), ScaledPixels(200.));
        bg.content_mask.bounds = bg.bounds;
        bg.background = gpui::red().into();
        scene.insert_primitive(bg);
        scene.finish();
        new.render(&scene, WindowBackgroundAppearance::Opaque, None)?;
        assert!(new.pipelines.mono_sprites.state.is_none());
        assert!(new.pipelines.underline_pipeline.state.is_none());
        let (_, _, pixels) = new.readback()?;
        assert_eq!(&pixels[0..4], &[255, 0, 0, 255]);
        let tile_size = size(DevicePixels(8), DevicePixels(8));
        let tile = |r: &D3D11Renderer| -> Result<_> {
            r.atlas
                .get_or_insert_with(
                    AtlasKey::Svg(RenderSvgParams {
                        path: "mask.svg".into(),
                        size: tile_size,
                    }),
                    &mut || Ok(Some((tile_size, Cow::Owned(vec![200; 64])))),
                )?
                .context("tile allocation")
        };
        let mask = tile(&new)?;
        assert_eq!(tile(&old)?.texture_id, mask.texture_id);
        let mut rect = bg;
        rect.bounds.origin = point(ScaledPixels(11.), ScaledPixels(6.));
        rect.bounds.size = size(ScaledPixels(90.), ScaledPixels(34.));
        rect.content_mask.bounds.size.width = ScaledPixels(62.);
        let glyph = MonochromeSprite {
            order: 0,
            animation: Default::default(),
            tile: mask,
            bounds: rect.bounds,
            content_mask: rect.content_mask,
            color: gpui::white(),
            transformation: Default::default(),
        };
        let mut underline = Underline {
            order: 0,
            pad: 0,
            bounds: rect.bounds,
            content_mask: rect.content_mask,
            color: gpui::black(),
            thickness: ScaledPixels(1.),
            wavy: false.into(),
        };
        underline.bounds.size.height = ScaledPixels(2.);
        for (w, h) in [(128, 64), (79, 45), (143, 97)] {
            scene.clear();
            scene.insert_primitive(glyph);
            scene.insert_primitive(underline);
            scene.insert_primitive(bg);
            rect.background = gpui::blue().into();
            scene.insert_primitive(rect);
            scene.insert_primitive(glyph);
            let mut overlay = rect;
            overlay.bounds.origin.x = ScaledPixels(39.);
            overlay.background = gpui::hsla(0.33, 0.8, 0.5, 0.5).into();
            overlay.corner_radii.top_left = ScaledPixels(4.);
            scene.insert_primitive(overlay);
            scene.insert_primitive(underline);
            scene.finish();
            let extent = size(DevicePixels(w), DevicePixels(h));
            for renderer in [&mut old, &mut new] {
                renderer.try_resize(extent)?;
                renderer.render(&scene, WindowBackgroundAppearance::Opaque, None)?;
            }
            let a = old.readback()?.2;
            let b = new.readback()?.2;
            let i = ((w * 17 + 19) * 4) as usize;
            // Blue rectangle plus a 200/255 white glyph mask. Verify the
            // fixture is non-empty as well as comparing the two renderers.
            assert_eq!(&a[i..i + 4], &[200, 200, 255, 255]);
            assert_eq!(a.len(), b.len());
            assert_eq!(
                a.iter().zip(&b).position(|(x, y)| x != y),
                None,
                "first different byte at {w}x{h}"
            );
            let bg = WindowBackgroundAppearance::Opaque;
            assert_eq!(new.damage(&scene, bg), Damage::Full);
            assert_eq!(new.damage(&scene, bg), Damage::Unchanged);
            // Move a translucent overlay with fractional bounds, modify a
            // glyph and remove an underline. Reconstruct the full image
            // from the old buffer by rendering only the requested area.
            scene.quads.last_mut().unwrap().bounds.origin.x = ScaledPixels(25.5);
            scene.monochrome_sprites.last_mut().unwrap().color = gpui::red();
            scene.underlines.pop();
            let Damage::Region(dirty) = new.damage(&scene, bg) else {
                panic!("expected a partial update");
            };
            old.render(&scene, bg, None)?;
            new.render(&scene, bg, Some(dirty))?;
            let expected = old.readback()?.2;
            let actual = new.readback()?.2;
            assert_ne!(a, expected);
            assert_eq!(expected.iter().zip(&actual).position(|(x, y)| x != y), None);
            assert_eq!(new.damage(&scene, bg), Damage::Unchanged);
            assert_eq!(
                new.damage(&scene, WindowBackgroundAppearance::Transparent),
                Damage::Full
            );
            new.history = None;
            assert!(new.pipelines.mono_sprites.state.is_some());
            assert!(new.pipelines.underline_pipeline.state.is_some());
            assert!(new.pipelines.poly_sprites.state.is_none());
        }
        Ok(())
    }

    #[test]
    fn clear_needed_for_clipped_shaped_or_translucent_backgrounds() {
        use gpui::{ScaledPixels, size};
        let mut quad = Quad::default();
        quad.bounds.size = size(ScaledPixels(128.), ScaledPixels(64.));
        quad.content_mask.bounds = quad.bounds;
        quad.background = gpui::red().into();
        let covers = |q| opaque_cover(&[q], 128., 64.).is_some();
        assert!(opaque_cover(&[], 128., 64.).is_none());
        assert!(covers(quad));
        let mut front = quad;
        front.background = gpui::blue().into();
        let (index, color) = opaque_cover(&[quad, front, Quad::default()], 128., 64.).unwrap();
        assert_eq!(index, 1);
        assert_eq!(color, gpui::Rgba::from(gpui::blue()));
        let mut changed = quad;
        changed.content_mask.bounds.size.height = ScaledPixels(63.);
        assert!(!covers(changed));
        changed = quad;
        changed.bounds.origin.x = ScaledPixels(0.25);
        assert!(!covers(changed));
        changed = quad;
        changed.corner_radii.top_left = ScaledPixels(1.);
        assert!(!covers(changed));
        changed = quad;
        changed.border_widths.right = ScaledPixels(1.);
        assert!(!covers(changed));
        changed = quad;
        changed.background = gpui::Hsla {
            a: 0.99,
            ..gpui::red()
        }
        .into();
        assert!(!covers(changed));
    }

    #[test]
    fn compact_depth_preserves_order_including_clear_and_trailing_sprites() {
        for count in [0, 1, 2, 128, 1023, MAX_D16_QUADS] {
            let mut previous = 0;
            for cursor in 0..=count {
                let z = quad_depth(cursor as u32, quad_depth_scale(count));
                let quantized = (z * u16::MAX as f32).round() as u16;
                assert!(quantized > previous, "layer {cursor} of {count}");
                previous = quantized;
            }
        }
        assert!(quad_depth_scale(MAX_D16_QUADS + 1) * (u16::MAX as f32) < 1.0);
    }
}
