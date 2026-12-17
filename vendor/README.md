# GPUI Kit platform patches

The workspace uses GPUI Kit 0.13.0 and its matching GPUI Pre 0.3.16 runtime.
The patched crates are crates.io sources with their published version,
licenses, normalized Cargo manifest and original source. The workspace lockfile
pins their dependencies. Termior changes are marked in the Rust files.

## gpui_apple (gpui-pre-apple 0.3.16)

The published crate has SHA-256
`6e1d3d68f8d9ce1558d054012c8585c586a210e27d8b2049fccdcc821cf9db5a`.
The nested `vendor/gpui/src` files are the upstream build script's inputs
for generating the Metal shader header. Retain them when refreshing the
crate. Shader indentation is normalized in seven lines. The build script
uses cbindgen on the host for runtime shader generation, including when
checking an Apple target from Windows or Linux. With the Rust target
installed, run
`cargo check --locked --target aarch64-apple-darwin -p gpui-pre-apple`.

In `src/metal_renderer.rs`, the macOS platform's shared renderer context
starts one worker to build the shader library and nine immutable pipelines
during AppKit startup. Its first renderer consumes the result only when
the selected device is identical. On a different device, thread error or
Metal failure, the renderer builds synchronously. The worker never owns
a layer, window or render queue. Check the macOS launch smoke and compare
the `before_window`, `window_created` and first-frame timings on upgrades.

## gpui_d3d11 (gpui-pre-d3d11 0.3.16)

The published crate has SHA-256
`12b6dcd2d72f51b62968b5824ffd44bc14ad6de8ee5c4dcf24e35f2d8c72942c`.
The only local source change is in `src/directx_atlas.rs`. The first packed
glyph or icon page for each unused format starts at 512 × 512, the largest
non-dedicated tile size. Subsequent pages and image pages retain their
original size. Dedicated textures, the swap chain and text quality are
unchanged. On Windows run
`cargo test --locked -p gpui-pre-d3d11 --lib directx_atlas` after upgrades.

## gpui_wgpu (gpui-pre-wgpu 0.3.16)

In src/wgpu_context.rs the instance reads WGPU_BACKEND. This allows
termior-ui::gpu::prepare to select OpenGL on systems without an accessible
DRM render node. The default remains Vulkan and GL. The new renderer no
longer selects the old multisample path, so the CPU-specific override is gone.

The same atlas policy applies in `src/wgpu_atlas.rs`. In `src/wgpu_renderer.rs`
the instance buffer or fallback texture starts at 128 KiB and grows through
the existing allocation path. The renderer skips creating a pipeline for
surface primitives, which this backend already ignores.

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

At each upgrade check both the Mesa llvmpipe X11 and hardware Vulkan paths.
Keep the platform patches only while the upstream behavior needs them.
The Zed git Windows and sum_tree patches were retired with the git source.
