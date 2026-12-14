//! `termior-terminal` — PTY 会话 + alacritty 终端网格封装（FR-TERM）。
//!
//! 把 `portable-pty`（PTY spawn/reader/writer）与 `alacritty_terminal`（VTE 解析 +
//! 网格模型）桥接，并复用 `termior-terminal-core::OscParser` 做 OSC 7/133/777 旁路嗅探。
//!
//! 本 crate 不含 GPUI 渲染，保持可独立测试；渲染层在 `termior` 消费。
//! 对齐 spec §5.2 的 `Termior-terminal` crate 与 §6.2 FR-TERM。

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod bridge;
pub mod pty;
pub mod service;
pub mod windows_sandbox;

pub use bridge::{PtyData, TerminalBridge, TerminalEventProxy, TerminalParser, WriterHandle};
pub use pty::{
    discover_native_shells, discover_shells, discover_wsl_shells, list_wsl_distributions,
    parse_wsl_list_output, shell_kind_for_program, DiscoveredShell, PtySession, PtySessionConfig,
    SpawnError,
};
pub use service::shared_terminal_service;
pub use service::LocalTerminalService;
pub use termior_terminal_core::command::{
    CommandCapabilities, CommandCreate, CommandDigest, CommandOwner, CommandSession,
    CommandSessionId, CommandState, Controller, OutputChunk, OutputCursor, OutputRead,
    OutputStream, TerminalService, TerminalServiceError, WaitResult,
};
pub use termior_terminal_core::shell_integration::ShellKind;
pub use termior_terminal_core::{TerminalCommandRecord, TerminalContextReference};
pub use windows_sandbox::{
    app_container_available, build_command_line, delete_profile, grant_directory,
    grant_directory_with_ancestors, quote_argument, AppContainer, AppContainerError,
    ConfinedProcess, PipedConfinedProcess, APP_CONTAINER_NAME,
};
