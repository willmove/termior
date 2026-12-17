# Termior 0.4 用户指南

[English](getting-started.en.md) · [下载 v0.4.0](https://github.com/willmove/termior/releases/tag/v0.4.0) · [最新版本](https://github.com/willmove/termior/releases/latest)

## 选对下载文件

在 GitHub 发行页展开 **Assets**。文件名由版本、系统、处理器和格式组成。例如，使用 Apple 芯片的 Mac 请选择 `termior-0.4.0-macos-aarch64.dmg`。带有 `sources` 的压缩包和 GitHub 自动生成的 Source code 供编译或查看源码使用。

| 系统 | 如何确认处理器 | 下载文件中的标识 | 推荐格式 |
| --- | --- | --- | --- |
| Windows 10 22H2 及以上 | 设置 → 系统 → 关于 → 系统类型，基于 x64 的处理器 | `windows-x86_64` | `-setup.exe` 或便携版 `.zip` |
| Windows 11 ARM64 | 同一位置显示基于 ARM 的处理器 | `windows-aarch64` | `-setup.exe` 或便携版 `.zip` |
| macOS 13 及以上 | 苹果菜单 → 关于本机，显示 Apple 芯片 | `macos-aarch64` | `.dmg` 或 `.tar.gz` |
| macOS 13 及以上 | 关于本机显示 Intel 处理器 | `macos-x86_64` | `.dmg` 或 `.tar.gz` |
| Linux | `uname -m` 显示 `x86_64` | `linux-x86_64` | `.deb`、`.rpm`、`.AppImage` 或 `.tar.gz` |
| Linux | `uname -m` 显示 `aarch64` | `linux-aarch64` | 同上 |

Linux 需要 glibc 2.31 及以上、X11 或 Wayland 桌面和可用的图形驱动。可运行 `getconf GNU_LIBC_VERSION` 查看版本。AppImage 随包提供部分共享库，仍依赖宿主机的 glibc 和图形驱动。32 位系统和仅有 musl 的环境没有对应的预编译包。

## 核对 SHA-256

把安装包和同名的 `.sha256` 文件放在同一目录，在该目录中执行对应命令。以下示例按需替换文件名。校验只能确认文件与公布的摘要一致，请从项目的 GitHub 发行页获取下载。校验失败时停止安装，检查版本和架构后重新下载。

**Windows，PowerShell 7**

```powershell
$file = 'termior-0.4.0-windows-x86_64-setup.exe'
$expected = ((Get-Content -LiteralPath "$file.sha256" -Raw) -split '\s+')[0]
if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $expected) {
    throw 'SHA-256 校验失败'
}
'校验通过'
```

**macOS**

```sh
shasum -a 256 -c termior-0.4.0-macos-aarch64.dmg.sha256
```

**Linux**

```sh
sha256sum -c termior-0.4.0-linux-x86_64.deb.sha256
```

## 安装与启动

- **Windows** 运行安装程序，或将整个 ZIP 解压到新目录后运行 `termior.exe`。安装程序未签名，系统可能提示无法验证发布者。使用 ARM64 设备且此前安装了 x64 版时，首次切换请手动下载 ARM64 包。
- **macOS** 打开 DMG，把 `Termior.app` 拖入“应用程序”。使用压缩包时先完整解压，再移动应用。若系统拦截打开，请核实来源和校验结果，并按 [Apple 的说明](https://support.apple.com/zh-cn/102445)处理。遇到文件损坏或恶意软件警告时停止安装。
- **Linux** 按发行版选择下面的一种方式。以当前目录中的文件为例，安装后可在应用菜单打开 Termior，或运行 `termior --workspace "$PWD"`。

| 适用环境 | 安装或启动命令 |
| --- | --- |
| Debian、Ubuntu 等 | `sudo apt install ./termior-0.4.0-linux-x86_64.deb` |
| Fedora 等使用 DNF 的系统 | `sudo dnf install ./termior-0.4.0-linux-x86_64.rpm` |
| openSUSE | `sudo zypper install ./termior-0.4.0-linux-x86_64.rpm` |
| AppImage | `chmod +x termior-0.4.0-linux-x86_64.AppImage && ./termior-0.4.0-linux-x86_64.AppImage` |
| tar.gz | `tar -xzf termior-0.4.0-linux-x86_64.tar.gz && ./termior-0.4.0-linux-x86_64/bin/termior` |

ARM64 用户将表中的 `x86_64` 全部替换为 `aarch64`。若软件包管理器报告依赖不满足，请保留系统依赖检查并尝试 AppImage。若 FUSE 不可用，可运行 `./termior-0.4.0-linux-x86_64.AppImage --appimage-extract`，然后执行 `./squashfs-root/AppRun`。
直接解压 tar.gz 时需要系统提供动态库。在 Debian 或 Ubuntu 上，若启动报告缺少 `libxkbcommon-x11.so.0`，可运行 `sudo apt install libxkbcommon-x11-0`，也可改用 DEB 让包管理器解析依赖。

## 第一次使用

1. **打开项目。** 用“打开文件夹”选择项目目录。文件树和 Git 侧栏跟随当前标签页的项目。在终端执行 `cd` 只改变 Shell 工作目录。Windows 用户可打开 `\\wsl.localhost\发行版\home\用户名\项目`，在对应发行版中启动终端。编辑器、Git 与本地 Agent 仍通过 Windows 访问该目录。
2. **分栏工作。** 默认用 Ctrl+D 向右分栏，Ctrl+Shift+D 向下分栏，Ctrl+W 关闭当前窗格。macOS 将这些快捷键中的 Ctrl 换为 Cmd。可在文件树右键选择在右侧打开文件，重启时可恢复编辑器和终端的混合布局。退出前请保存修改并处理运行中的命令。
3. **找回终端输出。** Ctrl/Cmd+F 搜索回滚内容，Esc 返回原位置。启用 Shell 集成后，在终端右键打开“命令历史”，可以核对失败命令的退出码和保留的输出。选择“回填命令，不执行”后，检查内容再按 Enter。
4. **按需配置模型。** 编辑和终端无需 AI 密钥。打开“设置 → 模型”，选择服务提供方和模型，按需保存 API 密钥并测试连接。使用“修复并复测”前确认输出中没有敏感信息，检查当前模型、项目目录和审批模式。可在审阅页逐块处理修改。详见 [Agent 使用说明](agent-runtime.md)和 [SSH / SFTP 指南](ssh.md)。

## 命令面板、文件与布局

- 按 **Ctrl+Shift+P**（macOS 使用 **⌘⇧P**）或点击标题栏的放大镜。输入操作名称、项目路径或标签名称，用方向键选择，回车执行，Esc 返回。可以在设置中重新绑定。
- 在命令行运行 `termior "目录/示例 文件.py:12:4"` 打开已有文件，行和列从 1 开始。省略列时定位到行首。数字后缀与已有文件名冲突时优先使用原文件名。
- 在本地编辑器或终端标签中搜索“向右分栏”或“向下分栏”，可加入终端、空白编辑器或指定文件。有路径的编辑器可并排查看文件 Git 改动，Markdown 可并排阅读。选择“保存当前标签布局”并输入独立名称。通过“打开布局”在新标签恢复。此操作保存路径和分栏，不保存未写盘的文字、命令或后台任务。私密终端和远程会话不进入布局和最近工作区。
- 选择终端检测出的本地网址后，在预览页确认并在系统浏览器打开。PNG、JPEG、WebP 和 GIF 在应用中显示静态预览。文件最大 16 MiB，最长边 8192 像素，最多 1600 万像素。
- 可选的 Python 符号与诊断要求本机已有可信的 `pylsp`，建议安装 Pyflakes。启动前把 `TERMIOR_PYLSP` 设为服务器可执行文件的绝对路径。打开 Python 文件，从命令面板选择“Python 符号与诊断”，再选择符号或问题跳转。该命令启动本地进程并发送当前文档，包括未保存的修改，限 1 MiB。仅在信任的项目中使用。
- 设置中的 Agent 页可检查名称、提示词及工具列表，再定位到默认对话模型。需要联机验证时，点击“测试连接”。在 WSL 项目中可为下次内置任务选择发行版，已运行的任务保留原环境。

## 从旧版升级

保存文件、结束终端任务并退出旧版。若想保留回退选项，先备份项目和应用数据目录。默认设置文件为 `Termior-settings.json`，密钥保存在系统凭据库中。

| 系统 | 默认数据目录 |
| --- | --- |
| Windows | `%APPDATA%\app.termior.Termior` |
| macOS | `~/Library/Application Support/app.termior.Termior` |
| Linux | `$XDG_DATA_HOME/app.termior.Termior`，默认 `~/.local/share/app.termior.Termior` |

“设置 → 关于 → 检查更新”查找版本号更高的稳定版，下载与当前程序架构匹配的 Windows 安装程序、macOS DMG 或 Linux DEB。安装需要手动确认。Linux 上若系统未安装图形化软件安装器（如 GNOME Software），Termior 会在文件管理器中定位已校验的 DEB，可在终端执行 `sudo apt install <安装包路径>` 完成安装。使用 RPM、AppImage 或便携版时，请从发行页下载并校验相同格式的新版本，按上述步骤更新。可在“关于”中关闭自动下载。升级后检查语言、快捷键、项目和终端设置，确认无误再清理旧版备份。
