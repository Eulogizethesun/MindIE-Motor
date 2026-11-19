// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2: scheduler server adapter (`scheduler_server` target).
//!
//! Exercises the eight-request dispatcher, the circuit-breaker/agent-status
//! relay, the in-process `apply_refresh` (manager → SHM snapshot → PUB delta)
//! and the ROUTER frontend round trip. Side effects are captured through the
//! ports (`scheduler_server.py` semantics, p13 policy mocked).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_config::coordinator::CircuitConfig;
use motor_coordinator_domain::circuit_breaker::CircuitBreakerManager;
use motor_coordinator_domain::instance_manager::{InstanceManager, RefreshEvent, TYPE_MGMT};
use motor_protocol::{MsgValue, SchedulerRequest};
use motor_scheduler::runtime::scheduler_server::{
    collect_owner_entries, EventPublisher, PrecisionAction, PrecisionOps, PrecisionResult,
    RecoveryScheduler, SchedulerRequestDispatcher, WorkloadPublisher,
};
use motor_scheduler::runtime::wire;
use motor_scheduler::runtime::zmq_protocol::SchedulerRequestType;
use motor_types::{Endpoint, EndpointStatus, InsStatus, Instance, Workload};

#[derive(Debug, Default)]
struct Capture {
    blocked: Vec<(i64, bool)>,
    snapshots: Vec<usize>,
    circuit_breaker_events: Vec<(i64, String)>,
    agent_events: Vec<(String, String, Option<i64>)>,
    instance_events: Vec<(i64, Option<MsgValue>)>,
    recovery: Vec<(i64, f64)>,
    cancelled: Vec<i64>,
    precision_results: Vec<PrecisionResult>,
    actions: Vec<PrecisionAction>,
    dismissals: Vec<(Option<i64>, i64)>,
}

struct FakeWorkload {
    capture: Arc<Mutex<Capture>>,
}

impl WorkloadPublisher for FakeWorkload {
    fn shm_name(&self) -> Option<&str> {
        Some("mindie_workload_test")
    }

    fn set_blocked(&mut self, instance_id: i64, blocked: bool) -> Result<(), String> {
        self.capture
            .lock()
            .unwrap()
            .blocked
            .push((instance_id, blocked));
        Ok(())
    }

    fn write_snapshot(
        &mut self,
        live: &[motor_scheduler::runtime::instance_version_seq::OwnerEntry],
    ) -> Result<(), String> {
        self.capture.lock().unwrap().snapshots.push(live.len());
        Ok(())
    }
}

struct FakePublisher {
    capture: Arc<Mutex<Capture>>,
}

impl EventPublisher for FakePublisher {
    fn publish_circuit_breaker(&mut self, instance_id: i64, state: &str) {
        self.capture
            .lock()
            .unwrap()
            .circuit_breaker_events
            .push((instance_id, state.to_string()));
    }

    fn publish_agent_status(&mut self, session_id: &str, state: &str, epoch: Option<i64>) {
        self.capture.lock().unwrap().agent_events.push((
            session_id.to_string(),
            state.to_string(),
            epoch,
        ));
    }

    fn publish_instance_changed(&mut self, version: i64, delta: Option<MsgValue>) {
        self.capture
            .lock()
            .unwrap()
            .instance_events
            .push((version, delta));
    }
}

struct FakeRecovery {
    capture: Arc<Mutex<Capture>>,
}

impl RecoveryScheduler for FakeRecovery {
    fn schedule(&mut self, instance_id: i64, timeout: f64) {
        self.capture
            .lock()
            .unwrap()
            .recovery
            .push((instance_id, timeout));
    }

    fn cancel(&mut self, instance_id: i64) {
        self.capture.lock().unwrap().cancelled.push(instance_id);
    }
}

struct FakePrecision {
    capture: Arc<Mutex<Capture>>,
}

impl PrecisionOps for FakePrecision {
    fn record_result(&mut self, result: &PrecisionResult) -> MsgValue {
        self.capture
            .lock()
            .unwrap()
            .precision_results
            .push(result.clone());
        MsgValue::Map(vec![("accepted".to_string(), MsgValue::Bool(true))])
    }

    fn finish_action(&mut self, action: &PrecisionAction) -> bool {
        self.capture.lock().unwrap().actions.push(action.clone());
        true
    }

    fn dismiss_alarm(&mut self, p_instance_id: Option<i64>, d_instance_id: i64) -> bool {
        self.capture
            .lock()
            .unwrap()
            .dismissals
            .push((p_instance_id, d_instance_id));
        true
    }
}

fn endpoint(id: i64, ip: &str, business_port: &str) -> Endpoint {
    Endpoint {
        id,
        ip: ip.to_string(),
        business_port: business_port.to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: EndpointStatus::Normal,
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

fn instance(id: i64, role: &str) -> Instance {
    let mut pods: BTreeMap<String, BTreeMap<i64, Endpoint>> = BTreeMap::new();
    pods.insert(
        "10.0.0.1".to_string(),
        BTreeMap::from([(10, endpoint(10, "10.0.0.1", "8000"))]),
    );
    Instance {
        job_name: format!("job-{id}"),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id,
        role: role.to_string(),
        status: InsStatus::Active,
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: pods,
        gathered_workload: Workload::default(),
    }
}

fn dispatcher(instances: &[Instance]) -> (SchedulerRequestDispatcher, Arc<Mutex<Capture>>) {
    let mut manager = InstanceManager::new(TYPE_MGMT);
    manager
        .refresh_instances(RefreshEvent::Add, instances)
        .expect("seed instances");
    let breaker = CircuitBreakerManager::new(CircuitConfig {
        enable: true,
        failure_threshold: 1,
        base_timeout_s: 30.0,
        max_timeout_s: 300.0,
    });
    let capture = Arc::new(Mutex::new(Capture::default()));
    let dispatcher = SchedulerRequestDispatcher::new(manager, breaker)
        .with_workload(Box::new(FakeWorkload {
            capture: Arc::clone(&capture),
        }))
        .with_publisher(Box::new(FakePublisher {
            capture: Arc::clone(&capture),
        }))
        .with_recovery(Box::new(FakeRecovery {
            capture: Arc::clone(&capture),
        }))
        .with_precision(Box::new(FakePrecision {
            capture: Arc::clone(&capture),
        }));
    (dispatcher, capture)
}

fn request(
    request_type: SchedulerRequestType,
    request_id: &str,
    data: MsgValue,
) -> SchedulerRequest {
    SchedulerRequest {
        request_type: request_type.as_str().to_string(),
        request_id: request_id.to_string(),
        data,
    }
}

fn e_str(text: &str) -> MsgValue {
    MsgValue::Str(text.to_string())
}

#[test]
fn unknown_request_type_returns_error() {
    let (mut dispatcher, _capture) = dispatcher(&[]);
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::GetInstanceStatus,
        "r1",
        MsgValue::Map(vec![]),
    ));
    assert_eq!(response.response_type, "success");
    let unknown = SchedulerRequest {
        request_type: "allocate".to_string(),
        request_id: "r2".to_string(),
        data: MsgValue::Map(vec![]),
    };
    let response = dispatcher.dispatch(&unknown);
    assert_eq!(response.response_type, "error");
    assert_eq!(
        response.error.as_deref(),
        Some("Unknown request type: allocate")
    );
}

#[test]
fn get_available_instances_reports_pool_and_shm_name() {
    let (mut dispatcher, _capture) = dispatcher(&[instance(1, "prefill")]);
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::GetAvailableInstances,
        "r1",
        MsgValue::Map(vec![("role".to_string(), MsgValue::Nil)]),
    ));
    assert_eq!(response.response_type, "success");
    let data = response.data.expect("data");
    let MsgValue::Array(instances) = wire::map_get(&data, "instances").expect("instances") else {
        panic!("instances must be an array");
    };
    assert_eq!(instances.len(), 1);
    assert_eq!(
        wire::map_get(&instances[0], "id").and_then(wire::msg_int),
        Some(1)
    );
    assert_eq!(
        wire::map_get(&data, "workload_shm_name").and_then(wire::as_str),
        Some("mindie_workload_test")
    );
    assert!(wire::map_get(&data, "kv_usage_shm_name").is_none());
    // Unknown role is an error, not an empty success.
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::GetAvailableInstances,
        "r2",
        MsgValue::Map(vec![("role".to_string(), e_str("bogus"))]),
    ));
    assert_eq!(response.response_type, "error");
}

#[test]
fn get_instance_status_reports_the_authoritative_view() {
    let (mut dispatcher, _capture) = dispatcher(&[instance(1, "decode")]);
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::GetInstanceStatus,
        "r1",
        MsgValue::Map(vec![]),
    ));
    assert_eq!(response.response_type, "success");
    let data = response.data.expect("data");
    assert_eq!(
        wire::map_get(&data, "count").and_then(wire::msg_int),
        Some(1)
    );
    let MsgValue::Array(instances) = wire::map_get(&data, "instances").expect("instances") else {
        panic!("instances must be an array");
    };
    assert_eq!(
        wire::map_get(&instances[0], "pool").and_then(wire::as_str),
        Some("available")
    );
}

#[test]
fn confirm_sample_admits_exactly_one_claim_per_interval() {
    let (mut dispatcher, _capture) = dispatcher(&[]);
    let payload = |now: f64| {
        MsgValue::Map(vec![
            ("d_instance_id".to_string(), MsgValue::Int(7)),
            ("now".to_string(), MsgValue::F64(now)),
            ("interval_seconds".to_string(), MsgValue::F64(10.0)),
        ])
    };
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::ConfirmSample,
        "r1",
        payload(100.0),
    ));
    let data = response.data.expect("data");
    assert_eq!(
        wire::map_get(&data, "confirmed"),
        Some(&MsgValue::Bool(true))
    );
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::ConfirmSample,
        "r2",
        payload(105.0),
    ));
    let data = response.data.expect("data");
    assert_eq!(
        wire::map_get(&data, "confirmed"),
        Some(&MsgValue::Bool(false))
    );
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::ConfirmSample,
        "r3",
        MsgValue::Map(vec![]),
    ));
    assert_eq!(response.response_type, "error");
    assert_eq!(
        response.error.as_deref(),
        Some("Missing d_instance_id, now, or interval_seconds in request data")
    );
}

#[test]
fn record_precision_result_validates_and_forwards() {
    let (mut dispatcher, capture) = dispatcher(&[]);
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::RecordPrecisionResult,
        "r1",
        MsgValue::Map(vec![]),
    ));
    assert_eq!(response.response_type, "error");

    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::RecordPrecisionResult,
        "r2",
        MsgValue::Map(vec![
            ("d_instance_id".to_string(), MsgValue::Int(3)),
            ("has_issue".to_string(), MsgValue::Bool(true)),
            ("threshold".to_string(), MsgValue::Int(5)),
            ("clear_threshold".to_string(), MsgValue::Int(2)),
            ("check_valid".to_string(), MsgValue::Bool(true)),
            ("p_instance_id".to_string(), MsgValue::Int(9)),
        ]),
    ));
    assert_eq!(response.response_type, "success");
    let data = response.data.expect("data");
    assert_eq!(
        wire::map_get(&data, "accepted"),
        Some(&MsgValue::Bool(true))
    );
    let seen = capture.lock().unwrap();
    assert_eq!(
        seen.precision_results,
        vec![PrecisionResult {
            p_instance_id: Some(9),
            d_instance_id: 3,
            has_issue: true,
            threshold: 5,
            clear_threshold: 2,
            check_valid: true,
        }]
    );
}

#[test]
fn finish_and_dismiss_precision_actions() {
    let (mut dispatcher, capture) = dispatcher(&[]);
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::FinishPrecisionAction,
        "r1",
        MsgValue::Map(vec![
            ("d_instance_id".to_string(), MsgValue::Int(3)),
            ("action_token".to_string(), e_str("token")),
        ]),
    ));
    let data = response.data.expect("data");
    assert_eq!(
        wire::map_get(&data, "finished"),
        Some(&MsgValue::Bool(true))
    );
    {
        let seen = capture.lock().unwrap();
        assert_eq!(seen.actions.len(), 1);
        assert_eq!(seen.actions[0].action_type, "raise");
        assert!(seen.actions[0].success);
    }
    // A zero/negative p_instance_id is "absent" on dismiss.
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::DismissPrecisionAlarmState,
        "r2",
        MsgValue::Map(vec![
            ("d_instance_id".to_string(), MsgValue::Int(3)),
            ("p_instance_id".to_string(), MsgValue::Int(0)),
        ]),
    ));
    let data = response.data.expect("data");
    assert_eq!(
        wire::map_get(&data, "dismissed"),
        Some(&MsgValue::Bool(true))
    );
    assert_eq!(capture.lock().unwrap().dismissals, vec![(None, 3)]);
    // Missing d_instance_id is an error.
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::DismissPrecisionAlarmState,
        "r3",
        MsgValue::Map(vec![]),
    ));
    assert_eq!(
        response.error.as_deref(),
        Some("Missing d_instance_id in request data")
    );
}

#[test]
fn circuit_breaker_failure_trips_and_success_recovers() {
    let (mut dispatcher, capture) = dispatcher(&[instance(1, "prefill")]);
    let report = |request_id: &str, event: &str| {
        request(
            SchedulerRequestType::CircuitBreakerReport,
            request_id,
            MsgValue::Map(vec![
                ("instance_id".to_string(), MsgValue::Int(1)),
                ("event".to_string(), e_str(event)),
            ]),
        )
    };
    let response = dispatcher.dispatch(&report("r1", "failure"));
    assert_eq!(response.response_type, "success");
    {
        let seen = capture.lock().unwrap();
        assert_eq!(seen.blocked, vec![(1, true)]);
        assert_eq!(seen.circuit_breaker_events, vec![(1, "open".to_string())]);
        assert_eq!(seen.recovery.len(), 1);
        assert_eq!(seen.recovery[0].0, 1);
    }
    let response = dispatcher.dispatch(&report("r2", "success"));
    assert_eq!(response.response_type, "success");
    {
        let seen = capture.lock().unwrap();
        assert_eq!(seen.blocked, vec![(1, true), (1, false)]);
        assert_eq!(
            seen.circuit_breaker_events,
            vec![(1, "open".to_string()), (1, "closed".to_string())]
        );
        assert_eq!(seen.cancelled, vec![1]);
    }
    let response = dispatcher.dispatch(&report("r3", "bogus"));
    assert_eq!(
        response.error.as_deref(),
        Some("Unknown circuit breaker event: bogus")
    );
    let response = dispatcher.dispatch(&request(
        SchedulerRequestType::CircuitBreakerReport,
        "r4",
        MsgValue::Map(vec![]),
    ));
    assert_eq!(
        response.error.as_deref(),
        Some("Missing instance_id in circuit breaker report")
    );
}

#[test]
fn agent_status_notify_relays_only_finalize() {
    let (mut dispatcher, capture) = dispatcher(&[]);
    let notify = |request_id: &str, session: MsgValue, state: MsgValue| {
        request(
            SchedulerRequestType::AgentStatusNotify,
            request_id,
            MsgValue::Map(vec![
                ("session_id".to_string(), session),
                ("state".to_string(), state),
                ("epoch".to_string(), MsgValue::Int(5)),
            ]),
        )
    };
    let response = dispatcher.dispatch(&notify("r1", MsgValue::Nil, e_str("finalize")));
    let data = response.data.expect("data");
    assert_eq!(
        wire::map_get(&data, "reason").and_then(wire::as_str),
        Some("invalid")
    );
    let response = dispatcher.dispatch(&notify("r2", e_str("s"), e_str("running")));
    let data = response.data.expect("data");
    assert_eq!(
        wire::map_get(&data, "reason").and_then(wire::as_str),
        Some("observability_only")
    );
    assert!(capture.lock().unwrap().agent_events.is_empty());
    let response = dispatcher.dispatch(&notify("r3", e_str("s"), e_str("finalize")));
    let data = response.data.expect("data");
    assert_eq!(wire::map_get(&data, "relayed"), Some(&MsgValue::Bool(true)));
    assert_eq!(
        capture.lock().unwrap().agent_events,
        vec![("s".to_string(), "finalize".to_string(), Some(5))]
    );
}

#[test]
fn instance_delta_only_for_add_and_del() {
    let inst = instance(1, "prefill");
    let add = SchedulerRequestDispatcher::build_instance_delta(
        RefreshEvent::Add,
        std::slice::from_ref(&inst),
    )
    .expect("add delta");
    assert_eq!(
        wire::map_get(&add, "event").and_then(wire::as_str),
        Some("add")
    );
    let del = SchedulerRequestDispatcher::build_instance_delta(
        RefreshEvent::Del,
        std::slice::from_ref(&inst),
    )
    .expect("del delta");
    assert_eq!(
        wire::map_get(&del, "event").and_then(wire::as_str),
        Some("del")
    );
    assert!(SchedulerRequestDispatcher::build_instance_delta(
        RefreshEvent::Set,
        std::slice::from_ref(&inst)
    )
    .is_none());
    assert!(SchedulerRequestDispatcher::build_instance_delta(RefreshEvent::Add, &[]).is_none());
}

#[test]
fn apply_refresh_writes_snapshot_and_publishes_delta() {
    let (mut dispatcher, capture) = dispatcher(&[instance(1, "prefill")]);
    let changed = dispatcher
        .apply_refresh(RefreshEvent::Add, &[instance(2, "decode")])
        .expect("apply add");
    assert!(changed);
    {
        let seen = capture.lock().unwrap();
        assert_eq!(seen.snapshots, vec![2], "one snapshot with two endpoints");
        let (version, delta) = seen.instance_events.last().expect("instance event");
        assert_eq!(*version, 0);
        let delta = delta.as_ref().expect("add delta");
        let MsgValue::Array(instances) = wire::map_get(delta, "instances").expect("instances")
        else {
            panic!("instances must be an array");
        };
        assert_eq!(instances.len(), 1);
    }
    // DEL removes the instance and mirrors CLOSED for it.
    let changed = dispatcher
        .apply_refresh(RefreshEvent::Del, &[instance(1, "prefill")])
        .expect("apply del");
    assert!(changed);
    let seen = capture.lock().unwrap();
    assert_eq!(
        wire::map_get(
            seen.instance_events
                .last()
                .expect("event")
                .1
                .as_ref()
                .expect("delta"),
            "event"
        )
        .and_then(wire::as_str),
        Some("del")
    );
    assert!(seen.blocked.contains(&(1, false)));
    assert!(seen
        .circuit_breaker_events
        .contains(&(1, "closed".to_string())));
    assert_eq!(
        collect_owner_entries(dispatcher.instance_manager()).len(),
        1
    );
}

#[cfg(feature = "runtime")]
#[test]
fn frontend_router_round_trip() {
    use motor_scheduler::bindings::{DealerClient, DealerConfig, RequestOutcome};
    use motor_scheduler::runtime::scheduler_server::SchedulerFrontend;
    use motor_scheduler::runtime::zmq_protocol::SchedulerSerializer;

    let frontend = SchedulerFrontend::bind("tcp://127.0.0.1:0").expect("bind frontend");
    let address = frontend.endpoint().to_string();
    let (mut dispatcher, _capture) = dispatcher(&[instance(1, "decode")]);

    let dealer_thread = std::thread::spawn(move || {
        let dealer = DealerClient::connect(&address, DealerConfig::new(Duration::from_secs(3)))
            .expect("connect dealer");
        let request = request(
            SchedulerRequestType::GetInstanceStatus,
            "round-trip",
            MsgValue::Map(vec![]),
        );
        let frames = SchedulerSerializer::default().serialize_request(&request);
        match dealer.request(&request.request_id, frames) {
            RequestOutcome::Response { response, .. } => response,
            other => panic!("unexpected dealer outcome: {other:?}"),
        }
    });

    let response = frontend
        .handle_one(&mut dispatcher, Duration::from_secs(3))
        .expect("serve one request");
    assert_eq!(response.response_type, "success");
    assert_eq!(response.request_id, "round-trip");
    let from_dealer = dealer_thread.join().expect("dealer thread");
    assert_eq!(from_dealer.response_type, "success");
    assert_eq!(from_dealer.request_id, "round-trip");
    frontend.shutdown();
}
