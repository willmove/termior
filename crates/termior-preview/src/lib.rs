//! Preview-domain logic: Web preview discovery/lifecycle and native Markdown parsing.
//! Per ADR 0002 Termior no longer embeds a WebView — previews open in the system browser —
//! so this crate only owns URL detection, validation, the (now browser-only) tab state, and
//! Markdown parsing. GPUI rendering lives in the desktop application crate.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use url::Url;

mod markdown;

pub use markdown::{is_html_path, is_markdown_path, MarkdownDocument, MarkdownNode};

#[derive(Debug, thiserror::Error)]
pub enum PreviewUrlError {
    #[error("preview URL is empty")]
    Empty,
    #[error("invalid preview URL: {0}")]
    Invalid(#[from] url::ParseError),
    #[error("preview URL must use http or https, got {0}")]
    UnsupportedScheme(String),
    #[error("preview URL must include a host")]
    MissingHost,
}

/// Normalizes user-entered preview addresses, enforcing an HTTP/HTTPS-only boundary so the
/// system-browser opener never receives a non-web scheme.
pub fn normalize_preview_url(input: &str) -> Result<String, PreviewUrlError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(PreviewUrlError::Empty);
    }
    let candidate = if input.contains("://") {
        input.to_owned()
    } else {
        format!("http://{input}")
    };
    let url = Url::parse(&candidate)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(PreviewUrlError::UnsupportedScheme(url.scheme().to_owned()));
    }
    if url.host_str().is_none() {
        return Err(PreviewUrlError::MissingHost);
    }
    Ok(url.into())
}

#[derive(Debug, Default)]
pub struct LocalhostDetector {
    tail: Vec<u8>,
    seen: HashSet<String>,
}

fn localhost_regex() -> Regex {
    // 不变量：模式是源码字面量，编译失败说明模式写错了。
    #[allow(clippy::expect_used)]
    Regex::new(r#"https?://(?:localhost|127\.0\.0\.1|\[::1\])(?::[0-9]{1,5})?(?:/[^\s<>\"']*)?"#)
        .expect("static preview regex")
}

/// Only an incomplete URL or a prefix of "http" can continue in the next
/// read. Most PTY packets need no UTF-8 conversion, allocation or regex.
fn partial_scheme(bytes: &[u8]) -> &[u8] {
    for n in (1..=3).rev() {
        if bytes.ends_with(&b"http"[..n]) {
            return &bytes[bytes.len() - n..];
        }
    }
    &[]
}

impl LocalhostDetector {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Url> {
        use memchr::memmem::Finder;
        use std::sync::LazyLock;
        static SCHEME: LazyLock<Finder<'static>> = LazyLock::new(|| Finder::new(b"http"));
        static LOCALHOST: LazyLock<Regex> = LazyLock::new(localhost_regex);
        const MAX_TAIL: usize = 8192;

        let mut found = Vec::new();
        if self.tail.is_empty() {
            let Some(start) = SCHEME.find(bytes) else {
                self.tail.extend_from_slice(partial_scheme(bytes));
                return found;
            };
            self.tail.extend_from_slice(&bytes[start..]);
        } else {
            self.tail.extend_from_slice(bytes);
        }

        // Check the whole packet before trimming. A URL at the boundary of
        // two full 8 KiB reads would otherwise disappear before matching.
        if SCHEME.find(&self.tail).is_some() {
            let text = String::from_utf8_lossy(&self.tail);
            for matched in LOCALHOST.find_iter(&text) {
                let candidate = matched
                    .as_str()
                    .trim_end_matches(['.', ',', ';', ':', ')', ']', '}']);
                if !self.seen.contains(candidate) {
                    if let Ok(url) = Url::parse(candidate) {
                        self.seen.insert(candidate.to_owned());
                        found.push(url);
                    }
                }
            }
        }
        let start = self
            .tail
            .iter()
            .rposition(|b| b.is_ascii_whitespace() || matches!(*b, b'<' | b'>' | b'"' | b'\''))
            .map_or(0, |i| i + 1)
            .max(self.tail.len().saturating_sub(MAX_TAIL));
        let rest = &self.tail[start..];
        let keep = SCHEME
            .find(rest)
            .map_or_else(|| partial_scheme(rest).len(), |i| rest.len() - i);
        self.tail.drain(..self.tail.len() - keep);
        found
    }

    pub fn clear_seen(&mut self) {
        self.seen.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewBackend {
    Pending,
    Embedded,
    ExternalBrowser,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewTab {
    pub url: String,
    pub backend: PreviewBackend,
    pub last_error: Option<String>,
    /// Incremented only on explicit navigation; tab switches leave it untouched (INV-1).
    pub navigation_generation: u64,
}

impl PreviewTab {
    pub fn new(url: impl Into<String>) -> Result<Self, url::ParseError> {
        let url = url.into();
        Url::parse(&url)?;
        Ok(Self {
            url,
            backend: PreviewBackend::Pending,
            last_error: None,
            navigation_generation: 0,
        })
    }

    pub fn navigate(&mut self, url: impl Into<String>) -> Result<(), url::ParseError> {
        let url = url.into();
        Url::parse(&url)?;
        self.url = url;
        self.navigation_generation = self.navigation_generation.saturating_add(1);
        Ok(())
    }

    pub fn embedded_ready(&mut self) {
        self.backend = PreviewBackend::Embedded;
        self.last_error = None;
    }

    pub fn fallback(&mut self, error: impl Into<String>) {
        self.backend = PreviewBackend::ExternalBrowser;
        self.last_error = Some(error.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_local_urls_across_chunks_once() {
        let mut detector = LocalhostDetector::default();
        assert!(detector.feed(b"ready at http://local").is_empty());
        let urls = detector.feed(b"host:5173/app\n");
        assert_eq!(urls[0].as_str(), "http://localhost:5173/app");
        assert!(detector.feed(b"http://localhost:5173/app\n").is_empty());
    }

    #[test]
    fn ignores_plain_output_and_keeps_split_schemes_at_read_boundaries() {
        let mut detector = LocalhostDetector::default();
        for _ in 0..10 {
            assert!(detector.feed(&[b'x'; 8192]).is_empty());
        }
        assert_eq!(detector.tail.capacity(), 0);
        for split in 1..=4 {
            detector.clear_seen();
            let url = b"https://127.0.0.1:8080/log\n";
            assert!(detector.feed(&url[..split]).is_empty());
            let mut rest = url[split..].to_vec();
            rest.resize(8192, b'x');
            assert_eq!(
                detector.feed(&rest)[0].as_str(),
                "https://127.0.0.1:8080/log"
            );
            assert!(detector.tail.is_empty());
        }
    }

    #[test]
    fn ignores_public_and_malformed_urls() {
        let mut detector = LocalhostDetector::default();
        assert!(detector
            .feed(b"https://example.com http://localhost:99999")
            .is_empty());
    }

    #[test]
    fn fallback_keeps_url_and_state() {
        let mut tab = PreviewTab::new("http://localhost:3000").unwrap();
        tab.fallback("webview unavailable");
        assert_eq!(tab.backend, PreviewBackend::ExternalBrowser);
        assert_eq!(tab.url, "http://localhost:3000");
    }

    #[test]
    fn preview_url_input_accepts_localhost_without_a_scheme() {
        assert_eq!(
            normalize_preview_url("localhost:5173/app").unwrap(),
            "http://localhost:5173/app"
        );
        assert_eq!(
            normalize_preview_url("  https://127.0.0.1:3000  ").unwrap(),
            "https://127.0.0.1:3000/"
        );
    }

    #[test]
    fn preview_url_input_rejects_non_web_schemes() {
        assert!(matches!(
            normalize_preview_url("file:///etc/passwd"),
            Err(PreviewUrlError::UnsupportedScheme(scheme)) if scheme == "file"
        ));
        assert!(matches!(
            normalize_preview_url("   "),
            Err(PreviewUrlError::Empty)
        ));
    }
}
