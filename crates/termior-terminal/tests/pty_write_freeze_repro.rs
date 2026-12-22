//! 回归：阻塞的 PTY 写入不得持有服务层的表锁。
//!
//! 背景：子进程不读 stdin 时，PTY 写入会长期阻塞（实测 8 MiB 写入 5 秒内不返回）。
//! 修复前 `LocalTerminalService::write_stdin` 在持有 `ptys` / `pane_writers` 表锁时
//! 做这个阻塞写，导致 `session_ids` / `resize` / `kill` / `release` 全部跟着卡死；
//! 修复后句柄在锁内克隆、锁外写入。
//!
//! 运行：cargo test -p termior-terminal --test pty_write_freeze_repro -- --nocapture --test-threads=1
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use termior_terminal::{
    CommandCreate, CommandOwner, Controller, LocalTerminalService, PtySessionConfig,
    TerminalBridge, TerminalService,
};

/// spawn 一个 shell，并在其中前台运行一个不读 stdin 的长命令。
fn spawn_busy_child() -> TerminalBridge {
    let config = PtySessionConfig {
        shell_program: Some(if cfg!(windows) {
            "cmd.exe".into()
        } else {
            "sh".into()
        }),
        ..PtySessionConfig::default()
    };
    let bridge = TerminalBridge::spawn(&config).expect("spawn PTY");
    std::thread::sleep(Duration::from_millis(1500));
    let command = if cfg!(windows) {
        "ping -n 30 127.0.0.1\r"
    } else {
        "sleep 30\n"
    };
    bridge
        .writer()
        .write_all(command.as_bytes())
        .expect("write command");
    std::thread::sleep(Duration::from_millis(1200));
    bridge
}

fn pane_request() -> CommandCreate {
    let root = std::env::current_dir().expect("cwd").display().to_string();
    CommandCreate {
        owner: CommandOwner::User,
        project_dir: root.clone(),
        environment_id: "direct-pane".into(),
        cwd: root,
        shell: "cmd.exe".into(),
        command: String::new(),
        interactive: true,
        rows: 24,
        cols: 80,
    }
}

/// 前提（仍然成立）：底层写句柄在子进程不读 stdin 时会阻塞。
#[test]
fn pty_write_blocks_when_child_never_reads_stdin() {
    let mut bridge = spawn_busy_child();
    let writer = bridge.writer();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = writer.write_all(&vec![b'x'; 8 * 1024 * 1024]);
        let _ = tx.send(result.is_ok());
    });
    let started = Instant::now();
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(value) => println!(
            "写句柄未阻塞（ok={value}，{:?}）——本机阈值不同，跳过",
            started.elapsed()
        ),
        Err(_) => println!("前提确认：8 MiB 写入 5 秒内未返回（子进程不读 stdin）"),
    }
    let _ = bridge.kill();
}

/// 回归：阻塞写期间，服务层的表锁必须保持可用。
#[test]
fn blocking_write_does_not_hold_the_service_table_locks() {
    let mut bridge = spawn_busy_child();
    let service = Arc::new(LocalTerminalService::new(1024));
    let id = service
        .register_pane(pane_request(), bridge.writer())
        .expect("register pane");

    let writer_service = Arc::clone(&service);
    let writer_id = id.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result =
            writer_service.write_stdin(&writer_id, &Controller::User, &vec![b'x'; 8 * 1024 * 1024]);
        let _ = tx.send(result.is_ok());
    });
    // 给写线程时间进入阻塞的 PTY 写。
    std::thread::sleep(Duration::from_millis(1500));

    let probe_service = Arc::clone(&service);
    let (probe_tx, probe_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = probe_tx.send(probe_service.session_ids().len());
    });
    let started = Instant::now();
    match probe_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(count) => println!(
            "FIXED: 写阻塞期间 session_ids 在 {:?} 内返回（{count} 个会话）",
            started.elapsed()
        ),
        Err(_) => panic!("回归：阻塞写仍然持有服务层表锁（session_ids 3 秒内未返回）"),
    }
    let _ = rx.recv_timeout(Duration::from_millis(100));
    let _ = bridge.kill();
}
