// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p8 acceptance: all 30 `(state, event)` cells, 19 legal and 11 illegal.
//!
//! The expected table is the frozen fixture generated from
//! `InstanceManager.transitions` at the `python-reference` tag
//! (`scripts/gen_p8_state_machine_fixture.py`); the test never re-derives the
//! expectation from the Rust implementation.

use std::collections::BTreeSet;
use std::path::PathBuf;

use motor_controller::state_machine::{matrix, transition, ALL_EVENTS, ALL_STATES};
use motor_types::{InsConditionEvent, InsStatus};
use serde_json::Value;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p8/state_machine_matrix.json")
}

fn load_fixture() -> Value {
    let raw = std::fs::read_to_string(fixture_path()).expect("read p8 state machine fixture");
    serde_json::from_str(&raw).expect("parse p8 state machine fixture")
}

fn status(name: &str) -> InsStatus {
    match name {
        "initial" => InsStatus::Initial,
        "inactive" => InsStatus::Inactive,
        "active" => InsStatus::Active,
        "paused" => InsStatus::Paused,
        "deleted" => InsStatus::Deleted,
        other => panic!("unknown state {other}"),
    }
}

fn event(name: &str) -> InsConditionEvent {
    match name {
        "instance_init" => InsConditionEvent::InstanceInit,
        "instance_heartbeat_timeout" => InsConditionEvent::InstanceHeartbeatTimeout,
        "instance_normal" => InsConditionEvent::InstanceNormal,
        "instance_abnormal" => InsConditionEvent::InstanceAbnormal,
        "instance_paused" => InsConditionEvent::InstancePaused,
        "instance_resumed" => InsConditionEvent::InstanceResumed,
        other => panic!("unknown event {other}"),
    }
}

#[test]
fn fixture_is_the_frozen_python_table() {
    let fixture = load_fixture();
    assert_eq!(fixture["schema"], 1);
    assert_eq!(fixture["phase"], "p8");
    assert_eq!(
        fixture["python_reference_commit"],
        "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
    );
    assert_eq!(fixture["transition_count"], 19);
    let transitions = fixture["transitions"]
        .as_array()
        .expect("transitions array");
    assert_eq!(transitions.len(), 19);
}

#[test]
fn matrix_enumerates_thirty_cells() {
    let cells = matrix();
    let expected = ALL_STATES.len() * ALL_EVENTS.len();
    assert_eq!(expected, 30);
    assert_eq!(cells.len(), expected);

    let keys: BTreeSet<(String, String)> = cells
        .iter()
        .map(|(from, event, _)| (from.as_str().to_string(), event.as_str().to_string()))
        .collect();
    assert_eq!(keys.len(), expected, "every cell appears exactly once");

    let legal = cells
        .iter()
        .filter(|(_, _, target)| target.is_some())
        .count();
    let illegal = cells
        .iter()
        .filter(|(_, _, target)| target.is_none())
        .count();
    assert_eq!(legal, 19, "only 19 legal transitions");
    assert_eq!(illegal, 11, "the remaining 11 cells must be rejected");
}

#[test]
fn every_fixture_transition_matches_the_rust_table() {
    let fixture = load_fixture();
    for entry in fixture["transitions"].as_array().unwrap() {
        let from = status(entry["from"].as_str().unwrap());
        let trigger = event(entry["event"].as_str().unwrap());
        let target = status(entry["to"].as_str().unwrap());
        assert_eq!(
            transition(from, trigger),
            Some(target),
            "{from:?} + {trigger:?} must go to {target:?}"
        );
    }
}

#[test]
fn illegal_cells_are_rejected() {
    let fixture = load_fixture();
    let legal: BTreeSet<(String, String)> = fixture["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["from"].as_str().unwrap().to_string(),
                entry["event"].as_str().unwrap().to_string(),
            )
        })
        .collect();

    let mut checked = 0;
    for (from, trigger, target) in matrix() {
        let key = (from.as_str().to_string(), trigger.as_str().to_string());
        if legal.contains(&key) {
            assert!(target.is_some(), "legal cell {key:?} must resolve");
        } else {
            checked += 1;
            assert_eq!(target, None, "illegal cell {key:?} must be rejected");
        }
    }
    assert_eq!(checked, 11);
}
