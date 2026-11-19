// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-api-client` — transport and encoding only (PLAN.md p4 batch B).
//!
//! Owned surfaces:
//!
//! * [`ConductorClient`] — kv-conductor `/query` (MessagePack or JSON),
//!   `/register`, `/instances/refresh` and `/precision/alarm_cleared`;
//! * [`ControllerClient`] — controller health/readiness subset;
//! * [`EngineFtClient`] — vLLM `/v1/fault_tolerance/status` and `/apply`,
//!   including the 404 "unsupported API" classification and the expected 202
//!   acknowledgement.
//!
//! The crate never defines or re-exports component DTOs: payloads are
//! `serde_json::Value` or MessagePack maps produced by [`motor-protocol`].
//! Requests go through [`motor_rt::http::SafeHttpsClient`]; the transport is
//! opened per request (`Connection: close`) exactly like the Python short
//! mode used by these clients.

#![forbid(unsafe_code)]

/// Minimal Kubernetes pod discovery + watch transport adapter (p9 fix-up).
pub mod k8s;

use std::fmt;
use std::time::Duration;

use motor_protocol::conductor_query::{encode_query, ConductorQuery};
use motor_protocol::msg::{decode_msgvalue, MsgValue};
use motor_rt::http::{
    HttpError, HttpStatusError, HttpTransport, SafeHttpsClient, StreamTransport, DEFAULT_TIMEOUT,
};
use motor_rt::tls::TlsMaterial;
use serde_json::Value;

/// MessagePack content type.
pub const MSGPACK_CONTENT_TYPE: &str = "application/msgpack";
/// Engine FT status path.
pub const FT_STATUS_PATH: &str = "/v1/fault_tolerance/status";
/// Engine FT apply path.
pub const FT_APPLY_PATH: &str = "/v1/fault_tolerance/apply";
/// Engine FT timeout (seconds).
pub const ENGINE_FT_TIMEOUT: Duration = Duration::from_secs(5);
/// Default tenant id used by the conductor query.
pub const DEFAULT_TENANT_ID: &str = "default";

/// API failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// HTTP transport failure (including TLS).
    Http(HttpError),
    /// Non-2xx response.
    Status(HttpStatusError),
    /// The response body could not be decoded into the expected shape.
    Payload(String),
    /// An argument was rejected before the request.
    InvalidArgument(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(error) => write!(formatter, "{error}"),
            Self::Status(error) => formatter.write_str(&error.message),
            Self::Payload(detail) | Self::InvalidArgument(detail) => formatter.write_str(detail),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<HttpError> for ApiError {
    fn from(error: HttpError) -> Self {
        match error {
            HttpError::Status(status) => Self::Status(status),
            other => Self::Http(other),
        }
    }
}

/// The engine image does not implement the optional FT API (HTTP 404).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineFtEndpointUnsupported {
    /// Engine id.
    pub engine_id: i64,
}

impl fmt::Display for EngineFtEndpointUnsupported {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "engine {} does not implement the FT status API (HTTP 404)",
            self.engine_id
        )
    }
}

impl std::error::Error for EngineFtEndpointUnsupported {}

/// HTTP exchange reused by all clients (generic over the transport for tests).
pub struct ApiTransport<T: HttpTransport = StreamTransport> {
    client: SafeHttpsClient<T>,
}

impl<T: HttpTransport> ApiTransport<T> {
    /// Wrap a client.
    #[must_use]
    pub fn new(client: SafeHttpsClient<T>) -> Self {
        Self { client }
    }

    /// Base URL.
    #[must_use]
    pub fn base_url(&self) -> &str {
        self.client.base_url()
    }

    /// GET a JSON document.
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport, status or decode failure.
    pub fn get_json(&self, endpoint: &str, params: &[(String, String)]) -> Result<Value, ApiError> {
        self.client.get(endpoint, params).map_err(ApiError::from)
    }

    /// POST a JSON document and decode the response as JSON.
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport, status or decode failure.
    pub fn post_json(&self, endpoint: &str, body: &Value) -> Result<Value, ApiError> {
        self.client.post(endpoint, body).map_err(ApiError::from)
    }

    /// POST raw bytes and return the raw response.
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport or status failure.
    pub fn post_bytes(
        &self,
        endpoint: &str,
        body: Vec<u8>,
        content_type: &str,
        accept: &str,
    ) -> Result<motor_rt::http::HttpResponse, ApiError> {
        self.client
            .post_bytes(endpoint, body, content_type, accept)
            .map_err(ApiError::from)
    }
}

impl ApiTransport<StreamTransport> {
    /// Build a plain/HTTPS transport for `address` (`host:port`).
    ///
    /// # Errors
    /// Returns [`ApiError`] for an invalid address or TLS material.
    pub fn for_address(
        address: &str,
        tls: Option<TlsMaterial>,
        timeout: Duration,
    ) -> Result<Self, ApiError> {
        let client = SafeHttpsClient::new(
            address,
            "http",
            tls,
            motor_rt::http::ConnectionMode::Short,
            timeout,
        )
        .map_err(ApiError::from)?;
        Ok(Self::new(client))
    }
}

fn msgvalue_to_json(value: &MsgValue) -> Value {
    match value {
        MsgValue::Nil => Value::Null,
        MsgValue::Bool(flag) => Value::Bool(*flag),
        MsgValue::Int(number) => Value::from(*number),
        MsgValue::UInt(number) => Value::from(*number),
        MsgValue::F64(number) => serde_json::Number::from_f64(*number)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        MsgValue::Str(text) => Value::String(text.clone()),
        MsgValue::Bin(bytes) => Value::String(hex_encode(bytes)),
        MsgValue::Array(items) => Value::Array(items.iter().map(msgvalue_to_json).collect()),
        MsgValue::Map(entries) => {
            let mut object = serde_json::Map::new();
            for (key, value) in entries {
                object.insert(key.clone(), msgvalue_to_json(value));
            }
            Value::Object(object)
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// kv-conductor `/query` result.
#[derive(Debug, Clone, PartialEq)]
pub struct ConductorQueryResult {
    /// Tenant → instance → payload map.
    pub payload: Value,
    /// Content type the server used (`application/msgpack` or JSON).
    pub content_type: String,
}

/// kv-conductor client (`ConductorApiClient` subset).
pub struct ConductorClient<T: HttpTransport = StreamTransport> {
    transport: ApiTransport<T>,
}

impl<T: HttpTransport> ConductorClient<T> {
    /// Wrap a transport.
    #[must_use]
    pub fn new(transport: ApiTransport<T>) -> Self {
        Self { transport }
    }

    /// Base URL.
    #[must_use]
    pub fn base_url(&self) -> &str {
        self.transport.base_url()
    }

    /// `POST /query` with a MessagePack body.
    ///
    /// The response is decoded according to its `Content-Type`: MessagePack
    /// bodies go through `decode_msgvalue`, everything else is parsed as JSON.
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport, status or decode failure.
    pub fn query(
        &self,
        model: &str,
        block_size: u64,
        token_ids: &[i64],
        tenant_id: Option<&str>,
    ) -> Result<ConductorQueryResult, ApiError> {
        let mut query = ConductorQuery::new(model, block_size, token_ids.to_vec());
        query = query.with_tenant(tenant_id.unwrap_or(DEFAULT_TENANT_ID));
        let body = encode_query(&query);
        let response = self.transport.post_bytes(
            "/query",
            body,
            MSGPACK_CONTENT_TYPE,
            MSGPACK_CONTENT_TYPE,
        )?;
        let content_type = response
            .header("Content-Type")
            .unwrap_or("")
            .to_ascii_lowercase();
        let payload = if content_type.contains("msgpack") {
            let value = decode_msgvalue(&response.body)
                .map_err(|error| ApiError::Payload(format!("invalid msgpack response: {error}")))?;
            msgvalue_to_json(&value)
        } else {
            serde_json::from_slice(&response.body)
                .map_err(|error| ApiError::Payload(format!("invalid json response: {error}")))?
        };
        Ok(ConductorQueryResult {
            payload,
            content_type,
        })
    }

    /// `POST /register` (pool, DP or node registration payload).
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport or status failure.
    pub fn register(&self, payload: &Value) -> Result<Value, ApiError> {
        self.transport.post_json("/register", payload)
    }

    /// `POST /instances/refresh`.
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport or status failure.
    pub fn refresh_instances(&self, payload: &Value) -> Result<Value, ApiError> {
        self.transport.post_json("/instances/refresh", payload)
    }

    /// `POST /precision/alarm_cleared`.
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport or status failure.
    pub fn alarm_cleared(&self, payload: &Value) -> Result<Value, ApiError> {
        self.transport
            .post_json("/precision/alarm_cleared", payload)
    }
}

impl ConductorClient<StreamTransport> {
    /// Build a conductor client for `host:port`.
    ///
    /// # Errors
    /// Returns [`ApiError`] for an invalid address or TLS material.
    pub fn for_address(
        host: &str,
        port: i64,
        tls: Option<TlsMaterial>,
        timeout: Duration,
    ) -> Result<Self, ApiError> {
        let address = motor_rt::net::format_address(host, port);
        Ok(Self::new(ApiTransport::for_address(
            &address, tls, timeout,
        )?))
    }
}

/// Controller client (health / readiness subset).
pub struct ControllerClient<T: HttpTransport = StreamTransport> {
    transport: ApiTransport<T>,
}

impl<T: HttpTransport> ControllerClient<T> {
    /// Wrap a transport.
    #[must_use]
    pub fn new(transport: ApiTransport<T>) -> Self {
        Self { transport }
    }

    /// `GET /health`.
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport, status or decode failure.
    pub fn health(&self) -> Result<Value, ApiError> {
        self.transport.get_json("/health", &[])
    }

    /// `GET /readiness` with query parameters.
    ///
    /// # Errors
    /// Returns [`ApiError`] on transport, status or decode failure.
    pub fn readiness(&self, params: &[(String, String)]) -> Result<Value, ApiError> {
        self.transport.get_json("/readiness", params)
    }
}

/// Engine fault-tolerance client (`EngineFtClient`).
pub struct EngineFtClient<T: HttpTransport = StreamTransport> {
    transport: ApiTransport<T>,
    engine_id: i64,
    timeout: Duration,
}

impl<T: HttpTransport> EngineFtClient<T> {
    /// Wrap a transport for one engine id.
    #[must_use]
    pub fn new(transport: ApiTransport<T>, engine_id: i64) -> Self {
        Self {
            transport,
            engine_id,
            timeout: ENGINE_FT_TIMEOUT,
        }
    }

    /// Engine id.
    #[must_use]
    pub fn engine_id(&self) -> i64 {
        self.engine_id
    }

    /// Configured timeout.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// `GET /v1/fault_tolerance/status`, mapping 404 to
    /// [`EngineFtEndpointUnsupported`].
    ///
    /// # Errors
    /// Returns the unsupported marker for 404 and [`ApiError`] otherwise.
    pub fn status(&self) -> Result<Value, FtError> {
        match self.transport.get_json(FT_STATUS_PATH, &[]) {
            Ok(value) => {
                if !value.is_object() {
                    return Err(FtError::Api(ApiError::Payload(format!(
                        "unexpected FT status payload type for engine {}",
                        self.engine_id
                    ))));
                }
                Ok(value)
            }
            Err(ApiError::Status(status)) if status.status_code == 404 => {
                Err(FtError::Unsupported(EngineFtEndpointUnsupported {
                    engine_id: self.engine_id,
                }))
            }
            Err(error) => Err(FtError::Api(error)),
        }
    }

    /// Return this endpoint's entry from the status payload `engines[]`.
    ///
    /// # Errors
    /// Returns [`FtError`] when the payload has no matching rank.
    pub fn entry(&self) -> Result<Value, FtError> {
        let status = self.status()?;
        let engines = status
            .get("engines")
            .and_then(Value::as_array)
            .filter(|items| !items.is_empty())
            .ok_or_else(|| {
                FtError::Api(ApiError::Payload(format!(
                    "engine {} FT status contains no engines",
                    self.engine_id
                )))
            })?;
        engines
            .iter()
            .find(|item| item.get("id").and_then(Value::as_i64) == Some(self.engine_id))
            .cloned()
            .ok_or_else(|| {
                FtError::Api(ApiError::Payload(format!(
                    "engine {} FT status has no matching rank",
                    self.engine_id
                )))
            })
    }

    /// `POST /v1/fault_tolerance/apply`; vLLM answers 202 on acceptance.
    ///
    /// # Errors
    /// Returns [`FtError::Apply`] for a non-202 acknowledgement,
    /// [`FtError::Api`] for transport/payload failures and
    /// [`ApiError::InvalidArgument`] for an unsupported instruction.
    pub fn apply(
        &self,
        instruction: &str,
        params: Option<&Value>,
        request_id: &str,
    ) -> Result<Value, FtError> {
        if !matches!(instruction, "retry" | "scale_down") {
            return Err(FtError::Api(ApiError::InvalidArgument(format!(
                "unsupported engine FT instruction: {instruction}"
            ))));
        }
        let body = serde_json::json!({
            "instruction": instruction,
            "params": params.cloned().unwrap_or_else(|| serde_json::json!({})),
            "request_id": request_id,
        });
        match self.transport.post_json(FT_APPLY_PATH, &body) {
            Ok(value) => Ok(value),
            Err(ApiError::Status(status)) if status.status_code == 202 => {
                // `post_json` only returns Ok for 2xx, so this branch is the
                // defensive path for transports that classify 202 as a status.
                Ok(serde_json::json!({}))
            }
            Err(ApiError::Status(status)) => Err(FtError::Apply(EngineFtApplyError {
                engine_id: self.engine_id,
                status_code: status.status_code,
            })),
            Err(error) => Err(FtError::Api(error)),
        }
    }
}

impl EngineFtClient<StreamTransport> {
    /// Build an engine FT client for `host:port` (plain HTTP, like Python).
    ///
    /// # Errors
    /// Returns [`ApiError`] for an invalid address.
    pub fn for_address(host: &str, port: i64, engine_id: i64) -> Result<Self, ApiError> {
        let address = motor_rt::net::format_address(host, port);
        let transport = ApiTransport::for_address(&address, None, ENGINE_FT_TIMEOUT)?;
        Ok(Self::new(transport, engine_id))
    }
}

/// `apply` rejected with an unexpected status (`EngineFtApplyError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineFtApplyError {
    /// Engine id.
    pub engine_id: i64,
    /// Observed status code.
    pub status_code: u16,
}

impl fmt::Display for EngineFtApplyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "engine {} FT apply expected HTTP 202, got {}",
            self.engine_id, self.status_code
        )
    }
}

impl std::error::Error for EngineFtApplyError {}

/// Engine FT failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FtError {
    /// HTTP/API failure.
    Api(ApiError),
    /// The optional API is not implemented (404).
    Unsupported(EngineFtEndpointUnsupported),
    /// The apply endpoint rejected the instruction.
    Apply(EngineFtApplyError),
}

impl fmt::Display for FtError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Api(error) => write!(formatter, "{error}"),
            Self::Unsupported(error) => write!(formatter, "{error}"),
            Self::Apply(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for FtError {}

/// Default timeout for conductor requests (`SafeHTTPSClient(timeout=15)`).
pub const CONDUCTOR_TIMEOUT: Duration = Duration::from_secs(15);
/// Default timeout for the controller/mgmt client.
pub const CONTROLLER_TIMEOUT: Duration = DEFAULT_TIMEOUT;
