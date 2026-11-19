// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p10 acceptance: the Coordinator serving overlay and retired-Pod lifecycle.
//!
//! Expected behaviour comes from
//! `motor/controller/fault_tolerance/serving_overlay.py` and
//! `.../pod_lifecycle.py` at the `python-reference` tag.

use std::collections::BTreeMap;

use motor_controller::event_pusher::InstanceRefreshSender;
use motor_controller::policy::ft_runtime::{FtPhase, FtRuntime, FtRuntimeStore};
use motor_controller::policy::{NodeManagerStopPort, PodLifecycle, ServingOverlay};
use motor_types::messages::EventType;
use motor_types::resources::{Endpoint, Instance, NodeManagerInfo};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn endpoint(id: i64, ip: &str, port: &str) -> Endpoint {
    Endpoint {
        id,
        ip: ip.to_string(),
        business_port: port.to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: Default::default(),
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: Default::default(),
        headless: false,
        engine_rank: None,
    }
}

fn instance_with(pods: &[(&str, &[(i64, &str)])]) -> Instance {
    let mut endpoints: BTreeMap<String, BTreeMap<i64, Endpoint>> = BTreeMap::new();
    for (pod_ip, ranks) in pods {
        let mut pod = BTreeMap::new();
        for (rank, port) in *ranks {
            pod.insert(*rank, endpoint(*rank, pod_ip, port));
        }
        endpoints.insert((*pod_ip).to_string(), pod);
    }
    Instance {
        job_name: "decode-0".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id: 7,
        role: "decode".to_string(),
        status: Default::default(),
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints,
        gathered_workload: Default::default(),
    }
}

fn two_rank_instance() -> Instance {
    instance_with(&[("192.0.2.1", &[(0, "8000")]), ("192.0.2.2", &[(1, "8000")])])
}

fn warming_instance(instance_id: i64, survivor_ip: &str, joiner_ip: &str) -> Instance {
    let mut instance = instance_with(&[
        (survivor_ip, &[(0, "8000"), (1, "8002")]),
        (joiner_ip, &[(2, "18000"), (3, "18002")]),
    ]);
    instance.id = instance_id;
    instance
}

fn endpoint_ids(instance: &Instance) -> Vec<i64> {
    let mut ids: Vec<i64> = instance
        .all_endpoints(true)
        .iter()
        .map(|endpoint| endpoint.id)
        .collect();
    ids.sort_unstable();
    ids
}

#[derive(Default)]
struct RecordingSender {
    events: Vec<(EventType, Vec<Instance>)>,
    fail: bool,
}

impl InstanceRefreshSender for RecordingSender {
    fn send(&mut self, event: EventType, instances: &[Instance]) -> Result<(), String> {
        if self.fail {
            return Err("coordinator unavailable".to_string());
        }
        self.events.push((event, instances.to_vec()));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// projection
// ---------------------------------------------------------------------------

#[test]
fn transient_phase_withdraws_instance_from_serving_view() {
    let instance = two_rank_instance();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::ScalingDown,
        ..FtRuntime::new(7)
    });

    assert_eq!(ServingOverlay::new().project(&store, &instance), None);
}

#[test]
fn scaled_down_view_filters_dead_rank_without_mutating_authoritative_topology() {
    let instance = two_rank_instance();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::ScaledDownRunning,
        dead_committed: vec![1],
        ..FtRuntime::new(7)
    });

    let projected = ServingOverlay::new()
        .project(&store, &instance)
        .expect("survivor projection");

    assert_eq!(endpoint_ids(&projected), vec![0]);
    assert_eq!(
        projected.endpoints.keys().cloned().collect::<Vec<_>>(),
        vec!["192.0.2.1".to_string()]
    );
    assert_eq!(endpoint_ids(&instance), vec![0, 1]);
}

#[test]
fn withdraw_uses_full_del_and_publish_uses_filtered_add() {
    let instance = two_rank_instance();
    let mut store = FtRuntimeStore::new();
    let overlay = ServingOverlay::new();
    let mut sender = RecordingSender::default();

    assert_eq!(overlay.withdraw(&store, &instance, &mut sender), Ok(true));
    store.put(FtRuntime {
        phase: FtPhase::ScaledDownRunning,
        dead_committed: vec![1],
        ..FtRuntime::new(7)
    });
    assert_eq!(overlay.publish(&store, &instance, &mut sender), Ok(true));

    assert_eq!(sender.events.len(), 2);
    let (event, instances) = &sender.events[0];
    assert_eq!(*event, EventType::Del);
    assert_eq!(endpoint_ids(&instances[0]), vec![0, 1]);
    let (event, instances) = &sender.events[1];
    assert_eq!(*event, EventType::Add);
    assert_eq!(endpoint_ids(&instances[0]), vec![0]);
}

#[test]
fn consecutive_scale_down_withdraws_previous_published_view() {
    let instance = two_rank_instance();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::ScalingDown,
        dead_committed: vec![1],
        ..FtRuntime::new(7)
    });
    let mut sender = RecordingSender::default();

    assert_eq!(
        ServingOverlay::new().withdraw(&store, &instance, &mut sender),
        Ok(true)
    );

    let (event, instances) = &sender.events[0];
    assert_eq!(*event, EventType::Del);
    assert_eq!(endpoint_ids(&instances[0]), vec![0]);
    assert_eq!(endpoint_ids(&instance), vec![0, 1]);
}

#[test]
fn warming_up_view_keeps_survivor_ranks_when_joiner_status_is_normal() {
    let instance = warming_instance(11, "10.0.0.2", "10.0.0.3");
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::WarmingUp,
        original_dp_ranks: vec![0, 1, 2, 3],
        serving_dp_ranks: vec![0, 1],
        ..FtRuntime::new(11)
    });

    let projected = ServingOverlay::new()
        .project(&store, &instance)
        .expect("warming projection");

    assert_eq!(endpoint_ids(&projected), vec![0, 1]);
    assert_eq!(
        projected.endpoints.keys().cloned().collect::<Vec<_>>(),
        vec!["10.0.0.2".to_string()]
    );
    assert_eq!(endpoint_ids(&instance), vec![0, 1, 2, 3]);
}

#[test]
fn held_instance_is_withdrawn_until_released() {
    let instance = two_rank_instance();
    let store = FtRuntimeStore::new();
    let mut overlay = ServingOverlay::new();

    overlay.hold(7);
    assert_eq!(overlay.project(&store, &instance), None);
    overlay.release(7);
    assert!(overlay.project(&store, &instance).is_some());
}

// ---------------------------------------------------------------------------
// warmup cut-over
// ---------------------------------------------------------------------------

#[test]
fn publish_restored_sends_full_roster_after_warmup() {
    let instance = warming_instance(11, "10.0.0.2", "10.0.0.3");
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::WarmingUp,
        original_dp_ranks: vec![0, 1, 2, 3],
        serving_dp_ranks: vec![0, 1],
        ..FtRuntime::new(11)
    });
    let mut sender = RecordingSender::default();

    assert!(ServingOverlay::new().publish_restored(&mut store, &instance, &[], &mut sender));

    let (event, instances) = &sender.events[0];
    assert_eq!(*event, EventType::Set);
    assert_eq!(endpoint_ids(&instances[0]), vec![0, 1, 2, 3]);
    assert_eq!(
        instances[0].endpoints.keys().cloned().collect::<Vec<_>>(),
        vec!["10.0.0.2".to_string(), "10.0.0.3".to_string()]
    );
    let runtime = store.snapshot(11).expect("runtime row");
    assert_eq!(runtime.phase, FtPhase::Normal);
    assert!(runtime.serving_dp_ranks.is_empty());
    assert!(runtime.serving_published);
}

#[test]
fn publish_restored_keeps_other_warming_instance_on_survivors() {
    let ready = warming_instance(11, "10.0.0.2", "10.0.0.3");
    let other = warming_instance(12, "10.0.1.2", "10.0.1.3");
    let mut store = FtRuntimeStore::new();
    for instance_id in [11, 12] {
        store.put(FtRuntime {
            phase: FtPhase::WarmingUp,
            original_dp_ranks: vec![0, 1, 2, 3],
            serving_dp_ranks: vec![0, 1],
            ..FtRuntime::new(instance_id)
        });
    }
    let mut sender = RecordingSender::default();

    assert!(ServingOverlay::new().publish_restored(
        &mut store,
        &ready,
        std::slice::from_ref(&other),
        &mut sender
    ));

    let (event, instances) = &sender.events[0];
    assert_eq!(*event, EventType::Set);
    assert_eq!(instances.len(), 2);
    let by_id: BTreeMap<i64, &Instance> = instances.iter().map(|row| (row.id, row)).collect();
    assert_eq!(endpoint_ids(by_id[&11]), vec![0, 1, 2, 3]);
    assert_eq!(endpoint_ids(by_id[&12]), vec![0, 1]);
    assert_eq!(
        store.snapshot(11).expect("ready row").phase,
        FtPhase::Normal
    );
    assert_eq!(
        store.snapshot(12).expect("other row").phase,
        FtPhase::WarmingUp
    );
}

#[test]
fn publish_restored_failure_keeps_runtime_warming_and_records_error() {
    let instance = warming_instance(11, "10.0.0.2", "10.0.0.3");
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::WarmingUp,
        original_dp_ranks: vec![0, 1, 2, 3],
        serving_dp_ranks: vec![0, 1],
        serving_published: false,
        ..FtRuntime::new(11)
    });
    let mut sender = RecordingSender {
        fail: true,
        ..RecordingSender::default()
    };

    assert!(!ServingOverlay::new().publish_restored(&mut store, &instance, &[], &mut sender));

    let runtime = store.snapshot(11).expect("runtime row");
    assert_eq!(runtime.phase, FtPhase::WarmingUp);
    assert_eq!(
        runtime.last_error.as_deref(),
        Some("ServingOverlay restored publication pending")
    );
    assert!(!runtime.serving_published);
}

#[test]
fn project_many_drops_withdrawn_instances_and_fingerprints_ranks() {
    let draining = two_rank_instance();
    let mut healthy = two_rank_instance();
    healthy.id = 8;
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::Deciding,
        ..FtRuntime::new(7)
    });

    let projected = ServingOverlay::new().project_many(&store, &[draining, healthy]);
    assert_eq!(projected.len(), 1);
    assert_eq!(projected[0].id, 8);
    assert_eq!(
        ServingOverlay::fingerprint(&projected),
        vec![(8, vec![0, 1])]
    );
}

// ---------------------------------------------------------------------------
// retired-Pod lifecycle
// ---------------------------------------------------------------------------

struct FakeStopPort {
    reject: bool,
    calls: Vec<String>,
}

impl NodeManagerStopPort for FakeStopPort {
    fn stop(&mut self, node_manager: &NodeManagerInfo) -> Result<bool, String> {
        self.calls.push(node_manager.pod_ip.clone());
        Ok(!self.reject)
    }
}

fn instance_with_node_managers(pod_ips: &[&str]) -> Instance {
    let mut instance = Instance {
        job_name: "decode-0".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id: 7,
        role: "decode".to_string(),
        status: Default::default(),
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: BTreeMap::new(),
        gathered_workload: Default::default(),
    };
    for pod_ip in pod_ips {
        instance.endpoints.insert((*pod_ip).to_string(), {
            let mut pod = BTreeMap::new();
            pod.insert(0, endpoint(0, pod_ip, "8000"));
            pod
        });
        instance.add_node_mgr(pod_ip, "8001", 1);
    }
    instance
}

#[test]
fn stop_recyclable_pods_stops_selected_node_managers_once() {
    let mut instance = instance_with_node_managers(&["192.0.2.1", "192.0.2.2"]);
    let mut port = FakeStopPort {
        reject: false,
        calls: Vec::new(),
    };

    let outcome = PodLifecycle::stop_recyclable_pods(
        &mut instance,
        &[
            "192.0.2.2".to_string(),
            "192.0.2.1".to_string(),
            "192.0.2.1".to_string(),
        ],
        &mut port,
    );

    assert_eq!(port.calls, vec!["192.0.2.1", "192.0.2.2"]);
    assert_eq!(outcome.stopped, vec!["192.0.2.1", "192.0.2.2"]);
    assert!(outcome.all_stopped());
    assert!(instance.get_node_managers().is_empty());
    assert!(instance.endpoints.is_empty());
}

#[test]
fn stop_recyclable_pods_does_not_retry_failed_or_missing_pods() {
    let mut instance = instance_with_node_managers(&["192.0.2.1"]);
    let mut port = FakeStopPort {
        reject: true,
        calls: Vec::new(),
    };

    let outcome = PodLifecycle::stop_recyclable_pods(
        &mut instance,
        &["192.0.2.1".to_string(), "192.0.2.9".to_string()],
        &mut port,
    );

    assert_eq!(port.calls, vec!["192.0.2.1"]);
    assert_eq!(outcome.failed, vec!["192.0.2.1"]);
    assert_eq!(outcome.missing, vec!["192.0.2.9"]);
    assert!(!outcome.all_stopped());
    assert_eq!(instance.get_node_managers().len(), 1);
    assert_eq!(instance.endpoints.len(), 1);
}
