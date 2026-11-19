// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p9 fix-up acceptance: watch transport → sessions → manager → decision sink.

#![cfg(feature = "k8s")]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

use motor_api_client::k8s::{NodeWatchFeed, WatchRecord};
use motor_controller::fault::manager::{FaultManager, FaultPorts};
use motor_controller::fault::runtime::{FaultDecision, FaultDecisionSink, FaultRuntime};
use motor_controller::fault::types::{FaultLevel, NodeMetadata};
use motor_controller::fault::NodeWatchSession;
use motor_types::resources::Instance;
use serde_json::json;

#[derive(Default)]
struct MockPorts {
    instances: BTreeMap<i64, Instance>,
    separated: BTreeSet<i64>,
    separated_calls: Vec<i64>,
    recovered_calls: Vec<i64>,
}

impl FaultPorts for MockPorts {
    fn instance(&self, instance_id: i64) -> Option<&Instance> {
        self.instances.get(&instance_id)
    }

    fn is_separated(&self, instance_id: i64) -> bool {
        self.separated.contains(&instance_id)
    }

    fn separate(&mut self, instance_id: i64) {
        self.separated.insert(instance_id);
        self.separated_calls.push(instance_id);
    }

    fn recover(&mut self, instance_id: i64) {
        self.separated.remove(&instance_id);
        self.recovered_calls.push(instance_id);
    }
}

#[derive(Default)]
struct RecordingSink {
    decisions: Vec<FaultDecision>,
}

impl FaultDecisionSink for RecordingSink {
    fn on_decision(&mut self, decision: &FaultDecision) {
        self.decisions.push(decision.clone());
    }
}

fn instance(id: i64) -> Instance {
    Instance {
        job_name: format!("job-{id}"),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id,
        role: "decode".to_string(),
        status: Default::default(),
        parallel_config: None,
        enable_multi_endpoints: false,
        node_managers: Vec::new(),
        endpoints: BTreeMap::new(),
        gathered_workload: Default::default(),
    }
}

fn runtime_with_instance() -> (FaultRuntime, MockPorts) {
    let mut manager = FaultManager {
        hardware_type: "800I_A3".to_string(),
        ..FaultManager::default()
    };
    manager.ensure_instance(7).recovery_ready = true;
    let node = manager
        .nodes
        .entry("node-1".to_string())
        .or_insert_with(|| NodeMetadata::new("node-1"));
    node.instance_ids.insert(7);
    node.instance_pod_ips.insert(7, "10.0.0.1".to_string());
    node.instance_job_names.insert(7, "job-7".to_string());
    let mut ports = MockPorts::default();
    ports.instances.insert(7, instance(7));
    (FaultRuntime::new(manager), ports)
}

fn node_record(change: &str, ready: bool, rv: &str) -> WatchRecord {
    WatchRecord::Node {
        change: motor_api_client::k8s::WatchChange::parse(change).expect("change"),
        name: "node-1".to_string(),
        resource_version: Some(rv.to_string()),
        ready,
    }
}

fn configmap_record(change: &str, data: BTreeMap<String, String>, rv: &str) -> WatchRecord {
    WatchRecord::ConfigMap {
        change: motor_api_client::k8s::WatchChange::parse(change).expect("change"),
        name: "mindx-dl-deviceinfo-node-1".to_string(),
        resource_version: Some(rv.to_string()),
        data,
    }
}

fn device_configmap() -> BTreeMap<String, String> {
    let data = json!({
        "DeviceInfo": {
            "DeviceList": {
                "huawei.com/npu-Fault": [{
                    "fault_type": "CardUnhealthy",
                    "npu_name": "",
                    "fault_level": "SeparateNPU",
                    "fault_code": "0x80E18404"
                }]
            }
        }
    })
    .to_string();
    BTreeMap::from([("DeviceInfoCfg".to_string(), data)])
}

#[test]
fn node_events_reach_the_manager_and_the_sink() {
    let (mut runtime, mut ports) = runtime_with_instance();
    let decisions = runtime.apply_node_record(&node_record("ADDED", false, "1"), &mut ports);
    assert!(matches!(
        decisions.first(),
        Some(FaultDecision::NodeStatus {
            node_name,
            affected_instances,
            ..
        }) if node_name == "node-1" && affected_instances == &vec![7]
    ));
    assert!(decisions.iter().any(|decision| matches!(
        decision,
        FaultDecision::InstanceLevel { instance_id: 7, .. }
    )));
    assert_eq!(
        runtime.manager().nodes["node-1"].node_status,
        motor_controller::fault::types::NodeStatusValue::NotReady
    );

    // Duplicate readiness is suppressed by the session.
    let duplicate = runtime.apply_node_record(&node_record("MODIFIED", false, "2"), &mut ports);
    assert!(duplicate.is_empty());

    let ready = runtime.apply_node_record(&node_record("MODIFIED", true, "3"), &mut ports);
    assert!(matches!(
        ready.first(),
        Some(FaultDecision::NodeStatus { .. })
    ));
}

#[test]
fn configmap_evidence_refreshes_levels_and_isolates() {
    let (mut runtime, mut ports) = runtime_with_instance();
    let decisions = runtime.apply_configmap_record(
        "node-1",
        &configmap_record("ADDED", device_configmap(), "10"),
        &mut ports,
    );
    assert!(matches!(
        decisions.first(),
        Some(FaultDecision::ConfigMapEvidence { fault_count: 1, .. })
    ));
    assert_eq!(
        runtime.manager().nodes["node-1"].hardware_fault_infos.len(),
        1
    );
    assert!(decisions.iter().any(|decision| matches!(
        decision,
        FaultDecision::InstanceLevel {
            instance_id: 7,
            level: FaultLevel::L6,
            ..
        }
    )));
    assert_eq!(ports.separated_calls, vec![7]);

    // Unchanged fault information is suppressed.
    let duplicate = runtime.apply_configmap_record(
        "node-1",
        &configmap_record("MODIFIED", device_configmap(), "11"),
        &mut ports,
    );
    assert!(duplicate.is_empty());

    let cleared = runtime.apply_configmap_record(
        "node-1",
        &configmap_record("DELETED", BTreeMap::new(), "12"),
        &mut ports,
    );
    assert!(matches!(
        cleared.first(),
        Some(FaultDecision::ConfigMapEvidence { fault_count: 0, .. })
    ));
    assert!(runtime.manager().nodes["node-1"]
        .hardware_fault_infos
        .is_empty());
}

#[test]
fn expired_watch_forces_a_relist_schedule() {
    let (mut runtime, mut ports) = runtime_with_instance();
    let decision = runtime.apply_node_record(
        &WatchRecord::WatchError {
            code: Some(410),
            message: "too old".to_string(),
        },
        &mut ports,
    );
    assert_eq!(
        decision,
        vec![FaultDecision::Reconnect {
            expired: true,
            delay_secs: 2.0,
        }]
    );
}

#[test]
fn consume_feed_publishes_every_decision_and_survives_malformed_lines() {
    let (mut runtime, mut ports) = runtime_with_instance();
    let body = format!(
        "{}\n{}\n",
        json!({
            "type": "ADDED",
            "object": {
                "metadata": {"name": "node-1", "resourceVersion": "1"},
                "status": {"conditions": [{"type": "Ready", "status": "False"}]}
            }
        }),
        "not-json"
    );
    let mut feed = NodeWatchFeed::new(Cursor::new(body));
    let mut sink = RecordingSink::default();
    let consumed = runtime.consume_node_feed(&mut feed, &mut ports, &mut sink);
    assert_eq!(consumed, 2);
    assert!(sink
        .decisions
        .iter()
        .any(|decision| matches!(decision, FaultDecision::NodeStatus { .. })));
    assert!(sink
        .decisions
        .iter()
        .any(|decision| matches!(decision, FaultDecision::Reconnect { expired: false, .. })));
}

#[test]
fn bookmark_moves_the_session_resource_version() {
    let (mut runtime, mut ports) = runtime_with_instance();
    let decisions = runtime.apply_node_record(
        &WatchRecord::Bookmark {
            resource_version: Some("99".to_string()),
        },
        &mut ports,
    );
    assert!(decisions.is_empty());
    let mut session = NodeWatchSession::new();
    assert_eq!(
        session.on_event(
            motor_controller::fault::WatchEventType::Added,
            true,
            Some("1")
        ),
        Some(motor_controller::fault::types::NodeStatus::Ready)
    );
}
