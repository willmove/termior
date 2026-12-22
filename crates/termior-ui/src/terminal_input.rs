//! 终端输入的有界有序队列：UI 线程绝不阻塞在 PTY 写上。
//!
//! PTY 写入在子进程不读 stdin 时会长期阻塞（实测 8 MiB 写入 5 秒内不返回），
//! 而键入 / 粘贴 / 鼠标上报 / 协议回包都在 GPUI UI 线程上发起。
//! 因此 UI 线程只入队，由一个专用写线程按 FIFO 顺序把字节交给 `sink`。

use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::Arc;

/// 队列最多缓存的消息条数。
const MAX_QUEUED_MESSAGES: usize = 64;
/// 队列最多缓存的字节数：一次超大粘贴也不会把内存吃光。
const MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;

/// 把 UI 线程的终端输入转交给专用写线程。
#[derive(Clone)]
pub(crate) struct TerminalInputQueue {
    tx: SyncSender<Vec<u8>>,
    queued_bytes: Arc<AtomicUsize>,
}

impl TerminalInputQueue {
    /// 启动写线程。`sink` 在写线程上执行，允许阻塞。
    pub(crate) fn spawn<F>(sink: F) -> io::Result<Self>
    where
        F: Fn(&[u8]) + Send + 'static,
    {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED_MESSAGES);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&queued_bytes);
        std::thread::Builder::new()
            .name("termior-terminal-input".into())
            .spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    counter.fetch_sub(bytes.len(), Ordering::Relaxed);
                    sink(&bytes);
                }
            })?;
        Ok(Self { tx, queued_bytes })
    }

    /// 非阻塞入队。队列已满（子进程不读 stdin）时立即返回错误，绝不阻塞调用线程。
    pub(crate) fn write(&self, bytes: &[u8]) -> io::Result<()> {
        if self.queued_bytes.load(Ordering::Relaxed) + bytes.len() > MAX_QUEUED_BYTES {
            return Err(io::Error::other(
                "terminal input queue is full; the shell is not reading input",
            ));
        }
        match self.tx.try_send(bytes.to_vec()) {
            Ok(()) => {
                self.queued_bytes.fetch_add(bytes.len(), Ordering::Relaxed);
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err(io::Error::other("terminal input queue is full")),
            Err(TrySendError::Disconnected(_)) => {
                Err(io::Error::other("terminal input thread stopped"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc as std_mpsc;
    use std::time::{Duration, Instant};

    /// 写线程卡死（模拟永不返回的 PTY 写）时，UI 线程的写入必须立即返回。
    #[test]
    fn writes_never_block_when_the_sink_blocks() {
        let (started_tx, started_rx) = std_mpsc::channel();
        let (release_tx, release_rx) = std_mpsc::channel::<()>();
        let queue = TerminalInputQueue::spawn(move |_bytes| {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        })
        .unwrap();

        queue.write(b"first").unwrap();
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let started = Instant::now();
        for _ in 0..8 {
            queue.write(b"more").unwrap();
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "写线程卡死时入队必须立即返回，实测 {:?}",
            started.elapsed()
        );
        drop(release_tx);
    }

    /// 字节预算用尽后必须立即报错，而不是阻塞或无限增长。
    #[test]
    fn byte_budget_is_enforced_without_blocking() {
        let (started_tx, started_rx) = std_mpsc::channel();
        let (release_tx, release_rx) = std_mpsc::channel::<()>();
        let queue = TerminalInputQueue::spawn(move |_bytes| {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        })
        .unwrap();

        queue.write(b"first").unwrap();
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let chunk = vec![b'x'; 4 * 1024 * 1024];
        for _ in 0..4 {
            queue.write(&chunk).unwrap();
        }
        let started = Instant::now();
        let error = queue.write(b"overflow").expect_err("预算用尽必须报错");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(error.to_string().contains("queue is full"));
        drop(release_tx);
    }

    /// 入队顺序必须与调用顺序一致（键入与协议回包共用同一条队列）。
    #[test]
    fn writes_are_delivered_in_order() {
        let (tx, rx) = std_mpsc::channel();
        let queue = TerminalInputQueue::spawn(move |bytes| {
            let _ = tx.send(bytes.to_vec());
        })
        .unwrap();

        queue.write(b"one").unwrap();
        queue.write(b"two").unwrap();
        queue.write(b"three").unwrap();

        let mut received = Vec::new();
        for _ in 0..3 {
            received.push(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        assert_eq!(
            received,
            vec![b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]
        );
    }
}
