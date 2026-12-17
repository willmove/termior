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

跨设备验收仍要在 macOS 和原生 Linux 上构建当前代码，重跑启动、空闲、编辑、终端、安装及升级测试。Windows 还需跨不同 DPI 的物理屏幕拖动窗口，使用系统输入法验证候选窗、改选、取消和提交，并执行长时间驻留测试。已有结果不能替代以上项目，也不能代表远端 Actions 已通过。
