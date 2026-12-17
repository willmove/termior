# Termior 桌面回归与复验步骤

## 可靠性与恢复

- Windows 工作区运行 `cargo test --locked --workspace --all-targets --features termior-bench/run-harness --no-fail-fast`，另运行 `cargo clippy --workspace --all-targets --features termior-bench/run-harness,termior/visual-smoke -- -D warnings`。网络回归让本机服务在响应头前或首个流事件后停住，检查取消后服务端观察到断开。写盘测试在临时文件写入中途注入空间不足和中断，并让子进程提前退出，检查旧文档和重试。
- 将 `TERMIOR_REVIEW_SETTINGS` 指向配置好凭据的测试设置文件后运行 `cargo test -p termior-ai --features keyring-backend --lib review_two_files -- --include-ignored --nocapture`。它会向所选模型发送合成样例并可能计费。DeepSeek Flash 实测由失败子进程产生证据，模型返回三处修改，审阅逻辑接受首尾两处后子进程通过。命令证据提取与 Composer 附加另有测试，未自动点击完整界面。
- 用逗号分隔两个安装了 Bash 和 Git 的发行版名写入 `TERMIOR_TEST_WSL`，运行 `cargo test -p termior-ui --test project_targets -- --include-ignored --nocapture`。实测本地和两个独立 Ubuntu 实例的同名目录、中文文件、Git 暂存与真实 PTY。WSL 项目可为下一次内置 Agent 任务显式选择发行版，测试断言命令的发行版、工作目录和退出码。文件及 Git 仍由宿主访问 UNC 路径。
- Windows 与 WSL Ubuntu 24.04 以发布页资产的 SHA-256 校验过的 0.3.2 和 0.4.0 便携包运行 `python scripts/verify-upgrade.py NEW --previous OLD --prove-rollback`。目录须包含对应平台的可执行文件。测试在临时目录替换应用，模拟配置迁移故障，恢复旧程序和配置并重新启动，再升级。Linux 在 Xvfb 内启动 Openbox 并取消 WAYLAND_DISPLAY，使用 Mesa 软件 Vulkan 驱动。脚本在测试目录内执行回滚，不更改已安装的程序。
- Windows 打包可通过 `TERMIOR_WINDOWS_SIGNING_THUMBPRINT` 指定已配置的代码签名证书，在归档及校验前签署应用与安装包并验证签名。需要 Windows SDK 的 signtool。两份历史 Windows 可执行文件未签名。未用真实证书签名，也未在本机测试 macOS。
- 在 Windows 开发者命令环境用 PowerShell 7 运行 `scripts/visual-smoke.ps1`，再加 `-SkipBuild -LongLine` 复测 64 KiB 行。原生窗口使用独立配置。每次输入后调用绘制，测 CPU 侧耗时，不包含显示器扫描输出。常规 5 MiB 样例的 1,000 次输入 p50 / p95 / p99 为 7.45 / 10.12 / 12.37 ms。真实 ConPTY 输出和调整大小期间的输入法组合测试通过 GPUI 输入接口驱动，不代替系统候选窗人工检查。
