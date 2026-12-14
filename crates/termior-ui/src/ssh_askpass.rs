//! Isolated OpenSSH askpass process. Never initialize app logging or a workspace.
use gpui::{px, size, AppContext, Bounds, Focusable, WindowBounds};
use std::{io::Write, process::Command};
use termior_ssh::{
    credentials::{self, Kind},
    Profile,
};

fn reply(secret: &str) -> ! {
    let mut out = std::io::stdout().lock();
    let ok = writeln!(out, "{secret}").and_then(|_| out.flush()).is_ok();
    std::process::exit(if ok { 0 } else { 1 });
}

fn resolved_destination(profile: &Profile) -> (String, String, bool) {
    let mut cmd = Command::new("ssh");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd.arg("-G");
    if !profile.user.is_empty() {
        cmd.args(["-l", &profile.user]);
    }
    if let Some(port) = profile.port {
        cmd.args(["-p", &port.to_string()]);
    }
    cmd.arg("--").arg(&profile.host);
    let mut user = profile.user.clone();
    let mut host = profile.host.clone();
    let mut direct = false;
    if let Ok(output) = cmd.output() {
        if output.status.success() {
            direct = profile.jump_host.is_empty();
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                if ["proxyjump ", "proxycommand "].iter().any(|prefix| {
                    line.strip_prefix(prefix)
                        .is_some_and(|value| value != "none")
                }) {
                    direct = false;
                }
                if let Some(value) = line.strip_prefix("user ") {
                    user = value.into();
                }
                if let Some(value) = line.strip_prefix("hostname ") {
                    host = value.into();
                }
            }
        }
    }
    (user, host, direct)
}

pub fn run() -> ! {
    // 独立 askpass 进程：按持久化设置（缺省系统语言）初始化界面语言。
    let (preset, _, _) = crate::workspace_view::load_settings();
    termior_i18n::init(preset.language.as_deref());
    // Background Explorer cancellation also dismisses a pending native trust/
    // credential prompt, even if ssh has already exited before process cleanup.
    if let Some(dir) = std::env::var_os("TERMIOR_SSH_ASKPASS_CANCEL_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::thread::spawn(move || loop {
            if !dir.is_dir() {
                std::process::exit(1);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        });
    }
    let Some(prompt) = std::env::args().nth(1) else {
        std::process::exit(1)
    };
    if let Some(endpoint) = std::env::var_os("TERMIOR_SSH_AUTH_ENDPOINT") {
        let endpoint =
            serde_json::from_str::<termior_ssh::auth::Endpoint>(&endpoint.to_string_lossy())
                .unwrap_or_else(|_| std::process::exit(1));
        let mode = std::env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
        match termior_ssh::auth::request(&endpoint, &prompt, &mode) {
            Ok(Some(secret)) => reply(&secret),
            _ => std::process::exit(1), // Never fall back to a second prompt.
        }
    }
    let profile: Profile = std::env::var("TERMIOR_SSH_ASKPASS_PROFILE")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|p: &Profile| p.validate().is_ok())
        .unwrap_or_else(|| std::process::exit(1));
    // OpenSSH host trust is always explicit; never answer from the credential vault.
    if std::env::var("SSH_ASKPASS_PROMPT").as_deref() == Ok("confirm")
        || prompt.contains("Are you sure you want to continue connecting")
    {
        let result = rfd::MessageDialog::new()
            .set_title(t!("askpass.host_fingerprint_title"))
            .set_description(&prompt)
            .set_buttons(rfd::MessageButtons::YesNo)
            .set_level(rfd::MessageLevel::Warning)
            .show();
        if result == rfd::MessageDialogResult::Yes {
            reply("yes")
        }
        std::process::exit(1);
    }
    if std::env::var("SSH_ASKPASS_PROMPT").as_deref() == Ok("none") {
        rfd::MessageDialog::new()
            .set_title(t!("askpass.auth_notice_title"))
            .set_description(&prompt)
            .show();
        std::process::exit(0);
    }
    let (user, host, direct) = resolved_destination(&profile);
    let kind = credentials::prompt_kind(&profile, &prompt, &user, &host);
    // A ProxyJump child's server-controlled keyboard-interactive prompt can mimic
    // the final host. OpenSSH askpass does not expose which hop invoked it.
    let mut error = (!direct).then(|| t!("askpass.proxy_credential_hint").to_string());
    if profile.use_saved_credentials && direct {
        if let Some(kind) = kind {
            // A rejected saved password must not cause repeated automatic attempts.
            let first_attempt = std::env::var_os("TERMIOR_SSH_ASKPASS_STATE").is_some_and(|dir| {
                let path = std::path::PathBuf::from(dir).join(match kind {
                    Kind::Password => "password-used",
                    Kind::Passphrase => "passphrase-used",
                });
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .is_ok()
            });
            if first_attempt {
                match credentials::load(&profile, kind) {
                    Ok(Some(secret)) => reply(&secret),
                    Ok(None) => (),
                    Err(message) => error = Some(message),
                }
            }
        }
    }
    let prompt = format!(
        "{} · {}\n{}{}",
        profile.name,
        profile.host,
        prompt,
        error.map(|e| format!("\n{e}")).unwrap_or_default()
    );
    crate::gpu::run_desktop(move |cx| {
        let bounds = Bounds::centered(None, size(px(600.), px(330.)), cx);
        crate::monospace_font::init_default(cx.text_system());
        termior_ui_kit::init_with_monospace(cx, crate::monospace_font::default_family());
        let opening = gpui::open_window(
            crate::app_identity::window_options(WindowBounds::Windowed(bounds)),
            cx,
            move |window, cx| {
                let view = cx.new(|cx| crate::ssh_view::SshView::new_prompt(prompt, cx));
                window.set_window_title(&t!("askpass.window_title"));
                window.focus(&view.read(cx).focus_handle(cx), cx);
                window.on_window_should_close(cx, |_, _| std::process::exit(1));
                window.activate_window();
                view
            },
        );
        cx.spawn(async move |_| {
            if opening.await.is_err() {
                std::process::exit(1);
            }
        })
        .detach();
    });
    std::process::exit(1)
}
