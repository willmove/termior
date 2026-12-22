//! 回归：脱敏器在"已知密钥恰好是占位符 [REDACTED] 的子串"时必须终止。
//!
//! 修复前 `redact` 对每个密钥用 `while let Some(index) = text.find(secret)` 反复替换，
//! 替换会重新制造出同一个密钥（secret="ED"、输入 "ED"），循环永不终止且文本单调增长。
//! 修复后每个密钥只做一趟扫描，绝不重新扫描本轮插入的占位符。
//!
//! 运行：cargo test -p termior-store --test redaction_hang_repro -- --nocapture
use std::sync::mpsc;
use std::time::{Duration, Instant};
use termior_store::StreamingRedactor;

#[test]
fn redact_terminates_when_secret_is_substring_of_placeholder() {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let redactor = StreamingRedactor::new(["ED".to_string()]);
        let _ = tx.send(redactor.redact("ED"));
    });
    let started = Instant::now();
    let report = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("redact 必须在 5 秒内返回（修复前永不返回）");
    println!(
        "redact(secret=ED, input=ED) -> {:?}（{:?}）",
        report.text,
        started.elapsed()
    );
    assert_eq!(report.text, "[REDACTED]");
    assert_eq!(report.replacements, 1);
}

#[test]
fn redact_replaces_every_occurrence_exactly_once() {
    let redactor = StreamingRedactor::new(["secret".to_string()]);
    let report = redactor.redact("secret and secret and secrets");
    assert_eq!(report.text, "[REDACTED] and [REDACTED] and [REDACTED]s");
    assert_eq!(report.replacements, 3);
}

#[test]
fn redact_output_never_grows_without_bound() {
    // 占位符本身含密钥时，输出长度必须等于"输入 + 替换增量"，不得逐轮膨胀。
    let redactor = StreamingRedactor::new(["ED".to_string(), "REDACTED".to_string()]);
    let report = redactor.redact("ED");
    println!(
        "两轮密钥后的输出：{:?}（{} 字节）",
        report.text,
        report.text.len()
    );
    assert!(
        report.text.len() <= 64,
        "输出必须保持有界，实测 {} 字节",
        report.text.len()
    );
}
