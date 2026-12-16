# 桌面启动复测 · 2026-12-16

在 Apple M4、macOS 27.2.1 上，对照 `60e70bc` 与本轮的 arm64 Release 可执行文件。每次直接启动独立进程，以仓库根目录为项目，使用全新的数据目录和临时 zsh 配置。对照脚本先给每版各预热一次，然后每个场景各跑 9 轮，每轮交换版本顺序。保留系统缓存，未测安装包、Dock 启动、Windows 或 Linux。

## 从启动到窗口和终端都就绪

单位为毫秒，表中是每版的中位数。每次启动分别记录首帧和终端应答，取较晚的时刻作为两者都就绪的时间，再统计中位数。

| 场景 | 首帧 | 终端应答 | 两者都就绪 | 耗时缩短 | 改善轮数 |
|---|---:|---:|---:|---:|---:|
| 默认配置 | 240.7 → 207.9 | 235.4 → 124.9 | 240.7 → 207.9 | 13.6% | 8/9 |
| 慢配置 | 240.9 → 197.4 | 391.8 → 236.4 | 391.8 → 236.4 | 39.7% | 9/9 |
| 慢 Agent | 808.6 → 200.1 | 798.5 → 119.3 | 808.6 → 200.1 | 75.3% | 9/9 |

- **首帧**沿用 [NFR-01](nfr-baselines.md) 的第二次 GPUI 帧回调标记，包含进程加载时间，最多可能多计一个刷新间隔。该测量模式会跳过文件索引和 Git 扫描。三种场景都沿用相同标记。
- **终端应答**由 zsh 在首个 `precmd` 发送光标位置查询（CSI 6 n），在收到格式正确的坐标时记录时间。它覆盖 Shell 配置、PTY 往返和终端解析。实际按键到屏幕显示的延迟需另测。
- **慢配置**在临时 `.zshrc` 增加 200 ms 等待。**慢 Agent**模拟一个等待 500 ms 后无应答退出的 ACP 服务。脚本在计时结束后还会检查恢复记录已落盘。
- **普通启动**关闭测量模式，保留文件索引和 Git 扫描。zsh 进入 `.zshrc` 的耗时从 184.6 降至 26.6 ms，终端应答从 235.2 降至 120.2 ms，缩短 48.9%。这个场景只记录 Shell 与终端时刻，未等待项目索引结束。

默认配置下，本轮 9 次首帧为 191.0–241.0 ms。预热前，首次运行新编译的可执行文件时，首帧耗时 457.7 ms，其中从进入 `main` 到窗口就绪为 133.6 ms。单次首次运行受进程加载和系统状态影响，未并入表中，也不能据此判断首次安装体验。

## 启动路径

- [工作区准备](../../crates/termior-ui/src/workspace_view/startup.rs)只读一次持久化工作区。先恢复项目授权，再让聚焦的本地 Shell 与图形初始化并行。Linux 和 FreeBSD 会先完成显示连接选择。远程连接仍需用户重连，私密会话仍隔离环境。
- [终端视图](../../crates/termior-ui/src/terminal_view.rs)建窗时可以直接显示已到达的短提示符。没有数据时立即返回。大批输出走原有后台解析路径，OSC 事件和命令跟踪按顺序消费一次。
- [macOS 字体选择](../../crates/termior-ui/src/monospace_font.rs)通过 GPUI 已依赖的 CoreText 读取字体族，保留等宽检测和回退。[语言表](../../crates/termior-i18n/src/lib.rs)按需解析。纯终端工作区延后创建编辑器补全服务。
- [任务恢复](../../crates/termior-ui/src/composer_view/session.rs)在接收新任务前记录已有任务目录。外部会话查询和日志重放在后台按顺序执行。恢复列表会稍后更新，避免扫描和修复本次启动后新建的日志。

## 交叉检查

用仓库的 `nfr-run --runs 3 --dwell-secs 20 --echo-samples 40` 独立复测，使用空白的临时 zsh 配置。每版三次取中位数。

| 指标 | 对照 → 本轮 |
|---|---:|
| 首帧（ms） | 268.0 → 215.6 |
| 事件循环入口到默认字体就绪（ms） | 47.4 → < 0.1 |
| 强制重绘帧率（fps） | 60.0 → 60.0 |
| 键入回显 P99（ms） | 18.1 → 17.9 |
| 采样期峰值 RSS（MiB） | 106.2 → 101.3 |
| Release 文件大小（字节） | 35,559,264 → 35,576,048 |

字体一项仅统计主线程还需等待的时间，两个阶段的时间戳精度为 0.1 ms。RSS 是整个应用的采样峰值，无法单独归因于字体路径。

另用 `TERMIOR_IDLE_REDRAW_PROBE=1` 交替启动三轮，在每次启动后 3.6 秒用 `ps` 采集进程常驻内存。空闲 RSS 中位数从 105.8 MiB 降至 101.0 MiB，两版在各自三次 1 秒的空闲采样中均未触发重绘。

启动、分屏、Markdown 预览和关闭设置窗口的冒烟测试在开发版和 Release 版均通过。[真实 PTY 测试](../../scripts/linux-terminal-smoke.py)在本机恢复四个窗格，每个窗格输出 50 MiB，输出前后的八次光标位置查询均成功。

## 同类工具

[Tern 的公开对比](https://web.stanford.edu/~kaicui/projects/tern/)在 M6 Mac mini、macOS 27.0、120 Hz 下分开测量 Shell 和窗口。10 次启动的窗口中位数为 Tern 177 ms、Alacritty 227 ms、WezTerm 231 ms、Ghostty 248 ms、kitty 384 ms。这里借鉴了交替测试和分开计时的方法。硬件、窗口检测方式和 Shell 探针不同，不能据此给 Termior 排名。

[kitty 的单实例模式](https://sw.kovidgoyal.net/kitty/invocation/#cmdoption-kitty-single-instance)能复用已有进程和 GPU 字形缓存，适合常驻时快速开窗。本轮聚焦新进程的首次开窗，无需后台常驻。

## 复测

在前台桌面运行，准备好对照和本轮的 Release 二进制文件。脚本只依赖 Python 3 标准库与 macOS 自带的 zsh、stty、sleep。输出包含预热值、中位数和每轮样本。

```sh
python3 scripts/compare-startup.py --runs 9 target/startup/before target/release/termior > target/startup.json
```

[测量脚本](../../scripts/compare-startup.py)中的 `shell`、`dsr`、`frame`、`both` 依次表示进入配置脚本、终端应答、首帧和两者都就绪。CI 的基线与阈值保持不变。
