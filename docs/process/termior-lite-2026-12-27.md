# Termior 轻量构建和低配桌面性能复测

2026-12-27，Windows x86_64。基线为 [a442d9b](https://github.com/willmove/termior/commit/a442d9b5d14e1effeb2fbd790045b208c8fdf03a) 的本地 Release 重建。以该版本为 A，以当前改动的 Lite 构建为 B。默认完整版也包含执行路径上的优化，保留 [FR-EDIT-02](../user/termior-spec.md) 要求的全部语法。二者沿用同一个应用标识、设置目录和更新通道，内部版本仍为 0.4.2。文件名后缀只区分本次本机构建。

## 能感知到的差异

- 输入和进度条往往只改一两行。缓存每行的背景、文字和链接后，这类操作不再逐帧重建整个视口。若整屏滚动，仍要重建可见内容。
- 查文件时，渲染线程直接读取前 80 项。查找本身在后台完成。工作区重绘不会再反复组装 AI 终端历史。
- 轻量版适合以终端为主的使用方式。经常编辑 TypeScript、Go、C/C++ 等文件时，优先使用完整版。压缩后的安装包体积差比可执行文件小，两版的内存占用也需独立测量。

## 从 Arke 借鉴了什么

参考 [Arke 0.15.1 的源码快照](https://github.com/Koimsurai/Arke/tree/cbfdc017cd677908ac17f17ef2affb103f664a15) 和[架构说明](https://github.com/Koimsurai/Arke/blob/cbfdc017cd677908ac17f17ef2affb103f664a15/docs/architecture.md)。它专注 Windows 文件管理，Termior 同时包含跨平台终端、编辑器、Git、SSH、预览与 AI。这里比较的是相似的操作路径，未对两款软件的可执行文件或速度做直接排名。实现使用 Termior 自有代码及原有依赖。

| Arke 中可验证的做法 | Termior 原有开销 | 这次的处理 |
| --- | --- | --- |
| [列表按可见行构造](https://github.com/Koimsurai/Arke/blob/cbfdc017cd677908ac17f17ef2affb103f664a15/crates/app/src/explorer/view/list.rs#L1178-L1216)，[文本预览按块读取和淘汰](https://github.com/Koimsurai/Arke/blob/cbfdc017cd677908ac17f17ef2affb103f664a15/crates/app/src/explorer/preview/text.rs#L597-L647) | 文件树已有虚拟列表，终端缓存却在每批输出后全部失效。含冒号的时间戳也可能触发全屏文本拼接 | 用终端网格的变化行更新绘制计划。在单行内先检查 `://`，再解析 HTTP(S)，用实际列位置处理中文宽字符与组合字符 |
| [搜索结果按代次校验](https://github.com/Koimsurai/Arke/blob/cbfdc017cd677908ac17f17ef2affb103f664a15/crates/app/src/explorer/search.rs#L180-L232) | 在渲染回调里复制、匹配并排序所有命中路径，最后只取前 80 项 | 每个窗口最多一项进行中的模糊搜索。查询或索引变化时丢弃旧结果，只为最新状态补算。空查询直接截取，非空查询使用固定容量的堆，分数相同时按原顺序 |
| [后台任务与界面分工](https://github.com/Koimsurai/Arke/blob/cbfdc017cd677908ac17f17ef2affb103f664a15/docs/architecture.md) | 递归监听注册可能阻塞。每个事件排入含路径的无界队列，桌面层只关心有无变化 | 后台注册监听和遍历，事件合并为一个原子标志，保留去抖和一次待处理重扫。第一次才构建浅层预览，后续刷新保留现有树 |
| [批量消息、减少通道的泛型代码](https://github.com/Koimsurai/Arke/blob/cbfdc017cd677908ac17f17ef2affb103f664a15/crates/channel/src/lib.rs#L5-L22) | PTY 已有有界通道，若每次读都额外装箱会产生新分配。全文检索逐条刷新界面 | PTY 继续按字节批处理。全文检索复用搜索器，首个命中可直接交付，随后每批最多合并 32 个就绪命中，总上限仍为 200 |
| [按依赖选择优化级别](https://github.com/Koimsurai/Arke/blob/cbfdc017cd677908ac17f17ef2affb103f664a15/Cargo.toml#L239-L261) | Termior 已有 fat LTO、单代码生成单元、剥离符号与按体积优化。进一步压缩热路径可能影响每字节吞吐 | 维持全局 `s`，除原有的 VTE 和网格外，还将 OSC 过滤、终端捕获及路径打分相关 crate 设为 3。保留线程异常展开。将附加语法表做成可选项 |

### Termior 特有的成本和边界

- [终端帧](../../crates/termior-ui/src/terminal_view.rs)在同一把锁下读取、复制并重置变化行，释放锁后才排版。上一帧仍可被绘制回调持有。新建、尺寸或色板改变、选区、历史偏移及网格报告整屏变化时重建。绘制仍会提交可见行，优化主要发生在 CPU 侧的快照与绘制准备。
- [Composer 上下文](../../crates/termior-ui/src/composer_view.rs)原来每次工作区重绘就拼接最多 300 行。现在只保存本地网格的弱引用和相关元数据，实际请求快照时才读。释放上下文锁后再锁网格，关闭终端后不延长回滚缓冲的生命周期。远程标签清空本地来源。命令输出保留原有的 32 KiB 尾部上限，结束后归还过大的缓冲容量。
- [文件索引](../../crates/termior-explorer/src/index.rs)在排序时每个路径只生成一次小写键。文件查找、全文搜索和 Composer 共享同一份只读索引，避免给每个使用者复制全套路径。构建排序键会临时占用与路径总长度相关的内存。
- [背景图](../../crates/termior-ui/src/background_image.rs)用滑动窗口求和。单次模糊的工作量随像素数增长，边缘仍按实际样本数计算。无模糊时交由 GPUI 加载。重绘不再做两次文件状态查询。未声称对无背景图的场景有加速。
- [本地化](../../crates/termior-i18n/build.rs)在构建期校验七种语言的键一致并共享键表，运行时按需构建当前语言的映射。原始 JSON 仍是维护入口，逐键测试确保译文一致。

## 桌面实测

Windows 11 Pro，Core Ultra 9 285H，约 32 GB 内存，Rust 1.100.1，x86_64 MSVC，60 Hz 帧率量级。用 PowerShell 7 单独启动测试进程，临时把其 CPU 亲和掩码设为 3，检查了工具和应用子进程确实继承该值。测试后恢复。每次运行使用单独的数据目录，按 AB、BA、AB 交替执行，表里取三次运行的中位数。应用启动测试和日志回放分开运行，期间没有并发编译。

| 指标 | 原版 A | Lite B | 判断 |
| --- | ---: | ---: | --- |
| 启动进程至首帧标记 | 224.01 ms | 217.33 ms | 首次运行波动大，尚不能确认启动改善 |
| 运行期采样峰值 RSS | 101.46 MiB | 101.09 MiB | 基本持平 |
| 强制重绘帧率 | 60 fps | 60 fps | 持平 |
| 强制重绘帧间隔 p99 | 17.7 ms | 17.8 ms | 基本持平 |
| 每轮 200 次回显的 p99 | 4.8 ms | 3.5 ms | 中位数下降 1.3 ms |
| 单窗格 50 MiB 日志吞吐 | 103.37 MiB/s | 107.25 MiB/s | 约 +3.8% |
| 单窗格帧间隔 p99 | 18.07 ms | 17.47 ms | 小幅下降 |
| 双窗格各 50 MiB 合计吞吐 | 199.90 MiB/s | 200.19 MiB/s | 基本持平 |
| 双窗格帧间隔 p99 | 17.63 ms | 17.42 ms | Lite 第一轮有 24.80 ms 长帧 |
| 双窗格完成时间差 | 1.84 ms | 2.69 ms | 增加 0.85 ms |

| 轮次 | 原版首帧 ms | Lite 首帧 ms | 原版回显 p99 ms | Lite 回显 p99 ms | 原版峰值 RSS MiB | Lite 峰值 RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 503.73 | 699.50 | 17.9 | 3.5 | 114.43 | 147.06 |
| 2 | 224.01 | 215.47 | 4.7 | 4.9 | 101.39 | 100.99 |
| 3 | 207.71 | 217.33 | 4.8 | 3.5 | 101.46 | 101.09 |

回显从写入 PTY 到收到回显的网格首次进入 render，未覆盖后续绘制、GPU 提交及显示器扫描。回放将内存中的日志送入过滤、排队、解析与渲染路径，不测磁盘或真实 shell 的持续输出带宽。NFR 探针关闭自动工作区扫描，未清空操作系统文件缓存。三轮样本不足以推断所有机器的尾延迟。额外运行 Lite 空闲探针，稳定后 10 秒内工作区重绘为 0 次，这项计数不代表整机 CPU 使用率为零。

### 保留全部语法的对照

另外按同样的方式交替运行原版和优化后默认完整版，单独重测基线。两组实验的基线已有差异，不能横向相减来估算移除语法表的速度收益。

| 三轮中位数 | 原版，第二组 | 新完整版 |
| --- | ---: | ---: |
| 首帧 | 210.94 ms | 216.87 ms |
| 运行期采样峰值 RSS | 105.95 MiB | 101.56 MiB |
| 回显 p99 | 4.9 ms | 5.1 ms |
| 强制重绘帧率 | 60 fps | 60 fps |
| 强制重绘帧间隔 p99 | 18.2 ms | 17.8 ms |
| 单窗格日志吞吐 | 107.18 MiB/s | 107.31 MiB/s |
| 双窗格日志吞吐 | 193.49 MiB/s | 200.45 MiB/s |

完整版三轮回显 p99 为 5.1、7.1、3.3 ms，对应基线 4.9、5.9、4.7 ms。首轮完整版峰值 RSS 为 150.96 MiB，需要进一步区分启动瞬态和空载常驻。原版双窗格有一轮只有 105.40 MiB/s，故不从双窗格中位数推断普遍收益。

分段看，Lite 组写入至网格更新的 p99 中位数从 4.27 ms 变为 2.90 ms，网格更新至 render 等待从 1.06 ms 变为 1.15 ms。完整版组这两段分别是 4.40 → 4.58 ms、1.15 → 1.14 ms。各段的分位点不能相加。实际按键受 shell、ConPTY 和线程调度影响较大，当前证据较强的部分是降低单行重建、文件匹配和重复扫描的 CPU 工作量，尚不能证明任意环境下的按键延迟都改善。

### 两个局部实验

1. [单行更新基准](../../crates/termior-ui/src/terminal_view.rs)在同一份新实现内比较强制全量与增量两条路径。180 列、60 行，含彩色时间戳、中文和长行，每次覆盖最后一行的一个字符。六轮，每种模式每轮 500 次，交换先后顺序。每轮平均耗时的中位数为全量 838.32 µs、增量 11.79 µs。只将 `termior-ui` 测试包设为优化级别 3，包含解析该字符和 CPU 侧的帧准备。依赖使用测试配置，不包括 GPUI 字形绘制与图形提交。这里的差距不能外推为端到端加速比。
2. [路径匹配](../../crates/termior-explorer-core/src/fuzzy.rs)对比基线的 `fuzzy_match(...).into_iter().take(80)` 和当前的 `fuzzy_match_limit(..., 80)`。同一 Release 驱动、nucleo-matcher 0.3.1，10 万条合成路径，按 `format!("crates/pkg{:03}/src/group{:04}/file{:06}.rs", i % 200, i / 100, i)` 生成，i 从 0 到 99999。预热一轮后交替执行 11 轮，每轮断言前 80 项的路径、分数和顺序相等。表中为中位数，未计入文件系统遍历与显示时间。

| 查询 | 原版 ms | 有限结果 ms |
| --- | ---: | ---: |
| 空串 | 7.354 | 0.004 |
| `src` | 14.858 | 7.040 |
| `file00123` | 3.398 | 2.817 |
| `zzz` | 2.119 | 1.595 |

## 程序和下载包的体积

相同目标、工具链、图标、许可文件和打包参数。以下均以 1 MiB = 1,048,576 字节换算。两个候选版本使用更新过构建说明的 README。三个安装包均未签名，未执行安装或发布。

| 构建 | termior.exe | ZIP | Inno Setup 安装包 |
| --- | ---: | ---: | ---: |
| 原版 A | 43.42 MiB | 13.92 MiB | 11.11 MiB |
| 优化后默认完整版 | 43.22 MiB | 13.89 MiB | 11.11 MiB |
| 优化后 Lite B | 35.62 MiB | 13.15 MiB | 10.68 MiB |
| Lite 较原版缩小 | 17.97% | 5.55% | 3.86% |

两份新构建仅切换 `full-grammars`，程序大小相差 7.60 MiB。检查 Windows PE 节表，差值中 7.17 MiB 来自只读数据段 `.rdata`，约占 94%。同一程序在 ZIP 里的压缩条目只相差 0.74 MiB。说明这部分静态表能被有效压缩。新完整版自身只小了 0.20 MiB。只缩减磁盘上的程序无法保证等量降低常驻内存。

- 默认保留 12 个语法依赖。Lite 保留 Rust、Python、JavaScript、JSON 四个。额外八个依赖对应 TypeScript/TSX、Go、C、C++、Java、HTML、CSS 和 Markdown。通过两次 `cargo tree` 确认轻量版中没有这些可选依赖。
- 这些文件仍可打开、编辑和保存，语言识别保留。Lite 不提供这些语言基于语法树的高亮、折叠和精确符号提取，仓库地图会尝试词法提取。两版均保留 Markdown 预览、SSH/SFTP、Git、AI、七种界面语言和原有数据格式。
- 逐个核对安装包及 ZIP 的 SHA-256 文件，检查 ZIP 的 CRC、文件清单和解压内容，确认其中的 exe 与本次构建逐字节相同。两版均通过打包脚本的资源验证，包括 34 个图标和 5 份许可文件。使用打包目录里的程序，在独立数据目录通过 Markdown 预览共享文档以及双分屏冒烟测试。
- 两版共享安装标识，安装可能覆盖已有版本。要并存试用，建议解压至不同目录，按需用 `TERMIOR_DATA_DIR` 指定单独的配置目录。Lite 没有独立更新源，安装上游更新后可能回到默认版。

## 构建与复测

用 PowerShell 7 在仓库根目录执行。需要稳定 Rust 工具链、Windows 原生编译依赖以及可用的交互桌面。单独构建 `termior`，避免工作区其他成员再次启用语法包。复测时把从基线提交单独构建并保存的 exe 路径传给 `-Baseline`。

```powershell
cargo build --release --locked -p termior --no-default-features
Copy-Item -LiteralPath target/release/termior.exe -Destination target/termior-lite.exe
cargo tree --locked -p termior --no-default-features -e normal --prefix none
cargo build --release --locked -p termior
cargo build --release --locked -p termior-bench --features run-harness --bin nfr-run

$common = @{
    Baseline = 'target/lean-perf/before.exe'
    Candidate = 'target/termior-lite.exe'
    Pairs = 3
}
$process = [Diagnostics.Process]::GetCurrentProcess()
$initial = $process.ProcessorAffinity
try {
    $process.ProcessorAffinity = [IntPtr]3
    ./scripts/compare-desktop.ps1 @common -EchoSamples 200
    ./scripts/compare-terminal-bulk.ps1 @common -Panes 1
    ./scripts/compare-terminal-bulk.ps1 @common -Panes 2
} finally {
    $process.ProcessorAffinity = $initial
}
./scripts/idle-redraw-smoke.ps1 -Binary target/termior-lite.exe -Seconds 10
cargo --config 'profile.test.package.termior-ui.opt-level=3' test --locked -p termior-ui --lib benchmark_single_row_frame_preparation -- --ignored --nocapture
```

正常配置下运行 `cargo test --locked --workspace --all-targets`，1,211 项通过、14 项忽略。随后补上搜索中立即按回车的测试，单独复跑默认配置界面库，271 项通过，3 项忽略。轻量版运行 `cargo test --locked -p termior-ui -p termior-editor -p termior-ai --no-default-features --lib`，441 项通过、4 项忽略。各组计数有交集。全工作区和轻量相关 crate 的 Clippy 均通过，格式和差异空白检查通过。覆盖真实 ConPTY 与输入法提交、增量和强制重建逐行对照、宽字符链接、远程上下文清空、旧搜索结果丢弃、语法回退、模糊边界及语言表一致性。已为 CI 增加 Linux 轻量版编译、编辑器测试和可选语法依赖检查，本地未执行跨平台 CI。

## 还值得继续测的部分

1. **真实虚拟机和远程桌面。** CPU 亲和只限制进程可用的逻辑处理器。它无法模拟虚拟显卡、软件光栅化、网络显示协议、内存回收和共享磁盘延迟。下一轮优先分开记录 PTY 到网格、等待帧、提交到显示的时间，并在无背景图和带模糊背景图两种配置复测。
2. **持续构建和非常大的仓库。** 文件事件已合并，但一次重扫仍要遍历整个根目录，递归监听在某些文件系统上也很贵。下一步可对文件内容更新和目录结构变化分流，遇到重命名、忽略规则变化或通知溢出时退回全量扫描。保留对文件变化、Git 状态和编辑器外部修改的检测。
3. **匹配和回显尾部。** 在结果返回前立即按回车仍会同步查一次首选项，Composer 的 @ 路径建议也仍在前台打分。普通输入不会触发前者。若超大工程仍卡顿，优先测试可取消的分段匹配和延迟打开机制。全屏刷新型 TUI、终端搜索进行中的高吞吐输出以及多窗格争用也需要单独录制。
