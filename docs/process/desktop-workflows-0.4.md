# Termior 0.4 桌面验收

## 编辑与回滚

- 在空白编辑器输入中英混排文本，点击、拖选、撤销后按 Ctrl/Cmd+S。取消选址应保留内容和脏标记。让另一个写入者修改磁盘，再保存应提示冲突。用另存为保留两份内容。共享预览与源码时，只有关闭最后一个视图才需要确认。
- 大文件绘制测试使用 5 MiB Rust 文本。单元测试测量编辑到 GPUI 绘制的耗时，不能代表显示器扫描到相应像素的时间。测试命令为 `cargo test --locked -p termior-ui large_rust_edits_render_before_parser_debounce -- --nocapture`。
- 将回滚设为 50000 行，写入首中尾三个唯一标记和中文。用 Ctrl/Cmd+F 查找、切换匹配并复制，Esc 应回到原位置。启动大量输出，连续改变分栏宽度并使用中文输入法，核对每次提交只出现一次。

## 从失败命令到审阅

- 在启用 Shell 集成的终端运行失败测试，从终端右键菜单打开命令历史。选择失败记录，核对退出码、输出和被截断时保留的字节区间。选择附加，或选择修复并重试。后者使用当前配置的模型和正常的工具授权流程。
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

## 跨版本验证

在 Windows、macOS 和 Linux 的本机桌面上分别解包两个可信版本。运行 `python scripts/verify-upgrade.py 新目录 --previous 旧目录`，Python 最低版本为 3.11。Windows 目录包含 `termior.exe`，macOS 目录包含 `Termior.app`，Linux 目录包含 `bin/termior`。无图形会话的 Linux 运行器可在命令前加 `xvfb-run -a`。脚本只复制到临时目录，打印二进制 SHA-256，启动前后检查设置和中文文件，并要求两次启动均发出 `TERMIOR_SMOKE_OK`。

省略旧目录可复验同版重装。发布工作流使用本次产出的安装文件或解包目录进行同版检查，并独立检查 Windows 安装器、DMG、DEB 和 AppImage 的内容。只有传入不同版本才验证跨版本升级。此检查不涉及在线更新服务、签名身份或系统级注册表迁移。
