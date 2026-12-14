//! Shell integration 注入串生成（FR-TERM-06）。
//!
//! 用户无需改 rc 文件。Termior 在 spawn shell 时通过环境变量 / 命令行参数注入一段
//! 脚本，内部 source 用户真实配置，并发出 OSC 7（cwd）与 OSC 133 A/B/C/D（提示符与
//! 命令边界）。
//!
//! - zsh：经 `ZDOTDIR` 四件套（临时 ZDOTDIR + `.zshenv` + `.zshrc` 包装）。
//! - bash：经 `--rcfile`。
//! - fish：经临时 `XDG_CONFIG_HOME/fish/config.fish`（内部 source 用户真实配置）。
//! - pwsh：经 `-File profile.ps1`（内部 source 用户真实 `$PROFILE`）。
//!
//! 本模块只生成**纯字符串**（注入脚本 + 启动参数），不触盘、不 spawn。

use serde::{Deserialize, Serialize};
use std::path::Path;

/// 支持的 shell 类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    Zsh,
    Bash,
    Fish,
    Pwsh,
    PowerShell,
    Cmd,
}

impl ShellKind {
    pub fn name(&self) -> &'static str {
        match self {
            ShellKind::Zsh => "zsh",
            ShellKind::Bash => "bash",
            ShellKind::Fish => "fish",
            ShellKind::Pwsh => "pwsh",
            ShellKind::PowerShell => "powershell",
            ShellKind::Cmd => "cmd",
        }
    }
}

/// 一次 shell integration 注入所需的全部产物。
#[derive(Debug, Clone, PartialEq)]
pub struct ShellIntegrationSnippets {
    pub kind: ShellKind,
    /// spawn 时传给 shell 的参数（如 `--rcfile` / `-File`）。
    pub args: Vec<String>,
    /// 需要写入临时目录的文件名 → 内容（如 ZDOTDIR 下的 `.zshenv`/`.zshrc`）。
    pub files: Vec<(String, String)>,
    /// 需要设置的环境变量（如 `ZDOTDIR`）。
    pub env: Vec<(String, String)>,
}

/// 注入脚本里复用的 OSC 序列生成片段（FR-TERM-06）。
///
/// 这些片段会嵌入到各 shell 的注入脚本中，使 shell 在合适时机输出 OSC 7 / 133。
fn osc7() -> &'static str {
    // printf '\e]7;file://%s%s\a' "$HOSTNAME" "$PWD"
    r#"__termior_osc7() { printf '\033]7;file://%s%s\007' "$TERMior_HOSTNAME" "$PWD"; }"#
}

fn osc133_prompt() -> &'static str {
    // 在 PROMPT_COMMAND / precmd 前输出 A，命令行前输出 B；执行前输出 C;<cmd>
    r#"__termior_mark_prompt() { printf '\033]133;A\007'; }
__termior_mark_input() { printf '\033]133;B\007'; }
__termior_mark_cmd() { printf '\033]133;C;%s\007' "$1"; }
__termior_mark_exit() { printf '\033]133;D;%s\007' "$1"; }"#
}

/// 生成 zsh 的 shell integration 注入。
///
/// 「ZDOTDIR 四件套」：在临时 ZDOTDIR 下放置 `.zshenv`（source 用户真实 `.zshenv`）
/// 与 `.zshrc`（source 用户真实 `.zshrc`，注入 precmd/preexec hooks）。
pub fn zsh_snippets() -> ShellIntegrationSnippets {
    let zshenv = "\
# Termior shell integration (zsh) — .zshenv wrapper
# Source the user's real .zshenv if it exists.
if [ -n \"$TERMior_REAL_ZDOTDIR\" ] && [ -f \"$TERMior_REAL_ZDOTDIR/.zshenv\" ]; then
    source \"$TERMior_REAL_ZDOTDIR/.zshenv\"
elif [ -f \"$HOME/.zshenv\" ]; then
    source \"$HOME/.zshenv\"
fi
";
    let zshrc = format!(
        "\
# Termior shell integration (zsh) — .zshrc wrapper
# Source the user's real zshrc.
__termior_initial_prompt=$PS1
if [ -n \"$TERMior_REAL_ZDOTDIR\" ] && [ -f \"$TERMior_REAL_ZDOTDIR/.zshrc\" ]; then
    source \"$TERMior_REAL_ZDOTDIR/.zshrc\"
elif [ -f \"$HOME/.zshrc\" ]; then
    source \"$HOME/.zshrc\"
fi

() {{
{colors}
}}
unset __termior_initial_prompt

# --- Termior integration (OSC 7 / 133) ---
export TERMior_HOSTNAME=\"${{TERMior_HOSTNAME:-$HOST}}\"
{osc7}
{osc133}

# Report cwd on each prompt (precmd) and emit prompt-start mark.
autoload -Uz add-zsh-hook
__termior_precmd() {{
    local __termior_status=$?
    __termior_osc7
    __termior_mark_exit \"$__termior_status\"
    __termior_mark_prompt
}}
__termior_preexec() {{
    __termior_mark_cmd \"$1\"
}}
add-zsh-hook precmd __termior_precmd
add-zsh-hook preexec __termior_preexec
# Emit the input-end mark right after prompt is drawn.
PS1=\"$PS1%{{$(__termior_mark_input)%}}\"
",
        osc7 = osc7(),
        osc133 = osc133_prompt(),
        colors = include_str!("shell_integration/zsh-colors.zsh"),
    );

    ShellIntegrationSnippets {
        kind: ShellKind::Zsh,
        args: vec![],
        files: vec![(".zshenv".into(), zshenv.into()), (".zshrc".into(), zshrc)],
        env: vec![],
    }
}

/// 生成 bash 的 shell integration（经 `--rcfile`）。
pub fn bash_snippets() -> ShellIntegrationSnippets {
    let rcfile = format!(
        "\
# Termior shell integration (bash) — rcfile wrapper
# Source the user's real bashrc.
if [ -f \"$HOME/.bashrc\" ]; then
    source \"$HOME/.bashrc\"
elif [ -f \"$HOME/.bash_profile\" ]; then
    source \"$HOME/.bash_profile\"
fi

# --- Termior integration (OSC 7 / 133) ---
export TERMior_HOSTNAME=\"${{TERMior_HOSTNAME:-$HOSTNAME}}\"
{osc7}
{osc133}

# Capture $? before OSC 7 or a user prompt hook can overwrite it.
__termior_prompt_cmd() {{
    local __termior_status=$?
    __termior_ready=0
    __termior_osc7
    __termior_mark_exit \"$__termior_status\"
    __termior_mark_prompt
    return \"$__termior_status\"
}}
__termior_prompt_ready() {{
    __termior_mark_input
    __termior_ready=1
}}
if [[ \"${{PROMPT_COMMAND[*]:-}}\" != *\"__termior_prompt_cmd\"* ]]; then
    if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
        PROMPT_COMMAND=(__termior_prompt_cmd \"${{PROMPT_COMMAND[@]}}\" __termior_prompt_ready)
    else
        PROMPT_COMMAND=\"__termior_prompt_cmd
${{PROMPT_COMMAND:-}}
__termior_prompt_ready\"
    fi
fi
# Only mark the first command after a prompt. DEBUG also fires for
# PROMPT_COMMAND itself and for each additional command in a pipeline.
__termior_ready=0
trap 'if [[ $__termior_ready == 1 && $BASH_COMMAND != __termior_prompt_cmd ]]; then __termior_ready=0; __termior_mark_cmd \"$BASH_COMMAND\"; fi' DEBUG
",
        osc7 = osc7(),
        osc133 = osc133_prompt(),
    );
    ShellIntegrationSnippets {
        kind: ShellKind::Bash,
        args: vec!["--rcfile".into()],
        files: vec![("termior-bashrc.sh".into(), rcfile)],
        env: vec![],
    }
}

/// 生成 pwsh 的 shell integration（经 `-File profile.ps1`）。
pub fn pwsh_snippets() -> ShellIntegrationSnippets {
    let profile = "\
# Termior shell integration (pwsh) — profile.ps1 wrapper
# Source the user's real $PROFILE if it exists.
if ($env:TERMior_REAL_PROFILE -and (Test-Path $env:TERMior_REAL_PROFILE)) {
    . $env:TERMior_REAL_PROFILE
} elseif ($PROFILE -and (Test-Path $PROFILE)) {
    . $PROFILE
}

# --- Termior integration (OSC 7 / 133) ---
$env:TERMior_HOSTNAME = if ($env:TERMior_HOSTNAME) { $env:TERMior_HOSTNAME } else { $env:COMPUTERNAME }

function script:__termior_Osc7 {
    # Build a well-formed file URL: authority and path must be separated by '/'.
    # Use ProviderPath and strip extended-length prefixes so the emitted path is
    # always a plain drive/UNC path — otherwise the hostname glues onto the drive
    # or the provider qualifier leaks into the URL. Skip non-FileSystem providers.
    if (-not $PWD.Provider -or $PWD.Provider.Name -ne 'FileSystem') { return }
    $path = $PWD.ProviderPath
    if ($path.StartsWith('\\\\?\\UNC\\')) {
        $path = '\\\\' + $path.Substring(8)
    } elseif ($path.StartsWith('\\\\?\\')) {
        $path = $path.Substring(4)
    }
    $path = $path -replace '\\\\','/'
    if ($path -match '^[A-Za-z]:/') { $path = '/' + $path }
    $raw = \"file://$($env:TERMior_HOSTNAME)$path\"
    [Console]::Write([char]27 + \"]7;\" + $raw + [char]7)
}
function script:__termior_MarkPrompt { [Console]::Write([char]27 + \"]133;A\" + [char]7) }
function script:__termior_MarkInput  { [Console]::Write([char]27 + \"]133;B\" + [char]7) }
function script:__termior_MarkCmd($c){ [Console]::Write([char]27 + \"]133;C;$c\" + [char]7) }
function script:__termior_MarkExit($e){ [Console]::Write([char]27 + \"]133;D;$e\" + [char]7) }

# precmd: emit cwd + exit code + prompt-start, then input-end after prompt render.
$__termior_OldPrompt = $function:prompt
function global:prompt {
    $termiorSuccess = $?
    $termiorExit = if ($termiorSuccess) { 0 } elseif ($LASTEXITCODE) { $LASTEXITCODE } else { 1 }
    __termior_Osc7
    __termior_MarkExit $termiorExit
    __termior_MarkPrompt
    $out = if ($__termior_OldPrompt) { & $__termior_OldPrompt } else { \"PS> \" }
    __termior_MarkInput
    $out
}
# preexec: emit command-start on Enter, then chain to the default accept-line action.
# (Never bind Tab — that would replace the default tab-completion handler.)
if (Get-Module -ListAvailable PSReadLine) {
    Set-PSReadLineKeyHandler -Key Enter -BriefDescription TermiorMark -ScriptBlock {
        $line = $null
        [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$line, [ref]$null)
        __termior_MarkCmd $line
        [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
    }
}
";
    ShellIntegrationSnippets {
        kind: ShellKind::Pwsh,
        args: vec!["-NoProfile".into(), "-NoExit".into(), "-File".into()],
        files: vec![("profile.ps1".into(), profile.into())],
        env: vec![],
    }
}

/// 生成 fish 的 shell integration（经临时 `XDG_CONFIG_HOME/fish/config.fish`）。
///
/// fish 启动时读 `$XDG_CONFIG_HOME/fish/config.fish`（未设则 `~/.config/fish`）。
/// 把 `XDG_CONFIG_HOME` 指到临时目录，包装脚本先 source 用户真实配置，再挂 OSC 7 / 133。
pub fn fish_snippets() -> ShellIntegrationSnippets {
    let config = r#"# Termior shell integration (fish) — config.fish wrapper
# Source the user's real config.fish if it exists.
if set -q TERMior_REAL_XDG_CONFIG_HOME; and test -f "$TERMior_REAL_XDG_CONFIG_HOME/fish/config.fish"
    source "$TERMior_REAL_XDG_CONFIG_HOME/fish/config.fish"
else if test -f "$HOME/.config/fish/config.fish"
    source "$HOME/.config/fish/config.fish"
end

# --- Termior integration (OSC 7 / 133) ---
if not set -q TERMior_HOSTNAME
    set -gx TERMior_HOSTNAME $hostname
end

function __termior_osc7
    printf '\033]7;file://%s%s\007' "$TERMior_HOSTNAME" "$PWD"
end
function __termior_mark_prompt
    printf '\033]133;A\007'
end
function __termior_mark_input
    printf '\033]133;B\007'
end
function __termior_mark_cmd
    printf '\033]133;C;%s\007' $argv[1]
end
function __termior_mark_exit
    printf '\033]133;D;%s\007' $argv[1]
end

function __termior_on_preexec --on-event fish_preexec
    __termior_mark_cmd $argv[1]
end
function __termior_on_postexec --on-event fish_postexec
    __termior_mark_exit $status
    __termior_osc7
end
function __termior_on_pwd --on-variable PWD
    __termior_osc7
end

if functions -q fish_prompt
    functions -c fish_prompt __termior_orig_fish_prompt
end
function fish_prompt
    __termior_osc7
    __termior_mark_prompt
    if functions -q __termior_orig_fish_prompt
        __termior_orig_fish_prompt
    end
    __termior_mark_input
end
"#;
    ShellIntegrationSnippets {
        kind: ShellKind::Fish,
        args: vec![],
        files: vec![("fish/config.fish".into(), config.into())],
        env: vec![],
    }
}

/// 按 shell 类型选择注入方案。
pub fn snippets_for(kind: ShellKind) -> Option<ShellIntegrationSnippets> {
    match kind {
        ShellKind::Zsh => Some(zsh_snippets()),
        ShellKind::Bash => Some(bash_snippets()),
        ShellKind::Fish => Some(fish_snippets()),
        ShellKind::Pwsh | ShellKind::PowerShell => Some(pwsh_snippets()),
        ShellKind::Cmd => None, // cmd 不支持 shell integration
    }
}

/// 生成把 shell 当前目录切到 `dir` 的注入命令（含回车），按 shell 类型选择语法：
///
/// - cmd.exe：`cd /d "<path>"`（`/d` 处理跨盘符；双引号防空格）
/// - PowerShell/pwsh：`cd '<path>'`（单引号防 `$` 展开；`'` 转义为 `''`）
/// - POSIX shell（bash/zsh/fish）：`cd '<path>'`（`'` 转义为 `'\''`）；
///   `wsl` 为 true 时先把 Windows 盘符路径转成 `/mnt/<drive>/...`，
///   否则盘符路径统一为正斜杠（Git Bash/MSYS 语义，`D:\foo` → `D:/foo`）。
pub fn cd_command(kind: ShellKind, wsl: bool, dir: &Path) -> String {
    match kind {
        ShellKind::Cmd => format!("cd /d \"{}\"\r", dir.display()),
        ShellKind::Pwsh | ShellKind::PowerShell => {
            format!("cd '{}'\r", dir.display().to_string().replace('\'', "''"))
        }
        ShellKind::Bash | ShellKind::Zsh | ShellKind::Fish => {
            let path = if wsl {
                windows_to_wsl_path(dir)
            } else {
                posix_display_path(dir)
            };
            format!("cd '{}'\r", path.replace('\'', "'\\''"))
        }
    }
}

/// Quote dropped paths as single arguments. Never produce a line terminator
/// or a control byte, even for unusual Unix filenames.
pub fn dropped_paths(kind: ShellKind, wsl: bool, paths: &[std::path::PathBuf]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let mut args = Vec::new();
    for path in paths {
        let raw = path.to_str()?;
        if raw.is_empty() || raw.chars().any(char::is_control) {
            return None;
        }
        args.push(match kind {
            ShellKind::Pwsh | ShellKind::PowerShell => format!("'{}'", raw.replace('\'', "''")),
            ShellKind::Cmd if raw.contains(['"', '%', '!']) => return None,
            ShellKind::Cmd => format!("\"{raw}\""),
            _ => {
                let path = if wsl {
                    windows_to_wsl_path(path)
                } else {
                    posix_display_path(path)
                };
                let arg = if kind == ShellKind::Fish {
                    path.replace('\\', "\\\\").replace('\'', "\\'")
                } else {
                    path.replace('\'', "'\\''")
                };
                format!("'{arg}'")
            }
        });
    }
    Some(args.join(" "))
}

#[cfg(test)]
#[test]
fn drop_quotes_arguments_without_submitting() {
    let paths = vec![
        std::path::PathBuf::from("D:\\my dir\\it's.txt"),
        "a b".into(),
    ];
    assert_eq!(
        dropped_paths(ShellKind::Pwsh, false, &paths).unwrap(),
        "'D:\\my dir\\it''s.txt' 'a b'"
    );
    assert_eq!(
        dropped_paths(ShellKind::Bash, true, &paths).unwrap(),
        "'/mnt/d/my dir/it'\\''s.txt' 'a b'"
    );
    assert!(dropped_paths(ShellKind::Cmd, false, &["%x%".into()]).is_none());
    assert!(dropped_paths(ShellKind::Bash, false, &["bad\nname".into()]).is_none());
}

/// Keep the distro and its Linux path together. An arbitrary network share
/// must never select a shell or be interpreted as a local Linux project.
pub fn wsl_project(path: &Path) -> Option<(String, String)> {
    let path = path.to_str()?.replace('\\', "/");
    let share = path
        .strip_prefix("//?/UNC/")
        .or_else(|| path.strip_prefix("//"))?;
    let (host, rest) = share.split_once('/')?;
    if !host.eq_ignore_ascii_case("wsl.localhost") && !host.eq_ignore_ascii_case("wsl$") {
        return None;
    }
    let (distro, relative) = rest.split_once('/').unwrap_or((rest, ""));
    if distro.is_empty()
        || distro.starts_with('-')
        || distro == "."
        || distro == ".."
        || rest.chars().any(char::is_control)
        || relative.split('/').any(|part| part == ".." || part == ".")
    {
        return None;
    }
    Some((distro.to_owned(), format!("/{relative}")))
}

#[test]
fn wsl_shares_distinguish_distributions_and_keep_linux_case() {
    assert_eq!(
        wsl_project(Path::new(r"\\wsl.localhost\One\tmp\Demo")),
        Some(("One".into(), "/tmp/Demo".into()))
    );
    assert_eq!(
        wsl_project(Path::new(r"\\?\UNC\wsl$\Two\tmp\Demo")),
        Some(("Two".into(), "/tmp/Demo".into()))
    );
    assert!(wsl_project(Path::new(r"\\server\One\tmp\Demo")).is_none());
    assert!(wsl_project(Path::new("//wsl$/One/../Two")).is_none());
    assert_eq!(windows_to_wsl_path(Path::new("//wsl$/Two/a b")), "/a b");
}

/// 把 Windows 路径（`C:\Users\foo`）转成 WSL 内可见的 `/mnt/c/Users/foo`。
/// 已是正斜杠或不可转换的路径原样返回（保守降级，不致失败）。
/// 纯字符串变换，与编译目标平台无关（盘符前缀本身即代表 Windows 语义）。
pub fn windows_to_wsl_path(path: &Path) -> String {
    if let Some((_, linux)) = wsl_project(path) {
        return linux;
    }
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return s.into_owned();
    }
    let drive = (bytes[0] as char).to_ascii_lowercase();
    let rest = &s[2..];
    let rest = rest.replace('\\', "/");
    format!("/mnt/{drive}{rest}")
}

/// POSIX shell 里的路径展示：盘符路径统一为正斜杠（MSYS/Git Bash 语义），其余原样。
fn posix_display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        s.replace('\\', "/")
    } else {
        s.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    fn run_zsh(script: &str) -> std::process::Output {
        std::process::Command::new("/bin/zsh")
            .args(["-fic", script])
            .env("TERM", "xterm-256color")
            .env("LC_ALL", "en_US.UTF-8")
            .env("HOME", "/nonexistent/termior-shell-test")
            .env("TERMior_REAL_ZDOTDIR", "/nonexistent/termior-shell-test")
            .env_remove("NO_COLOR")
            .env_remove("TERMIOR_SHELL_COLORS")
            .output()
            .expect("run system zsh")
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn zsh_color_defaults_and_osc_hooks_load_together() {
        let snippets = zsh_snippets();
        let rc = &snippets
            .files
            .iter()
            .find(|(name, _)| name == ".zshrc")
            .unwrap()
            .1;
        let output = run_zsh(&format!(
            "precmd_functions=(unrelated_autosuggestion_hook)\n{rc}\n{}",
            r#"
[[ $PS1 == *'%F{green}'* && $PS1 == *$'\e]133;B\a%}' ]] || exit 10
[[ $aliases[ls] == 'ls -G' && $aliases[grep] == 'grep --color=auto' ]] || exit 11
[[ $aliases[git] == 'git -c color.ui=auto' ]] || exit 12
(( ${+functions[__termior_highlight]} )) || exit 13
(( ${precmd_functions[(Ie)__termior_precmd]} )) || exit 14
(( ${preexec_functions[(Ie)__termior_preexec]} )) || exit 15
marker=$(false; __termior_precmd)
[[ $marker == *$'\e]133;D;1\a'* ]] || exit 16
"#
        ));
        assert!(output.status.success(), "{output:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn disabling_zsh_colors_keeps_shell_integration() {
        let snippets = zsh_snippets();
        let rc = &snippets
            .files
            .iter()
            .find(|(name, _)| name == ".zshrc")
            .unwrap()
            .1;
        for disable in ["NO_COLOR=''", "TERMIOR_SHELL_COLORS=0", "TERM=dumb"] {
            let output = run_zsh(&format!(
                "{disable}\n{rc}\n{}",
                r#"
[[ $PS1 != *'%F{'* ]] || exit 10
(( ! ${+functions[__termior_highlight]} )) || exit 11
(( ${precmd_functions[(Ie)__termior_precmd]} )) || exit 12
(( ${preexec_functions[(Ie)__termior_preexec]} )) || exit 13
"#
            ));
            assert!(output.status.success(), "{disable}: {output:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn zsh_colors_preserve_user_prompt_aliases_and_highlighter() {
        let colors = include_str!("shell_integration/zsh-colors.zsh");
        let output = run_zsh(&format!(
            "{}\n() {{\n{colors}\n}}\n{}",
            r#"
__termior_initial_prompt=$PS1
PS1='custom> '
alias ls='ls -la'
grep() { :; }
_zsh_highlight() { :; }
"#,
            r#"
[[ $PS1 == 'custom> ' && $aliases[ls] == 'ls -la' ]] || exit 10
(( ${+functions[grep]} && ! ${+aliases[grep]} )) || exit 11
(( ! ${+functions[__termior_highlight]} )) || exit 12
"#
        ));
        assert!(output.status.success(), "{output:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn zsh_highlight_handles_unicode_incomplete_quotes_and_never_evaluates_input() {
        let colors = include_str!("shell_integration/zsh-colors.zsh");
        let output = run_zsh(&format!(
            "__termior_initial_prompt=$PS1\n() {{\n{colors}\n}}\n{}",
            r#"
region_highlight=('0 1 bold memo=other')
BUFFER='echo -n "中文" | grep text'
__termior_highlight
[[ ${region_highlight[1]} == '0 1 bold memo=other' ]] || exit 10
[[ ${region_highlight[2]} == '0 4 fg=green memo=termior' ]] || exit 11
[[ ${region_highlight[3]} == '5 7 fg=cyan memo=termior' ]] || exit 12
[[ ${region_highlight[4]} == '8 12 fg=yellow memo=termior' ]] || exit 13
BUFFER='echo "unfinished'
__termior_highlight
[[ ${region_highlight[-1]} == '5 16 fg=yellow memo=termior' ]] || exit 14
BUFFER='echo "$(print -u2 __HIGHLIGHT_EXECUTED__)"'
__termior_highlight
[[ $BUFFER == 'echo "$(print -u2 __HIGHLIGHT_EXECUTED__)"' ]] || exit 15
BUFFER=${(l:8193::x:)}
__termior_highlight
(( ${#region_highlight} == 1 )) || exit 16
"#
        ));
        assert!(output.status.success(), "{output:?}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("__HIGHLIGHT_EXECUTED__"));
    }

    #[test]
    fn zsh_uses_zdotdir_quartet() {
        let s = zsh_snippets();
        let names: Vec<_> = s.files.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&".zshenv"));
        assert!(names.contains(&".zshrc"));
        // 内部 source 用户真实配置
        let zshrc = s
            .files
            .iter()
            .find(|(n, _)| n == ".zshrc")
            .unwrap()
            .1
            .as_str();
        assert!(zshrc.contains("TERMior_REAL_ZDOTDIR") || zshrc.contains(".zshrc"));
        // 注入 OSC 7 / 133
        assert!(zshrc.contains("]7;") || zshrc.contains("__termior_osc7"));
        assert!(zshrc.contains("133"));
    }

    #[test]
    fn bash_uses_rcfile_arg() {
        let s = bash_snippets();
        assert!(s.args.contains(&"--rcfile".to_string()));
        assert!(s.files.iter().any(|(n, _)| n == "termior-bashrc.sh"));
        let rc = s.files[0].1.as_str();
        assert!(rc.contains("PROMPT_COMMAND"));
        assert!(rc.contains("133"));
    }

    #[test]
    #[cfg_attr(windows, ignore = "set TERMIOR_TEST_BASH to the Git Bash executable")]
    fn bash_reports_the_real_exit_code_without_recording_prompt_hooks() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let bash = std::env::var_os("TERMIOR_TEST_BASH").unwrap_or_else(|| "bash".into());
        let mut child = Command::new(bash)
            .args(["--noprofile", "--norc", "-i"])
            .env("HOME", "/nonexistent/termior-shell-test")
            .env("HISTFILE", "/dev/null")
            .env("TERM", "dumb")
            .env("PS1", "")
            .env_remove("PROMPT_COMMAND")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start interactive Bash");
        let script = &bash_snippets().files[0].1;
        writeln!(
            child.stdin.take().unwrap(),
            "PROMPT_COMMAND='printf \"[old:%s]\" \"$?\"'\n{script}\nfalse\ntrue\nbash -c 'exit 7'\nexit 0"
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let marks: Vec<_> = stdout
            .split("\x1b]133;C;")
            .skip(1)
            .map(|s| s.split_once('\x07').unwrap())
            .collect();
        assert_eq!(marks.len(), 4, "{stdout:?}");
        for ((cmd, rest), (expected, code)) in
            marks
                .iter()
                .zip([("false", 1), ("true", 0), ("bash -c 'exit 7'", 7)])
        {
            assert_eq!(*cmd, expected);
            assert!(rest.contains(&format!("\x1b]133;D;{code}\x07")), "{rest:?}");
            assert!(rest.contains(&format!("[old:{code}]")), "{rest:?}");
        }
    }

    #[test]
    fn pwsh_uses_file_arg_and_sources_profile() {
        let s = pwsh_snippets();
        assert!(s.args.contains(&"-File".to_string()));
        let prof = s
            .files
            .iter()
            .find(|(n, _)| n == "profile.ps1")
            .unwrap()
            .1
            .as_str();
        assert!(prof.contains("TERMior_REAL_PROFILE") || prof.contains("$PROFILE"));
        assert!(prof.contains("$PWD.ProviderPath"));
        assert!(prof.contains("FileSystem"));
        assert!(prof.contains("133"));
    }

    #[test]
    fn pwsh_osc7_url_separates_authority_and_path() {
        // Windows `$PWD.ProviderPath` is `C:\Users\...` → after `\`→`/` replace it does NOT
        // start with `/`. Without an explicit separator the hostname glues onto the
        // drive letter (`file://HOSTC:/Users/...`). The snippet must prefix `/` so
        // the emitted URL is `file://host/C:/Users/...`.
        let s = pwsh_snippets();
        let prof = s
            .files
            .iter()
            .find(|(n, _)| n == "profile.ps1")
            .unwrap()
            .1
            .as_str();
        assert!(
            prof.contains(r"if ($path -match '^[A-Za-z]:/') { $path = '/' + $path }"),
            "pwsh OSC 7 must ensure a '/' separates authority and path"
        );
        assert!(
            prof.contains(r#"$raw = "file://$($env:TERMior_HOSTNAME)$path""#),
            "pwsh OSC 7 must build the URL from the slash-prefixed path"
        );
        // The old broken form (path glued directly onto the hostname) must be gone.
        assert!(!prof.contains(r#"file://$($env:TERMior_HOSTNAME)$($PWD"#));
    }

    #[test]
    fn pwsh_does_not_bind_tab_and_marks_command_on_enter() {
        // Binding Tab would replace the default tab-completion handler. The
        // command-start mark must ride on Enter and chain to AcceptLine.
        let s = pwsh_snippets();
        let prof = s
            .files
            .iter()
            .find(|(n, _)| n == "profile.ps1")
            .unwrap()
            .1
            .as_str();
        assert!(
            !prof.contains("-Key Tab"),
            "pwsh integration must not hijack the Tab key"
        );
        assert!(
            prof.contains("-Key Enter"),
            "command mark should bind Enter"
        );
        assert!(
            prof.contains("[Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()"),
            "Enter handler must chain to AcceptLine so the line still submits"
        );
    }

    #[test]
    fn cmd_has_no_integration() {
        assert!(snippets_for(ShellKind::Cmd).is_none());
    }

    #[test]
    fn fish_uses_xdg_config_home_wrapper() {
        let s = fish_snippets();
        assert!(s.args.is_empty());
        let config = s
            .files
            .iter()
            .find(|(n, _)| n == "fish/config.fish")
            .unwrap()
            .1
            .as_str();
        assert!(config.contains("TERMior_REAL_XDG_CONFIG_HOME"));
        assert!(config.contains("fish_preexec"));
        assert!(config.contains("fish_postexec"));
        assert!(config.contains("]7;"));
        assert!(config.contains("133;"));
        assert!(
            snippets_for(ShellKind::Fish).is_some(),
            "fish must participate in shell integration"
        );
    }

    #[test]
    fn injection_emits_osc7_and_osc133() {
        for kind in [
            ShellKind::Zsh,
            ShellKind::Bash,
            ShellKind::Fish,
            ShellKind::Pwsh,
        ] {
            let s = snippets_for(kind).unwrap();
            let all = s.files.iter().map(|(_, c)| c.as_str()).collect::<String>();
            // 必须同时注入 OSC 7 与 OSC 133
            assert!(all.contains("]7;"), "{kind:?} missing OSC 7");
            assert!(all.contains("133;"), "{kind:?} missing OSC 133");
        }
    }

    #[test]
    fn injection_sources_user_real_config() {
        // 关键：内部必须 source 用户真实配置，而非替换
        for kind in [
            ShellKind::Zsh,
            ShellKind::Bash,
            ShellKind::Fish,
            ShellKind::Pwsh,
        ] {
            let s = snippets_for(kind).unwrap();
            let all = s.files.iter().map(|(_, c)| c.as_str()).collect::<String>();
            assert!(
                all.contains("source") || all.contains(". $PROFILE") || all.contains(". $env"),
                "{kind:?} should source real user config"
            );
        }
    }

    #[test]
    fn shellkind_name() {
        assert_eq!(ShellKind::Zsh.name(), "zsh");
        assert_eq!(ShellKind::Fish.name(), "fish");
        assert_eq!(ShellKind::Pwsh.name(), "pwsh");
        assert_eq!(ShellKind::Cmd.name(), "cmd");
    }

    #[test]
    fn shellkind_serialize() {
        let json = serde_json::to_string(&ShellKind::Zsh).unwrap();
        assert_eq!(json, "\"zsh\"");
    }

    #[test]
    fn cd_command_cmd_uses_slash_d_and_double_quotes() {
        let cmd = cd_command(ShellKind::Cmd, false, Path::new(r"D:\foo bar"));
        assert_eq!(cmd, "cd /d \"D:\\foo bar\"\r");
    }

    #[test]
    fn cd_command_powershell_single_quotes_and_escapes_quote() {
        let cmd = cd_command(ShellKind::Pwsh, false, Path::new(r"D:\it's"));
        assert_eq!(cmd, "cd 'D:\\it''s'\r");
        // `$` 在单引号内不展开。
        let cmd = cd_command(ShellKind::PowerShell, false, Path::new(r"C:\$recycle"));
        assert_eq!(cmd, "cd 'C:\\$recycle'\r");
    }

    #[test]
    fn cd_command_posix_native_path() {
        let cmd = cd_command(ShellKind::Bash, false, Path::new("/home/u/proj a"));
        assert_eq!(cmd, "cd '/home/u/proj a'\r");
        let cmd = cd_command(ShellKind::Zsh, false, Path::new("/it's/me"));
        assert_eq!(cmd, "cd '/it'\\''s/me'\r");
    }

    #[test]
    fn cd_command_posix_on_windows_uses_forward_slashes() {
        // Git Bash/MSYS：`cd` 内建不解析反斜杠盘符路径，统一为正斜杠。
        let cmd = cd_command(ShellKind::Bash, false, Path::new(r"D:\foo\bar"));
        assert_eq!(cmd, "cd 'D:/foo/bar'\r");
    }

    #[test]
    fn cd_command_wsl_converts_to_mnt_path() {
        let cmd = cd_command(ShellKind::Bash, true, Path::new(r"D:\proj a"));
        assert_eq!(cmd, "cd '/mnt/d/proj a'\r");
    }

    #[test]
    fn cd_command_unicode_path_passes_through() {
        // Windows 中文路径：非引号字符原样透传，不被转义破坏。
        let cmd = cd_command(ShellKind::Cmd, false, Path::new(r"D:\项目\测试 目录"));
        assert_eq!(cmd, "cd /d \"D:\\项目\\测试 目录\"\r");
        let cmd = cd_command(ShellKind::Pwsh, false, Path::new(r"D:\项目"));
        assert_eq!(cmd, "cd 'D:\\项目'\r");
    }

    #[test]
    fn windows_to_wsl_path_converts_drive_and_separators() {
        let p = Path::new(r"C:\Users\foo\termior-bashrc.sh");
        assert_eq!(windows_to_wsl_path(p), "/mnt/c/Users/foo/termior-bashrc.sh");
        // 无盘符路径原样返回（保守降级）。
        let rel = Path::new("relative/path");
        assert_eq!(windows_to_wsl_path(rel), "relative/path");
    }
}
