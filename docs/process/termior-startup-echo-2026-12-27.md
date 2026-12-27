# Termior 完整版启动、内存和回显复测

2026-12-27，Windows 11 Pro x86_64。基线为[上一轮的 perf2](termior-full-performance-2026-12-27.md)，候选为 perf3。两者都使用默认 `full-grammars`、相同的窗口逻辑尺寸和完整功能。perf3 是本地测试包后缀，内部版本仍为 0.4.2，设置目录、应用标识和升级通道保持原样。

## 先确认在测什么

[原有回显探针](../../crates/termior-ui/src/terminal_view.rs)从按键入队返回开始，遇到第一批 PTY 输出后的视图渲染就结束。实测 PowerShell 会在一次输入时分两次写入。输入 `x` 时常见第一包只有 6 字节的 `CSI ?25l`，要求暂时隐藏光标。真正的字符和恢复光标在第二包。第一包就触发了唯一一次加速绘制，也提前结束了旧计时。即使旧指标很短，用户仍可能多等一次刷新。

perf3 对第一次响应仍请求快速绘制。如果收到最多 32 字节、隐藏但尚未恢复光标的响应，允许下一批短响应再请求一次。沿用焦点、250 毫秒和 4 KiB 限制，纯 OSC 元数据不消耗绘制机会。大输出继续合并，UI 不等待计时器，也不在终端确认回显前画出猜测字符。测试运行时才启用[分段时间戳](../../crates/termior-terminal/src/bridge.rs)和[提交探针](../../crates/termior-ui/src/nfr.rs)。

| 字段 | 终点或区间 |
| --- | --- |
| `echo_p99_ms` | 沿用旧口径，第一批输出后进入视图渲染 |
| `writer / pty / dispatch / parse` | 分别为写线程排队、写路径到首次读回、读回到 UI 开始处理、处理至网格就绪。每一列独立求百分位，不能相加 |
| `edit_p99_ms` | 输入位置的网格中出现 `x` 或删除后的预期变化 |
| `cell_p99_ms` | 含该变化的终端视图进入渲染 |
| `present_p99_ms` | 这一帧完成 GPUI 绘制，DXGI 的 Present 或 Present1 成功返回。未包含 DWM 合成、屏幕扫描和按键进入应用之前的时间 |

新指标仅用于单窗、单在途按键的隔离测试。未修改 shell、预测输入或改变测试字号。老版本没有字符提交时间戳，故使用同一份 perf3 开关回显策略，单独判断调度效果。保留同机 perf2 对照用于启动、内存和旧指标。

## 启动和内存的来源

- [Windows 入口](../../crates/termior/src/main.rs)在读取配置和 GPUI 建立平台时并行创建 D3D11 设备。首个会话接管结果后才使用即时上下文。设备创建失败可同步重试，设备丢失走原来的重建流程。参见 [D3D11 的线程模型](https://learn.microsoft.com/en-us/windows/win32/direct3d11/overviews-direct3d-11-render-multi-thread-intro)。
- GPUI 在确定客户区尺寸前就构造渲染器。实测原先的初始目标是 1×1，修改后首次分配直接使用 2065×1330。窗口首次绘制之前的尺寸消息只更新目标大小。保留 DirectComposition，预试中关闭它没有稳定收益。
- [DirectWrite 查询](../../crates/termior/src/windows_fonts.rs)按顺序查找用户配置和等宽候选，仍验证四种字符的字宽。系统查询失败时回退 GPUI 字体列表。避免启动时遍历全部本地化字体名，也避免要求 GPUI 反复解析不存在的字体。
- [增量渲染器](../../vendor/gpui_d3d11/src/directx_renderer.rs)在有 D3D11.1 支持的增量模式中按绘制顺序混合，不再为每个窗口保留并逐帧清空深度纹理。该尺寸的 D16 原始像素约 5.24 MiB。连续不透明矩形用专用着色器，一个批次超过八段时由普通着色器完成余下部分，限制绘制调用数。除软件、远程及已识别的虚拟适配器外，对驱动通过 [D3D11 OPTIONS2](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ns-d3d11-d3d11_feature_data_d3d11_options2) 明确报告统一内存架构的设备也启用此路径。其他显卡保持深度预绘。实际进程节省量受帧缓冲、纹理布局及驱动影响。
- [图元比较](../../vendor/gpui_d3d11/src/directx_renderer/damage.rs)按路径前后分段。光标插入使路径前的矩形数量改变时，无须把静止标签页一起重画。独立跟踪中，典型变化矩形从约 1900×132 缩至约 16×32 到 30×32，具体取决于输入位置。路径跨层时仍重绘受影响范围。
- [终端服务](../../crates/termior-terminal-core/src/command.rs)在同一把锁下检查输入权限和控制者。删除没有读者、随按键和粘贴不断增长的原始输入副本。命令记录和终端回滚功能保持原样。[输入队列](../../crates/termior-ui/src/terminal_input.rs)在入队前预留字节并在失败时归还额度，16 字节以内直接内联。PTY 输出可直接投递时省去执行器，满队列仍保持顺序和背压。

### 为什么集显也启用局部更新

先对同一份试验构建做了额外对照。当 Intel Arc 140T 保留整帧深度预绘时，三轮总工作集中位数约 98.97 MiB，比 perf2 的 98.02 MiB 高。改用同步初始化，两个单独预热样本仍为 98.59 和 98.61 MiB。随后指定 `-CandidateMode incremental`，三轮中位数降到 91.76 MiB。这是改用驱动报告的统一内存标志的依据。没有用厂商名猜测架构，也没有强制切换软件显卡。

在启用自动识别前，已用相同渲染代码单独测过一次 WARP 的分包调度。首包策略和新策略的每键 CPU 时间分别为 4.30 和 8.33 毫秒，单轮读数范围分别为 3.52–7.42 和 2.08–11.20 毫秒。每键 CPU 时间按主进程累计 CPU 时间除以按键数计算，包括整个测量区间内的其他任务和等待期间的唤醒，不能直接作为按键耗时。下表使用最后的发布文件重测。

## 成品对照

[逐轮结果、汇总与文件校验值](termior-startup-echo-2026-12-27.json)包含每次输入测试的样本数。表中取各进程结果的中位数，P99 先在每轮独立计算。全部桌面对照均通过前台检查，每个进程交替输入和删除 120 次。

### 软件渲染 WARP，4 组

| 指标 | perf2 | perf3 |
|---|---:|---:|
| 创建进程至首帧确认，ms | 150.38 | 151.23 |
| main 至首次绘制回调，ms | 107.00 | 102.50 |
| 总工作集，MiB | 83.61 | 78.81 |
| 私有工作集，MiB | 23.49 | 18.69 |
| 私有提交量，MiB | 35.97 | 28.08 |
| 请求刷新期间的帧回调，次/秒 | 60.00 | 60.00 |
| 帧回调间隔 P99，ms | 18.30 | 18.30 |
| 持续请求刷新期间 CPU 时间，ms/s | 106.35 | 89.93 |
| 键入期间 CPU 时间，ms/键 | 6.97 | 4.88 |
| 原口径回显 P99，ms | 4.30 | 4.35 |

### Intel 核显，3 组

| 指标 | perf2 | perf3 |
|---|---:|---:|
| 创建进程至首帧确认，ms | 222.43 | 196.88 |
| main 至首次绘制回调，ms | 185.40 | 158.30 |
| 总工作集，MiB | 98.14 | 91.75 |
| 私有工作集，MiB | 47.45 | 41.07 |
| 私有提交量，MiB | 67.10 | 60.90 |
| 请求刷新期间的帧回调，次/秒 | 60.00 | 60.00 |
| 帧回调间隔 P99，ms | 18.00 | 18.10 |
| 持续请求刷新期间 CPU 时间，ms/s | 93.62 | 74.21 |
| 键入期间 CPU 时间，ms/键 | 3.25 | 7.03 |
| 原口径回显 P99，ms | 3.30 | 4.90 |

### 首次绘制阶段

额外启动冒烟每种适配器各 10 组。单位为毫秒，均从 main 入口累计。

| 阶段 | WARP perf2 | WARP perf3 | 核显 perf2 | 核显 perf3 |
|---|---:|---:|---:|---:|
| 进入应用回调 | 38.45 | 35.30 | 90.10 | 80.30 |
| 准备建窗 | 41.20 | 39.80 | 92.50 | 83.15 |
| 创建窗口 | 84.15 | 82.00 | 165.20 | 128.65 |
| 窗口就绪 | 101.05 | 99.15 | 179.65 | 145.80 |
| 首次绘制回调 | 107.20 | 99.40 | 185.15 | 147.10 |

### 同一份 perf3 的回显调度对照

WARP 前台 3 组，每个策略共 360 次输入。输入位置所在单元格的变化和提交分别计数，按策略逐轮验证 120/120 次。

| 指标 | 仅首包加速 | 分包后追加一次加速 |
|---|---:|---:|
| 字符进入网格 P50，ms | 15.59 | 15.62 |
| 字符进入网格 P99，ms | 17.75 | 17.29 |
| 包含字符的视图进入渲染 P99，ms | 31.22 | 22.63 |
| 字符帧提交 P50，ms | 23.69 | 17.30 |
| 字符帧提交 P95，ms | 30.81 | 18.64 |
| 字符帧提交 P99，ms | 32.22 | 23.70 |
| 键入期间 CPU 时间，ms/键 | 4.04 | 0.65 |
| 每键百万 CPU 周期 | 19.30 | 19.22 |

### 解读

- 软件渲染时，总工作集下降约 5.7%，私有工作集下降约 20.4%，私有提交量下降约 21.9%。持续请求刷新时，每秒 CPU 时间下降约 15.4%。四组中两组首帧更快、两组更慢，创建进程至首帧确认基本持平。额外启动冒烟中 10 组有 7 组更快。
- 核显的三组首帧确认均更快，中位数缩短约 11.5%。额外启动冒烟中 10 组有 8 组更快。核显原口径的回显 P99 从 3.3 增至 4.9 毫秒，首次读回并更新网格的 P99 从 2.8 增至 4.47 毫秒。旧口径无法确定屏幕上是否已经出现字符。
- 软件渲染中，同一程序只调整分包处理，字符帧提交 P50、P95 和 P99 分别缩短约 27%、40% 和 26%。各轮 P99 为 32.22、32.21、34.74 毫秒和 23.70、32.66、19.44 毫秒。第二组新策略仍有波动，测得字符进入网格的 P99 已达 31.22 毫秒。三组中位数下，字符进入网格就用了 15.62 毫秒，此时还未绘制，无法宣称端到端稳定低于 16 毫秒。没有根据这组数据假定某个 Windows 计时器或 shell 模块是唯一原因。
- 原口径记录的是第一包。在最终 WARP 版本对照中，写线程排队、写路径与首次 PTY 回复、读回到 UI 处理、处理到网格就绪的每轮 P99 中位数分别约为 0.10、3.74、0.48、0.01 毫秒。和字符实际出现时间之间的差距，说明仅优化首包排队无法解决整段延迟。
- 每键 CPU 时间读数离散，不能据此宣称键入期间的 CPU 用量一定降低。为交叉检查，在最终分包对照中额外用 [QueryProcessCycleTime](https://learn.microsoft.com/en-us/windows/win32/api/realtimeapiset/nf-realtimeapiset-queryprocesscycletime) 统计主进程各线程执行周期。两种策略分别为每键约 19.30 和 19.22 百万周期，差约 0.4%。不把周期数换算为毫秒。

核显另做三组带周期计数的 perf2 和 perf3 对照。旧口径回显 P99 分别为 4.8 和 6.1 毫秒，每键进程 CPU 时间为 2.87 和 6.77 毫秒，百万周期数却是 17.66 和 17.13。这个反差与第一次核显测试中的计时波动都保留在原始数据里。硬件、频率和调度均可能影响计数，现有数据不足以证明首包或键入耗电得到稳定改善。

### 日志吞吐和发行包

核显下每个窗格回放 50 MiB，每种布局 3 组。单窗格中位数从 107.19 到 107.09 MiB/s，双窗格合计从 207.16 到 206.64 MiB/s。双窗格的 perf3 有一轮降到 153.61 MiB/s，另外两轮为 214.37 和 206.64 MiB/s。每轮数据量和活动窗口检查均通过，持续输出的尾部波动仍需关注。

| Windows x86_64 | perf2 | perf3 |
|---|---:|---:|
| 主程序 | 41,748,992 字节 | 41,774,592 字节 |
| 便携 ZIP | 13,235,562 字节 | 13,244,857 字节 |
| 安装程序 | 10,811,290 字节 | 10,815,757 字节 |

使用 `cargo build --release --locked -p termior`，保留原有语言、编辑、预览、SSH/SFTP、Git 和 Agent 功能。默认依赖树中仍有 12 个 Tree-sitter 语法包。主程序增加 25 KiB。未配置签名证书，两个测试包均未签名，未执行安装或发布。

## 复现与边界

测试机为 Intel Core Ultra 9 285H、32 GB 内存、Intel Arc 140T、Windows 11 Pro、175% 缩放，Rust 1.100.1 MSVC。测试进程和子进程限制在逻辑处理器 0 和 1。交替 AB、BA 使用独立配置和目录，不清空系统文件缓存，不并行编译。WARP 是这台电脑上的软件光栅化测试，无法代表不同虚拟机的显示驱动和宿主调度。NFR 模式隔离了工作区自动扫描和更新，不包含大项目恢复、网络 SSH 或用户启动脚本。终端回放由内存供给数据。

[Windows 对照脚本](../../scripts/compare-windows-renderer.ps1)同时记录总工作集、私有工作集和私有提交量。私有工作集是驻留且不共享的页面，私有提交量包含暂时不驻留的内存。前者通过 [PROCESS_MEMORY_COUNTERS_EX2](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-process_memory_counters_ex2) 获取，在不支持的系统上留空。总工作集还含共享 DLL、字体与驱动映射页。三者均为 Termior 主进程数据，未把 shell 子进程计入，也不能直接换算独立显存或 GPUI 库自身的堆大小。

使用 PowerShell 7.4 或更新版本，在可见桌面保持测试窗口前台。脚本将每轮数据与日志写入 `target/render-*`。启动冒烟会额外检查字体列表，只对照从 main 开始的同名阶段。常规测试从父进程启动计时至收到首帧确认，包含进程加载。窗口预热后持续请求刷新五秒，取前四秒采样内存和 CPU。回显测试在刷新压力结束后独立进行。

```powershell
$oldExe = 'dist/termior-0.4.2-perf2-windows-x86_64/termior.exe'
$newExe = 'dist/termior-0.4.2-perf3-windows-x86_64/termior.exe'
$process = [Diagnostics.Process]::GetCurrentProcess()
$affinity = $process.ProcessorAffinity
try {
    $process.ProcessorAffinity = [IntPtr]3
    $pair = @{ Baseline = $oldExe; Candidate = $newExe }
    ./scripts/compare-windows-renderer.ps1 @pair -Adapter Native -Pairs 10 -StartupOnly
    ./scripts/compare-windows-renderer.ps1 @pair -Adapter WARP -Pairs 10 -StartupOnly
    ./scripts/compare-windows-renderer.ps1 -Candidate $newExe -Adapter WARP -CompareEcho -Pairs 3 -EchoSamples 120
    ./scripts/compare-windows-renderer.ps1 @pair -Adapter WARP -Pairs 4 -EchoSamples 120
    ./scripts/compare-windows-renderer.ps1 @pair -Adapter Native -Pairs 3 -EchoSamples 120
    # 复核核显键入期间的进程 CPU 周期
    ./scripts/compare-windows-renderer.ps1 @pair -Adapter Native -Pairs 3 -EchoSamples 120
    foreach ($count in 1,2) {
        ./scripts/compare-terminal-bulk.ps1 @pair -Panes $count -Pairs 3
    }
} finally {
    $process.ProcessorAffinity = $affinity
}
./scripts/idle-redraw-smoke.ps1 -Binary $newExe -Seconds 10
```

诊断可在进程环境中设置 `TERMIOR_D3D11_SYNC_START=1` 使用同步创建设备，或 `TERMIOR_D3D11_MODE=incremental-depth` 保留局部更新并启用深度预绘。`full` 使用双缓冲全帧，`depth` 保留三缓冲全帧。清除变量后重启恢复自动选择。测试机以外的虚拟 GPU、设备丢失恢复和其他操作系统仍需分别实机验证。

### 验证

- `cargo test --locked --workspace --all-targets` 通过 1,222 项，0 项失败，16 项按项目配置忽略。另有 11 个基准冒烟成功。
- `cargo test --locked -p gpui_renderer_d3d11 --lib` 通过 11 项。WARP 像素读回与原深度路径逐字节对照，含多次缩放、半透明重叠、裁剪、文本、路径相对次序和长批次回退。
- 工作区与独立渲染器的 Clippy 均使用 `--all-targets -- -D warnings` 通过。格式检查通过。许可清单包含 507 个 Cargo 包。
- 从成品目录启动程序，在核显和 WARP 下分别通过 Markdown 预览、双 PTY 分屏和设置窗口关闭检查。ZIP 通过 CRC 检查，主程序与基准文件逐字节相同。34 个内嵌图标、5 份许可文件和两个包的 SHA-256 均通过核验。
- 核显与 WARP 各执行 10 秒空闲检查，工作区新增重绘均为 0 帧。
