// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! HTTP/1.1 client and TLS transport, ported from
//! `motor/common/http/http_client.py` (the synchronous `SafeHTTPSClient`).
//!
//! Only the control-plane surface is implemented: JSON GET/POST, raw-body
//! POST (MessagePack), query strings, short/long connection mode and the
//! Python error classification (`HttpStatusError` for non-2xx responses,
//! `SSL verify failed` for TLS failures, `send request <url> error` for
//! transport failures). Error bodies are decoded as JSON or MessagePack and
//! the `error` field is surfaced, exactly like `_extract_error_message`.
//!
//! The transport is a trait so callers can substitute a recording transport
//! in tests without mocking the request/response logic under test.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use motor_protocol::msg::decode_msgvalue;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use crate::net::{detect_family, split_address, AddressFamily};
use crate::tls::TlsMaterial;

/// Default request timeout (seconds in Python; `SafeHTTPSClient(timeout=5)`).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// User-Agent sent on every request.
pub const USER_AGENT: &str = "Secure-HTTPS-Client/1.0";
/// Maximum size of the response header block.
const MAX_HEADER_BYTES: usize = 128 * 1024;

/// Connection mode (`ConnectionMode.SHORT` / `LONG`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionMode {
    /// `Connection: close`.
    Short,
    /// `Connection: Keep-Alive`.
    Long,
}

impl ConnectionMode {
    /// Header value sent on the wire.
    #[must_use]
    pub fn header_value(self) -> &'static str {
        match self {
            Self::Short => "close",
            Self::Long => "Keep-Alive",
        }
    }
}

/// One HTTP request handed to a [`HttpTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// Upper-case method name.
    pub method: String,
    /// Full URL (used in error messages).
    pub url: String,
    /// Request target (`/path?query`).
    pub target: String,
    /// `Host` header value.
    pub host_header: String,
    /// DNS name or IP literal to connect to.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Whether the connection is TLS.
    pub secure: bool,
    /// Request headers (already including the defaults).
    pub headers: Vec<(String, String)>,
    /// Request body.
    pub body: Vec<u8>,
}

impl HttpRequest {
    /// Case-insensitive header lookup.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// One HTTP response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// Status code.
    pub status: u16,
    /// Response headers in wire order.
    pub headers: Vec<(String, String)>,
    /// Response body.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Case-insensitive header lookup.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Body as lossy UTF-8 text.
    #[must_use]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// HTTP error response with the status code preserved (`HttpStatusError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpStatusError {
    /// Status code.
    pub status_code: u16,
    /// Message (`http response error <status>, <error>`).
    pub message: String,
}

/// Transport / protocol failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// Non-2xx response.
    Status(HttpStatusError),
    /// TLS handshake or certificate verification failure.
    Ssl(String),
    /// Connection / timeout failure (`send request <url> error: ...`).
    Send(String),
    /// Malformed response.
    Protocol(String),
    /// The scheme or transport option is not supported.
    Unsupported(String),
}

impl fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status(error) => formatter.write_str(&error.message),
            Self::Ssl(detail) => write!(formatter, "SSL verify failed: {detail}"),
            Self::Send(detail) | Self::Protocol(detail) | Self::Unsupported(detail) => {
                formatter.write_str(detail)
            }
        }
    }
}

impl std::error::Error for HttpError {}

impl HttpError {
    /// Status code when this is a [`HttpError::Status`].
    #[must_use]
    pub fn status_code(&self) -> Option<u16> {
        match self {
            Self::Status(error) => Some(error.status_code),
            _ => None,
        }
    }

    fn send(url: &str, detail: impl fmt::Display) -> Self {
        Self::Send(format!("send request {url} error: {detail}"))
    }
}

/// Pluggable transport (plain TCP, TLS, or a test double).
pub trait HttpTransport: Send {
    /// Execute one request.
    ///
    /// # Errors
    /// Returns the classified transport failure.
    fn execute(&self, request: &HttpRequest, timeout: Duration) -> Result<HttpResponse, HttpError>;

    /// Execute a streaming request and return the first complete line.
    ///
    /// Used by the etcd JSON gateway, whose `LeaseKeepAlive` reply is a
    /// server-streamed sequence of newline-delimited JSON objects.
    ///
    /// # Errors
    /// Returns the classified transport failure.
    fn execute_first_line(
        &self,
        request: &HttpRequest,
        timeout: Duration,
    ) -> Result<HttpResponse, HttpError> {
        self.execute(request, timeout)
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn query_string(params: &[(String, String)]) -> String {
    if params.is_empty() {
        return String::new();
    }
    let encoded: Vec<String> = params
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect();
    format!("?{}", encoded.join("&"))
}

/// Build a rustls client configuration from validated PEM material.
fn build_rustls_config(material: &TlsMaterial) -> Result<ClientConfig, HttpError> {
    let mut roots = RootCertStore::empty();
    let mut cursor = io::Cursor::new(material.ca_pem.as_slice());
    for certificate in rustls_pemfile::certs(&mut cursor) {
        let certificate = certificate
            .map_err(|error| HttpError::Ssl(format!("invalid CA certificate: {error}")))?;
        roots
            .add(certificate)
            .map_err(|error| HttpError::Ssl(format!("invalid CA certificate: {error}")))?;
    }
    if roots.is_empty() {
        return Err(HttpError::Ssl("no CA certificate loaded".to_string()));
    }
    let builder = ClientConfig::builder().with_root_certificates(roots);
    let mut cert_cursor = io::Cursor::new(material.cert_pem.as_slice());
    let certificates: Vec<_> = rustls_pemfile::certs(&mut cert_cursor)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| HttpError::Ssl(format!("invalid client certificate: {error}")))?;
    let mut key_cursor = io::Cursor::new(material.key_pem.as_slice());
    let key = rustls_pemfile::private_key(&mut key_cursor)
        .map_err(|error| HttpError::Ssl(format!("invalid private key: {error}")))?;
    match (certificates.is_empty(), key) {
        (true, None) => Ok(builder.with_no_client_auth()),
        (false, Some(key)) => builder
            .with_client_auth_cert(certificates, key)
            .map_err(|error| HttpError::Ssl(error.to_string())),
        (true, Some(_)) => Err(HttpError::Ssl(
            "a client private key was supplied without a certificate".to_string(),
        )),
        (false, None) => Err(HttpError::Ssl(
            "a client certificate was supplied without a private key".to_string(),
        )),
    }
}

/// Plain-TCP / TLS transport.
#[derive(Clone)]
pub struct StreamTransport {
    tls: Option<Arc<ClientConfig>>,
}

impl StreamTransport {
    /// Plain HTTP transport.
    #[must_use]
    pub fn plain() -> Self {
        Self { tls: None }
    }

    /// TLS transport with the supplied validated material.
    ///
    /// # Errors
    /// Returns a TLS error when the PEM material cannot be loaded.
    pub fn tls(material: &TlsMaterial) -> Result<Self, HttpError> {
        Ok(Self {
            tls: Some(Arc::new(build_rustls_config(material)?)),
        })
    }

    fn connect(&self, request: &HttpRequest, timeout: Duration) -> Result<TcpStream, HttpError> {
        let host = if request.host.starts_with('[') && request.host.ends_with(']') {
            request.host[1..request.host.len() - 1].to_string()
        } else {
            request.host.clone()
        };
        let address = format!("{host}:{}", request.port);
        let mut addresses: Vec<SocketAddr> = if let Ok(parsed) = address.parse::<SocketAddr>() {
            vec![parsed]
        } else {
            address
                .to_socket_addrs()
                .map_err(|error| HttpError::send(&request.url, error))?
                .collect()
        };
        if addresses.is_empty() {
            return Err(HttpError::send(
                &request.url,
                "name resolution produced no address",
            ));
        }
        // Prefer the family implied by the literal form (IPv6 literal input
        // must not silently fall back to IPv4).
        let family = detect_family(&host);
        addresses.sort_by_key(|candidate| {
            let matches = matches!(
                (family, candidate),
                (AddressFamily::V6, SocketAddr::V6(_)) | (AddressFamily::V4, SocketAddr::V4(_))
            );
            u8::from(!matches)
        });
        let deadline = Instant::now() + timeout;
        let mut last_error = None;
        for candidate in addresses {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match TcpStream::connect_timeout(&candidate, remaining) {
                Ok(stream) => return Ok(stream),
                Err(error) => last_error = Some(error),
            }
        }
        Err(HttpError::send(
            &request.url,
            last_error
                .map(|error| error.to_string())
                .unwrap_or_else(|| "timed out".to_string()),
        ))
    }

    fn open_stream(
        &self,
        request: &HttpRequest,
        timeout: Duration,
    ) -> Result<Box<dyn ReadWrite>, HttpError> {
        let stream = self.connect(request, timeout)?;
        match &self.tls {
            None => {
                stream
                    .set_read_timeout(Some(timeout))
                    .map_err(|error| HttpError::send(&request.url, error))?;
                stream
                    .set_write_timeout(Some(timeout))
                    .map_err(|error| HttpError::send(&request.url, error))?;
                Ok(Box::new(stream))
            }
            Some(config) => {
                stream
                    .set_read_timeout(Some(timeout))
                    .map_err(|error| HttpError::send(&request.url, error))?;
                stream
                    .set_write_timeout(Some(timeout))
                    .map_err(|error| HttpError::send(&request.url, error))?;
                let server_name = ServerName::try_from(request.host.clone())
                    .map_err(|error| HttpError::Ssl(format!("invalid server name: {error}")))?;
                let connection = ClientConnection::new(Arc::clone(config), server_name)
                    .map_err(|error| HttpError::Ssl(error.to_string()))?;
                let mut stream = StreamOwned::new(connection, stream);
                // Drive the handshake here so certificate failures are
                // classified as SSL errors (Python `requests.exceptions.SSLError`)
                // instead of generic socket errors.
                while stream.conn.is_handshaking() {
                    stream
                        .conn
                        .complete_io(&mut stream.sock)
                        .map_err(|error| HttpError::Ssl(error.to_string()))?;
                }
                Ok(Box::new(stream))
            }
        }
    }

    fn execute_inner(
        &self,
        request: &HttpRequest,
        timeout: Duration,
        first_line_only: bool,
    ) -> Result<HttpResponse, HttpError> {
        let mut stream = std::io::BufReader::new(self.open_stream(request, timeout)?);
        let inner = stream.get_mut();
        write_request(inner, request).map_err(|error| classify_io(&request.url, error))?;
        inner
            .flush()
            .map_err(|error| classify_io(&request.url, error))?;
        read_response(&mut stream, first_line_only, &request.url)
    }
}

trait ReadWrite: Read + Write + Send {}
impl<T: Read + Write + Send> ReadWrite for T {}

impl HttpTransport for StreamTransport {
    fn execute(&self, request: &HttpRequest, timeout: Duration) -> Result<HttpResponse, HttpError> {
        self.execute_inner(request, timeout, false)
    }

    fn execute_first_line(
        &self,
        request: &HttpRequest,
        timeout: Duration,
    ) -> Result<HttpResponse, HttpError> {
        self.execute_inner(request, timeout, true)
    }
}

fn classify_io(url: &str, error: io::Error) -> HttpError {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            HttpError::send(url, "request timed out")
        }
        _ => HttpError::send(url, error),
    }
}

fn write_request(stream: &mut dyn Write, request: &HttpRequest) -> io::Result<()> {
    write!(
        stream,
        "{} {} HTTP/1.1\r\nHost: {}\r\n",
        request.method, request.target, request.host_header
    )?;
    for (name, value) in &request.headers {
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(stream, "Content-Length: {}\r\n\r\n", request.body.len())?;
    stream.write_all(&request.body)
}

fn read_line<R: std::io::BufRead>(reader: &mut R, limit: usize) -> Result<Vec<u8>, HttpError> {
    let mut line = Vec::new();
    let read = reader
        .read_until(b'\n', &mut line)
        .map_err(|error| classify_io("", error))?;
    if read == 0 {
        return Err(HttpError::Protocol(
            "connection closed before the response was complete".to_string(),
        ));
    }
    if line.len() > limit {
        return Err(HttpError::Protocol("response line too long".to_string()));
    }
    Ok(line)
}

/// Read the status line, mapping a close before any response byte to a send
/// error.
///
/// Python `requests` surfaces a peer that closes the connection without a
/// response as `ConnectionError` and the legacy mapping renders that as
/// `send request <url> error: ...`.  A close after the response started stays
/// a protocol error.  Whether the peer's FIN/RST lands during the request
/// write or on the first read is a race, so both paths must classify alike.
fn read_status_line<R: std::io::BufRead>(reader: &mut R, url: &str) -> Result<Vec<u8>, HttpError> {
    let mut line = Vec::new();
    let read = reader
        .read_until(b'\n', &mut line)
        .map_err(|error| classify_io(url, error))?;
    if read == 0 {
        return Err(HttpError::send(url, "connection closed without a response"));
    }
    if line.len() > MAX_HEADER_BYTES {
        return Err(HttpError::Protocol("response line too long".to_string()));
    }
    Ok(line)
}

fn read_exact_from<R: Read>(reader: &mut R, length: usize) -> Result<Vec<u8>, HttpError> {
    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .map_err(|error| classify_io("", error))?;
    Ok(body)
}

fn read_chunked<R: std::io::BufRead>(
    reader: &mut R,
    first_line_only: bool,
) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    loop {
        let line = read_line(reader, 1024)?;
        let size_text = String::from_utf8_lossy(&line);
        let size_text = size_text.trim_end_matches(['\r', '\n']);
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| HttpError::Protocol(format!("invalid chunk size: {size_text}")))?;
        if size == 0 {
            // Trailer section ends with an empty line.
            let _ = read_line(reader, 8192)?;
            return Ok(body);
        }
        let mut chunk = read_exact_from(reader, size)?;
        let _ = read_exact_from(reader, 2)?;
        if first_line_only {
            if let Some(position) = chunk.iter().position(|byte| *byte == b'\n') {
                chunk.truncate(position + 1);
                body.extend_from_slice(&chunk);
                return Ok(body);
            }
            if body.len() + chunk.len() > MAX_HEADER_BYTES {
                return Err(HttpError::Protocol("streaming line too long".to_string()));
            }
        }
        body.extend_from_slice(&chunk);
    }
}

fn read_response<R: std::io::BufRead>(
    reader: &mut R,
    first_line_only: bool,
    url: &str,
) -> Result<HttpResponse, HttpError> {
    let status_line = read_status_line(reader, url)?;
    let status_text = String::from_utf8_lossy(&status_line).trim_end().to_string();
    let mut parts = status_text.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(HttpError::Protocol(format!(
            "invalid status line: {status_text}"
        )));
    }
    let status = parts
        .next()
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| HttpError::Protocol(format!("invalid status line: {status_text}")))?;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut header_bytes = status_line.len();
    loop {
        let line = read_line(reader, MAX_HEADER_BYTES)?;
        header_bytes += line.len();
        if header_bytes > MAX_HEADER_BYTES {
            return Err(HttpError::Protocol(
                "response header block too large".to_string(),
            ));
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            break;
        }
        if let Some((name, value)) = text.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    };
    let chunked = header("Transfer-Encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    let body = if chunked {
        read_chunked(reader, first_line_only)?
    } else if first_line_only {
        read_line(reader, MAX_HEADER_BYTES)?
    } else if let Some(length) = header("Content-Length").and_then(|value| value.parse().ok()) {
        read_exact_from(reader, length)?
    } else {
        let mut body = Vec::new();
        reader
            .read_to_end(&mut body)
            .map_err(|error| classify_io("", error))?;
        body
    };
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

/// Extract the `error` field from a JSON or MessagePack error body.
#[must_use]
pub fn extract_error_message(response: Option<&HttpResponse>, fallback: &str) -> String {
    let Some(response) = response else {
        return String::new();
    };
    let content_type = response
        .header("Content-Type")
        .unwrap_or("")
        .to_ascii_lowercase();
    let payload = if content_type.contains("msgpack") {
        decode_msgvalue(&response.body).ok().and_then(|value| {
            value.as_map().and_then(|entries| {
                entries
                    .iter()
                    .find(|(key, _)| key == "error")
                    .and_then(|(_, value)| match value {
                        motor_protocol::msg::MsgValue::Str(text) => Some(text.clone()),
                        _ => None,
                    })
            })
        })
    } else {
        serde_json::from_slice::<serde_json::Value>(&response.body)
            .ok()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(|error| error.as_str())
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            })
    };
    match payload {
        Some(error) if !error.is_empty() => error,
        _ => fallback.to_string(),
    }
}

/// Synchronous HTTP client (`SafeHTTPSClient`).
pub struct SafeHttpsClient<T: HttpTransport = StreamTransport> {
    base_url: String,
    host: String,
    port: u16,
    host_header: String,
    secure: bool,
    mode: ConnectionMode,
    timeout: Duration,
    headers: Vec<(String, String)>,
    transport: T,
}

impl<T: HttpTransport> SafeHttpsClient<T> {
    /// Build a client around an explicit transport.
    ///
    /// `protocol` is `http://`/`https://`/`http`/`https`; TLS material (when
    /// present) forces `https`.
    ///
    /// # Errors
    /// Returns [`HttpError::Unsupported`] for an unknown scheme or an address
    /// without a host, and [`HttpError::Ssl`] for invalid TLS material.
    pub fn with_transport(
        address: &str,
        protocol: &str,
        tls: Option<TlsMaterial>,
        mode: ConnectionMode,
        timeout: Duration,
        headers: Vec<(String, String)>,
        transport: T,
    ) -> Result<Self, HttpError> {
        let scheme = if tls.is_some() {
            "https"
        } else {
            protocol.trim_end_matches("://")
        };
        if !matches!(scheme, "http" | "https") {
            return Err(HttpError::Unsupported(format!(
                "unsupported protocol: {protocol}"
            )));
        }
        let (host, port_text) = split_address(address);
        if host.is_empty() {
            return Err(HttpError::Unsupported(format!(
                "invalid address: {address}"
            )));
        }
        let port = if port_text.is_empty() {
            if scheme == "https" {
                443
            } else {
                80
            }
        } else {
            port_text
                .parse::<u16>()
                .map_err(|_| HttpError::Unsupported(format!("invalid port: {port_text}")))?
        };
        let host_header = crate::net::format_address(&host, i64::from(port));
        let base_url = format!("{scheme}://{host_header}");
        let mut merged = vec![
            ("User-Agent".to_string(), USER_AGENT.to_string()),
            ("Accept".to_string(), "application/json".to_string()),
            ("Connection".to_string(), mode.header_value().to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ];
        for (name, value) in headers {
            if let Some(existing) = merged
                .iter_mut()
                .find(|(key, _)| key.eq_ignore_ascii_case(&name))
            {
                existing.1 = value;
            } else {
                merged.push((name, value));
            }
        }
        Ok(Self {
            base_url,
            host,
            port,
            host_header,
            secure: scheme == "https",
            mode,
            timeout,
            headers: merged,
            transport,
        })
    }

    /// Base URL (`http://host:port`).
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Effective timeout.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Connection mode.
    #[must_use]
    pub fn mode(&self) -> ConnectionMode {
        self.mode
    }

    fn build_request(
        &self,
        method: &str,
        endpoint: &str,
        params: &[(String, String)],
        body: Vec<u8>,
        extra_headers: &[(String, String)],
    ) -> HttpRequest {
        let target = format!(
            "/{}{}",
            endpoint.trim_start_matches('/'),
            query_string(params)
        );
        let mut headers = self.headers.clone();
        for (name, value) in extra_headers {
            if let Some(existing) = headers
                .iter_mut()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
            {
                existing.1 = value.clone();
            } else {
                headers.push((name.clone(), value.clone()));
            }
        }
        HttpRequest {
            method: method.to_ascii_uppercase(),
            url: format!("{}{}", self.base_url, target),
            target,
            host_header: self.host_header.clone(),
            host: self.host.clone(),
            port: self.port,
            secure: self.secure,
            headers,
            body,
        }
    }

    /// Send a request with a JSON body (`json=` in Python).
    ///
    /// # Errors
    /// Returns the classified transport or status error.
    pub fn request_json(
        &self,
        method: &str,
        endpoint: &str,
        data: Option<&serde_json::Value>,
        params: &[(String, String)],
    ) -> Result<HttpResponse, HttpError> {
        let body = match data {
            Some(value) => serde_json::to_vec(value)
                .map_err(|error| HttpError::Unsupported(format!("json encode: {error}")))?,
            None => Vec::new(),
        };
        self.execute(method, endpoint, params, body, &[])
    }

    /// Send a request with a raw body and per-request content headers.
    ///
    /// # Errors
    /// Returns the classified transport or status error.
    pub fn request_bytes(
        &self,
        method: &str,
        endpoint: &str,
        body: Vec<u8>,
        content_type: &str,
        accept: &str,
        params: &[(String, String)],
    ) -> Result<HttpResponse, HttpError> {
        self.execute(
            method,
            endpoint,
            params,
            body,
            &[
                ("Content-Type".to_string(), content_type.to_string()),
                ("Accept".to_string(), accept.to_string()),
            ],
        )
    }

    fn execute(
        &self,
        method: &str,
        endpoint: &str,
        params: &[(String, String)],
        body: Vec<u8>,
        extra_headers: &[(String, String)],
    ) -> Result<HttpResponse, HttpError> {
        let request = self.build_request(method, endpoint, params, body, extra_headers);
        let response = self.transport.execute(&request, self.timeout)?;
        Self::check_status(response)
    }

    /// Execute a streaming request and return the first complete line.
    ///
    /// # Errors
    /// Returns the classified transport or status error.
    pub fn execute_first_line(
        &self,
        method: &str,
        endpoint: &str,
        data: Option<&serde_json::Value>,
    ) -> Result<HttpResponse, HttpError> {
        let body = match data {
            Some(value) => serde_json::to_vec(value)
                .map_err(|error| HttpError::Unsupported(format!("json encode: {error}")))?,
            None => Vec::new(),
        };
        let request = self.build_request(method, endpoint, &[], body, &[]);
        let response = self.transport.execute_first_line(&request, self.timeout)?;
        Self::check_status(response)
    }

    fn check_status(response: HttpResponse) -> Result<HttpResponse, HttpError> {
        if (200..300).contains(&response.status) {
            return Ok(response);
        }
        let body_text = response.text();
        let error_message = extract_error_message(Some(&response), &body_text);
        let message = format!(
            "http response error {}, {}",
            response.status,
            if error_message.is_empty() {
                body_text
            } else {
                error_message
            }
        );
        Err(HttpError::Status(HttpStatusError {
            status_code: response.status,
            message,
        }))
    }

    /// GET returning a JSON value (`SafeHTTPSClient.get`).
    ///
    /// # Errors
    /// Returns the classified transport or status error, or a protocol error
    /// when the body is not JSON.
    pub fn get(
        &self,
        endpoint: &str,
        params: &[(String, String)],
    ) -> Result<serde_json::Value, HttpError> {
        let response = self.request_json("GET", endpoint, None, params)?;
        serde_json::from_slice(&response.body)
            .map_err(|error| HttpError::Protocol(format!("invalid json response: {error}")))
    }

    /// GET returning the raw status code (no 2xx classification).
    ///
    /// Readiness probes need the status itself (200/202/503); [`Self::get`]
    /// would turn a non-2xx response into an error.
    ///
    /// # Errors
    /// Returns transport errors only.
    pub fn get_status(&self, endpoint: &str) -> Result<u16, HttpError> {
        let request = self.build_request("GET", endpoint, &[], Vec::new(), &[]);
        let response = self.transport.execute(&request, self.timeout)?;
        Ok(response.status)
    }

    /// POST returning a JSON value (`SafeHTTPSClient.post`).
    ///
    /// # Errors
    /// Returns the classified transport or status error, or a protocol error
    /// when the body is not JSON.
    pub fn post(
        &self,
        endpoint: &str,
        data: &serde_json::Value,
    ) -> Result<serde_json::Value, HttpError> {
        let response = self.request_json("POST", endpoint, Some(data), &[])?;
        serde_json::from_slice(&response.body)
            .map_err(|error| HttpError::Protocol(format!("invalid json response: {error}")))
    }

    /// POST a MessagePack body (`post_bytes`).
    ///
    /// # Errors
    /// Returns the classified transport or status error.
    pub fn post_bytes(
        &self,
        endpoint: &str,
        body: Vec<u8>,
        content_type: &str,
        accept: &str,
    ) -> Result<HttpResponse, HttpError> {
        self.request_bytes("POST", endpoint, body, content_type, accept, &[])
    }

    /// Close the client (idempotent; sockets are per-request).
    pub fn close(&self) {}
}

impl SafeHttpsClient<StreamTransport> {
    /// Build a client with the default stream transport.
    ///
    /// # Errors
    /// Returns [`HttpError`] for an unsupported scheme/address or invalid TLS
    /// material.
    pub fn new(
        address: &str,
        protocol: &str,
        tls: Option<TlsMaterial>,
        mode: ConnectionMode,
        timeout: Duration,
    ) -> Result<Self, HttpError> {
        let transport = match &tls {
            Some(material) => StreamTransport::tls(material)?,
            None => StreamTransport::plain(),
        };
        Self::with_transport(address, protocol, tls, mode, timeout, Vec::new(), transport)
    }
}
