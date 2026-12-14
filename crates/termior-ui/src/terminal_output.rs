//! Cooperative scheduling for sustained output from sibling terminal panes.
//! The group lives on the foreground executor. A pane owns at most one VTE
//! job and holds no grid lock while waiting for a sibling.
use std::{cell::RefCell, rc::Rc, time::Duration};

use futures::channel::oneshot;

// Four full batches of headroom let workers overlap normally. Never make a
// busy local shell depend indefinitely on a slow PTY or an expensive escape.
const LEAD_BYTES: u64 = 512 * 1024;
const MAX_WAIT: Duration = Duration::from_millis(2);

#[derive(Clone, Default)]
pub(crate) struct OutputGroup(Rc<RefCell<Vec<Lane>>>);

struct Lane {
    id: u64,
    processed: u64,
    wake: Option<oneshot::Sender<()>>,
}

pub(crate) struct Share {
    group: OutputGroup,
    id: u64,
    active: bool,
}

impl OutputGroup {
    pub(crate) fn share(&self, id: u64) -> Share {
        Share {
            group: self.clone(),
            id,
            active: false,
        }
    }
}

impl Share {
    fn wait_for_turn(&mut self) -> Option<oneshot::Receiver<()>> {
        let mut lanes = self.group.0.borrow_mut();
        let floor = lanes.iter().map(|p| p.processed).min().unwrap_or(0);
        if !self.active {
            // New or returning panes start at the frontier, not at byte zero.
            lanes.push(Lane {
                id: self.id,
                processed: floor,
                wake: None,
            });
            self.active = true;
            return None;
        }
        let lane = lanes.iter_mut().find(|p| p.id == self.id)?;
        if lane.processed.saturating_sub(floor) < LEAD_BYTES {
            return None;
        }
        let (signal, ready) = oneshot::channel();
        lane.wake = Some(signal);
        Some(ready)
    }

    pub(crate) async fn turn(&mut self, executor: &gpui::BackgroundExecutor) {
        if let Some(ready) = self.wait_for_turn() {
            let _ = futures::future::select(ready, executor.timer(MAX_WAIT)).await;
        }
    }

    pub(crate) fn completed(&mut self, bytes: usize) {
        let mut lanes = self.group.0.borrow_mut();
        if let Some(lane) = lanes.iter_mut().find(|p| p.id == self.id) {
            lane.processed = lane.processed.saturating_add(bytes as u64);
            lane.wake = None;
        }
        wake_ready(&mut lanes);
    }

    pub(crate) fn idle(&mut self) {
        if self.active {
            self.active = false;
            let mut lanes = self.group.0.borrow_mut();
            lanes.retain(|p| p.id != self.id);
            wake_ready(&mut lanes);
        }
    }
}

fn wake_ready(lanes: &mut [Lane]) {
    let floor = lanes.iter().map(|p| p.processed).min().unwrap_or(0);
    for lane in lanes {
        if lane.processed.saturating_sub(floor) < LEAD_BYTES {
            if let Some(signal) = lane.wake.take() {
                let _ = signal.send(());
            }
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.idle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_pane_yields_until_the_last_backlogged_peer_advances() {
        let group = OutputGroup::default();
        let mut fast = group.share(1);
        let mut slow = group.share(2);
        let mut other = group.share(3);
        for pane in [&mut fast, &mut slow, &mut other] {
            assert!(pane.wait_for_turn().is_none());
        }
        fast.completed(LEAD_BYTES as usize);
        let mut pending = fast.wait_for_turn().unwrap();
        slow.completed(128 * 1024);
        assert_eq!(pending.try_recv(), Ok(None));
        other.completed(128 * 1024);
        assert_eq!(pending.try_recv(), Ok(Some(())));
    }

    #[test]
    fn blocked_pane_wakes_on_idle_or_close_and_newcomers_do_not_owe_old_work() {
        let group = OutputGroup::default();
        let mut a = group.share(1);
        let mut b = group.share(2);
        assert!(a.wait_for_turn().is_none());
        a.completed(100 * LEAD_BYTES as usize);
        assert!(b.wait_for_turn().is_none());
        assert!(a.wait_for_turn().is_none());
        a.completed(LEAD_BYTES as usize);
        let mut pending = a.wait_for_turn().unwrap();
        b.idle();
        assert_eq!(pending.try_recv(), Ok(Some(())));
        assert!(b.wait_for_turn().is_none());
        a.completed(LEAD_BYTES as usize);
        let mut pending = a.wait_for_turn().unwrap();
        drop(b);
        assert_eq!(pending.try_recv(), Ok(Some(())));
        assert!(a.wait_for_turn().is_none());
    }
}
