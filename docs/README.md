# 文档地图

`docs/` 分成三层。产品规格与用户说明在 `user/`，已采纳的架构决策在 `adr/`，实施与运维过程记录在 `process/`。阶段结束后的过程记录放进 `process/archive/`，不与仍在使用的 runbook 混放。

编码代理的操作约定仍在 `agents/`（`AGENTS.md` 直接指向这里）。NFR 门禁读取的数字在 `baselines/nfr-baselines.json`，路径被 CI 固定，说明见 `process/nfr-baselines.md`。

## 用户文档 `user/`

- [Termior 0.4 用户指南](user/getting-started.md) · [English](user/getting-started.en.md) 覆盖选包、校验、安装、升级和首次使用。
- [`user/termior-spec.md`](user/termior-spec.md)：权威产品与工程规格（SDD，v0.2 草案）。
- [`user/ssh.md`](user/ssh.md)：SSH / SFTP 的使用与验证说明。
- [`user/agent-runtime.md`](user/agent-runtime.md)：Agent 扩展、权限、检查点、恢复与本地自动化的使用边界。

## 架构决策 `adr/`

单上下文仓库的 ADR 目录，编号连续，不在此目录之外另建架构决策。

- [`adr/0002-remove-embedded-webview.md`](adr/0002-remove-embedded-webview.md)
- [`adr/0003-no-gpui-component.md`](adr/0003-no-gpui-component.md)
- [`adr/0004-yolo-auto-approve-at-gate.md`](adr/0004-yolo-auto-approve-at-gate.md)
- [`adr/0005-hybrid-agent-host-architecture.md`](adr/0005-hybrid-agent-host-architecture.md)
- [`adr/0006-openssh-sessions-and-sftp.md`](adr/0006-openssh-sessions-and-sftp.md)
- [`adr/0007-i18n-embedded-json-tables.md`](adr/0007-i18n-embedded-json-tables.md)
- [`adr/0008-gpui-kit.md`](adr/0008-gpui-kit.md) · 桌面组件迁移、依赖与实测结果

领域词汇在仓库根目录的 `CONTEXT.md`。

## 过程记录 `process/`

- [Termior 完整版启动、内存和回显复测](process/termior-startup-echo-2026-12-27.md)记录 perf3 与 perf2 的同机对照、ConPTY 分包以及实际字符提交计时。
- [Termior 完整版性能复测](process/termior-full-performance-2026-12-27.md)记录 Windows 虚拟显卡局部重绘、GPUI 内存、工作区增量索引和带全部语法的发行包。
- [Termior 轻量构建和低配桌面性能复测](process/termior-lite-2026-12-27.md)记录 Arke 源码分析、双逻辑处理器下的响应测试、语法包取舍和构建方式。
- [桌面可靠性、双 WSL 与升级复验](process/acceptance-2026-12-17.md)

仍在使用的 runbook、路线和阶段验收：

- [桌面启动复测](process/desktop-startup-2026-12-16.md)记录首帧、Shell 与终端响应，以及慢配置和外部会话恢复的影响。
- [终端长帧与分屏调度复测](process/terminal-fairness-2026-12-14.md)记录单窗格、双分屏和四分屏的帧间隔、吞吐、进度差与回显复测。
- [0.4 桌面验收](process/desktop-workflows-0.4.md)覆盖编辑、回滚、命令审阅、WSL 和安装升级。
- [终端吞吐与高频绘制复测](process/terminal-throughput-2026-12-13.md)记录 50 MiB 日志回放、真实 PTY 验证、重绘压力与启动和体积复测。
- [GPUI Kit 桌面性能复测](process/gpui-kit-performance-2026-12-13.md)记录启动、回显、图形兼容性和安装体积的优化前后对比。
- [macOS 输入及提示符卡顿排查](process/macos-input-2026-12-21.md)记录窗口帧调度对照、首批输出绘制与实机回归测试。
- [第三版 macOS 实机复测](process/macos-input-v3-2026-12-21.md)记录数字标签快捷键、按键回显与首次激活的改动和四版对照。
- [第四版 macOS 实机复测](process/macos-input-v4-2026-12-21.md)记录连续输入长尾、侧栏内容显示、首次加载和同屏回归测试。
- [`process/release-process.md`](process/release-process.md)：GitHub Release 发布流程。已发布说明的归档位置见该文第 7 节。
- [`process/nightly-integration.md`](process/nightly-integration.md)：ignored 集成测试与 nightly 步骤。
- [`process/desktop-license-review.md`](process/desktop-license-review.md) 保留了 Issue #64 中旧版 Zed 依赖的许可核对记录。当前依赖见 [ADR 0008](adr/0008-gpui-kit.md)。
- [`process/dependency-maintenance.md`](process/dependency-maintenance.md)：依赖升级节奏、GPUI 补丁核对与许可门禁。
- [`process/github-issue-review-2026-10-26.md`](process/github-issue-review-2026-10-26.md)：全部开放 issue 的处理结果与人工验收清单。
- [`process/agent-acceptance-2026-10-26.md`](process/agent-acceptance-2026-10-26.md)：桌面自动操作、真实后端、故障模拟与三平台 CI 的验收证据。
- [`process/agent-acceptance-2026-10-27.md`](process/agent-acceptance-2026-10-27.md)：本轮修掉的两个 CI 红灯与新增的自动验收证据。
- [`process/nfr-baselines.md`](process/nfr-baselines.md)：NFR harness 与回归门禁。基线数字仍在 [`baselines/nfr-baselines.json`](baselines/nfr-baselines.json)。
- [`process/desktop-milestone.md`](process/desktop-milestone.md)：当前桌面交付边界。
- [`process/ai-agent-evolution-roadmap.md`](process/ai-agent-evolution-roadmap.md)：Agent M6–M10 实施索引。
- [`process/ai-agent-implementation-status.md`](process/ai-agent-implementation-status.md)：A–E 的实现证据与平台边界。勾选清单以各 OpenSpec `tasks.md` 为准。
- [`process/codex-app-server-compat.md`](process/codex-app-server-compat.md)：Codex app-server 兼容性核验。
- [`process/ai-agent-stage-b-validation.md`](process/ai-agent-stage-b-validation.md) 至 [`process/ai-agent-stage-e-validation.md`](process/ai-agent-stage-e-validation.md)：进行中阶段的验收步骤。

### 已结束的过程记录 `process/archive/`

- [`process/archive/p0-implementation-report.md`](process/archive/p0-implementation-report.md)：P0 纯逻辑阶段的历史快照。
- [`process/archive/ai-agent-stage-a-validation.md`](process/archive/ai-agent-stage-a-validation.md)：Stage A 验收。对应 change 已归档。
- [`process/archive/zed-embedded-webview-research.md`](process/archive/zed-embedded-webview-research.md)：一次性调研。决策已落入 ADR 0002。
- [`process/archive/volc-sh-claude-session-fix-bugs-20260718.md`](process/archive/volc-sh-claude-session-fix-bugs-20260718.md)：2026-07-18 的一次性排障记录。
