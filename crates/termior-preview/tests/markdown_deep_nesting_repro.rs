//! 回归：Markdown 嵌套深度有上限（`MAX_NESTING_DEPTH`）。
//!
//! 修复前：`"> ".repeat(100_000)` 会让 `MarkdownNode` 的递归（渲染 / plain_text /
//! Drop / Clone）把调用栈打爆，进程以 STATUS_STACK_OVERFLOW abort。
//! 修复后：超出深度的容器不再建帧，内容平铺到当前层，遍历与析构都不再递归加深。
//!
//! 运行：cargo test -p termior-preview --test markdown_deep_nesting_repro -- --nocapture
use std::time::Instant;
use termior_preview::MarkdownDocument;

#[test]
fn deeply_nested_markdown_no_longer_overflows_the_stack() {
    let depth = 100_000;
    let source = format!("{}x", "> ".repeat(depth));
    println!("source 长度 = {} 字节，嵌套深度 = {depth}", source.len());

    let started = Instant::now();
    let document = MarkdownDocument::parse(&source);
    println!("parse 完成，顶层 blocks = {}", document.blocks.len());

    // 修复前这里会栈溢出 abort；修复后必须正常返回。
    let text = document.plain_text();
    println!(
        "plain_text 长度 = {}，耗时 {:?}",
        text.len(),
        started.elapsed()
    );
    assert!(text.contains('x'), "内容必须保留");

    // 析构同样递归：显式 drop 必须安全。
    drop(document);
}

/// 浅层嵌套必须保持原有结构（不能因为上限而破坏正常文档）。
#[test]
fn shallow_nesting_keeps_its_structure() {
    let document = MarkdownDocument::parse("> a\n>\n> > b\n");
    let text = document.plain_text();
    assert!(text.contains('a') && text.contains('b'), "got {text:?}");
}
