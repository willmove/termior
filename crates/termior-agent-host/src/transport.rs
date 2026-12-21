use serde::de::Error as _;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

use crate::BackendError;

/// 单行 JSON-RPC 消息的字节上限。后端持续输出无换行内容时缓冲必须有界，
/// 否则 `pending` 会单调增长直到 OOM。
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct JsonRpcLineCodec {
    pending: Vec<u8>,
    /// `pending[..scanned]` 已确认不含 `\n`：只扫描新增字节，避免每次 push 都从头
    /// 重扫（长度为 L 的单行累计开销是 O(L²)）。
    scanned: usize,
}

impl JsonRpcLineCodec {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Value>, serde_json::Error> {
        self.pending.extend_from_slice(bytes);
        let mut messages = Vec::new();
        loop {
            let Some(offset) = self.pending[self.scanned..]
                .iter()
                .position(|byte| *byte == b'\n')
            else {
                self.scanned = self.pending.len();
                if self.pending.len() > MAX_LINE_BYTES {
                    return Err(self.overflow_error());
                }
                return Ok(messages);
            };
            let end = self.scanned + offset;
            if end > MAX_LINE_BYTES {
                return Err(self.overflow_error());
            }
            let mut line = self.pending.drain(..=end).collect::<Vec<_>>();
            self.scanned = 0;
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            messages.push(serde_json::from_slice(&line)?);
        }
    }

    /// 丢弃超长行并返回协议错误：缓冲必须立刻回落，不能继续累积。
    fn overflow_error(&mut self) -> serde_json::Error {
        self.pending.clear();
        self.scanned = 0;
        // serde_json::Error 没有 `From<io::Error>`，用 serde 的 custom 构造协议错误。
        serde_json::Error::custom(format!(
            "JSON-RPC line exceeds the {MAX_LINE_BYTES} byte limit"
        ))
    }
}

/// Optional on-disk capture for a backend process. Stderr is redacted before it is appended.
#[derive(Debug, Clone, Default)]
pub struct StdioCapture {
    pub stderr_log: Option<PathBuf>,
    pub known_secrets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl TransportCommand {
    pub fn codex(executable: impl Into<String>) -> Self {
        Self {
            program: executable.into(),
            args: vec!["app-server".into(), "--stdio".into()],
        }
    }
}

#[derive(Debug)]
pub enum TransportMessage {
    Json(Value),
    ProtocolError(String),
    Eof,
}

pub struct StdioTransport {
    child: Child,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    incoming: Receiver<TransportMessage>,
    next_id: AtomicU64,
    pending_responses: HashMap<u64, Value>,
    events: VecDeque<Value>,
    stderr: Arc<Mutex<VecDeque<String>>>,
}

impl StdioTransport {
    pub fn spawn(spec: &TransportCommand) -> Result<Self, BackendError> {
        Self::spawn_capturing(spec, StdioCapture::default())
    }

    pub fn spawn_capturing(
        spec: &TransportCommand,
        capture: StdioCapture,
    ) -> Result<Self, BackendError> {
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command
            .spawn()
            .map_err(|error| BackendError::Unavailable(error.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| BackendError::Transport("backend stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| BackendError::Transport("backend stdout unavailable".into()))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| BackendError::Transport("backend stderr unavailable".into()))?;
        let (tx, incoming) = mpsc::channel();
        thread::Builder::new()
            .name("termior-agent-host-stdout".into())
            .spawn(move || read_stdout(stdout, tx))
            .map_err(|error| BackendError::Transport(error.to_string()))?;
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_target = stderr.clone();
        let stderr_log = capture.stderr_log;
        let redactor = termior_store::StreamingRedactor::new(capture.known_secrets);
        thread::Builder::new()
            .name("termior-agent-host-stderr".into())
            .spawn(move || read_stderr(stderr_pipe, stderr_target, stderr_log, redactor))
            .map_err(|error| BackendError::Transport(error.to_string()))?;
        Ok(Self {
            child,
            stdin: Arc::new(Mutex::new(Some(stdin))),
            incoming,
            next_id: AtomicU64::new(1),
            pending_responses: HashMap::new(),
            events: VecDeque::new(),
            stderr,
        })
    }

    pub fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, BackendError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.send(&json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}))?;
        if let Some(response) = self.pending_responses.remove(&id) {
            return decode_response(response);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(BackendError::Timeout(method.into()));
            }
            match self.incoming.recv_timeout(remaining) {
                Ok(TransportMessage::Json(value)) => {
                    if let Some(response_id) = value.get("id").and_then(Value::as_u64) {
                        if value.get("method").is_none() {
                            if response_id == id {
                                return decode_response(value);
                            }
                            self.pending_responses.insert(response_id, value);
                            continue;
                        }
                    }
                    self.events.push_back(value);
                }
                Ok(TransportMessage::ProtocolError(error)) => {
                    return Err(BackendError::Protocol(error))
                }
                Ok(TransportMessage::Eof) => return Err(BackendError::Exited(self.stderr_tail())),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(BackendError::Timeout(method.into()))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(BackendError::Exited(self.stderr_tail()))
                }
            }
        }
    }

    /// Send a request without waiting for its response. Duplex protocols such as ACP use this for
    /// long prompts so client callbacks can be serviced while the agent is still working.
    pub fn begin_request(&self, method: &str, params: Value) -> Result<u64, BackendError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.send(&json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}))?;
        Ok(id)
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), BackendError> {
        self.send(&json!({"jsonrpc":"2.0", "method":method, "params":params}))
    }

    pub fn respond(&self, id: Value, result: Value) -> Result<(), BackendError> {
        self.send(&json!({"jsonrpc":"2.0", "id":id, "result":result}))
    }

    pub fn respond_error(&self, id: Value, code: i64, message: &str) -> Result<(), BackendError> {
        self.send(&json!({
            "jsonrpc":"2.0",
            "id":id,
            "error":{"code":code,"message":message}
        }))
    }

    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Value>, BackendError> {
        if let Some(event) = self.events.pop_front() {
            return Ok(Some(event));
        }
        match self.incoming.recv_timeout(timeout) {
            Ok(TransportMessage::Json(value)) => Ok(Some(value)),
            Ok(TransportMessage::ProtocolError(error)) => Err(BackendError::Protocol(error)),
            Ok(TransportMessage::Eof) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(BackendError::Exited(self.stderr_tail()))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
        }
    }

    pub fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .map(|lines| lines.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_else(|_| "stderr buffer unavailable".into())
    }

    pub fn shutdown(&mut self, timeout: Duration) -> Result<(), BackendError> {
        if let Ok(mut stdin) = self.stdin.lock() {
            stdin.take();
        }
        if self
            .child
            .wait_timeout(timeout)
            .map_err(|error| BackendError::Transport(error.to_string()))?
            .is_none()
        {
            self.child
                .kill()
                .map_err(|error| BackendError::Transport(error.to_string()))?;
            self.child
                .wait()
                .map_err(|error| BackendError::Transport(error.to_string()))?;
        }
        Ok(())
    }

    fn send(&self, value: &Value) -> Result<(), BackendError> {
        let mut guard = self
            .stdin
            .lock()
            .map_err(|_| BackendError::Transport("backend stdin lock poisoned".into()))?;
        let stdin = guard
            .as_mut()
            .ok_or_else(|| BackendError::Exited("backend stdin closed".into()))?;
        serde_json::to_writer(&mut *stdin, value)
            .map_err(|error| BackendError::Protocol(error.to_string()))?;
        stdin
            .write_all(b"\n")
            .and_then(|()| stdin.flush())
            .map_err(|error| BackendError::Transport(error.to_string()))
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        let _ = self.shutdown(Duration::from_millis(250));
    }
}

fn read_stdout(stdout: impl Read, tx: mpsc::Sender<TransportMessage>) {
    let mut codec = JsonRpcLineCodec::default();
    let mut reader = BufReader::new(stdout);
    let mut buffer = [0u8; 4096];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => match codec.push(&buffer[..count]) {
                Ok(messages) => {
                    for message in messages {
                        if tx.send(TransportMessage::Json(message)).is_err() {
                            return;
                        }
                    }
                }
                Err(error) => {
                    let _ = tx.send(TransportMessage::ProtocolError(error.to_string()));
                    return;
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                let _ = tx.send(TransportMessage::ProtocolError(error.to_string()));
                return;
            }
        }
    }
    let _ = tx.send(TransportMessage::Eof);
}

fn read_stderr(
    stderr: impl Read,
    target: Arc<Mutex<VecDeque<String>>>,
    log: Option<PathBuf>,
    redactor: termior_store::StreamingRedactor,
) {
    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
        let line = redactor.redact(&line).text;
        if let Some(path) = &log {
            let _ = redactor.append_record(path, &line);
        }
        if let Ok(mut lines) = target.lock() {
            lines.push_back(line);
            while lines.len() > 100 {
                lines.pop_front();
            }
        }
    }
}

fn decode_response(value: Value) -> Result<Value, BackendError> {
    if let Some(error) = value.get("error") {
        return Err(BackendError::Protocol(error.to_string()));
    }
    value
        .get("result")
        .cloned()
        .ok_or_else(|| BackendError::Protocol("JSON-RPC response has no result".into()))
}
