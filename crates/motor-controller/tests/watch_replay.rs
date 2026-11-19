// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p9 acceptance: recorded Node / ConfigMap watch events replay identically.
//!
//! Events and expectations are frozen from the Python `ResourceMonitor`
//! handlers (`fixtures/p9/watch_replay.json`, `scripts/gen_p9_configmap_golden.py`).
//! The `410 Gone` cases are behavioural: a re-list must never lose the state
//! change that happened during the gap.

use std::collections::BTreeMap;
use std::path::PathBuf;

use motor_controller::fault::{
    compute_backoff, process_configmap_data, ConfigMapWatchSession, FaultInfo, NodeStatus,
    NodeWatchSession, WatchEventType,
};
use serde_json::{json, Value};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p9/watch_replay.json")
}

fn load_fixture() -> Value {
    let raw = std::fs::read_to_string(fixture_path()).expect("read p9 watch replay fixture");
    serde_json::from_str(&raw).expect("parse p9 watch replay fixture")
}

fn data_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .map(|object| {
            object
                .iter()
                .map(|(key, item)| (key.clone(), item.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn distribute(faults: &[FaultInfo]) -> Vec<Value> {
    let mut values: Vec<Value> = faults
        .iter()
        .map(|fault| {
            json!({
                "fault_category": fault.fault_category,
                "fault_level": fault.fault_level.value(),
                "fault_code": fault.fault_code,
                "fault_type": fault.fault_type,
                "npu_name": fault.npu_name,
                "origin_fault_level": fault.origin_fault_level,
            })
        })
        .collect();
    values.sort_by_key(|value| {
        (
            value["fault_code"].as_i64().unwrap_or_default(),
            value["npu_name"].as_str().unwrap_or_default().to_string(),
        )
    });
    values
}

#[test]
fn recorded_watch_events_replay_matches_the_python_reference() {
    let fixture = load_fixture();
    assert_eq!(fixture["phase"], "p9");
    assert_eq!(
        fixture["python_reference_commit"]
            .as_str()
            .expect("python reference commit")
            .len(),
        40
    );
    let backoff = &fixture["backoff"];
    let normal: Vec<f64> = backoff["normal"]
        .as_array()
        .expect("normal backoff")
        .iter()
        .map(|value| value.as_f64().expect("delay"))
        .collect();
    let expired: Vec<f64> = backoff["expired_410"]
        .as_array()
        .expect("410 backoff")
        .iter()
        .map(|value| value.as_f64().expect("delay"))
        .collect();
    for (failures, expected) in normal.iter().enumerate() {
        assert_eq!(
            compute_backoff(u32::try_from(failures).expect("small index"), false),
            *expected,
            "normal backoff at {failures} failures"
        );
    }
    for (failures, expected) in expired.iter().enumerate() {
        assert_eq!(
            compute_backoff(u32::try_from(failures).expect("small index"), true),
            *expected,
            "410 backoff at {failures} failures"
        );
    }

    let cases = fixture["cases"].as_array().expect("cases array");
    assert_eq!(
        cases.len(),
        fixture["case_count"].as_u64().expect("case_count") as usize
    );

    for case in cases {
        let name = case["name"].as_str().expect("case name");
        let events = case["events"].as_array().expect("events");
        let expected = case["expected"].as_array().expect("expected array");
        assert_eq!(
            events.len(),
            expected.len(),
            "{name}: one expectation per event"
        );

        let mut node_session = NodeWatchSession::new();
        let mut configmap_session = ConfigMapWatchSession::new();
        for (event, want) in events.iter().zip(expected) {
            match event["type"].as_str().expect("event type") {
                "node" => {
                    let kind = WatchEventType::parse(event["event"].as_str().expect("event kind"))
                        .expect("known event kind");
                    let ready = event["ready"].as_bool().expect("ready flag");
                    let actual = node_session.on_event(kind, ready, Some("1"));
                    let wanted = if want.is_null() {
                        None
                    } else {
                        let status = match want["status"].as_str().expect("status") {
                            "READY" => NodeStatus::Ready,
                            "NOT_READY" => NodeStatus::NotReady,
                            other => panic!("{name}: unknown status {other}"),
                        };
                        Some(status)
                    };
                    assert_eq!(actual, wanted, "{name}: node event {event}");
                }
                "configmap" => {
                    let kind = WatchEventType::parse(event["event"].as_str().expect("event kind"))
                        .expect("known event kind");
                    let data = data_map(&event["data"]);
                    let actual = configmap_session
                        .on_event(kind, &data, Some("1"))
                        .map(|faults| distribute(&faults));
                    let wanted = if want.is_null() {
                        None
                    } else {
                        let mut faults: Vec<Value> =
                            want["faults"].as_array().expect("faults").clone();
                        faults.sort_by_key(|value| {
                            (
                                value["fault_code"].as_i64().unwrap_or_default(),
                                value["npu_name"].as_str().unwrap_or_default().to_string(),
                            )
                        });
                        Some(faults)
                    };
                    assert_eq!(actual, wanted, "{name}: configmap event");
                }
                other => panic!("{name}: unknown event source {other}"),
            }
        }
    }
}

#[test]
fn relist_after_410_never_loses_the_gap_change() {
    let mut session = ConfigMapWatchSession::new();
    let mut first = BTreeMap::new();
    first.insert(
        "DeviceInfoCfg".to_string(),
        json!({
            "DeviceInfo": {"DeviceList": {"huawei.com/npu-Fault": [{
                "fault_type": "CardUnhealthy",
                "npu_name": "npu-0",
                "fault_level": "RestartBusiness",
                "fault_code": "0x1001"
            }]}}
        })
        .to_string(),
    );
    assert!(session
        .on_event(WatchEventType::Added, &first, Some("10"))
        .is_some());

    // The watch expires; while re-listing the fault escalates to SeparateNPU.
    assert!(session.on_error(Some(410)) > 0.0);
    assert!(session.needs_relist());
    let mut escalated = BTreeMap::new();
    escalated.insert(
        "DeviceInfoCfg".to_string(),
        json!({
            "DeviceInfo": {"DeviceList": {"huawei.com/npu-Fault": [{
                "fault_type": "CardUnhealthy",
                "npu_name": "npu-0",
                "fault_level": "SeparateNPU",
                "fault_code": "0x1001"
            }]}}
        })
        .to_string(),
    );
    session.on_relist("20");
    let delivered = session
        .on_event(WatchEventType::Added, &escalated, Some("20"))
        .expect("gap change must be delivered");
    assert_eq!(delivered[0].fault_level.value(), 6);

    // A re-list with no object must deliver the empty evidence, not silence.
    assert!(session.on_error(Some(410)) > 0.0);
    assert_eq!(session.on_relist_missing(), Some(Vec::new()));
    assert!(process_configmap_data(&first).len() == 1);
}

#[test]
fn node_relist_after_410_delivers_not_ready_for_a_deleted_node() {
    let mut session = NodeWatchSession::new();
    assert_eq!(
        session.on_event(WatchEventType::Added, true, Some("1")),
        Some(NodeStatus::Ready)
    );
    assert!(session.on_error(Some(410)) > 0.0);
    session.on_relist("2");
    assert_eq!(session.on_relist_missing(), Some(NodeStatus::NotReady));
}
