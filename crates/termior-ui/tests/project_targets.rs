//! Run with TERMIOR_TEST_WSL=Name1,Name2 on Windows. Uses only newly created
//! temporary directories, and never changes the user's Git configuration.
#![cfg(windows)]
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::Command,
    time::Duration,
};
use termior_ai::{EnvironmentProfile, PinnedEnvironment};
use termior_editor::EditorBuffer;
use termior_security::workspace::WorkspaceAuthRegistry;
use termior_terminal::{PtySession, PtySessionConfig};
use termior_terminal_core::shell_integration::{wsl_project, ShellKind};
use termior_vcs::GitRepository;

fn verify(root: &Path, name: &str) {
    fs::create_dir(root).unwrap();
    let path = root.join("中文.txt");
    fs::write(&path, "same name").unwrap();
    let mut editor = EditorBuffer::open(&path).unwrap();
    editor.insert(name).unwrap();
    editor.save().unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{name}same name")
    );
    let auth = WorkspaceAuthRegistry::with_roots([root.to_string_lossy().replace('\\', "/")]);
    let distro = wsl_project(root);
    let mut git = if let Some((dist, linux)) = &distro {
        let mut command = Command::new("wsl.exe");
        command.args(["-d", dist, "--cd", linux, "--exec", "git"]);
        command
    } else {
        let mut command = Command::new("git");
        command.current_dir(root);
        command
    };
    assert!(git
        .args(["init", "--quiet", "-b", "test-target"])
        .status()
        .unwrap()
        .success());
    let repo = GitRepository::open(root, &auth).unwrap();
    repo.stage_file("中文.txt").unwrap();
    assert_eq!(repo.status().unwrap()[0].path, "中文.txt");
    let pin = PinnedEnvironment::pin(EnvironmentProfile::Direct, root);
    assert_eq!(pin.root, root);
    if let Some((distribution, linux)) = &distro {
        let native = PinnedEnvironment::pin(
            EnvironmentProfile::Wsl {
                distribution: distribution.clone(),
            },
            root,
        );
        let executor = termior_ai::ToolExecutor::new_in_environment(
            root,
            termior_ai::ToolRegistry::new(auth.clone()),
            native.id,
        )
        .unwrap();
        let output = executor
            .execute_approved(
                "run_command",
                r#"{"command":"printf '%s@%s' \"$WSL_DISTRO_NAME\" \"$PWD\"; exit 7"}"#,
            )
            .unwrap();
        assert!(
            output.contains("exit=7 ") && output.ends_with(&format!("{distribution}@{linux}")),
            "{output}"
        );
    }
    let config = PtySessionConfig {
        shell: Some(if distro.is_some() {
            ShellKind::Bash
        } else {
            ShellKind::Pwsh
        }),
        wsl_distribution: distro.as_ref().map(|(d, _)| d.clone()),
        shell_integration: true,
        cwd: Some(root.to_string_lossy().into_owned()),
        workspace_auth: Some(auth),
        ..Default::default()
    };
    let mut session = PtySession::spawn(&config).unwrap();
    let mut reader = session.take_reader().unwrap();
    let reply = session.writer();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0; 8192];
        let mut pending = Vec::new();
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            pending.extend_from_slice(&buf[..n]);
            if pending.windows(4).any(|w| w == b"\x1b[6n") {
                let _ = reply.lock().unwrap().write_all(b"\x1b[1;1R");
                pending.clear();
            }
            if pending.len() > 3 {
                pending.drain(..pending.len() - 3);
            }
            if tx
                .send(String::from_utf8_lossy(&buf[..n]).into_owned())
                .is_err()
            {
                break;
            }
        }
    });
    let command = if let Some((_, linux)) = &distro {
        format!("if [ \"$PWD\" = '{linux}' ]; then printf %s \"$WSL_DISTRO_NAME\" > terminal-target; fi\r")
    } else {
        format!("if ($PWD.Path -eq '{}') {{ Set-Content -Path terminal-target -NoNewline -Value Local }}\r",root.display().to_string().replace('\'',"''"))
    };
    let marker = root.join("terminal-target");
    for i in 0..150 {
        if i == 5 || i == 60 {
            session
                .writer()
                .lock()
                .unwrap()
                .write_all(command.as_bytes())
                .unwrap();
        }
        if fs::read_to_string(&marker).as_deref().ok() == Some(name) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = session.kill();
    let output = rx.try_iter().collect::<String>();
    let tail = output
        .chars()
        .rev()
        .take(800)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    assert_eq!(
        fs::read_to_string(&marker).ok().as_deref(),
        Some(name),
        "{tail:?}"
    );
    eprintln!(
        "Verified {name}, project={}, task host={}",
        pin.root.display(),
        pin.host
    );
}

#[test]
fn local_project_target() {
    let space = tempfile::tempdir().unwrap();
    // Match valid_workspace in the desktop entry point. CI supplies an 8.3
    // TEMP path (RUNNER~1), while libgit2 reports the expanded directory.
    let canonical = space.path().canonicalize().unwrap();
    let text = canonical.to_str().unwrap();
    let root = Path::new(text.strip_prefix(r"\\?\").unwrap_or(text));
    verify(&root.join("same-project"), "Local");
}

#[test]
#[ignore = "requires named Windows Subsystem for Linux distributions"]
fn wsl_project_targets() {
    for name in std::env::var("TERMIOR_TEST_WSL").unwrap().split(',') {
        let tmp = format!(r"\\wsl.localhost\{name}\tmp");
        let space = tempfile::Builder::new()
            .prefix("termior-test-")
            .tempdir_in(tmp)
            .unwrap();
        verify(&space.path().join("same-project"), name);
    }
}
