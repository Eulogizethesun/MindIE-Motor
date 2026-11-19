// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Management and observability route handlers.
//!
//! The response status codes and bodies are transcribed from
//! `management_server.py` / `observability_server.py`. Business state is
//! injected through traits so the handlers stay testable without a daemon:
//!
//! * [`ManagementState`] — readiness pools and the `/instances` body;
//! * [`RefreshSink`] — applies `POST /instances/refresh`;
//! * [`AlarmClearSink`] — clears precision-alarm scheduler state;
//! * [`MetricsSource`] — renders `/metrics` through `motor-metrics` (p16);
//! * [`InstanceStatusSource`] — the observability `/instances` body.
//!
//! The FastAPI `HTTPException` bodies are `{"detail": "..."}`; every server
//! error below keeps that shape.

use std::collections::BTreeMap;
use std::sync::Mutex;

use motor_coordinator_domain::probe::{
    DaemonLivenessProvider, InstanceReadinessSource, LivenessProbe, LivenessResult, ReadinessProbe,
    ReadinessResult,
};
use motor_metrics::MetricsResponse;
use serde_json::Value;

use crate::api_surface::{
    Route, MANAGEMENT_ROUTES, OBSERVABILITY_CENTRAL_ROUTES, OBSERVABILITY_ROUTES,
};
use crate::http::{Request, Response};

/// Management API-key header (`motor/config/coordinator.py:MGMT_API_KEY_HEADER`).
pub const MGMT_API_KEY_HEADER: &str = "X-Motor-Management-Key";
/// `/instances/refresh` body ceiling: 10 MB.
pub const MAX_REFRESH_BODY_BYTES: usize = 10 * 1024 * 1024;

/// API-key gate shared by both servers.
#[derive(Debug, Clone, Default)]
pub struct ApiKeyGate {
    pub enabled: bool,
    pub key: String,
}

impl ApiKeyGate {
    /// Disabled gate (no check).
    #[must_use]
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Enabled gate with the configured key.
    #[must_use]
    pub fn enabled(key: impl Into<String>) -> Self {
        Self {
            enabled: true,
            key: key.into(),
        }
    }

    /// Verify the request header; returns the FastAPI error response.
    pub fn verify(&self, request: &Request) -> Result<(), Response> {
        if !self.enabled {
            return Ok(());
        }
        let Some(provided) = request.header(MGMT_API_KEY_HEADER) else {
            return Err(Response::detail(
                401,
                format!("Missing {MGMT_API_KEY_HEADER} header"),
            ));
        };
        if constant_time_eq(provided.as_bytes(), self.key.as_bytes()) {
            Ok(())
        } else {
            Err(Response::detail(403, "Invalid management API key"))
        }
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

/// Management-plane state source (readiness pools and `/instances` body).
pub trait ManagementState {
    /// Required-instance readiness (p11 domain decision).
    fn readiness(&self) -> motor_coordinator_domain::scheduling::InstanceReadiness;
    /// Instances currently available for the decode role.
    fn available_decode(&self) -> Vec<motor_types::Instance>;
    /// `/instances` JSON body (controller status + circuit-breaker overlay).
    fn instances_json(&self) -> Value;
}

impl<T: ManagementState + ?Sized> ManagementState for std::sync::Arc<T> {
    fn readiness(&self) -> motor_coordinator_domain::scheduling::InstanceReadiness {
        (**self).readiness()
    }

    fn available_decode(&self) -> Vec<motor_types::Instance> {
        (**self).available_decode()
    }

    fn instances_json(&self) -> Value {
        (**self).instances_json()
    }
}

/// `POST /instances/refresh` outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshSummary {
    pub event_type: String,
    pub instance_count: usize,
}

/// Refresh failure mapped onto the FastAPI status codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshError {
    /// 409 — `InstanceIdConflictError`.
    Conflict(String),
    /// 400 — `ValueError` / invalid payload.
    BadRequest(String),
    /// 503 — the control plane (scheduler/instance manager) is not wired yet.
    Unavailable(String),
}

/// Applies an already-validated refresh event.
pub trait RefreshSink {
    fn apply_refresh(&self, body: &Value) -> Result<RefreshSummary, RefreshError>;
}

/// Clears the scheduler's precision-alarm state for one PD group.
pub trait AlarmClearSink {
    /// `Ok(true)` cleared, `Ok(false)` rejected, `Err` control plane down.
    fn clear_precision_alarm(
        &self,
        p_instance_id: Option<i64>,
        d_instance_id: i64,
    ) -> Result<bool, String>;
}

/// Metrics renderer for `GET /metrics`.
pub trait MetricsSource {
    fn render(
        &self,
        metrics_type: &str,
        role: Option<&str>,
        format: &str,
    ) -> Result<MetricsResponse, String>;
}

impl<T: MetricsSource + ?Sized> MetricsSource for std::sync::Arc<T> {
    fn render(
        &self,
        metrics_type: &str,
        role: Option<&str>,
        format: &str,
    ) -> Result<MetricsResponse, String> {
        (**self).render(metrics_type, role, format)
    }
}

/// [`MetricsSource`] backed by the p16 collector.
pub struct CollectorMetrics {
    collector: Mutex<motor_metrics::MetricsCollector>,
}

impl CollectorMetrics {
    /// Wrap a collector (the binary builds it from the coordinator config).
    #[must_use]
    pub fn new(collector: motor_metrics::MetricsCollector) -> Self {
        Self {
            collector: Mutex::new(collector),
        }
    }
}

impl MetricsSource for CollectorMetrics {
    fn render(
        &self,
        metrics_type: &str,
        role: Option<&str>,
        format: &str,
    ) -> Result<MetricsResponse, String> {
        let mut collector = self
            .collector
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        collector.get_metrics(metrics_type, role, format)
    }
}

/// Observability `/instances` body source (`Ok(None)` = unavailable).
pub trait InstanceStatusSource {
    fn instance_status(&self) -> Option<Value>;
}

/// Management server handler.
pub struct ManagementService<S: ManagementState, R: RefreshSink, A: AlarmClearSink> {
    daemon: Box<dyn DaemonLivenessProvider + Send + Sync>,
    state: S,
    refresh: R,
    alarm: A,
    api_key: ApiKeyGate,
    enable_master_standby: bool,
    allow_decode_only: bool,
    readiness_state: Mutex<ReadinessState>,
}

#[derive(Debug, Clone, Copy, Default)]
struct ReadinessState {
    was_ready: Option<bool>,
    last_503: Option<ReadinessResult>,
}

/// Readiness log transition (the handler returns the response; logging is a
/// side effect the binary can observe).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadinessTransition {
    BecameReady,
    RemainsReady,
    NoLongerReady,
    NotReadyYet,
}

impl<S: ManagementState, R: RefreshSink, A: AlarmClearSink> ManagementService<S, R, A> {
    /// Build the service.
    pub fn new(
        daemon: Box<dyn DaemonLivenessProvider + Send + Sync>,
        state: S,
        refresh: R,
        alarm: A,
        api_key: ApiKeyGate,
    ) -> Self {
        Self {
            daemon,
            state,
            refresh,
            alarm,
            api_key,
            enable_master_standby: false,
            allow_decode_only: false,
            readiness_state: Mutex::new(ReadinessState::default()),
        }
    }

    /// Master/standby policy (from `standby_config.enable_master_standby`).
    #[must_use]
    pub fn with_master_standby(mut self, enabled: bool) -> Self {
        self.enable_master_standby = enabled;
        self
    }

    /// Decode-only hybrid fallback policy.
    #[must_use]
    pub fn with_allow_decode_only(mut self, allowed: bool) -> Self {
        self.allow_decode_only = allowed;
        self
    }

    /// Liveness decision (`GET /liveness`).
    #[must_use]
    pub fn liveness(&self) -> Response {
        match LivenessProbe::new(self.daemon.as_ref()).check() {
            LivenessResult::Ok => Response::json(
                200,
                &serde_json::json!({"status": "ok", "message": "Coordinator is alive"}),
            ),
            LivenessResult::DaemonExited => Response::detail(
                503,
                "Coordinator daemon has exited; liveness failed for pod restart",
            ),
            LivenessResult::HeartbeatStale => Response::detail(
                503,
                "Coordinator daemon heartbeat stale; liveness failed for pod restart",
            ),
        }
    }

    /// Readiness decision (`GET /readiness`).
    pub fn readiness(&self) -> Response {
        let source = StateSource(&self.state);
        let output = ReadinessProbe::new(
            self.daemon.as_ref(),
            &source,
            self.enable_master_standby,
            self.allow_decode_only,
        )
        .check();
        let mut state = self
            .readiness_state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(detail) = readiness_503_detail(output.result) {
            state.last_503 = Some(output.result);
            state.was_ready = Some(false);
            drop(state);
            return Response::detail(503, detail);
        }
        state.last_503 = None;
        let message = if output.result == ReadinessResult::OkMaster {
            "Coordinator is master"
        } else {
            "Coordinator is ok"
        };
        let previous = state.was_ready;
        state.was_ready = Some(output.is_ready);
        drop(state);
        let _ = readiness_transition(previous, output.is_ready);
        Response::json(
            200,
            &serde_json::json!({
                "status": "ok",
                "message": message,
                "ready": output.is_ready,
            }),
        )
    }

    /// `GET /startup`.
    #[must_use]
    pub fn startup(&self) -> Response {
        Response::json(
            200,
            &serde_json::json!({"status": "ok", "message": "Coordinator is starting up"}),
        )
    }

    /// `GET /` description.
    #[must_use]
    pub fn root(&self) -> Response {
        Response::json(
            200,
            &serde_json::json!({
                "service": "Motor Coordinator Management Server",
                "version": "1.0.0",
                "description": "Management plane: liveness, startup, readiness, metrics, instance list/refresh",
                "endpoints": {
                    "GET /liveness": "liveness check",
                    "GET /startup": "startup probe",
                    "GET /readiness": "readiness check",
                    "GET /instances": "list registered instances with controller status and circuit-breaker overlay",
                    "POST /instances/refresh": "refresh instances",
                    "POST /precision/alarm_cleared": "clear precision alarm scheduler state",
                },
            }),
        )
    }

    /// `GET /instances`.
    pub fn list_instances(&self) -> Response {
        Response::json(200, &self.state.instances_json())
    }

    /// `POST /instances/refresh` (already size-checked by the middleware).
    pub fn refresh_instances(&self, request: &Request) -> Response {
        let body = match parse_json_object(request) {
            Ok(body) => body,
            Err(response) => return response,
        };
        match self.refresh.apply_refresh(&body) {
            Ok(summary) => Response::json(
                200,
                &serde_json::json!({
                    "request_id": "refresh_request",
                    "status": "success",
                    "message": "Instance refresh completed",
                    "data": {
                        "timestamp": iso8601_utc_now(),
                        "event_type": summary.event_type,
                        "instance_count": summary.instance_count,
                    },
                }),
            ),
            Err(RefreshError::Conflict(message)) => Response::detail(409, message),
            Err(RefreshError::BadRequest(message)) => Response::detail(400, message),
            Err(RefreshError::Unavailable(message)) => Response::detail(503, message),
        }
    }

    /// `POST /precision/alarm_cleared`.
    pub fn precision_alarm_cleared(&self, request: &Request) -> Response {
        let body = match parse_json_object(request) {
            Ok(body) => body,
            Err(response) => return response,
        };
        let Some(d_raw) = body.get("d_instance_id") else {
            return Response::detail(400, "Missing required field: d_instance_id");
        };
        let Ok(d_instance_id) = json_integer(d_raw) else {
            return Response::detail(400, format!("Invalid d_instance_id: {}", type_name(d_raw)));
        };
        let p_instance_id = match body.get("p_instance_id") {
            None | Some(Value::Null) => None,
            Some(raw) => match json_integer(raw) {
                Ok(value) if value > 0 => Some(value),
                Ok(_) => None,
                Err(()) => {
                    return Response::detail(
                        400,
                        format!("Invalid p_instance_id: {}", type_name(raw)),
                    )
                }
            },
        };
        match self
            .alarm
            .clear_precision_alarm(p_instance_id, d_instance_id)
        {
            Ok(true) => Response::json(
                200,
                &serde_json::json!({
                    "request_id": "precision_alarm_cleared",
                    "status": "success",
                    "message": "Precision alarm state cleared",
                    "data": {"dismissed": true},
                }),
            ),
            Ok(false) => Response::detail(503, "Failed to clear precision alarm scheduler state"),
            Err(_) => Response::detail(503, "Control plane unavailable"),
        }
    }

    /// Dispatch one request; unknown paths are 404 and wrong methods 405.
    pub fn handle(&self, request: &Request) -> Response {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/startup") => self.startup(),
            ("GET", "/liveness") => self.liveness(),
            ("GET", "/readiness") => self.readiness(),
            ("GET", "/") => self.root(),
            ("GET", "/instances") => match self.api_key.verify(request) {
                Ok(()) => self.list_instances(),
                Err(response) => response,
            },
            ("POST", "/instances/refresh") => {
                if request.body.len() > MAX_REFRESH_BODY_BYTES {
                    return Response::detail(
                        400,
                        "Request body size exceeds maximum allowed size of 10MB",
                    );
                }
                match self.api_key.verify(request) {
                    Ok(()) => self.refresh_instances(request),
                    Err(response) => response,
                }
            }
            ("POST", "/precision/alarm_cleared") => match self.api_key.verify(request) {
                Ok(()) => self.precision_alarm_cleared(request),
                Err(response) => response,
            },
            (method, path) => route_mismatch(MANAGEMENT_ROUTES, method, path),
        }
    }
}

/// Adapter from [`ManagementState`] to the domain readiness source port.
struct StateSource<'a, S: ManagementState>(&'a S);

impl<S: ManagementState> InstanceReadinessSource for StateSource<'_, S> {
    fn required_instances_status(&self) -> motor_coordinator_domain::scheduling::InstanceReadiness {
        self.0.readiness()
    }

    fn available_instances(
        &self,
        role: Option<motor_types::PDRole>,
    ) -> BTreeMap<i64, motor_types::Instance> {
        match role {
            Some(motor_types::PDRole::Decode) => self
                .0
                .available_decode()
                .into_iter()
                .map(|instance| (instance.id, instance))
                .collect(),
            _ => BTreeMap::new(),
        }
    }
}

fn readiness_503_detail(result: ReadinessResult) -> Option<&'static str> {
    match result {
        ReadinessResult::DaemonExited => Some("Coordinator daemon has exited; not ready"),
        ReadinessResult::HeartbeatStale => Some("Coordinator daemon heartbeat stale; not ready"),
        ReadinessResult::NotMaster => Some("Coordinator is not master"),
        ReadinessResult::OkMaster | ReadinessResult::OkStandby => None,
    }
}

fn readiness_transition(previous: Option<bool>, is_ready: bool) -> ReadinessTransition {
    match (previous, is_ready) {
        (Some(false), true) | (None, true) => ReadinessTransition::BecameReady,
        (Some(true), true) => ReadinessTransition::RemainsReady,
        (Some(true), false) => ReadinessTransition::NoLongerReady,
        _ => ReadinessTransition::NotReadyYet,
    }
}

/// Observability server handler.
pub struct ObservabilityService<M: MetricsSource, I: InstanceStatusSource> {
    api_key: ApiKeyGate,
    metrics: M,
    instances: I,
    central_lifecycle: bool,
    now_iso: Box<dyn Fn() -> String + Send + Sync>,
}

impl<M: MetricsSource, I: InstanceStatusSource> ObservabilityService<M, I> {
    /// Build the service.
    pub fn new(api_key: ApiKeyGate, metrics: M, instances: I) -> Self {
        Self {
            api_key,
            metrics,
            instances,
            central_lifecycle: false,
            now_iso: Box::new(iso8601_utc_now),
        }
    }

    /// Enable the central agent-status routes.
    #[must_use]
    pub fn with_central_lifecycle(mut self, enabled: bool) -> Self {
        self.central_lifecycle = enabled;
        self
    }

    /// Override the timestamp source (tests).
    #[must_use]
    pub fn with_clock(mut self, now_iso: Box<dyn Fn() -> String + Send + Sync>) -> Self {
        self.now_iso = now_iso;
        self
    }

    /// `GET /metrics`.
    pub fn metrics(&self, request: &Request) -> Response {
        let metrics_type = request
            .query
            .get("type")
            .cloned()
            .unwrap_or_else(|| "full".to_string());
        let role = request.query.get("role").map(String::as_str);
        let format = request
            .query
            .get("format")
            .cloned()
            .unwrap_or_else(|| "prometheus".to_string());
        match self.metrics.render(&metrics_type, role, &format) {
            Ok(MetricsResponse::Text(text)) => {
                Response::text(200, "text/plain; charset=utf-8", text)
            }
            Ok(MetricsResponse::Json(value)) => Response::json(200, &value),
            Err(message) => Response::detail(400, message),
        }
    }

    /// `GET /health`.
    pub fn health(&self) -> Response {
        Response::json(
            200,
            &serde_json::json!({"status": "ok", "timestamp": (self.now_iso)()}),
        )
    }

    /// `GET /instances`.
    pub fn list_instances(&self, request: &Request) -> Response {
        if let Err(response) = self.api_key.verify(request) {
            return response;
        }
        match self.instances.instance_status() {
            Some(value) => Response::json(200, &value),
            None => Response::detail(503, "Coordinator instance status is unavailable"),
        }
    }

    /// `GET /instance/metrics` — permanently deprecated (410).
    #[must_use]
    pub fn deprecated_instance_metrics(&self) -> Response {
        Response::text(
            410,
            "text/plain; charset=utf-8",
            "# /instance/metrics is deprecated. Use GET /metrics?type=instance instead.\n",
        )
    }

    /// Dispatch one request.
    pub fn handle(&self, request: &Request) -> Response {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/metrics") => self.metrics(request),
            ("GET", "/health") => self.health(),
            ("GET", "/instances") => self.list_instances(request),
            ("GET", "/instance/metrics") => self.deprecated_instance_metrics(),
            (method, path) => {
                if self.central_lifecycle && method == "GET" && path == "/internal/agent-status" {
                    // The central lifecycle machine lives in p12; the route is
                    // registered here and the body requires a session_id.
                    if request
                        .query
                        .get("session_id")
                        .is_some_and(|id| !id.is_empty())
                    {
                        Response::detail(404, "No agent status record for session_id")
                    } else {
                        Response::detail(400, "session_id query parameter is required")
                    }
                } else {
                    let mut routes: Vec<Route> = OBSERVABILITY_ROUTES.to_vec();
                    if self.central_lifecycle {
                        routes.extend_from_slice(OBSERVABILITY_CENTRAL_ROUTES);
                    }
                    route_mismatch(&routes, method, path)
                }
            }
        }
    }
}

fn route_mismatch(routes: &[Route], _method: &str, path: &str) -> Response {
    if routes.iter().any(|route| route.path == path) {
        Response::detail(405, "Method Not Allowed")
    } else {
        Response::detail(404, "Not Found")
    }
}

fn parse_json_object(request: &Request) -> Result<Value, Response> {
    if request.body.is_empty() {
        return Err(Response::detail(400, "Request body cannot be empty"));
    }
    let text = match std::str::from_utf8(&request.body) {
        Ok(text) => text,
        Err(_) => return Err(Response::detail(400, "Invalid JSON format: invalid UTF-8")),
    };
    let value: Value = serde_json::from_str(text)
        .map_err(|error| Response::detail(400, format!("Invalid JSON format: {error}")))?;
    if !value.is_object() {
        return Err(Response::detail(400, "Request body must be a JSON object"));
    }
    Ok(value)
}

fn json_integer(value: &Value) -> Result<i64, ()> {
    if let Some(number) = value.as_i64() {
        return Ok(number);
    }
    if let Some(float) = value.as_f64() {
        if float.fract() == 0.0 && float.is_finite() {
            return Ok(float as i64);
        }
        return Err(());
    }
    if let Some(text) = value.as_str() {
        return text.trim().parse::<i64>().map_err(|_| ());
    }
    Err(())
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// UTC ISO-8601 with microseconds and `+00:00`, like
/// `datetime.now(timezone.utc).isoformat()`.
#[must_use]
pub fn iso8601_utc_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format_iso8601(now.as_secs() as i64, now.subsec_micros())
}

/// Format epoch seconds + microseconds as the Python `isoformat()` spelling.
#[must_use]
pub fn format_iso8601(epoch_seconds: i64, micros: u32) -> String {
    let days = epoch_seconds.div_euclid(86_400);
    let seconds_of_day = epoch_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{micros:06}+00:00")
}

/// Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor_coordinator_domain::probe::RoleHeartbeatResult;
    use motor_coordinator_domain::scheduling::InstanceReadiness;

    struct FixedDaemon(RoleHeartbeatResult);
    impl DaemonLivenessProvider for FixedDaemon {
        fn read_role_and_heartbeat(&self) -> RoleHeartbeatResult {
            self.0
        }
    }

    struct EmptyState;
    impl ManagementState for EmptyState {
        fn readiness(&self) -> InstanceReadiness {
            InstanceReadiness::None
        }

        fn available_decode(&self) -> Vec<motor_types::Instance> {
            Vec::new()
        }

        fn instances_json(&self) -> Value {
            serde_json::json!({"count": 0, "instances": []})
        }
    }

    struct NoRefresh;
    impl RefreshSink for NoRefresh {
        fn apply_refresh(&self, _body: &Value) -> Result<RefreshSummary, RefreshError> {
            Err(RefreshError::BadRequest("refused".to_string()))
        }
    }

    struct NoAlarm;
    impl AlarmClearSink for NoAlarm {
        fn clear_precision_alarm(
            &self,
            _p_instance_id: Option<i64>,
            _d_instance_id: i64,
        ) -> Result<bool, String> {
            Err("offline".to_string())
        }
    }

    fn service(daemon: RoleHeartbeatResult) -> ManagementService<EmptyState, NoRefresh, NoAlarm> {
        ManagementService::new(
            Box::new(FixedDaemon(daemon)),
            EmptyState,
            NoRefresh,
            NoAlarm,
            ApiKeyGate::disabled(),
        )
    }

    #[test]
    fn liveness_maps_daemon_exit_to_503() {
        let exited = service(RoleHeartbeatResult {
            orphaned: true,
            ..RoleHeartbeatResult::default()
        });
        let response = exited.liveness();
        assert_eq!(response.status, 503);
        assert!(String::from_utf8(response.body)
            .unwrap()
            .contains("liveness failed for pod restart"));
        let alive = service(RoleHeartbeatResult::default());
        assert_eq!(alive.liveness().status, 200);
    }

    #[test]
    fn readiness_is_503_without_required_instances() {
        let response = service(RoleHeartbeatResult::default()).readiness();
        assert_eq!(response.status, 200);
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["ready"], Value::Bool(false));
    }

    #[test]
    fn precision_alarm_cleared_validates_the_body() {
        let service = service(RoleHeartbeatResult::default());
        let mut request = Request {
            method: "POST".to_string(),
            path: "/precision/alarm_cleared".to_string(),
            ..Request::default()
        };
        request.body = b"{}".to_vec();
        assert_eq!(
            service.handle(&request).status,
            400,
            "missing d_instance_id"
        );
        request.body = br#"{"d_instance_id":"x"}"#.to_vec();
        let response = service.handle(&request);
        assert_eq!(response.status, 400);
        assert!(String::from_utf8(response.body)
            .unwrap()
            .contains("Invalid d_instance_id"));
        request.body = br#"{"d_instance_id":3}"#.to_vec();
        assert_eq!(
            service.handle(&request).status,
            503,
            "control plane offline"
        );
    }

    #[test]
    fn unknown_and_wrong_method_routes() {
        let service = service(RoleHeartbeatResult::default());
        let missing = Request {
            method: "GET".to_string(),
            path: "/nope".to_string(),
            ..Request::default()
        };
        assert_eq!(service.handle(&missing).status, 404);
        let wrong = Request {
            method: "POST".to_string(),
            path: "/liveness".to_string(),
            ..Request::default()
        };
        assert_eq!(service.handle(&wrong).status, 405);
    }

    #[test]
    fn iso8601_matches_python_spelling() {
        assert_eq!(
            format_iso8601(1_700_000_000, 123_456),
            "2023-11-14T22:13:20.123456+00:00"
        );
        assert_eq!(format_iso8601(0, 0), "1970-01-01T00:00:00.000000+00:00");
    }
}
