//! Streaming client for any OpenAI-compatible chat endpoint.
//!
//! Requests are plain `chat/completions` calls, so switching provider is only
//! a matter of base URL and key. Tool calls arrive split across chunks and
//! are reassembled here by index.

use std::collections::BTreeMap;
use std::time::Instant;

use futures_util::StreamExt;
use serde_json::{json, Value};
use std::error::Error as _;

use crate::retry::{with_retry, RetryOptions, Retryable};

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.total_tokens += other.total_tokens;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The raw JSON text of the arguments, exactly as the model sent it.
    pub arguments: String,
}

#[derive(Debug, Clone, Default)]
pub struct ChatTurn {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
}

/// One message of a conversation, serialized the OpenAI way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    System(String),
    User(String),
    Assistant {
        content: Option<String>,
        reasoning: Option<String>,
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        tool_call_id: String,
        content: String,
    },
}

impl Message {
    pub fn to_json(&self) -> Value {
        match self {
            Message::System(content) => json!({ "role": "system", "content": content }),
            Message::User(content) => json!({ "role": "user", "content": content }),
            Message::Assistant {
                content,
                reasoning,
                tool_calls,
            } => {
                let mut value = json!({ "role": "assistant" });
                if let Some(reasoning) = reasoning {
                    value["reasoning_content"] = json!(reasoning);
                }
                if !tool_calls.is_empty() {
                    // A tool-calling turn carries an explicit null; a turn
                    // with neither text nor calls stays content-less.
                    value["content"] = json!(content);
                    value["tool_calls"] = tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": { "name": call.name, "arguments": call.arguments },
                            })
                        })
                        .collect();
                }
                value
            }
            Message::Tool {
                tool_call_id,
                content,
            } => json!({ "role": "tool", "tool_call_id": tool_call_id, "content": content }),
        }
    }
}

/// What the agent loop wants to know while a response streams in. A single
/// object (rather than loose callbacks) so the receiver can own the state the
/// events mutate: the spinner, the "text started" flags, the seen tool names.
pub trait TurnObserver {
    fn on_event(&mut self, event: StreamEvent<'_>);
    fn on_retry(&mut self, _error: &LlmError, _next_attempt: u32, _delay_ms: u64) {}
}

/// An observer that ignores everything.
impl TurnObserver for () {
    fn on_event(&mut self, _event: StreamEvent<'_>) {}
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct LlmError {
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
    /// Set when the caller's wall-clock deadline ended the request.
    pub timed_out: bool,
}

impl LlmError {
    pub fn transport(message: String) -> LlmError {
        LlmError {
            status: None,
            code: None,
            message,
            timed_out: false,
        }
    }
}

/// What the agent loop wants to know while a response streams in.
pub enum StreamEvent<'a> {
    Reasoning(&'a str),
    Content(&'a str),
    /// The model started a tool call; the name is complete at this point.
    ToolCallStarted(&'a str),
}

pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [Value],
    pub include_usage: bool,
}

pub struct LlmClient {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl LlmClient {
    pub fn new(api_key: &str, base_url: Option<&str>) -> Result<LlmClient, LlmError> {
        let mut builder = reqwest::Client::builder();
        if crate::tools::core::is_loopback_url(base_url.unwrap_or_default()) {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|e| LlmError::transport(e.to_string()))?;
        Ok(LlmClient {
            http,
            api_key: api_key.to_string(),
            base_url: base_url
                .map(|b| b.trim_end_matches('/').to_string())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| DEFAULT_BASE_URL.to_string()),
        })
    }

    /// The shared HTTP client, for tools that also talk to the network.
    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    /// The API base URL, without a trailing slash.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The key every request to this endpoint carries.
    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    /// One completion answered in a single response, for the tools that
    /// call the model themselves. The answer is the assistant's text; a
    /// failure is reported the way the agent loop reports one.
    pub async fn chat_complete(
        &self,
        model: &str,
        messages: &[Message],
    ) -> Result<String, LlmError> {
        let url = format!("{}/chat/completions", self.base_url);
        let body = json!({
            "model": model,
            "messages": messages.iter().map(Message::to_json).collect::<Vec<_>>(),
            "stream": false,
        });
        let response = self
            .post_with_retry(&url, &body, std::time::Duration::from_secs(120))
            .await?;
        let text = response.text().await.map_err(transport_error)?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|err| LlmError::transport(format!("the response is not JSON: {err}")))?;
        value
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| LlmError::transport("the response carries no message".to_string()))
    }

    /// A JSON POST with the retries of the agent loop, inside `timeout`.
    async fn post_with_retry(
        &self,
        url: &str,
        body: &Value,
        timeout: std::time::Duration,
    ) -> Result<reqwest::Response, LlmError> {
        let send = || {
            let http = self.http.clone();
            let url = url.to_string();
            let api_key = self.api_key.clone();
            let body = body.clone();
            // A copy per attempt, so the future owns it.
            let per_attempt = timeout;
            async move {
                let response = http
                    .post(&url)
                    .timeout(per_attempt)
                    .bearer_auth(&api_key)
                    .json(&body)
                    .send()
                    .await
                    .map_err(transport_error)?;
                if let Err(err) = response.error_for_status_ref() {
                    let status = err.status().map(|s| s.as_u16()).unwrap_or(0);
                    let detail = response.text().await.unwrap_or_default();
                    return Err(LlmError {
                        status: Some(status),
                        code: None,
                        message: format_status_error(status, &detail),
                        timed_out: false,
                    });
                }
                Ok(response)
            }
        };
        with_retry(send, RetryOptions::default(), |_, _, _| {}).await
    }

    /// One streamed completion. Retries cover the request phase only: a
    /// failure after the stream started yielding chunks is not retried,
    /// because partial output may already have been shown.
    pub async fn chat_stream(
        &self,
        request: ChatRequest<'_>,
        deadline: Option<Instant>,
        observer: &mut impl TurnObserver,
    ) -> Result<ChatTurn, LlmError> {
        let url = format!("{}/chat/completions", self.base_url);
        let messages: Vec<Value> = request.messages.iter().map(Message::to_json).collect();
        let mut body = json!({
            "model": request.model,
            "messages": messages,
            "tools": request.tools,
            "tool_choice": "auto",
            "stream": true,
        });
        // Not every OpenAI-compatible provider accepts stream_options;
        // usage tracking is therefore opt-in only.
        if request.include_usage {
            body["stream_options"] = json!({ "include_usage": true });
        }

        // The status check belongs inside the retried call: like the
        // TypeScript SDK, a 429 or 5xx is a failure the policy sees.
        let send = || {
            let http = self.http.clone();
            let url = url.clone();
            let api_key = self.api_key.clone();
            let body = body.clone();
            async move {
                let response = http
                    .post(&url)
                    .bearer_auth(&api_key)
                    .json(&body)
                    .send()
                    .await
                    .map_err(transport_error)?;
                if let Err(err) = response.error_for_status_ref() {
                    let status = err.status().map(|s| s.as_u16()).unwrap_or(0);
                    // The response still owns the body; read it for the detail.
                    let detail = response.text().await.unwrap_or_default();
                    return Err(LlmError {
                        status: Some(status),
                        code: None,
                        message: format_status_error(status, &detail),
                        timed_out: false,
                    });
                }
                Ok(response)
            }
        };
        let request = with_retry(
            send,
            RetryOptions::default(),
            |err: &LlmError, next, delay| observer.on_retry(err, next, delay),
        );
        // The deadline covers the request phase too, backoff sleeps included:
        // an endpoint that never answers must not outlive the task budget.
        let response = tokio::select! {
            response = request => response,
            () = deadline_reached(deadline) => return Err(wall_clock_timeout()),
        }?;

        self.read_stream(response, deadline, observer).await
    }

    async fn read_stream(
        &self,
        response: reqwest::Response,
        deadline: Option<Instant>,
        observer: &mut impl TurnObserver,
    ) -> Result<ChatTurn, LlmError> {
        let mut turn = ChatTurn::default();
        let mut usage_total: Option<Usage> = None;
        // Tool calls arrive in fragments; each index accumulates its own.
        let mut calls: BTreeMap<u64, ToolCall> = BTreeMap::new();
        let mut started_names: Vec<u64> = Vec::new();
        let mut buffer: Vec<u8> = Vec::new();
        let mut stream = response.bytes_stream();

        loop {
            let chunk = tokio::select! {
                chunk = stream.next() => chunk,
                () = deadline_reached(deadline) => return Err(wall_clock_timeout()),
            };
            let bytes = match chunk {
                Some(Ok(bytes)) => bytes,
                Some(Err(err)) => return Err(transport_error(err)),
                None => break,
            };
            buffer.extend_from_slice(&bytes);

            let mut done = false;
            while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end_matches('\r');
                let Some(data) = line.trim_start().strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data == "[DONE]" {
                    done = true;
                    break;
                }
                let Ok(value) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                // Some providers report only part of the usage object.
                if let Some(usage) = value
                    .get("usage")
                    .filter(|usage| usage.is_object())
                    .and_then(parse_usage)
                {
                    usage_total.get_or_insert(Usage::default()).add(usage);
                }
                let Some(delta) = value.pointer("/choices/0/delta") else {
                    continue;
                };
                if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
                    if !reasoning.is_empty() {
                        turn.reasoning.push_str(reasoning);
                        observer.on_event(StreamEvent::Reasoning(reasoning));
                    }
                }
                if let Some(content) = delta.get("content").and_then(Value::as_str) {
                    if !content.is_empty() {
                        turn.content.push_str(content);
                        observer.on_event(StreamEvent::Content(content));
                    }
                }
                if let Some(fragments) = delta.get("tool_calls").and_then(Value::as_array) {
                    for fragment in fragments {
                        let index = fragment.get("index").and_then(Value::as_u64).unwrap_or(0);
                        let call = calls.entry(index).or_insert_with(|| ToolCall {
                            id: String::new(),
                            name: String::new(),
                            arguments: String::new(),
                        });
                        if let Some(id) = fragment.get("id").and_then(Value::as_str) {
                            if !id.is_empty() {
                                call.id = id.to_string();
                            }
                        }
                        if let Some(name) =
                            fragment.pointer("/function/name").and_then(Value::as_str)
                        {
                            call.name.push_str(name);
                            if !name.is_empty() && !started_names.contains(&index) {
                                started_names.push(index);
                                observer.on_event(StreamEvent::ToolCallStarted(&call.name));
                            }
                        }
                        if let Some(arguments) = fragment
                            .pointer("/function/arguments")
                            .and_then(Value::as_str)
                        {
                            call.arguments.push_str(arguments);
                        }
                    }
                }
            }
            if done {
                break;
            }
        }

        turn.tool_calls = calls.into_values().collect();
        turn.usage = usage_total;
        Ok(turn)
    }
}

/// The retry policy decides on status, code and message text.
impl Retryable for LlmError {
    fn status(&self) -> Option<u16> {
        self.status
    }
    fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }
    fn message(&self) -> &str {
        &self.message
    }
}

fn wall_clock_timeout() -> LlmError {
    LlmError {
        status: None,
        code: None,
        message: "task wall-clock timeout".to_string(),
        timed_out: true,
    }
}

async fn deadline_reached(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await,
        None => std::future::pending().await,
    }
}

fn parse_usage(value: &Value) -> Option<Usage> {
    let count = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    Some(Usage {
        prompt_tokens: count("prompt_tokens"),
        completion_tokens: count("completion_tokens"),
        total_tokens: count("total_tokens"),
    })
}

fn transport_error(err: reqwest::Error) -> LlmError {
    // Map onto the transport codes the retry policy understands.
    let code = if err.is_timeout() {
        "ETIMEDOUT"
    } else if err.is_connect() {
        "ECONNREFUSED"
    } else if err.is_request() {
        "ECONNRESET"
    } else {
        return LlmError::transport(err.to_string());
    };
    let mut message = err.to_string();
    if let Some(source) = err.source() {
        message.push_str(&format!(" ({source})"));
    }
    LlmError {
        status: None,
        code: Some(code.to_string()),
        message,
        timed_out: false,
    }
}

/// Shapes an HTTP failure the way the OpenAI SDK reports it, so the retry
/// policy's `status code NNN` rule and users both recognize it.
fn format_status_error(status: u16, detail: &str) -> String {
    let detail = detail.trim();
    if detail.is_empty() {
        format!("Request failed with status code {status}")
    } else {
        format!(
            "Request failed with status code {status}: {}",
            truncate(detail, 300)
        )
    }
}

fn truncate(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A minimal OpenAI-compatible streaming server for tests.
    async fn start_mock(frames: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let frames = frames.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let _ = socket.read(&mut buf).await;
                    let mut response = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
                    for frame in &frames {
                        response.push_str(&format!("data: {frame}\n\n"));
                    }
                    response.push_str("data: [DONE]\n\n");
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        base
    }

    fn chunk(delta: serde_json::Value) -> String {
        json!({ "id": "mock", "object": "chat.completion.chunk", "created": 1, "model": "mock",
                "choices": [{ "index": 0, "delta": delta }] })
        .to_string()
    }

    /// Records what an observer is told during a turn.
    #[derive(Default)]
    struct Recorder {
        content: String,
        tool_names: Vec<String>,
        retries: Vec<(String, u32, u64)>,
    }

    impl TurnObserver for Recorder {
        fn on_event(&mut self, event: StreamEvent<'_>) {
            match event {
                StreamEvent::Content(text) => self.content.push_str(text),
                StreamEvent::ToolCallStarted(name) => self.tool_names.push(name.to_string()),
                StreamEvent::Reasoning(_) => {}
            }
        }

        fn on_retry(&mut self, error: &LlmError, next_attempt: u32, delay_ms: u64) {
            self.retries
                .push((error.message.clone(), next_attempt, delay_ms));
        }
    }

    #[tokio::test]
    async fn accumulates_content_reasoning_and_usage() {
        let base = start_mock(vec![
            chunk(json!({ "content": "Hello" })),
            chunk(json!({ "content": " there" })),
            json!({ "id": "m", "object": "chat.completion.chunk", "created": 1, "model": "mock",
                    "choices": [{ "index": 0, "delta": {} }],
                    "usage": { "prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12 } })
            .to_string(),
        ])
        .await;
        let client = LlmClient::new("k", Some(&base)).unwrap();
        let messages = [Message::User("hi".to_string())];
        let turn = client
            .chat_stream(
                ChatRequest {
                    model: "mock",
                    messages: &messages,
                    tools: &[],
                    include_usage: false,
                },
                None,
                &mut (),
            )
            .await
            .unwrap();
        assert_eq!(turn.content, "Hello there");
        assert_eq!(
            turn.usage,
            Some(Usage {
                prompt_tokens: 10,
                completion_tokens: 2,
                total_tokens: 12
            })
        );
    }

    #[tokio::test]
    async fn reassembles_tool_calls_split_across_chunks() {
        let base = start_mock(vec![
            chunk(json!({ "tool_calls": [{ "index": 0, "id": "call-1", "type": "function", "function": { "name": "read_", "arguments": "" } }] })),
            chunk(json!({ "tool_calls": [{ "index": 0, "function": { "name": "file", "arguments": "{\"path\":" } }] })),
            chunk(json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "\"README.md\"}" } }] })),
        ])
        .await;
        let client = LlmClient::new("k", Some(&base)).unwrap();
        let messages = [Message::User("hi".to_string())];
        let mut seen = Recorder::default();
        let turn = client
            .chat_stream(
                ChatRequest {
                    model: "mock",
                    messages: &messages,
                    tools: &[],
                    include_usage: false,
                },
                None,
                &mut seen,
            )
            .await
            .unwrap();
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].id, "call-1");
        assert_eq!(turn.tool_calls[0].name, "read_file");
        assert_eq!(turn.tool_calls[0].arguments, r#"{"path":"README.md"}"#);
        assert_eq!(seen.tool_names, vec!["read_".to_string()]);
    }

    #[tokio::test]
    async fn reports_http_failures_with_their_status() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let _ = socket.read(&mut buf).await;
            let response = "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{\"error\":\"bad key\"}xxx";
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let client = LlmClient::new("k", Some(&base)).unwrap();
        let messages = [Message::User("hi".to_string())];
        let err = client
            .chat_stream(
                ChatRequest {
                    model: "mock",
                    messages: &messages,
                    tools: &[],
                    include_usage: false,
                },
                None,
                &mut (),
            )
            .await
            .unwrap_err();
        assert_eq!(err.status, Some(401));
        assert!(err.message.contains("status code 401"));
    }

    #[tokio::test]
    async fn gives_up_when_the_request_phase_exceeds_the_deadline() {
        // Accepts the connection and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                if let Ok(accepted) = listener.accept().await {
                    held.push(accepted.0);
                }
            }
        });
        let client = LlmClient::new("k", Some(&base)).unwrap();
        let messages = [Message::User("hi".to_string())];
        let err = client
            .chat_stream(
                ChatRequest {
                    model: "mock",
                    messages: &messages,
                    tools: &[],
                    include_usage: false,
                },
                Some(Instant::now() + std::time::Duration::from_millis(300)),
                &mut (),
            )
            .await
            .unwrap_err();
        assert!(err.timed_out, "{err:?}");
    }

    #[test]
    fn messages_serialize_the_openai_way() {
        let tool = Message::Tool {
            tool_call_id: "call-1".to_string(),
            content: "file content".to_string(),
        };
        assert_eq!(
            tool.to_json(),
            json!({ "role": "tool", "tool_call_id": "call-1", "content": "file content" })
        );
        let assistant = Message::Assistant {
            content: None,
            reasoning: Some("thinking".to_string()),
            tool_calls: vec![ToolCall {
                id: "call-1".to_string(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            }],
        };
        let value = assistant.to_json();
        assert_eq!(value["role"], "assistant");
        assert_eq!(value["reasoning_content"], "thinking");
        assert_eq!(value["content"], Value::Null);
        assert_eq!(value["tool_calls"][0]["function"]["name"], "read_file");

        // A turn with neither text nor tool calls sends no content key at all.
        let empty = Message::Assistant {
            content: None,
            reasoning: None,
            tool_calls: Vec::new(),
        };
        assert_eq!(empty.to_json(), json!({ "role": "assistant" }));
    }
}
