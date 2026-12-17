//! PTY 会话封装（FR-TERM-01/05/06/07）。
//!
//! 基于 `portable-pty`：openpty → spawn shell → 暴露 reader/writer/resize。
//! spawn 时注入 shell integration（OSC 7 cwd / OSC 133 prompt 边界），复用
//! `termior_terminal_core::shell_integration` 生成的脚本片段。

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{CommandBuilder, MasterPty, PtySize};
#[cfg(windows)]
use termior_terminal_core::shell_integration::windows_to_wsl_path;
use termior_terminal_core::shell_integration::{ShellIntegrationSnippets, ShellKind};
use thiserror::Error;

// Graphics tuning chosen for the desktop must not change how programs
// launched from its terminals render. Capture only defaults we supplied,
// never settings that were already in the user's login environment.
#[cfg(target_os = "linux")]
static RENDERER_DEFAULTS: std::sync::OnceLock<&'static [(&'static str, &'static str)]> =
    std::sync::OnceLock::new();

/// Called once at startup, before starting any PTY.
#[cfg(target_os = "linux")]
pub fn exclude_renderer_defaults_from_ptys(defaults: &'static [(&'static str, &'static str)]) {
    let _ = RENDERER_DEFAULTS.set(defaults);
}

#[cfg(target_os = "linux")]
fn remove_renderer_defaults(mut cmd: CommandBuilder, defaults: &[(&str, &str)]) -> CommandBuilder {
    for &(key, value) in defaults {
        if cmd.get_env(key) == Some(std::ffi::OsStr::new(value)) {
            cmd.env_remove(key);
        }
    }
    cmd
}

/// PTY spawn 或 IO 失败。
#[derive(Debug, Error)]
pub enum SpawnError {
    #[error("pty open failed: {0}")]
    Open(String),
    #[error("spawn failed: {0}")]
    Spawn(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("shell integration write failed: {0}")]
    Integration(String),
}

/// PTY 会话配置：选择 shell、初始尺寸、工作目录。
#[derive(Debug, Clone)]
pub struct PtySessionConfig {
    /// Explicit user-owned remote session; never passed through a local shell.
    pub remote: Option<termior_ssh::Connection>,
    /// Desktop-managed common authentication for terminal and Explorer.
    pub auth_session: Option<termior_ssh::auth::Session>,
    /// None 时按平台探测默认 shell。
    pub shell: Option<ShellKind>,
    /// Optional executable path/name. Manual shell settings use this field.
    pub shell_program: Option<String>,
    /// Keep shell integration opt-in so the plain interactive shell remains the reliability
    /// baseline while integration evolves independently.
    pub shell_integration: bool,
    /// Whether the child receives the full application environment. Private terminals retain
    /// only the small set of variables required to locate and start the user's shell.
    pub inherit_environment: bool,
    pub rows: u16,
    pub cols: u16,
    pub cwd: Option<String>,
    /// Authorization granted when the workspace was explicitly opened. A configured cwd that is
    /// not inside this registry is dropped (spawn falls back to the default directory) so a bad
    /// cwd can never kill the terminal, while unauthorized directories stay unused (FR-SEC-04).
    pub workspace_auth: Option<termior_security::workspace::WorkspaceAuthRegistry>,
    /// Optional WSL distribution name (Windows, FR-WS-06). When set, the PTY spawns into that
    /// distribution via `wsl.exe -d <distro>` instead of a native Windows shell. Ignored on
    /// non-Windows. [`ShellKind::Bash`] is assumed inside a distribution.
    pub wsl_distribution: Option<String>,
}

impl Default for PtySessionConfig {
    fn default() -> Self {
        Self {
            remote: None,
            auth_session: None,
            shell: None,
            shell_program: None,
            shell_integration: false,
            inherit_environment: true,
            rows: 24,
            cols: 80,
            cwd: None,
            workspace_auth: None,
            wsl_distribution: None,
        }
    }
}

/// 一个活的 PTY 会话：持有 master、writer、child 与 shell integration 临时目录。
///
/// reader 由 [`crate::bridge::TerminalBridge`] 在独立线程里消费（`take_reader`），
/// 故此处不持有 reader。`integration_dir` 让注入脚本在会话存活期间不被清理。
/// child 句柄可由 [`PtySession::take_child`] 取走交给退出监听线程（阻塞 `wait`），
/// 会话侧保留 `clone_killer` 得到的 killer，kill 能力不受影响。
pub struct PtySession {
    remote: bool,
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
    child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
    /// spawn 时解析出的实际 shell 类型（含 WSL 改写与平台默认探测）。
    shell_kind: ShellKind,
    /// 是否为 WSL 会话。
    is_wsl: bool,
    /// 保持 shell integration 脚本文件存活；drop 时随会话清理。
    _integration_dir: Option<tempfile::TempDir>,
    _auth_session: Option<termior_ssh::auth::Session>,
    #[cfg(windows)]
    _job: WindowsJob,
}

impl PtySession {
    /// 打开 PTY 并 spawn shell，按配置注入 shell integration。
    pub fn spawn(config: &PtySessionConfig) -> Result<Self, SpawnError> {
        #[cfg(windows)]
        let _spawn_guard = conpty_spawn_lock()
            .lock()
            .map_err(|_| SpawnError::Spawn("ConPTY spawn lock poisoned".into()))?;
        let pty_system = portable_pty::native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: config.rows,
                cols: config.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| SpawnError::Open(e.to_string()))?;

        let wsl = config.wsl_distribution.clone();
        let inferred_kind = config
            .shell_program
            .as_deref()
            .and_then(shell_kind_from_program);
        // 在 WSL 发行版里，默认 shell 是 Linux 的；把 Windows 原生探测（pwsh/powershell/cmd）
        // 过滤掉，只有用户显式选了 bash/zsh/fish 才尊重，否则按 Bash（WSL 发行版的通用默认）。
        let wsl_native_kind = |kind: ShellKind| match kind {
            ShellKind::Bash | ShellKind::Zsh | ShellKind::Fish => Some(kind),
            ShellKind::Pwsh | ShellKind::PowerShell | ShellKind::Cmd => None,
        };
        let kind = if wsl.is_some() {
            config
                .shell
                .or(inferred_kind)
                .and_then(wsl_native_kind)
                .unwrap_or(ShellKind::Bash)
        } else {
            config.shell.or(inferred_kind).unwrap_or_else(default_shell)
        };
        // 在 WSL 里，尊重用户显式设置的 Linux shell 程序；否则用按 kind 推出的可执行名。
        // 若用户设了 Windows shell（pwsh/powershell/cmd），上面已把 kind 改写成 Bash，
        // 这里同样丢弃那个 Windows 程序名，避免 `wsl.exe ... -- powershell` 的矛盾组合。
        let program = if wsl.is_some() {
            config
                .shell_program
                .as_deref()
                .filter(|p| {
                    wsl_native_kind(shell_kind_from_program(p).unwrap_or(ShellKind::Cmd)).is_some()
                })
                .map(String::from)
                .unwrap_or_else(|| shell_program(kind))
        } else {
            config
                .shell_program
                .clone()
                .unwrap_or_else(|| shell_program(kind))
        };
        let known_integration_kind =
            config.shell.is_some() || inferred_kind.is_some() || config.shell_program.is_none();
        let integration_enabled = config.shell_integration && known_integration_kind;
        log::info!(
            "PTY spawning shell: {:?} ({program}), integration={integration_enabled}, wsl={:?}",
            kind,
            wsl
        );
        let (cmd, integration_dir) = build_command(kind, &program, integration_enabled, config)?;
        #[cfg(target_os = "linux")]
        let cmd =
            remove_renderer_defaults(cmd, RENDERER_DEFAULTS.get().copied().unwrap_or_default());

        // child spawn 在 slave 上（CommandBuilder 按值消费）。
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| SpawnError::Spawn(e.to_string()))?;

        #[cfg(windows)]
        let mut child = child;

        #[cfg(windows)]
        let job = match child
            .process_id()
            .ok_or_else(|| SpawnError::Spawn("spawned shell has no process id".into()))
            .and_then(WindowsJob::for_process)
        {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                return Err(error);
            }
        };

        // 关键：spawn 后释放 slave 句柄，否则 PTY 不回 EOF、reader 可能挂死（spec 技术要点）。
        drop(pair.slave);

        let writer = pair
            .master
            .take_writer()
            .map_err(|e| SpawnError::Open(format!("take_writer: {e}")))?;

        let killer = child.clone_killer();

        Ok(Self {
            remote: config.remote.is_some(),
            master: pair.master,
            writer: Arc::new(Mutex::new(writer)),
            killer,
            child: Some(child),
            shell_kind: kind,
            is_wsl: wsl.is_some(),
            _integration_dir: integration_dir,
            _auth_session: config.auth_session.clone(),
            #[cfg(windows)]
            _job: job,
        })
    }

    /// 本会话实际使用的 shell 类型（spawn 时解析的终值）。
    pub fn shell_kind(&self) -> ShellKind {
        self.shell_kind
    }

    /// 是否为 WSL 会话。
    pub fn is_wsl(&self) -> bool {
        self.is_wsl
    }

    pub fn is_remote(&self) -> bool {
        self.remote
    }

    /// 克隆 reader（在调用方线程里 read PTY 输出）。可多次克隆。
    pub fn take_reader(&self) -> Result<Box<dyn Read + Send>, SpawnError> {
        self.master
            .try_clone_reader()
            .map_err(|e| SpawnError::Open(format!("try_clone_reader: {e}")))
    }

    /// 写句柄（线程安全包装，供键盘转发并发写入）。
    pub fn writer(&self) -> Arc<Mutex<Box<dyn Write + Send>>> {
        Arc::clone(&self.writer)
    }

    /// resize 终端尺寸。
    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), SpawnError> {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| SpawnError::Io(std::io::Error::other(e.to_string())))
    }

    /// 取走子进程句柄（一次性）：由调用方线程阻塞 `wait()` 监听退出。
    /// 之后 [`PtySession::kill`] 仍有效（killer 是独立克隆的句柄）。
    pub fn take_child(&mut self) -> Option<Box<dyn portable_pty::Child + Send + Sync>> {
        self.child.take()
    }

    /// 尝试 kill 子进程。
    pub fn kill(&mut self) -> Result<(), SpawnError> {
        let result = self
            .killer
            .kill()
            .map_err(|e| SpawnError::Spawn(format!("kill: {e}")));
        self.release_auth();
        result
    }
    pub fn release_auth(&mut self) {
        self._auth_session = None;
        if self.remote {
            self._integration_dir = None;
        }
    }
}

/// 按平台探测默认 shell（FR-TERM-05）。
/// Unix 跟随 `$SHELL`（zsh/bash/fish）；Windows 依次探测 pwsh → powershell → cmd。
pub fn default_shell() -> ShellKind {
    if cfg!(windows) {
        if which("pwsh").is_ok() {
            ShellKind::Pwsh
        } else if which("powershell").is_ok() {
            ShellKind::PowerShell
        } else {
            ShellKind::Cmd
        }
    } else {
        match std::env::var("SHELL").ok().as_deref() {
            Some(s) if s.contains("zsh") => ShellKind::Zsh,
            Some(s) if s.contains("fish") => ShellKind::Fish,
            Some(s) if s.contains("bash") => ShellKind::Bash,
            _ => ShellKind::Bash,
        }
    }
}

#[cfg(windows)]
fn conpty_spawn_lock() -> &'static Mutex<()> {
    static LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[cfg(windows)]
pub(super) struct WindowsJob(isize);

#[cfg(windows)]
impl WindowsJob {
    pub(super) fn for_process(pid: u32) -> Result<Self, SpawnError> {
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };

        // SAFETY: All handles are checked for null, the information pointer and length match the
        // Windows structure, and ownership is transferred into WindowsJob only after assignment.
        unsafe {
            let job: HANDLE = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(SpawnError::Spawn(
                    std::io::Error::last_os_error().to_string(),
                ));
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const std::ffi::c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                let error = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(SpawnError::Spawn(error.to_string()));
            }
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                let error = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(SpawnError::Spawn(error.to_string()));
            }
            let assigned = AssignProcessToJobObject(job, process);
            CloseHandle(process);
            if assigned == 0 {
                let error = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(SpawnError::Spawn(error.to_string()));
            }
            Ok(Self(job as isize))
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsJob {
    fn drop(&mut self) {
        // SAFETY: This is the unique owned job handle; closing it triggers KILL_ON_JOB_CLOSE.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(
                self.0 as windows_sys::Win32::Foundation::HANDLE,
            );
        }
    }
}

/// 构造 spawn 命令：落盘 shell integration 脚本，设置程序/args/env。
///
/// 返回 `(CommandBuilder, Option<TempDir>)`；tempdir 由调用方持有以保持脚本存活。
fn build_command(
    kind: ShellKind,
    program: &str,
    integration_enabled: bool,
    config: &PtySessionConfig,
) -> Result<(CommandBuilder, Option<tempfile::TempDir>), SpawnError> {
    if let Some(remote) = &config.remote {
        let invocation = remote
            .profile
            .invocation(remote.kind)
            .map_err(|error| SpawnError::Spawn(error.to_string()))?;
        let mut cmd = CommandBuilder::new(invocation.program);
        if config.auth_session.is_some()
            && remote.profile.authentication != termior_ssh::Authentication::Agent
        {
            cmd.args([
                "-o",
                "PreferredAuthentications=publickey,password,keyboard-interactive",
            ]);
        }
        let mut batch_dir = None;
        if let Some(transfer) = &remote.transfer {
            if remote.kind != termior_ssh::SessionKind::Sftp {
                return Err(SpawnError::Spawn(
                    "Transfers require an SFTP session".into(),
                ));
            }
            let batch = transfer
                .batch()
                .map_err(|error| SpawnError::Spawn(error.to_string()))?;
            let dir = tempfile::tempdir()?;
            let file = dir.path().join("transfer.sftp");
            std::fs::write(&file, batch)?;
            // Explicitly retain PTY authentication despite sftp's batch default.
            // First SSH option wins, so this precedes -b's implicit BatchMode=yes.
            cmd.args(["-o", "BatchMode=no", "-N", "-b"]);
            cmd.arg(file);
            batch_dir = Some(dir);
        }
        cmd.args(&invocation.args);
        cmd.env("TERM", "xterm-256color");
        cmd.env("TERM_PROGRAM", "Termior");
        if remote.profile.use_saved_credentials || config.auth_session.is_some() {
            // Only non-secret metadata crosses the environment boundary. The helper
            // reads the OS vault and replies over OpenSSH's private stdout pipe.
            if batch_dir.is_none() {
                batch_dir = Some(tempfile::tempdir()?);
            }
            let Some(askpass_dir) = batch_dir.as_ref() else {
                return Err(SpawnError::Spawn(
                    "ssh askpass temp directory missing after creation".into(),
                ));
            };
            let askpass_path = askpass_dir.path();
            let helper = std::env::var_os("TERMIOR_SSH_ASKPASS_EXE")
                .map(std::path::PathBuf::from)
                .unwrap_or(std::env::current_exe()?);
            cmd.env("SSH_ASKPASS", helper);
            cmd.env("SSH_ASKPASS_REQUIRE", "force");
            cmd.env("TERMIOR_SSH_ASKPASS", "1");
            cmd.env(
                "TERMIOR_SSH_ASKPASS_PROFILE",
                serde_json::to_string(&remote.profile)
                    .map_err(|e| SpawnError::Spawn(e.to_string()))?,
            );
            cmd.env("TERMIOR_SSH_ASKPASS_STATE", askpass_path);
            cmd.env("TERMIOR_SSH_ASKPASS_CANCEL_DIR", askpass_path);
            if let Some(session) = &config.auth_session {
                let endpoint = session.register(askpass_path)?;
                cmd.env(
                    "TERMIOR_SSH_AUTH_ENDPOINT",
                    serde_json::to_string(&endpoint)
                        .map_err(|e| SpawnError::Spawn(e.to_string()))?,
                );
            }
        } else {
            cmd.env("SSH_ASKPASS_REQUIRE", "never");
        }
        if let Some(cwd) = resolve_cwd(config) {
            cmd.cwd(cwd);
        }
        return Ok((cmd, batch_dir));
    }
    if config.wsl_distribution.is_some() {
        return build_wsl_command(kind, integration_enabled, config);
    }
    build_native_command(kind, program, integration_enabled, config)
}

/// 构造原生（非 WSL）shell 命令。
fn build_native_command(
    kind: ShellKind,
    program: &str,
    integration_enabled: bool,
    config: &PtySessionConfig,
) -> Result<(CommandBuilder, Option<tempfile::TempDir>), SpawnError> {
    let mut cmd = CommandBuilder::new(program);
    if !config.inherit_environment {
        let retained = private_environment();
        cmd.env_clear();
        for (key, value) in retained {
            cmd.env(key, value);
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "Termior");

    let snippets = integration_enabled
        .then(|| termior_terminal_core::shell_integration::snippets_for(kind))
        .flatten();
    let integration_dir = match snippets {
        Some(snippets) => {
            let tempdir = tempfile::tempdir()
                .map_err(|e| SpawnError::Integration(format!("shell integration tempdir: {e}")))?;
            write_snippet_files(tempdir.path(), &snippets)?;
            apply_integration(&mut cmd, &snippets, tempdir.path(), kind);
            Some(tempdir)
        }
        None => None, // cmd 等无 shell integration 的 shell
    };

    if let Some(cwd) = resolve_cwd(config) {
        cmd.cwd(cwd);
    }

    Ok((cmd, integration_dir))
}

/// 构造 WSL 命令（Windows, FR-WS-06）。spawn `wsl.exe -d <distro> --cd <cwd> -- bash <args>`，
/// 让 shell integration 在 Linux 发行版里生效。
#[cfg(windows)]
fn build_wsl_command(
    kind: ShellKind,
    integration_enabled: bool,
    config: &PtySessionConfig,
) -> Result<(CommandBuilder, Option<tempfile::TempDir>), SpawnError> {
    let distro = config.wsl_distribution.as_deref().unwrap_or_default();
    let mut cmd = CommandBuilder::new("wsl.exe");
    cmd.arg("-d");
    cmd.arg(distro);
    if let Some(cwd) = resolve_cwd(config) {
        cmd.arg("--cd");
        if let Some((host, linux)) =
            termior_terminal_core::shell_integration::wsl_project(std::path::Path::new(&cwd))
        {
            if !host.eq_ignore_ascii_case(distro) {
                return Err(SpawnError::Spawn(format!(
                    "WSL project belongs to {host}, not {distro}"
                )));
            }
            cmd.arg(linux);
        } else {
            cmd.arg(cwd);
        }
    }
    cmd.arg("--");
    cmd.arg(shell_program(kind));

    let snippets = integration_enabled
        .then(|| termior_terminal_core::shell_integration::snippets_for(kind))
        .flatten();
    let integration_dir = match snippets {
        Some(snippets) => {
            let tempdir = tempfile::tempdir()
                .map_err(|e| SpawnError::Integration(format!("shell integration tempdir: {e}")))?;
            write_snippet_files(tempdir.path(), &snippets)?;
            apply_wsl_integration(&mut cmd, &snippets, tempdir.path(), kind);
            Some(tempdir)
        }
        None => None,
    };
    Ok((cmd, integration_dir))
}

#[cfg(not(windows))]
fn build_wsl_command(
    _kind: ShellKind,
    _integration_enabled: bool,
    _config: &PtySessionConfig,
) -> Result<(CommandBuilder, Option<tempfile::TempDir>), SpawnError> {
    Err(SpawnError::Spawn(
        "WSL distributions are only supported on Windows".into(),
    ))
}

/// `wsl.exe --cd` 接受 Windows 路径并自动转换；shell 内部读取的 rcfile / ZDOTDIR 需要是
/// `/mnt/<drive>/...` 形式，由 [`windows_to_wsl_path`] 转换。
#[cfg(windows)]
fn apply_wsl_integration(
    cmd: &mut CommandBuilder,
    snippets: &ShellIntegrationSnippets,
    tempdir: &std::path::Path,
    kind: ShellKind,
) {
    match kind {
        ShellKind::Bash => {
            let rcfile = windows_to_wsl_path(&tempdir.join("termior-bashrc.sh"));
            cmd.arg("--rcfile");
            cmd.arg(rcfile);
        }
        ShellKind::Zsh => {
            if let Some(real) = std::env::var_os("ZDOTDIR") {
                cmd.env("TERMior_REAL_ZDOTDIR", real);
            }
            cmd.env("ZDOTDIR", windows_to_wsl_path(tempdir));
        }
        ShellKind::Fish => apply_fish_xdg_config(cmd, tempdir, true),
        ShellKind::Pwsh | ShellKind::PowerShell | ShellKind::Cmd => {
            // PowerShell/Cmd 在 WSL 里通常不适用，跳过 integration wrapper。
        }
    }
    for (k, v) in &snippets.env {
        cmd.env(k, v);
    }
}

/// 决定 spawn 实际使用的 cwd（FR-SEC-04）。
///
/// 无效 cwd 不应让整个终端 spawn 失败：**丢弃 cwd（继承默认目录）严格安全于
/// 使用它**——授权检查依旧强制，只是降级为告警而非报错。丢弃场景：
/// - 未授权（不在 [`WorkspaceAuthRegistry`]，或未提供注册表）；
/// - 目录不存在（Windows 上过期 cwd 会让 ConPTY spawn 直接失败）。
///
/// 已授权且存在的 cwd 原样使用。
fn resolve_cwd(config: &PtySessionConfig) -> Option<String> {
    let cwd = config.cwd.as_ref()?;
    let authorized = config
        .workspace_auth
        .as_ref()
        .is_some_and(|registry| registry.is_authorized(cwd));
    if !authorized {
        log::warn!("PTY cwd is not authorized; spawning without a cwd: {cwd}");
        return None;
    }
    if !std::path::Path::new(cwd).is_dir() {
        log::warn!("PTY cwd is not an existing directory; spawning without a cwd: {cwd}");
        return None;
    }
    Some(cwd.clone())
}

/// Keep the platform variables required to resolve executables, home directories and temporary
/// files without leaking arbitrary application/session variables into a private terminal.
fn private_environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    std::env::vars_os()
        .filter(|(key, _)| private_environment_key(key))
        .collect()
}

fn private_environment_key(key: &std::ffi::OsStr) -> bool {
    let key = key.to_string_lossy();
    [
        "PATH",
        "HOME",
        "USERPROFILE",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
        "SHELL",
    ]
    .iter()
    .any(|allowed| key.eq_ignore_ascii_case(allowed))
}

/// shell 可执行名。
fn shell_program(kind: ShellKind) -> String {
    match kind {
        ShellKind::Zsh => "zsh".into(),
        ShellKind::Bash => "bash".into(),
        ShellKind::Fish => "fish".into(),
        ShellKind::Pwsh => "pwsh".into(),
        ShellKind::PowerShell => "powershell".into(),
        ShellKind::Cmd => "cmd".into(),
    }
}

/// 按 shell 类型应用注入参数与环境（FR-TERM-06）。
fn apply_integration(
    cmd: &mut CommandBuilder,
    snippets: &ShellIntegrationSnippets,
    tempdir: &std::path::Path,
    kind: ShellKind,
) {
    match kind {
        ShellKind::Zsh => {
            // ZDOTDIR 四件套：把临时目录设为 ZDOTDIR，让 zsh 读我们的 .zshenv/.zshrc。
            // 真实用户配置通过 TERMior_REAL_ZDOTDIR / HOME 回退 source（见 snippets）。
            if let Some(real) = std::env::var_os("ZDOTDIR") {
                cmd.env("TERMior_REAL_ZDOTDIR", real);
            }
            cmd.env("ZDOTDIR", tempdir);
        }
        ShellKind::Bash => {
            // bash：--rcfile <临时 rcfile>。
            let rcfile = tempdir.join("termior-bashrc.sh");
            cmd.arg("--rcfile");
            cmd.arg(rcfile);
        }
        ShellKind::Pwsh | ShellKind::PowerShell => {
            // `-File` alone exits after running the wrapper. Flags must precede the script path;
            // tokens after `-File <path>` are script arguments rather than host options.
            //
            // `-ExecutionPolicy Bypass` 只作用于本进程：Windows 客户端默认策略是
            // Restricted，会拦截 `-File` 加载注入脚本（Windows PowerShell 5.1 无
            // 安装器写策略，必然踩中；PS7 也可能在未设 RemoteSigned 的机器上踩中）。
            // 与 VS Code shell integration 的做法一致。
            let profile = tempdir.join("profile.ps1");
            cmd.arg("-NoProfile");
            cmd.arg("-NoExit");
            cmd.arg("-ExecutionPolicy");
            cmd.arg("Bypass");
            cmd.arg("-File");
            cmd.arg(profile);
        }
        ShellKind::Fish => apply_fish_xdg_config(cmd, tempdir, false),
        ShellKind::Cmd => {
            // cmd 不支持 shell integration。
        }
    }
    for (k, v) in &snippets.env {
        cmd.env(k, v);
    }
}

/// 把注入脚本写到临时目录；`fish/config.fish` 等嵌套路径需要先建父目录。
fn write_snippet_files(
    tempdir: &std::path::Path,
    snippets: &ShellIntegrationSnippets,
) -> Result<(), SpawnError> {
    for (name, content) in &snippets.files {
        let path = tempdir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, content)?;
    }
    Ok(())
}

/// fish：把临时目录设为 `XDG_CONFIG_HOME`，真实用户配置经 `TERMior_REAL_XDG_CONFIG_HOME` 回退。
fn apply_fish_xdg_config(cmd: &mut CommandBuilder, tempdir: &std::path::Path, wsl: bool) {
    if let Some(real) = std::env::var_os("XDG_CONFIG_HOME") {
        let value = if wsl {
            wsl_visible_path(std::path::Path::new(&real))
        } else {
            real
        };
        cmd.env("TERMior_REAL_XDG_CONFIG_HOME", value);
    }
    if wsl {
        cmd.env("XDG_CONFIG_HOME", wsl_visible_path(tempdir));
    } else {
        cmd.env("XDG_CONFIG_HOME", tempdir);
    }
}

fn wsl_visible_path(path: &std::path::Path) -> std::ffi::OsString {
    #[cfg(windows)]
    {
        windows_to_wsl_path(path).into()
    }
    #[cfg(not(windows))]
    {
        path.as_os_str().to_os_string()
    }
}

/// 一个可供用户选择启动的 shell 条目（设置页下拉与新建终端选择器共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveredShell {
    /// 本机原生 shell：`program` 为解析后的可执行路径（spawn 直接可用）。
    Native { program: String },
    /// WSL 发行版（Windows）：经 `wsl.exe -d <distribution>` 启动，发行版内
    /// 默认按 Bash 处理（见 [`PtySession::spawn`]）。
    Wsl { distribution: String },
}

/// 探测本机可选择的 shell（设置页下拉与新建终端选择器共用）。
///
/// 原生部分见 [`discover_native_shells`]（即时）；WSL 部分见
/// [`discover_wsl_shells`]（一次 wsl.exe 子进程调用，带超时）。UI 侧需要
/// 先出列表的可分两段调用。
pub fn discover_shells() -> Vec<DiscoveredShell> {
    let mut shells = discover_native_shells();
    shells.extend(discover_wsl_shells());
    shells
}

/// 探测本机原生 shell：Windows 上 pwsh → powershell → cmd → bash（PATH 存在性
/// 检查，`System32\bash.exe` 是 WSL 启动垫片，跳过——WSL 发行版由
/// [`discover_wsl_shells`] 单独列出）；Unix 上 zsh → bash → fish。即时返回。
pub fn discover_native_shells() -> Vec<DiscoveredShell> {
    let candidates: &[&str] = if cfg!(windows) {
        &["pwsh", "powershell", "cmd", "bash"]
    } else {
        &["zsh", "bash", "fish"]
    };
    let mut shells = Vec::new();
    for name in candidates {
        if let Ok(path) = which(name) {
            if is_wsl_bash_shim(name, &path) {
                continue;
            }
            shells.push(DiscoveredShell::Native {
                program: path.to_string_lossy().into_owned(),
            });
        }
    }
    shells
}

/// 枚举 WSL 发行版为选择器条目（Windows；非 Windows 返回空）。
/// 失败或超时返回空列表——选择器仅少列 WSL 项，不阻塞其它 shell。
pub fn discover_wsl_shells() -> Vec<DiscoveredShell> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let distributions = match list_wsl_distributions() {
        Ok(distributions) => distributions,
        Err(error) => {
            log::warn!("WSL distro enumeration failed: {error}");
            return Vec::new();
        }
    };
    distributions
        .into_iter()
        .map(|distribution| DiscoveredShell::Wsl { distribution })
        .collect()
}

/// `System32\bash.exe` 是 WSL 默认发行版启动器：在 WSL 内给 Windows 路径的
/// rcfile 会失败，且 WSL 发行版已单独列出，这里跳过避免重复入口。
fn is_wsl_bash_shim(name: &str, path: &std::path::Path) -> bool {
    if !cfg!(windows) || name != "bash" {
        return false;
    }
    let lower = path.to_string_lossy().to_ascii_lowercase();
    lower.contains(r"\system32\") || lower.contains(r"/system32/")
}

/// 按可执行路径/名称推断 shell 类型（设置页与新终端选择器的展示映射用）。
pub fn shell_kind_for_program(program: &str) -> Option<ShellKind> {
    shell_kind_from_program(program)
}

fn shell_kind_from_program(program: &str) -> Option<ShellKind> {
    let normalized = program.replace('\\', "/");
    let file_name = normalized.rsplit('/').next()?;
    let lowercase = file_name.to_ascii_lowercase();
    let name = lowercase.strip_suffix(".exe").unwrap_or(&lowercase);
    match name {
        "zsh" => Some(ShellKind::Zsh),
        "bash" => Some(ShellKind::Bash),
        "fish" => Some(ShellKind::Fish),
        "pwsh" => Some(ShellKind::Pwsh),
        "powershell" => Some(ShellKind::PowerShell),
        "cmd" => Some(ShellKind::Cmd),
        _ => None,
    }
}

/// PATH 上找可执行（探测 pwsh/powershell 用）。
fn which(name: &str) -> std::io::Result<std::path::PathBuf> {
    let path = std::env::var_os("PATH").ok_or_else(|| std::io::Error::other("no PATH"))?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
        if cfg!(windows) {
            let with_ext = dir.join(format!("{name}.exe"));
            if with_ext.is_file() {
                return Ok(with_ext);
            }
        }
    }
    Err(std::io::Error::other(format!("{name} not found in PATH")))
}

/// 列出本机已安装的 WSL 发行版（Windows, FR-WS-06）。非 Windows 或 wsl.exe
/// 不可用时返回空列表（调用方据此隐藏 WSL 选项）。
///
/// 两个坑都得绕开：`.output()` 会继承父进程 stdin——GUI 进程的开放管道会让
/// wsl.exe 永不返回，这里显式置 null；再外层兜底 5s 超时杀进程，避免探测
/// 卡死整个 shell 列表。超时/失败按 Err 返回。
pub fn list_wsl_distributions() -> std::io::Result<Vec<String>> {
    if !cfg!(windows) {
        return Ok(Vec::new());
    }
    run_wsl_list_with_timeout(Duration::from_secs(5))
}

/// `wsl.exe --list --quiet` 带超时执行：轮询 `try_wait`，超时 kill。
fn run_wsl_list_with_timeout(timeout: Duration) -> std::io::Result<Vec<String>> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    let mut command = Command::new("wsl.exe");
    command
        .arg("--list")
        .arg("--quiet")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // GUI 子系统进程里控制台子进程会闪新控制台窗口（与 ssh_askpass 同策略）。
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn()?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(status) => {
                if !status.success() {
                    return Err(std::io::Error::other(format!(
                        "wsl --list exited with {status}"
                    )));
                }
                let mut bytes = Vec::new();
                if let Some(mut stdout) = child.stdout.take() {
                    stdout.read_to_end(&mut bytes)?;
                }
                return Ok(parse_wsl_list_output(&bytes));
            }
            None if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "wsl --list timed out",
                ));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// 解析 `wsl.exe --list --quiet` 的输出。该命令默认以 UTF-16LE 编码输出，且可能带 BOM。
/// 非法 UTF-16 的孤立代理项被替换；空行与空白条目被忽略。纯函数，便于测试。
pub fn parse_wsl_list_output(bytes: &[u8]) -> Vec<String> {
    let text = decode_wsl_output(bytes);
    text.lines()
        .map(|line| line.trim_matches(|c: char| c == '\r' || c == '\n' || c == ' ' || c == '\u{0}'))
        .filter(|line| !line.is_empty())
        .map(|line| line.to_string())
        .collect()
}

/// `wsl.exe` 输出通常是 UTF-16LE（可能带 BOM）；退化到 UTF-8 兜底。
fn decode_wsl_output(bytes: &[u8]) -> String {
    if let Some(stripped) = bytes.strip_prefix(b"\xFF\xFE") {
        return decode_utf16_le(stripped);
    }
    if let Some(stripped) = bytes.strip_prefix(b"\xFE\xFF") {
        return decode_utf16_be(stripped);
    }
    // 启发式：全是对齐的零高字节 → 视作 UTF-16LE。
    if bytes.len().is_multiple_of(2)
        && bytes.iter().skip(1).step_by(2).all(|&b| b == 0)
        && !bytes.is_empty()
    {
        return decode_utf16_le(bytes);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn decode_utf16_le(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]));
    String::from_utf16_lossy(&units.collect::<Vec<u16>>())
}

fn decode_utf16_be(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]));
    String::from_utf16_lossy(&units.collect::<Vec<u16>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(command: &CommandBuilder) -> Vec<String> {
        command
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn plain_shell_is_the_default_launch_path() {
        let config = PtySessionConfig::default();
        let (command, integration_dir) =
            build_command(ShellKind::Pwsh, "pwsh", false, &config).unwrap();
        assert_eq!(argv(&command), vec!["pwsh"]);
        assert!(integration_dir.is_none());
        assert_eq!(
            command.get_env("TERM"),
            Some(std::ffi::OsStr::new("xterm-256color"))
        );
        assert_eq!(
            command.get_env("COLORTERM"),
            Some(std::ffi::OsStr::new("truecolor"))
        );
    }

    #[test]
    fn private_terminal_keeps_only_required_environment() {
        assert!(private_environment_key(std::ffi::OsStr::new("PATH")));
        assert!(private_environment_key(std::ffi::OsStr::new("SystemRoot")));
        assert!(!private_environment_key(std::ffi::OsStr::new(
            "TERMIOR_PARENT_SESSION_SECRET"
        )));

        let config = PtySessionConfig {
            inherit_environment: false,
            ..PtySessionConfig::default()
        };
        let (command, _) = build_command(ShellKind::Cmd, "cmd", false, &config).unwrap();
        assert_eq!(
            command.get_env("TERM"),
            Some(std::ffi::OsStr::new("xterm-256color"))
        );
        if let Some((key, _)) =
            std::env::vars_os().find(|(key, _)| !private_environment_key(key) && key != "TERM")
        {
            assert_eq!(command.get_env(key), None);
        }
    }

    #[test]
    fn powershell_integration_keeps_the_shell_interactive() {
        let config = PtySessionConfig::default();
        let (command, integration_dir) =
            build_command(ShellKind::Pwsh, "pwsh", true, &config).unwrap();
        let args = argv(&command);
        // Bypass 必须在 -File 之前：Windows 默认 Restricted 策略会拦截注入脚本。
        assert_eq!(
            &args[..6],
            [
                "pwsh",
                "-NoProfile",
                "-NoExit",
                "-ExecutionPolicy",
                "Bypass",
                "-File"
            ]
        );
        assert_eq!(
            args.len(),
            7,
            "PowerShell host flags must not be duplicated"
        );
        assert!(args[6].ends_with("profile.ps1"));
        assert!(integration_dir.is_some());
    }

    #[test]
    fn windows_powershell_integration_also_carries_bypass() {
        // 5.1 是踩中 Restricted 策略的主路径：选「Windows PowerShell」时同样要带 Bypass。
        let config = PtySessionConfig::default();
        let (command, _) =
            build_command(ShellKind::PowerShell, "powershell", true, &config).unwrap();
        let args = argv(&command);
        assert_eq!(&args[..2], ["powershell", "-NoProfile"]);
        assert!(args.contains(&"-ExecutionPolicy".to_string()));
        assert!(args.contains(&"Bypass".to_string()));
    }

    #[test]
    fn bash_rcfile_flag_is_not_duplicated() {
        let config = PtySessionConfig::default();
        let (command, integration_dir) =
            build_command(ShellKind::Bash, "bash", true, &config).unwrap();
        let args = argv(&command);
        assert_eq!(args[0], "bash");
        assert_eq!(args.iter().filter(|arg| *arg == "--rcfile").count(), 1);
        assert_eq!(args.len(), 3);
        assert!(args[2].ends_with("termior-bashrc.sh"));
        assert!(integration_dir.is_some());
    }

    #[test]
    fn fish_integration_writes_nested_config_and_sets_xdg_config_home() {
        let config = PtySessionConfig::default();
        let (command, integration_dir) =
            build_command(ShellKind::Fish, "fish", true, &config).unwrap();
        assert_eq!(argv(&command), vec!["fish"]);
        let dir = integration_dir.expect("fish integration tempdir");
        let config_fish = dir.path().join("fish/config.fish");
        assert!(
            config_fish.is_file(),
            "fish/config.fish must be created under XDG_CONFIG_HOME"
        );
        let contents = std::fs::read_to_string(&config_fish).unwrap();
        assert!(contents.contains("]7;"));
        assert!(contents.contains("133;"));
        assert_eq!(
            command.get_env("XDG_CONFIG_HOME"),
            Some(dir.path().as_os_str())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_injected_renderer_defaults_are_removed_from_ptys() {
        let mut cmd = CommandBuilder::new("sh");
        cmd.env("GALLIVM_PERF", "nopt");
        let cmd = remove_renderer_defaults(cmd, &[]);
        assert_eq!(
            cmd.get_env("GALLIVM_PERF"),
            Some(std::ffi::OsStr::new("nopt"))
        );
        let mut cmd = remove_renderer_defaults(cmd, &[("GALLIVM_PERF", "nopt")]);
        assert!(cmd.get_env("GALLIVM_PERF").is_none());
        cmd.env("GALLIVM_PERF", "user-setting");
        let cmd = remove_renderer_defaults(cmd, &[("GALLIVM_PERF", "nopt")]);
        assert_eq!(
            cmd.get_env("GALLIVM_PERF"),
            Some(std::ffi::OsStr::new("user-setting"))
        );
    }

    #[test]
    fn unauthorized_cwd_is_dropped_not_fatal() {
        use termior_security::workspace::WorkspaceAuthRegistry;
        // 类似 Windows OSC 7 解析畸形产生的垃圾 cwd：不授权 → 丢弃，spawn 继续。
        let config = PtySessionConfig {
            cwd: Some("DESKTOP-ABCC:/Users/x/proj".into()),
            workspace_auth: Some(WorkspaceAuthRegistry::new()),
            ..PtySessionConfig::default()
        };
        assert_eq!(resolve_cwd(&config), None);
        let (command, _) = build_command(ShellKind::Bash, "bash", false, &config).unwrap();
        assert!(
            command.get_cwd().is_none(),
            "unauthorized cwd must be dropped, not passed to the child"
        );
    }

    #[test]
    fn missing_auth_registry_drops_cwd() {
        let config = PtySessionConfig {
            cwd: Some("/home/u/proj".into()),
            workspace_auth: None,
            ..PtySessionConfig::default()
        };
        assert_eq!(resolve_cwd(&config), None);
        let (command, _) = build_command(ShellKind::Bash, "bash", false, &config).unwrap();
        assert!(command.get_cwd().is_none());
    }

    #[test]
    fn authorized_existing_cwd_is_used() {
        use termior_security::workspace::WorkspaceAuthRegistry;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let mut registry = WorkspaceAuthRegistry::new();
        registry.authorize(&path);
        let config = PtySessionConfig {
            cwd: Some(path.clone()),
            workspace_auth: Some(registry),
            ..PtySessionConfig::default()
        };
        assert_eq!(resolve_cwd(&config), Some(path.clone()));
        let (command, _) = build_command(ShellKind::Bash, "bash", false, &config).unwrap();
        assert_eq!(
            command.get_cwd().map(|c| c.to_string_lossy().into_owned()),
            Some(path)
        );
    }

    #[test]
    fn authorized_but_nonexistent_cwd_is_dropped() {
        use termior_security::workspace::WorkspaceAuthRegistry;
        // Windows 上过期 cwd 会让 ConPTY spawn 失败：授权但不存在 → 丢弃。
        let stale = "/no/such/termior-stale-dir";
        let mut registry = WorkspaceAuthRegistry::new();
        registry.authorize(stale);
        let config = PtySessionConfig {
            cwd: Some(stale.into()),
            workspace_auth: Some(registry),
            ..PtySessionConfig::default()
        };
        assert_eq!(resolve_cwd(&config), None);
    }

    #[test]
    fn manual_shell_kind_is_inferred_from_executable_path() {
        assert_eq!(
            shell_kind_from_program(r"C:\Program Files\PowerShell\7\PWSH.EXE"),
            Some(ShellKind::Pwsh)
        );
        assert_eq!(
            shell_kind_from_program("/usr/bin/fish"),
            Some(ShellKind::Fish)
        );
        assert_eq!(shell_kind_from_program("nu"), None);
    }

    #[test]
    fn parse_wsl_list_handles_utf16le_with_bom() {
        // `wsl.exe --list --quiet` 典型输出：UTF-16LE + BOM，每行末尾带 CRLF（也编码在
        // UTF-16 里）。行间夹的 NUL 是高字节。
        let names = ["Ubuntu", "Debian", "kali-linux"];
        let mut bytes = vec![0xFF, 0xFE];
        for name in &names {
            for ch in name.encode_utf16() {
                bytes.extend_from_slice(&ch.to_le_bytes());
            }
            bytes.extend_from_slice(&0x000D_u16.to_le_bytes()); // \r
            bytes.extend_from_slice(&0x000A_u16.to_le_bytes()); // \n
        }
        assert_eq!(parse_wsl_list_output(&bytes), names.to_vec());
    }

    #[test]
    fn parse_wsl_list_handles_plain_utf8() {
        // 非 Windows wsl 或被 `WSL_UTF8` 改写后可能直接是 UTF-8。
        let bytes = b"Ubuntu\nDebian\n\nkali-linux\n";
        assert_eq!(
            parse_wsl_list_output(bytes),
            vec!["Ubuntu", "Debian", "kali-linux"]
        );
    }

    #[test]
    fn parse_wsl_list_ignores_blank_and_whitespace_lines() {
        let bytes = b"   \nUbuntu\n\n \n";
        assert_eq!(parse_wsl_list_output(bytes), vec!["Ubuntu"]);
    }

    #[test]
    fn parse_wsl_list_empty_output_yields_empty() {
        assert!(parse_wsl_list_output(&[]).is_empty());
        assert!(parse_wsl_list_output(b"\xFF\xFE").is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn wsl_bash_shim_is_detected_by_path() {
        assert!(is_wsl_bash_shim(
            "bash",
            std::path::Path::new(r"C:\Windows\System32\bash.exe")
        ));
        // 大小写与正斜杠都要认。
        assert!(is_wsl_bash_shim(
            "bash",
            std::path::Path::new(r"c:/windows/system32/BASH.EXE")
        ));
        // Git Bash 不是垫片。
        assert!(!is_wsl_bash_shim(
            "bash",
            std::path::Path::new(r"C:\Program Files\Git\bin\bash.exe")
        ));
        // 其他程序不受影响。
        assert!(!is_wsl_bash_shim(
            "cmd",
            std::path::Path::new(r"C:\Windows\System32\cmd.exe")
        ));
    }

    #[test]
    fn shell_kind_for_program_maps_paths_and_names() {
        assert_eq!(shell_kind_for_program("pwsh"), Some(ShellKind::Pwsh));
        assert_eq!(
            shell_kind_for_program(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            Some(ShellKind::Pwsh)
        );
        assert_eq!(shell_kind_for_program("cmd"), Some(ShellKind::Cmd));
        assert_eq!(shell_kind_for_program("nu"), None);
    }

    #[test]
    fn discover_shells_skips_wsl_bash_shim() {
        // 垫片过滤依赖 which() 的真实解析结果：若列出的 bash 落在 System32，
        // 它必须是唯一被跳过的原生条目；其余 native 条目不得为空路径。
        let shells = discover_shells();
        for shell in &shells {
            match shell {
                DiscoveredShell::Native { program } => {
                    assert!(!program.trim().is_empty());
                    if cfg!(windows) && program.to_ascii_lowercase().contains("system32") {
                        assert!(
                            !program.to_ascii_lowercase().ends_with("bash.exe"),
                            "System32 bash.exe (WSL shim) must not be listed"
                        );
                    }
                }
                DiscoveredShell::Wsl { distribution } => {
                    assert!(!distribution.trim().is_empty());
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn wsl_build_command_targets_distribution_via_wsl_exe() {
        let config = PtySessionConfig {
            wsl_distribution: Some("Ubuntu".into()),
            ..PtySessionConfig::default()
        };
        let (command, integration_dir) =
            build_command(ShellKind::Bash, "bash", true, &config).unwrap();
        let args = argv(&command);
        assert_eq!(args[0], "wsl.exe");
        // -d <distro> 后跟 -- --rcfile 的 Linux 形式。
        let d_idx = args
            .iter()
            .position(|a| a == "-d")
            .expect("wsl -d flag present");
        assert_eq!(args[d_idx + 1], "Ubuntu");
        assert!(args.iter().any(|a| a == "--"));
        assert!(args.iter().any(|a| a == "bash"));
        // rcfile 必须是 /mnt/... 形式，不能是 Windows 盘符。
        let rcfile = args
            .iter()
            .find(|a| a.starts_with("/mnt/"))
            .expect("rcfile converted to a WSL-visible path");
        assert!(rcfile.ends_with("termior-bashrc.sh"));
        assert!(integration_dir.is_some());
    }

    #[cfg(windows)]
    #[test]
    fn wsl_build_command_without_integration_skips_rcfile() {
        let config = PtySessionConfig {
            wsl_distribution: Some("Debian".into()),
            shell_integration: false,
            ..PtySessionConfig::default()
        };
        let (command, integration_dir) =
            build_command(ShellKind::Bash, "bash", false, &config).unwrap();
        let args = argv(&command);
        assert_eq!(args[0], "wsl.exe");
        assert!(args.iter().any(|a| a == "bash"));
        assert!(
            !args.iter().any(|a| a.starts_with("/mnt/")),
            "no rcfile when integration is off"
        );
        assert!(integration_dir.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn wsl_fish_integration_sets_xdg_config_home_to_mnt_path() {
        let config = PtySessionConfig {
            wsl_distribution: Some("Ubuntu".into()),
            ..PtySessionConfig::default()
        };
        let (command, integration_dir) =
            build_command(ShellKind::Fish, "fish", true, &config).unwrap();
        let dir = integration_dir.expect("fish integration tempdir");
        assert!(dir.path().join("fish/config.fish").is_file());
        let xdg = command
            .get_env("XDG_CONFIG_HOME")
            .expect("XDG_CONFIG_HOME set for WSL fish")
            .to_string_lossy();
        assert!(
            xdg.starts_with("/mnt/"),
            "WSL fish XDG_CONFIG_HOME must be a Linux-visible path, got {xdg}"
        );
        assert!(argv(&command).iter().any(|arg| arg == "fish"));
    }
}
