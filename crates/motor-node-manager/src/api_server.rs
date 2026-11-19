// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! NodeManager management API (`motor/node_manager/api_server/node_manager_api.py`).
//!
//! The route table, request validation, HTTP status codes and JSON bodies are
//! the frozen part. Side effects (start command, engine restart, FT proxy,
//! readiness facts) sit behind [`NodeManagerPorts`]. [`handle_request`] is a
//! pure function so the contract is testable without sockets; [`serve_http`]
//! is the minimal HTTP/1.1 front end used by `bin/motor-node-manager`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_types::StartCmdMsg;
use serde_json::{json, Map, Value};

use crate::api_ready::ApiReadyGate;
use crate::daemon::RestartError;

/// One parsed HTTP request.
#[derive(Debug, Clone)]
pub struct ApiRequest {
    /// Uppercase method.
    pub method: String,
    /// Path without query string.
    pub path: String,
    /// Query parameters.
    pub query: BTreeMap<String, String>,
    /// Parsed JSON body; `None` when absent.
    pub body: Option<Value>,
    /// Whether a present body parsed as JSON.
    pub body_valid: bool,
}

/// One JSON response.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiResponse {
    /// HTTP status code.
    pub status: u16,
    /// JSON body.
    pub body: Value,
}

impl ApiResponse {
    fn ok(body: Value) -> Self {
        Self { status: 200, body }
    }

    fn detail(status: u16, detail: impl Into<Value>) -> Self {
        Self {
            status,
            body: json!({ "detail": detail.into() }),
        }
    }
}

/// Side-effect port for the management API.
pub trait NodeManagerPorts: Send {
    /// `RegisterManager.parse_start_cmd`.
    fn parse_start_cmd(&mut self, message: &StartCmdMsg) -> bool;
    /// Pull native engines (`Daemon.pull_engine`); no-op when no engine service.
    fn pull_engine(&mut self, message: &StartCmdMsg) -> Result<(), String>;
    /// Start the KV store service (`Daemon.pull_kv_store`).
    fn pull_kv_store(&mut self) -> Result<(), String>;
    /// `Daemon.stop`.
    fn stop_daemon(&mut self);
    /// Schedule the delayed self-termination after `/stop`.
    fn request_self_terminate(&mut self);
    /// `Daemon.restart_engine`; `RestartError::Param` maps to 400.
    fn restart_engine(&mut self, instance_id: Option<i64>) -> Result<(), RestartError>;
    /// `Daemon.unfreeze_suicide`.
    fn abort_engine_restart(&mut self);
    /// Host-side snapshot restore is in progress.
    fn snapshot_restore_in_progress(&self) -> bool;
    /// `HeartbeatManager.pause_all_endpoints`; returns engine metrics targets.
    fn pause_endpoints(&mut self) -> Vec<String>;
    /// `HeartbeatManager.resume_all_endpoints`.
    fn resume_endpoints(&mut self);
    /// `HeartbeatManager.check_all_endpoints_normal`.
    fn endpoints_normal(&self) -> bool;
    /// `HeartbeatManager.check_all_endpoints_recovering`.
    fn endpoints_recovering(&self) -> bool;
    /// `HeartbeatManager.is_started_after_restore`.
    fn started_after_restore(&self) -> bool;
    /// `fault_tolerance_config.enable_dp_scale_down_proxy`.
    fn ft_proxy_enabled(&self) -> bool;
    /// `EngineFtManager.query`.
    fn ft_status(&mut self, endpoint_ids: &[i64]) -> Result<Value, String>;
    /// `EngineFtManager.apply`.
    fn ft_apply(
        &mut self,
        endpoint_ids: &[i64],
        instruction: &str,
        params: &Map<String, Value>,
        request_id: &str,
    ) -> Result<(), String>;
    /// `EngineFtManager.guard`.
    fn ft_guard(&mut self, request_id: Option<&str>, lease_sec: Option<f64>) -> Result<(), String>;
    /// `EngineFtManager.finalize`.
    fn ft_finalize(
        &mut self,
        request_id: Option<&str>,
        retired_endpoint_ids: &[i64],
        commit: bool,
        dp_master_rank: Option<i64>,
    ) -> Result<(), String>;
    /// `Daemon.kill_engine_workers`.
    fn ft_kill_workers(&mut self, endpoint_ids: &[i64]) -> Result<Value, String>;
}

/// Dispatch one request to the management contract.
pub fn handle_request<P: NodeManagerPorts>(request: &ApiRequest, ports: &mut P) -> ApiResponse {
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/node-manager/fault-tolerance/status") => ft_status(request, ports),
        ("POST", "/node-manager/fault-tolerance/apply") => ft_apply(request, ports),
        ("POST", "/node-manager/fault-tolerance/guard") => ft_guard(request, ports),
        ("POST", "/node-manager/fault-tolerance/finalize") => ft_finalize(request, ports),
        ("POST", "/node-manager/fault-tolerance/kill-workers") => ft_kill_workers(request, ports),
        ("POST", "/node-manager/start") => start_instance(request, ports),
        ("POST", "/node-manager/stop") => stop_instance(ports),
        ("POST", "/node-manager/engine-restart") => engine_restart(request, ports),
        ("POST", "/node-manager/pause") => pause_instance(ports),
        ("POST", "/node-manager/resume") => resume_instance(ports),
        ("GET", "/node-manager/status") => instance_status(request, ports),
        ("GET", "/readiness") => readiness(ports),
        _ => ApiResponse::detail(404, "Not Found"),
    }
}

fn require_int_list(
    payload: &Map<String, Value>,
    field: &str,
    allow_empty: bool,
) -> Result<Vec<i64>, ApiResponse> {
    let Some(Value::Array(items)) = payload.get(field) else {
        return Err(int_list_error(field, allow_empty));
    };
    if items.is_empty() && !allow_empty {
        return Err(int_list_error(field, allow_empty));
    }
    let mut values = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::Number(number) if number.is_i64() => {
                values.push(number.as_i64().unwrap_or_default());
            }
            _ => return Err(int_list_error(field, allow_empty)),
        }
    }
    Ok(values)
}

fn int_list_error(field: &str, allow_empty: bool) -> ApiResponse {
    ApiResponse::detail(
        400,
        format!(
            "'{field}' must be {}a list of integer DP ranks",
            if allow_empty {
                "an empty or "
            } else {
                "a non-empty "
            }
        ),
    )
}

fn require_ft_proxy<P: NodeManagerPorts>(ports: &P) -> Result<(), ApiResponse> {
    if ports.ft_proxy_enabled() {
        Ok(())
    } else {
        Err(ApiResponse::detail(404, "DP scale-down proxy is disabled"))
    }
}

fn parse_object(
    request: &ApiRequest,
    action: Option<&str>,
) -> Result<Map<String, Value>, ApiResponse> {
    if !request.body_valid {
        return Err(ApiResponse::detail(
            400,
            match action {
                Some(action) => format!("Invalid JSON body for engine FT {action}"),
                None => "Invalid JSON body".to_string(),
            },
        ));
    }
    match &request.body {
        Some(Value::Object(map)) => Ok(map.clone()),
        _ => Err(ApiResponse::detail(400, "Body must be a JSON object")),
    }
}

fn ft_status<P: NodeManagerPorts>(request: &ApiRequest, ports: &mut P) -> ApiResponse {
    let payload = match parse_object(request, Some("status query")) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    if let Err(response) = require_ft_proxy(ports) {
        return response;
    }
    let endpoint_ids = match require_int_list(&payload, "endpoint_ids", false) {
        Ok(ids) => ids,
        Err(response) => return response,
    };
    match ports.ft_status(&endpoint_ids) {
        Ok(value) => ApiResponse::ok(value),
        Err(_) => ApiResponse::detail(502, "Engine FT status query failed"),
    }
}

fn ft_apply<P: NodeManagerPorts>(request: &ApiRequest, ports: &mut P) -> ApiResponse {
    let payload = match parse_object(request, Some("apply")) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    if let Err(response) = require_ft_proxy(ports) {
        return response;
    }
    let endpoint_ids = match require_int_list(&payload, "endpoint_ids", false) {
        Ok(ids) => ids,
        Err(response) => return response,
    };
    let instruction = payload
        .get("instruction")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if instruction != "retry" && instruction != "scale_down" {
        return ApiResponse::detail(400, "Unsupported FT instruction");
    }
    let params = match payload.get("params") {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return ApiResponse::detail(400, "'params' must be a JSON object"),
    };
    let request_id = payload
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match ports.ft_apply(&endpoint_ids, &instruction, &params, request_id) {
        Ok(()) => ApiResponse::ok(json!({ "status": "accepted" })),
        Err(_) => ApiResponse::detail(502, "Engine FT apply failed"),
    }
}

fn ft_guard<P: NodeManagerPorts>(request: &ApiRequest, ports: &mut P) -> ApiResponse {
    if let Err(response) = require_ft_proxy(ports) {
        return response;
    }
    let payload = match parse_object(request, Some("guard")) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    let request_id = payload.get("request_id").and_then(Value::as_str);
    let lease_sec = payload.get("lease_sec").and_then(Value::as_f64);
    match ports.ft_guard(request_id, lease_sec) {
        Ok(()) => ApiResponse::ok(json!({ "status": "guarded" })),
        Err(_) => ApiResponse::detail(502, "Engine FT guard failed"),
    }
}

fn ft_finalize<P: NodeManagerPorts>(request: &ApiRequest, ports: &mut P) -> ApiResponse {
    let payload = match parse_object(request, Some("finalize")) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    if let Err(response) = require_ft_proxy(ports) {
        return response;
    }
    let commit = payload.get("commit") == Some(&Value::Bool(true));
    let retired = match require_int_list(&payload, "retired_endpoint_ids", true) {
        Ok(ids) => ids,
        Err(response) => return response,
    };
    let dp_master_rank = payload.get("dp_master_rank").and_then(Value::as_i64);
    if commit && dp_master_rank.is_none_or(|rank| rank < 0) {
        return ApiResponse::detail(
            400,
            "'dp_master_rank' must be a non-negative integer when committing",
        );
    }
    let request_id = payload.get("request_id").and_then(Value::as_str);
    match ports.ft_finalize(request_id, &retired, commit, dp_master_rank) {
        Ok(()) => ApiResponse::ok(json!({
            "status": if commit { "committed" } else { "aborted" }
        })),
        Err(_) => ApiResponse::detail(502, "Engine FT finalize failed"),
    }
}

fn ft_kill_workers<P: NodeManagerPorts>(request: &ApiRequest, ports: &mut P) -> ApiResponse {
    let payload = match parse_object(request, Some("kill-workers")) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    let endpoint_ids = match require_int_list(&payload, "endpoint_ids", true) {
        Ok(ids) => ids,
        Err(response) => return response,
    };
    match ports.ft_kill_workers(&endpoint_ids) {
        Ok(value) => ApiResponse::ok(value),
        Err(_) => ApiResponse::detail(502, "Engine FT kill-workers failed"),
    }
}

fn start_instance<P: NodeManagerPorts>(request: &ApiRequest, ports: &mut P) -> ApiResponse {
    if !request.body_valid {
        return ApiResponse::detail(400, "Invalid start command payload");
    }
    let Some(body) = &request.body else {
        return ApiResponse::detail(400, "Invalid start command payload");
    };
    let message: StartCmdMsg = match serde_json::from_value(body.clone()) {
        Ok(message) => message,
        Err(_) => return ApiResponse::detail(400, "Invalid start command payload"),
    };
    if !ports.parse_start_cmd(&message) {
        return ApiResponse::detail(422, "Start command validation failed");
    }
    if ports.snapshot_restore_in_progress() {
        if ports.pull_engine(&message).is_err() {
            return ApiResponse::detail(500, "Failed to start native engine");
        }
        return ApiResponse::ok(json!({}));
    }
    if ports.pull_engine(&message).is_err() {
        return ApiResponse::detail(500, "Failed to start native engine");
    }
    if ports.pull_kv_store().is_err() {
        ports.stop_daemon();
        return ApiResponse::detail(500, "Failed to start KV store service");
    }
    ApiResponse::ok(json!({}))
}

fn stop_instance<P: NodeManagerPorts>(ports: &mut P) -> ApiResponse {
    ports.stop_daemon();
    ports.request_self_terminate();
    ApiResponse::ok(json!({ "message": "All engine processes stopped successfully." }))
}

fn engine_restart<P: NodeManagerPorts>(request: &ApiRequest, ports: &mut P) -> ApiResponse {
    let payload = match parse_object(request, None) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if action != "restart" && action != "abort" {
        return ApiResponse::detail(400, "'action' must be 'restart' or 'abort'");
    }
    if action == "abort" {
        ports.abort_engine_restart();
        return ApiResponse::ok(json!({ "message": "abort accepted" }));
    }
    if ports.snapshot_restore_in_progress() && !ports.started_after_restore() {
        return ApiResponse::detail(
            409,
            "Snapshot restore in progress, engine restart not supported",
        );
    }
    let instance_id = payload.get("instance_id").and_then(Value::as_i64);
    match ports.restart_engine(instance_id) {
        Ok(()) => ApiResponse::ok(json!({ "message": "engine restart accepted" })),
        Err(RestartError::InProgress) => {
            ApiResponse::detail(409, "Engine restart already in progress")
        }
        Err(RestartError::Param(_)) => {
            ApiResponse::detail(400, "No engine start recorded, nothing to restart")
        }
        Err(RestartError::Other(reason)) => {
            ApiResponse::detail(500, format!("Engine restart failed: {reason}"))
        }
    }
}

fn pause_instance<P: NodeManagerPorts>(ports: &mut P) -> ApiResponse {
    let targets = ports.pause_endpoints();
    ApiResponse::ok(json!({
        "status": "ok",
        "message": "Endpoints set to PAUSED",
        "engine_metrics_targets": targets,
    }))
}

fn resume_instance<P: NodeManagerPorts>(ports: &mut P) -> ApiResponse {
    ports.resume_endpoints();
    ApiResponse::ok(json!({
        "status": "ok",
        "message": "Endpoints resumed to NORMAL",
    }))
}

fn instance_status<P: NodeManagerPorts>(request: &ApiRequest, ports: &P) -> ApiResponse {
    let relaxed = request
        .query
        .get("relaxed")
        .is_some_and(|value| parse_bool(value));
    let status = if relaxed {
        ports.endpoints_recovering()
    } else {
        ports.endpoints_normal()
    };
    ApiResponse::ok(json!({ "status": status }))
}

fn readiness<P: NodeManagerPorts>(ports: &P) -> ApiResponse {
    let mut ready = ports.endpoints_normal();
    if ports.snapshot_restore_in_progress() {
        ready = ready && ports.started_after_restore();
    }
    if ready {
        return ApiResponse::ok(json!({ "message": "Node manager is ready" }));
    }
    if ports.snapshot_restore_in_progress() && !ports.started_after_restore() {
        return ApiResponse::detail(
            503,
            json!({
                "message": "Node manager is not ready",
                "reason": "Not started after container snapshot restore",
            }),
        );
    }
    ApiResponse::detail(
        503,
        json!({
            "message": "Node manager is not ready",
            "reason": "Endpoints not healthy",
        }),
    )
}

fn parse_bool(raw: &str) -> bool {
    matches!(
        raw.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Serve HTTP/1.1 on `listener` until `stop` is set.
///
/// The server marks `ready` once the accept loop starts and clears it on exit.
pub fn serve_http<P: NodeManagerPorts + 'static>(
    listener: TcpListener,
    ports: Arc<Mutex<P>>,
    stop: Arc<AtomicBool>,
    ready: Arc<ApiReadyGate>,
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    ready.mark();
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _peer)) => {
                // Non-blocking reads with a short deadline: a probe connection
                // that closes without sending anything must not stall the
                // accept loop (blocking reads on reset sockets can hang on
                // Windows). Writing switches back to blocking for the small
                // response.
                let _ = stream.set_nonblocking(true);
                if let Ok(request) = read_request(&mut stream) {
                    let response = match ports.lock() {
                        Ok(mut ports) => handle_request(&request, &mut *ports),
                        Err(_) => ApiResponse::detail(500, "An internal server error occurred"),
                    };
                    let _ = stream.set_nonblocking(false);
                    let _ = write_response(&mut stream, &response);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
    ready.clear();
    Ok(())
}

fn read_request(stream: &mut std::net::TcpStream) -> std::io::Result<ApiRequest> {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        let read = match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
            }
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= deadline {
                    return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
                }
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            Err(error) => return Err(error),
        };
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > 1 << 20 {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
        }
    };
    let header_text = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_ascii_uppercase();
    let target = parts.next().unwrap_or_default();
    let (path, query) = split_target(target);
    let mut content_length = 0_usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let body_start = header_end + 4;
    while buffer.len() < body_start + content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(error),
        }
    }
    let body_bytes = &buffer[body_start..(body_start + content_length).min(buffer.len())];
    let (body, body_valid) = if body_bytes.is_empty() {
        (None, true)
    } else {
        match serde_json::from_slice::<Value>(body_bytes) {
            Ok(value) => (Some(value), true),
            Err(_) => (None, false),
        }
    };
    Ok(ApiRequest {
        method,
        path,
        query,
        body,
        body_valid,
    })
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn split_target(target: &str) -> (String, BTreeMap<String, String>) {
    let mut parts = target.splitn(2, '?');
    let path = parts.next().unwrap_or("/").to_string();
    let mut query = BTreeMap::new();
    if let Some(raw) = parts.next() {
        for pair in raw.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            query.insert(percent_decode(key), percent_decode(value));
        }
    }
    (path, query)
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                if let Ok(value) = u8::from_str_radix(hex, 16) {
                    decoded.push(value);
                    index += 3;
                    continue;
                }
                decoded.push(bytes[index]);
                index += 1;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn write_response(stream: &mut std::net::TcpStream, response: &ApiResponse) -> std::io::Result<()> {
    let body = serde_json::to_vec(&response.body)
        .unwrap_or_else(|_| b"{\"detail\":\"encoding error\"}".to_vec());
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.status,
        reason(response.status),
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}
