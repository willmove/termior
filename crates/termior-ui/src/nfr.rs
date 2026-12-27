//! NFR 测量模式（`TERMIOR_NFR_MEASURE=1`，由 `termior-bench` 的 `nfr-run` 驱动）的共享小工具。
//!
//! 协议行统一以 `TERMIOR_NFR_` 开头打印到 stdout，harness 逐行解析；见 docs/process/nfr-baselines.md。

use std::io::Write as _;

/// 最近秩法（nearest-rank）分位数；`q` 取 0.0..=1.0。空输入返回 `None`。
pub fn percentile(values: &[f64], q: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (q.clamp(0.0, 1.0) * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.saturating_sub(1).min(sorted.len() - 1)])
}

/// 打印一行协议输出并立即 flush（stdout 是管道时默认块缓冲）。
pub fn emit(line: &str) {
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

// The Windows probe alternates x and DEL in a single terminal. A control
// sequence may arrive well before the corresponding change to the test cell.
// Track that second endpoint separately from the historical render marker.
#[cfg(windows)]
#[derive(Default)]
struct Submissions {
    pending: Option<std::time::Instant>,
    grid: Vec<f64>,
    render: Vec<f64>,
    present: Vec<f64>,
}

#[cfg(windows)]
thread_local! {
    static SUBMISSIONS: std::cell::RefCell<Submissions> = std::cell::RefCell::default();
}

#[cfg(windows)]
pub(crate) fn echo_cell_drawn(sent: std::time::Instant, ready: std::time::Instant) {
    SUBMISSIONS.with_borrow_mut(|s| {
        s.grid.push((ready - sent).as_secs_f64() * 1000.);
        s.render.push(sent.elapsed().as_secs_f64() * 1000.);
        s.pending = Some(sent);
    });
}

/// Called only in the Windows NFR probe after the frame's DXGI submission.
/// Includes GPUI paint and Present, excludes DWM composition and scanout.
#[cfg(windows)]
pub fn echo_frame_complete(submitted: bool) {
    SUBMISSIONS.with_borrow_mut(|s| {
        if let Some(sent) = s.pending.take().filter(|_| submitted) {
            s.present.push(sent.elapsed().as_secs_f64() * 1000.);
        }
    });
}

#[cfg(windows)]
pub(crate) fn echo_submission_report() -> String {
    SUBMISSIONS.with_borrow(|s| {
        let mut report = format!(
            " cell_samples={} present_samples={}",
            s.render.len(),
            s.present.len()
        );
        if let (Some(p50), Some(p99)) = (percentile(&s.grid, 0.50), percentile(&s.grid, 0.99)) {
            report.push_str(&format!(" edit_p50_ms={p50:.2} edit_p99_ms={p99:.2}"));
        }
        if let Some(cell) = percentile(&s.render, 0.99) {
            report.push_str(&format!(" cell_p99_ms={cell:.2}"));
        }
        if let (Some(p50), Some(p95), Some(p99)) = (
            percentile(&s.present, 0.5),
            percentile(&s.present, 0.95),
            percentile(&s.present, 0.99),
        ) {
            report.push_str(&format!(
                " present_p50_ms={p50:.2} present_p95_ms={p95:.2} present_p99_ms={p99:.2}"
            ));
        }
        report
    })
}

const REPLAY_BYTES: usize = 50 * 1024 * 1024;

pub fn bulk_panes() -> usize {
    match std::env::var("TERMIOR_NFR_PANES").as_deref() {
        Ok("2") => 2,
        Ok("4") => 4,
        _ => 1,
    }
}

/// All panes share a start barrier. Time the window only once per frame.
pub(crate) struct BulkProbe(usize);

struct PaneProgress {
    start: Option<std::sync::mpsc::Sender<()>>,
    rendered: bool,
    bytes: usize,
    last_ms: f64,
    gaps_ms: Vec<f64>,
}

#[derive(Default)]
struct Replay {
    panes: Vec<PaneProgress>,
    ready: Option<std::time::Instant>,
    since: Option<std::time::Instant>,
    last_ms: f64,
    intervals: Vec<f64>,
    widest_lead: usize,
    inactive: bool,
}

impl gpui::Global for Replay {}

pub fn bulk_enabled() -> bool {
    std::env::var_os("TERMIOR_NFR_MEASURE").is_some()
        && std::env::var_os("TERMIOR_NFR_BULK").as_deref() == Some(std::ffi::OsStr::new("1"))
}

impl BulkProbe {
    pub(crate) fn prepare(
        cx: &mut gpui::App,
    ) -> std::io::Result<(
        Self,
        futures::channel::mpsc::Receiver<termior_terminal::PtyData>,
    )> {
        use std::fmt::Write as _;
        let mut block = String::new();
        for i in 0..4096 {
            let _ = write!(
                block,
                "\x1b[32mINFO\x1b[0m build {i:04} parsed src/workspace/file_{i:04}.rs in 12ms\r\n"
            );
        }
        let mut bytes = block.as_bytes().repeat(REPLAY_BYTES / block.len() + 1);
        bytes.truncate(REPLAY_BYTES);
        let (start, rx) = termior_terminal::bridge::replay_output(bytes)?;
        let replay = cx.default_global::<Replay>();
        let index = replay.panes.len();
        replay.panes.push(PaneProgress {
            start: Some(start),
            rendered: false,
            bytes: 0,
            last_ms: 0.0,
            gaps_ms: Vec::new(),
        });
        Ok((Self(index), rx))
    }

    pub(crate) fn consumed(&self, bytes: usize, cx: &mut gpui::App) {
        let replay = cx.global_mut::<Replay>();
        let Some(since) = replay.since else {
            return;
        };
        let now = since.elapsed().as_secs_f64() * 1000.0;
        let pane = &mut replay.panes[self.0];
        pane.gaps_ms.push(now - pane.last_ms);
        pane.last_ms = now;
        pane.bytes += bytes;
        let low = replay
            .panes
            .iter()
            .map(|p| p.bytes)
            .min()
            .unwrap_or_default();
        let high = replay
            .panes
            .iter()
            .map(|p| p.bytes)
            .max()
            .unwrap_or_default();
        replay.widest_lead = replay.widest_lead.max(high - low);
    }

    pub(crate) fn render(&self, window: &mut gpui::Window, cx: &mut gpui::App) -> bool {
        let replay = cx.global_mut::<Replay>();
        replay.panes[self.0].rendered = true;
        if self.0 != 0 {
            return false;
        }
        let now = std::time::Instant::now();
        let Some(since) = replay.since else {
            if replay.panes.len() == bulk_panes()
                && replay.panes.iter().all(|p| p.rendered)
                && replay.ready.get_or_insert(now).elapsed().as_secs_f64() >= 1.0
            {
                replay.since = Some(now);
                for pane in &mut replay.panes {
                    if let Some(start) = pane.start.take() {
                        let _ = start.send(());
                    }
                }
            }
            return false;
        };
        let seconds = (now - since).as_secs_f64();
        replay.inactive |= !window.is_window_active();
        replay.intervals.push(seconds * 1000.0 - replay.last_ms);
        replay.last_ms = seconds * 1000.0;
        if replay.panes.iter().any(|p| p.bytes < REPLAY_BYTES) {
            return false;
        }
        replay.report(seconds);
        window.on_next_frame(|_, cx| cx.quit());
        true
    }
}

impl Replay {
    fn report(&self, seconds: f64) {
        let mut first = f64::INFINITY;
        let mut last: f64 = 0.0;
        let mut worst_gap: f64 = 0.0;
        let mut worst_p99: f64 = 0.0;
        for (index, pane) in self.panes.iter().enumerate() {
            first = first.min(pane.last_ms);
            last = last.max(pane.last_ms);
            let p99 = percentile(&pane.gaps_ms, 0.99).unwrap_or_default();
            let max = percentile(&pane.gaps_ms, 1.0).unwrap_or_default();
            worst_gap = worst_gap.max(max);
            worst_p99 = worst_p99.max(p99);
            emit(&format!(
                "TERMIOR_NFR_PANE id={index} bytes={} finish_ms={:.2} gap_p99_ms={p99:.2} max_gap_ms={max:.2}",
                pane.bytes, pane.last_ms
            ));
        }
        let bytes: usize = self.panes.iter().map(|p| p.bytes).sum();
        let frames = self.intervals.len();
        let p99 = percentile(&self.intervals, 0.99).unwrap_or_default();
        let max = percentile(&self.intervals, 1.0).unwrap_or_default();
        emit(&format!(
            "TERMIOR_NFR_BULK bytes={bytes} seconds={seconds:.5} mib_s={:.2} fps={:.2} frames={frames} p99_ms={p99:.2} max_ms={max:.2} active={} panes={} skew_ms={:.2} lead_mib={:.3} worst_gap_ms={worst_gap:.2} worst_p99_ms={worst_p99:.2}",
            bytes as f64 / 1048576.0 / seconds, frames as f64 / seconds, !self.inactive,
            self.panes.len(), last - first, self.widest_lead as f64 / 1048576.0
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::percentile;

    #[test]
    fn percentile_uses_nearest_rank() {
        assert_eq!(percentile(&[], 0.99), None);
        assert_eq!(percentile(&[5.0], 0.99), Some(5.0));
        let values: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&values, 0.99), Some(99.0));
        assert_eq!(percentile(&values, 0.5), Some(50.0));
        assert_eq!(percentile(&[3.0, 1.0, 2.0], 1.0), Some(3.0));
    }
}
