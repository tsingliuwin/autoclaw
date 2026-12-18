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
