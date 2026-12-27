# Termior 完整版性能复测

2026-12-27，Windows 11 Pro x86_64，Rust 1.100.1。比较对象为[上一轮的默认完整版](termior-lite-2026-12-27.md) `0.4.2-perf` 与本轮默认完整版 `0.4.2-perf2`。两份程序均启用 `full-grammars`。内部版本仍为 0.4.2，沿用现有设置目录、应用标识及更新通道。后缀用于区分本地测试产物。

## 为什么选这些改动

沿用[上轮对 Arke 的分析](termior-lite-2026-12-27.md#从-arke-借鉴了什么)，这次把按变化范围更新的思路用在窗口和文件树。交互慢有几种不同原因。

- 终端在 CPU 侧缓存了行，Windows 渲染器仍会在光标或局部文字改变时清空并重画整张图。软件光栅化尤其容易在这里消耗 CPU。
- 目录事件只记录“有变化”会丢掉路径和类型。一份文件内容变化也会引发完整目录遍历、排序和可见行重建。许多 Git 操作只影响仓库状态。
- 将所有代码改成偏体积优化可能拖慢每字节都要执行的处理。初测中单窗格日志吞吐从 107.25 降到 99.96 MiB/s。因此需要单独配置终端、匹配、预览和渲染相关的编译策略，再对成品重测。

## 测量条件和可得出的结论

- 正式对照期间 Windows 会话处于锁定状态。GPUI 报告窗口活跃，系统前台采样为否。下表的稳定对照只说明应用内部开销，无法回答人在真实虚拟机上看见字符需要多少时间。单独执行的早期可见窗口跟踪只用来确认渲染路径。
- 在先前一组测试末段，WARP 增量模式曾有一轮回显 p99 为 33.6 ms，帧等待 p99 为 33.36 ms。随后本地测试记录了失焦。无法证明两者有共同原因。新增的前台检查覆盖输入时段，默认拒收失焦样本。锁屏下的独立复测显式使用 `-AllowBackground`，不把两批结果混在一起。
- 渲染脚本每种模式三轮，每轮在预热完成后持续请求刷新，取前四秒每 100 ms 一次的内存采样中位数，CPU 用进程累计时间差除以实际经过的秒数。接着从帧报告到收到 120 次真实 ConPTY 输入和退格的结果，计算进程 CPU 总耗时除以按键数，含探针等待期的进程开销。该数值不能当作单键耗时。
- 回显延时从写入 PTY 到更新过的网格首次进入 render，未包含后续绘制、GPU 提交和屏幕显示。各轮 p99 取中位数。三个样本不足以确认尾延迟在各种机器上的改善。

## Windows 虚拟显卡与 GPUI 内存

[渲染器](../../vendor/gpui_d3d11/src/directx_renderer.rs)保留深度测试和不透明矩形预绘。开发时在同一试验构建中额外测过移除深度缓冲并按顺序绘制。WARP 下工作集从 94.33 降到 78.04 MiB，但静态窗口持续请求刷新时，每秒 CPU 时间从 415 增至 1,104 ms。这条路径已移除。

所有适配器默认使用两张 BGRA8 交换缓冲。普通窗口使用 D16，超出 32,767 个矩形或设备不支持 D16 时用 D32。阴影、下划线和三类精灵的着色器和实例缓冲按首次绘制分配。改变窗口大小时先释放旧深度资源。保留原分辨率、抗锯齿、透明度、字体和背景效果。

按未对齐的表面像素计算，减少一张 BGRA8 的理论节省量为宽 × 高 × 4 字节。1920 × 1080 约 7.91 MiB，3840 × 2160 约 31.64 MiB。驱动对齐、DWM、纹理、共享内存和延迟分配都会影响实际驻留，不能把理论量直接加到进程测量值上。

当 DXGI 标记为软件或远程，或适配器名匹配 VMware SVGA、VirtualBox、Parallels Display、VirtIO、Hyper-V Video、Microsoft Remote Display 等已知标记时，开启[区域更新](../../vendor/gpui_d3d11/src/directx_renderer/damage.rs)。这是一组保守的识别规则，未覆盖所有虚拟化驱动。没有自动切换到软件显卡。

1. 在 CPU 侧比较图元参数、顺序、遮罩、纹理位置，以及矢量路径的几何、颜色和批次相对顺序，合并变化前后的包围盒，向外扩一像素处理分数缩放。上帧已成功提交且画面完全相同时跳过绘制和提交。
2. 将同一个矩形用于颜色清除、光栅裁剪和 `Present1`。在矩形里从头绘制所有相关层，避免依赖轮转缓冲中未更新的旧像素。深度仍按帧清空。相关接口约束见 [DXGI 局部呈现](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-1-2-presentation-improvements)和 [ClearView](https://learn.microsoft.com/en-us/windows/win32/api/d3d11_1/nf-d3d11_1-id3d11devicecontext1-clearview)。
3. 仅为可复用的场景保存一份图元记录。单帧图元有效数据超过 1 MiB、包含外部表面、变化面积达到 75%、改变窗口大小、恢复设备、纹理图集变动或缺少所需接口时回到整帧。这个门槛不含向量预留容量。局部提交失败会尝试整帧恢复，后续使用整帧模式。

### 软件渲染实测

WARP 是通过 [EnumWarpAdapter](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_4/nf-dxgi1_4-idxgifactory4-enumwarpadapter) 选中的 Windows 软件光栅器。此处在同一个新程序中比较三缓冲整帧 `depth` 和双缓冲增量 `incremental`，隔离绘制策略的影响。它不包含虚拟机宿主机和客户机之间的传输、远程编码、网络或显示器延迟。真实 VMware、Hyper-V、VirtualBox 和 RDP 仍须在目标环境复测。

在单独的 20 次输入跟踪中，旧策略提交了 412 个整帧。自动模式处理了 405 次绘制请求，其中 6 次整帧、39 次局部、360 次画面未变而跳过提交。两次运行的总请求数随时序略有不同。探针汇报的 FPS 衡量 GPUI 帧回调节奏，不能解读成每秒实际向显示器呈现了 60 张新画面。

| WARP，三轮中位数 | 三缓冲整帧 | 自动增量 |
| --- | ---: | ---: |
| 静态画面持续刷新，进程 CPU ms/s | 412.88 | 80.24 |
| 真实输入阶段，进程 CPU ms/键 | 12.24 | 6.51 |
| 进程工作集 MiB | 87.04 | 76.48 |
| 进程专用提交量 MiB | 30.59 | 33.45 |
| GPUI 回调频率 fps | 60 | 60 |
| 帧间隔 p99 ms | 17.5 | 17.2 |
| 回显 p99 ms | 6.4 | 8.9 |

持续请求刷新时 CPU 用量下降约 80.6%，输入阶段每键摊销的 CPU 时间下降约 46.8%。这些数字不代表空闲功耗或持续全屏滚动。工作集减少约 10.56 MiB，但专用提交量增加约 2.86 MiB。进程整体分配有波动，不能从这几轮测试把差值归因到某个单项。

回显的三组 p99 分别为 4.8 / 4.7、10.6 / 9.8、6.4 / 8.9 ms，第三轮增量模式更慢。该轮从发送到网格更新的 p99 为 5.92 / 8.50 ms，从更新到 render 的等待 p99 为 0.78 / 1.02 ms。各阶段百分位不能相加。没有观察到稳定的键入延迟改善。

### 本机显卡实测

Intel Arc 140T 使用默认硬件路径。对比上一版和本版完整版。工作集和专用提交量均为整个进程的测量值，包含运行库、业务数据与驱动映射，不能单独归因为 GPUI。

| Intel Arc 140T，三轮中位数 | 上一版完整版 | 本版完整版 |
| --- | ---: | ---: |
| 进程工作集 MiB | 97.43 | 97.61 |
| 进程专用提交量 MiB | 70.90 | 70.62 |
| 静态画面持续刷新，进程 CPU ms/s | 94.76 | 92.82 |
| 真实输入阶段，进程 CPU ms/键 | 3.776 | 3.516 |
| 帧间隔 p99 ms | 17.0 | 17.0 |
| 回显 p99 ms | 8.9 | 9.0 |

在最终程序的这组测试中，硬件显卡下进程基础内存基本持平。早期可见窗口试验构建曾测得工作集从 105.81 降至 98.27 MiB，但它与最终产物及当前显示状态均有差异，不能把那次差值当作最终版本的节省量。双缓冲降低了需要的图形资源数量，仍需在可见窗口、不同分辨率和真实虚拟机上验证进程驻留和显存变化。

## 大型工作区

- [事件合并](../../crates/termior-explorer/src/watcher.rs)区分内容写入、路径变化和全量校准。普通写入复用原索引，同时继续刷新已打开文档和 Git 数据。事件批次最多记录 256 个不同路径，超出后尝试合并到父目录。仍超限、变更范围不明、监听错误、要求重扫或忽略规则变化时回到全量。扫描期间的新事件合并进待处理批次。连续事件不会反复推迟截止时间。
- [增量索引](../../crates/termior-explorer/src/index.rs)从原根目录进入，只沿相关祖先和变化子树向下走，沿用原有忽略规则。仍需枚举沿途目录的直接子项。索引未改变的原子保存无需替换快照。新增、删除、重命名、粘贴、撤销也使用相同策略。手动刷新、切换工作区或分支、拉取合并、改变隐藏文件策略等仍支持全量更新。
- [工作区调度](../../crates/termior-ui/src/workspace_view/workspace_data.rs)在后台构造索引。达到 4,096 项时，后台还会计算可见行。界面核对代次和展开状态后再使用。暂存、提交、推送、抓取和打开 Git 评审不再主动要求文件树全扫。
- 真实结构变化仍需合并不可变快照，会复制保留的条目，时间与内存成本仍随条目数增加。删除目录还要查找其后代。单个超宽目录、频繁切换分支、失去文件事件及 Git 状态查询仍可能较慢。

在临时目录里实际创建 100 或 1,000 个同级子目录，每个目录中有 100 个文件。以已有深层索引为起点，每轮在一个子目录里新增一个文件，交替执行整树重建与局部替换。七轮均逐项比对最终条目相同。表中为不并行编译时的中位数。

| 文件数量 | 全量重建 | 局部更新 | 耗时减少 |
| ---: | ---: | ---: | ---: |
| 10,000 | 35.837 ms | 8.058 ms | 77.51% |
| 100,000 | 346.236 ms | 60.810 ms | 82.44% |

计时从调用 `FileIndex::updated` 到得到新快照，包含目录访问、排序和快照合并。排除初始索引、生成测试文件、事件轮询、去抖、可见行处理、Git 和绘制。普通内容写入不走这项结构更新。

## 包体与终端

[Release 配置](../../Cargo.toml)使用全局 `z`、fat LTO 和单代码生成单元，保留异常展开。GPUI 核心使用 `s`。终端、VTE、语法引擎、路径匹配、预览检测、目录索引和 D3D11 等有单独的速度优化。[本地预览地址检测](../../crates/termior-preview/src/lib.rs)先在原始字节中找协议前缀，普通输出跳过 UTF-8 转换和正则。跨包前缀与 URL 尾部保留，正则按需初始化并跨窗格共享。

| Windows x86_64 产物 | 上一版 | 本版 | 缩减 |
| --- | ---: | ---: | ---: |
| termior.exe | 43.22 MiB | 39.81 MiB | 7.88% |
| ZIP 便携包 | 13.89 MiB | 12.62 MiB | 9.12% |
| Inno Setup 安装包 | 11.11 MiB | 10.31 MiB | 7.18% |

默认依赖图含 Rust、Python、JavaScript、JSON、TypeScript / TSX、Go、C、C++、Java、HTML、CSS、Markdown 的 12 个语法包。未删减 SSH/SFTP、Git、AI、预览或界面语言。两个下载包均为本地未签名产物。

### 独立桌面和日志回放探针

这组测试比较本机默认硬件模式下的两份完整版。启动和输入使用 `nfr-run`，每轮 200 次 ConPTY 输入，三轮取中位数。日志回放每组五轮，每个窗格各处理 50 MiB。以上探针使用隔离配置，停用启动工作区扫描，内存中的日志回放包括排队、过滤、解析和渲染，不测磁盘或真实 shell 生成日志的带宽。

| 指标 | 上一版完整版 | 本版完整版 |
| --- | ---: | ---: |
| 启动进程至首帧标记 ms | 229.30 | 246.62 |
| 运行期间采样峰值工作集 MiB | 100.80 | 101.18 |
| 帧间隔 p99 ms | 17.0 | 17.1 |
| 200 次回显 p99 ms | 7.1 | 4.9 |
| 单窗格 MiB/s | 107.15 | 107.09 |
| 单窗格帧间隔 p99 ms | 16.89 | 16.89 |
| 双窗格合计 MiB/s | 199.93 | 200.01 |
| 双窗格帧间隔 p99 ms | 16.89 | 16.85 |
| 双窗格完成时间差 ms | 2.84 | 4.34 |

单、双窗格吞吐基本持平，双窗格的完成时间差有所增加。200 次回显的结果好于上一版，但 120 次输入的另一组没有复现这一幅度。成品空闲探针报告 10 秒内工作区重绘为 0 次，锁屏可能抑制显示请求，不能据此推断可见桌面的空闲功耗。

启动没有稳定提速。两组各出现一次超过 700 ms 的启动，进入事件循环前已分别耗时 654 和 632 ms。附加十轮交替启动探针同时设 `TERMIOR_NFR_MEASURE=1` 与 `TERMIOR_SMOKE_TEST=1`。从 main 开始至 `event_loop` 的中位数分别为 93.8 和 97.1 ms，至 `first_draw_callback` 为 143.5 和 158.4 ms。这两个阶段不含进程加载时间。后续应优先在实际低配主机上跟踪平台初始化和首次建窗开销。

[逐轮原始数据](termior-full-performance-2026-12-27.json)包含测试产物哈希、七轮索引计时和各桌面探针的测量值。

## 怎么复测

主机为 Core Ultra 9 285H、约 32 GB 内存，显示刷新约 60 Hz。在独立 PowerShell 7.4 及以上进程里运行，限制测试进程及子进程到逻辑处理器 0 和 1。每次使用独立应用数据目录，交替执行 AB 和 BA，表中取各组中位数。采用单独的测量窗口，测试期间不并行编译。未清空操作系统文件缓存。

```powershell
cargo build --locked --release -p termior
cargo build --locked --release -p termior-bench --bin nfr-run
cargo test --locked -p gpui_renderer_d3d11 --lib
cargo test --locked -p termior-explorer --lib native_write_and_rename -- --ignored --nocapture
$baseline = 'dist/termior-0.4.2-perf-windows-x86_64/termior.exe'
$candidate = 'target/release/termior.exe'
$proc = [Diagnostics.Process]::GetCurrentProcess()
$old = $proc.ProcessorAffinity
$oldDirs = $env:TERMIOR_INDEX_BENCH_DIRS
try {
    $proc.ProcessorAffinity = [IntPtr]3
    foreach ($dirs in 1000,100) {
        $env:TERMIOR_INDEX_BENCH_DIRS = "$dirs"
        cargo test --locked --release -p termior-explorer --lib benchmark_workspace_changes -- --ignored --nocapture
    }
    ./scripts/compare-windows-renderer.ps1 -Candidate $candidate -Adapter WARP -Pairs 3 -AllowBackground
    ./scripts/compare-windows-renderer.ps1 -Candidate $candidate -Baseline $baseline -Adapter Native -Pairs 3 -AllowBackground
    ./scripts/compare-desktop.ps1 -Candidate $candidate -Baseline $baseline -Pairs 3 -EchoSamples 200
    foreach ($panes in 1,2) {
        ./scripts/compare-terminal-bulk.ps1 -Candidate $candidate -Baseline $baseline -Panes $panes -Pairs 5
    }
} finally {
    $proc.ProcessorAffinity = $old
    $env:TERMIOR_INDEX_BENCH_DIRS = $oldDirs
}
./scripts/idle-redraw-smoke.ps1 -Binary $candidate -Seconds 10
```

在可见桌面上，请去掉两个 `-AllowBackground`，让测试窗口保持前台。诊断时可在[渲染对照脚本](../../scripts/compare-windows-renderer.ps1)加 `-TraceFrames`，查看整帧、局部与未变化帧计数。要让识别不到的虚拟显卡使用增量模式，在启动程序的进程环境里设置 `TERMIOR_D3D11_MODE=incremental`。若驱动出现残影，可设置 `full` 强制双缓冲整帧或 `depth` 恢复三缓冲整帧。清除变量并重新启动即可恢复自动选择。`TERMIOR_D3D11_WARP=1` 只用于显式诊断。

## 功能与回归检查

- `cargo test --locked --workspace --all-targets` 通过 1,217 项，默认忽略 16 项。另行执行了其中的 Windows 原生追加写入与重命名测试、真实文件索引基准。原生测试在写入后观察到内容事件，在重命名后收到两个端点。
- `cargo test --locked -p gpui_renderer_d3d11 --lib` 通过 10 项。WARP 渲染目标读回逐字节对照涵盖遮挡、裁剪、透明圆角、字形、下划线、矢量路径颜色和前后层、三种尺寸。另有光标插入不应污染远端行的回归测试。
- `cargo clippy --locked --workspace --all-targets -- -D warnings` 及单独的 D3D11 Clippy 检查通过。编辑器、AI 和 UI 的无默认特性库测试通过 442 项，默认忽略 4 项。
- ZIP 完整性和两份 SHA-256 校验通过。包内主程序与所测二进制逐字节相同。校验了 34 个内嵌图标及 5 份许可文件，第三方清单涵盖 507 个 Cargo 包。安装包未执行安装。便携版通过 Markdown 预览及两个真实 ConPTY 窗格的冒烟检查。
- 仅在本机 Windows x86_64 执行。没有实测 macOS、Linux、ARM64、物理低端主机或实际虚拟机。未连接真实付费模型和远程 SSH 服务做端到端测试。
