// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Upstream error classification and rendering.
//!
//! Ports `motor/coordinator/router/upstream_error.py` plus the error-matrix
//! branch of `motor/coordinator/router/stream_response.py` and
//! `motor/common/http/security_utils.sanitize_error_message`.
//!
//! The client-facing error shape depends on the origin:
//! `HTTPException` renders `{"detail": ...}` while engine/transport/timeout
//! failures render `{"error": {message, type, code}}`. Collapsing both into one
//! shape would mis-report a legal implementation as a divergence.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use motor_protocol::http_error;
use regex::Regex;

use crate::json::OrderedValue;

/// Upstream status codes worth retrying on another instance.
pub const RETRYABLE_UPSTREAM_STATUS_CODES: [u16; 7] = [408, 425, 429, 500, 502, 503, 504];
/// Engine headers forwarded to the client on an upstream error.
pub const FORWARDED_ERROR_HEADERS: [&str; 2] = ["content-type", "retry-after"];
/// Maximum engine body bytes quoted in the error message.
pub const ERROR_MESSAGE_PREVIEW_BYTES: usize = 1024;
/// Cancellation reason for the overall streaming deadline (`infer_timeout`).
pub const INFER_TIMEOUT: &str = "Infer timeout";

/// HTTP error returned by an inference engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamHttpError {
    /// Upstream status code.
    pub status_code: u16,
    /// Raw engine error body (possibly capped).
    pub body: Vec<u8>,
    /// Whitelisted downstream headers (`content-type`, `retry-after`), lowercased.
    pub headers: BTreeMap<String, String>,
    /// Leg phase (`prefill` / `decode` / `stream` / `non-stream`).
    pub phase: String,
    /// `body` was capped at `upstream_error_body_max_bytes`.
    pub truncated: bool,
}

impl UpstreamHttpError {
    /// Build an error from an engine response, forwarding only whitelisted headers.
    #[must_use]
    pub fn from_response<'a>(
        status_code: u16,
        headers: impl IntoIterator<Item = (&'a str, &'a str)>,
        body: Vec<u8>,
        phase: &str,
        truncated: bool,
    ) -> Self {
        let mut forwarded = BTreeMap::new();
        for (name, value) in headers {
            let lower = name.to_ascii_lowercase();
            if FORWARDED_ERROR_HEADERS.contains(&lower.as_str()) {
                forwarded.insert(lower, value.to_string());
            }
        }
        Self {
            status_code,
            body,
            headers: forwarded,
            phase: phase.to_string(),
            truncated,
        }
    }
}

impl std::fmt::Display for UpstreamHttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let preview = &self.body[..self.body.len().min(ERROR_MESSAGE_PREVIEW_BYTES)];
        let mut text = String::from_utf8_lossy(preview).trim().to_string();
        if self.body.len() > ERROR_MESSAGE_PREVIEW_BYTES {
            text.push_str("...");
        }
        if text.is_empty() {
            write!(
                formatter,
                "Upstream {} request failed with HTTP {}",
                self.phase, self.status_code
            )
        } else {
            write!(
                formatter,
                "Upstream {} request failed with HTTP {}: {}",
                self.phase, self.status_code, text
            )
        }
    }
}

impl std::error::Error for UpstreamHttpError {}

/// Connection-level transport failure (the `httpx.RequestError` family).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError {
    /// Failure class.
    pub kind: TransportKind,
    /// Error message as rendered by the client (`str(error)`).
    pub message: String,
}

/// Transport failure classes that the Python reference distinguishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportKind {
    /// Connection refused / DNS failure.
    ConnectError,
    /// Connect timeout.
    ConnectTimeout,
    /// Pool exhausted.
    PoolTimeout,
    /// Read failure.
    ReadError,
    /// Read timeout.
    ReadTimeout,
    /// Bad framing.
    RemoteProtocolError,
    /// Write failure.
    WriteError,
    /// Write timeout.
    WriteTimeout,
    /// Unsupported protocol (never retryable).
    UnsupportedProtocol,
    /// Any other engine-side failure name.
    Other(String),
}

impl TransportKind {
    /// Python class name (`type(error).__name__`).
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::ConnectError => "ConnectError",
            Self::ConnectTimeout => "ConnectTimeout",
            Self::PoolTimeout => "PoolTimeout",
            Self::ReadError => "ReadError",
            Self::ReadTimeout => "ReadTimeout",
            Self::RemoteProtocolError => "RemoteProtocolError",
            Self::WriteError => "WriteError",
            Self::WriteTimeout => "WriteTimeout",
            Self::UnsupportedProtocol => "UnsupportedProtocol",
            Self::Other(name) => name,
        }
    }

    /// Whether this is a timeout-class failure (maps to 504).
    #[must_use]
    pub fn is_timeout(&self) -> bool {
        matches!(
            self,
            Self::ConnectTimeout | Self::PoolTimeout | Self::ReadTimeout | Self::WriteTimeout
        )
    }

    /// Whether the failure is transient and worth retrying on another instance.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::ConnectError
                | Self::ConnectTimeout
                | Self::PoolTimeout
                | Self::ReadError
                | Self::ReadTimeout
                | Self::RemoteProtocolError
                | Self::WriteError
                | Self::WriteTimeout
        )
    }
}

/// FastAPI-style `HTTPException`.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpException {
    /// Status code.
    pub status_code: u16,
    /// JSON-serialisable `detail`.
    pub detail: OrderedValue,
    /// Response headers.
    pub headers: BTreeMap<String, String>,
}

impl HttpException {
    /// Build an exception with a string detail and no headers.
    #[must_use]
    pub fn new(status_code: u16, detail: impl Into<String>) -> Self {
        Self {
            status_code,
            detail: detail.into().into(),
            headers: BTreeMap::new(),
        }
    }
}

/// One router-side error, covering every branch of the Python matrix.
#[derive(Debug, Clone, PartialEq)]
pub enum RouterError {
    /// Engine HTTP error.
    Upstream(UpstreamHttpError),
    /// Connection-level transport failure.
    Transport(TransportError),
    /// FastAPI `HTTPException`.
    Http(HttpException),
    /// `TimeoutError` (the streaming deadline).
    Timeout(String),
    /// `RequestCancelledError { reason }`.
    Cancelled(String),
    /// `httpx.HTTPStatusError` (carries the upstream response status).
    HttpStatus {
        /// Upstream status code.
        status_code: u16,
        /// Error message.
        message: String,
    },
    /// Any other exception; `type_name` is the Python class name.
    Other {
        /// Python class name.
        type_name: String,
        /// Error message.
        message: String,
    },
}

impl RouterError {
    /// `str(error)` as the Python reference renders it.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Upstream(error) => error.to_string(),
            Self::Transport(error) => error.message.clone(),
            Self::Http(error) => match error.detail.as_str() {
                Some(detail) => detail.to_string(),
                None => error.detail.to_compact_string(),
            },
            Self::Timeout(message) => message.clone(),
            Self::Cancelled(reason) => format!("Request cancelled because of {reason}"),
            Self::HttpStatus { message, .. } => message.clone(),
            Self::Other { message, .. } => message.clone(),
        }
    }

    /// `type(error).__name__`.
    #[must_use]
    pub fn type_name(&self) -> &str {
        match self {
            Self::Upstream(_) => "UpstreamHTTPError",
            Self::Transport(error) => error.kind.name(),
            Self::Http(_) => "HTTPException",
            Self::Timeout(_) => "TimeoutError",
            Self::Cancelled(_) => "RequestCancelledError",
            Self::HttpStatus { .. } => "HTTPStatusError",
            Self::Other { type_name, .. } => type_name,
        }
    }

    /// Cancellation with the overall streaming deadline reason.
    #[must_use]
    pub fn is_infer_timeout(&self) -> bool {
        matches!(self, Self::Cancelled(reason) if reason == INFER_TIMEOUT)
    }
}

/// Rendered HTTP response: status, headers and body bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedResponse {
    /// HTTP status code.
    pub status_code: u16,
    /// Response headers.
    pub headers: BTreeMap<String, String>,
    /// Raw body bytes.
    pub body: Vec<u8>,
}

/// An instance-side fault that should count toward the circuit breaker.
///
/// HTTP 4xx errors are client errors and must not penalize the instance; 5xx
/// errors and connection-level failures indicate instance health issues.
#[must_use]
pub fn is_cb_reportable_failure(error: &RouterError) -> bool {
    match error {
        RouterError::Upstream(error) => error.status_code >= 500,
        RouterError::Http(_) => false,
        _ => true,
    }
}

/// Whether the error is transient and worth retrying on another instance.
#[must_use]
pub fn is_retryable_upstream_error(error: &RouterError) -> bool {
    match error {
        RouterError::Upstream(error) => {
            RETRYABLE_UPSTREAM_STATUS_CODES.contains(&error.status_code)
        }
        RouterError::Cancelled(_) => false,
        RouterError::Transport(error) => error.kind.is_transient(),
        _ => false,
    }
}

fn json_error(status_code: u16, message: &str, type_name: &str) -> RenderedResponse {
    RenderedResponse {
        status_code,
        headers: BTreeMap::new(),
        body: http_error::error_body(message, type_name, i64::from(status_code)),
    }
}

/// `HTTPException` body. String details keep FastAPI's exact `{"detail": "..."}`
/// bytes; structured (422) details go through the additive value generator.
fn http_exception_body(detail: &OrderedValue) -> Vec<u8> {
    if let Some(text) = detail.as_str() {
        return http_error::detail_body(text);
    }
    let value = serde_json::to_value(detail).expect("ordered JSON is a serde_json value");
    http_error::detail_body_value(&value)
}

/// Render an engine HTTP error, forwarding the body verbatim when complete.
///
/// A truncated body may be cut mid-JSON, so it falls back to a self-contained
/// JSON envelope that still preserves the upstream status code.
#[must_use]
pub fn render_upstream_error(error: &UpstreamHttpError) -> RenderedResponse {
    if !error.body.is_empty() && !error.truncated {
        return RenderedResponse {
            status_code: error.status_code,
            headers: error.headers.clone(),
            body: error.body.clone(),
        };
    }
    json_error(error.status_code, &error.to_string(), "upstream_http_error")
}

/// Render a transport error: 504 for timeouts, 502 otherwise.
#[must_use]
pub fn render_transport_error(error: &TransportError) -> RenderedResponse {
    let status_code = if error.kind.is_timeout() { 504 } else { 502 };
    json_error(status_code, &error.message, error.kind.name())
}

/// Render the pre-commit (HTTP status) error response.
///
/// The order of the branches is intentional: engine-specific errors are matched
/// before the generic `HTTPException` / `Exception` fallbacks so an upstream
/// failure keeps its own status and body instead of collapsing into a generic
/// 500.
#[must_use]
pub fn render_precommit_error(error: &RouterError) -> RenderedResponse {
    match error {
        RouterError::Upstream(upstream) => render_upstream_error(upstream),
        RouterError::Transport(transport) => render_transport_error(transport),
        RouterError::Http(exception) => RenderedResponse {
            status_code: exception.status_code,
            headers: exception.headers.clone(),
            body: http_exception_body(&exception.detail),
        },
        RouterError::Timeout(message) => {
            json_error(504, &sanitize_error_message(message), "TimeoutError")
        }
        RouterError::Cancelled(_) if error.is_infer_timeout() => json_error(
            504,
            &sanitize_error_message(&error.message()),
            "TimeoutError",
        ),
        other => json_error(
            500,
            &sanitize_error_message(&other.message()),
            other.type_name(),
        ),
    }
}

/// Render the post-commit SSE error chunk (`data: {...}\n\n`).
#[must_use]
pub fn render_committed_error_chunk(error: &RouterError) -> Vec<u8> {
    if let RouterError::Upstream(upstream) = error {
        if !upstream.body.is_empty() {
            if let Ok(payload) = OrderedValue::from_slice(&upstream.body) {
                let mut chunk = b"data: ".to_vec();
                chunk.extend_from_slice(payload.to_compact_string().as_bytes());
                chunk.extend_from_slice(b"\n\n");
                return chunk;
            }
        }
    }
    let status_code = committed_status_code(error);
    let payload = http_error::error_body(
        &sanitize_error_message(&error.message()),
        error.type_name(),
        i64::from(status_code),
    );
    let mut chunk = b"data: ".to_vec();
    chunk.extend_from_slice(&payload);
    chunk.extend_from_slice(
        b"

",
    );
    chunk
}

fn committed_status_code(error: &RouterError) -> u16 {
    match error {
        RouterError::Upstream(upstream) => upstream.status_code,
        RouterError::Transport(transport) => {
            if transport.kind.is_timeout() {
                504
            } else {
                502
            }
        }
        RouterError::Timeout(_) => 504,
        RouterError::Cancelled(_) if error.is_infer_timeout() => 504,
        RouterError::Http(exception) => exception.status_code,
        RouterError::HttpStatus { status_code, .. } => *status_code,
        _ => 500,
    }
}

fn path_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r"[A-Za-z]:\\[^\s]+|/[^\s]+").expect("valid regex"))
}

fn file_location_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r#"File "[^"]+", line \d+"#).expect("valid regex"))
}

fn callable_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r"in <[^>]+>").expect("valid regex"))
}

fn traceback_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"(?s)Traceback \(most recent call last\):.*").expect("valid regex")
    })
}

/// Strip sensitive internals from an error message before it reaches a client.
#[must_use]
pub fn sanitize_error_message(message: &str) -> String {
    let message = path_regex()
        .replace_all(message, "[FILE_PATH]")
        .into_owned();
    let message = file_location_regex()
        .replace_all(&message, "[FILE_LOCATION]")
        .into_owned();
    let message = callable_regex().replace_all(&message, "").into_owned();
    let mut message = traceback_regex().replace_all(&message, "").into_owned();
    if message.trim().is_empty() {
        return "An internal error occurred".to_string();
    }
    if message.chars().count() > 200 {
        let truncated: String = message.chars().take(200).collect();
        message = format!("{truncated}...");
    }
    message
}
