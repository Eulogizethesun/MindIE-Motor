// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p17: management-side precision-sampling wiring.
//!
//! Covers `POST /precision/alarm_cleared` (success, FastAPI `detail` bodies for
//! invalid requests, and the 503 control-plane mappings) plus the
//! [`motor_coordinator_domain::precision_sample::SampleAdmissionTable`]
//! admission rule that the scheduler owns for each decode instance. The two
//! paths meet on one decode-instance id: an alarm clear targets a single PD
//! group without disturbing another decode instance's sampling window.

mod support;

use std::sync::{Arc, Mutex};

use motor_coordinator_api::http::{Request, Response};
use motor_coordinator_api::services::{
    AlarmClearSink, ApiKeyGate, ManagementService, ManagementState, RefreshError, RefreshSink,
    RefreshSummary,
};
use motor_coordinator_domain::precision_sample::SampleAdmissionTable;
use motor_coordinator_domain::probe::{DaemonLivenessProvider, RoleHeartbeatResult};
use motor_coordinator_domain::scheduling::InstanceReadiness;
use motor_types::Instance;

struct FixedDaemon;
impl DaemonLivenessProvider for FixedDaemon {
    fn read_role_and_heartbeat(&self) -> RoleHeartbeatResult {
        RoleHeartbeatResult::default()
    }
}

struct EmptyState;
impl ManagementState for EmptyState {
    fn readiness(&self) -> InstanceReadiness {
        InstanceReadiness::None
    }

    fn available_decode(&self) -> Vec<Instance> {
        Vec::new()
    }

    fn instances_json(&self) -> serde_json::Value {
        serde_json::json!({"count": 0, "instances": []})
    }
}

struct NoRefresh;
impl RefreshSink for NoRefresh {
    fn apply_refresh(&self, _body: &serde_json::Value) -> Result<RefreshSummary, RefreshError> {
        Err(RefreshError::Unavailable("offline".to_string()))
    }
}

#[derive(Clone, Copy)]
enum AlarmOutcome {
    Cleared,
    Rejected,
    Unavailable,
}

/// `(p_instance_id, d_instance_id)` calls recorded by the alarm sink.
type AlarmCalls = Arc<Mutex<Vec<(Option<i64>, i64)>>>;

#[derive(Clone)]
struct RecordingAlarm {
    calls: AlarmCalls,
    outcome: AlarmOutcome,
}

impl AlarmClearSink for RecordingAlarm {
    fn clear_precision_alarm(
        &self,
        p_instance_id: Option<i64>,
        d_instance_id: i64,
    ) -> Result<bool, String> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((p_instance_id, d_instance_id));
        match self.outcome {
            AlarmOutcome::Cleared => Ok(true),
            AlarmOutcome::Rejected => Ok(false),
            AlarmOutcome::Unavailable => Err("control plane offline".to_string()),
        }
    }
}

fn service(
    outcome: AlarmOutcome,
) -> (
    ManagementService<EmptyState, NoRefresh, RecordingAlarm>,
    AlarmCalls,
) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let alarm = RecordingAlarm {
        calls: Arc::clone(&calls),
        outcome,
    };
    (
        ManagementService::new(
            Box::new(FixedDaemon),
            EmptyState,
            NoRefresh,
            alarm,
            ApiKeyGate::disabled(),
        ),
        calls,
    )
}

fn post(body: &[u8]) -> Request {
    Request {
        method: "POST".to_string(),
        path: "/precision/alarm_cleared".to_string(),
        body: body.to_vec(),
        ..Request::default()
    }
}

fn detail(response: &Response) -> String {
    support::body_json(response)["detail"]
        .as_str()
        .unwrap_or_else(|| panic!("response has no string detail: {:?}", response.body))
        .to_string()
}

#[test]
fn alarm_cleared_returns_the_frozen_success_body() {
    let (service, calls) = service(AlarmOutcome::Cleared);
    let response = service.handle(&post(br#"{"d_instance_id":7,"p_instance_id":3}"#));
    assert_eq!(response.status, 200);
    let body = support::body_json(&response);
    assert_eq!(body["request_id"], "precision_alarm_cleared");
    assert_eq!(body["status"], "success");
    assert_eq!(body["message"], "Precision alarm state cleared");
    assert_eq!(body["data"]["dismissed"], true);
    assert_eq!(&*calls.lock().unwrap(), &[(Some(3), 7)]);

    // A missing or non-positive p_instance_id is normalised to `None`.
    let response = service.handle(&post(br#"{"d_instance_id":8,"p_instance_id":0}"#));
    assert_eq!(response.status, 200);
    assert_eq!(&*calls.lock().unwrap(), &[(Some(3), 7), (None, 8)]);

    // Numeric strings are accepted like Python's `int(raw)`.
    let response = service.handle(&post(br#"{"d_instance_id":"9","p_instance_id":"5"}"#));
    assert_eq!(response.status, 200);
    assert_eq!(
        &*calls.lock().unwrap(),
        &[(Some(3), 7), (None, 8), (Some(5), 9)]
    );
}

#[test]
fn alarm_cleared_validation_uses_the_fastapi_detail_bodies() {
    let (service, calls) = service(AlarmOutcome::Cleared);

    let response = service.handle(&post(b""));
    assert_eq!(response.status, 400);
    assert_eq!(detail(&response), "Request body cannot be empty");

    let response = service.handle(&post(br#"{}"#));
    assert_eq!(response.status, 400);
    assert_eq!(detail(&response), "Missing required field: d_instance_id");

    let response = service.handle(&post(br#"{"d_instance_id":"nope"}"#));
    assert_eq!(response.status, 400);
    assert_eq!(detail(&response), "Invalid d_instance_id: str");

    let response = service.handle(&post(br#"{"d_instance_id":3,"p_instance_id":[1]}"#));
    assert_eq!(response.status, 400);
    assert_eq!(detail(&response), "Invalid p_instance_id: list");

    let response = service.handle(&post(br#"[]"#));
    assert_eq!(response.status, 400);
    assert_eq!(detail(&response), "Request body must be a JSON object");

    // Invalid requests never reach the control plane.
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn alarm_cleared_control_plane_failures_map_to_503() {
    let (rejected, _) = service(AlarmOutcome::Rejected);
    let response = rejected.handle(&post(br#"{"d_instance_id":7}"#));
    assert_eq!(response.status, 503);
    assert_eq!(
        detail(&response),
        "Failed to clear precision alarm scheduler state"
    );

    let (unavailable, _) = service(AlarmOutcome::Unavailable);
    let response = unavailable.handle(&post(br#"{"d_instance_id":7}"#));
    assert_eq!(response.status, 503);
    assert_eq!(detail(&response), "Control plane unavailable");
}

#[test]
fn sampling_admission_and_alarm_clear_share_the_decode_instance_identity() {
    let mut table = SampleAdmissionTable::new();
    // Exactly one of eight concurrent worker claims wins the window.
    let winners = (0..8).filter(|_| table.claim(7, 100.0, 30.0)).count();
    assert_eq!(winners, 1);
    assert_eq!(table.last_claim_at(7), Some(100.0));
    // A second decode instance is admitted independently.
    assert!(table.claim(8, 100.0, 30.0));
    assert!(!table.claim(7, 129.999, 30.0));
    // Rejected claims do not move the window.
    assert_eq!(table.last_claim_at(7), Some(100.0));

    // Clearing the alarm targets the PD group (p=3, d=7) only; d=8 keeps its
    // own admission state.
    let (service, calls) = service(AlarmOutcome::Cleared);
    let response = service.handle(&post(br#"{"d_instance_id":7,"p_instance_id":3}"#));
    assert_eq!(response.status, 200);
    assert_eq!(&*calls.lock().unwrap(), &[(Some(3), 7)]);
    assert_eq!(table.last_claim_at(8), Some(100.0));

    // The next window opens after the interval.
    assert!(table.claim(7, 130.0, 30.0));
    assert_eq!(table.last_claim_at(7), Some(130.0));
    assert!(!table.claim(7, 130.0, 30.0));
}
