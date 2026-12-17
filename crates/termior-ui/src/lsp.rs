//! Explicit, single-document pylsp session. Never discover or run tools from the project.
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Debug)]
pub(super) struct Location {
    pub label: String,
    pub line: usize,
    pub column: usize,
}

fn send(out: &mut impl Write, body: Value) -> io::Result<()> {
    let msg = body.to_string();
    write!(out, "Content-Length: {}\r\n\r\n{}", msg.len(), msg)?;
    out.flush()
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut size = None;
    let mut header = String::new();
    for _ in 0..16 {
        header.clear();
        if (&mut *reader).take(1024).read_line(&mut header).ok()? == 0 || !header.ends_with('\n') {
            return None;
        }
        if header.trim().is_empty() {
            let mut bytes = vec![0; size?];
            reader.read_exact(&mut bytes).ok()?;
            return serde_json::from_slice(&bytes).ok();
        }
        let (key, value) = header.split_once(':')?;
        if key.eq_ignore_ascii_case("content-length") {
            size = value
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| *n <= 4 * 1024 * 1024);
        }
    }
    None
}

fn collect(items: &[Value], lines: &[&str], rows: &mut Vec<Location>, diagnostic: bool) {
    for item in items {
        if rows.len() >= 500 {
            return;
        }
        let Some(label) = item[if diagnostic { "message" } else { "name" }].as_str() else {
            continue;
        };
        let Some(pos) = [
            "/selectionRange/start",
            "/range/start",
            "/location/range/start",
        ]
        .iter()
        .find_map(|key| item.pointer(key)) else {
            continue;
        };
        let Some(line) = pos["line"].as_u64().map(|n| n as usize) else {
            continue;
        };
        let Some(text) = lines.get(line) else {
            continue;
        };
        let mut remaining = pos["character"].as_u64().unwrap_or_default() as usize;
        let column = text
            .chars()
            .take_while(|ch| {
                if remaining < ch.len_utf16() {
                    return false;
                }
                remaining -= ch.len_utf16();
                true
            })
            .count();
        let prefix = if diagnostic { "!" } else { "#" };
        let label: String = label
            .chars()
            .filter(|c| !c.is_control())
            .take(150)
            .collect();
        rows.push(Location {
            label: format!("{prefix} {}   {label}", line + 1),
            line,
            column,
        });
        if let Some(children) = item["children"].as_array() {
            collect(children, lines, rows, false);
        }
    }
}

pub(super) fn inspect(path: &Path, text: &str) -> Option<Vec<Location>> {
    let server = std::env::var_os("TERMIOR_PYLSP")?;
    if !Path::new(&server).is_absolute() || text.len() > 1024 * 1024 {
        return None;
    }
    let uri = Url::from_file_path(path).ok()?.to_string();
    let mut command = Command::new(server);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Bound pipe writes too. A misconfigured executable may never read stdin.
    let stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let text = text.to_owned();
    let (done, wait) = mpsc::sync_channel(1);
    let started = std::thread::Builder::new()
        .name("termior-lsp-session".into())
        .spawn(move || {
            let _ = done.send(run_session(stdin, stdout, uri, &text));
        });
    let session = started
        .ok()
        .and_then(|_| wait.recv_timeout(Duration::from_secs(14)).ok().flatten());
    for _ in 0..10 {
        if child.try_wait().ok().flatten().is_some() {
            return session;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    session
}

fn run_session(
    mut stdin: std::process::ChildStdin,
    stdout: std::process::ChildStdout,
    uri: String,
    text: &str,
) -> Option<Vec<Location>> {
    let mut reader = BufReader::new(stdout);
    let (tx, rx) = mpsc::sync_channel(4);
    std::thread::Builder::new()
        .name("termior-lsp".into())
        .spawn(move || {
            while let Some(msg) = read_message(&mut reader) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(12);
    send(&mut stdin,json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":std::process::id(),"rootUri":null,"capabilities":{"textDocument":{"documentSymbol":{"hierarchicalDocumentSymbolSupport":true}}}}})).ok()?;
    let mut symbols = None;
    let mut diagnostics = None;
    loop {
        let wait = deadline.checked_duration_since(Instant::now())?;
        let msg = match rx.recv_timeout(if symbols.is_some() {
            wait.min(Duration::from_millis(900))
        } else {
            wait
        }) {
            Ok(msg) => msg,
            Err(_) => break,
        };
        if msg.get("method").is_some() && msg.get("id").is_some() {
            send(&mut stdin,json!({"jsonrpc":"2.0","id":msg["id"],"error":{"code":-32601,"message":"Unsupported client request"}})).ok()?;
        } else if msg["id"] == 1 && msg.get("result").is_some() {
            send(
                &mut stdin,
                json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            )
            .ok()?;
            send(&mut stdin,json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"python","version":1,"text":text}}})).ok()?;
            send(&mut stdin,json!({"jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol","params":{"textDocument":{"uri":uri}}})).ok()?;
        } else if msg["id"] == 2 {
            symbols = Some(msg["result"].as_array()?.clone());
        } else if msg["method"] == "textDocument/publishDiagnostics" && msg["params"]["uri"] == uri
        {
            diagnostics = msg["params"]["diagnostics"].as_array().cloned();
        }
        if diagnostics.is_some() && symbols.is_some() {
            break;
        }
    }
    let lines = text.split('\n').collect::<Vec<_>>();
    let mut rows = Vec::new();
    collect(&diagnostics.unwrap_or_default(), &lines, &mut rows, true);
    collect(&symbols?, &lines, &mut rows, false);
    let _ = send(
        &mut stdin,
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":null}),
    );
    let _ = rx.recv_timeout(Duration::from_millis(300));
    let _ = send(
        &mut stdin,
        json!({"jsonrpc":"2.0","method":"exit","params":null}),
    );
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_positions_and_bounded_frames() {
        let mut found = vec![];
        collect(
            &[json!({"name":"x","selectionRange":{"start":{"line":0,"character":3}}})],
            &["😃中x"],
            &mut found,
            false,
        );
        assert_eq!(found[0].column, 2);
        let mut bad = &b"Content-Length: 9999999999\r\n\r\n"[..];
        assert!(read_message(&mut bad).is_none());
    }
    #[test]
    #[ignore = "requires absolute TERMIOR_PYLSP pointing to pylsp with pyflakes"]
    fn live_symbols_and_diagnostics() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("example.py");
        let text = "def foo():\n    return undefined_name\n";
        std::fs::write(&p, text).unwrap();
        let rows = inspect(&p, text).unwrap();
        assert!(
            rows.iter().any(|r| r.line == 0 && r.label.contains("foo")),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.line == 1 && r.label.contains("undefined_name")),
            "{rows:?}"
        );
    }
}
