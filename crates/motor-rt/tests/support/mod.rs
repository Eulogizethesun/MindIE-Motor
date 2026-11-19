// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Test support: a one-connection-at-a-time TCP server and request parsing.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Server handle; the thread is detached when the value is dropped.
pub struct TestServer {
    /// Bound address.
    pub addr: SocketAddr,
    handler: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handler.thread().unpark();
    }
}

/// Parsed request received by a test server.
#[derive(Debug, Clone)]
pub struct ReceivedRequest {
    /// Request line (`METHOD /path HTTP/1.1`).
    pub request_line: String,
    /// Headers.
    pub headers: Vec<(String, String)>,
    /// Body.
    pub body: Vec<u8>,
}

impl ReceivedRequest {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Request target (path plus query).
    pub fn target(&self) -> &str {
        self.request_line.split(' ').nth(1).unwrap_or("")
    }
}

fn read_into(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let header_end = position + 4;
            let mut content_length = 0usize;
            for line in String::from_utf8_lossy(&buffer[..position])
                .split("\r\n")
                .skip(1)
            {
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("Content-Length") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            while buffer.len() < header_end + content_length {
                let read = stream.read(&mut chunk)?;
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            return Ok(buffer);
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(buffer);
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

/// Parse the request bytes.
pub fn parse_request(bytes: &[u8]) -> ReceivedRequest {
    let position = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or(bytes.len());
    let header_text = String::from_utf8_lossy(&bytes[..position]).into_owned();
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or("").to_string();
    let headers = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_string(), value.trim().to_string()))
        })
        .collect();
    let body_start = (position + 4).min(bytes.len());
    ReceivedRequest {
        request_line,
        headers,
        body: bytes[body_start..].to_vec(),
    }
}

/// Spawn a TCP server that runs `handler` for each accepted connection.
pub fn spawn<F>(handler: F) -> TestServer
where
    F: Fn(RequestContext) + Send + Sync + 'static,
{
    spawn_raw(move |mut stream| {
        let bytes = match read_into(&mut stream) {
            Ok(bytes) => bytes,
            Err(_) => return,
        };
        let request = parse_request(&bytes);
        handler(RequestContext { stream, request });
    })
}

/// Spawn a TCP server without pre-reading the request (TLS handshake tests).
pub fn spawn_raw<F>(handler: F) -> TestServer
where
    F: Fn(TcpStream) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let addr = listener.local_addr().expect("local addr");
    let handler = Arc::new(handler);
    let join = thread::spawn(move || {
        for connection in listener.incoming() {
            let Ok(stream) = connection else {
                break;
            };
            handler(stream);
        }
    });
    TestServer {
        addr,
        handler: join,
    }
}

/// Context passed to the handler.
pub struct RequestContext {
    /// Accepted stream.
    pub stream: TcpStream,
    /// Parsed request.
    pub request: ReceivedRequest,
}

impl RequestContext {
    /// Write a response with `Content-Length` and `Connection: close`.
    pub fn respond(&mut self, status: u16, reason: &str, headers: &[(&str, &str)], body: &[u8]) {
        let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        head.push_str("Connection: close\r\n\r\n");
        let _ = self.stream.write_all(head.as_bytes());
        let _ = self.stream.write_all(body);
        let _ = self.stream.flush();
    }

    /// Write a chunked response with the supplied chunks.
    pub fn respond_chunked(&mut self, status: u16, reason: &str, chunks: &[&[u8]]) {
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        let _ = self.stream.write_all(head.as_bytes());
        for chunk in chunks {
            let _ = self
                .stream
                .write_all(format!("{:x}\r\n", chunk.len()).as_bytes());
            let _ = self.stream.write_all(chunk);
            let _ = self.stream.write_all(b"\r\n");
            let _ = self.stream.flush();
        }
        let _ = self.stream.write_all(b"0\r\n\r\n");
        let _ = self.stream.flush();
    }
}

/// Repository `fixtures/` directory.
pub fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
}

/// Read a fixture as text.
pub fn read_fixture(relative: &str) -> String {
    std::fs::read_to_string(fixtures_dir().join(relative))
        .unwrap_or_else(|error| panic!("fixture {relative}: {error}"))
}

/// Read a fixture as JSON.
pub fn read_fixture_json(relative: &str) -> serde_json::Value {
    serde_json::from_str(&read_fixture(relative))
        .unwrap_or_else(|error| panic!("fixture {relative} is not JSON: {error}"))
}

/// Read a fixture as bytes.
pub fn read_fixture_bytes(relative: &str) -> Vec<u8> {
    std::fs::read(fixtures_dir().join(relative))
        .unwrap_or_else(|error| panic!("fixture {relative}: {error}"))
}

/// Sleep helper for timeout tests.
pub fn sleep(millis: u64) {
    thread::sleep(Duration::from_millis(millis));
}
