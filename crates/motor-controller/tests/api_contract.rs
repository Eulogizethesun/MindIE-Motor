// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p8 batch 1: management API contract for the routes whose domain exists in
//! this batch (`heartbeat`, `check_instance`, `startup`, `readiness`,
//! `liveness`). Response shapes mirror `controller_api.py` at the frozen tag.

use std::collections::BTreeMap;
use std::sync::Arc;

use motor_controller::api::{
    handle_request, ApiRequest, DeployMode, ModuleHealthProvider, StandaloneHealth, StandbyRole,
};
use motor_controller::instance_manager::{Clock, InstanceManager, InstanceManagerConfig};
use motor_types::{Endpoint, EndpointStatus, InsStatus, Instance, ParallelConfig, Workload};
use serde_json::{json, Value};

#[derive(Debug)]
struct FixedClock(f64);

impl Clock for FixedClock {
    fn now(&self) -> f64 {
        self.0
    }
}

fn manager_with_instance() -> InstanceManager {
    let manager = InstanceManager::with_ports(
        InstanceManagerConfig {
            check_interval_seconds: 1,
            enable_dp_scale_down: false,
        },
        Arc::new(motor_controller::instance_manager::AlwaysHealthyProbe),
        Arc::new(motor_controller::instance_manager::NoopShutdownSink),
        Arc::new(FixedClock(100.0)),
    );
    let mut pod = BTreeMap::new();
    pod.insert(
        0,
        Endpoint {
            id: 0,
            ip: "10.0.0.1".to_string(),
            business_port: "8000".to_string(),
            bootstrap_port: None,
            kv_events_port: None,
            kv_replay_port: None,
            status: EndpointStatus::Normal,
            device_infos: Vec::new(),
            hb_timestamp: 100.0,
            workload: Workload::default(),
            headless: false,
            engine_rank: None,
        },
    );
    let mut endpoints = BTreeMap::new();
    endpoints.insert("10.0.0.1".to_string(), pod);
    let instance = Instance {
        job_name: "job".to_string(),
        model_name: "model".to_string(),
        engine_type: Some("vllm".to_string()),
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id: 7,
        role: "prefill".to_string(),
        status: InsStatus::Active,
        parallel_config: Some(ParallelConfig::default()),
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints,
        gathered_workload: Workload::default(),
    };
    assert!(manager.add_instance(instance));
    manager
}

fn post(path: &str, body: Value) -> ApiRequest {
    ApiRequest::new("POST", path, Some(body))
}

fn get(path: &str) -> ApiRequest {
    ApiRequest::new("GET", path, None)
}

#[test]
fn heartbeat_success_returns_python_tuple() {
    let manager = manager_with_instance();
    let request = post(
        "/controller/heartbeat",
        json!({
            "job_name": "job",
            "ins_id": 7,
            "ip": "10.0.0.1",
            "status": {"0": "normal"}
        }),
    );
    let response = handle_request(&request, &manager, &StandaloneHealth);
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({"result": [true, 200]}));
}

#[test]
fn heartbeat_unknown_instance_maps_to_503() {
    let manager = manager_with_instance();
    let request = post(
        "/controller/heartbeat",
        json!({
            "job_name": "ghost",
            "ins_id": 99,
            "ip": "10.0.0.9",
            "status": {}
        }),
    );
    let response = handle_request(&request, &manager, &StandaloneHealth);
    assert_eq!(response.status, 503);
    assert_eq!(response.body, json!({"detail": "Service Unavailable"}));
}

#[test]
fn heartbeat_mismatched_status_ids_map_to_500() {
    let manager = manager_with_instance();
    let request = post(
        "/controller/heartbeat",
        json!({
            "job_name": "job",
            "ins_id": 7,
            "ip": "10.0.0.1",
            "status": {"1": "normal"}
        }),
    );
    let response = handle_request(&request, &manager, &StandaloneHealth);
    assert_eq!(response.status, 500);
    assert_eq!(response.body, json!({"detail": "Internal Server Error"}));
}

#[test]
fn malformed_heartbeat_body_keeps_the_python_error_envelope() {
    let manager = manager_with_instance();
    let request = post("/controller/heartbeat", json!({"ins_id": "not-a-number"}));
    let response = handle_request(&request, &manager, &StandaloneHealth);
    assert_eq!(response.status, 200);
    assert_eq!(
        response.body,
        json!({"error": "Invalid HeartbeatMsg format"})
    );
}

#[test]
fn check_instance_accepts_integers_only() {
    let manager = manager_with_instance();
    let found = handle_request(
        &post("/controller/check_instance", json!({"instance_id": 7})),
        &manager,
        &StandaloneHealth,
    );
    assert_eq!(found.body, json!({"exists": true}));

    let missing = handle_request(
        &post("/controller/check_instance", json!({"instance_id": 8})),
        &manager,
        &StandaloneHealth,
    );
    assert_eq!(missing.body, json!({"exists": false}));

    for invalid in [
        json!({"instance_id": true}),
        json!({"instance_id": "7"}),
        json!({}),
    ] {
        let response = handle_request(
            &post("/controller/check_instance", invalid),
            &manager,
            &StandaloneHealth,
        );
        assert_eq!(response.body, json!({"error": "Invalid instance_id"}));
    }
}

#[test]
fn startup_readiness_and_liveness_probes() {
    let manager = manager_with_instance();
    assert_eq!(
        handle_request(&get("/startup"), &manager, &StandaloneHealth).body,
        json!({"message": "Controller startup"})
    );
    assert_eq!(
        handle_request(&get("/readiness"), &manager, &StandaloneHealth).body,
        json!({"message": "Controller is ready"})
    );
    assert_eq!(
        handle_request(&get("/liveness"), &manager, &StandaloneHealth).body,
        json!({"message": "Controller is alive"})
    );
}

struct Health {
    mode: DeployMode,
    role: Option<StandbyRole>,
    healthy: bool,
}

impl ModuleHealthProvider for Health {
    fn deploy_mode(&self) -> DeployMode {
        self.mode
    }

    fn role(&self) -> Option<StandbyRole> {
        self.role
    }

    fn overall_healthy(&self) -> bool {
        self.healthy
    }
}

#[test]
fn readiness_rejects_unhealthy_and_standby() {
    let manager = manager_with_instance();
    let unhealthy = Health {
        mode: DeployMode::Standalone,
        role: None,
        healthy: false,
    };
    let response = handle_request(&get("/readiness"), &manager, &unhealthy);
    assert_eq!(response.status, 503);
    assert_eq!(
        response.body,
        json!({"detail": {"message": "Controller is not ready", "reason": "Overall not healthy"}})
    );

    let standby = Health {
        mode: DeployMode::MasterStandby,
        role: Some(StandbyRole::Standby),
        healthy: true,
    };
    let response = handle_request(&get("/readiness"), &manager, &standby);
    assert_eq!(response.status, 503);
    assert_eq!(
        response.body,
        json!({"detail": {"message": "Controller is not ready", "reason": "Not master"}})
    );

    let master = Health {
        mode: DeployMode::MasterStandby,
        role: Some(StandbyRole::Master),
        healthy: true,
    };
    assert_eq!(
        handle_request(&get("/readiness"), &manager, &master).status,
        200
    );
}

#[test]
fn liveness_rejects_unhealthy_process() {
    let manager = manager_with_instance();
    let unhealthy = Health {
        mode: DeployMode::Standalone,
        role: None,
        healthy: false,
    };
    let response = handle_request(&get("/liveness"), &manager, &unhealthy);
    assert_eq!(response.status, 503);
    assert_eq!(
        response.body,
        json!({"detail": {"message": "Controller is not alive", "reason": "Overall not healthy"}})
    );
}

#[test]
fn unknown_route_is_404() {
    let manager = manager_with_instance();
    let response = handle_request(
        &post("/controller/does_not_exist", json!({})),
        &manager,
        &StandaloneHealth,
    );
    assert_eq!(response.status, 404);
    assert_eq!(response.body, json!({"detail": "Not Found"}));
}
