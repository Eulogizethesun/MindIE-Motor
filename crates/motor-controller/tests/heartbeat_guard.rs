// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p8 acceptance: an ACTIVE instance may only become INACTIVE on heartbeat
//! timeout after every NodeManager was probed, and a lone surviving
//! NodeManager heartbeat must not flip an instance ACTIVE.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use motor_controller::instance_manager::{
    Clock, HeartbeatError, InstanceManager, InstanceManagerConfig, NodeManagerProbe, ShutdownSink,
};
use motor_controller::observer::Observer;
use motor_types::{
    Endpoint, EndpointStatus, HeartbeatMsg, InsStatus, Instance, NodeManagerInfo, ObserverEvent,
    ParallelConfig, Workload,
};

#[derive(Debug)]
struct AdjustableClock(Arc<Mutex<f64>>);

impl Clock for AdjustableClock {
    fn now(&self) -> f64 {
        *self.0.lock().unwrap()
    }
}

#[derive(Debug)]
struct RecordingProbe {
    healthy: bool,
    fail: bool,
    healthy_ips: Option<Vec<String>>,
    calls: Mutex<Vec<String>>,
}

impl RecordingProbe {
    fn healthy() -> Self {
        Self {
            healthy: true,
            fail: false,
            healthy_ips: None,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn failing() -> Self {
        Self {
            healthy: false,
            fail: true,
            healthy_ips: None,
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Only the listed pod ips report normal; the rest are abnormal.
    fn survivors(ips: &[&str]) -> Self {
        Self {
            healthy: false,
            fail: false,
            healthy_ips: Some(ips.iter().map(|ip| (*ip).to_string()).collect()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl NodeManagerProbe for RecordingProbe {
    fn query_status(&self, node_manager: &NodeManagerInfo) -> Result<bool, String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{}:{}", node_manager.pod_ip, node_manager.port));
        if self.fail {
            Err("connection refused".to_string())
        } else if let Some(ips) = &self.healthy_ips {
            Ok(ips.contains(&node_manager.pod_ip))
        } else {
            Ok(self.healthy)
        }
    }
}

#[derive(Debug, Default)]
struct RecordingSink {
    calls: Mutex<Vec<String>>,
}

impl RecordingSink {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl ShutdownSink for RecordingSink {
    fn stop_node_manager(&self, node_manager: &NodeManagerInfo) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{}:{}", node_manager.pod_ip, node_manager.port));
        Ok(())
    }
}

#[derive(Debug, Default)]
struct RecordingObserver {
    events: Mutex<Vec<ObserverEvent>>,
}

impl RecordingObserver {
    fn events(&self) -> Vec<ObserverEvent> {
        self.events.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.events.lock().unwrap().clear();
    }
}

impl Observer for RecordingObserver {
    fn update(&self, _instance: &Instance, event: ObserverEvent) {
        self.events.lock().unwrap().push(event);
    }
}

fn endpoint(id: i64, status: EndpointStatus, hb_timestamp: f64) -> Endpoint {
    Endpoint {
        id,
        ip: "10.0.0.1".to_string(),
        business_port: "8000".to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status,
        device_infos: Vec::new(),
        hb_timestamp,
        workload: Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

fn instance_with(
    status: InsStatus,
    endpoints: BTreeMap<String, BTreeMap<i64, Endpoint>>,
    node_managers: Vec<NodeManagerInfo>,
) -> Instance {
    Instance {
        job_name: "job-prefill".to_string(),
        model_name: "model".to_string(),
        engine_type: Some("vllm".to_string()),
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id: 7,
        role: "prefill".to_string(),
        status,
        parallel_config: Some(ParallelConfig::default()),
        enable_multi_endpoints: true,
        node_managers,
        endpoints,
        gathered_workload: Workload::default(),
    }
}

fn single_pod(endpoint_status: EndpointStatus) -> BTreeMap<String, BTreeMap<i64, Endpoint>> {
    let mut pod = BTreeMap::new();
    pod.insert(0, endpoint(0, endpoint_status, 0.0));
    let mut endpoints = BTreeMap::new();
    endpoints.insert("10.0.0.1".to_string(), pod);
    endpoints
}

fn node_manager(ip: &str) -> NodeManagerInfo {
    NodeManagerInfo {
        pod_ip: ip.to_string(),
        port: "1026".to_string(),
        device_num: 8,
    }
}

fn build_manager(
    probe: Arc<dyn NodeManagerProbe>,
    shutdown: Arc<RecordingSink>,
    observer: Arc<RecordingObserver>,
    clock: Arc<Mutex<f64>>,
) -> InstanceManager {
    let manager = InstanceManager::with_ports(
        InstanceManagerConfig {
            check_interval_seconds: 1,
            enable_dp_scale_down: false,
        },
        probe,
        shutdown,
        Arc::new(AdjustableClock(clock)),
    );
    manager.attach(observer);
    manager
}

fn heartbeat(ins_id: i64, ip: &str, endpoint_id: i64, status: EndpointStatus) -> HeartbeatMsg {
    let mut statuses = BTreeMap::new();
    statuses.insert(endpoint_id, status);
    HeartbeatMsg {
        job_name: "job-prefill".to_string(),
        ins_id,
        ip: ip.to_string(),
        status: statuses,
    }
}

#[test]
fn healthy_probe_keeps_active_and_refreshes_heartbeat() {
    let shutdown = Arc::new(RecordingSink::default());
    let observer = Arc::new(RecordingObserver::default());
    let probe = Arc::new(RecordingProbe::healthy());
    let clock = Arc::new(Mutex::new(100.0));
    let manager = build_manager(
        probe.clone(),
        shutdown.clone(),
        observer.clone(),
        clock.clone(),
    );
    assert!(manager.add_instance(instance_with(
        InsStatus::Active,
        single_pod(EndpointStatus::Normal),
        vec![node_manager("10.0.0.1")],
    )));
    observer.clear();

    *clock.lock().unwrap() = 120.0;
    let tick = manager.management_tick();
    assert!(tick.changed.is_empty());
    let current = manager.get_instance(7).expect("instance kept");
    assert_eq!(
        current.status,
        InsStatus::Active,
        "probe proved the node alive"
    );
    assert_eq!(current.endpoints["10.0.0.1"][&0].hb_timestamp, 120.0);
    assert_eq!(
        probe.calls(),
        vec!["10.0.0.1:1026"],
        "health probe ran before the transition"
    );
    assert!(
        observer.events().is_empty(),
        "no lifecycle event for a no-op"
    );
    assert!(shutdown.calls().is_empty());
}

#[test]
fn abnormal_probe_separates_and_stops_survivors_once() {
    let shutdown = Arc::new(RecordingSink::default());
    let observer = Arc::new(RecordingObserver::default());
    let clock = Arc::new(Mutex::new(100.0));
    let manager = build_manager(
        Arc::new(RecordingProbe::survivors(&["10.0.0.2"])),
        shutdown.clone(),
        observer.clone(),
        clock.clone(),
    );
    assert!(manager.add_instance(instance_with(
        InsStatus::Active,
        single_pod(EndpointStatus::Normal),
        vec![node_manager("10.0.0.1"), node_manager("10.0.0.2")],
    )));
    observer.clear();

    *clock.lock().unwrap() = 120.0;
    let tick = manager.management_tick();
    assert_eq!(tick.changed, vec![7]);
    assert_eq!(manager.get_instance(7).unwrap().status, InsStatus::Inactive);
    assert_eq!(observer.events(), vec![ObserverEvent::InstanceSeparated]);
    assert_eq!(
        shutdown.calls(),
        vec!["10.0.0.2:1026"],
        "only the still-reachable survivor is asked to stop"
    );

    // A second pass on the now-INACTIVE instance follows INACTIVE + TIMEOUT →
    // DELETED (Python table), not another shutdown dispatch. Non-ACTIVE
    // instances use the 300s CLEAR_INSTANCE_TIMEOUT window.
    *clock.lock().unwrap() = 500.0;
    manager.management_tick();
    assert!(manager.get_instance(7).is_none());
    assert_eq!(
        observer.events(),
        vec![
            ObserverEvent::InstanceSeparated,
            ObserverEvent::InstanceRemoved
        ]
    );
    assert_eq!(
        shutdown.calls().len(),
        1,
        "shutdown dispatched once per episode"
    );
}

#[test]
fn probe_error_counts_as_abnormal() {
    let shutdown = Arc::new(RecordingSink::default());
    let observer = Arc::new(RecordingObserver::default());
    let clock = Arc::new(Mutex::new(100.0));
    let manager = build_manager(
        Arc::new(RecordingProbe::failing()),
        shutdown,
        observer.clone(),
        clock.clone(),
    );
    assert!(manager.add_instance(instance_with(
        InsStatus::Active,
        single_pod(EndpointStatus::Normal),
        vec![node_manager("10.0.0.1")],
    )));
    observer.clear();

    *clock.lock().unwrap() = 120.0;
    manager.management_tick();
    assert_eq!(manager.get_instance(7).unwrap().status, InsStatus::Inactive);
    assert_eq!(observer.events(), vec![ObserverEvent::InstanceSeparated]);
}

#[test]
fn instance_without_node_managers_is_abnormal() {
    let shutdown = Arc::new(RecordingSink::default());
    let observer = Arc::new(RecordingObserver::default());
    let clock = Arc::new(Mutex::new(100.0));
    let manager = build_manager(
        Arc::new(RecordingProbe::healthy()),
        shutdown.clone(),
        observer,
        clock.clone(),
    );
    assert!(manager.add_instance(instance_with(
        InsStatus::Active,
        single_pod(EndpointStatus::Normal),
        Vec::new(),
    )));

    *clock.lock().unwrap() = 120.0;
    manager.management_tick();
    assert_eq!(manager.get_instance(7).unwrap().status, InsStatus::Inactive);
    assert!(shutdown.calls().is_empty(), "no survivor to stop");
}

#[test]
fn stale_ready_heartbeat_does_not_flip_active() {
    let shutdown = Arc::new(RecordingSink::default());
    let observer = Arc::new(RecordingObserver::default());
    let clock = Arc::new(Mutex::new(100.0));
    let manager = build_manager(
        Arc::new(RecordingProbe::healthy()),
        shutdown,
        observer.clone(),
        clock.clone(),
    );

    // Two pods; both start INITIAL with the add_instance heartbeat seed.
    let mut endpoints = single_pod(EndpointStatus::Initial);
    let mut second = BTreeMap::new();
    second.insert(1, endpoint(1, EndpointStatus::Initial, 0.0));
    endpoints.insert("10.0.0.2".to_string(), second);
    assert!(manager.add_instance(instance_with(
        InsStatus::Initial,
        endpoints,
        vec![node_manager("10.0.0.1"), node_manager("10.0.0.2")],
    )));

    // Bring both endpoints NORMAL so the instance reaches ACTIVE.
    assert_eq!(
        manager.handle_heartbeat(Some(&heartbeat(7, "10.0.0.2", 1, EndpointStatus::Normal))),
        Ok(true)
    );
    assert_eq!(
        manager.handle_heartbeat(Some(&heartbeat(7, "10.0.0.1", 0, EndpointStatus::Normal))),
        Ok(true)
    );
    assert_eq!(manager.get_instance(7).unwrap().status, InsStatus::Active);

    // Separated without forced marking, then a 20s gap makes 10.0.0.2 stale.
    assert!(
        manager.handle_state_transition(7, Some(motor_types::InsConditionEvent::InstanceAbnormal))
    );
    assert_eq!(manager.get_instance(7).unwrap().status, InsStatus::Inactive);
    *clock.lock().unwrap() = 120.0;

    assert_eq!(
        manager.handle_heartbeat(Some(&heartbeat(7, "10.0.0.1", 0, EndpointStatus::Normal))),
        Ok(true)
    );
    assert_eq!(
        manager.get_instance(7).unwrap().status,
        InsStatus::Inactive,
        "a lone surviving NodeManager must not flip the instance ACTIVE"
    );
}

#[test]
fn unknown_instance_heartbeat_requires_reregister() {
    let shutdown = Arc::new(RecordingSink::default());
    let observer = Arc::new(RecordingObserver::default());
    let clock = Arc::new(Mutex::new(100.0));
    let manager = build_manager(
        Arc::new(RecordingProbe::healthy()),
        shutdown,
        observer,
        clock,
    );
    let message = HeartbeatMsg {
        job_name: "missing".to_string(),
        ins_id: 99,
        ip: "10.0.0.9".to_string(),
        status: BTreeMap::new(),
    };
    assert_eq!(
        manager.handle_heartbeat(Some(&message)),
        Err(HeartbeatError::ReRegister)
    );
}

#[test]
fn forced_separation_blocks_reactivation() {
    let shutdown = Arc::new(RecordingSink::default());
    let observer = Arc::new(RecordingObserver::default());
    let clock = Arc::new(Mutex::new(100.0));
    let manager = build_manager(
        Arc::new(RecordingProbe::healthy()),
        shutdown,
        observer,
        clock,
    );
    assert!(manager.add_instance(instance_with(
        InsStatus::Active,
        single_pod(EndpointStatus::Normal),
        vec![node_manager("10.0.0.1")],
    )));
    // Seed a NORMAL endpoint and ACTIVE state through the public heartbeat path.
    assert_eq!(
        manager.handle_heartbeat(Some(&heartbeat(7, "10.0.0.1", 0, EndpointStatus::Normal))),
        Ok(true)
    );

    assert!(manager.separate_instance(7));
    assert!(manager.is_instance_separated(7));
    assert_eq!(manager.get_instance(7).unwrap().status, InsStatus::Inactive);

    assert_eq!(
        manager.handle_heartbeat(Some(&heartbeat(7, "10.0.0.1", 0, EndpointStatus::Normal))),
        Ok(true)
    );
    assert_eq!(
        manager.get_instance(7).unwrap().status,
        InsStatus::Inactive,
        "forced separation wins over a NORMAL heartbeat"
    );

    assert!(manager.recover_instance(7));
    assert!(!manager.is_instance_separated(7));
    assert_eq!(
        manager.handle_heartbeat(Some(&heartbeat(7, "10.0.0.1", 0, EndpointStatus::Normal))),
        Ok(true)
    );
    assert_eq!(manager.get_instance(7).unwrap().status, InsStatus::Active);
}

#[test]
fn add_instance_seeds_initial_endpoint_status() {
    let shutdown = Arc::new(RecordingSink::default());
    let observer = Arc::new(RecordingObserver::default());
    let clock = Arc::new(Mutex::new(100.0));
    let manager = build_manager(
        Arc::new(RecordingProbe::healthy()),
        shutdown,
        observer.clone(),
        clock,
    );
    assert!(manager.add_instance(instance_with(
        InsStatus::Initial,
        single_pod(EndpointStatus::Normal),
        vec![node_manager("10.0.0.1")],
    )));
    let stored = manager.get_instance(7).unwrap();
    assert_eq!(
        stored.endpoints["10.0.0.1"][&0].status,
        EndpointStatus::Initial
    );
    assert_eq!(stored.endpoints["10.0.0.1"][&0].hb_timestamp, 100.0);
    assert_eq!(observer.events(), vec![ObserverEvent::InstanceInitial]);
}

#[test]
fn ignored_endpoint_ids_are_not_updated() {
    let mut instance = instance_with(
        InsStatus::Active,
        single_pod(EndpointStatus::Initial),
        vec![node_manager("10.0.0.1")],
    );
    let mut status = BTreeMap::new();
    status.insert(0, EndpointStatus::Normal);
    let ignored: BTreeSet<i64> = BTreeSet::new();
    assert!(motor_controller::instance_state::update_heartbeat(
        &mut instance,
        "10.0.0.1",
        55.0,
        &status,
        &ignored
    ));
    assert_eq!(
        instance.endpoints["10.0.0.1"][&0].status,
        EndpointStatus::Normal
    );
    assert_eq!(instance.endpoints["10.0.0.1"][&0].hb_timestamp, 55.0);

    let ignored: BTreeSet<i64> = BTreeSet::from([0]);
    let empty = BTreeMap::new();
    // The ignored id is excluded from the expected set, so a status map that
    // still carries it is a key-set mismatch (Python returns False).
    let mut carries_ignored = BTreeMap::new();
    carries_ignored.insert(0, EndpointStatus::Abnormal);
    assert!(!motor_controller::instance_state::update_heartbeat(
        &mut instance,
        "10.0.0.1",
        99.0,
        &carries_ignored,
        &ignored
    ));
    assert!(motor_controller::instance_state::update_heartbeat(
        &mut instance,
        "10.0.0.1",
        99.0,
        &empty,
        &ignored
    ));
    assert_eq!(
        instance.endpoints["10.0.0.1"][&0].status,
        EndpointStatus::Normal,
        "ignored endpoints keep their status"
    );
    assert_eq!(instance.endpoints["10.0.0.1"][&0].hb_timestamp, 55.0);
}
