# GPUI Kit platform patches

The workspace uses GPUI Kit 1.1.0 and its matching official GPUI 0.3.0 runtime.
The patched crates are crates.io sources with their published version,
licenses, normalized Cargo manifest and original source. The workspace lockfile
pins their dependencies. Termior changes are marked in the Rust files.

## gpui_macos (gpui_platform_macos 0.3.0)

The published crate has SHA-256
`c824aeadb7d718d6407c7cb61912844a89e948085419446b641af737657d3afd`.
The patch changes `src/window.rs`, `src/display_link.rs` and `src/gpui_macos.rs`.
On macOS 27, the view's CADisplayLink delayed both key dispatch and visible
terminal echo. Use GPUI's existing shared CVDisplayLink on that OS release.
Keep the upstream frame source selection elsewhere.

Stop the per-window subscription after a tick with no presentation or further
frame request. A GPUI invalidation can wake it without taking the window lock.
An occluded window forgets its display until it becomes visible again. Retain
the upstream registry and dispatch source cancellation order on window close.
Preserve early rendering for keyboard shortcuts when GPUI has pending work
and has not presented during the current tick. For the first activation, wait
until GPUI has applied focus. A window that is still key can consume that one
pending update before the first display attachment. This preserves early
activation when AppKit reports occlusion after focus.

Termior's macOS entry point calls `request_interactive_frame` on this same
platform crate after a small, recent PTY echo in the focused pane. On macOS 27
it merges a request into the window's main-queue dispatch source. The normal
GPUI frame callback handles drawing and throttling. This avoids stopping the
display link and forcing a layer transaction on each keystroke. Other frame
sources retain the existing application fallback.

On macOS 27, keep the layer default until a focused terminal requests an
interactive echo frame. In that window, disable CAMetalLayer display sync
for windowed drawing while retaining CoreVideo pacing. Restore synchronized
presentation in both fullscreen modes and on deactivation. A window needs
a new echo to opt back in after losing focus. This avoids changing the
layer policy of settings windows and other windows without terminal input.
Retest scrolling, tearing and window creation on other displays before
extending this change. See the
[fourth macOS comparison](../docs/process/macos-input-v4-2026-12-21.md).

On upgrades, compare the upstream frame source against this patch on macOS
before carrying it forward. Check key-to-screen time, delayed shell startup,
repeated new tabs, idle CPU and sustained rendering. See the
[macOS measurements](../docs/process/macos-input-2026-12-21.md).

## gpui_d3d11 (gpui_renderer_d3d11 0.3.0)

The published crate has SHA-256
`45d177a9bb51b2ce8ec40209b89bee463d9571e4cb6844546ee8455512e07447`.
In `src/directx_atlas.rs` the first packed
glyph or icon page for each unused format starts at 512 × 512, the largest
non-dedicated tile size. Subsequent pages and image pages retain their
original size. Dedicated textures and text quality are unchanged.

Termior starts device selection and creation on one worker before GPUI
starts the Windows platform. The first session on the initiating thread
joins it and takes ownership before touching the immediate context.
Set `TERMIOR_D3D11_SYNC_START=1` to diagnose driver initialization.
On the first draw the renderer allocates targets at the current size,
after initial client sizing and DPI changes.

In `src/directx_renderer.rs` full-frame windows use D16 depth.
GPUI assigns discrete depths to quads. The renderer promotes to D32 before
drawing more than 32,767 quads and falls back to D32 if D16 is unavailable.
Consecutive sprite batches at the same depth reuse the viewport.
An opaque solid quad covering every pixel with square corners and no
borders can supply both clear values. The opaque pass then skips that
background and preceding primitives, preserving the original depth indices.
Unused shadow, underline and sprite pipelines are created on first use.
The flip-sequential swap chain uses two buffers by default.

Software, remote and recognized virtual adapters use the bounded
primitive history below. The same mode is selected for D3D11.1 devices
reporting unified memory via D3D11_OPTIONS2. Unsupported queries on
other adapters retain the default full-frame depth pass.

The renderer keeps its primitive history in `src/directx_renderer/damage.rs`. The scissor,
partial color clear and `Present1` share one rectangle. Each changed
pixel is fully redrawn in paint order with the usual alpha blending.
When D3D11.1 partial updates are available, these windows skip the
screen-sized depth texture. A zero depth scale tells both quad vertex
shaders to use paint order. Opaque runs use their unblended shader.
After eight runs the regular shader handles the rest of that batch.
Rebuild both shaders when updating precompiled assets for cross builds.

Compare path paints, curves, tiles and layer boundaries from GPUI's
batch iterator. Match common suffixes within each corresponding layer
so an inserted caret does not invalidate stationary paths, and reordered
items still invalidate their bounds on both sides of a path.
Resizes, device recreation, atlas updates, external surfaces
and large scenes invalidate reuse. When upgrading GPUI, check every
shader input against the field comparisons, verify that the batch
iterator still preserves overlap order and that no draw resets the scissor.
`TERMIOR_D3D11_MODE` accepts `incremental`, `incremental-depth` (partial updates
with the depth prepass), `full` (two buffers, full frame)
or `depth` (three buffers, full frame). `TERMIOR_D3D11_WARP=1` explicitly
selects the Windows software rasterizer for tests. It is independent of
mode selection and has no effect on normal adapter selection when unset.

On Windows run `cargo test --locked -p gpui_renderer_d3d11 --lib` after
upgrades. This includes a WARP readback comparison at multiple sizes.
Use `scripts/compare-windows-renderer.ps1` to measure foreground redraws
and PTY echo on the release executable. Use `-Baseline` to compare
binaries or `-CompareEcho` to compare the two input scheduling policies
in one binary. The optional frame callback runs on the UI thread and
reports successful DXGI submission, excluding composition and scanout.

## gpui_wgpu (gpui_renderer_wgpu 0.3.0)

The published crate has SHA-256
`4e18c61ed6fc8c58788a14d847138a601f80e35298c7a51c03e5063624ab1a60`.

In src/wgpu_context.rs the instance reads WGPU_BACKEND. This allows
termior-ui::gpu::prepare to select OpenGL on systems without an accessible
DRM render node. The default remains Vulkan and GL. The new renderer no
longer selects the old multisample path, so the CPU-specific override is gone.

The same atlas policy applies in `src/wgpu_atlas.rs`. In `src/wgpu_renderer.rs`
the instance buffer or fallback texture starts at 128 KiB and grows through
the existing allocation path. The renderer skips creating a pipeline for
surface primitives, which this backend already ignores.

On CPU adapters, `src/wgpu_renderer.rs` and `src/shaders.wgsl` draw opaque
rectangles in the normal ordered quad batches. This avoids a full-window
depth buffer and a separate pass over the quads. Hardware adapters still use
the upstream opaque pass. On software adapters each pipeline is compiled
when its first batch is drawn. A normal terminal uses quads, path tiles and
monochrome sprites. Underlines, shadows and color sprites can wait until
they are needed. Hardware adapters keep eager pipeline creation.

The `painter_order_matches_opaque_prepass` test compares the two paths on
one device, including clipping and resizing. Another test introduces an
underline after a plain frame and checks creation and reuse across resizes.

To exercise the renderer tests, use a scratch checkout. The published
crate omits its upstream test fixtures. Restore Lilex Regular and Bold,
IBM Plex Sans Regular under `assets/fonts` and `GpuiTestColor.ttf` under
`vendor/gpui/test_fonts` from the GPUI revision in the manifest. Add
`naga = { version = "31", features = ["wgsl-in"] }` to the scratch crate's
dependencies for shader validation. The published manifest also omits GPUI's
test-support development dependency; restore `gpui = { version = "=0.3.0",
features = ["test-support"] }`. Run the scratch crate's library tests with a
working Linux GPU or Mesa.

## wgpu-hal 31.0.0

The published crate has SHA-256
`f6e783dcf9c85f07151b45c037edbff03f9e99496b61c297d20d5ab4b496225e`.

In src/gles/egl.rs, prefer an OpenGL 4.5 context for storage-buffer shaders,
then fall back to upstream OpenGL 3.3 and GLES. If an XCB display is used
and EGL exposes only the X11 platform, use the default X11 display for
that window before considering a surfaceless display.

In `src/gles/device.rs` and `src/gles/adapter.rs` detach the shader stages
after linking so their deletion can take effect while the linked programs
remain cached. Check a fresh Mesa shader cache and a populated cache.

At each upgrade check both the Mesa llvmpipe X11 and hardware Vulkan paths.
Keep the platform patches only while the upstream behavior needs them.
The Zed git Windows and sum_tree patches were retired with the git source.
