# GPUI Kit platform patches

The workspace uses GPUI Kit 0.13.0 and its matching GPUI Pre 0.3.16 runtime.
Both patched crates are crates.io sources with their published version,
licenses, normalized Cargo manifest and original source. The workspace lockfile
pins their dependencies. Termior changes are marked in the Rust files.

## gpui_wgpu (gpui-pre-wgpu 0.3.16)

In src/wgpu_context.rs the instance reads WGPU_BACKEND. This allows
termior-ui::gpu::prepare to select OpenGL on systems without an accessible
DRM render node. The default remains Vulkan and GL. The new renderer no
longer selects the old multisample path, so the CPU-specific override is gone.

## wgpu-hal 30.0.2

In src/gles/egl.rs, prefer an OpenGL 4.5 context for storage-buffer shaders,
then fall back to upstream OpenGL 3.3 and GLES. If an XCB display is used
and EGL exposes only the X11 platform, use the default X11 display for
that window before considering a surfaceless display.

At each upgrade check both the Mesa llvmpipe X11 and hardware Vulkan paths.
Keep the platform patches only while the upstream behavior needs them.
The Zed git Windows and sum_tree patches were retired with the git source.
