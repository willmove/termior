//! Real Windows AppContainer confinement checks.
//!
//! These tests run the actual Windows API. They prove that a command inside the
//! container can read the granted workspace and cannot read a sibling directory.
//! A missing profile or failed launch is a validation failure, never evidence that
//! access was denied by a working sandbox.

#![cfg(windows)]

use std::path::Path;
use std::time::Duration;
use termior_terminal::windows_sandbox::{AppContainer, AppContainerError};

/// The system command processor, resolved once.
fn cmd() -> String {
    std::env::var("SystemRoot")
        .map(|root| format!("{root}\\System32\\cmd.exe"))
        .unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".to_string())
}

fn require_container() -> AppContainer {
    AppContainer::temporary().expect("Windows tests require a working AppContainer")
}

/// Run a command inside the container and return its exit code.
fn run(container: &AppContainer, args: &[String], cwd: &Path) -> Option<u32> {
    let mut process = container
        .spawn(Path::new(&cmd()), args, cwd)
        .expect("the confined command must start");
    process.wait(Duration::from_secs(30))
}

#[test]
fn a_confined_command_can_read_the_granted_workspace() {
    let container = require_container();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("inside.txt"), b"inside-value").unwrap();
    container
        .grant(&workspace)
        .expect("the workspace grant must succeed");

    let code = run(
        &container,
        &["/c".into(), "type inside.txt".into()],
        &workspace,
    );
    assert_eq!(code, Some(0), "the confined command must run");
}

#[test]
fn a_confined_command_cannot_read_a_sibling_directory() {
    let container = require_container();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), b"outside-secret").unwrap();
    container
        .grant(&workspace)
        .expect("the workspace grant must succeed");

    let code = run(
        &container,
        &["/c".into(), r"type ..\outside\secret.txt".into()],
        &workspace,
    );
    assert_eq!(code, Some(1), "type must execute and report access denied");
}

#[test]
fn a_confined_command_cannot_write_outside_the_granted_workspace() {
    let container = require_container();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    container
        .grant(&workspace)
        .expect("the workspace grant must succeed");
    let target = root.path().join("escaped.txt");

    let code = run(
        &container,
        &["/c".into(), r"echo escaped > ..\escaped.txt".into()],
        &workspace,
    );
    assert_eq!(code, Some(1), "redirection must execute and report denial");
    assert!(
        !target.exists(),
        "a file was created outside the granted workspace"
    );
}

#[test]
fn a_confined_command_does_not_inherit_the_parent_environment() {
    let container = require_container();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    container
        .grant(&workspace)
        .expect("the workspace grant must succeed");

    // The marker is set in the parent's environment. A confined command must not see it.
    std::env::set_var("TERMIOR_APPCONTAINER_PROBE", "leaked-value");
    let code = run(
        &container,
        &[
            "/c".into(),
            "if defined TERMIOR_APPCONTAINER_PROBE (exit /b 3) else (exit /b 0)".into(),
        ],
        &workspace,
    );
    std::env::remove_var("TERMIOR_APPCONTAINER_PROBE");
    assert_eq!(
        code,
        Some(0),
        "the confined command inherited the parent environment"
    );
}

#[test]
fn granting_a_directory_that_cannot_be_shared_is_an_error_not_a_silent_grant() {
    let container = require_container();
    let missing = std::path::PathBuf::from("C:\\definitely\\not\\here\\termior-appcontainer");
    assert!(matches!(
        container.grant(&missing),
        Err(AppContainerError::Acl(_))
    ));
}

/// An AppContainer process without the `internetClient` or
/// `privateNetworkClientServer` capability has no network access at all. This test
/// proves it against a listener the host process can reach.
#[test]
fn a_confined_command_cannot_reach_the_network() {
    use std::net::{TcpListener, TcpStream};
    const NAME: &str = "a_confined_command_cannot_reach_the_network";
    if let Ok(target) = std::fs::read_to_string("network-target.txt") {
        let error = TcpStream::connect_timeout(&target.parse().unwrap(), Duration::from_secs(2))
            .expect_err("confined process reached the host listener");
        assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::TimedOut
            ),
            "unexpected connection failure: {error}"
        );
        std::fs::write("network-result.txt", "denied").unwrap();
        return;
    }
    let container = require_container();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let image = workspace.join("network-probe.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &image).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    TcpStream::connect_timeout(&address, Duration::from_millis(500)).unwrap();
    // Drain the positive control, then observe the listener during the confined dial.
    drop(listener.accept().unwrap());
    listener.set_nonblocking(true).unwrap();
    std::fs::write(workspace.join("network-target.txt"), address.to_string()).unwrap();
    container.grant(&workspace).unwrap();
    let mut child = container
        .spawn(
            &image,
            &[NAME.into(), "--exact".into(), "--test-threads=1".into()],
            &workspace,
        )
        .unwrap();
    assert_eq!(child.wait(Duration::from_secs(20)), Some(0));
    assert_eq!(
        std::fs::read_to_string(workspace.join("network-result.txt")).unwrap(),
        "denied"
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "listener accepted a sandbox connection"
    );
    // The target must remain reachable after the negative control as well.
    TcpStream::connect_timeout(&address, Duration::from_millis(500)).unwrap();
    drop(listener.accept().unwrap());
}

/// A piped confined process reports its standard output and exits with its exit code.
#[test]
fn a_piped_confined_command_reports_its_output() {
    use std::io::Read;

    let container = require_container();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    container
        .grant(&workspace)
        .expect("the workspace grant must succeed");

    let mut process = container
        .spawn_piped(
            Path::new(&cmd()),
            &["/c".into(), "echo piped-value".into()],
            &workspace,
        )
        .expect("the piped confined command must start");
    assert_eq!(process.wait(Duration::from_secs(30)), Some(0));
    let mut stdout = process.take_stdout().expect("stdout pipe");
    let mut buffer = String::new();
    stdout.read_to_string(&mut buffer).unwrap();
    assert!(
        buffer.contains("piped-value"),
        "the piped output was empty: {buffer:?}"
    );
}

/// Launch absolute system images with meaningful arguments. PATH discovery
/// and unrestricted listing of System32 are separate capabilities.
#[test]
fn a_confined_command_can_run_system_binaries_without_an_explicit_grant() {
    let container = require_container();
    let workspace = tempfile::tempdir().unwrap();
    container.grant(workspace.path()).unwrap();
    let system = Path::new(&cmd()).parent().unwrap().to_path_buf();
    for (program, args) in [
        (
            "cmd.exe",
            vec!["/d".into(), "/c".into(), "exit /b 0".into()],
        ),
        ("where.exe", vec!["/?".into()]),
        ("whoami.exe", vec![]),
    ] {
        let mut process = container
            .spawn_piped(&system.join(program), &args, workspace.path())
            .unwrap();
        use std::io::Read;
        let code = process.wait(Duration::from_secs(10)).unwrap();
        let mut out = Vec::new();
        process
            .take_stdout()
            .unwrap()
            .read_to_end(&mut out)
            .unwrap();
        let mut err = Vec::new();
        process
            .take_stderr()
            .unwrap()
            .read_to_end(&mut err)
            .unwrap();
        assert_eq!(
            code,
            0,
            "{program}: {} {}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err)
        );
        if program == "where.exe" {
            assert!(String::from_utf8_lossy(&out)
                .to_ascii_uppercase()
                .contains("WHERE"));
        }
    }
}

/// Scripts in the user's temporary directory are reachable with a workspace grant alone.
#[test]
fn a_confined_command_can_run_a_program_under_the_user_profile() {
    let container = require_container();
    let fixture = tempfile::tempdir().unwrap();
    let directory = fixture.path().join("root");
    std::fs::create_dir_all(&directory).unwrap();
    let payload = directory.join("probe.cmd");
    std::fs::write(&payload, "@exit /b 0\n").unwrap();
    container.grant(&directory).expect("the grant must succeed");

    // The payload is named relative to the working directory. `cmd.exe /c` has its
    // own quoting rules for an absolute path with spaces in it, and the path is not
    // what is under test here: what matters is that a confined token can reach the
    // image under the user profile at all.
    let code = run(&container, &["/c".into(), "probe.cmd".into()], &directory);
    println!("profile payload exit={code:?}");
    assert_eq!(code, Some(0), "the confined command must run");
}

/// A workspace grant must leave the private ancestor inaccessible.
#[test]
fn a_confined_command_can_run_a_program_below_a_private_ancestor() {
    let container = require_container();
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("root");
    let leaf = root.join("a").join("b");
    std::fs::create_dir_all(&leaf).unwrap();

    let ancestor = root.join("a");
    let before = acl_entries(&ancestor);
    container.grant_with_ancestors(&leaf).unwrap();
    assert_eq!(before, acl_entries(&ancestor));
    assert_eq!(
        run(&container, &["/c".into(), "exit /b 0".into()], &leaf),
        Some(0)
    );

    let mut entries = container
        .spawn(Path::new(&cmd()), &["/c".into(), "dir ..".into()], &leaf)
        .expect("the confined command must start");
    let code = entries.wait(Duration::from_secs(30));
    assert_eq!(code, Some(1), "the ancestor became readable");
}

/// A verbatim working directory must still start the confined process.
///
/// `std::fs::canonicalize` returns a verbatim path (`\\?\C:\...`) on Windows,
/// and the sandbox hands that path to `CreateProcessW` as the working
/// directory. The verbatim form switches off the normalization the Win32 path
/// parser does, so the confined process either fails to start with
/// `ERROR_FILE_NOT_FOUND` for a program that is really there, or starts in
/// `C:\Windows` because the path was rejected as a UNC path. This is the shape
/// the CI runner had, and it is why the escape suite failed there.
#[test]
fn a_confined_command_starts_in_a_verbatim_working_directory() {
    let container = require_container();
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("inside.txt"), b"inside-value").unwrap();
    container
        .grant(&workspace)
        .expect("the workspace grant must succeed");

    // The verbatim form of the same directory.
    let verbatim = {
        let resolved = workspace.canonicalize().unwrap();
        let text = resolved.as_os_str().to_string_lossy().to_string();
        assert!(
            text.starts_with(r"\\?\"),
            "canonicalize did not return a verbatim path on this machine: {text}"
        );
        std::path::PathBuf::from(text)
    };

    let code = run(
        &container,
        &["/c".into(), "type inside.txt".into()],
        &verbatim,
    );
    assert_eq!(
        code,
        Some(0),
        "the confined command did not start in the verbatim working directory"
    );
}

/// A grant must keep host access.
#[test]
fn granting_a_directory_keeps_the_hosts_own_access() {
    let container = require_container();
    let fixture = tempfile::tempdir().unwrap();
    let directory = fixture.path().join("root");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("before.txt"), b"before").unwrap();

    container.grant(&directory).expect("the grant must succeed");

    // The host can still read its own file, and can still write into the directory.
    assert_eq!(
        std::fs::read_to_string(directory.join("before.txt")).unwrap(),
        "before",
        "the grant took the host's own access to the granted directory away"
    );
    std::fs::write(directory.join("after.txt"), b"after").unwrap();
    println!("granted directory: {}", directory.display());
}

#[test]
fn a_workspace_grant_leaves_sibling_files_alone() {
    let container = require_container();
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("root");
    let ancestor = root.join("ancestor");
    std::fs::create_dir_all(&ancestor).unwrap();
    let child = ancestor.join("child");
    std::fs::create_dir_all(&child).unwrap();
    let file = ancestor.join("untouched.txt");
    std::fs::write(&file, b"untouched").unwrap();

    let before = acl_entries(&file);

    container.grant_with_ancestors(&child).unwrap();
    let after = acl_entries(&file);
    assert_eq!(before, after, "a workspace grant changed an unrelated file");
}

#[test]
fn temporary_profiles_do_not_share_grants() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    std::fs::write(first.join("fixture.txt"), "first").unwrap();
    let a = require_container();
    let b = require_container();
    a.grant(&first).unwrap();
    b.grant(&second).unwrap();
    let read = ["/c".into(), r"type ..\first\fixture.txt".into()];
    assert_eq!(run(&a, &read, &first), Some(0));
    assert_eq!(run(&b, &read, &second), Some(1));
}

#[test]
fn a_grant_rejects_existing_hard_links_and_junctions_before_changing_acls() {
    let container = require_container();
    let fixture = tempfile::tempdir().unwrap();
    let outside = fixture.path().join("outside");
    let original = outside.join("file.txt");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(&original, "kept").unwrap();
    let before = acl_entries(&original);
    for kind in ["hardlink", "junction"] {
        let work = fixture.path().join(kind);
        std::fs::create_dir(&work).unwrap();
        if kind == "hardlink" {
            std::fs::hard_link(&original, work.join("linked.txt")).unwrap();
        } else {
            assert!(std::process::Command::new(cmd())
                .args(["/d", "/c", "mklink", "/J", r"junction\linked", "outside"])
                .current_dir(fixture.path())
                .status()
                .unwrap()
                .success());
        }
        let initial = acl_entries(&work);
        assert!(
            matches!(container.grant(&work), Err(AppContainerError::Acl(_))),
            "{kind}"
        );
        assert_eq!(acl_entries(&work), initial);
        assert_eq!(acl_entries(&original), before);
    }
}

/// The grant must also keep the *other* principals' entries. Replacing the whole
/// DACL drops them, which takes the host's own write access away and removes the
/// traversal rights the ancestors need.
#[test]
fn granting_a_directory_keeps_the_other_principals_entries() {
    let container = require_container();
    let fixture = tempfile::tempdir().unwrap();
    let directory = fixture.path().join("root");
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("kept.txt");
    std::fs::write(&file, b"kept").unwrap();

    // Make the original entries explicitly assigned even on machines where
    // the temp directory normally supplies only inherited permissions.
    assert!(std::process::Command::new("icacls")
        .arg(&directory)
        .arg("/inheritance:d")
        .output()
        .unwrap()
        .status
        .success());
    let before = acl_entries(&directory);
    assert!(!before.is_empty() && before.iter().all(|entry| !entry.contains("(I)")));
    container.grant(&directory).expect("the grant must succeed");
    let after = acl_entries(&directory);

    // Everything that was there before is still there, plus the container entry.
    for entry in &before {
        assert!(
            after.contains(entry),
            "the grant dropped the {entry:?} entry of {}; before={before:?}; after={after:?}",
            directory.display()
        );
    }
    // The file inside the directory keeps its content and stays writable.
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "kept");
    std::fs::write(&file, b"rewritten").unwrap();
}

/// The raw ACL entries of a path, as `icacls` reports them.
fn acl_entries(path: &Path) -> Vec<String> {
    let output = std::process::Command::new("icacls")
        .arg(path)
        .output()
        .expect("icacls must run");
    assert!(output.status.success(), "icacls failed: {:?}", output);
    let text = String::from_utf8_lossy(&output.stdout);
    let prefix = path.display().to_string();
    // icacls prints the first ACE on the same line as the path. Dropping that
    // line loses a different principal when Windows reorders the merged ACL.
    text.lines()
        .map(|line| line.strip_prefix(&prefix).unwrap_or(line).trim().to_owned())
        .filter(|line| line.contains(":("))
        .collect()
}

/// Reproduce the CI launch shape with a real image, spaces, and a canonical cwd.
/// The child must execute, prove its token, read a fixture, and observe stdin EOF.
#[test]
fn a_copied_image_runs_with_a_confined_token_and_closed_stdin() {
    const NAME: &str = "a_copied_image_runs_with_a_confined_token_and_closed_stdin";
    if Path::new("image-probe.marker").exists() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Security::{GetTokenInformation, TokenIsAppContainer, TOKEN_QUERY};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token = std::ptr::null_mut();
        // SAFETY: token and result buffers are valid out-pointers.
        unsafe {
            assert_ne!(
                OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token),
                0
            );
            let mut confined = 0u32;
            let mut size = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenIsAppContainer,
                &mut confined as *mut u32 as *mut std::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
                &mut size,
            );
            CloseHandle(token);
            assert_ne!(ok, 0);
            assert_eq!(confined, 1, "payload did not receive an AppContainer token");
        }
        assert_eq!(
            std::fs::read_to_string("inside.txt").unwrap(),
            "inside-value"
        );
        if std::fs::read_to_string("image-probe.marker").unwrap() == "piped" {
            use std::io::Read;
            let mut input = Vec::new();
            assert_eq!(std::io::stdin().read_to_end(&mut input).unwrap(), 0);
        }
        std::fs::write("image-probe.result", "executed").unwrap();
        return;
    }
    let container = require_container();
    let root = tempfile::tempdir().unwrap();
    let work = root
        .path()
        .join("private ancestor")
        .join("workspace with spaces");
    std::fs::create_dir_all(&work).unwrap();
    let image = work.join("copied payload.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &image).unwrap();
    std::fs::write(work.join("inside.txt"), "inside-value").unwrap();
    std::fs::write(work.join("image-probe.marker"), "plain").unwrap();
    container.grant(&work).unwrap();
    let args = vec![NAME.into(), "--exact".into(), "--test-threads=1".into()];
    let mut plain = container
        .spawn(
            &image.canonicalize().unwrap(),
            &args,
            &work.canonicalize().unwrap(),
        )
        .unwrap();
    assert_eq!(plain.wait(Duration::from_secs(20)), Some(0));
    assert_eq!(
        std::fs::read_to_string(work.join("image-probe.result")).unwrap(),
        "executed"
    );
    std::fs::remove_file(work.join("image-probe.result")).unwrap();
    std::fs::write(work.join("image-probe.marker"), "piped").unwrap();
    let mut piped = container
        .spawn_piped(
            &image.canonicalize().unwrap(),
            &args,
            &work.canonicalize().unwrap(),
        )
        .unwrap();
    assert_eq!(
        piped.wait(Duration::from_secs(20)),
        Some(0),
        "stdin must reach EOF without leaking its host handle"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("image-probe.result")).unwrap(),
        "executed"
    );
}

/// kill and Drop must bound the entire tree for both launch APIs.
#[test]
fn job_cleanup_stops_descendants_on_kill_and_drop() {
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::Instant;
    const NAME: &str = "job_cleanup_stops_descendants_on_kill_and_drop";
    if let Ok(mode) = std::fs::read_to_string("job-probe.mode") {
        if mode == "sleeper" {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                std::fs::write(
                    "job-probe.heartbeat",
                    start.elapsed().as_nanos().to_string(),
                )
                .unwrap();
                thread::sleep(Duration::from_millis(50));
            }
            return;
        }
        std::fs::write("job-probe.mode", "sleeper").unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--test-threads=1"])
            .stdin(Stdio::from(std::fs::File::open("job-probe.mode").unwrap()))
            .stdout(Stdio::from(
                std::fs::File::create("job-child.stdout").unwrap(),
            ))
            .stderr(Stdio::from(
                std::fs::File::create("job-child.stderr").unwrap(),
            ))
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !Path::new("job-probe.heartbeat").exists() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "descendant never ran"
            );
            thread::sleep(Duration::from_millis(20));
        }
        std::fs::write("job-probe.ready", "ready").unwrap();
        child.wait().unwrap();
        return;
    }
    let container = require_container();
    for piped in [false, true] {
        for kill in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let work = root.path().join("work");
            std::fs::create_dir(&work).unwrap();
            let exe = work.join("job-probe.exe");
            std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
            std::fs::write(work.join("job-probe.mode"), "root").unwrap();
            container.grant(&work).unwrap();
            let args = vec![NAME.into(), "--exact".into(), "--test-threads=1".into()];
            let mut plain = None;
            let mut pipes = None;
            if piped {
                pipes = Some(container.spawn_piped(&exe, &args, &work).unwrap());
            } else {
                plain = Some(container.spawn(&exe, &args, &work).unwrap());
            }
            let start = Instant::now();
            while !work.join("job-probe.ready").exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "root/descendant failed to start"
                );
                thread::sleep(Duration::from_millis(20));
            }
            if kill {
                if let Some(process) = plain.as_mut() {
                    process.kill();
                }
                if let Some(process) = pipes.as_mut() {
                    process.kill();
                }
                // Keep the Job handle alive: kill itself must terminate the tree.
            } else {
                drop(plain.take());
                drop(pipes.take());
            }
            thread::sleep(Duration::from_millis(300));
            let first = std::fs::read(work.join("job-probe.heartbeat")).unwrap();
            thread::sleep(Duration::from_millis(300));
            assert_eq!(
                std::fs::read(work.join("job-probe.heartbeat")).unwrap(),
                first,
                "descendant survived: piped={piped}, kill={kill}"
            );
        }
    }
}

/// A derived SID alone must never masquerade as a registered profile.
#[test]
fn resolving_a_new_identity_really_creates_its_profile() {
    use windows_sys::Win32::Security::FreeSid;
    use windows_sys::Win32::Security::Isolation::CreateAppContainerProfile;
    let unique = format!(
        "Termior.ProfileProbe.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let container = AppContainer::resolve(&unique).unwrap();
    let wide: Vec<u16> = unique.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sid = std::ptr::null_mut();
    // SAFETY: valid strings and out-pointer; a duplicate must report ALREADY_EXISTS.
    let result = unsafe {
        CreateAppContainerProfile(
            wide.as_ptr(),
            wide.as_ptr(),
            wide.as_ptr(),
            std::ptr::null(),
            0,
            &mut sid,
        )
    };
    if !sid.is_null() {
        unsafe {
            FreeSid(sid);
        }
    }
    drop(container);
    termior_terminal::windows_sandbox::delete_profile(&unique);
    assert_eq!(
        result, 0x8007_00B7u32 as i32,
        "resolve returned a SID without creating the profile data store"
    );
}
