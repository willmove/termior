# Termior 桌面回归与复验步骤

## 可靠性与恢复

- Windows 工作区运行 `cargo test --locked --workspace --all-targets --features termior-bench/run-harness --no-fail-fast`，另运行 `cargo clippy --workspace --all-targets --features termior-bench/run-harness,termior/visual-smoke -- -D warnings`。网络回归让本机服务在响应头前或首个流事件后停住，检查取消后服务端观察到断开。写盘测试在临时文件写入中途注入空间不足和中断，并让子进程提前退出，检查旧文档和重试。
- 将 `TERMIOR_REVIEW_SETTINGS` 指向配置好凭据的测试设置文件后运行 `cargo test -p termior-ai --features keyring-backend --lib review_two_files -- --include-ignored --nocapture`。它会向所选模型发送合成样例并可能计费。DeepSeek Flash 实测由失败子进程产生证据，模型返回三处修改，审阅逻辑接受首尾两处后子进程通过。命令证据提取与 Composer 附加另有测试，未自动点击完整界面。
- 用逗号分隔两个安装了 Bash 和 Git 的发行版名写入 `TERMIOR_TEST_WSL`，运行 `cargo test -p termior-ui --test project_targets -- --include-ignored --nocapture`。实测本地和两个独立 Ubuntu 实例的同名目录、中文文件、Git 暂存与真实 PTY。WSL 项目可为下一次内置 Agent 任务显式选择发行版，测试断言命令的发行版、工作目录和退出码。文件及 Git 仍由宿主访问 UNC 路径。
- Windows 与 WSL Ubuntu 24.04 以发布页资产的 SHA-256 校验过的 0.3.2 和 0.4.0 便携包运行 `python scripts/verify-upgrade.py NEW --previous OLD --prove-rollback`。目录须包含对应平台的可执行文件。测试在临时目录替换应用，模拟配置迁移故障，恢复旧程序和配置并重新启动，再升级。Linux 在 Xvfb 内启动 Openbox 并取消 WAYLAND_DISPLAY，使用 Mesa 软件 Vulkan 驱动。脚本在测试目录内执行回滚，不更改已安装的程序。
- Windows 打包可通过 `TERMIOR_WINDOWS_SIGNING_THUMBPRINT` 指定已配置的代码签名证书，在归档及校验前签署应用与安装包并验证签名。需要 Windows SDK 的 signtool。两份历史 Windows 可执行文件未签名。未用真实证书签名，也未在本机测试 macOS。
- 在 Windows 开发者命令环境用 PowerShell 7 运行 `scripts/visual-smoke.ps1`，再加 `-SkipBuild -LongLine` 复测 64 KiB 行。原生窗口使用独立配置。每次输入后调用绘制，测 CPU 侧耗时，不包含显示器扫描输出。常规 5 MiB 样例的 1,000 次输入 p50 / p95 / p99 为 7.45 / 10.12 / 12.37 ms。真实 ConPTY 输出和调整大小期间的输入法组合测试通过 GPUI 输入接口驱动，不代替系统候选窗人工检查。

## 工作区、性能及可选功能

| 测试 | 结果与范围 |
| --- | --- |
| Windows 全工作区 | 第一轮通过 1,162 项，第二轮通过 1,167 项。另行启用真实模型、WSL 和 Python 服务用例。依赖其他凭据或环境的忽略项不计入通过数。 |
| 编辑器压力 | 每行 64 KiB 的 5 MiB 文件在 Windows 连续编辑 1,000 次。未折行时 150 秒超时，加长测试时限后 p95 为 136.93 ms。后台检测超过 8 KiB 的行并自动视觉折行后，两次 p95 为 25.85 和 27.48 ms。保存内容保持原换行。 |
| GPUI 原生窗口 | `scripts/visual-smoke.ps1 -Cycles 2000` 完成标签切换与绘制，常规 5 MiB 文件 p95 为 8.83 ms。最后调整窄窗口标签跟随滚动后再测为 10.87 ms，UI 单独回归通过 246 项，另启用真实 LSP 用例通过。验证保存布局再打开后保留脏文档，截图检查命令面板、图片和设置。进程内以 1、1.25、1.5、1.75、2 倍缩放绘制。另做 10,000 次最近工作区切换测试。 |
| 真实命令行 | 启动 Windows 程序并传入含中文、空格和 `:2:5` 的文件路径。临时工作区保存了编辑器标签与正确文件路径。另用单元测试验证行列解析。 |
| Git | 在父仓库和嵌套仓库中测试第 101 条以后的提交、作者、独立分支的正文匹配。空查询仍以当前 HEAD 为准，输入条件后扫描本地分支、远程跟踪分支和标签。 |
| LSP | 在隔离环境安装 python-lsp-server 和 pyflakes，设置 `TERMIOR_PYLSP` 后运行 `cargo test -p termior-ui --lib lsp::tests -- --include-ignored`。真实服务返回函数名、位置和未定义名称诊断。 |
| Linux PTY | WSL Ubuntu 上 0.4.0 发布包在 Openbox 与 Xvfb 下运行 `python3 scripts/linux-terminal-smoke.py BINARY --panes 4`，处理 209,715,200 字节，收到 8 次应答。两个临时发行版已清理。 |

## 2026-12-17 追加复验

- Windows 全工作区测试通过 1,168 项，13 项默认跳过。另行运行 Git Bash、真实 Python LSP、OpenSSH、SFTP、端口转发、临时凭据存取、双 WSL 和更新包下载。Codex 预览版按预期被拒绝，稳定版 0.137.0 与 Agent Host 的标准输入输出握手通过。未用 Codex 或 OpenCode 执行付费模型任务。
- 在单独的工作区副本中，用 GPUI 测试上下文调用真实的终端、Composer 和差异审阅组件。PowerShell 经 ConPTY 返回 7，捕获失败输出并附加，隔离配置中的 DeepSeek Flash 提议修改两个合成文件。测试限定工具、路径和内容，接受首尾两处、拒绝中间一处后，同一终端重跑命令返回 0。界面事件由测试代码驱动。另以合成消息实测 Windows 的原生通知发送接口，并断言两段含中文和 XML 特殊字符的通知文本保持原样。
- Windows 与 WSL Ubuntu 24.04 从当前源码构建发布程序，分别通过启动、设置窗口关闭、分栏、Markdown 预览、从 0.4.0 便携包升级与注入故障后回滚。两平台都实际下载并校验了已发布的安装包，未覆盖本机安装。Linux 使用 Xvfb、Openbox、Mesa 软件 Vulkan，四个 PTY 共处理 200 MiB 输出并收到 8 次应答。Linux 的 GPUI 后端不支持导出场景 PNG。
- Windows 原生窗口完成 100,000 次标签切换，约 18 分钟。第 100 秒后私有内存约 242–247 MiB，最后三分钟句柄保持在 469，线程数为 34。并行构建时常规 5 MiB 文件绘制 P95 达 118.38 ms，单独复测常规文件与超长行文件分别为 9.08 ms 和 25.66 ms，两轮都保留了全部 1,000 次输入。

### 同机性能和待验收项

桌面程序使用 `nfr-run --dwell-secs 20 --echo-samples 40 --runs 3`。表中列出三轮中位数，RSS 取每轮采样峰值。空闲内存另行采样。

| 环境 | 冷启动 ms | RSS MiB | FPS | 按键回显 P99 ms |
| --- | ---: | ---: | ---: | ---: |
| Windows 本机，已发布 0.4.0 | 227.93 | 119.59 | 144 | 10.0 |
| Windows 本机，当前构建 | 221.91 | 117.68 | 144 | 13.0 |
| Ubuntu，WSL 软件渲染，当前构建 | 106.72 | 161.52 | 63 | 14.6 |

- Windows 本机两版峰值 RSS 均超过托管运行器的 60 MiB 基线加 20% 容差，按原配置运行的本地门禁均报告失败。同机新版峰值比已发布版低 1.91 MiB。未修改基线。空闲重绘最初两次观察到 136 和 10 帧，未确定触发源。独立复测时，诊断版和发布版各连续 300 秒零重绘，发布版 60 次工作集采样为 104.1–104.5 MiB。
- Linux 性能门禁通过，60 秒空闲零重绘，空闲 RSS 约 161.8 MiB。相同环境的 0.4.0 为 162.6 MiB。两者均超过 NFR-04 的 150 MB 目标，需在原生 Linux 和硬件加速环境复测。
- [首轮桌面 CI](https://github.com/willmove/termior/actions/runs/50027133835) 的 Windows、Linux、macOS 三项均通过。macOS 托管运行器实测冷启动 528 ms、59 FPS、回显 P99 21.7 ms，仍需对照 NFR-01 至 NFR-03 在 Apple Silicon 实机复验。
- 仍待验证跨物理屏幕的 DPI 切换、系统输入法候选窗与改选、首次用户操作、长时间驻留，以及各平台签名安装包的安装与升级。进程内缩放、模拟输入和便携包覆盖的是各自的测试场景。

### 桌面性能专项复测

对照为 `ef2bcf1`。同机新旧发布程序均使用隔离配置和上述三轮命令，Linux 再按反向顺序各测三轮。以下为每组的中位数。NFR 探针、基线、容差和产品目标保持原样。

| 平台与执行顺序 | 峰值 RSS 旧 → 新（MiB） | 冷启动旧 → 新（ms） | FPS 旧 → 新 | 回显 P99 旧 → 新（ms） |
| --- | ---: | ---: | ---: | ---: |
| Windows 本机，先旧后新 | 121.11 → 118.15 | 236.64 → 236.36 | 48 → 48 | 12.9 → 10.7 |
| Ubuntu 24.04 WSL，先旧后新 | 161.94 → 158.89 | 124.37 → 151.32 | 62 → 62 | 15.2 → 15.1 |
| Ubuntu 24.04 WSL，先新后旧 | 162.08 → 159.05 | 101.45 → 101.76 | 62 → 63 | 15.0 → 15.1 |

- Windows 空闲工作集单独采样从 116.00 降到 112.71 MiB。原托管门禁在这台机器上两次均因 RSS 超过 72 MiB 失败。发布版 120 秒空闲零重绘。本轮两版均为 48 FPS，低于 60 FPS 目标。独立运行的原生窗口测试完成 2,000 次标签切换，5 MiB 文件的 1,000 次编辑全部保留，绘制 P95 为 13.92 ms。
- WSL 使用 Xvfb、Openbox 和 Mesa 软件 OpenGL。两种顺序均节省约 3 MiB，四组门禁通过。60 秒空闲零重绘，12 次采样的 RSS 为 159.10–159.16 MiB。进程映射中仅 LLVM 共享库就驻留约 61 MiB。Linux 仍超过 150 MB 目标，需要原生硬件加速环境复验。另测 Wayland、失效连接回退到 X11、软件 Vulkan 和四路 PTY 共 200 MiB 输出，收到全部 8 次应答。
- Direct3D 图集 4 项和 WGPU 渲染器 55 项测试通过，包括大图独占纹理、首张纹理溢出后继续使用旧图元和 4,096 个矩形触发实例缓冲扩容后的像素校验。WGPU 测试环境见 [图形后端补丁](../../vendor/README.md)。
- [上一轮 macOS 托管运行](https://github.com/willmove/termior/actions/runs/50037146714) 回显 P99 为 20.5 ms，写入到网格不足 0.5 ms，主要耗时在等待下一帧。新路径只在活动窗口的焦点终端收到按键后的首个短响应时申请提前绘制。冷启动时并行查询 Metal 设备和系统字体，复用同一次字体查询，仍由 GPUI 校验等宽字体并呈现。[首轮优化后的 macOS 桌面任务](https://github.com/willmove/termior/actions/runs/50058955957/job/154324411310) 回显 P99 为 2.7 ms，三轮分别为 2.4、2.7 和 3.6 ms。冷启动中位数仍为 321 ms，其中建窗耗时 75.1 ms。后续用相同的首帧终点对照三个版本。

#### macOS 同机复测

[手动对照工作流](../../.github/workflows/compare-macos.yml) 以当前提交为候选，输入一个基线和可选的中间版本，均用本分支祖先的完整 SHA。轮换顺序，确保每个版本在每个位置的次数相同。脚本用同一个 `nfr-run` 每版启动六次，每次使用独立数据目录并采集 40 次回显。日志保留每次数据与中位数，原有 CI 门禁仍独立运行。对照脚本也可在本机运行，例如 `python3 scripts/compare-desktop-startup.py <nfr-run> <旧版程序> <新版程序>`。

[第一组](https://github.com/willmove/termior/actions/runs/50079352876) 与 [第二组](https://github.com/willmove/termior/actions/runs/50089100373) 各完成 18 次有效启动。每组在同一台 Mac 上测三个版本，各版本合并 12 个样本，包含首次运行。表中时间为中位数，单位 ms。首个绘制回调从进入 main 计时，发生在绘制前。完整冷启动从创建进程计时，到首次呈现后的标记为止。

| 版本 | 字体同步等待 | 建窗 | 首个绘制回调 | 完整冷启动 | 回显 P99 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 原版 `ef2bcf1` | 7.90 | 75.15 | 240.30 | 305.74 | 20.00 |
| 保留的字体与回显调整 `95532a3` | 0.05 | 70.45 | 231.65 | 323.07 | 2.30 |
| 额外并行构建 Metal 管线 `6ae574c` / `999693d` | 0.05 | 70.75 | 231.25 | 370.06 | 2.00 |

三版 FPS 中位数均为 60。字体查询的主线程等待减少，首个绘制回调提前约 8.65 ms，回显达到 NFR-02。完整冷启动的两组基线为 310.87 和 305.74 ms，保留方案为 336.16 和 318.23 ms。现有样本未证明完整冷启动提速，NFR-01 的 300 ms 目标仍需在物理 Apple Silicon 设备上复验。额外并行构建 Metal 管线未带来稳定收益，已移除对应的 Apple 后端补丁。保留上游的同步管线构建、原首帧标记和全量验收门禁。
