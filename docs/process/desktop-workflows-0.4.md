# Termior 0.4 桌面验收

## 编辑与回滚

- 在空白编辑器输入中英混排文本，点击、拖选、撤销后按 Ctrl/Cmd+S。取消选址应保留内容和脏标记。让另一个写入者修改磁盘，再保存应提示冲突。用另存为保留两份内容。共享预览与源码时，只有关闭最后一个视图才需要确认。
- 大文件绘制测试使用 5 MiB Rust 文本。单元测试测量编辑到 GPUI 绘制的耗时，不能代表显示器扫描到相应像素的时间。测试命令为 `cargo test --locked -p termior-ui large_rust_edits_render_before_parser_debounce -- --nocapture`。
- 将回滚设为 50000 行，写入首中尾三个唯一标记和中文。用 Ctrl/Cmd+F 查找、切换匹配并复制，Esc 应回到原位置。启动大量输出，连续改变分栏宽度并使用中文输入法，核对每次提交只出现一次。

## 从失败命令到审阅

- 在启用 Shell 集成的终端运行失败测试，从终端右键菜单打开命令历史。选择失败记录，核对退出码、输出和被截断时保留的字节区间。选择附加，或选择修复并复测。后者使用当前配置的模型和正常的工具授权流程。
- 逐块查看文件名及差异。接受第 1、3 块并拒绝第 2 块，应用后检查磁盘和相同测试的结果。可用 `cargo test --locked -p termior-ai review_two_files_three_hunks` 在临时项目离线复现失败、部分应用和复测，不需要模型密钥。
- 如果希望自己执行，可在历史中把原命令填回输入行，核对后再按 Enter。拖入文件同样只插入转义后的路径。全屏程序和含控制字符的内容不走此入口。

## 项目、分栏和 WSL

文件树支持 Ctrl/Cmd 多选、Shift 范围选择、复制、剪切和粘贴。重名时可保留两份、跳过或取消。Ctrl/Cmd+Z 撤销最近一次批量操作，已被修改的副本不会被覆盖或移除。右键文件选择在右侧打开，关闭并重新启动后检查左右两栏。用文件夹菜单在新标签打开嵌套仓库，检查项目、分支、暂存列表和历史。历史每次多加载 100 条记录，搜索范围为已加载的记录。

Windows 用户可在打开工作区时选择 `\\wsl.localhost\发行版\tmp\项目名`。WSL 终端使用相应发行版和 Linux 路径。编辑器、Git 和本地 Agent 通过 Windows 访问 UNC 工作区，任务详情显示实际主机和项目根。仅在本地项目选择 WSL Shell 不会迁移项目。新任务跟随当前项目，已固定的任务与工作树继续沿用原目标。

在 PowerShell 7 中把下面的名字改为两套已安装且有 Git 与 Bash 的发行版。验证只使用新建临时目录。

```powershell
$env:TERMIOR_TEST_WSL = 'Ubuntu,Debian'
cargo test --locked -p termior-ui --test project_targets -- --include-ignored --nocapture
```

## Windows 窗口和输入验证

在已加载 MSVC 开发环境的 PowerShell 7 中，运行 `pwsh.exe -NoProfile -File scripts/visual-smoke.ps1`。脚本使用单独的配置和临时 Git 项目，创建 5 MiB 的 Rust 文件。只有启用 `visual-smoke` 功能的测试构建包含截图入口。发布版不包含此入口。

- `target/visual-*/` 下的八张 PNG 分别展示首屏、左右分栏、窄窗口、编辑后视图、通用设置、终端、模型和关于。左上角的图标应随侧栏开关改变方向。窄窗口中核对行列、文件名、目标和分支。检查模型配置时按服务提供方、连接测试、默认模型的顺序操作。
- 打开终端设置，调整字号、行高和字体，核对预览中的中文、英文及易混淆字符。在终端字号输入框中输入越界值并切换页面，不能保存非法值。恢复字体默认值后，所选 Shell 和回滚行数应保持不变。
- `TERMIOR_EDITOR_5MIB_DRAW_P95_MS` 记录 1,000 次调用编辑控件到 GPUI 完成绘制工作的 p95，同时输出 p50 和 p99。脚本校验编辑的内容和文档版本增量。该数值不含物理键盘和显示器延迟。
- `cargo test --locked -p termior-ui --lib conpty_` 使用 Windows 伪终端和 PowerShell 7。输入法测试通过 GPUI 的输入处理器提交预编辑和确认事件，覆盖并发输出、窗口尺寸变化和回车。实际输入法的候选窗和键盘操作仍需另测。
- 在 Windows 设置 `$env:TERMIOR_TEST_BASH` 为 Git Bash 的 `bin/bash.exe` 完整路径，再运行 `cargo test --locked -p termior-terminal-core bash_reports_the_real_exit_code -- --include-ignored`。退出码应为 1、0、7，提示符的脚本不能出现在命令历史中。

## 跨版本验证

在 Windows、macOS 和 Linux 的本机桌面上分别解包两个可信版本。运行 `python scripts/verify-upgrade.py 新目录 --previous 旧目录`，Python 最低版本为 3.11。Windows 目录包含 `termior.exe`，macOS 目录包含 `Termior.app`，Linux 目录包含 `bin/termior`。无图形会话的 Linux 运行器可在命令前加 `xvfb-run -a`。脚本只复制到临时目录，打印二进制 SHA-256，启动前后检查设置和中文文件，并要求两次启动均发出 `TERMIOR_SMOKE_OK`。

省略旧目录可复验同版重装。发布工作流使用本次产出的安装文件或解包目录进行同版检查，并独立检查 Windows 安装器、DMG、DEB、RPM 和 AppImage 的内容。只有传入不同版本才验证跨版本升级。此检查不涉及在线更新服务、签名身份或系统级注册表迁移。

## 2026-12-14 本机实测

Windows x86_64，PowerShell 7，中文界面。以下时延来自测试构建，仅用于本机复验，不作为其他设备的性能承诺。

| 项目 | 实测结果 |
| --- | --- |
| 5 MiB Rust 文件，连续编辑 1,000 次 | 从编辑控件到 GPUI 绘制，p50 为 7.00 ms，p95 为 10.70 ms，p99 为 13.46 ms。版本由 1 增至 1,001，文本核对通过 |
| 补全上下文准备 | 1,000 次采样，p95 为 36.8 μs。计时不含模型推理 |
| 终端 | 50,000 行首中尾检索、复制和位置恢复通过。真实 ConPTY 下，PowerShell 退出码 7 和运行时生成的输出均出现在对应附件。Git Bash 和 WSL Bash 均能区分退出码 1、0、7 |
| 项目切换 | 本机和两个 WSL 发行版中的同名目录，读写、暂存、终端工作目录、任务根目录检查通过。专用临时发行版已注销 |
| 发布包 | 从 0.3.2 到 0.4.0 解压版的隔离升级通过，保留语言、Vim 设置和中文文件。校验了安装器及 ZIP 的 SHA-256、34 个内嵌图标和 5 份许可文档。解包后实测设置窗口关闭、双分栏和 Markdown 预览通过 |

未覆盖系统级覆盖安装、macOS 和 Linux 原生桌面安装、外部模型在线调用以及硬件键盘到屏幕的端到端测量。两文件三块的部分采纳测试使用本地临时项目和真实子进程验证失败与复测结果。
