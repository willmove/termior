# 依赖与 GPUI 补丁维护

## 升级节奏

每个 minor 发布窗口检查直接依赖、Rust 工具链和 GPUI revision。安全修复可提前处理。每次升级独立审查 Cargo.lock、许可与行为变化，运行相关 tests、clippy 和三平台桌面/NFR 门禁后再发布。

Rust 固定在 `rust-toolchain.toml` 的 1.100.1。升级时同步 `clippy.toml`、CI 和 Linux 镜像。按 [ADR 0008](../adr/0008-gpui-kit.md) 对齐 GPUI Kit、运行时与 [图形后端补丁](../../vendor/README.md)。本页带日期的旧记录仅说明当时的依赖图。

## 2026 年 12 月 25 日 GPUI Kit 1.1.0 升级

GPUI Kit 从 0.13.0 升到 1.1.0，默认运行时从 GPUI Pre 0.3.16 切到官方 GPUI 0.3.0。根 `[patch.crates-io]` 改用 `gpui_platform_macos`、`gpui_renderer_d3d11`、`gpui_renderer_wgpu` 和 `wgpu-hal 31.0.0`，保留 macOS 帧调度、D3D 图集/深度、WGPU 后端选择及 Mesa 兼容修复。Kit 的 `TabBar::on_reorder` 用于工作区标签排序，共享按钮设置稳定的 `accessibility_id`；编辑器仍由 `termior-editor` 单独管理撤销历史。

## 2026 年 12 月 25 日 git2 0.22.0 安全升级

为处理 [RUSTSEC-2026-0706](https://rustsec.org/advisories/RUSTSEC-2026-0706)，`termior-vcs` 的 `git2` 从 0.21.0 升到 0.22.0（`libgit2-sys` 0.19.0+2.0.0）。适配 `Branch::name` 直接返回 `Result<&str, Error>`，以及 `DiffOptions::pathspec` 返回 `Result`。项目不调用受影响二进制 diff 数据的 `DiffBinaryFile::data()`。

## 2026 年 12 月 13 日桌面依赖升级

GPUI Kit 0.13.0 使用 GPUI Pre 0.3.16。依赖解析回到 crates.io，移除旧 Zed Git 源及 Windows、sum_tree 补丁。更新 `notify`、`keyring`、`reqwest`、`sysinfo`、`tree-sitter` 及各语言解析器。本地自动化调度迁到 Jiff 1.1.1，保留 IANA 时区数据。NFR 工具只采样被测子进程。凭据通过 keyring 4 的 v1 接口访问系统后端。

`notify 9` 引入的 `xxhash-rust 0.8.21` 使用 [Boost Software License 1.0](https://www.boost.org/LICENSE_1_0.txt)。许可配置按包处理，三平台声明包含该文本。libgit2-sys 使用内置 PCRE2，打包时读取 `deps/pcre2/LICENCE.md`。运行 `python packaging/release-notices.py <target>` 生成目标清单，Windows 上用文件传递 UTF-8 JSON。

## 发行资产许可核对（#64）

| 资产 | 许可核验与交付 |
|---|---|
| 三平台原生应用 | 从锁文件和实际桌面目标生成 `THIRD-PARTY-NOTICES.txt`，保留 Cargo 组件许可、版权及工具链的 Rust 标准库声明。补记 libgit2 内部的 C 组件，包含 GPL-2.0 链接例外及 LibXDiff 的 LGPL-2.1-or-later 声明。源码包提供 Termior、Cargo 依赖、MPL 组件和重新链接说明。 |
| Linux AppImage | 审核实际捆绑的 ELF 共享库。包内记录 Ubuntu 包版本、版权文件和 SHA-256，发行旁挂同版本的 Ubuntu 源码包。Type 2 启动器从固定上游 revision 构建，附静态依赖的 Alpine 配方、补丁、源码和许可文本。 |
| Linux DEB、RPM 与 tar.gz | 使用相同的应用二进制和宿主机库。RPM 从 DEB 提取内容，由 rpmbuild 生成动态库依赖，再解包逐文件比对。 |
| macOS DMG 与 tar.gz | 应用依赖 macOS 系统框架，包内无独立第三方动态库。许可文件随 `.app` 的 Resources 安装。 |
| Windows ZIP 与 Inno 安装包 | 应用使用 Windows 系统 DLL。安装包额外声明 Inno Setup 6.7.1 与 LZMA SDK 解码器，安装后的目录保留许可文件。 |
| 图标与字体 | 项目生成的应用图标沿用 MIT。UI 图标嵌入二进制，保留 Lucide 的 ISC 及 Feather 衍生图标的 MIT 文本。终端及界面使用系统字体，发行包没有字体文件。 |

Release workflow 解包 Linux、macOS 和 Windows 的实际产物并运行 Windows 安装器，核对许可证文件、内嵌 UI 图标、外置应用图标和 AppImage 的共享库及对应源码版本。源码交付与重建方式见[源码包说明](../../packaging/rebuild-distributed-sources.md)。

## 2026 年 12 月 7 日 GPL 发行阻塞处理

在 Termior 固定的 Zed `3565c49` 上，三个 GPL crate 只有一条桌面依赖路径进入：
`gpui → sum_tree → ztracing → {zlog, ztracing_macro}`。Zed 已通过 [#63573](https://github.com/zed-industries/zed/pull/63573)
在 `ac5af8b` 将三者改授 Apache-2.0，随后通过 [#64237](https://github.com/zed-industries/zed/pull/64237)
移除了当时 GPUI 对 `ztracing` 的直接依赖。Termior 当前固定点早于这两次变更。

| 方案 | 对 Termior 的影响 |
|---|---|
| 升级到上游改授版本 | 可直接采用上游授权。最早改授版本已比固定点多 756 个提交，涉及窗口、字体、渲染和依赖变更，需要重放 Windows 与 wgpu 补丁及三平台回归。 |
| 只引入上游改授后的三个 crate | 保留 Zed profiling，但新版本还带来 Web tracing 与日志过滤变化，需要管理并验证另一份上游依赖。 |
| 从同一固定点 vendoring `sum_tree` | 删去七处默认空操作的 profiling 属性和测试 logger 初始化，保留算法、API、测试及现有平台补丁。采用此方案。 |

Cargo 的 Zed source patch 将 GPUI 的 `sum_tree` 解析到 `vendor/sum_tree`，锁文件因此删去三个 GPL crate 及其独占传递依赖。新副本保留 Zed 的 Apache-2.0 正文，标注修改并更新 `NOTICE`。若自行启用 Zed profiler，这七处 `sum_tree` span 今后不会出现。

`cargo-deny 0.20.2` 对三个实际发行目标分别检查完整 workspace。`licenses`、`bans`、`sources` 均通过，开启全部 workspace features 后许可证检查也通过。Windows 目标另用文本文件模拟 Git 符号链接通过许可检查。完整 `check` 仍在 `advisories` 失败，使用 RustSec `7720381ba9643c278c87f0a39c94c5e129d1522d` 与基线 `5caef2c` 比较，各目标报告的公告 ID 一致。Audit 工作流已覆盖三个发行目标的完整依赖图。

`sum_tree` 的 10 项上游测试通过，macOS 桌面 226 项测试及启动、分屏 smoke 通过。三份许可证和通知文件已在本机生成的 macOS DMG 与 tar.gz 中逐字节核对，Linux 与 Windows 打包路径完成静态核对。

GPUI 升级时先尝试移除 `sum_tree` 补丁，按[发行流程](release-process.md#4-validate-before-publication)复查三平台完整依赖图，并重跑桌面 smoke。完整资产审计继续在 [#64](https://github.com/willmove/termior/issues/64) 跟踪。

## 2026 年 10 月 26 日核对

直接依赖 `thiserror` 从 1 升到 2，`dirs` 从 5 升到 6；版本复用锁文件内已有的 2.0.18 与 6.0.0，移除旧 dirs 及其不再使用的 Windows 0.48 依赖。上游仍可能间接依赖 thiserror 1。`sysinfo` 0.31 的升级留在独立 NFR 窗口，需对照进程、RSS、启动测量结果；不把版本变化当作性能改善证据。

`thiserror` 的主要兼容变化见 [2.0.0 release](https://github.com/dtolnay/thiserror/releases/tag/2.0.0)，升级以本仓库实际编译和回归为准。

### GPUI 补丁

基线为 Zed [`3565c49dad884e8437b86a1b1beaa76bfac67fc3`](https://github.com/zed-industries/zed/commit/3565c49dad884e8437b86a1b1beaa76bfac67fc3)。本次检查的上游为 [`08cbb88a152c3751a43e853425a70e9f631a5918`](https://github.com/zed-industries/zed/commit/08cbb88a152c3751a43e853425a70e9f631a5918)。

| 本地补丁 | 上游证据与处理 |
|---|---|
| Drop 前清理全部平台 callback | 上游 `WindowsWindow::drop` 仅清理 visibility callback，不能据此删除本地清理逻辑 |
| `IsWindow` 检查避免重复销毁 HWND | 上游 Drop 仍直接调用 `DestroyWindow`；保留本地检查 |
| 缺少 Graphics Tools 时安静禁用 DXGI debug probe | 保留；升级窗口比较 `directx_devices.rs` 并在有/无 Graphics Tools 的 Windows 桌面测试 |

未确认有覆盖全部本地补丁的上游 PR；不填造关联编号。[当前窗口关闭相关 issue #55477](https://github.com/zed-industries/zed/issues/55477) 仅作相关排障线索，不代表本地问题已被修复。源码比较见 [上游 window.rs](https://github.com/zed-industries/zed/blob/08cbb88a152c3751a43e853425a70e9f631a5918/crates/gpui_windows/src/window.rs)。

升级 GPUI 前先重放设置窗口打开/关闭、主窗口失焦/恢复、重复关闭和进程退出；检查 `window not found`、无效 HWND、进程残留与渲染。再运行三平台 smoke 和 NFR 启动/体积/RSS 门禁。

### wgpu-hal 补丁

基线为 crates.io `wgpu-hal 29.0.4`，通过根 `Cargo.toml` 的 `[patch.crates-io]` 使用 `vendor/wgpu-hal`，版本不变。`src/gles/egl.rs` 在 GPUI 提供 XCB display handle、但旧 Mesa 只有 `EGL_EXT_platform_x11` 而没有 `EGL_EXT_platform_xcb` 时，回退到默认 X11 EGL display，避免误用 surfaceless 后没有可呈现窗口格式。现代 XCB 路径保持原样。桌面 OpenGL 上下文优先请求 4.5、失败时保留上游 3.3 回退，使存储缓冲 shader 与间接调用校验可使用核心能力。

`termior-ui::gpu::prepare` 同时在无可用 DRM render node 或用户偏好软件渲染时选择 Mesa EGL、llvmpipe 及 GL 4.5/GLSL 450 覆盖，且不覆盖显式环境变量。升级 wgpu 时必须比较上游 EGL 平台和上下文选择；只有上游具备等价兼容后才可移除补丁。移除前需在旧 Mesa/X11 上完成真实窗口 smoke，并在硬件 Vulkan 环境确认原路径无回归。

### GPUI wgpu 补丁

`vendor/gpui_wgpu` 来自同一 Zed revision，通过 `[patch."https://github.com/zed-industries/zed"]` 替换。`WgpuContext::instance` 尊重标准 `WGPU_BACKEND`，使软件回退只初始化 OpenGL，不再探测当前不可用的 Vulkan 驱动；未设置时仍采用上游 Vulkan + OpenGL 默认值。`RenderingParameters::new` 对 CPU OpenGL 使用单采样路径渲染，规避旧 Mesa 只按 `GL_MAX_SAMPLES` 宣告 4x MSAA、实际分配 renderbuffer 却失败的问题；硬件后端保留 4x/2x/1x 能力选择。

升级 GPUI/wgpu 时同步比较这两处。只有上游支持后端选择并正确处理旧 Mesa 的 MSAA 能力后才可移除；移除前必须重放旧 Mesa 与硬件 Vulkan 的真实窗口 smoke。

### cargo deny 的现有阻塞

升级前，cargo-deny 0.20.2 的 Windows 依赖图检查已报告许可失败：`gpui_shared_string`、`gpui_util` 缺少许可字段/可识别声明，`libbz2-rs-sys` 的 `bzip2-1.0.6` 不在允许列表，`zlog`、`ztracing`、`ztracing_macro` 声明 GPL-3.0-or-later。不能仅靠加入 GPL 或忽略未许可 crate 来宣称 MIT 项目的许可门禁通过；需要维护者核实授权或调整依赖。

### 专项复核（2026-10-30，更新 10-27 的初步结论）

最新版本、上游授权证据、最小修复、完整 Windows 依赖路径、检查结果与 GPL 选项见
[`desktop-license-review.md`](desktop-license-review.md)，机器可读快照见
[`desktop-license-evidence.json`](desktop-license-evidence.json)。

本轮实测更正此前三点：

1. `bzip2-1.0.6` 是有效 SPDX 标识；cargo-deny 0.20.2 原本因未允许而拒绝，并非无法解析。
2. 固定 revision 的 `ztracing`、`ztracing_macro` 同时含 Apache 和 GPL 许可链接，manifest
   明确声明 GPL；不能据 Apache 文件擅自推定双授权。`zlog` 只有 GPL 许可链接。
3. Linux 解析许可符号链接时，两个 GPUI crate 是缺字段警告；Windows 普通文本 checkout
   仍有识别缺口。本轮以根许可正文和 manifest hash 澄清，没有忽略 crate。

本轮新增的许可例外仅覆盖已核对发布包的 `libbz2-rs-sys@0.2.5`，通用 allow 没有扩大，
GPL 仍被拒绝。在线检查新拉取的 advisory 数据库还报告两个漏洞项；不复用旧的通过结论，
不在本轮混入升级或 ignore。#64 保持开放，需要维护者确认剩余的授权或替换策略。

完整跨平台图还需要下载当前机器未缓存的 Linux/macOS crate。本次 Windows 检查不能替代三平台完整检查；升级后的实际结果见 [issue 核对记录](github-issue-review-2026-10-26.md)。

### CI 验收与跟踪项

提交 `c06f079` 的 [CI](https://github.com/willmove/termior/actions/runs/40288463484) 三平台 Core/Desktop/Context latency、体积与 NFR 回归全部通过。[Audit](https://github.com/willmove/termior/actions/runs/40288463499) 也通过；其既有范围排除了 `termior`、`termior-ui`、`termior-ui-kit`，不能据此声称完整桌面图许可通过。完整图的既有失败保留在 [#64](https://github.com/willmove/termior/issues/64)，由维护者核实授权或替换，不变更 deny 策略以掩盖失败。
