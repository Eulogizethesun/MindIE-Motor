// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduler server adapter (`motor/coordinator/scheduler/runtime/scheduler_server.py`).
//!
//! Ports the control-plane half that p12 owns:
//!
//! * the request dispatcher for the eight frozen request types, including the
//!   circuit-breaker report / agent-status relay and the precision-sampling
//!   admission bridge;
//! * the in-process `apply_refresh` path (instance manager refresh → workload
//!   SHM snapshot → PUB instance-change notification);
//! * the incremental `{"event": "add"|"del", "instances": [...]}` PUB delta;
//! * the ROUTER frontend adapter (runtime feature).
//!
//! Scheduling policy (`Scheduler` in Python) stays in p13; this crate reaches
//! it through [`PrecisionOps`] so the wire contract can be exercised without
//! the policy layer. SHM/PUB/HTTP-side effects are ports
//! ([`WorkloadPublisher`], [`EventPublisher`], [`RecoveryScheduler`]); the
//! production implementations live in the `runtime` half of this module.

use std::collections::BTreeMap;

use motor_coordinator_domain::circuit_breaker::CircuitBreakerManager;
use motor_coordinator_domain::instance_manager::{InstanceManager, RefreshEvent};
use motor_coordinator_domain::instance_status::build_instance_status_response;
use motor_coordinator_domain::precision_sample::SampleAdmissionTable;
use motor_protocol::{MsgValue, SchedulerRequest, SchedulerResponse};
use motor_types::Instance;

use super::instance_version_seq::OwnerEntry;
use super::scheduler_client::{role_of, ALL_ROLES};
use super::wire;
use super::zmq_protocol::{SchedulerRequestType, SchedulerResponseType};

/// One precision result recorded by a worker.
#[derive(Debug, Clone, PartialEq)]
pub struct PrecisionResult {
    pub p_instance_id: Option<i64>,
    pub d_instance_id: i64,
    pub has_issue: bool,
    pub threshold: i64,
    pub clear_threshold: i64,
    pub check_valid: bool,
}

/// One finish-precision-action request.
#[derive(Debug, Clone, PartialEq)]
pub struct PrecisionAction {
    pub p_instance_id: Option<i64>,
    pub d_instance_id: i64,
    pub action_token: String,
    pub action_type: String,
    pub success: bool,
    pub alarm_moi: Option<String>,
    pub auto_recovery_cleared: bool,
}

/// Bridge to the p13 scheduler policy layer.
///
/// Only the four precision-admission calls cross the boundary here; the
/// scheduling/arbitration surface of `Scheduler` is p13's own delivery.
pub trait PrecisionOps {
    /// Record one precision result and return the scheduler's response body.
    fn record_result(&mut self, result: &PrecisionResult) -> MsgValue;
    /// Finish one precision action; `true` when it was applied.
    fn finish_action(&mut self, action: &PrecisionAction) -> bool;
    /// Dismiss the precision alarm state for one decode instance.
    fn dismiss_alarm(&mut self, p_instance_id: Option<i64>, d_instance_id: i64) -> bool;
}

/// Default bridge: the policy layer is not wired yet, so nothing is applied.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopPrecision;

impl PrecisionOps for NoopPrecision {
    fn record_result(&mut self, _result: &PrecisionResult) -> MsgValue {
        MsgValue::Map(vec![])
    }

    fn finish_action(&mut self, _action: &PrecisionAction) -> bool {
        false
    }

    fn dismiss_alarm(&mut self, _p_instance_id: Option<i64>, _d_instance_id: i64) -> bool {
        false
    }
}

/// Workload-SHM side effects used by `apply_refresh` and the BLOCKED gate.
pub trait WorkloadPublisher {
    /// Advertised workload SHM name, if the segment exists.
    fn shm_name(&self) -> Option<&str> {
        None
    }

    /// Advertised KV-usage SHM name (published by the Obs collector).
    fn kv_usage_shm_name(&self) -> Option<&str> {
        None
    }

    /// Advertised scheduling-metrics SHM name.
    fn sched_metrics_shm_name(&self) -> Option<&str> {
        None
    }

    /// Current published `instance_version` (`0` when absent).
    fn instance_version(&self) -> i64 {
        0
    }

    /// Mirror circuit-breaker OPEN/CLOSED onto the SHM BLOCKED flags.
    ///
    /// # Errors
    /// A native write failure; the dispatcher queues a retry.
    fn set_blocked(&mut self, instance_id: i64, blocked: bool) -> Result<(), String>;

    /// Publish a full membership snapshot.
    ///
    /// # Errors
    /// A native write failure; the dispatcher retries on the heartbeat tick.
    fn write_snapshot(&mut self, live: &[OwnerEntry]) -> Result<(), String>;
}

/// PUB side effects. Delivery is best-effort (PUB does not queue), so the
/// Python reference logs and moves on; the port has no error channel.
pub trait EventPublisher {
    fn publish_circuit_breaker(&mut self, instance_id: i64, state: &str);
    fn publish_agent_status(&mut self, session_id: &str, state: &str, epoch: Option<i64>);
    fn publish_instance_changed(&mut self, version: i64, delta: Option<MsgValue>);
}

/// Recovery-timer side effects of a tripped circuit breaker.
pub trait RecoveryScheduler {
    fn schedule(&mut self, instance_id: i64, timeout: f64);
    fn cancel(&mut self, instance_id: i64);
}

/// `_SchedulerRequestDispatcher` with ports instead of an event loop.
pub struct SchedulerRequestDispatcher {
    instance_manager: InstanceManager,
    circuit_breaker: CircuitBreakerManager,
    admission: SampleAdmissionTable,
    workload: Option<Box<dyn WorkloadPublisher>>,
    publisher: Option<Box<dyn EventPublisher>>,
    recovery: Option<Box<dyn RecoveryScheduler>>,
    precision: Box<dyn PrecisionOps>,
    snapshot_dirty: bool,
    pending_blocked: BTreeMap<i64, bool>,
    pending_blocked_pub: BTreeMap<i64, &'static str>,
}

impl SchedulerRequestDispatcher {
    /// Dispatcher without any side-effect port.
    #[must_use]
    pub fn new(instance_manager: InstanceManager, circuit_breaker: CircuitBreakerManager) -> Self {
        Self {
            instance_manager,
            circuit_breaker,
            admission: SampleAdmissionTable::new(),
            workload: None,
            publisher: None,
            recovery: None,
            precision: Box::new(NoopPrecision),
            snapshot_dirty: false,
            pending_blocked: BTreeMap::new(),
            pending_blocked_pub: BTreeMap::new(),
        }
    }

    /// Attach the workload-SHM writer.
    #[must_use]
    pub fn with_workload(mut self, workload: Box<dyn WorkloadPublisher>) -> Self {
        self.workload = Some(workload);
        self
    }

    /// Attach the PUB publisher.
    #[must_use]
    pub fn with_publisher(mut self, publisher: Box<dyn EventPublisher>) -> Self {
        self.publisher = Some(publisher);
        self
    }

    /// Attach the recovery-timer scheduler.
    #[must_use]
    pub fn with_recovery(mut self, recovery: Box<dyn RecoveryScheduler>) -> Self {
        self.recovery = Some(recovery);
        self
    }

    /// Attach the p13 policy bridge.
    #[must_use]
    pub fn with_precision(mut self, precision: Box<dyn PrecisionOps>) -> Self {
        self.precision = precision;
        self
    }

    /// Borrow the instance manager (the HTTP refresh path needs it).
    #[must_use]
    pub fn instance_manager(&self) -> &InstanceManager {
        &self.instance_manager
    }

    /// Borrow the circuit-breaker pool.
    #[must_use]
    pub fn circuit_breaker(&self) -> &CircuitBreakerManager {
        &self.circuit_breaker
    }

    /// Dispatch one control-plane request.
    pub fn dispatch(&mut self, request: &SchedulerRequest) -> SchedulerResponse {
        match SchedulerRequestType::from_wire(&request.request_type) {
            Some(SchedulerRequestType::GetAvailableInstances) => {
                self.handle_get_available_instances(request)
            }
            Some(SchedulerRequestType::GetInstanceStatus) => {
                self.handle_get_instance_status(request)
            }
            Some(SchedulerRequestType::ConfirmSample) => self.handle_confirm_sample(request),
            Some(SchedulerRequestType::RecordPrecisionResult) => {
                self.handle_record_precision_result(request)
            }
            Some(SchedulerRequestType::FinishPrecisionAction) => {
                self.handle_finish_precision_action(request)
            }
            Some(SchedulerRequestType::DismissPrecisionAlarmState) => {
                self.handle_dismiss_precision_alarm_state(request)
            }
            Some(SchedulerRequestType::CircuitBreakerReport) => {
                self.handle_circuit_breaker_report(request)
            }
            Some(SchedulerRequestType::AgentStatusNotify) => {
                self.handle_agent_status_notify(request)
            }
            None => error_response(
                &request.request_id,
                format!("Unknown request type: {}", request.request_type),
            ),
        }
    }

    fn handle_get_available_instances(&mut self, request: &SchedulerRequest) -> SchedulerResponse {
        let role = match wire::map_get(&request.data, "role") {
            None | Some(MsgValue::Nil) => None,
            Some(MsgValue::Str(text)) if text.is_empty() => None,
            Some(MsgValue::Str(text)) => match role_of(text) {
                Some(role) => Some(role),
                None => {
                    return error_response(&request.request_id, format!("Invalid role: {text}"))
                }
            },
            Some(other) => {
                return error_response(&request.request_id, format!("Invalid role: {other:?}"))
            }
        };
        let available = self.instance_manager.get_available_instances(role);
        let mut instances = Vec::with_capacity(available.len());
        for instance in available.values() {
            let Ok(json) = serde_json::to_value(instance) else {
                return error_response(
                    &request.request_id,
                    "Failed to serialize instance list".to_string(),
                );
            };
            instances.push(wire::json_to_msgvalue(&json));
        }
        let mut data = vec![("instances".to_string(), MsgValue::Array(instances))];
        if let Some(name) = self.workload.as_ref().and_then(|writer| writer.shm_name()) {
            data.push((
                "workload_shm_name".to_string(),
                MsgValue::Str(name.to_string()),
            ));
        }
        if let Some(name) = self
            .workload
            .as_ref()
            .and_then(|writer| writer.kv_usage_shm_name())
        {
            data.push((
                "kv_usage_shm_name".to_string(),
                MsgValue::Str(name.to_string()),
            ));
        }
        if let Some(name) = self
            .workload
            .as_ref()
            .and_then(|writer| writer.sched_metrics_shm_name())
        {
            data.push((
                "sched_metrics_shm_name".to_string(),
                MsgValue::Str(name.to_string()),
            ));
        }
        success_response(&request.request_id, MsgValue::Map(data))
    }

    fn handle_get_instance_status(&mut self, request: &SchedulerRequest) -> SchedulerResponse {
        let status =
            build_instance_status_response(&self.instance_manager, Some(&self.circuit_breaker));
        let Ok(json) = serde_json::to_value(status) else {
            return error_response(
                &request.request_id,
                "Failed to serialize instance status".to_string(),
            );
        };
        success_response(&request.request_id, wire::json_to_msgvalue(&json))
    }

    fn handle_confirm_sample(&mut self, request: &SchedulerRequest) -> SchedulerResponse {
        let data = &request.data;
        let (Some(d_instance), Some(now), Some(interval)) = (
            wire::map_get(data, "d_instance_id"),
            wire::map_get(data, "now"),
            wire::map_get(data, "interval_seconds"),
        ) else {
            return error_response(
                &request.request_id,
                "Missing d_instance_id, now, or interval_seconds in request data",
            );
        };
        let (Some(d_id), Some(now), Some(interval)) = (
            wire::msg_int(d_instance),
            wire::msg_float(now),
            wire::msg_float(interval),
        ) else {
            return error_response(
                &request.request_id,
                "Invalid confirm_sample fields: non-numeric value",
            );
        };
        let confirmed = self.admission.claim(d_id, now, interval);
        success_response(
            &request.request_id,
            MsgValue::Map(vec![("confirmed".to_string(), MsgValue::Bool(confirmed))]),
        )
    }

    fn handle_record_precision_result(&mut self, request: &SchedulerRequest) -> SchedulerResponse {
        let data = &request.data;
        let required = [
            "d_instance_id",
            "has_issue",
            "threshold",
            "clear_threshold",
            "check_valid",
        ];
        if required
            .iter()
            .any(|key| wire::map_get(data, key).is_none())
        {
            return error_response(
                &request.request_id,
                "Missing d_instance_id, has_issue, threshold, clear_threshold, or check_valid",
            );
        }
        let Some(d_instance_id) = wire::map_get(data, "d_instance_id").and_then(wire::msg_int)
        else {
            return error_response(
                &request.request_id,
                "Invalid record_precision_result fields: invalid d_instance_id",
            );
        };
        let (Some(threshold), Some(clear_threshold)) = (
            wire::map_get(data, "threshold").and_then(wire::msg_int),
            wire::map_get(data, "clear_threshold").and_then(wire::msg_int),
        ) else {
            return error_response(
                &request.request_id,
                "Invalid record_precision_result fields: invalid threshold",
            );
        };
        let has_issue = wire::map_get(data, "has_issue").is_some_and(wire::python_truthy);
        let check_valid = wire::map_get(data, "check_valid").is_some_and(wire::python_truthy);
        let p_instance_id = match wire::map_get(data, "p_instance_id") {
            None | Some(MsgValue::Nil) => None,
            Some(value) => match wire::msg_int(value) {
                Some(id) => Some(id),
                None => return error_response(&request.request_id, "Invalid p_instance_id"),
            },
        };
        let result = self.precision.record_result(&PrecisionResult {
            p_instance_id,
            d_instance_id,
            has_issue,
            threshold,
            clear_threshold,
            check_valid,
        });
        success_response(&request.request_id, result)
    }

    fn handle_finish_precision_action(&mut self, request: &SchedulerRequest) -> SchedulerResponse {
        let data = &request.data;
        let action_token = wire::map_get(data, "action_token");
        let d_instance = wire::map_get(data, "d_instance_id");
        if d_instance.is_none() || !action_token.is_some_and(wire::python_truthy) {
            return error_response(
                &request.request_id,
                "Missing d_instance_id or action_token in request data",
            );
        }
        let Some(d_instance_id) = d_instance.and_then(wire::msg_int) else {
            return error_response(
                &request.request_id,
                "Invalid finish_precision_action fields: invalid d_instance_id",
            );
        };
        let Some(action_token) = action_token else {
            return error_response(
                &request.request_id,
                "Missing d_instance_id or action_token in request data",
            );
        };
        let p_instance_id = match wire::map_get(data, "p_instance_id") {
            None | Some(MsgValue::Nil) => None,
            Some(value) => match wire::msg_int(value) {
                Some(id) => Some(id),
                None => return error_response(&request.request_id, "Invalid p_instance_id"),
            },
        };
        let action_type = wire::map_get(data, "action_type")
            .filter(|value| wire::python_truthy(value))
            .map_or_else(|| "raise".to_string(), wire::python_str);
        let success = wire::map_get(data, "success").is_none_or(wire::python_truthy);
        let alarm_moi = match wire::map_get(data, "alarm_moi") {
            None | Some(MsgValue::Nil) => None,
            Some(value) => Some(wire::python_str(value)),
        };
        let auto_recovery_cleared =
            wire::map_get(data, "auto_recovery_cleared").is_some_and(wire::python_truthy);
        let finished = self.precision.finish_action(&PrecisionAction {
            p_instance_id,
            d_instance_id,
            action_token: wire::python_str(action_token),
            action_type,
            success,
            alarm_moi,
            auto_recovery_cleared,
        });
        success_response(
            &request.request_id,
            MsgValue::Map(vec![("finished".to_string(), MsgValue::Bool(finished))]),
        )
    }

    fn handle_dismiss_precision_alarm_state(
        &mut self,
        request: &SchedulerRequest,
    ) -> SchedulerResponse {
        let data = &request.data;
        let Some(d_instance_id) = wire::map_get(data, "d_instance_id") else {
            return error_response(&request.request_id, "Missing d_instance_id in request data");
        };
        let Some(d_instance_id) = wire::msg_int(d_instance_id) else {
            return error_response(
                &request.request_id,
                "Invalid dismiss_precision_alarm_state fields: invalid d_instance_id",
            );
        };
        let p_instance_id = match wire::map_get(data, "p_instance_id") {
            None | Some(MsgValue::Nil) => None,
            Some(value) => match wire::msg_int(value) {
                Some(id) if id > 0 => Some(id),
                Some(_) => None,
                None => return error_response(&request.request_id, "Invalid p_instance_id"),
            },
        };
        let dismissed = self.precision.dismiss_alarm(p_instance_id, d_instance_id);
        success_response(
            &request.request_id,
            MsgValue::Map(vec![("dismissed".to_string(), MsgValue::Bool(dismissed))]),
        )
    }

    fn handle_circuit_breaker_report(&mut self, request: &SchedulerRequest) -> SchedulerResponse {
        let data = &request.data;
        let Some(instance_id) = wire::map_get(data, "instance_id") else {
            return error_response(
                &request.request_id,
                "Missing instance_id in circuit breaker report",
            );
        };
        let Some(instance_id) = wire::msg_int(instance_id) else {
            return error_response(&request.request_id, "Invalid instance_id");
        };
        let event = wire::map_get(data, "event")
            .and_then(wire::as_str)
            .unwrap_or_default();
        match event {
            "failure" => {
                let (should_trip, timeout) = self.circuit_breaker.process_failure(instance_id);
                if should_trip {
                    let landed = self.set_blocked(instance_id, true);
                    self.schedule_recovery(instance_id, timeout);
                    if landed {
                        self.publish_circuit_breaker(instance_id, "open");
                    }
                }
            }
            "success" => {
                let recovered = self.circuit_breaker.process_success(instance_id);
                if recovered {
                    let landed = self.set_blocked(instance_id, false);
                    self.cancel_recovery(instance_id);
                    if landed {
                        self.publish_circuit_breaker(instance_id, "closed");
                    }
                }
            }
            other => {
                return error_response(
                    &request.request_id,
                    format!("Unknown circuit breaker event: {other}"),
                )
            }
        }
        success_response(&request.request_id, MsgValue::Map(vec![]))
    }

    fn handle_agent_status_notify(&mut self, request: &SchedulerRequest) -> SchedulerResponse {
        let data = &request.data;
        let session_id = wire::map_get(data, "session_id")
            .and_then(wire::as_str)
            .filter(|text| !text.is_empty());
        let state = wire::map_get(data, "state")
            .and_then(wire::as_str)
            .filter(|text| !text.is_empty());
        let (Some(session_id), Some(state)) = (session_id, state) else {
            return success_response(
                &request.request_id,
                MsgValue::Map(vec![
                    ("relayed".to_string(), MsgValue::Bool(false)),
                    ("reason".to_string(), MsgValue::Str("invalid".to_string())),
                ]),
            );
        };
        if state != "finalize" {
            return success_response(
                &request.request_id,
                MsgValue::Map(vec![
                    ("relayed".to_string(), MsgValue::Bool(false)),
                    (
                        "reason".to_string(),
                        MsgValue::Str("observability_only".to_string()),
                    ),
                ]),
            );
        }
        let epoch = match wire::map_get(data, "epoch") {
            Some(MsgValue::Int(number)) => Some(*number),
            Some(MsgValue::UInt(number)) => i64::try_from(*number).ok(),
            _ => None,
        };
        if let Some(publisher) = self.publisher.as_mut() {
            publisher.publish_agent_status(session_id, state, epoch);
        }
        success_response(
            &request.request_id,
            MsgValue::Map(vec![("relayed".to_string(), MsgValue::Bool(true))]),
        )
    }

    /// Apply an instance refresh in process: manager → SHM snapshot → PUB.
    ///
    /// Returns whether membership changed. A SHM snapshot failure is returned
    /// as an error and retried on the next heartbeat tick, matching Python.
    ///
    /// # Errors
    /// Invalid refresh payloads and workload-SHM write failures.
    pub fn apply_refresh(
        &mut self,
        event: RefreshEvent,
        instances: &[Instance],
    ) -> Result<bool, String> {
        let mut shm_closed_ids = Vec::new();
        let (changed, removed_ids) = self
            .instance_manager
            .refresh_instances(event, instances)
            .map_err(|error| error.to_string())?;
        match event {
            RefreshEvent::Set => {
                for instance_id in removed_ids {
                    self.clear_instance_circuit_breaker(instance_id, &mut shm_closed_ids);
                }
            }
            RefreshEvent::Del => {
                for instance in instances {
                    self.clear_instance_circuit_breaker(instance.id, &mut shm_closed_ids);
                }
            }
            RefreshEvent::Add | RefreshEvent::Pause | RefreshEvent::Resume => {}
        }
        if (changed || self.snapshot_dirty) && self.workload.is_some() {
            self.snapshot_dirty = true;
            let live = collect_owner_entries(&self.instance_manager);
            if let Some(workload) = self.workload.as_mut() {
                workload.write_snapshot(&live)?;
            }
            self.snapshot_dirty = false;
        }
        if changed {
            self.publish_instance_changed(event, instances);
        }
        for instance_id in shm_closed_ids {
            self.publish_circuit_breaker(instance_id, "closed");
        }
        Ok(changed)
    }

    /// Build the incremental PUB delta for ADD/DEL; `None` for other events.
    #[must_use]
    pub fn build_instance_delta(event: RefreshEvent, instances: &[Instance]) -> Option<MsgValue> {
        let event_text = match event {
            RefreshEvent::Add => "add",
            RefreshEvent::Del => "del",
            RefreshEvent::Set | RefreshEvent::Pause | RefreshEvent::Resume => return None,
        };
        if instances.is_empty() {
            return None;
        }
        let mut payload = Vec::with_capacity(instances.len());
        for instance in instances {
            let Ok(json) = serde_json::to_value(instance) else {
                return None;
            };
            payload.push(wire::json_to_msgvalue(&json));
        }
        Some(MsgValue::Map(vec![
            ("event".to_string(), MsgValue::Str(event_text.to_string())),
            ("instances".to_string(), MsgValue::Array(payload)),
        ]))
    }

    fn publish_instance_changed(&mut self, event: RefreshEvent, instances: &[Instance]) {
        let version = self
            .workload
            .as_ref()
            .map_or(0, |workload| workload.instance_version());
        let delta = Self::build_instance_delta(event, instances);
        if let Some(publisher) = self.publisher.as_mut() {
            publisher.publish_instance_changed(version, delta);
        }
    }

    fn publish_circuit_breaker(&mut self, instance_id: i64, state: &str) {
        if let Some(publisher) = self.publisher.as_mut() {
            publisher.publish_circuit_breaker(instance_id, state);
        }
    }

    fn schedule_recovery(&mut self, instance_id: i64, timeout: f64) {
        if let Some(recovery) = self.recovery.as_mut() {
            recovery.schedule(instance_id, timeout);
        }
    }

    fn cancel_recovery(&mut self, instance_id: i64) {
        if let Some(recovery) = self.recovery.as_mut() {
            recovery.cancel(instance_id);
        }
    }

    /// Mirror BLOCKED onto SHM; `false` means the write failed and was queued.
    fn set_blocked(&mut self, instance_id: i64, blocked: bool) -> bool {
        let Some(workload) = self.workload.as_mut() else {
            return true;
        };
        match workload.set_blocked(instance_id, blocked) {
            Ok(()) => {
                self.pending_blocked.remove(&instance_id);
                self.pending_blocked_pub.remove(&instance_id);
                true
            }
            Err(_) => {
                self.pending_blocked.insert(instance_id, blocked);
                self.pending_blocked_pub
                    .insert(instance_id, if blocked { "open" } else { "closed" });
                false
            }
        }
    }

    fn clear_instance_circuit_breaker(&mut self, instance_id: i64, shm_closed_ids: &mut Vec<i64>) {
        self.circuit_breaker.clear_instance(instance_id);
        self.cancel_recovery(instance_id);
        if self.set_blocked(instance_id, false) {
            shm_closed_ids.push(instance_id);
        }
    }

    /// Retry queued BLOCKED writes; returns the states now safe to publish.
    pub fn retry_pending_blocked(&mut self) -> Vec<(i64, &'static str)> {
        let mut flushed = Vec::new();
        for (instance_id, blocked) in self.pending_blocked.clone() {
            let Some(workload) = self.workload.as_mut() else {
                return flushed;
            };
            if workload.set_blocked(instance_id, blocked).is_ok() {
                self.pending_blocked.remove(&instance_id);
                let state = self
                    .pending_blocked_pub
                    .remove(&instance_id)
                    .unwrap_or(if blocked { "open" } else { "closed" });
                flushed.push((instance_id, state));
            }
        }
        flushed
    }

    /// Heartbeat drain: land queued BLOCKED writes, then publish them.
    pub fn retry_pending_blocked_and_publish(&mut self) {
        for (instance_id, state) in self.retry_pending_blocked() {
            self.publish_circuit_breaker(instance_id, state);
        }
    }

    /// Retry a snapshot write that previously failed.
    pub fn retry_dirty_snapshot(&mut self) {
        if !self.snapshot_dirty {
            return;
        }
        let live = collect_owner_entries(&self.instance_manager);
        if let Some(workload) = self.workload.as_mut() {
            if workload.write_snapshot(&live).is_ok() {
                self.snapshot_dirty = false;
            }
        }
    }
}

/// Live workload-SHM entries for every available endpoint.
///
/// Mirrors `_collect_entries_and_slot_map`: role order E/P/D/U, endpoint
/// iteration order inside each instance, role byte from the pool (never from
/// the instance string).
#[must_use]
pub fn collect_owner_entries(instance_manager: &InstanceManager) -> Vec<OwnerEntry> {
    let mut entries = Vec::new();
    for role in ALL_ROLES {
        for instance in instance_manager
            .get_available_instances(Some(role))
            .values()
        {
            for pod_endpoints in instance.endpoints.values() {
                for endpoint in pod_endpoints.values() {
                    let (Ok(instance_id), Ok(endpoint_id)) =
                        (i32::try_from(instance.id), i32::try_from(endpoint.id))
                    else {
                        continue;
                    };
                    entries.push(OwnerEntry::new(
                        instance_id,
                        endpoint_id,
                        role,
                        endpoint.workload.active_tokens,
                    ));
                }
            }
        }
    }
    entries
}

fn success_response(request_id: &str, data: MsgValue) -> SchedulerResponse {
    SchedulerResponse {
        response_type: SchedulerResponseType::Success.as_str().to_string(),
        request_id: request_id.to_string(),
        data: Some(data),
        error: None,
    }
}

fn error_response(request_id: &str, error: impl Into<String>) -> SchedulerResponse {
    SchedulerResponse {
        response_type: SchedulerResponseType::Error.as_str().to_string(),
        request_id: request_id.to_string(),
        data: None,
        error: Some(error.into()),
    }
}

/// Production workload-SHM writer port over the batch-1 owner.
#[cfg(feature = "runtime")]
pub struct ShmWorkloadPublisher {
    owner: super::workload_shm::WorkloadSharedMemoryOwner,
}

#[cfg(feature = "runtime")]
impl ShmWorkloadPublisher {
    /// Adopt an already-created owner.
    #[must_use]
    pub fn new(owner: super::workload_shm::WorkloadSharedMemoryOwner) -> Self {
        Self { owner }
    }
}

#[cfg(feature = "runtime")]
impl WorkloadPublisher for ShmWorkloadPublisher {
    fn shm_name(&self) -> Option<&str> {
        Some(self.owner.shm_name())
    }

    fn instance_version(&self) -> i64 {
        i64::try_from(self.owner.instance_version()).unwrap_or(i64::MAX)
    }

    fn set_blocked(&mut self, instance_id: i64, blocked: bool) -> Result<(), String> {
        let instance_id =
            i32::try_from(instance_id).map_err(|_| "instance id out of SHM range".to_string())?;
        self.owner.set_blocked(instance_id, blocked);
        Ok(())
    }

    fn write_snapshot(&mut self, live: &[OwnerEntry]) -> Result<(), String> {
        self.owner
            .write_snapshot(live)
            .map(|_stats| ())
            .map_err(|error| error.to_string())
    }
}

/// Production PUB port over the batch-1 publisher.
#[cfg(feature = "runtime")]
pub struct ZmqEventPublisher {
    publisher: crate::bindings::Publisher,
}

#[cfg(feature = "runtime")]
impl ZmqEventPublisher {
    /// Wrap a bound publisher.
    #[must_use]
    pub fn new(publisher: crate::bindings::Publisher) -> Self {
        Self { publisher }
    }
}

#[cfg(feature = "runtime")]
impl EventPublisher for ZmqEventPublisher {
    fn publish_circuit_breaker(&mut self, instance_id: i64, state: &str) {
        let payload = MsgValue::Map(vec![
            ("instance_id".to_string(), MsgValue::Int(instance_id)),
            ("state".to_string(), MsgValue::Str(state.to_string())),
        ]);
        let _ = self.publisher.publish(
            super::zmq_protocol::CIRCUIT_BREAKER_TOPIC,
            vec![motor_protocol::encode_msgvalue(&payload)],
        );
    }

    fn publish_agent_status(&mut self, session_id: &str, state: &str, epoch: Option<i64>) {
        let mut payload = vec![
            (
                "session_id".to_string(),
                MsgValue::Str(session_id.to_string()),
            ),
            ("state".to_string(), MsgValue::Str(state.to_string())),
        ];
        if let Some(epoch) = epoch {
            payload.push(("epoch".to_string(), MsgValue::Int(epoch)));
        }
        let _ = self.publisher.publish(
            super::zmq_protocol::AGENT_STATUS_TOPIC,
            vec![motor_protocol::encode_msgvalue(&MsgValue::Map(payload))],
        );
    }

    fn publish_instance_changed(&mut self, version: i64, delta: Option<MsgValue>) {
        let mut frames = vec![version.to_string().into_bytes()];
        if let Some(delta) = delta {
            frames.push(motor_protocol::encode_msgvalue(&delta));
        }
        let _ = self
            .publisher
            .publish(super::zmq_protocol::INSTANCE_CHANGE_TOPIC, frames);
    }
}

/// ROUTER frontend adapter: bind, receive `(client_id, frames)`, send replies.
#[cfg(feature = "runtime")]
pub struct SchedulerFrontend {
    router: crate::bindings::FrontendRouter,
    serializer: super::zmq_protocol::SchedulerSerializer,
}

#[cfg(feature = "runtime")]
impl SchedulerFrontend {
    /// Bind the ROUTER socket and start its owner thread.
    ///
    /// # Errors
    /// Returns [`crate::bindings::RouterError`] when the bind fails.
    pub fn bind(address: &str) -> Result<Self, crate::bindings::RouterError> {
        Ok(Self {
            router: crate::bindings::FrontendRouter::bind(address)?,
            serializer: super::zmq_protocol::SchedulerSerializer::default(),
        })
    }

    /// Bound endpoint (a `tcp://...:0` address is resolved).
    #[must_use]
    pub fn endpoint(&self) -> &str {
        self.router.endpoint()
    }

    /// Receive one request, waiting at most `timeout`.
    #[must_use]
    pub fn recv_request(
        &self,
        timeout: std::time::Duration,
    ) -> Option<crate::bindings::InboundRequest> {
        self.router.recv_timeout(timeout)
    }

    /// Deserialize, dispatch and answer one request.
    ///
    /// Returns `None` when no request arrived within `timeout` or the payload
    /// is undecodable (Python logs and continues).
    pub fn handle_one(
        &self,
        dispatcher: &mut SchedulerRequestDispatcher,
        timeout: std::time::Duration,
    ) -> Option<SchedulerResponse> {
        let inbound = self.recv_request(timeout)?;
        let request = self.serializer.deserialize_request(&inbound.frames).ok()?;
        let response = dispatcher.dispatch(&request);
        let frames = self.serializer.serialize_response(&response);
        let _ = self.router.send(&inbound.client_id, frames);
        Some(response)
    }

    /// Stop the socket thread.
    pub fn shutdown(self) {
        self.router.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor_coordinator_domain::instance_manager::TYPE_MGMT;
    use motor_types::PDRole;

    fn endpoint(id: i64, ip: &str, business_port: &str) -> motor_types::Endpoint {
        motor_types::Endpoint {
            id,
            ip: ip.to_string(),
            business_port: business_port.to_string(),
            bootstrap_port: None,
            kv_events_port: None,
            kv_replay_port: None,
            status: motor_types::EndpointStatus::Normal,
            device_infos: Vec::new(),
            hb_timestamp: 0.0,
            workload: motor_types::Workload::default(),
            headless: false,
            engine_rank: None,
        }
    }

    fn instance(id: i64, role: &str) -> Instance {
        let mut endpoints = BTreeMap::new();
        let mut pod = BTreeMap::new();
        pod.insert(10, endpoint(10, "10.0.0.1", "8000"));
        endpoints.insert("10.0.0.1".to_string(), pod);
        Instance {
            job_name: format!("job-{id}"),
            model_name: "model".to_string(),
            engine_type: None,
            dispatch_capabilities: Vec::new(),
            ft_capability: Default::default(),
            id,
            role: role.to_string(),
            status: motor_types::InsStatus::Active,
            parallel_config: None,
            enable_multi_endpoints: true,
            node_managers: Vec::new(),
            endpoints,
            gathered_workload: motor_types::Workload::default(),
        }
    }

    fn manager_with(instances: &[Instance]) -> InstanceManager {
        let mut manager = InstanceManager::new(TYPE_MGMT);
        manager
            .refresh_instances(RefreshEvent::Add, instances)
            .expect("seed instances");
        manager
    }

    #[test]
    fn collect_entries_uses_pool_role_and_tokens() {
        let manager = manager_with(&[instance(1, "prefill")]);
        let entries = collect_owner_entries(&manager);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].instance_id, 1);
        assert_eq!(entries[0].endpoint_id, 10);
        assert_eq!(entries[0].role, PDRole::Prefill);
        assert_eq!(entries[0].active_tokens, 0.0);
    }
}
