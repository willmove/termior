//! Real HTTP/SSE adapters for cloud and local model providers (FR-PROV-01/02/05).

use crate::message::{ChatEvent, Message, Role, ToolCall};
use crate::model_registry::ProviderKind;
use crate::provider::{Provider, ProviderRequest};
use futures::channel::mpsc::{self, UnboundedSender};
use futures::stream::BoxStream;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde_json::{json, Value};
#[cfg(test)]
use std::io::BufRead;
use std::net::ToSocketAddrs;
use std::sync::{mpsc as std_mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use termior_security::ssrf::{check_ip, SsrfGuard};
use url::Url;

/// Runtime-only provider configuration. It intentionally does not implement Serialize so an API
/// key cannot enter settings/session JSON (INV-5).
#[derive(Clone)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub local: bool,
}

impl std::fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("local", &self.local)
            .finish()
    }
}

impl ProviderConfig {
    pub fn for_kind(kind: ProviderKind, model: impl Into<String>) -> Self {
        let (base_url, local) = match kind {
            ProviderKind::Anthropic => ("https://api.anthropic.com/v1", false),
            ProviderKind::OpenAi => ("https://api.openai.com/v1", false),
            ProviderKind::Google => ("https://generativelanguage.googleapis.com/v1beta", false),
            ProviderKind::Groq => ("https://api.groq.com/openai/v1", false),
            ProviderKind::Xai => ("https://api.x.ai/v1", false),
            ProviderKind::Cerebras => ("https://api.cerebras.ai/v1", false),
            ProviderKind::OpenRouter => ("https://openrouter.ai/api/v1", false),
            ProviderKind::DeepSeek => ("https://api.deepseek.com/v1", false),
            ProviderKind::Mistral => ("https://api.mistral.ai/v1", false),
            ProviderKind::OpenAiCompatible => ("https://api.openai.com/v1", false),
            ProviderKind::LmStudio => ("http://127.0.0.1:1234/v1", true),
            ProviderKind::Mlx => ("http://127.0.0.1:8080/v1", true),
            ProviderKind::Ollama => ("http://127.0.0.1:11434", true),
        };
        Self {
            kind,
            base_url: base_url.into(),
            model: model.into(),
            api_key: None,
            local,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    pub fn from_settings(
        profile: &termior_store::ModelProviderSettings,
        api_key: Option<String>,
    ) -> Result<Self, ProviderTransportError> {
        let kind = ProviderKind::from_settings_id(&profile.provider).ok_or_else(|| {
            ProviderTransportError::Response(format!(
                "unknown provider kind in settings: {}",
                profile.provider
            ))
        })?;
        Ok(Self {
            kind,
            base_url: profile.base_url.clone(),
            model: profile.model.clone(),
            api_key,
            local: profile.local,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderTransportError {
    #[error("provider URL denied: {0}")]
    Denied(String),
    #[error("invalid provider URL: {0}")]
    InvalidUrl(String),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    /// 非 2xx 响应：带上 provider 错误体的摘要。
    #[error("HTTP error: {status}: {body}")]
    HttpStatus {
        status: reqwest::StatusCode,
        body: String,
    },
    #[error("response I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("provider response error: {0}")]
    Response(String),
}

pub struct HttpProvider {
    config: ProviderConfig,
    client: Client,
}

impl std::fmt::Debug for HttpProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpProvider")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl HttpProvider {
    pub fn new(config: ProviderConfig) -> Result<Self, ProviderTransportError> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .user_agent(concat!("Termior/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { config, client })
    }

    pub fn config(&self) -> &ProviderConfig {
        &self.config
    }

    pub fn ping(&self) -> Result<Duration, ProviderTransportError> {
        self.check_endpoint_for_ping(&self.config.base_url)?;
        let started = std::time::Instant::now();
        let response = self.client.get(&self.config.base_url).send()?;
        // 任意 HTTP 应答（含 401/404）都证明网络可达；多数 Provider 的根路径
        // 本就没有匿名 GET 页面，若按状态码判失败会误导用户以为配置有误。
        let _ = response.status();
        Ok(started.elapsed())
    }

    /// ping 路径复用 SSRF 校验：构造临时 [`NetReaderCtx`] 仅用于 `check_endpoint`。
    fn check_endpoint_for_ping(&self, endpoint: &str) -> Result<(), ProviderTransportError> {
        let allowed = if self.config.local {
            vec![self.config.base_url.clone()]
        } else {
            Vec::new()
        };
        let ctx = NetReaderCtx {
            kind: self.config.kind,
            base_url: self.config.base_url.clone(),
            api_key: self.config.api_key.clone(),
            local: self.config.local,
            guard: SsrfGuard::new(allowed),
        };
        ctx.check_endpoint(endpoint)
    }
}

impl Provider for HttpProvider {
    fn stream_chat<'a>(&'a self, req: &'a ProviderRequest) -> BoxStream<'a, ChatEvent> {
        let (tx, rx) = mpsc::unbounded::<ChatEvent>();
        let local = self.config.local;
        let allowed = if local {
            vec![self.config.base_url.clone()]
        } else {
            Vec::new()
        };
        let ctx = NetReaderCtx {
            kind: self.config.kind,
            base_url: self.config.base_url.clone(),
            api_key: self.config.api_key.clone(),
            local,
            guard: SsrfGuard::new(allowed),
        };
        let config_model = self.config.model.clone();
        let model = if req.model == "default" || req.model.is_empty() {
            config_model
        } else {
            req.model.clone()
        };
        let owned_req = ProviderRequest {
            messages: req.messages.clone(),
            model,
            tools: req.tools.clone(),
            system_prompt_extra: req.system_prompt_extra.clone(),
        };

        // Dropping the consumer cancels even a request stalled before headers.
        let (task, registration) = futures::future::AbortHandle::new_pair();
        let job_tx = tx.clone();
        if let Err(error) = dispatch_net_job(Box::new(move || {
            if tx.is_closed() {
                return;
            }
            // A request owns its connection driver, including Hyper's detached
            // read task. Stop both when the consumer disappears before headers.
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    let _ = runtime.block_on(futures::future::Abortable::new(
                        run_net_reader(tx, ctx, owned_req),
                        registration,
                    ));
                    runtime.shutdown_background();
                }
                Err(e) => send_error_event(&tx, e),
            }
        })) {
            send_error_event(&job_tx, error);
        }
        Box::pin(ResponseStream { rx, task })
    }
}

struct ResponseStream {
    rx: mpsc::UnboundedReceiver<ChatEvent>,
    task: futures::future::AbortHandle,
}

impl futures::Stream for ResponseStream {
    type Item = ChatEvent;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<ChatEvent>> {
        std::pin::Pin::new(&mut self.rx).poll_next(cx)
    }
}

impl Drop for ResponseStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 有界网络 worker 池：`stream_chat` 把 HTTP/SSE 丢进队列，而不是每次
/// `thread::spawn`。池大小固定，避免并发聊天把线程数打到无上限。
const NET_POOL_SIZE: usize = 4;

type NetJob = Box<dyn FnOnce() + Send + 'static>;

static NET_POOL: OnceLock<std_mpsc::Sender<NetJob>> = OnceLock::new();

fn net_pool_sender() -> &'static std_mpsc::Sender<NetJob> {
    NET_POOL.get_or_init(|| {
        let (tx, rx) = std_mpsc::channel::<NetJob>();
        let rx = Arc::new(Mutex::new(rx));
        for index in 0..NET_POOL_SIZE {
            let rx = Arc::clone(&rx);
            let _ = thread::Builder::new()
                .name(format!("termior-net-{index}"))
                .spawn(move || net_worker_loop(rx));
        }
        tx
    })
}

fn net_worker_loop(rx: Arc<Mutex<std_mpsc::Receiver<NetJob>>>) {
    loop {
        let job = {
            let Ok(guard) = rx.lock() else {
                return;
            };
            match guard.recv() {
                Ok(job) => job,
                Err(_) => return,
            }
        };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
            // worker panic 必须可见：否则流静默关闭，上层会误当作空回复（见 runtime）。
            log::error!("provider network worker panicked; request dropped");
        }
    }
}

fn dispatch_net_job(job: NetJob) -> Result<(), String> {
    net_pool_sender()
        .send(job)
        .map_err(|_| "network worker pool is unavailable".to_owned())
}

/// 网络 reader 线程主循环：构造请求、解析 SSE/NDJSON，把 [`ChatEvent`] 经 `tx` 推送。
/// 任何错误路径都推送一个 [`ChatEvent::Error`] 后返回，由 channel 关闭通知消费方流结束。
async fn run_net_reader(tx: UnboundedSender<ChatEvent>, ctx: NetReaderCtx, req: ProviderRequest) {
    let result = match ctx.kind {
        ProviderKind::Anthropic => send_anthropic(&ctx, &req, &tx).await,
        ProviderKind::Google => send_google(&ctx, &req, &tx).await,
        ProviderKind::Ollama => send_ollama(&ctx, &req, &tx).await,
        _ => send_openai(&ctx, &req, &tx).await,
    };
    if let Err(error) = result {
        send_error_event(&tx, error);
    }
    // tx drop 时关闭 channel，消费方的 rx.next() 收到 None。
}

/// reader 线程内的请求上下文（由 HttpProvider 字段按值复制而来，可跨线程移动）。
struct NetReaderCtx {
    kind: ProviderKind,
    base_url: String,
    api_key: Option<String>,
    local: bool,
    guard: SsrfGuard,
}

impl NetReaderCtx {
    fn headers(&self, anthropic: bool) -> Result<HeaderMap, ProviderTransportError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(key) = self.api_key.as_deref() {
            let value = HeaderValue::from_str(key)
                .map_err(|_| ProviderTransportError::Response("invalid API key header".into()))?;
            if anthropic {
                headers.insert("x-api-key", value);
                headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
            } else if self.kind == ProviderKind::Google {
                headers.insert("x-goog-api-key", value);
            } else {
                let bearer = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| {
                    ProviderTransportError::Response("invalid API key header".into())
                })?;
                headers.insert(AUTHORIZATION, bearer);
            }
        }
        Ok(headers)
    }

    fn check_endpoint(&self, endpoint: &str) -> Result<(), ProviderTransportError> {
        self.guard
            .check(endpoint)
            .map_err(|error| ProviderTransportError::Denied(error.to_string()))?;
        let url = Url::parse(endpoint)
            .map_err(|_| ProviderTransportError::InvalidUrl(endpoint.to_owned()))?;
        if !self.local {
            let host = url
                .host_str()
                .ok_or_else(|| ProviderTransportError::InvalidUrl(endpoint.to_owned()))?;
            let port = url.port_or_known_default().unwrap_or(443);
            for address in (host, port)
                .to_socket_addrs()
                .map_err(ProviderTransportError::Io)?
            {
                check_ip(&address.ip(), host)
                    .map_err(|error| ProviderTransportError::Denied(error.to_string()))?;
            }
        }
        Ok(())
    }
}

async fn run_request<A: StreamAccumulator>(
    ctx: &NetReaderCtx,
    endpoint: Url,
    body: Value,
    tx: &UnboundedSender<ChatEvent>,
) -> Result<(), ProviderTransportError> {
    ctx.guard
        .check(endpoint.as_str())
        .map_err(|e| ProviderTransportError::Denied(e.to_string()))?;
    if !ctx.local {
        let host = endpoint
            .host_str()
            .ok_or_else(|| ProviderTransportError::InvalidUrl(endpoint.to_string()))?;
        for addr in
            tokio::net::lookup_host((host, endpoint.port_or_known_default().unwrap_or(443))).await?
        {
            check_ip(&addr.ip(), host)
                .map_err(|e| ProviderTransportError::Denied(e.to_string()))?;
        }
    }
    let builder = reqwest::Client::builder();
    let client = (if ctx.local
        && matches!(
            endpoint.host_str(),
            Some("127.0.0.1" | "localhost" | "[::1]")
        ) {
        builder.no_proxy()
    } else {
        builder
    })
    .redirect(reqwest::redirect::Policy::none())
    .connect_timeout(Duration::from_secs(10))
    .timeout(Duration::from_secs(300))
    .user_agent(concat!("Termior/", env!("CARGO_PKG_VERSION")))
    .build()?;
    let mut response = client
        .post(endpoint)
        .headers(ctx.headers(ctx.kind == ProviderKind::Anthropic)?)
        .json(&body)
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        return Err(ProviderTransportError::HttpStatus {
            status,
            body: summarize_error_body(&response.text().await.unwrap_or_default()),
        });
    }
    let mut acc = A::default();
    let mut pending = Vec::new();
    let ndjson = ctx.kind == ProviderKind::Ollama;
    while let Some(chunk) = response.chunk().await? {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            if pending.len() + part.len() > 16 * 1024 * 1024 {
                return Err(ProviderTransportError::Response(
                    "model event too large".into(),
                ));
            }
            pending.extend_from_slice(part);
            if pending.last() == Some(&b'\n') {
                if consume_line(&pending, ndjson, &mut acc, tx) {
                    acc.finish(tx);
                    return Ok(());
                }
                pending.clear();
            }
        }
    }
    if !pending.is_empty() {
        consume_line(&pending, ndjson, &mut acc, tx);
    }
    acc.finish(tx);
    Ok(())
}

fn consume_line<A: StreamAccumulator>(
    line: &[u8],
    ndjson: bool,
    acc: &mut A,
    tx: &UnboundedSender<ChatEvent>,
) -> bool {
    let Ok(line) = std::str::from_utf8(line) else {
        return false;
    };
    let data = if ndjson {
        line
    } else if let Some(raw) = line.strip_prefix("data:") {
        raw
    } else {
        return false;
    };
    if data.trim() == "[DONE]" {
        return true;
    }
    if let Ok(value) = serde_json::from_str(data) {
        acc.push_json(value, tx);
    }
    false
}

async fn send_openai(
    ctx: &NetReaderCtx,
    req: &ProviderRequest,
    tx: &UnboundedSender<ChatEvent>,
) -> Result<(), ProviderTransportError> {
    run_request::<OpenAiAccumulator>(
        ctx,
        join_endpoint(&ctx.base_url, "chat/completions")?,
        openai_body(req),
        tx,
    )
    .await
}

async fn send_anthropic(
    ctx: &NetReaderCtx,
    req: &ProviderRequest,
    tx: &UnboundedSender<ChatEvent>,
) -> Result<(), ProviderTransportError> {
    let (system, messages) = anthropic_messages(&req.messages, req.system_prompt_extra.as_deref());
    run_request::<AnthropicAccumulator>(ctx,join_endpoint(&ctx.base_url,"messages")?,json!({
        "model": req.model,"max_tokens":8192,"stream":true,"system":system,"messages":messages,"tools":anthropic_tools(req),
    }),tx).await
}

async fn send_google(
    ctx: &NetReaderCtx,
    req: &ProviderRequest,
    tx: &UnboundedSender<ChatEvent>,
) -> Result<(), ProviderTransportError> {
    let endpoint = join_endpoint(
        &ctx.base_url,
        &format!("models/{}:streamGenerateContent?alt=sse", req.model),
    )?;
    run_request::<GoogleAccumulator>(ctx, endpoint, google_body(req), tx).await
}

async fn send_ollama(
    ctx: &NetReaderCtx,
    req: &ProviderRequest,
    tx: &UnboundedSender<ChatEvent>,
) -> Result<(), ProviderTransportError> {
    run_request::<OllamaAccumulator>(ctx,join_endpoint(&ctx.base_url,"api/chat")?,json!({
        "model":req.model,"stream":true,"messages":openai_messages(&req.messages,req.system_prompt_extra.as_deref()),"tools":openai_tools(req),
    }),tx).await
}

fn join_endpoint(base: &str, suffix: &str) -> Result<Url, ProviderTransportError> {
    let base = format!("{}/", base.trim_end_matches('/'));
    Url::parse(&base)
        .and_then(|url| url.join(suffix))
        .map_err(|_| ProviderTransportError::InvalidUrl(base))
}

/// 提取 OpenAI 风格错误体 `{"error":{"message":...}}` 中的 message；
/// 其余情况返回截断到 500 字符的原文。
fn summarize_error_body(body: &str) -> String {
    if let Some(message) = serde_json::from_str::<Value>(body).ok().and_then(|value| {
        value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }) {
        return message.chars().take(500).collect();
    }
    body.chars().take(500).collect()
}

fn openai_body(req: &ProviderRequest) -> Value {
    let mut body = json!({
        "model": req.model,
        "stream": true,
        "messages": openai_messages(&req.messages, req.system_prompt_extra.as_deref()),
    });
    let tools = openai_tools(req);
    if !tools.is_empty() {
        // 部分 OpenAI 兼容 provider（如 DeepSeek）对空 tools 数组按非法请求处理，
        // 文档只承诺省略或 null，因此无工具时整个省略字段。
        body["tools"] = Value::Array(tools);
    }
    body
}

fn openai_messages(messages: &[Message], extra: Option<&str>) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(extra) = extra.filter(|value| !value.is_empty()) {
        out.push(json!({"role": "system", "content": extra}));
    }
    for message in messages {
        let role = match message.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let mut value = json!({"role": role, "content": message.content});
        if !message.tool_calls.is_empty() {
            value["tool_calls"] = Value::Array(
                message
                    .tool_calls
                    .iter()
                    .map(|call| json!({"id": call.id, "type": "function", "function": {"name": call.name, "arguments": call.arguments}}))
                    .collect(),
            );
        }
        if let Some(result) = &message.tool_result {
            value["tool_call_id"] = json!(result.call_id);
            value["content"] = json!(result.output);
        }
        out.push(value);
    }
    out
}

fn openai_tools(req: &ProviderRequest) -> Vec<Value> {
    req.tools
        .descriptors()
        .into_iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters
                }
            })
        })
        .collect()
}

fn anthropic_messages(messages: &[Message], extra: Option<&str>) -> (String, Vec<Value>) {
    let mut system = extra.unwrap_or_default().to_owned();
    let mut out = Vec::new();
    for message in messages {
        if message.role == Role::System {
            if !system.is_empty() {
                system.push_str("\n\n");
            }
            system.push_str(&message.content);
            continue;
        }
        match message.role {
            Role::Tool => {
                if let Some(result) = &message.tool_result {
                    out.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": result.call_id, "content": result.output, "is_error": !result.ok}]}));
                }
            }
            Role::Assistant if !message.tool_calls.is_empty() => {
                let mut content = Vec::new();
                if !message.content.is_empty() {
                    content.push(json!({"type": "text", "text": message.content}));
                }
                content.extend(message.tool_calls.iter().map(|call| {
                    let input = serde_json::from_str::<Value>(&call.arguments)
                        .unwrap_or_else(|_| json!({}));
                    json!({"type": "tool_use", "id": call.id, "name": call.name, "input": input})
                }));
                out.push(json!({"role": "assistant", "content": content}));
            }
            Role::Assistant => out.push(json!({"role": "assistant", "content": message.content})),
            Role::User => out.push(json!({"role": "user", "content": message.content})),
            Role::System => {}
        }
    }
    (system, out)
}

fn anthropic_tools(req: &ProviderRequest) -> Vec<Value> {
    req.tools
        .descriptors()
        .into_iter()
        .map(|tool| json!({"name": tool.name, "description": tool.description, "input_schema": tool.parameters}))
        .collect()
}

fn google_body(req: &ProviderRequest) -> Value {
    let mut contents = Vec::new();
    let mut system = req.system_prompt_extra.clone().unwrap_or_default();
    for message in &req.messages {
        match message.role {
            Role::System => {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&message.content);
            }
            Role::User | Role::Assistant => contents.push(json!({
                "role": if message.role == Role::Assistant { "model" } else { "user" },
                "parts": [{"text": message.content}]
            })),
            Role::Tool => {}
        }
    }
    json!({
        "systemInstruction": {"parts": [{"text": system}]},
        "contents": contents,
        "tools": [{"functionDeclarations": req.tools.descriptors().into_iter().map(|tool| json!({"name": tool.name, "description": tool.description, "parameters": tool.parameters})).collect::<Vec<_>>()}]
    })
}

trait StreamAccumulator: Default {
    /// 解析一行 SSE/NDJSON 的 JSON 负载，把产生的 [`ChatEvent`] 经 `tx` 即时推送。
    fn push_json(&mut self, value: Value, tx: &UnboundedSender<ChatEvent>);
    /// 流结束时推送累积的 `ToolCall` 与最终 `Done` 事件。
    fn finish(self, tx: &UnboundedSender<ChatEvent>);
}

#[cfg(test)]
fn accumulate_all<R: BufRead, A: StreamAccumulator>(reader: R, mut acc: A) -> Vec<ChatEvent> {
    use futures::StreamExt;
    let (tx, rx) = mpsc::unbounded();
    for line in reader.lines().map_while(Result::ok) {
        if consume_line(line.as_bytes(), false, &mut acc, &tx) {
            break;
        }
    }
    acc.finish(&tx);
    drop(tx);
    futures::executor::block_on(rx.collect())
}

fn send_error_event(tx: &UnboundedSender<ChatEvent>, error: impl std::fmt::Display) {
    let _ = tx.unbounded_send(ChatEvent::Error(error.to_string()));
}

/// 单次流式响应允许累积的工具调用数量上限。
///
/// OpenAI SSE 的 `tool_calls[].index` 完全由服务端控制，不夹住的话
/// `while self.tools.len() <= index` 会按该值无界扩容（index = u64::MAX 时
/// 等于永不结束 + 内存耗尽）。
const MAX_STREAMED_TOOL_CALLS: usize = 128;

#[derive(Default)]
struct OpenAiAccumulator {
    text: String,
    tools: Vec<ToolCall>,
}

impl StreamAccumulator for OpenAiAccumulator {
    fn push_json(&mut self, value: Value, tx: &UnboundedSender<ChatEvent>) {
        let Some(delta) = value.pointer("/choices/0/delta") else {
            return;
        };
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            self.text.push_str(text);
            let _ = tx.unbounded_send(ChatEvent::TextDelta(text.to_owned()));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                // 索引来自服务端，必须先夹住再扩容，否则一条 SSE 行就能把进程拖到 OOM。
                let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
                let Ok(index) = usize::try_from(index) else {
                    log::warn!("ignoring streamed tool call with an unconvertible index");
                    continue;
                };
                if index >= MAX_STREAMED_TOOL_CALLS {
                    log::warn!(
                        "ignoring streamed tool call index {index} (limit {MAX_STREAMED_TOOL_CALLS})"
                    );
                    continue;
                }
                while self.tools.len() <= index {
                    self.tools.push(ToolCall {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                }
                let target = &mut self.tools[index];
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    target.id.push_str(id);
                }
                if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                    target.name.push_str(name);
                }
                if let Some(args) = call.pointer("/function/arguments").and_then(Value::as_str) {
                    target.arguments.push_str(args);
                }
            }
        }
    }

    fn finish(self, tx: &UnboundedSender<ChatEvent>) {
        for call in &self.tools {
            let _ = tx.unbounded_send(ChatEvent::ToolCall(call.clone()));
        }
        let _ = tx.unbounded_send(ChatEvent::Done(Message {
            role: Role::Assistant,
            content: self.text,
            tool_calls: self.tools,
            tool_result: None,
        }));
    }
}

#[derive(Default)]
struct AnthropicAccumulator {
    text: String,
    tools: Vec<ToolCall>,
    active_tool: Option<usize>,
}

impl StreamAccumulator for AnthropicAccumulator {
    fn push_json(&mut self, value: Value, tx: &UnboundedSender<ChatEvent>) {
        match value.get("type").and_then(Value::as_str) {
            Some("content_block_start")
                if value.pointer("/content_block/type").and_then(Value::as_str)
                    == Some("tool_use") =>
            {
                self.tools.push(ToolCall {
                    id: value
                        .pointer("/content_block/id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    name: value
                        .pointer("/content_block/name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    arguments: String::new(),
                });
                self.active_tool = Some(self.tools.len() - 1);
            }
            Some("content_block_delta") => {
                if let Some(text) = value.pointer("/delta/text").and_then(Value::as_str) {
                    self.text.push_str(text);
                    let _ = tx.unbounded_send(ChatEvent::TextDelta(text.to_owned()));
                }
                if let (Some(index), Some(partial)) = (
                    self.active_tool,
                    value.pointer("/delta/partial_json").and_then(Value::as_str),
                ) {
                    self.tools[index].arguments.push_str(partial);
                }
            }
            Some("content_block_stop") => self.active_tool = None,
            Some("error") => {
                let _ = tx.unbounded_send(ChatEvent::Error(value.to_string()));
            }
            _ => {}
        }
    }

    fn finish(self, tx: &UnboundedSender<ChatEvent>) {
        for call in &self.tools {
            let _ = tx.unbounded_send(ChatEvent::ToolCall(call.clone()));
        }
        let _ = tx.unbounded_send(ChatEvent::Done(Message {
            role: Role::Assistant,
            content: self.text,
            tool_calls: self.tools,
            tool_result: None,
        }));
    }
}

#[derive(Default)]
struct GoogleAccumulator {
    text: String,
    tools: Vec<ToolCall>,
}

impl StreamAccumulator for GoogleAccumulator {
    fn push_json(&mut self, value: Value, tx: &UnboundedSender<ChatEvent>) {
        let Some(parts) = value
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
        else {
            return;
        };
        for part in parts {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                self.text.push_str(text);
                let _ = tx.unbounded_send(ChatEvent::TextDelta(text.to_owned()));
            }
            if let Some(call) = part.get("functionCall") {
                self.tools.push(ToolCall {
                    id: format!("gemini-{}", self.tools.len()),
                    name: call
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    arguments: call
                        .get("args")
                        .cloned()
                        .unwrap_or_else(|| json!({}))
                        .to_string(),
                });
            }
        }
    }

    fn finish(self, tx: &UnboundedSender<ChatEvent>) {
        for call in &self.tools {
            let _ = tx.unbounded_send(ChatEvent::ToolCall(call.clone()));
        }
        let _ = tx.unbounded_send(ChatEvent::Done(Message {
            role: Role::Assistant,
            content: self.text,
            tool_calls: self.tools,
            tool_result: None,
        }));
    }
}

#[derive(Default)]
struct OllamaAccumulator {
    text: String,
    tools: Vec<ToolCall>,
}

impl StreamAccumulator for OllamaAccumulator {
    fn push_json(&mut self, value: Value, tx: &UnboundedSender<ChatEvent>) {
        if let Some(text) = value.pointer("/message/content").and_then(Value::as_str) {
            self.text.push_str(text);
            let _ = tx.unbounded_send(ChatEvent::TextDelta(text.to_owned()));
        }
        if let Some(calls) = value
            .pointer("/message/tool_calls")
            .and_then(Value::as_array)
        {
            for call in calls {
                self.tools.push(ToolCall {
                    id: format!("ollama-{}", self.tools.len()),
                    name: call
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    arguments: call
                        .pointer("/function/arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}))
                        .to_string(),
                });
            }
        }
    }

    fn finish(self, tx: &UnboundedSender<ChatEvent>) {
        for call in &self.tools {
            let _ = tx.unbounded_send(ChatEvent::ToolCall(call.clone()));
        }
        let _ = tx.unbounded_send(ChatEvent::Done(Message {
            role: Role::Assistant,
            content: self.text,
            tool_calls: self.tools,
            tool_result: None,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolRegistry;
    use std::io::Cursor;

    /// 回归：SSE 的 `tool_calls[].index` 由服务端控制，必须夹在
    /// `MAX_STREAMED_TOOL_CALLS` 之内（修复前 index=200000 会扩容出 200001 个工具调用，
    /// index=u64::MAX 等于永不结束 + 内存耗尽）。
    #[test]
    fn server_controlled_tool_call_index_is_capped() {
        let line = |index: u64| {
            let payload = json!({
                "choices": [{"delta": {"tool_calls": [{
                    "index": index,
                    "id": "x",
                    "function": {"name": "n", "arguments": "{}"}
                }]}}]
            });
            format!("data: {payload}\n")
        };

        // 越界索引：整条工具调用被忽略，绝不扩容。
        for index in [200_000u64, u64::MAX] {
            let events = accumulate_all(Cursor::new(line(index)), OpenAiAccumulator::default());
            let ChatEvent::Done(message) = events.last().unwrap() else {
                panic!()
            };
            assert!(
                message.tool_calls.is_empty(),
                "index={index} 必须被忽略，实测 {} 个工具调用",
                message.tool_calls.len()
            );
        }

        // 边界内的索引仍然正常工作。
        let events = accumulate_all(Cursor::new(line(127)), OpenAiAccumulator::default());
        let ChatEvent::Done(message) = events.last().unwrap() else {
            panic!()
        };
        assert_eq!(message.tool_calls.len(), 128);
        assert_eq!(message.tool_calls[127].name, "n");
    }

    #[test]
    fn config_debug_redacts_key() {
        let config =
            ProviderConfig::for_kind(ProviderKind::OpenAi, "gpt").with_api_key("sk-secret-value");
        let debug = format!("{config:?}");
        assert!(!debug.contains("sk-secret-value"));
        assert!(debug.contains("redacted"));
    }

    #[test]
    fn provider_adapters_emit_the_same_closed_tool_contract() {
        let request = ProviderRequest {
            messages: vec![],
            model: "test".into(),
            tools: ToolRegistry::default().subset(["write_file"]).unwrap(),
            system_prompt_extra: None,
        };
        let openai = openai_tools(&request);
        let anthropic = anthropic_tools(&request);
        let google = google_body(&request);
        let expected = request.tools.contract("write_file").unwrap().parameters;
        assert_eq!(openai[0]["function"]["parameters"], expected);
        assert_eq!(anthropic[0]["input_schema"], expected);
        assert_eq!(
            google["tools"][0]["functionDeclarations"][0]["parameters"],
            expected
        );
        assert_eq!(expected["additionalProperties"], false);
        assert_eq!(expected["required"], json!(["path", "content"]));
    }

    #[test]
    fn openai_sse_accumulates_text_and_fragmented_tool_call() {
        let input = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hi \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a\\\"}\"}}]}}]}\n\n",
            "data: [DONE]\n"
        );
        let events = accumulate_all(Cursor::new(input), OpenAiAccumulator::default());
        assert!(events
            .iter()
            .any(|event| matches!(event, ChatEvent::TextDelta(text) if text == "Hi ")));
        let ChatEvent::Done(message) = events.last().unwrap() else {
            panic!()
        };
        assert_eq!(message.tool_calls[0].name, "read_file");
        assert_eq!(message.tool_calls[0].arguments, "{\"path\":\"a\"}");
    }

    #[test]
    fn anthropic_sse_accumulates_partial_json() {
        let input = concat!(
            "data: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"read_file\"}}\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n",
            "data: {\"type\":\"content_block_stop\"}\n"
        );
        let events = accumulate_all(Cursor::new(input), AnthropicAccumulator::default());
        let ChatEvent::Done(message) = events.last().unwrap() else {
            panic!()
        };
        assert_eq!(message.tool_calls[0].arguments, "{}");
    }

    #[test]
    fn custom_local_base_is_whitelisted_but_other_loopback_is_not() {
        let provider = HttpProvider::new(
            ProviderConfig::for_kind(ProviderKind::OpenAiCompatible, "local")
                .with_base_url("http://127.0.0.1:9999/v1"),
        )
        .unwrap();
        // Config was not marked local, so the guard denies it.
        assert!(provider
            .check_endpoint_for_ping("http://127.0.0.1:9999/v1/chat/completions")
            .is_err());
        let mut config = ProviderConfig::for_kind(ProviderKind::LmStudio, "local");
        config.base_url = "http://127.0.0.1:9999/v1".into();
        let local = HttpProvider::new(config).unwrap();
        assert!(local
            .check_endpoint_for_ping("http://127.0.0.1:9999/v1/chat/completions")
            .is_ok());
    }

    #[test]
    fn cancelling_stream_disconnects_silent_and_streaming_servers() {
        use std::io::{Read, Write};
        for started in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let provider = HttpProvider::new(
                ProviderConfig::for_kind(ProviderKind::LmStudio, "local").with_base_url(base),
            )
            .unwrap();
            let request = ProviderRequest {
                model: "local".into(),
                messages: vec![],
                tools: ToolRegistry::default(),
                system_prompt_extra: None,
            };
            let mut stream = provider.stream_chat(&request);
            let (mut sock, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut buf = [0; 4096];
            assert!(sock.read(&mut buf).unwrap() > 0);
            if started {
                use futures::StreamExt;
                sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n").unwrap();
                assert!(matches!(
                    futures::executor::block_on(stream.next()),
                    Some(ChatEvent::TextDelta(_))
                ));
            }
            drop(stream);
            loop {
                match sock.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::ConnectionAborted
                        ) =>
                    {
                        break
                    }
                    Err(e) => panic!("connection remained open (started={started}): {e}"),
                }
            }
        }
    }

    #[test]
    fn error_body_surfaces_provider_message() {
        let json_error = concat!(
            r#"{"error":{"message":"Invalid Format: unknown field","type":"invalid_request_error","#,
            r#""param":null,"code":"invalid_request_error"}}"#
        );
        assert_eq!(
            summarize_error_body(json_error),
            "Invalid Format: unknown field"
        );
        assert_eq!(summarize_error_body("plain text"), "plain text");
        assert_eq!(summarize_error_body(&"x".repeat(600)).chars().count(), 500);
    }

    #[test]
    fn openai_body_omits_empty_tools() {
        let empty = ProviderRequest {
            messages: vec![],
            model: "test".into(),
            tools: ToolRegistry::default().subset(Vec::<&str>::new()).unwrap(),
            system_prompt_extra: None,
        };
        assert!(openai_body(&empty).get("tools").is_none());
        let full = ProviderRequest {
            messages: vec![],
            model: "test".into(),
            tools: ToolRegistry::default().subset(["write_file"]).unwrap(),
            system_prompt_extra: None,
        };
        assert_eq!(
            openai_body(&full).pointer("/tools/0/function/name"),
            Some(&json!("write_file"))
        );
    }
}
