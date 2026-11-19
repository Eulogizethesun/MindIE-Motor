// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p8 batch 2: remaining management-API routes and the observability API.

use motor_controller::api::{handle_observability_request, ApiRequest, ApiResponse};
use motor_controller::assembler::{AssemblerConfig, InstanceAssembler, MemoryAssemblerStore};
use motor_controller::instance_manager::{InstanceManager, InstanceManagerConfig};
use motor_controller::observability::{AlarmRecord, Observability};
use motor_controller::runtime::{ControllerRuntime, LocalRecoveryPorts, RuntimeFlags};
use motor_controller::standby::{LifecycleHealth, ModuleHealth, StandbyState};
use motor_controller::SystemClock;
use serde_json::{json, Value};

fn new_runtime(flags: RuntimeFlags) -> ControllerRuntime {
    ControllerRuntime::new(flags)
}

fn runtime_with_health(health: LifecycleHealth) -> ControllerRuntime {
    ControllerRuntime::with_parts(
        RuntimeFlags::default(),
        InstanceManager::new(InstanceManagerConfig {
            check_interval_seconds: 1,
            enable_dp_scale_down: false,
        }),
        InstanceAssembler::new(
            AssemblerConfig::default(),
            SystemClock,
            MemoryAssemblerStore::default(),
        ),
        Observability::default(),
        health,
        LocalRecoveryPorts,
    )
}

fn register_body(pod: &str) -> Value {
    json!({
        "job_name": "job-a",
        "model_name": "model-a",
        "engine_type": "vllm",
        "dispatch_capabilities": [],
        "ft_capability": {},
        "role": "union",
        "pod_ip": pod,
        "business_port": ["8000"],
        "bootstrap_port": 8998,
        "nm_port": "1025",
        "parallel_config": {"dp_size": 1, "local_world_size": 1},
        "enable_multi_endpoints": false,
        "device_num": 1,
        "nnodes": 1
    })
}

fn post(path: &str, body: Value) -> ApiRequest {
    ApiRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        body: Some(body),
        body_valid: true,
    }
}

fn get(path: &str) -> ApiRequest {
    ApiRequest {
        method: "GET".to_string(),
        path: path.to_string(),
        query: Default::default(),
        body: None,
        body_valid: true,
    }
}

fn body(response: &ApiResponse) -> Value {
    response.body.clone()
}

#[test]
fn register_route_reports_the_assembler_result() {
    let mut runtime = new_runtime(RuntimeFlags::default());
    let response = runtime.handle(&post("/controller/register", register_body("10.0.0.1")));
    assert_eq!(response.status, 200);
    assert_eq!(body(&response), json!({ "result": 0 }));
    assert!(runtime.assembler.instances.contains_key("job-a"));

    let invalid = runtime.handle(&post("/controller/register", json!({"job_name": 1})));
    assert_eq!(
        body(&invalid),
        json!({ "error": "Invalid RegisterMsg format" })
    );
}

#[test]
fn terminate_route_reports_unknown_instances() {
    let mut runtime = new_runtime(RuntimeFlags::default());
    let response = runtime.handle(&post(
        "/controller/terminate_instance",
        json!({"instance_id": 42, "reason": "manual"}),
    ));
    assert_eq!(
        body(&response),
        json!({ "error": "Instance not found or terminate failed" })
    );
}

#[test]
fn terminate_route_separates_and_succeeds_for_a_known_instance() {
    let mut runtime = new_runtime(RuntimeFlags::default());
    let instance = motor_types::Instance {
        job_name: "job".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: motor_types::FtCapabilitySnapshot::default(),
        id: 7,
        role: "union".to_string(),
        status: motor_types::InsStatus::Active,
        parallel_config: None,
        enable_multi_endpoints: false,
        node_managers: Vec::new(),
        endpoints: Default::default(),
        gathered_workload: motor_types::Workload::default(),
    };
    assert!(runtime.manager.add_instance(instance));
    let response = runtime.handle(&post(
        "/controller/terminate_instance",
        json!({"instance_id": 7, "reason": "manual"}),
    ));
    assert_eq!(
        body(&response),
        json!({ "result": "Terminate instance succeed!" })
    );
    assert!(runtime.manager.is_instance_separated(7));
}

#[test]
fn fault_tolerance_status_reports_disabled_when_the_switch_is_off() {
    let mut runtime = new_runtime(RuntimeFlags::default());
    let response = runtime.handle(&get("/controller/fault_tolerance/status"));
    assert_eq!(
        body(&response),
        json!({
            "code": 200,
            "message": "Success",
            "data": { "phase": "DISABLED", "instances": [] }
        })
    );
}

#[test]
fn fault_tolerance_recover_requires_the_scale_up_switch() {
    let mut runtime = new_runtime(RuntimeFlags {
        fault_tolerance_enabled: true,
        dp_scale_down_enabled: true,
        ..RuntimeFlags::default()
    });
    let response = runtime.handle(&post("/controller/fault_tolerance/recover", json!({})));
    assert_eq!(response.status, 400);
    assert_eq!(
        body(&response),
        json!({ "detail": "DP scale-up is not enabled" })
    );
}

#[test]
fn software_fault_reports_are_gated_by_fault_tolerance() {
    let mut runtime = new_runtime(RuntimeFlags::default());
    let response = runtime.handle(&post(
        "/controller/report_software_fault",
        json!({"engine_id": 1, "engine_status": 1, "pod_ip": "10.0.0.1"}),
    ));
    assert_eq!(
        body(&response),
        json!({
            "code": 200,
            "message": "Fault tolerance is not enabled",
            "data": {}
        })
    );

    let mut runtime = new_runtime(RuntimeFlags {
        fault_tolerance_enabled: true,
        ..RuntimeFlags::default()
    });
    let missing = runtime.handle(&post(
        "/controller/report_software_fault",
        json!({"engine_id": 1, "pod_ip": "10.0.0.1"}),
    ));
    assert_eq!(missing.status, 400);
    assert_eq!(
        body(&missing),
        json!({
            "detail": {
                "code": 400,
                "message": "Missing required fields: engine_id, engine_status",
                "data": { "accepted": false, "reason": "missing engine_id or engine_status" }
            }
        })
    );

    let missing_pod = runtime.handle(&post(
        "/controller/report_software_fault",
        json!({"engine_id": 1, "engine_status": 1}),
    ));
    assert_eq!(missing_pod.status, 400);
    assert_eq!(
        body(&missing_pod)["detail"]["message"],
        json!("Missing required field: pod_ip")
    );
}

#[test]
fn add_alarm_is_ignored_when_observability_is_disabled() {
    let mut runtime = new_runtime(RuntimeFlags::default());
    let record = json!({"alarm_id": "0xFC001002", "instance_id": "3"});
    let response = runtime.handle(&post("/observability/add_alarm", record));
    assert_eq!(
        body(&response),
        json!({ "code": 200, "message": "OM is not enabled.", "data": {} })
    );
    assert!(runtime.observability.get_alarms("").is_empty());

    let mut enabled = new_runtime(RuntimeFlags {
        observability_enabled: true,
        ..RuntimeFlags::default()
    });
    let response = enabled.handle(&post(
        "/observability/add_alarm",
        json!({"alarm_id": "0x1", "instance_id": "3"}),
    ));
    assert_eq!(
        body(&response),
        json!({ "code": 200, "message": "Success", "data": {} })
    );
    assert_eq!(enabled.observability.get_alarms("").len(), 1);
}

#[test]
fn observability_api_serves_inventory_and_drains_alarms() {
    let mut runtime = new_runtime(RuntimeFlags {
        observability_enabled: true,
        ..RuntimeFlags::default()
    });
    let mut disabled = new_runtime(RuntimeFlags::default());
    let response = handle_observability_request(&get("/observability/inventory"), &mut disabled);
    assert_eq!(response.status, 500);
    assert!(response.body.contains("Observability is not enabled."));

    let inventory = runtime.handle_observability(&get("/observability/inventory"));
    assert_eq!(inventory.status, 200);
    let parsed: Value = serde_json::from_str(&inventory.body).expect("json");
    assert_eq!(parsed["data"]["inventories"]["PDHybridList"], json!([]));
    assert_eq!(parsed["data"]["inventories"]["PInstanceList"], json!([]));

    runtime.observability.add_alarm(AlarmRecord {
        alarm_id: "0x1".to_string(),
        ..Default::default()
    });
    let alarms = runtime.handle_observability(&get("/observability/alarms"));
    let parsed: Value = serde_json::from_str(&alarms.body).expect("json");
    assert_eq!(parsed["data"]["total"], json!(1));

    // The second fetch drains the bucket.
    let alarms = runtime.handle_observability(&get("/observability/alarms"));
    let parsed: Value = serde_json::from_str(&alarms.body).expect("json");
    assert_eq!(parsed["data"]["total"], json!(0));
}

#[test]
fn readiness_and_liveness_follow_master_standby_state() {
    let standalone = LifecycleHealth {
        master_standby_enabled: false,
        standby: None,
        modules: vec![ModuleHealth::alive("InstanceAssembler", true)],
    };
    let mut runtime = runtime_with_health(standalone);
    assert_eq!(runtime.handle(&get("/readiness")).status, 200);

    let standby = LifecycleHealth {
        master_standby_enabled: true,
        standby: Some(StandbyState::standby()),
        modules: vec![ModuleHealth::alive("InstanceAssembler", false)],
    };
    let mut runtime = runtime_with_health(standby);
    let response = runtime.handle(&get("/readiness"));
    assert_eq!(response.status, 503);
    assert_eq!(
        body(&response),
        json!({
            "detail": {
                "message": "Controller is not ready",
                "reason": "Not master"
            }
        })
    );
    assert_eq!(runtime.handle(&get("/liveness")).status, 200);

    let master = LifecycleHealth {
        master_standby_enabled: true,
        standby: Some(StandbyState::master()),
        modules: vec![ModuleHealth::alive("InstanceAssembler", true)],
    };
    let mut runtime = runtime_with_health(master);
    assert_eq!(runtime.handle(&get("/readiness")).status, 200);

    let unhealthy = LifecycleHealth {
        master_standby_enabled: false,
        standby: None,
        modules: vec![ModuleHealth::alive("EventPusher", false)],
    };
    let mut runtime = runtime_with_health(unhealthy);
    let response = runtime.handle(&get("/readiness"));
    assert_eq!(response.status, 503);
    assert_eq!(
        body(&response)["detail"]["reason"],
        json!("Overall not healthy")
    );
}
