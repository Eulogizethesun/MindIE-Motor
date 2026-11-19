// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test unknown_keys`: unknown keys are ignored, never denied.
//!
//! Python applies configuration with `hasattr`-gated `setattr`, so an unknown
//! key (root, section or nested section) is silently dropped. A `deny_unknown_fields`
//! regression would make every legitimate forward-compatible config fail to
//! start; this test pins the tolerant behaviour on all four components.

use motor_config::controller::ControllerConfig;
use motor_config::coordinator::CoordinatorConfig;
use motor_config::deploy::EngineDeployConfig;
use motor_config::node_manager::NodeManagerConfig;
use serde_json::{json, Value};

fn base_config() -> Value {
    json!({
        "version": "v2.0",
        "motor_deploy_config": {
            "p_instances_num": 1,
            "d_instances_num": 1,
            "hardware_type": "800I-A3",
            "tls_config": {}
        },
        "motor_controller_config": {},
        "motor_coordinator_config": {},
        "motor_engine_prefill_config": {
            "engine_type": "vllm",
            "engine_config": {
                "model": "/models/demo",
                "max_model_len": 4096,
                "data_parallel_size": 1,
                "tensor_parallel_size": 1,
                "pipeline_parallel_size": 1
            }
        },
        "motor_engine_decode_config": {
            "engine_type": "vllm",
            "engine_config": {
                "model": "/models/demo",
                "max_model_len": 4096,
                "data_parallel_size": 1,
                "tensor_parallel_size": 1,
                "pipeline_parallel_size": 1
            }
        }
    })
}

fn with_unknowns(mut config: Value) -> Value {
    let root = config.as_object_mut().expect("object");
    root.insert("future_root_key".to_string(), json!({"x": 1}));
    for section in [
        "motor_controller_config",
        "motor_coordinator_config",
        "motor_engine_prefill_config",
        "motor_engine_decode_config",
    ] {
        let object = root
            .get_mut(section)
            .and_then(Value::as_object_mut)
            .expect("section object");
        object.insert("future_section_key".to_string(), json!([1, 2, 3]));
        object.insert(
            "scheduler_config".to_string(),
            json!({"future_scheduler_key": true}),
        );
    }
    config
}

fn strip_volatile(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.remove("config_path");
        object.remove("last_modified");
        object.remove("_errors");
        object.remove("engine_model_paths");
    }
    value
}

#[test]
fn unknown_root_and_section_keys_are_ignored_by_all_components() {
    std::env::set_var("ROLE", "prefill");
    let clean = base_config();
    let noisy = with_unknowns(base_config());

    let clean_controller = ControllerConfig::from_json_value(&clean).expect("clean controller");
    let noisy_controller = ControllerConfig::from_json_value(&noisy).expect("noisy controller");
    assert_eq!(
        strip_volatile(clean_controller.to_json_value().expect("serialize")),
        strip_volatile(noisy_controller.to_json_value().expect("serialize"))
    );

    let clean_coordinator = CoordinatorConfig::from_json_value(&clean).expect("clean coordinator");
    let noisy_coordinator = CoordinatorConfig::from_json_value(&noisy).expect("noisy coordinator");
    assert_eq!(
        strip_volatile(clean_coordinator.to_json_value().expect("serialize")),
        strip_volatile(noisy_coordinator.to_json_value().expect("serialize"))
    );

    let clean_node_manager =
        NodeManagerConfig::from_json_value(&clean).expect("clean node manager");
    let noisy_node_manager =
        NodeManagerConfig::from_json_value(&noisy).expect("noisy node manager");
    assert_eq!(
        strip_volatile(clean_node_manager.to_json_value().expect("serialize")),
        strip_volatile(noisy_node_manager.to_json_value().expect("serialize"))
    );

    let clean_deploy = EngineDeployConfig::load(&clean, Some("prefill")).expect("clean deploy");
    let noisy_deploy = EngineDeployConfig::load(&noisy, Some("prefill")).expect("noisy deploy");
    assert_eq!(
        serde_json::to_value(clean_deploy).expect("serialize"),
        serde_json::to_value(noisy_deploy).expect("serialize")
    );
    std::env::remove_var("ROLE");
}

#[test]
fn unknown_nested_keys_are_ignored() {
    let mut config = base_config();
    let coordinator = config
        .as_object_mut()
        .expect("object")
        .get_mut("motor_coordinator_config")
        .and_then(Value::as_object_mut)
        .expect("section");
    coordinator.insert(
        "scheduler_config".to_string(),
        json!({
            "kv_affinity": {"mode": "unified", "future_affinity_key": 7},
            "kv_conductor_config": {"block_size": 64, "future_conductor_key": "x"},
            "future_key": 1
        }),
    );
    let loaded = CoordinatorConfig::from_json_value(&config).expect("load");
    assert_eq!(loaded.scheduler_config.kv_affinity.mode, "unified");
    assert_eq!(loaded.scheduler_config.kv_conductor_config.block_size, 64);
}
