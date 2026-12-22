//! An OpenAI-compatible mock endpoint for tests: scripted responses served
//! in order (the last one repeats), request bodies recorded for assertions.

use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

pub enum Scripted {
    /// `200` with these server-sent event frames, each a full `data:` payload.
    Stream(Vec<String>),
    /// A fixed HTTP status with a JSON body.
    Status(u16, &'static str),
    /// Accepts the request and never answers.
    Hang,
}

struct State {
    script: Vec<Scripted>,
    next: usize,
    requests: Vec<Value>,
}

#[derive(Clone)]
pub struct MockLlm {
    /// Pass this as the base URL: requests go to `<base_url>/chat/completions`.
    pub base_url: String,
    state: Arc<Mutex<State>>,
}

impl MockLlm {
    pub async fn start(script: Vec<Scripted>) -> MockLlm {
        assert!(!script.is_empty(), "a mock needs at least one response");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State {
            script,
            next: 0,
            requests: Vec::new(),
        }));
        let served = Arc::clone(&state);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let served = Arc::clone(&served);
                tokio::spawn(async move {
                    let Some(body) = read_request(&mut socket).await else {
                        return;
                    };
                    let response = {
                        let mut state = served.lock().await;
                        state.requests.push(body);
                        let index = state.next.min(state.script.len() - 1);
                        if state.next < state.script.len() {
                            state.next += 1;
                        }
                        match &state.script[index] {
                            Scripted::Stream(frames) => Scripted::Stream(frames.clone()),
                            Scripted::Status(code, body) => Scripted::Status(*code, body),
                            Scripted::Hang => Scripted::Hang,
                        }
                    };
                    serve(&mut socket, response).await;
                });
            }
        });
        MockLlm { base_url, state }
    }

    /// The request bodies received so far, in order.
    pub async fn requests(&self) -> Vec<Value> {
        self.state.lock().await.requests.clone()
    }
}

/// One `chat.completion.chunk` frame carrying a delta.
pub fn sse(delta: Value) -> String {
    json!({ "id": "mock", "object": "chat.completion.chunk", "created": 1, "model": "mock", "choices": [{ "index": 0, "delta": delta }] })
        .to_string()
}

/// The trailing frame most providers send when usage tracking is on.
pub fn sse_usage(prompt_tokens: u64, completion_tokens: u64) -> String {
    json!({
        "id": "mock",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "mock",
        "choices": [{ "index": 0, "delta": {} }],
        "usage": { "prompt_tokens": prompt_tokens, "completion_tokens": completion_tokens, "total_tokens": prompt_tokens + completion_tokens }
    })
    .to_string()
}

/// Reads one request: headers, then exactly the content-length body.
async fn read_request(socket: &mut TcpStream) -> Option<Value> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16384];
    let body_start = loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        if bytes.len() > 64 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&bytes[..body_start]).to_string();
    let content_length: usize = head
        .lines()
        .find_map(|line| line.trim().strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0);
    while bytes.len() < body_start + content_length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    serde_json::from_slice(&bytes[body_start..body_start + content_length]).ok()
}

async fn serve(socket: &mut TcpStream, response: Scripted) {
    let written = match response {
        Scripted::Stream(frames) => {
            let mut out = String::from(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            for frame in &frames {
                out.push_str(&format!("data: {frame}\n\n"));
            }
            out.push_str("data: [DONE]\n\n");
            socket.write_all(out.as_bytes()).await
        }
        Scripted::Status(code, body) => {
            let out = format!(
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(out.as_bytes()).await
        }
        Scripted::Hang => {
            // Held open until the test runtime shuts down.
            std::future::pending::<()>().await;
            unreachable!()
        }
    };
    if written.is_ok() {
        let _ = socket.shutdown().await;
    }
}

/// One request as a test sees it.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    /// Header names in lower case, in the order sent.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Recorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The body as text, for a form or a plain answer.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The JSON body of the request.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("a JSON body")
    }
}

/// How [`MockHttp::start_with_type`] answers one request: the status, the
/// content type and the raw body.
pub type TypedAnswer = dyn Fn(&Recorded) -> (u16, &'static str, Vec<u8>) + Send + Sync;

/// A minimal HTTP server for the tool tests: every request is answered by
/// the responder and recorded for assertions, so no tool test needs the
/// network.
#[derive(Clone)]
pub struct MockHttp {
    /// Pass this as the endpoint: requests go to `<base_url><path>`.
    pub base_url: String,
    state: Arc<Mutex<Vec<Recorded>>>,
}

impl MockHttp {
    /// Every answer has the content type `application/json`.
    pub async fn start(
        responder: impl Fn(&Recorded) -> (u16, Vec<u8>) + Send + Sync + 'static,
    ) -> MockHttp {
        MockHttp::start_with_type(move |recorded| {
            let (status, body) = responder(recorded);
            (status, "application/json", body)
        })
        .await
    }

    /// Like [`MockHttp::start`], with the content type of each answer
    /// chosen by the responder.
    pub async fn start_with_type(
        responder: impl Fn(&Recorded) -> (u16, &'static str, Vec<u8>) + Send + Sync + 'static,
    ) -> MockHttp {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(Vec::new()));
        let served = Arc::clone(&state);
        let answer: Arc<TypedAnswer> = Arc::new(responder);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let served = Arc::clone(&served);
                let answer = Arc::clone(&answer);
                tokio::spawn(async move {
                    let Some(recorded) = read_raw_request(&mut socket).await else {
                        return;
                    };
                    let (status, content_type, body) = answer(&recorded);
                    served.lock().await.push(recorded);
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        MockHttp { base_url, state }
    }

    /// The requests received so far, in order.
    pub async fn requests(&self) -> Vec<Recorded> {
        self.state.lock().await.clone()
    }
}

/// Reads one request, body included, with its length or chunked.
async fn read_raw_request(socket: &mut TcpStream) -> Option<Recorded> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16384];
    let body_start = loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        if bytes.len() > 64 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&bytes[..body_start]).to_string();
    let mut lines = head.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    // Enough for every body a test sends: keep reading until both the
    // head's content-length is satisfied or the chunked terminator arrives.
    let mut body = Vec::new();
    if header("transfer-encoding").is_some_and(|value| value.contains("chunked")) {
        let mut rest = bytes[body_start..].to_vec();
        let decoded = loop {
            if let Some((decoded, _)) = decode_chunked(&rest) {
                break decoded;
            }
            let read = socket.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            rest.extend_from_slice(&chunk[..read]);
        };
        body = decoded;
    } else {
        let content_length: usize = header("content-length")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        body.extend_from_slice(&bytes[body_start..]);
        while body.len() < content_length {
            let read = socket.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(content_length);
    }
    Some(Recorded {
        method,
        path,
        headers,
        body,
    })
}

/// The decoded body of a chunked encoding, when the terminator has arrived.
fn decode_chunked(rest: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut body = Vec::new();
    let mut at = 0;
    loop {
        let line_end = rest[at..].windows(2).position(|window| window == b"\r\n")? + at;
        let size = usize::from_str_radix(
            std::str::from_utf8(&rest[at..line_end])
                .ok()?
                .split(';')
                .next()?
                .trim(),
            16,
        )
        .ok()?;
        at = line_end + 2;
        if size == 0 {
            return Some((body, at));
        }
        if rest.len() < at + size + 2 {
            return None;
        }
        body.extend_from_slice(&rest[at..at + size]);
        at += size + 2;
    }
}

/// A minimal SMTP server for tests: it greets, answers each client line with
/// the next scripted reply (the last one repeats), accepts a DATA payload
/// and records the conversation. No TLS and no pipelining: enough for the
/// plain SMTP a tool test needs.
#[derive(Clone)]
pub struct MockSmtp {
    /// `host:port` of the server.
    pub address: String,
    state: Arc<Mutex<Vec<String>>>,
}

impl MockSmtp {
    /// `replies` answer the client's commands in order, starting with EHLO
    /// and ending with QUIT; the reply after DATA answers the message. A
    /// reply may be several lines joined by `\r\n` (a multi-line EHLO
    /// greeting). When the commands run out, the last reply repeats.
    pub async fn start(replies: Vec<String>) -> MockSmtp {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let state = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&state);
        let replies = Arc::new(replies);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let recorded = Arc::clone(&recorded);
                let replies = Arc::clone(&replies);
                tokio::spawn(async move {
                    let _ = socket.write_all(b"220 mock ESMTP\r\n").await;
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut next_reply = 0;
                    let mut in_data = false;
                    'connection: loop {
                        let read = match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(read) => read,
                        };
                        buffer.extend_from_slice(&chunk[..read]);
                        loop {
                            // One command line, or the whole payload.
                            let seen = if in_data {
                                match buffer.windows(5).position(|w| w == b"\r\n.\r\n") {
                                    None => break,
                                    Some(end) => {
                                        let end = end + 5;
                                        let payload = String::from_utf8_lossy(&buffer[..end - 3])
                                            .into_owned();
                                        buffer.drain(..end);
                                        in_data = false;
                                        Some(format!("MESSAGE {payload}"))
                                    }
                                }
                            } else {
                                match buffer.windows(2).position(|w| w == b"\r\n") {
                                    None => break,
                                    Some(end) => {
                                        let line =
                                            String::from_utf8_lossy(&buffer[..end]).into_owned();
                                        buffer.drain(..end + 2);
                                        in_data = line.starts_with("DATA");
                                        Some(line)
                                    }
                                }
                            };
                            let seen =
                                seen.expect("a break above returns when nothing is complete");
                            recorded.lock().await.push(seen);
                            let reply = replies
                                .get(next_reply)
                                .or_else(|| replies.last())
                                .cloned()
                                .unwrap_or_else(|| "250 ok".to_string());
                            next_reply += 1;
                            if socket
                                .write_all(format!("{reply}\r\n").as_bytes())
                                .await
                                .is_err()
                            {
                                break 'connection;
                            }
                        }
                    }
                });
            }
        });
        MockSmtp { address, state }
    }

    /// The client's commands and the message payload, in order.
    pub async fn conversation(&self) -> Vec<String> {
        self.state.lock().await.clone()
    }
}
