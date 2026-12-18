# GPUI Kit platform patches

The workspace uses GPUI Kit 0.13.0 and its matching GPUI Pre 0.3.16 runtime.
The patched crates are crates.io sources with their published version,
licenses, normalized Cargo manifest and original source. The workspace lockfile
pins their dependencies. Termior changes are marked in the Rust files.

## gpui_apple (gpui-pre-apple 0.3.16)

The published crate has SHA-256
`6e1d3d68f8d9ce1558d054012c8585c586a210e27d8b2049fccdcc821cf9db5a`.
The nested GPUI sources are upstream inputs for cbindgen. They must match
the Metal shader bindings. Whitespace is normalized in `shaders.metal`.

The manifest and build script allow runtime shader generation on cross-check
hosts. Native macOS release builds also try the Xcode Metal compiler and
linker. If the toolchain is absent or the device rejects the compiled library,
the original source path remains available. In `src/metal_renderer.rs`,
shadows, underlines, color sprites, surfaces, native views and the CoreVideo
texture cache are prepared on first use before creating the command encoder.
Each renderer retains its own library and states, including after resizing.

The manual macOS comparison workflow checks Metal rendering and deferred
creation on the test Mac. The upstream test module requires the pinned
Lilex and GPUI test fonts listed in that workflow. Run
`cargo test --locked --release -p gpui-pre-apple --lib metal_renderer::tests`
with those fixtures present.

## gpui_d3d11 (gpui-pre-d3d11 0.3.16)

The published crate has SHA-256
`12b6dcd2d72f51b62968b5824ffd44bc14ad6de8ee5c4dcf24e35f2d8c72942c`.
In `src/directx_atlas.rs` the first packed
glyph or icon page for each unused format starts at 512 × 512, the largest
non-dedicated tile size. Subsequent pages and image pages retain their
original size. Dedicated textures, the swap chain and text quality are
unchanged.

In `src/directx_renderer.rs` ordinary windows use a D16 depth attachment.
GPUI assigns discrete depths to quads. The renderer promotes to D32 before
drawing more than 32,767 quads and falls back to D32 if D16 is unavailable.
Consecutive sprite batches at the same depth reuse the viewport.
An opaque solid quad covering every pixel with square corners and no
borders can supply both clear values. The opaque pass then skips that
background and all earlier quads, preserving the original depth indices. On Windows
run `cargo test --locked -p gpui-pre-d3d11 --lib` after upgrades.

## gpui_wgpu (gpui-pre-wgpu 0.3.16)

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
`naga = { version = "30", features = ["wgsl-in"] }` to the scratch crate's
dependencies for shader validation. Run
`cargo test -p gpui-pre-wgpu --lib` with a working Linux GPU or Mesa.

## wgpu-hal 30.0.2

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
