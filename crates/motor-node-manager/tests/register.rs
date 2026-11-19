// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 `--test register`: start-command validation and register payloads.

use std::collections::BTreeMap;

use motor_config::node_manager::NodeManagerConfig;
use motor_node_manager::register::RegisterState;
use motor_types::{Endpoint, EndpointStatus, StartCmdMsg};

fn config(endpoint_num: i64) -> NodeManagerConfig {
    let mut config = NodeManagerConfig::default();
    config.basic_config.job_name = Some("job".to_string());
    config.basic_config.model_name = "model".to_string();
    config.basic_config.engine_type = Some("vllm".to_string());
    config.basic_config.nnodes = 2;
    config.endpoint_config.endpoint_num = endpoint_num;
    config.endpoint_config.service_ports = vec!["8000".to_string(), "8001".to_string()];
    config.endpoint_config.bootstrap_port = Some(9000);
    config.api_config.pod_ip = Some("10.0.0.1".to_string());
    config.api_config.node_manager_port = 1026;
    config
}

fn endpoint(id: i64, ip: &str) -> Endpoint {
    Endpoint {
        id,
        ip: ip.to_string(),
        business_port: format!("{}", 8000 + id),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: EndpointStatus::Initial,
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: motor_types::Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

fn start_command(endpoints: Vec<Endpoint>) -> StartCmdMsg {
    StartCmdMsg {
        job_name: "job".to_string(),
        role: "decode".to_string(),
        instance_id: 9,
        endpoints,
        master_dp_ip: "10.0.0.2".to_string(),
        ranktable: None,
        d2d_peer_ips: Some(vec!["10.0.0.3".to_string()]),
        node_rank: 1,
        extra_env: BTreeMap::from([(
            "VLLM_ELASTIC_EP_SCALE_UP_LAUNCH".to_string(),
            "1".to_string(),
        )]),
    }
}

#[test]
fn start_command_validation_matches_job_count_and_pod_ip() {
    let config = config(2);
    let good = start_command(vec![endpoint(0, "10.0.0.1"), endpoint(1, "10.0.0.1")]);
    assert!(RegisterState::check_cmd_parameters(&good, &config));

    let mut wrong_job = good.clone();
    wrong_job.job_name = "other".to_string();
    assert!(!RegisterState::check_cmd_parameters(&wrong_job, &config));

    let wrong_count = start_command(vec![endpoint(0, "10.0.0.1")]);
    assert!(!RegisterState::check_cmd_parameters(&wrong_count, &config));

    let wrong_ip = start_command(vec![endpoint(0, "10.0.0.9"), endpoint(1, "10.0.0.1")]);
    assert!(!RegisterState::check_cmd_parameters(&wrong_ip, &config));
}

#[test]
fn parse_start_cmd_records_the_launch_parameters() {
    let config = config(2);
    let mut state = RegisterState::new();
    assert!(state.get_restart_params().is_none());
    let command = start_command(vec![endpoint(0, "10.0.0.1"), endpoint(1, "10.0.0.1")]);
    assert!(state.parse_start_cmd(&command, &config, false));
    assert!(state.is_working);
    let params = state.get_restart_params().expect("restart params");
    assert_eq!(params.role, "decode");
    assert_eq!(params.instance_id, 9);
    assert_eq!(params.node_rank, 1);
    assert_eq!(params.master_dp_ip, "10.0.0.2");
    assert_eq!(params.endpoints.len(), 2);
    assert_eq!(
        params.extra_env.get("VLLM_ELASTIC_EP_SCALE_UP_LAUNCH"),
        Some(&"1".to_string())
    );
}

#[test]
fn a_mismatched_start_command_is_rejected_without_mutation() {
    let config = config(2);
    let mut state = RegisterState::new();
    let mut command = start_command(vec![endpoint(0, "10.0.0.1")]);
    command.instance_id = 77;
    assert!(!state.parse_start_cmd(&command, &config, false));
    assert!(!state.is_working);
    assert_eq!(state.instance_id, 0);
    assert!(state.endpoints.is_empty());
}

#[test]
fn snapshot_master_is_set_only_for_rank_zero_on_a_cold_start() {
    let mut config = config(2);
    config.snapshot_config.enable_snapshot = true;
    let endpoints = vec![endpoint(0, "10.0.0.1"), endpoint(1, "10.0.0.1")];
    let mut command = start_command(endpoints.clone());

    let mut rank_zero = RegisterState::new();
    command.node_rank = 0;
    assert!(rank_zero.parse_start_cmd(&command, &config, false));
    assert!(rank_zero.is_snapshot_master);

    let mut rank_one = RegisterState::new();
    command.node_rank = 1;
    assert!(rank_one.parse_start_cmd(&command, &config, false));
    assert!(!rank_one.is_snapshot_master);

    let mut restored = RegisterState::new();
    command.node_rank = 0;
    assert!(restored.parse_start_cmd(&command, &config, true));
    assert!(!restored.is_snapshot_master);
}

#[test]
fn register_message_carries_the_frozen_fields() {
    let config = config(2);
    let mut state = RegisterState::new();
    state.parse_start_cmd(
        &start_command(vec![endpoint(0, "10.0.0.1"), endpoint(1, "10.0.0.1")]),
        &config,
        false,
    );
    let message = state.build_register_msg(&config).expect("register msg");
    assert_eq!(message.job_name, "job");
    assert_eq!(message.model_name, "model");
    assert_eq!(message.engine_type.as_deref(), Some("vllm"));
    assert_eq!(message.role, "union");
    assert_eq!(message.pod_ip, "10.0.0.1");
    assert_eq!(message.business_port, vec!["8000", "8001"]);
    assert_eq!(message.bootstrap_port, Some(9000));
    assert_eq!(message.nm_port, "1026");
    assert_eq!(message.nnodes, 2);
    assert!(message.enable_multi_endpoints);
    assert!(!message.is_master);
}

#[test]
fn register_message_is_none_without_a_job_name() {
    let mut config = config(2);
    config.basic_config.job_name = None;
    let state = RegisterState::new();
    assert!(state.build_register_msg(&config).is_none());
}

#[test]
fn reregister_requires_a_started_instance() {
    let config = config(2);
    let mut state = RegisterState::new();
    assert!(state.build_reregister_msg(&config).is_none());
    state.parse_start_cmd(
        &start_command(vec![endpoint(0, "10.0.0.1"), endpoint(1, "10.0.0.1")]),
        &config,
        false,
    );
    let message = state.build_reregister_msg(&config).expect("reregister msg");
    assert_eq!(message.instance_id, 9);
    assert_eq!(message.node_rank, 1);
    assert_eq!(message.endpoints.len(), 2);
    assert_eq!(message.nm_port, "1026");
}

#[test]
fn ranktable_is_written_as_pretty_json() {
    let config = config(2);
    let mut state = RegisterState::new();
    let mut command = start_command(vec![endpoint(0, "10.0.0.1"), endpoint(1, "10.0.0.1")]);
    command.ranktable = Some(motor_types::Ranktable {
        version: "1.0".to_string(),
        status: "completed".to_string(),
        server_count: "1".to_string(),
        server_list: Vec::new(),
    });
    state.parse_start_cmd(&command, &config, false);
    let path = std::env::temp_dir().join(format!(
        "motor-p6-ranktable-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    ));
    state.write_ranktable(&path).expect("write ranktable");
    let text = std::fs::read_to_string(&path).expect("read ranktable");
    let _ = std::fs::remove_file(&path);
    let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    assert_eq!(parsed["version"], "1.0");
    assert_eq!(parsed["server_count"], "1");
}
