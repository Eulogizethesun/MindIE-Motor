// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Native-engine HTTP transport for the inference role.
//!
//! The Python worker forwards through `HTTPClientPool`; here the engine leg is
//! one request on a [`motor_rt::http::StreamTransport`]. Non-2xx responses are
//! **not** an error at this layer: the router error matrix needs the upstream
//! status, headers and body verbatim (`upstream_error.render_upstream_error`).

use std::sync::Arc;
use std::time::Duration;

use motor_rt::http::{HttpError, HttpRequest, HttpTransport, StreamTransport};
use motor_rt::net::{format_address, split_address};

/// One engine response, including non-2xx ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineResponse {
    /// Upstream status code.
    pub status: u16,
    /// Upstream headers in wire order.
    pub headers: Vec<(String, String)>,
    /// Upstream body bytes.
    pub body: Vec<u8>,
}

/// One engine response whose body is read incrementally.
pub struct EngineStream {
    /// Upstream status code.
    pub status: u16,
    /// Upstream headers in wire order.
    pub headers: Vec<(String, String)>,
    /// De-framed upstream body.
    pub body: Box<dyn std::io::Read + Send>,
}

/// Connection-level failure (the `httpx.RequestError` family).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineTransportError {
    /// Read/connect timeout; renders as HTTP 504.
    Timeout(String),
    /// Connect/DNS/TLS failure; renders as HTTP 502.
    Connect(String),
    /// Malformed response; renders as HTTP 502.
    Protocol(String),
}

impl EngineTransportError {
    /// Error text as rendered by the client.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Timeout(message) | Self::Connect(message) | Self::Protocol(message) => message,
        }
    }
}

/// Engine leg sender.
pub trait EngineTransport: Send + Sync {
    /// POST a JSON body to `address` (`host:port`) at `api` (leading `/` optional).
    ///
    /// # Errors
    ///
    /// Returns the classified connection-level failure.
    fn post(
        &self,
        address: &str,
        api: &str,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<EngineResponse, EngineTransportError>;

    /// POST and return status/headers plus an incremental body stream.
    ///
    /// The response head is complete before this returns, so a non-2xx status
    /// can still be rendered through the JSON error matrix. The default
    /// implementation buffers through [`Self::post`], which keeps transports
    /// that do not stream (test doubles) working unchanged.
    ///
    /// # Errors
    ///
    /// Returns the classified connection-level failure.
    fn post_stream(
        &self,
        address: &str,
        api: &str,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<EngineStream, EngineTransportError> {
        let response = self.post(address, api, body, timeout)?;
        Ok(EngineStream {
            status: response.status,
            headers: response.headers,
            body: Box::new(std::io::Cursor::new(response.body)),
        })
    }
}

/// Plain-HTTP engine transport (the reference uses plain HTTP to engines).
#[derive(Clone)]
pub struct HttpEngineTransport {
    transport: Arc<StreamTransport>,
}

impl Default for HttpEngineTransport {
    fn default() -> Self {
        Self {
            transport: Arc::new(StreamTransport::plain()),
        }
    }
}

impl HttpEngineTransport {
    /// Transport over a caller-supplied implementation (TLS in tests, etc.).
    #[must_use]
    pub fn with_transport(transport: StreamTransport) -> Self {
        Self {
            transport: Arc::new(transport),
        }
    }

    fn build_request(
        address: &str,
        api: &str,
        body: Vec<u8>,
    ) -> Result<HttpRequest, EngineTransportError> {
        let (host, port_text) = split_address(address);
        if host.is_empty() {
            return Err(EngineTransportError::Connect(format!(
                "invalid engine address: {address}"
            )));
        }
        let port = if port_text.is_empty() {
            80
        } else {
            port_text.parse::<u16>().map_err(|_| {
                EngineTransportError::Connect(format!("invalid engine port: {port_text}"))
            })?
        };
        let host_header = format_address(&host, port);
        let target = format!("/{}", api.trim_start_matches('/'));
        Ok(HttpRequest {
            method: "POST".to_string(),
            url: format!("http://{host_header}{target}"),
            target,
            host_header,
            host,
            port,
            secure: false,
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Accept".to_string(), "application/json".to_string()),
                ("Connection".to_string(), "close".to_string()),
            ],
            body,
        })
    }
}

impl EngineTransport for HttpEngineTransport {
    fn post(
        &self,
        address: &str,
        api: &str,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<EngineResponse, EngineTransportError> {
        let request = Self::build_request(address, api, body)?;
        match self.transport.execute(&request, timeout) {
            Ok(response) => Ok(EngineResponse {
                status: response.status,
                headers: response.headers,
                body: response.body,
            }),
            Err(error) => Err(classify(error)),
        }
    }

    fn post_stream(
        &self,
        address: &str,
        api: &str,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<EngineStream, EngineTransportError> {
        let request = Self::build_request(address, api, body)?;
        match self.transport.execute_stream(&request, timeout) {
            Ok(response) => Ok(EngineStream {
                status: response.status,
                headers: response.headers,
                body: response.body,
            }),
            Err(error) => Err(classify(error)),
        }
    }
}

fn classify(error: HttpError) -> EngineTransportError {
    match error {
        HttpError::Send(message) => {
            let lowered = message.to_ascii_lowercase();
            if lowered.contains("timed out") || lowered.contains("timeout") {
                EngineTransportError::Timeout(message)
            } else {
                EngineTransportError::Connect(message)
            }
        }
        HttpError::Protocol(message) => EngineTransportError::Protocol(message),
        HttpError::Ssl(message) => {
            EngineTransportError::Connect(format!("SSL verify failed: {message}"))
        }
        HttpError::Status(error) => {
            EngineTransportError::Connect(format!("http response error {}", error.status_code))
        }
        HttpError::Unsupported(message) => {
            EngineTransportError::Connect(format!("unsupported transport: {message}"))
        }
    }
}
