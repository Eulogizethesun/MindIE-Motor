// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 `--test heartbeat`: endpoint-state facts consumed by heartbeats and the
//! daemon's suicide arbitration.

use std::collections::BTreeMap;

use motor_node_manager::endpoint_state::HeartbeatState;
use motor_node_manager::error::NodeManagerError;
use motor_node_manager::runtime::RuntimeState;
use motor_types::{Endpoint, EndpointStatus, StartCmdMsg};

fn endpoint(id: i64, status: EndpointStatus) -> Endpoint {
    Endpoint {
        id,
        ip: "10.0.0.1".to_string(),
        business_port: format!("{}", 8000 + id),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status,
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: motor_types::Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

fn start_command(instance_id: i64, endpoints: Vec<Endpoint>) -> StartCmdMsg {
    StartCmdMsg {
        job_name: "job".to_string(),
        role: "union".to_string(),
        instance_id,
        endpoints,
        master_dp_ip: "10.0.0.2".to_string(),
        ranktable: None,
        d2d_peer_ips: None,
        node_rank: 0,
        extra_env: BTreeMap::new(),
    }
}

#[test]
fn update_endpoint_replaces_the_set_and_bumps_the_generation() {
    let mut state = HeartbeatState::new();
    assert_eq!(state.instance_id(), -1);
    state.update_endpoint(&start_command(5, vec![endpoint(0, EndpointStatus::Normal)]));
    assert_eq!(state.job_name(), "job");
    assert_eq!(state.role(), "union");
    assert_eq!(state.instance_id(), 5);
    assert_eq!(state.generation(), 1);
    assert!(state.is_within_grace_period());
    assert!(state.check_all_endpoints_normal());
}

#[test]
fn normal_and_abnormal_ids_exclude_retired_endpoints() {
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(
        1,
        vec![
            endpoint(0, EndpointStatus::Normal),
            endpoint(1, EndpointStatus::Abnormal),
            endpoint(2, EndpointStatus::Normal),
        ],
    ));
    assert_eq!(state.normal_endpoint_ids(), vec![0, 2]);
    assert_eq!(state.abnormal_endpoint_ids(), vec![1]);
    assert!(state.has_abnormal_endpoints());
    state.retire_endpoints(&[1]).expect("retire");
    assert!(state.abnormal_endpoint_ids().is_empty());
    assert!(!state.has_abnormal_endpoints());
    assert_eq!(state.generation(), 2);
}

#[test]
fn retiring_an_unmanaged_endpoint_is_an_error() {
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(1, vec![endpoint(0, EndpointStatus::Normal)]));
    assert_eq!(
        state.validate_retire_endpoints(&[5, 7]),
        Err(NodeManagerError::UnmanagedEndpoints(vec![5, 7]))
    );
    assert_eq!(
        state.retire_endpoints(&[5]),
        Err(NodeManagerError::UnmanagedEndpoints(vec![5]))
    );
}

#[test]
fn recovering_accepts_initial_but_normal_does_not() {
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(
        1,
        vec![endpoint(0, EndpointStatus::Initial)],
    ));
    assert!(state.check_all_endpoints_recovering());
    assert!(!state.check_all_endpoints_normal());
    assert!(!HeartbeatState::new().check_all_endpoints_normal());
    assert!(!HeartbeatState::new().check_all_endpoints_recovering());
}

#[test]
fn pause_and_resume_flip_endpoint_statuses() {
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(1, vec![endpoint(0, EndpointStatus::Normal)]));
    state.pause_all_endpoints();
    assert!(!state.check_all_endpoints_normal());
    assert_eq!(
        state.active_statuses().get(&0),
        Some(&EndpointStatus::Paused)
    );
    state.resume_all_endpoints();
    assert!(state.check_all_endpoints_normal());
}

#[test]
fn runtime_state_mapping_matches_the_frozen_table() {
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(
        1,
        vec![
            endpoint(0, EndpointStatus::Initial),
            endpoint(1, EndpointStatus::Paused),
        ],
    ));
    assert_eq!(
        state.apply_runtime_state(0, RuntimeState::Running, 1),
        Some(EndpointStatus::Wait2start)
    );
    assert_eq!(
        state.apply_runtime_state(0, RuntimeState::Starting, 1),
        Some(EndpointStatus::Wait2start)
    );
    assert_eq!(
        state.apply_runtime_state(0, RuntimeState::Ready, 1),
        Some(EndpointStatus::Normal)
    );
    assert_eq!(
        state.apply_runtime_state(0, RuntimeState::Unhealthy, 1),
        Some(EndpointStatus::Abnormal)
    );
    assert_eq!(
        state.apply_runtime_state(0, RuntimeState::Stopped, 1),
        Some(EndpointStatus::Abnormal)
    );
    // A manually PAUSED endpoint keeps PAUSED (PreStop).
    assert_eq!(
        state.apply_runtime_state(1, RuntimeState::Ready, 1),
        Some(EndpointStatus::Paused)
    );
}

#[test]
fn a_stale_generation_discards_the_observation() {
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(
        1,
        vec![endpoint(0, EndpointStatus::Initial)],
    ));
    assert_eq!(state.apply_runtime_state(0, RuntimeState::Ready, 99), None);
    assert_eq!(
        state.active_statuses().get(&0),
        Some(&EndpointStatus::Initial)
    );
}

#[test]
fn the_grace_window_ends_after_a_normal_observation() {
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(
        1,
        vec![endpoint(0, EndpointStatus::Initial)],
    ));
    assert!(state.is_within_grace_period());
    state.apply_runtime_state(0, RuntimeState::Ready, 1);
    assert!(!state.is_within_grace_period());
}

#[test]
fn retired_endpoints_are_excluded_from_the_heartbeat_payload() {
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(
        4,
        vec![
            endpoint(0, EndpointStatus::Normal),
            endpoint(1, EndpointStatus::Normal),
        ],
    ));
    state.retire_endpoints(&[1]).expect("retire");
    let message = state.heartbeat_message("10.9.9.9");
    assert_eq!(message.ins_id, 4);
    assert_eq!(message.ip, "10.9.9.9");
    let mut expected = BTreeMap::new();
    expected.insert(0, EndpointStatus::Normal);
    assert_eq!(message.status, expected);
}

#[test]
fn headless_endpoints_are_filtered_unless_requested() {
    let mut headless = endpoint(3, EndpointStatus::Normal);
    headless.headless = true;
    let mut state = HeartbeatState::new();
    state.update_endpoint(&start_command(
        1,
        vec![endpoint(0, EndpointStatus::Normal), headless],
    ));
    assert_eq!(state.endpoints(false).len(), 1);
    assert_eq!(state.endpoints(true).len(), 2);
    assert_eq!(state.active_endpoints(false).len(), 1);
}

#[test]
fn started_after_restore_is_a_settable_fact() {
    let mut state = HeartbeatState::new();
    assert!(!state.is_started_after_restore());
    state.set_started_after_restore(true);
    assert!(state.is_started_after_restore());
}
