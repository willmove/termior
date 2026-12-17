//! Keep the real socket lifetime check in its own test process. A concurrent
//! fork in the SSH or SFTP tests can inherit the listening descriptor until
//! exec, even after this thread has dropped the last Rust handle.

use termior_ssh::forward::{probe_local, Forward, ForwardKind, Probe};

#[test]
fn probe_distinguishes_free_and_listening_ports() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let forward = Forward::local(port, "127.0.0.1", 80);
    assert_eq!(probe_local(&forward), Probe::InUse);
    drop(listener);
    assert_eq!(probe_local(&forward), Probe::Free);
    let remote = Forward {
        kind: ForwardKind::Remote,
        ..forward
    };
    assert!(matches!(probe_local(&remote), Probe::Unavailable(_)));
}
