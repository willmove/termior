//! 回归：JsonRpcLineCodec 的行缓冲必须有界，且 push 必须是线性复杂度。
//!
//! 修复前：① 无换行时 `pending` 单调增长直到 OOM；② 每次 push 都从头重扫，长度为 L 的
//! 单行累计开销是 O(L²)（实测 2 MiB 时单次 push 从 469µs 涨到 3.80ms）。
//! 修复后：只扫描新增字节，超过 `MAX_LINE_BYTES` 立即返回协议错误并清空缓冲。
//!
//! 运行：cargo test -p termior-agent-host --test line_codec_unbounded_repro -- --nocapture
use std::time::{Duration, Instant};
use termior_agent_host::{JsonRpcLineCodec, MAX_LINE_BYTES};

#[test]
fn overlong_line_is_rejected_and_the_buffer_is_dropped() {
    let mut codec = JsonRpcLineCodec::default();
    let chunk = vec![b'A'; 4096];
    let mut pushed = 0usize;
    let started = Instant::now();
    let error = loop {
        match codec.push(&chunk) {
            Ok(messages) => {
                assert!(messages.is_empty(), "无换行时不应产生消息");
                pushed += chunk.len();
                assert!(
                    pushed <= MAX_LINE_BYTES + chunk.len(),
                    "缓冲必须被限制在 MAX_LINE_BYTES 附近，实测 {pushed} 字节"
                );
            }
            Err(error) => break error,
        }
    };
    println!(
        "累计 {pushed} 字节后被拒绝：{error}（{:?}）",
        started.elapsed()
    );
    assert!(error.to_string().contains("exceeds"), "{error}");
    // 缓冲必须回落：后续正常行仍然可用。
    let messages = codec
        .push(b"{\"ok\":true}\n")
        .expect("清空后必须能继续解析");
    assert_eq!(messages.len(), 1);
}

#[test]
fn pushes_stay_linear_for_a_long_line() {
    let mut codec = JsonRpcLineCodec::default();
    let chunk = vec![b'A'; 4096];
    // 1 MiB 无换行（远小于上限）：单次 push 耗时不应随缓冲长度增长。
    let mut first = None;
    let mut last = None;
    for index in 0..256 {
        let started = Instant::now();
        assert!(codec.push(&chunk).expect("push").is_empty());
        let elapsed = started.elapsed();
        if index == 8 {
            first = Some(elapsed);
        }
        if index == 255 {
            last = Some(elapsed);
        }
    }
    let (first, last) = (first.unwrap(), last.unwrap());
    println!("单次 push 耗时：{first:?} -> {last:?}");
    assert!(
        last < first * 8 + Duration::from_millis(5),
        "push 必须保持线性（{first:?} -> {last:?}）"
    );
}
