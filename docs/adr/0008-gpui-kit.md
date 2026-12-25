# ADR 0008 — 桌面界面统一使用 GPUI Kit

2026-12-13 采纳，取代 [ADR 0003](0003-no-gpui-component.md)。

下文保留首次迁移时的测量。后续优化结果见 [GPUI Kit 桌面性能复测](../process/gpui-kit-performance-2026-12-13.md)。

## 决策

应用入口、视图层和共享控件使用工作区提供的同一个 `gpui-kit = 1.1.0`。Cargo 依赖别名保留为 `gpui`，让宏和原生绘制路径都指向 Kit 的重导出。按 [Kit 安装说明](https://gpui-kit.com/zh-CN/docs/installation/) 和 [1.1.0 发布记录](https://github.com/longbridge/gpui-kit/releases/tag/v1.1.0) 使用配套的 GPUI Base、Component、Assets 和官方 GPUI 0.3.0。工具链固定为 [Rust 1.100.1](https://blog.rust-lang.org/releases/)，CI 和 Linux 打包镜像同步。

2026-12-25 从 0.13.0 升级。默认运行时由 GPUI Pre 0.3.16 切到官方 GPUI 0.3.0，本地平台补丁相应迁移到 `gpui_platform_macos`、`gpui_renderer_d3d11`、`gpui_renderer_wgpu` 和 `wgpu-hal 31.0.0`。工作区标签栏启用 Kit 1.1 的 `on_reorder`，只重排现有标签并保存顺序；共享按钮以既有元素 ID 设置 `accessibility_id`。首次迁移时的组件分工与性能测量仍保留在下文。

旧决策的主要约束是两套不兼容的 Zed 修订以及定制 Windows 后端。现在应用和控件由一个入口提供，窗口通过异步 `open_window` 挂载 Kit Root。快速连续打开设置、SSH 管理器或认证窗口时复用正在创建的窗口，关闭后只保留弱引用。删除旧的 Windows 与 sum_tree 补丁，Linux 软件渲染仍使用两处[兼容补丁](../../vendor/README.md)。

## 迁移范围

| 用户操作 | Kit 承担的工作 | Termior 保留的职责 |
|---|---|---|
| 打开窗口、切换主题和语言 | Root、TitleBar、窗口边框、原生按钮、TabBar、工具提示、主题与图标 | 项目目录、标签对应的运行时、切换时的焦点和平台应用标识 |
| 拆分面板和调整尺寸 | ResizeHandle 提供命中区、光标与拖动反馈，按当前分屏的实际边界计算比例 | PaneLayout、比例保存、停靠方向、双击恢复默认大小 |
| 配置应用、模型与 Agent | Input、Textarea、Switch、Checkbox、Button、ListItem、Progress、Scrollbar | 字段校验、掩码、提交与取消、权限及更新流程 |
| 终端查找、工作区命令和 SSH | Kit 输入、选择、剪贴板、输入法和滚动条 | 终端网格与 PTY 协议、候选命中、文件操作、SSH 认证。在密码、口令及 askpass 场景保留可擦除输入缓冲，避免产生通用撤销历史 |
| 浏览项目与 Git | 虚拟列表、列表行、标签和滚动条。文件树移除 500 行渲染上限，Git 侧栏移除 80/60 行显示上限 | 目录索引、可见顺序缓存、折叠、选择、版本库数据及操作。模糊查找和后端查询仍有各自的结果上限 |
| 编写代码 | Editor、IME、选区、行号、折叠、查找替换、按需排版 | ropey 文件缓冲、增量 tree-sitter、Vim、撤销历史、补全。UTF-8 字节范围转换为字符下标 |
| 审阅 Git 和 AI 修改 | Diff 按面板宽度显示统一或并排视图，保留原始文本回退 | 原始 Git 补丁、AI hunk ID、审批及写入 |
| 与 Agent 对话 | 可增高的 Textarea、MessageScroller、菜单、列表和工具栏控件。历史消息按可见范围生成，移除仅展示最后 50 条的限制 | 流式更新、附件、命令提示、跨块选择、工具调用与审批 |
| 阅读 Markdown 与使用 SFTP | 共享按钮、滚动条和视图容器 | 预览与聊天使用同一份 Markdown 语义，保留源文件联动。SFTP 保留本地与远程双栏、拖放目标、队列和确认规则 |

`termior-ui-kit` 负责应用主题、图标、间距及控件语义映射。关闭默认 feature 后只有布局与搜索等纯逻辑。主题改变时更新 Kit 的语义色和系统外观。终端、编辑器和审批仍由原来的领域模型管理，通用控件不能直接写 PTY 或执行审批。

## 升级和验证

- 按 Cargo.lock 的实际桌面依赖图检查运行时。锁文件可包含可选的 GPUI Fast 包，`cargo tree --locked -p termior -e normal` 应只有一个活跃的官方 GPUI 版本。
- UI 输入回归覆盖标签切换与关闭、Markdown 源码焦点、中文与非 BMP 选区、CRLF 文件保存和撤销、终端搜索、工作区命令及文件树第 512 行。
- 自动化时间计算使用 Jiff。按 [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html) 和 [RUSTSEC-2026-0555](https://rustsec.org/advisories/RUSTSEC-2026-0555.html) 移除 chrono 及 chrono-tz 直接依赖。测试覆盖夏令时空档、重复时间的首次执行和时间戳越界。
- 自动化任务仍每两秒轮询。面板关闭时只在工具栏上的规则数变化时请求重绘。面板展开时会跟踪磁盘用量和任务数据。任务执行、完成和审批通知独立保留。
- 许可核对与发行源文件见[依赖维护说明](../process/dependency-maintenance.md)。Linux 需在 X11 软件渲染及硬件 Vulkan 下验证窗口边框、缩放、输入法和关闭行为。macOS 需验证交通灯、快捷键和系统凭据读写。

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --features termior-bench/run-harness -- -D warnings
cargo test --locked --workspace --all-targets --features termior-bench/run-harness --no-fail-fast
cargo test --locked -p termior-ui-kit --no-default-features
cargo build --locked --release -p termior -p termior-bench --features termior-bench/run-harness --bins
target/release/nfr-run.exe --binary target/release/termior.exe --dwell-secs 22 --echo-samples 40 --runs 3
```

## 2026-12-13 Windows x64 验证

本机使用 Windows 11 专业版 10.0.26300、Core Ultra 9 285H、60 Hz 显示器。对照为本机安装的 [v0.3.2](https://github.com/willmove/termior/releases/tag/v0.3.2)，新版本为基于 `76e6d4d` 工作区的本地 Release 构建。两者间还包含其他修复、Rust 与依赖升级和打包差异，以下增减不能全部归因于 Kit。

### 下载与安装

| 项目 | v0.3.2 | Kit 构建 | 变化 |
|---|---:|---:|---:|
| Windows 安装包 | 9.95 MiB | 13.93 MiB | 约 +3.98 MiB |
| `termior.exe` | 39.25 MiB | 55.81 MiB | +16.57 MiB |
| 安装目录 | 实测 43.54 MiB | 估计 62.37 MiB | 约 +18.83 MiB |

按字节数计算差值，1 MiB = 1,048,576 字节。用 Inno Setup 6.7.1 和[项目脚本](../../scripts/package-release.ps1)生成未签名测试包。安装器共 14,607,412 字节，便携 ZIP 为 18.55 MiB，两者均已核对 SHA-256。主程序 58,524,672 字节，符合 [NFR-05](../user/termior-spec.md) 的 60 MB 要求与 CI 的 60 MiB 门槛。

[安装脚本](../../packaging/windows/termior.iss)复制的 7 个文件合计 60,931,439 字节，约 58.11 MiB。加上与原安装相同大小的卸载程序和记录 4,463,041 字节，得到目录估计值。原安装目录中只有主程序、图标和卸载文件，新版还包含许可与版权声明。未覆盖本机安装，未计文件系统分配粒度和用户数据。

### 前台性能

同一份 `nfr-run` 启动两个版本，每轮创建独立数据目录和一个终端。每个版本各跑三轮，每轮记录 5 个一秒的整窗强制重绘窗口和 40 次键入回显。除单独测量的空闲重绘外，下表为最终两组连续测试的中位数，六轮窗口均处于活动状态。此前另一次对照有一轮未取得焦点，未混入这组数据。

| 指标 | v0.3.2 | Kit 构建 | 观察 |
|---|---:|---:|---|
| 启动到首帧 | 256.0 ms | 320.5 ms | 增加约 64 ms，仍低于 Windows 的 800 ms 上限 |
| 进程峰值 RSS | 217.73 MiB | 123.11 MiB | 降低约 94.62 MiB |
| 强制重绘帧率 | 60 fps | 60 fps | 两者均达到本机刷新率 |
| 帧间隔 p99 | 17.7 ms | 17.7 ms | 结果相同 |
| 键入回显 p99 | 20.6 ms | 20.5 ms | 两者均未达到 < 16 ms |
| 可见窗口空闲 10 秒 | 5 次重绘 | 0 次重绘 | 新版另测 20 秒仍为 0 次 |

[测量程序](../../crates/termior-bench/src/bin/nfr-run.rs)采集应用进程的峰值 RSS，未统计 Shell 子进程和 GPU 显存。测量模式会跳过工作区扫描与自动更新。结果无法代表大型项目的长期空载内存。首帧含进程启动，不清空系统缓存。在本机的启动阶段日志中，到达 `app_init` 的中位耗时从 151.3 ms 增至 234.0 ms，后续优化应先拆分平台初始化与组件、字体注册耗时。

[回显探针](../../crates/termior-ui/src/terminal_view.rs)从写入 PTY 计到收到输出后的渲染。按[最近秩法](../../crates/termior-ui/src/nfr.rs)，40 个样本的 p99 等于最大值。旧版各轮为 20.6、23.2、17.0 ms，新版为 17.0、20.5、21.8 ms。两者中位数的差异小于轮次波动。另用 `--dwell-secs 45 --echo-samples 200 --runs 1` 各补测一轮，两个版本均收齐 200 个样本，旧版 p99 为 16.7 ms，新版为 17.0 ms。现有结果不足以判断回显有改善，后续需分段测量 PTY 返回与下一帧等待时间。

### 验证范围

- Windows 工作区全目标测试 1,094 项通过，0 项失败，9 项按原配置跳过，涉及外部 Agent、在线更新、SSH 服务和系统凭据。另跑关闭默认 feature 的 UI 基础库测试 19 项通过。格式、Clippy、二进制大小检查均通过。
- 最终 Release 验证了启动渲染、设置窗口关闭、Markdown 预览、分屏和 Shell 菜单，探测到 7 个 Shell 选项并成功创建第二个终端。三帧启动探针依赖可见窗口，隐藏窗口试跑曾超时。空闲探针也改用可见窗口，以免跳过呈现时误判。复测命令为 `pwsh -File scripts/idle-redraw-smoke.ps1 -Binary target/release/termior.exe -Seconds 10`。
- Windows、Linux x64、macOS ARM64 三个目标的 `cargo deny` 公告、许可、版本限制与来源检查通过。三个目标均生成第三方许可清单。Linux 和 macOS 的原生编译、交互和性能仍需在相应平台验证。
