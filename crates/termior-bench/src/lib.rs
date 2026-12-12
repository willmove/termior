//! `termior-bench` — NFR 基准 harness、基线存储与回归门禁（spec §8 非功能需求）。
//!
//! 本 crate 提供：
//! - [`Sample`] / [`MetricKind`]：单次基准测量的结果模型（spec NFR-01~04）。
//! - [`Baseline`] / [`BaselineSet`]：固化基线（`docs/baselines/nfr-baselines.json`）。
//! - [`compare`]：把当前测量与基线对比，超阈值即判定回归（CI fail 依据）。
//! - [`RegressionReport`]：人/机可读的回归报告（JSON + 文本）。
//!
//! **设计原则**：对比与门禁逻辑是纯函数、平台无关、可在 headless CI 确定性运行；
//! 实际采样（启动耗时 / 帧率 / 吞吐）由平台相关的 harness 二进制与
//! criterion bench 产出 [`Sample`] 后喂入 [`compare`]。
//!
//! 阈值语义见 [`Baseline::threshold_percent`]。

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

mod baselines;
mod compare;
mod metric;
mod payload;
/// PTY/VTE 解析的共享 harness（bench 与 `nfr-pty` 复用）。
pub mod vte_harness;

pub use baselines::{Baseline, BaselineSet};
pub use compare::{compare, Regression, RegressionReport, Verdict};
pub use metric::{MetricKind, Sample};
pub use payload::{
    parse_harness_report, AgentIoPayload, ContextLatencyPayload, HarnessReport, NfrPayload,
    PtyThroughputPayload, ResidualPayload, RunPayload,
};
/// `nfr-agent-io` 的任务日志写路径测量（与测试共用）。
pub mod agent_io_harness;
/// `nfr-context` 的合成仓库与分位数（与测试共用）。
pub mod context_harness;
/// `nfr-residual` 的长时间自动化资源残留测量（与测试共用）。
pub mod residual_harness;
pub use vte_harness::{new_term, synthetic_pty_output};

/// Isolate each measurement from earlier runs and from the caller's files.
/// `--scratch` selects the parent directory. Only the new child is disposable.
pub fn benchmark_scratch(parent: Option<&std::path::Path>) -> Result<tempfile::TempDir, String> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("termior-nfr-");
    match parent {
        Some(path) => std::fs::create_dir_all(path).and_then(|_| builder.tempdir_in(path)),
        None => builder.tempdir(),
    }
    .map_err(|error| format!("create benchmark directory: {error}"))
}

#[cfg(test)]
mod tests;
