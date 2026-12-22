//! 回归：向 hook 的 stdin 写事件不得绕过 timeout。
//!
//! 修复前 `HookRunner::run` 在调用 `wait_timeout` 之前同步写 stdin；hook 不读 stdin 且负载
//! 超过管道缓冲时写入永久阻塞，timeout=1s 也永远走不到（实测 8 秒未返回）。
//! 修复后写入放到独立线程，run() 只按 timeout 等待子进程。
//!
//! 运行：cargo test -p termior-hooks --test stdin_write_bypasses_timeout_repro -- --nocapture
use std::sync::mpsc;
use std::time::{Duration, Instant};
use termior_hooks::runner::*;

#[test]
fn hook_stdin_write_does_not_bypass_the_timeout() {
    let runner = HookRunner {
        timeout: Duration::from_secs(1),
        ..HookRunner::default()
    };

    // 不读 stdin、只睡眠的 hook。
    let (program, args) = if cfg!(windows) {
        (
            "cmd",
            vec!["/c".to_string(), "ping -n 30 127.0.0.1 >nul".to_string()],
        )
    } else {
        ("sh", vec!["-c".to_string(), "sleep 30".to_string()])
    };

    // 事件负载远大于匿名管道缓冲（几 KB ~ 64 KB），迫使写入阻塞。
    let event = HookEvent {
        schema_version: HOOK_SCHEMA_VERSION,
        point: HookPoint::PreTool,
        task_id: "task".into(),
        tool: Some("write_file".into()),
        arguments: Some(serde_json::json!({ "content": "x".repeat(4 * 1024 * 1024) })),
    };

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = runner.run(program, &args, &event);
        let _ = tx.send(result);
    });

    let started = Instant::now();
    let result = rx
        .recv_timeout(Duration::from_secs(8))
        .expect("run() 必须在 timeout 附近返回（修复前卡在写 stdin）");
    let elapsed = started.elapsed();
    println!("run() 在 {elapsed:?} 内返回：{result:?}");
    assert!(
        elapsed < Duration::from_secs(6),
        "run() 必须受 timeout 约束，实测 {elapsed:?}"
    );
    assert!(
        matches!(&result, Err(HookError::FailedClosed(message)) if message.contains("timed out")),
        "必须以 timeout 失败，实测 {result:?}"
    );
}
