# GPUI Kit 桌面性能复测 · 2026-12-13

这次比较的是[首次迁移到 Kit 的本地构建](../adr/0008-gpui-kit.md)和同一工作区的优化构建。两个版本都使用 GPUI Kit 0.13.0。下列结果反映整组优化的综合效果，不能推断替换某一个组件的独立收益。历史发布版 v0.3.2 只作体积参考。

## 实现

- [启动入口](../../crates/termior/src/main.rs)把早期读取的设置直接交给工作区。Windows 在创建图形设备时并行枚举字体，缓存已验证的等宽字体，交给 [Kit 初始化](../../crates/termior-ui-kit/src/lib.rs)，避免重复查找占位字体。保留明暗两套默认主题和语法配色。新增事件循环、字体、建窗前的时间点。
- [终端](../../crates/termior-ui/src/terminal_view.rs)在 Windows 前台聚焦窗口内，对至多 64 字节的输入，在 250 ms 内首次收到至多 4 KiB 的 PTY 输出时请求一次提前绘制。使用 [InvalidateRect](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-invalidaterect) 合并更新，等待实际输出进入网格，批量输出仍按原节奏绘制。键盘、输入法提交和测量探针共用写入路径。首批数据也可能包含异步输出，因此这一策略无法判断具体哪个字节对应按键。
- [图形启动](../../crates/termior-ui/src/gpu.rs)让主窗口和 SSH 提示窗口共用显示连接逻辑。Linux 在 Wayland 连接失败且存在 X11 时重试 X11，保留调用方显式设置的图形后端和软件渲染选项。没有可用显示时打印原因并退出。macOS 保留 Kit 对窗口按钮和全屏布局的留白。
- [Release 配置](../../Cargo.toml)启用体积优化、完整 LTO 和单代码生成单元，保留 panic 展开与恢复。VTE、alacritty_terminal 和 tree-sitter 单独启用速度优化。代价是增加发布构建开销。[安装脚本](../../packaging/windows/termior.iss)采用 LZMA2 ultra64 固实压缩，[便携包](../../scripts/package-release.ps1)使用标准 Deflate 的 SmallestSize。根据 [Inno Setup 压缩说明](https://jrsoftware.org/ishelp/topic_setup_compression.htm)，ultra64 使用 64 MiB 字典，安装时的解压内存需求也会增加。

## Windows 实测

Windows 11 专业版 10.0.26300，Core Ultra 9 285H，60 Hz。Rust 1.100.1，x86_64-pc-windows-msvc，Release。每轮使用独立数据目录、单个终端、同一份 [nfr-run](../../crates/termior-bench/src/bin/nfr-run.rs)，交替顺序为 AB、BA、AB。每个版本共 600 个键入样本。汇总值取三轮各指标的中位数，p99 先按轮计算。三轮适合发现大幅差异，小幅变化仅作记录。

| 指标 | 对照 | 优化后 | 变化 |
|---|---:|---:|---:|
| 完成组件与字体初始化（ms） | 235.3 | 82.8 | -64.8% |
| 进程启动到首帧（ms） | 324.7 | 176.9 | -45.5% |
| 进程峰值 RSS（MiB） | 123.12 | 117.32 | -4.7% |
| 强制重绘（fps） | 60 | 60 | 持平 |
| 帧间隔 p99（ms） | 17.7 | 18.0 | +1.7% |
| 键入回显 p99（ms） | 16.8 | 2.2 | -86.9% |
| VTE 解析吞吐（MiB/s） | 143.05 | 134.56 | -5.9% |

| 轮次 | 首帧（ms） | RSS（MiB） | 帧间隔 p99（ms） | 回显 p99（ms） |
|---|---:|---:|---:|---:|
| 对照 1 | 668.8 | 134.12 | 17.6 | 16.9 |
| 对照 2 | 324.7 | 122.86 | 17.7 | 16.4 |
| 对照 3 | 309.5 | 123.12 | 18.0 | 16.8 |
| 优化 1 | 164.2 | 117.32 | 18.2 | 2.1 |
| 优化 2 | 178.6 | 117.23 | 18.0 | 2.4 |
| 优化 3 | 176.9 | 117.48 | 17.6 | 2.2 |

首帧覆盖启动进程到应用报告首帧，系统缓存未清空。测量模式跳过工作区扫描和自动更新。RSS 为应用进程每 150 ms 采样的峰值，不含 Shell 子进程和 GPU 显存。帧率来自强制重绘。回显从 PTY 写入成功计至收到输出后的渲染回调，不含显示器扫描及系统合成，不能当作物理按键到屏幕亮起的时间。

启动阶段从 main 入口累计计时。两个版本的字体和组件初始化顺序不同，取两者都完成的时间点比较。优化版进入事件循环的中位数为 80.9 ms，组件与字体均就绪为 82.8 ms，窗口创建为 121.3 ms，运行时恢复为 125.3 ms。首轮对照版启动明显偏慢，保留全部数据，使用中位数降低影响。

优化版新增分段数据。三轮的写入至网格更新 p99 为 1.39、1.63、1.86 ms，网格更新至渲染 p99 为 1.04、1.00、0.93 ms。不同分段的 p99 不可相加。三轮回显均低于[规格](../user/termior-spec.md)中 16 ms 的目标。帧间隔 p99 中位数增加 0.3 ms，两组范围重叠，无法据此确认持续退化。

另用两版 [nfr-pty](../../crates/termior-bench/src/bin/nfr-pty.rs) 交替执行 11 轮，每轮先预热再解析约 5 MiB 合成输出。中位吞吐下降 5.9%，这是当前配置下可见的代价。该测试仅覆盖解析与网格更新，未测大文件输出时的绘制流畅度。

## Windows 分发体积

| 指标 | 对照 | 优化后 | 变化 |
|---|---:|---:|---:|
| 主程序 | 55.81 MiB | 41.24 MiB | -26.1% |
| 安装包 | 13.93 MiB | 10.64 MiB | -23.6% |
| 便携 ZIP | 18.55 MiB | 13.14 MiB | -29.2% |
| 安装文件合计 | 58.11 MiB | 43.54 MiB | -25.1% |
| 含卸载文件的安装目录（估算） | 62.37 MiB | 47.79 MiB | -23.4% |

按 1 MiB = 1,048,576 字节换算。Inno Setup 6.7.1 未签名测试包，保留图标、许可证及第三方声明。安装文件合计只计安装器复制的 7 个文件，排除便携包中的 README。估算安装目录另加现有卸载程序和记录的 4,463,041 字节。未执行安装，未计文件系统分配粒度、升级残留及用户数据。与历史 v0.3.2 的 9.95 MiB 安装包和 43.54 MiB 实测目录相比仍有差距，旧安装的文件清单也更少。

已核对安装包和 ZIP 的 SHA-256，逐文件对照 ZIP 解压结果与打包目录，确认主程序和基准测试使用的文件一致。

- 对照程序 `B71BA67C36A1218CCD52B81CE37327D9FE40C0586CB7FE8CACC30FFCE50F1A0A`
- 优化程序 `0B801FF6EDA900A308C60FD02B1B5A4DD12A9113360EF46609695A4780A8BABF`
- 安装包 `39A19395D7809A27389CED9E1DCD4219B543856E920F637C68425CE364EC6866`
- ZIP `513E9BF91A18FAF102CAB9B7887C695B6C3964D68539D1D21A29EF0A2C324D3A`

## 验证和复测

- Windows 工作区全目标测试 1,098 项通过、0 项失败、9 项忽略。首次两项 OAuth 模拟测试受系统代理影响，复测仅在测试子进程设置回环地址直连。启动、设置关闭、Markdown 预览、分屏和关闭 DirectComposition 后启动的冒烟测试通过。可见窗口空闲 15 秒重绘 0 次。
- WSL Ubuntu 24.04 的 UI 测试 206 项通过、1 项忽略。Xvfb 和 Weston 下用 Mesa 软件渲染验证 X11、Wayland、OpenGL、Vulkan 及失效 Wayland 套接字回退。另测缺少 wl_seat 的合成器可回退 X11，且无可用显示时退出码为 1。启动检查同时要求字体后端能枚举字体。未覆盖 Linux 实体 GPU、显示器热插拔及 macOS 真机。
- Windows 和 Linux 的 Clippy 通过。Windows x64、Linux x64、macOS ARM64 三个目标通过 cargo deny 检查，依赖检查无法验证 macOS 窗口行为。保留现有 [CI 基线](../baselines/nfr-baselines.json)，本机结果与托管 CI 的运行环境不同。

在覆盖 Release 目录前将对照版主程序和测量程序保存到 `target/optim-baseline-kit`。从项目根目录运行，保持测量窗口位于前台。[对比脚本](../../scripts/compare-desktop.ps1)会在 `target/desktop-comparison-*` 下保留每轮 JSON 和日志，拒绝采样不完整或失焦的轮次。

```powershell
cargo build --locked --release -p termior -p termior-bench --features termior-bench/run-harness --bins
./scripts/compare-desktop.ps1 -Baseline target/optim-baseline-kit/termior.exe -Candidate target/release/termior.exe -Harness target/optim-baseline-kit/nfr-run.exe -Pairs 3 -EchoSamples 200
./scripts/idle-redraw-smoke.ps1 -Binary target/release/termior.exe -Seconds 15
```

Linux 需要 Xvfb、Weston 和 Mesa。脚本在检测到软件 Vulkan 驱动时额外运行两项 Vulkan 检查。

```bash
xvfb-run -a -s "-screen 0 1600x1000x24" bash scripts/linux-graphics-smoke.sh ./target/debug/termior
```
