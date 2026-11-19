// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test port_allocator`: probe/strict/auto semantics, reserved-port
//! skipping, conflict messages, matrix rendering and the three component
//! entry points.

use std::collections::BTreeSet;
use std::net::TcpListener;
use std::time::Duration;

use motor_config::coordinator::CoordinatorConfig;
use motor_config::node_manager::{ApiConfig as NodeApiConfig, NodeManagerConfig};
use motor_rt::port_allocator::{
    apply_controller_ports, apply_coordinator_ports, apply_node_manager_ports, render_matrix,
    PortAllocator, PortConflictError, PortRow,
};

fn hold_port() -> (TcpListener, i64) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = i64::from(listener.local_addr().expect("addr").port());
    (listener, port)
}

fn free_port() -> i64 {
    let (listener, port) = hold_port();
    drop(listener);
    port
}

#[test]
fn probe_reports_free_and_busy_ports() {
    let (_listener, busy) = hold_port();
    assert!(!PortAllocator::probe_tcp(
        "127.0.0.1",
        busy,
        Duration::from_millis(100)
    ));
    let free = free_port();
    assert!(PortAllocator::probe_tcp(
        "127.0.0.1",
        free,
        Duration::from_millis(100)
    ));
}

#[test]
fn strict_keeps_a_free_port_and_names_the_conflict() {
    let free = free_port();
    assert_eq!(
        PortAllocator::allocate_strict("127.0.0.1", free, "api", Duration::from_millis(100))
            .expect("free"),
        free
    );
    let (_listener, busy) = hold_port();
    let error =
        PortAllocator::allocate_strict("127.0.0.1", busy, "api", Duration::from_millis(100))
            .unwrap_err();
    assert_eq!(
        error.0,
        format!("[Port] api port {busy} is in use on 127.0.0.1; this port must be exclusive.")
    );
}

#[test]
fn auto_scans_past_busy_ports_and_skips_reserved_ports() {
    let (listener, busy) = hold_port();
    // Keep the next candidate busy as well by reserving it.
    let mut skip = BTreeSet::new();
    skip.insert(busy);
    let chosen = PortAllocator::allocate_auto(
        "127.0.0.1",
        busy,
        "svc",
        100,
        Duration::from_millis(100),
        Some(&skip),
    )
    .expect("allocated");
    assert!(chosen > busy);
    assert!(PortAllocator::probe_tcp(
        "127.0.0.1",
        chosen,
        Duration::from_millis(100)
    ));
    drop(listener);
}

#[test]
fn auto_reports_the_exhausted_range() {
    let (_listener, busy) = hold_port();
    let error = PortAllocator::allocate_auto(
        "127.0.0.1",
        busy,
        "svc",
        1,
        Duration::from_millis(100),
        None,
    )
    .unwrap_err();
    assert_eq!(
        error.0,
        format!("[Port] svc: no free port in [{busy}, {busy}] on 127.0.0.1.")
    );
}

#[test]
fn remote_reachability_uses_a_tcp_connect() {
    let (listener, port) = hold_port();
    assert!(PortAllocator::check_remote_reachable(
        "127.0.0.1",
        port,
        Duration::from_millis(200)
    ));
    drop(listener);
    assert!(!PortAllocator::check_remote_reachable(
        "127.0.0.1",
        port,
        Duration::from_millis(50)
    ));
}

#[test]
fn matrix_rendering_matches_the_python_format() {
    let rows = vec![PortRow {
        component: "Coordinator".to_string(),
        bind_host: "0.0.0.0".to_string(),
        port: 1025,
        proto: "TCP".to_string(),
        strategy: "strict".to_string(),
        purpose: "infer API (external)".to_string(),
    }];
    let lines = render_matrix(&rows);
    assert_eq!(lines.len(), 5);
    assert_eq!(
        lines[3],
        "[Port Matrix] Coordinator   0.0.0.0         1025    TCP     strict      infer API (external)"
    );
    assert!(lines[0].contains("================"));
    assert!(render_matrix(&[]).is_empty());
}

fn coordinator_config() -> CoordinatorConfig {
    let mut config = CoordinatorConfig::default();
    config.port_allocator_config.enable = false;
    config.port_allocator_config.bind_host = "127.0.0.1".to_string();
    config.api_config.coordinator_api_infer_port = 18001;
    config.api_config.coordinator_api_mgmt_port = 18002;
    config.api_config.coordinator_obs_port = 18003;
    config.inference_workers_config.worker_metaserver_base_port = 0;
    config
        .scheduler_config
        .kv_conductor_config
        .conductor_service = String::new();
    config.render_config.enable = false;
    config.prometheus_metrics_config.enable_kv_store_metrics = false;
    config
}

#[test]
fn coordinator_entry_keeps_config_ports_when_the_allocator_is_disabled() {
    let mut config = coordinator_config();
    let rows = apply_coordinator_ports(&mut config).expect("apply");
    assert_eq!(config.api_config.coordinator_api_infer_port, 18001);
    assert_eq!(config.api_config.coordinator_api_mgmt_port, 18002);
    assert_eq!(config.api_config.coordinator_obs_port, 18003);
    assert_eq!(rows[0].strategy, "config");
    assert_eq!(rows[0].purpose, "infer API (external)");
    assert_eq!(rows.len(), 3);
}

#[test]
fn coordinator_strict_conflict_is_reported() {
    let mut config = coordinator_config();
    config.port_allocator_config.enable = true;
    let (_listener, busy) = hold_port();
    config.api_config.coordinator_api_infer_port = busy;
    let error = apply_coordinator_ports(&mut config).unwrap_err();
    assert!(error.0.contains("must be exclusive"));
}

#[test]
fn coordinator_rows_cover_workers_conductor_render_metrics_and_etcd() {
    let mut config = coordinator_config();
    config.inference_workers_config.worker_metaserver_base_port = 19000;
    config.inference_workers_config.num_workers = 2;
    config
        .scheduler_config
        .kv_conductor_config
        .conductor_service = "10.0.0.5:19999".to_string();
    config.scheduler_config.kv_conductor_config.http_server_port = 18004;
    config.render_config.enable = true;
    config.render_config.endpoint.host = "127.0.0.1".to_string();
    config.render_config.endpoint.port = 18005;
    config.prometheus_metrics_config.enable_kv_store_metrics = true;
    config.prometheus_metrics_config.kv_store_backend = "mooncake".to_string();
    config.prometheus_metrics_config.kv_store_metrics_endpoint =
        "http://10.0.0.6:19090/metrics".to_string();
    config.etcd_config.enable_etcd_persistence = true;
    let rows = apply_coordinator_ports(&mut config).expect("apply");
    let purposes: Vec<&str> = rows.iter().map(|row| row.purpose.as_str()).collect();
    assert!(purposes.contains(&"worker metaserver #0"));
    assert!(purposes.contains(&"worker metaserver #1"));
    assert!(purposes.contains(&"infer API (external)"));
    assert!(purposes
        .iter()
        .any(|purpose| purpose.starts_with("KV pool conductor")));
    assert!(purposes.contains(&"vLLM Render sidecar"));
    assert!(purposes.contains(&"KV store Prometheus scrape"));
    assert!(purposes.contains(&"etcd persistence"));
    assert_eq!(
        config.scheduler_config.kv_conductor_config.http_server_port,
        18004
    );
}

#[test]
fn controller_entry_renders_both_ports_and_etcd() {
    let mut config = motor_config::controller::ControllerConfig::default();
    config.port_allocator_config.enable = false;
    config.port_allocator_config.bind_host = "127.0.0.1".to_string();
    config.api_config.controller_api_port = 18101;
    config.api_config.observability_api_port = 18102;
    config.etcd_config.enable_etcd_persistence = true;
    let rows = apply_controller_ports(&mut config).expect("apply");
    assert_eq!(rows[0].port, 18101);
    assert_eq!(rows[0].purpose, "mgmt API (external)");
    assert_eq!(rows[1].port, 18102);
    assert_eq!(rows[2].purpose, "etcd persistence");
}

fn node_manager_config() -> NodeManagerConfig {
    serde_json::from_value::<NodeManagerConfig>(serde_json::json!({
        "api_config": {"pod_ip": "127.0.0.1", "node_manager_port": 18201},
        "basic_config": {"role": "decode"},
        "port_allocator_config": {"enable": false, "bind_host": "127.0.0.1"},
        "endpoint_config": {"endpoint_num": 2, "base_port": 18210, "service_ports": ["18211", "18212"]},
        "single_container_config": {"single_container_flag": false},
        "kv_cache_store_config": {"enable": true, "port": 18220, "store_http_port": 18221},
    }))
    .expect("node manager config")
}

#[test]
fn node_manager_entry_allocates_service_ports_and_kv_store_rows() {
    let mut config = node_manager_config();
    let rows = apply_node_manager_ports(&mut config).expect("apply");
    assert_eq!(config.api_config.node_manager_port, 18201);
    assert_eq!(config.endpoint_config.service_ports, vec!["18211", "18212"]);
    let purposes: Vec<&str> = rows.iter().map(|row| row.purpose.as_str()).collect();
    assert!(purposes.contains(&"NM API"));
    assert!(purposes.contains(&"DP0 business"));
    assert!(purposes.contains(&"DP1 business"));
    assert!(purposes.contains(&"KV MetaService RPC"));
    assert!(purposes.contains(&"Mooncake store HTTP"));
    assert!(rows
        .iter()
        .any(|row| row.component == "Decode" || row.component == "Engine"));
}

#[test]
fn node_manager_single_container_ports_are_allocated_and_rendered() {
    let mut config = node_manager_config();
    config.single_container_config.single_container_flag = true;
    config.single_container_config.kv_port = Some(18231);
    config.single_container_config.lookup_rpc_port = Some(18232);
    config.single_container_config.dp_rpc_port = Some(18233);
    let rows = apply_node_manager_ports(&mut config).expect("apply");
    let purposes: Vec<&str> = rows.iter().map(|row| row.purpose.as_str()).collect();
    assert!(purposes.contains(&"KV transfer"));
    assert!(purposes.contains(&"KV lookup RPC"));
    assert!(purposes.contains(&"DP RPC"));
    assert_eq!(config.single_container_config.kv_port, Some(18231));
}

#[test]
fn node_manager_business_base_row_is_used_without_service_ports() {
    let mut config: NodeManagerConfig = serde_json::from_value(serde_json::json!({
        "api_config": {"pod_ip": "127.0.0.1", "node_manager_port": 18301},
        "basic_config": {"role": "decode"},
        "port_allocator_config": {"enable": false, "bind_host": "127.0.0.1"},
        "endpoint_config": {"endpoint_num": 1, "base_port": 18310, "service_ports": []},
        "single_container_config": {"single_container_flag": false},
    }))
    .expect("config");
    let rows = apply_node_manager_ports(&mut config).expect("apply");
    assert!(rows.iter().any(|row| row.purpose == "business base"));
    let _ = NodeApiConfig::default();
}

#[test]
fn run_port_setup_appends_aborting() {
    let result = motor_rt::port_allocator::run_port_setup(|| {
        Err(PortConflictError(
            "[Port] api port 1 is in use on x; this port must be exclusive.".to_string(),
        ))
    });
    assert_eq!(
        result.unwrap_err().0,
        "[Port] api port 1 is in use on x; this port must be exclusive. Aborting."
    );
}
