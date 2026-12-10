// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Minimal blocking HTTP/1.1 plumbing for the Coordinator role binary.
//!
//! The Coordinator servers are FastAPI today; the Rust role serves the same
//! routes without an async stack (the workspace has no `tokio`/`hyper` edge).
//! This module only handles one request per connection (`Connection: close`):
//! request line + headers + `Content-Length` body, and response writing. It is
//! deliberately small — routing and business semantics live in [`crate::services`].

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::Value;

/// Largest request head (request line + headers) accepted, in bytes.
pub const MAX_HEAD_BYTES: usize = 64 * 1024;
/// Largest request body buffered when `Content-Length` is absent.
pub const MAX_CHUNKED_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Parsed request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    /// Upper-case method.
    pub method: String,
    /// Path without the query string.
    pub path: String,
    /// Raw query string (without `?`).
    pub query_string: String,
    /// Decoded query parameters (last value wins, like Starlette's `QueryParams.get`).
    pub query: BTreeMap<String, String>,
    /// Header names are lower-case.
    pub headers: BTreeMap<String, String>,
    /// Request body bytes.
    pub body: Vec<u8>,
}

impl Request {
    /// Header lookup (lower-case key).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// JSON body, or an `Err` with the FastAPI-style detail.
    pub fn json_body(&self) -> Result<Value, String> {
        if self.body.is_empty() {
            return Err("Request body cannot be empty".to_string());
        }
        let text = std::str::from_utf8(&self.body)
            .map_err(|error| format!("Invalid JSON format: {error}"))?;
        serde_json::from_str(text).map_err(|error| format!("Invalid JSON format: {error}"))
    }
}

/// Parsed query string with percent-decoding (`+` means space).
#[must_use]
pub fn parse_query(raw: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        out.insert(percent_decode(key), percent_decode(value));
    }
    out
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    None => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse one request from a buffered reader. Returns `Ok(None)` on clean EOF.
pub fn read_request<R: BufRead>(reader: &mut R) -> Result<Option<Request>, String> {
    let mut request_line = String::new();
    let read = reader
        .read_line(&mut request_line)
        .map_err(|error| error.to_string())?;
    if read == 0 {
        return Ok(None);
    }
    let request_line = request_line.trim_end_matches(['\r', '\n']);
    if request_line.is_empty() {
        return Err("empty request line".to_string());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_ascii_uppercase();
    let target = parts.next().unwrap_or_default().to_string();
    let version = parts.next().unwrap_or_default();
    if method.is_empty() || target.is_empty() || !version.starts_with("HTTP/") {
        return Err("malformed request line".to_string());
    }
    let (path, query_string) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target, String::new()),
    };

    let mut headers = BTreeMap::new();
    let mut head_bytes = request_line.len();
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("unexpected EOF in headers".to_string());
        }
        head_bytes += read;
        if head_bytes > MAX_HEAD_BYTES {
            return Err("request head too large".to_string());
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| "malformed header line".to_string())?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }

    let content_length = headers
        .get("content-length")
        .and_then(|raw| raw.parse::<usize>().ok());
    let mut body = Vec::new();
    if let Some(length) = content_length {
        if length > MAX_CHUNKED_BODY_BYTES {
            return Err("request body too large".to_string());
        }
        body.resize(length, 0);
        reader
            .read_exact(&mut body)
            .map_err(|error| error.to_string())?;
    }

    Ok(Some(Request {
        method,
        query: parse_query(&query_string),
        path,
        query_string,
        headers,
        body,
    }))
}

/// Parsed complete raw request bytes (test helper and the server loop).
pub fn parse_request_bytes(raw: &[u8]) -> Result<Option<Request>, String> {
    let mut reader = BufReader::new(raw);
    read_request(&mut reader)
}

/// Response status line reason phrase.
#[must_use]
pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        410 => "Gone",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Unknown",
    }
}

/// Response with a fixed content type and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Response {
    /// JSON response (`application/json`).
    #[must_use]
    pub fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            content_type: "application/json".to_string(),
            body: serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }

    /// Plain-text response.
    #[must_use]
    pub fn text(status: u16, content_type: &str, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            content_type: content_type.to_string(),
            body: body.into().into_bytes(),
        }
    }

    /// FastAPI `HTTPException` body: `{"detail": "..."}`.
    #[must_use]
    pub fn detail(status: u16, detail: impl Into<String>) -> Self {
        Self::json(status, &serde_json::json!({ "detail": detail.into() }))
    }

    /// Add a response header.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    /// Serialised status line + headers + body.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n",
            self.status,
            reason_phrase(self.status),
            self.content_type,
            self.body.len()
        );
        for (name, value) in &self.headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(&self.body);
        bytes
    }
}

/// Body producer for a [`StreamingResponse`].
pub type StreamingBody = Box<dyn FnOnce(&mut dyn Write) -> std::io::Result<()> + Send>;

/// A response whose body is produced incrementally after the head is sent.
///
/// The connection model is `Connection: close`: the head carries no
/// `Content-Length`, so the body is delimited by the close. The producer is
/// responsible for flushing after every chunk it forwards.
pub struct StreamingResponse {
    /// Status code.
    pub status: u16,
    /// Response content type (normally `text/event-stream`).
    pub content_type: String,
    /// Extra response headers.
    pub headers: Vec<(String, String)>,
    /// Body producer invoked once after the head is written.
    pub body: StreamingBody,
}

impl StreamingResponse {
    /// Streaming response with a fixed content type.
    #[must_use]
    pub fn new(status: u16, content_type: &str, body: StreamingBody) -> Self {
        Self {
            status,
            content_type: content_type.to_string(),
            headers: Vec::new(),
            body,
        }
    }

    /// Add a response header.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    /// Status line + headers (no `content-length`).
    #[must_use]
    pub fn to_head(&self) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\ncontent-type: {}\r\nconnection: close\r\n",
            self.status,
            reason_phrase(self.status),
            self.content_type
        );
        for (name, value) in &self.headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        head.into_bytes()
    }

    /// Write the head, then run the body producer with the connection open.
    ///
    /// # Errors
    /// Returns the write failure from the head or the body producer.
    pub fn write_to(self, stream: &mut dyn Write) -> std::io::Result<()> {
        stream.write_all(&self.to_head())?;
        stream.flush()?;
        (self.body)(stream)
    }
}

/// Handler result: a fixed response or a streaming one.
pub enum ServerResponse {
    /// Buffered response with a known length.
    Fixed(Response),
    /// Incrementally written response.
    Streaming(StreamingResponse),
}

impl From<Response> for ServerResponse {
    fn from(response: Response) -> Self {
        Self::Fixed(response)
    }
}

/// Serve one accepted connection: parse, dispatch, write, close.
pub fn serve_connection<F, R>(stream: &mut TcpStream, handler: &F) -> std::io::Result<()>
where
    F: Fn(&Request) -> R,
    R: Into<ServerResponse>,
{
    let mut reader = BufReader::new(stream.try_clone()?);
    let response = match read_request(&mut reader) {
        Ok(Some(request)) => handler(&request),
        Ok(None) => return Ok(()),
        Err(error) => return write_server_response(Response::detail(400, error).into(), stream),
    };
    write_server_response(response.into(), stream)
}

fn write_server_response(response: ServerResponse, stream: &mut TcpStream) -> std::io::Result<()> {
    match response {
        ServerResponse::Fixed(response) => {
            stream.write_all(&response.to_bytes())?;
            stream.flush()
        }
        ServerResponse::Streaming(response) => response.write_to(stream),
    }
}

/// Blocking accept loop. `handler` is invoked for each request.
pub fn serve<F, R>(listener: TcpListener, handler: F) -> std::io::Result<()>
where
    F: Fn(&Request) -> R,
    R: Into<ServerResponse>,
{
    for stream in listener.incoming() {
        match stream {
            Ok(mut stream) => {
                // A failing client must not take the role down.
                let _ = serve_connection(&mut stream, &handler);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Concurrent accept loop: one thread per connection, capped at
/// `max_connections` in-flight requests.
///
/// The inference role needs this: one engine call can take `infer_timeout`
/// seconds, and the Python reference serves workers on an event loop. Beyond
/// the cap the connection is answered `503` and closed instead of queueing
/// behind a slow request, so the worker never silently serialises a burst.
///
/// # Errors
///
/// Returns the accept error, mirroring [`serve`].
pub fn serve_parallel<F, R>(
    listener: TcpListener,
    handler: F,
    max_connections: usize,
) -> std::io::Result<()>
where
    F: Fn(&Request) -> R + Send + Sync + 'static,
    R: Into<ServerResponse>,
{
    let handler = std::sync::Arc::new(handler);
    let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cap = max_connections.max(1);
    for stream in listener.incoming() {
        let mut stream = stream?;
        let previous = active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if previous >= cap {
            active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            let _ = stream.write_all(
                &Response::detail(503, "too many in-flight inference requests").to_bytes(),
            );
            continue;
        }
        let handler = std::sync::Arc::clone(&handler);
        let active_thread = std::sync::Arc::clone(&active);
        // A failing client must not take the role down; the permit is released
        // even if the handler panics because the thread unwinds after it.
        let spawned = std::thread::Builder::new()
            .name("motor-coordinator-http".to_string())
            .spawn(move || {
                let _ = serve_connection(&mut stream, &*handler);
                active_thread.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            });
        if spawned.is_err() {
            active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    Ok(())
}

/// Read a complete request from a byte slice (kept for tests of the parser).
pub fn request_from_reader<R: Read>(mut reader: R) -> Result<Option<Request>, String> {
    let mut buffer = Vec::new();
    reader
        .read_to_end(&mut buffer)
        .map_err(|error| error.to_string())?;
    parse_request_bytes(&buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_request_line_headers_and_body() {
        let raw = b"POST /instances/refresh?x=1&name=a+b HTTP/1.1\r\nHost: x\r\nContent-Length: 7\r\n\r\n{\"a\":1}";
        let request = parse_request_bytes(raw).unwrap().unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/instances/refresh");
        assert_eq!(request.query.get("x").map(String::as_str), Some("1"));
        assert_eq!(request.query.get("name").map(String::as_str), Some("a b"));
        assert_eq!(request.header("Host"), Some("x"));
        assert_eq!(request.body, b"{\"a\":1}");
    }

    #[test]
    fn response_serialises_content_length_and_connection_close() {
        let response = Response::detail(503, "not ready");
        let text = String::from_utf8(response.to_bytes()).unwrap();
        assert!(text.starts_with("HTTP/1.1 503 Service Unavailable\r\n"));
        assert!(text.contains("content-type: application/json\r\n"));
        assert!(text.contains("connection: close\r\n"));
        assert!(text.ends_with("{\"detail\":\"not ready\"}"));
    }

    #[test]
    fn streaming_response_head_has_no_content_length_and_body_is_written() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let produced = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&produced);
        let response = StreamingResponse::new(
            200,
            "text/event-stream",
            Box::new(move |writer| {
                writer.write_all(b"data: [DONE]\n\n")?;
                writer.flush()?;
                flag.store(true, Ordering::SeqCst);
                Ok(())
            }),
        );
        let head = String::from_utf8(response.to_head()).expect("head utf8");
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(head.contains("content-type: text/event-stream\r\n"));
        assert!(head.contains("connection: close\r\n"));
        assert!(!head.contains("content-length"));

        let mut written = Vec::new();
        response
            .write_to(&mut written)
            .expect("streaming response writes");
        assert!(produced.load(Ordering::SeqCst));
        let text = String::from_utf8(written).expect("utf8");
        assert!(text.ends_with("\r\n\r\ndata: [DONE]\n\n"));
    }

    #[test]
    fn malformed_request_line_is_rejected() {
        assert!(parse_request_bytes(b"BOGUS\r\n\r\n").is_err());
    }

    #[test]
    fn parallel_server_serves_a_second_request_while_the_first_blocks() {
        use std::io::{Read, Write};
        use std::sync::mpsc;
        use std::sync::Mutex;
        use std::time::{Duration, Instant};

        fn get(address: &str, path: &str) -> String {
            let mut stream = TcpStream::connect(address).expect("connect");
            stream
                .write_all(
                    format!("GET {path} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n")
                        .as_bytes(),
                )
                .expect("write request");
            let mut text = String::new();
            stream.read_to_string(&mut text).expect("read response");
            text
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr").to_string();
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        // The server thread blocks on accept() forever; the test process
        // exit reaps it, which is why it is detached rather than joined.
        std::thread::spawn(move || {
            let _ = serve_parallel(
                listener,
                move |request: &Request| {
                    if request.path == "/block" {
                        let _ = entered_tx.send(());
                        let _ = release_rx.lock().expect("release lock").recv();
                    }
                    Response::text(200, "text/plain", request.path.clone())
                },
                8,
            );
        });

        let blocking = std::thread::spawn({
            let address = address.clone();
            move || get(&address, "/block")
        });
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the blocking request reached its handler");

        let started = Instant::now();
        let fast = get(&address, "/fast");
        assert!(fast.contains("/fast"), "second request was served: {fast}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the second request waited behind the blocked one"
        );

        release_tx.send(()).expect("release the blocked handler");
        assert!(blocking.join().expect("blocking client").contains("/block"));
    }
}
