// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! HTTP client for the vLLM Render sidecar.
//!
//! Ports `motor/coordinator/render/vllm_render_client.py`. Transport and clock
//! are injectable so the status matrix and the 5 s circuit breaker are tested
//! without a live sidecar; the byte-visible behaviour (error messages, detail
//! envelopes, circuit transitions) is unchanged.

use std::cell::Cell;
use std::time::Duration;

use crate::json::OrderedValue;
use crate::render::api_spec::get_render_api_spec;
use crate::render::models::{
    parse_prompt_token_ids, DerenderedStreamChunk, TokenizedRequest, TokenizerSource,
};

/// Status codes that mean "Render cannot process this API/payload".
pub const UNSUPPORTED_STATUS_CODES: [u16; 4] = [404, 405, 415, 501];
/// Client-side statuses whose JSON envelope is forwarded to the client.
pub const REQUEST_ERROR_STATUS_CODES: [u16; 2] = [400, 422];
/// How long a failed Render endpoint is skipped before one probe is allowed.
pub const CIRCUIT_COOLDOWN_MILLIS: u64 = 5_000;

/// Render operation failure.
#[derive(Debug, Clone, PartialEq)]
pub enum RenderClientError {
    /// Endpoint unreachable or transient failure.
    Unavailable(String),
    /// Request exceeded the configured timeout.
    Timeout(String),
    /// Render cannot process the API or payload.
    Unsupported(String),
    /// Render rejected an invalid client request.
    Request {
        /// Operation name shown in the message (`Render`, `Derender`, ...).
        operation: String,
        /// Status code returned by Render.
        status_code: u16,
        /// Parsed error envelope forwarded as `HTTPException.detail`.
        detail: OrderedValue,
        /// `str(error)` of the reference exception.
        message: String,
    },
    /// Render returned a response that cannot become a typed value.
    InvalidResponse(String),
}

impl RenderClientError {
    /// Build a `RenderRequestError`.
    #[must_use]
    pub fn request(operation: &str, status_code: u16, detail: OrderedValue) -> Self {
        Self::Request {
            operation: operation.to_string(),
            status_code,
            detail,
            message: format!("{operation} returned HTTP {status_code}"),
        }
    }

    /// `HTTPException.detail` for a rejected request.
    #[must_use]
    pub fn detail(&self) -> Option<&OrderedValue> {
        match self {
            Self::Request { detail, .. } => Some(detail),
            _ => None,
        }
    }

    /// Render status code for a rejected request.
    #[must_use]
    pub fn status_code(&self) -> Option<u16> {
        match self {
            Self::Request { status_code, .. } => Some(*status_code),
            _ => None,
        }
    }

    /// Whether this is a rejected-request (400/422) failure.
    #[must_use]
    pub fn is_request_error(&self) -> bool {
        matches!(self, Self::Request { .. })
    }

    /// Whether this is a timeout.
    #[must_use]
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout(_))
    }

    /// Whether this is an explicit "unsupported API/payload" failure.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }
}

impl std::fmt::Display for RenderClientError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(message)
            | Self::Timeout(message)
            | Self::Unsupported(message)
            | Self::InvalidResponse(message) => formatter.write_str(message),
            Self::Request { message, .. } => formatter.write_str(message),
        }
    }
}

impl std::error::Error for RenderClientError {}

/// One HTTP response as returned by a [`RenderTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderHttpResponse {
    /// Status code.
    pub status: u16,
    /// Response body bytes.
    pub body: Vec<u8>,
}

impl RenderHttpResponse {
    /// Whether the status is 2xx.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Body decoded as UTF-8 (lossy), matching `response.text`.
    #[must_use]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Transport-level failure (`httpx.TimeoutException` / `httpx.RequestError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderTransportError {
    /// The request exceeded the timeout.
    Timeout,
    /// Any other request error; carries the exception type name.
    Request {
        /// Exception class name (`ConnectError`, ...).
        type_name: String,
    },
}

/// HTTP transport used by [`VllmRenderClient`].
pub trait RenderTransport {
    /// `GET path`.
    fn get(
        &self,
        path: &str,
        timeout: Duration,
    ) -> Result<RenderHttpResponse, RenderTransportError>;

    /// `POST path` with a JSON body.
    fn post_json(
        &self,
        path: &str,
        body: &OrderedValue,
        timeout: Duration,
    ) -> Result<RenderHttpResponse, RenderTransportError>;
}

/// Monotonic clock used by the circuit breaker.
pub trait Clock {
    /// Milliseconds since an arbitrary fixed origin.
    fn now_millis(&self) -> u64;
}

/// Wall clock backed by [`std::time::Instant`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_millis(&self) -> u64 {
        // The process start is an arbitrary but monotonic origin.
        use std::sync::OnceLock;
        use std::time::Instant;
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        let origin = ORIGIN.get_or_init(Instant::now);
        u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// Render operations consumed by tokenization, streaming and response assembly.
pub trait RenderPort {
    /// Tokenize one prompt payload through Render.
    fn render(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<Vec<TokenizedRequest>, RenderClientError>;

    /// Build one non-streaming Derender response.
    fn derender(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<OrderedValue, RenderClientError>;

    /// Derender one in-flight Generate stream chunk.
    fn derender_stream_chunk(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<DerenderedStreamChunk, RenderClientError>;

    /// Probe the sidecar health endpoint.
    fn health(&self) -> bool;
}

/// vLLM Render sidecar client with a process-local circuit breaker.
#[derive(Debug)]
pub struct VllmRenderClient<T, C = SystemClock> {
    transport: T,
    clock: C,
    timeout: Duration,
    circuit_open_until: Cell<u64>,
    circuit_probe_in_flight: Cell<bool>,
}

impl<T: RenderTransport> VllmRenderClient<T, SystemClock> {
    /// Build a client that uses the system monotonic clock.
    #[must_use]
    pub fn new(transport: T, timeout_millis: i64) -> Self {
        Self::with_clock(transport, SystemClock, timeout_millis)
    }
}

impl<T: RenderTransport, C: Clock> VllmRenderClient<T, C> {
    /// Build a client with explicit clock and timeout.
    #[must_use]
    pub fn with_clock(transport: T, clock: C, timeout_millis: i64) -> Self {
        Self {
            transport,
            clock,
            timeout: Duration::from_millis(u64::try_from(timeout_millis).unwrap_or(0)),
            circuit_open_until: Cell::new(0),
            circuit_probe_in_flight: Cell::new(false),
        }
    }

    /// Whether the circuit is open at the current clock instant.
    #[must_use]
    pub fn is_circuit_open(&self) -> bool {
        let open_until = self.circuit_open_until.get();
        open_until > 0 && self.clock.now_millis() < open_until
    }

    /// Whether a probe request is currently in flight.
    #[must_use]
    pub fn is_circuit_probe_in_flight(&self) -> bool {
        self.circuit_probe_in_flight.get()
    }

    /// Probe `/health`, closing the circuit on success.
    pub fn health(&self) -> bool {
        match self.transport.get("/health", self.timeout) {
            Ok(response) if response.is_success() => {
                self.close_circuit();
                true
            }
            _ => {
                self.open_circuit();
                false
            }
        }
    }

    /// Tokenize a request through `/{api}/render`.
    ///
    /// # Errors
    ///
    /// Returns [`RenderClientError`] for transport failures, status mapping,
    /// non-object items, missing `sampling_params` or invalid token ids.
    pub fn render(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<Vec<TokenizedRequest>, RenderClientError> {
        let Some(spec) = get_render_api_spec(api) else {
            return Err(RenderClientError::Unsupported(format!(
                "unsupported Render API: {api}"
            )));
        };
        let payload = self.post_json(&spec.render_path(), request, "Render")?;
        let render_items: Vec<&OrderedValue> = match &payload {
            OrderedValue::Array(items) => items.iter().collect(),
            other => vec![other],
        };
        if render_items.is_empty() {
            self.open_circuit();
            return Err(RenderClientError::InvalidResponse(
                "Render response must not be empty".to_string(),
            ));
        }
        let mut results = Vec::with_capacity(render_items.len());
        for item in render_items {
            if item.as_object().is_none() {
                self.open_circuit();
                return Err(RenderClientError::InvalidResponse(
                    "Render response contains invalid GenerateRequest items".to_string(),
                ));
            }
            if item
                .get("sampling_params")
                .and_then(OrderedValue::as_object)
                .is_none()
            {
                self.open_circuit();
                return Err(RenderClientError::InvalidResponse(
                    "Render response contains invalid GenerateRequest items".to_string(),
                ));
            }
            let token_ids = match parse_prompt_token_ids(item.get("token_ids")) {
                Ok(token_ids) => token_ids,
                Err(_) => {
                    self.open_circuit();
                    return Err(RenderClientError::InvalidResponse(
                        "Render response contains invalid GenerateRequest items".to_string(),
                    ));
                }
            };
            let metadata = OrderedValue::Object(
                item.as_object()
                    .map(|entries| {
                        entries
                            .iter()
                            .filter(|(key, _)| key != "token_ids")
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
            );
            results.push(
                TokenizedRequest::new(token_ids, None, TokenizerSource::Render, metadata).map_err(
                    |_| {
                        RenderClientError::InvalidResponse(
                            "Render response contains invalid GenerateRequest items".to_string(),
                        )
                    },
                )?,
            );
        }
        Ok(results)
    }

    /// Derender a non-streaming response through `/{api}/derender`.
    ///
    /// # Errors
    ///
    /// Returns [`RenderClientError`] for transport failures or a payload that
    /// is not an object with a `choices` array.
    pub fn derender(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<OrderedValue, RenderClientError> {
        let Some(spec) = get_render_api_spec(api) else {
            return Err(RenderClientError::Unsupported(format!(
                "unsupported Derender API: {api}"
            )));
        };
        let payload = self.post_json(&spec.derender_path(), request, "Derender")?;
        if payload.as_object().is_none()
            || payload
                .get("choices")
                .and_then(OrderedValue::as_array)
                .is_none()
        {
            self.open_circuit();
            return Err(RenderClientError::InvalidResponse(
                "Derender response contains invalid choices".to_string(),
            ));
        }
        Ok(payload)
    }

    /// Derender one streaming chunk through `/{api}/derender`.
    ///
    /// # Errors
    ///
    /// Returns [`RenderClientError`] when the transport fails (which opens the
    /// circuit) or the payload is not a valid `DerenderedStreamChunk`.
    pub fn derender_stream_chunk(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<DerenderedStreamChunk, RenderClientError> {
        let Some(spec) = get_render_api_spec(api) else {
            return Err(RenderClientError::Unsupported(format!(
                "unsupported Derender API: {api}"
            )));
        };
        let payload = match self.post_json_unchecked(
            &spec.derender_path(),
            request,
            "Streaming Derender",
            false,
        ) {
            Ok(payload) => payload,
            Err(error @ (RenderClientError::Unavailable(_) | RenderClientError::Timeout(_))) => {
                self.open_circuit();
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        DerenderedStreamChunk::from_value(&payload).map_err(|_| {
            RenderClientError::InvalidResponse("Streaming Derender response is invalid".to_string())
        })
    }

    fn post_json(
        &self,
        path: &str,
        request: &OrderedValue,
        operation: &str,
    ) -> Result<OrderedValue, RenderClientError> {
        let circuit_probe = self.enter_circuit(operation)?;
        let result = self.post_json_unchecked(path, request, operation, true);
        if circuit_probe {
            self.circuit_probe_in_flight.set(false);
        }
        result
    }

    fn post_json_unchecked(
        &self,
        path: &str,
        request: &OrderedValue,
        operation: &str,
        update_circuit: bool,
    ) -> Result<OrderedValue, RenderClientError> {
        let response = match self.transport.post_json(path, request, self.timeout) {
            Ok(response) => response,
            Err(RenderTransportError::Timeout) => {
                if update_circuit {
                    self.open_circuit();
                }
                return Err(RenderClientError::Timeout(format!(
                    "{operation} request timed out"
                )));
            }
            Err(RenderTransportError::Request { type_name }) => {
                if update_circuit {
                    self.open_circuit();
                }
                return Err(RenderClientError::Unavailable(format!(
                    "{operation} request failed: {type_name}"
                )));
            }
        };

        if !response.is_success() {
            let (detail, structured_error) = parse_error_response(&response);
            if REQUEST_ERROR_STATUS_CODES.contains(&response.status)
                || (response.status == 404 && structured_error)
            {
                return Err(RenderClientError::request(
                    operation,
                    response.status,
                    detail,
                ));
            }
            let message = format!(
                "{operation} returned HTTP {}: {}",
                response.status,
                response.text()
            );
            if update_circuit && response.status >= 500 {
                self.open_circuit();
            }
            return if UNSUPPORTED_STATUS_CODES.contains(&response.status) {
                Err(RenderClientError::Unsupported(message))
            } else {
                Err(RenderClientError::Unavailable(message))
            };
        }

        let payload = match OrderedValue::from_slice(&response.body) {
            Ok(payload) => payload,
            Err(_) => {
                if update_circuit {
                    self.open_circuit();
                }
                return Err(RenderClientError::InvalidResponse(format!(
                    "{operation} response is not valid JSON"
                )));
            }
        };
        if payload.as_object().is_none() && payload.as_array().is_none() {
            if update_circuit {
                self.open_circuit();
            }
            return Err(RenderClientError::InvalidResponse(format!(
                "{operation} response must be a JSON object or array"
            )));
        }
        if update_circuit {
            self.close_circuit();
        }
        Ok(payload)
    }

    fn enter_circuit(&self, operation: &str) -> Result<bool, RenderClientError> {
        let open_until = self.circuit_open_until.get();
        if open_until == 0 {
            return Ok(false);
        }
        if self.clock.now_millis() < open_until || self.circuit_probe_in_flight.get() {
            return Err(RenderClientError::Unavailable(format!(
                "{operation} skipped while Render circuit is open"
            )));
        }
        self.circuit_probe_in_flight.set(true);
        Ok(true)
    }

    fn open_circuit(&self) {
        self.circuit_open_until
            .set(self.clock.now_millis() + CIRCUIT_COOLDOWN_MILLIS);
    }

    fn close_circuit(&self) {
        self.circuit_open_until.set(0);
    }
}

impl<T: RenderTransport, C: Clock> RenderPort for VllmRenderClient<T, C> {
    fn render(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<Vec<TokenizedRequest>, RenderClientError> {
        Self::render(self, api, request)
    }

    fn derender(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<OrderedValue, RenderClientError> {
        Self::derender(self, api, request)
    }

    fn derender_stream_chunk(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<DerenderedStreamChunk, RenderClientError> {
        Self::derender_stream_chunk(self, api, request)
    }

    fn health(&self) -> bool {
        Self::health(self)
    }
}

/// Parse an error body into `(detail, structured)`.
///
/// `structured` is true only when the body is an object with an `error`
/// object; that distinction decides whether a 404 is a request error.
fn parse_error_response(response: &RenderHttpResponse) -> (OrderedValue, bool) {
    let Ok(payload) = OrderedValue::from_slice(&response.body) else {
        return (OrderedValue::String(response.text()), false);
    };
    if payload.as_object().is_none() {
        return (payload, false);
    }
    if let Some(error) = payload
        .get("error")
        .filter(|value| value.as_object().is_some())
    {
        return (error.clone(), true);
    }
    (
        payload
            .get("detail")
            .cloned()
            .unwrap_or_else(|| payload.clone()),
        false,
    )
}
