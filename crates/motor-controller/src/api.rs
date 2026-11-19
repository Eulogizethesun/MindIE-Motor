// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Controller management API (`motor/controller/api_server/controller_api.py`).
//!
//! p8 batch 1 delivers the routes whose domain exists in this batch:
//! `/controller/heartbeat`, `/controller/check_instance`, `/startup`,
//! `/readiness` and `/liveness`. `handle_request` is a pure function over an
//! [`ApiRequest`] so the HTTP contract is testable without sockets; the
//! register/terminate/observability/fault-tolerance routes land in batch 2
//! together with `InstanceAssembler`, ETCD persistence and master/standby.

use std::collections::BTreeMap;

use motor_types::{HeartbeatMsg, RegisterMsg, ReregisterMsg, TerminateInstanceMsg};
use serde_json::{json, Map, Value};

use crate::instance_manager::{HeartbeatError, InstanceManager};
use crate::observability::{AlarmRecord, Observability};
use crate::recovery::PrecisionRecoveryOutcome;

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

impl ApiRequest {
    /// Build a request from an already parsed method/path/body.
    #[must_use]
    pub fn new(method: &str, path: &str, body: Option<Value>) -> Self {
        Self {
            method: method.to_string(),
            path: path.to_string(),
            query: BTreeMap::new(),
            body_valid: body.is_some(),
            body,
        }
    }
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
    /// 200 with a JSON body.
    #[must_use]
    pub fn ok(body: Value) -> Self {
        Self { status: 200, body }
    }

    /// Error body shaped like FastAPI's `HTTPException.detail`.
    #[must_use]
    pub fn detail(status: u16, detail: impl Into<Value>) -> Self {
        Self {
            status,
            body: json!({ "detail": detail.into() }),
        }
    }
}

/// Deployment shape reported by `/readiness` and `/liveness`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeployMode {
    /// `standby_config.enable_master_standby == false`.
    Standalone,
    /// Master/standby enabled.
    MasterStandby,
}

/// Role reported by the standby manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandbyRole {
    /// Serving role.
    Master,
    /// Hot standby.
    Standby,
}

/// Module health facts consumed by the probes.
pub trait ModuleHealthProvider: Send + Sync {
    /// Deployment shape.
    fn deploy_mode(&self) -> DeployMode;
    /// Current standby role; `None` before the manager is initialized.
    fn role(&self) -> Option<StandbyRole>;
    /// `overall_healthy` from `_get_controller_status`.
    fn overall_healthy(&self) -> bool;
}

/// Standalone, healthy provider used before batch 2 wires the module registry.
#[derive(Debug, Default, Clone, Copy)]
pub struct StandaloneHealth;

impl ModuleHealthProvider for StandaloneHealth {
    fn deploy_mode(&self) -> DeployMode {
        DeployMode::Standalone
    }

    fn role(&self) -> Option<StandbyRole> {
        None
    }

    fn overall_healthy(&self) -> bool {
        true
    }
}

/// Dispatch one request to the batch-1 route table.
///
/// Unknown routes return `404 {"detail":"Not Found"}` exactly like the
/// FastAPI app when a path is missing.
#[must_use]
pub fn handle_request(
    request: &ApiRequest,
    manager: &InstanceManager,
    health: &dyn ModuleHealthProvider,
) -> ApiResponse {
    let mut ports = NoopPorts;
    handle_request_with(request, manager, health, &mut ports)
}

/// Side effects behind the batch-2 routes.
pub trait ControllerPorts {
    /// `InstanceAssembler.register`; `0` accepted, `-1` rejected.
    fn register(&mut self, message: &RegisterMsg) -> i64;
    /// `InstanceAssembler.reregister`; `0` accepted, `-1` rejected.
    fn reregister(&mut self, message: &ReregisterMsg) -> i64;
    /// `complete_precision_pd_group_recovery` for `precision_alarm_clear`.
    fn terminate_precision_group(
        &mut self,
        message: &TerminateInstanceMsg,
    ) -> PrecisionRecoveryOutcome;
    /// `terminate_instance_for_recovery` for a plain terminate.
    fn terminate_instance(&mut self, message: &TerminateInstanceMsg) -> bool;
    /// `Observability.add_alarm`.
    fn add_alarm(&mut self, record: &AlarmRecord);
    /// `FaultManager.report_software_fault`.
    fn report_software_fault(&mut self, body: &Map<String, Value>) -> FaultReport;
    /// `FaultManager` / `FtRuntimeStore` status view.
    fn fault_tolerance_status(&mut self, instance_id: Option<i64>) -> Result<Value, FtError>;
    /// `FaultManager.start_user_recovery`.
    fn fault_tolerance_recover(&mut self) -> Result<RecoveryAccepted, FtError>;
    /// `observability_config.observability_enable`.
    fn observability_enabled(&self) -> bool;
    /// `fault_tolerance_config.enable_fault_tolerance`.
    fn fault_tolerance_enabled(&self) -> bool;
    /// `fault_tolerance_config.enable_dp_scale_down`.
    fn dp_scale_down_enabled(&self) -> bool;
    /// `fault_tolerance_config.enable_dp_scale_up`.
    fn dp_scale_up_enabled(&self) -> bool;
}

/// Result of a software-fault report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultReport {
    /// `FaultManager.report_software_fault(...).accepted`.
    pub accepted: bool,
    /// Rejection reason (400 body `detail.message`).
    pub reason: Option<String>,
}

/// Fault-tolerance route errors; each maps to one HTTP status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FtError {
    /// 400 with the given detail.
    BadRequest(String),
    /// 404 with the given detail.
    NotFound(String),
    /// 409 with the given detail.
    Conflict(String),
    /// 500.
    Internal(String),
}

/// Recovery acceptance payload.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecoveryAccepted {
    /// `instances` list (each item carries `action`).
    pub instances: Vec<Value>,
    /// Response message derived from the actions.
    pub message: String,
}

/// Ports used before batch 2 wired the assembler / observability / FT.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopPorts;

impl ControllerPorts for NoopPorts {
    fn register(&mut self, _message: &RegisterMsg) -> i64 {
        0
    }

    fn reregister(&mut self, _message: &ReregisterMsg) -> i64 {
        0
    }

    fn terminate_precision_group(
        &mut self,
        _message: &TerminateInstanceMsg,
    ) -> PrecisionRecoveryOutcome {
        PrecisionRecoveryOutcome::default()
    }

    fn terminate_instance(&mut self, _message: &TerminateInstanceMsg) -> bool {
        false
    }

    fn add_alarm(&mut self, _record: &AlarmRecord) {}

    fn report_software_fault(&mut self, _body: &Map<String, Value>) -> FaultReport {
        FaultReport {
            accepted: true,
            reason: None,
        }
    }

    fn fault_tolerance_status(&mut self, _instance_id: Option<i64>) -> Result<Value, FtError> {
        Ok(json!({ "phase": "DISABLED", "instances": [] }))
    }

    fn fault_tolerance_recover(&mut self) -> Result<RecoveryAccepted, FtError> {
        Err(FtError::NotFound(
            "no recoverable instance (need scaled-down state)".to_string(),
        ))
    }

    fn observability_enabled(&self) -> bool {
        false
    }

    fn fault_tolerance_enabled(&self) -> bool {
        false
    }

    fn dp_scale_down_enabled(&self) -> bool {
        false
    }

    fn dp_scale_up_enabled(&self) -> bool {
        false
    }
}

/// Dispatch one request with the batch-2 route table.
#[must_use]
pub fn handle_request_with(
    request: &ApiRequest,
    manager: &InstanceManager,
    health: &dyn ModuleHealthProvider,
    ports: &mut dyn ControllerPorts,
) -> ApiResponse {
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/controller/heartbeat") => heartbeat(request, manager),
        ("POST", "/controller/check_instance") => check_instance(request, manager),
        ("POST", "/controller/register") => register(request, ports),
        ("POST", "/controller/reregister") => reregister(request, ports),
        ("POST", "/controller/terminate_instance") => terminate_instance(request, ports),
        ("POST", "/observability/add_alarm") => add_alarm(request, ports),
        ("POST", "/controller/report_software_fault") => report_software_fault(request, ports),
        ("GET", "/controller/fault_tolerance/status") => fault_tolerance_status(request, ports),
        ("POST", "/controller/fault_tolerance/recover") => fault_tolerance_recover(ports),
        ("GET", "/startup") => ApiResponse::ok(json!({ "message": "Controller startup" })),
        ("GET", "/readiness") => readiness(health),
        ("GET", "/liveness") => liveness(health),
        _ => ApiResponse::detail(404, "Not Found"),
    }
}

fn register(request: &ApiRequest, ports: &mut dyn ControllerPorts) -> ApiResponse {
    let Some(message) = request
        .body
        .as_ref()
        .and_then(|body| serde_json::from_value::<RegisterMsg>(body.clone()).ok())
    else {
        return ApiResponse::ok(json!({ "error": "Invalid RegisterMsg format" }));
    };
    let result = ports.register(&message);
    if result == -1 {
        ApiResponse::ok(json!({ "error": "Instance already registered" }))
    } else {
        ApiResponse::ok(json!({ "result": result }))
    }
}

fn reregister(request: &ApiRequest, ports: &mut dyn ControllerPorts) -> ApiResponse {
    let Some(message) = request
        .body
        .as_ref()
        .and_then(|body| serde_json::from_value::<ReregisterMsg>(body.clone()).ok())
    else {
        return ApiResponse::ok(json!({ "error": "Invalid ReregisterMsg format" }));
    };
    let result = ports.reregister(&message);
    if result == -1 {
        ApiResponse::ok(json!({ "error": "Instance already registered" }))
    } else {
        ApiResponse::ok(json!({ "result": result }))
    }
}

fn terminate_instance(request: &ApiRequest, ports: &mut dyn ControllerPorts) -> ApiResponse {
    let Some(message) = request
        .body
        .as_ref()
        .and_then(|body| serde_json::from_value::<TerminateInstanceMsg>(body.clone()).ok())
    else {
        return ApiResponse::ok(json!({ "error": "Invalid TerminateInstanceMsg format" }));
    };
    if message.precision_alarm_clear {
        let outcome = ports.terminate_precision_group(&message);
        if !outcome.terminated {
            return ApiResponse::ok(json!({ "error": "Instance not found or terminate failed" }));
        }
        return ApiResponse::ok(success_response(
            json!({
                "precision_alarm_cleared": outcome.cleared,
                "scheduler_state_cleared": outcome.scheduler_state_cleared,
                "terminated": outcome.terminated,
                "moi": outcome.moi,
            }),
            "Success",
        ));
    }
    if !ports.terminate_instance(&message) {
        return ApiResponse::ok(json!({ "error": "Instance not found or terminate failed" }));
    }
    ApiResponse::ok(json!({ "result": "Terminate instance succeed!" }))
}

fn add_alarm(request: &ApiRequest, ports: &mut dyn ControllerPorts) -> ApiResponse {
    let Some(body) = request.body.as_ref() else {
        return ApiResponse::ok(success_response(json!({}), "Success"));
    };
    let Ok(record) = AlarmRecord::from_value(body) else {
        return ApiResponse::detail(
            500,
            json!({
                "code": 500,
                "message": "Internal server error: invalid alarm record",
                "data": {},
            }),
        );
    };
    if !ports.observability_enabled() {
        return ApiResponse::ok(success_response(json!({}), "OM is not enabled."));
    }
    ports.add_alarm(&record);
    ApiResponse::ok(success_response(json!({}), "Success"))
}

fn report_software_fault(request: &ApiRequest, ports: &mut dyn ControllerPorts) -> ApiResponse {
    if !ports.fault_tolerance_enabled() {
        return ApiResponse::ok(success_response(
            json!({}),
            "Fault tolerance is not enabled",
        ));
    }
    let Some(body) = request.body.as_ref().and_then(Value::as_object) else {
        return bad_request("missing request body", json!({}));
    };
    if body.get("engine_id").is_none() || body.get("engine_status").is_none() {
        return bad_request(
            "Missing required fields: engine_id, engine_status",
            json!({ "accepted": false, "reason": "missing engine_id or engine_status" }),
        );
    }
    let pod_ip = body.get("pod_ip").and_then(Value::as_str).unwrap_or("");
    if pod_ip.is_empty() {
        return bad_request(
            "Missing required field: pod_ip",
            json!({ "accepted": false, "reason": "missing pod_ip" }),
        );
    }
    for key in ["engine_id", "engine_status"] {
        let valid = body
            .get(key)
            .map(|value| value.as_i64().is_some())
            .unwrap_or(false);
        if !valid {
            return bad_request(
                "invalid engine_id or engine_status",
                json!({ "accepted": false, "reason": "invalid engine_id or engine_status" }),
            );
        }
    }
    if let Some(instance_id) = body.get("instance_id") {
        if instance_id.as_i64().is_none() && !instance_id.is_null() {
            return bad_request(
                "invalid instance_id",
                json!({ "accepted": false, "reason": "invalid instance_id" }),
            );
        }
    }
    let result = ports.report_software_fault(body);
    if !result.accepted {
        let reason = result
            .reason
            .unwrap_or_else(|| "software fault rejected".to_string());
        return bad_request(&reason, json!({ "accepted": false, "reason": reason }));
    }
    ApiResponse::ok(success_response(
        json!({ "accepted": true }),
        "Software fault reported successfully",
    ))
}

fn fault_tolerance_status(request: &ApiRequest, ports: &mut dyn ControllerPorts) -> ApiResponse {
    if !ports.fault_tolerance_enabled() || !ports.dp_scale_down_enabled() {
        return ApiResponse::ok(success_response(
            json!({ "phase": "DISABLED", "instances": [] }),
            "Success",
        ));
    }
    let raw = request.query.get("instance_id");
    let instance_id = match raw {
        None => None,
        Some(text) => match text.trim().parse::<i64>() {
            Ok(id) => Some(id),
            Err(_) => {
                return ApiResponse::detail(400, "instance_id must be an integer");
            }
        },
    };
    match ports.fault_tolerance_status(instance_id) {
        Ok(data) => ApiResponse::ok(success_response(data, "Success")),
        Err(FtError::BadRequest(detail)) => ApiResponse::detail(400, detail),
        Err(FtError::NotFound(detail)) => ApiResponse::detail(404, detail),
        Err(FtError::Conflict(detail)) => ApiResponse::detail(409, detail),
        Err(FtError::Internal(detail)) => ApiResponse::detail(500, detail),
    }
}

fn fault_tolerance_recover(ports: &mut dyn ControllerPorts) -> ApiResponse {
    if !ports.fault_tolerance_enabled() || !ports.dp_scale_down_enabled() {
        return ApiResponse::detail(400, "DP scale-down is not enabled");
    }
    if !ports.dp_scale_up_enabled() {
        return ApiResponse::detail(400, "DP scale-up is not enabled");
    }
    match ports.fault_tolerance_recover() {
        Ok(accepted) => ApiResponse::ok(success_response(
            json!({ "instances": accepted.instances }),
            &accepted.message,
        )),
        Err(FtError::BadRequest(detail)) => ApiResponse::detail(400, detail),
        Err(FtError::NotFound(detail)) => ApiResponse::detail(404, detail),
        Err(FtError::Conflict(detail)) => ApiResponse::detail(409, detail),
        Err(FtError::Internal(detail)) => ApiResponse::detail(500, detail),
    }
}

/// `format_success_response`.
#[must_use]
pub fn success_response(data: Value, message: &str) -> Value {
    json!({ "code": 200, "message": message, "data": data })
}

fn bad_request(message: &str, data: Value) -> ApiResponse {
    ApiResponse::detail(
        400,
        json!({ "code": 400, "message": message, "data": data }),
    )
}

/// One raw HTTP response (observability API serves JSON and Prometheus text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceResponse {
    /// HTTP status.
    pub status: u16,
    /// `Content-Type`.
    pub content_type: &'static str,
    /// Response body.
    pub body: String,
}

impl ServiceResponse {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.to_string(),
        }
    }

    fn text(body: String) -> Self {
        Self {
            status: 200,
            content_type: "text/plain; charset=utf-8",
            body,
        }
    }
}

/// Observability API ports (`/observability/**`).
pub trait ObservabilityApi {
    /// `observability_config.observability_enable`.
    fn enabled(&self) -> bool;
    /// `InventoryCollector.collect_inventory`.
    fn inventory(&mut self) -> Result<Value, String>;
    /// `Observability.get_metrics`.
    fn metrics(&mut self, metrics_type: &str, role: Option<&str>) -> Result<String, String>;
    /// `Observability.get_alarms`.
    fn alarms(&mut self, source_id: &str) -> Result<Vec<Vec<Value>>, String>;
}

/// Dispatch one observability-API request.
#[must_use]
pub fn handle_observability_request(
    request: &ApiRequest,
    api: &mut dyn ObservabilityApi,
) -> ServiceResponse {
    if !api.enabled() {
        return ServiceResponse::json(
            500,
            json!({ "detail": { "code": 500, "message": "Observability is not enabled.", "data": {} } }),
        );
    }
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/observability/inventory") => match api.inventory() {
            Ok(data) => ServiceResponse::json(200, success_response(data, "success")),
            Err(error) => ServiceResponse::json(
                500,
                json!({ "detail": { "code": 500, "message": format!("Internal server error: {error}"), "data": {} } }),
            ),
        },
        ("GET", "/observability/metrics") => {
            let metrics_type = request
                .query
                .get("type")
                .map(|value| value.trim().to_string())
                .unwrap_or_else(|| "full".to_string());
            let role = request
                .query
                .get("role")
                .map(|value| value.trim().to_string());
            match api.metrics(&metrics_type, role.as_deref()) {
                Ok(text) => ServiceResponse::text(text),
                Err(error) => ServiceResponse::json(
                    500,
                    json!({ "detail": { "code": 500, "message": format!("Internal server error: {error}"), "data": {} } }),
                ),
            }
        }
        ("GET", "/observability/alarms") => {
            let source_id = request.query.get("source_id").cloned().unwrap_or_default();
            match api.alarms(&source_id) {
                Ok(alarms) => {
                    let total: usize = alarms.iter().map(Vec::len).sum();
                    ServiceResponse::json(
                        200,
                        success_response(json!({ "total": total, "alarms": alarms }), "Success"),
                    )
                }
                Err(error) => ServiceResponse::json(
                    500,
                    json!({ "detail": { "code": 500, "message": format!("Internal server error: {error}"), "data": {} } }),
                ),
            }
        }
        _ => ServiceResponse::json(404, json!({ "detail": "Not Found" })),
    }
}

/// Convenience wrapper that implements [`ObservabilityApi`] over
/// [`Observability`] and a static inventory list.
pub struct ObservabilityService<'a> {
    /// Alarm store + metrics proxy.
    pub observability: &'a mut Observability,
    /// Whether the API is enabled.
    pub enabled: bool,
    /// Inventory rows (cluster collectors land in p17).
    pub inventory: Vec<crate::observability::InventoryInstance>,
}

impl ObservabilityApi for ObservabilityService<'_> {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn inventory(&mut self) -> Result<Value, String> {
        Ok(crate::observability::inventory_response(
            &self.inventory,
            Map::new(),
        ))
    }

    fn metrics(&mut self, metrics_type: &str, role: Option<&str>) -> Result<String, String> {
        Ok(self.observability.get_metrics(metrics_type, role))
    }

    fn alarms(&mut self, source_id: &str) -> Result<Vec<Vec<Value>>, String> {
        Ok(self.observability.get_alarms(source_id))
    }
}

fn heartbeat(request: &ApiRequest, manager: &InstanceManager) -> ApiResponse {
    if !request.body_valid {
        return ApiResponse::ok(json!({ "error": "Invalid HeartbeatMsg format" }));
    }
    let message: HeartbeatMsg = match request
        .body
        .as_ref()
        .and_then(|body| serde_json::from_value(body.clone()).ok())
    {
        Some(message) => message,
        None => return ApiResponse::ok(json!({ "error": "Invalid HeartbeatMsg format" })),
    };
    match manager.handle_heartbeat(Some(&message)) {
        Ok(success) => ApiResponse::ok(json!({
            "result": [success, if success { 200 } else { 500 }]
        })),
        // Python raises `HTTPException(503)` / `HTTPException(500)` without a
        // detail argument, so FastAPI fills in the status phrase.
        Err(HeartbeatError::ReRegister) => ApiResponse::detail(503, "Service Unavailable"),
        Err(HeartbeatError::UpdateFailed | HeartbeatError::TransitionFailed) => {
            ApiResponse::detail(500, "Internal Server Error")
        }
    }
}

fn check_instance(request: &ApiRequest, manager: &InstanceManager) -> ApiResponse {
    let Some(body) = request.body.as_ref().and_then(Value::as_object) else {
        return ApiResponse::ok(json!({ "error": "Invalid instance_id" }));
    };
    let Some(instance_id) = body.get("instance_id").and_then(Value::as_i64) else {
        return ApiResponse::ok(json!({ "error": "Invalid instance_id" }));
    };
    if body
        .get("instance_id")
        .is_some_and(|value| value.is_boolean())
    {
        return ApiResponse::ok(json!({ "error": "Invalid instance_id" }));
    }
    ApiResponse::ok(json!({ "exists": manager.get_instance(instance_id).is_some() }))
}

fn readiness(health: &dyn ModuleHealthProvider) -> ApiResponse {
    if !health.overall_healthy() {
        return ApiResponse::detail(
            503,
            json!({ "message": "Controller is not ready", "reason": "Overall not healthy" }),
        );
    }
    if health.deploy_mode() == DeployMode::MasterStandby
        && health.role() != Some(StandbyRole::Master)
    {
        return ApiResponse::detail(
            503,
            json!({ "message": "Controller is not ready", "reason": "Not master" }),
        );
    }
    ApiResponse::ok(json!({ "message": "Controller is ready" }))
}

fn liveness(health: &dyn ModuleHealthProvider) -> ApiResponse {
    if !health.overall_healthy() {
        return ApiResponse::detail(
            503,
            json!({ "message": "Controller is not alive", "reason": "Overall not healthy" }),
        );
    }
    ApiResponse::ok(json!({ "message": "Controller is alive" }))
}
