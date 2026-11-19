// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test config_defaults`: component defaults match Python field-by-field,
//! and every corpus model exposes the full default field surface.

use std::collections::BTreeSet;

use motor_config::controller::ControllerConfig;
use motor_config::coordinator::CoordinatorConfig;
use motor_config::deploy::{DeployParallelConfig, HealthCheckConfig};
use motor_config::etcd_config::EtcdConfig;
use motor_config::logging_config::LoggingConfig;
use motor_config::node_manager::NodeManagerConfig;
use motor_config::port_allocator_config::PortAllocatorConfig;
use motor_config::standby_config::StandbyConfig;
use motor_config::tls_config::TlsConfig;
use serde_json::{json, Value};

fn golden() -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/config-golden/p3_config_golden.json");
    let raw = std::fs::read_to_string(path).expect("read p3_config_golden.json");
    serde_json::from_str(&raw).expect("parse p3_config_golden.json")
}

fn strip_volatile(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        object.remove("config_path");
        object.remove("last_modified");
        object.remove("engine_model_paths");
    }
    value
}

fn keys(value: &Value) -> BTreeSet<String> {
    value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default()
}

fn describe_keys(left: &BTreeSet<String>, right: &BTreeSet<String>) -> String {
    let missing: Vec<&String> = left.difference(right).collect();
    let extra: Vec<&String> = right.difference(left).collect();
    format!("missing={missing:?} extra={extra:?}")
}

#[test]
fn defaults_match_python_field_by_field() {
    std::env::remove_var("ROLE");
    let golden = golden();
    let defaults = &golden["defaults"];
    let actual = json!({
        "controller": strip_volatile(ControllerConfig::new_default().to_json_value().expect("controller")),
        "coordinator": strip_volatile(CoordinatorConfig::new_default().to_json_value().expect("coordinator")),
        "node_manager": NodeManagerConfig::default().to_json_value().expect("node_manager"),
        "deploy_parallel_config": serde_json::to_value(DeployParallelConfig::python_default()).expect("parallel"),
        "health_check_config": serde_json::to_value(HealthCheckConfig::default()).expect("health"),
        "tls_config": serde_json::to_value(TlsConfig::default()).expect("tls"),
        "logging_config": serde_json::to_value(LoggingConfig::default()).expect("logging"),
        "etcd_config": serde_json::to_value(EtcdConfig::default()).expect("etcd"),
        "standby_config": serde_json::to_value(StandbyConfig::default()).expect("standby"),
        "port_allocator_config": serde_json::to_value(PortAllocatorConfig::default()).expect("port allocator"),
    });
    assert_eq!(
        keys(&actual),
        keys(defaults),
        "default surface keys: {}",
        describe_keys(&keys(&actual), &keys(defaults))
    );
    for key in keys(defaults) {
        let mut differences = Vec::new();
        compare_default(&actual[&key], &defaults[&key], &key, &mut differences);
        assert!(differences.is_empty(), "{}", differences.join("\n"));
    }
}

fn compare_default(actual: &Value, expected: &Value, path: &str, differences: &mut Vec<String>) {
    match (actual, expected) {
        (Value::Object(actual_map), Value::Object(expected_map)) => {
            for key in expected_map.keys() {
                if !actual_map.contains_key(key) {
                    differences.push(format!("{path}.{key}: missing"));
                }
            }
            for key in actual_map.keys() {
                if !expected_map.contains_key(key) {
                    differences.push(format!("{path}.{key}: unexpected"));
                }
            }
            for (key, expected_value) in expected_map {
                if let Some(actual_value) = actual_map.get(key) {
                    compare_default(
                        actual_value,
                        expected_value,
                        &format!("{path}.{key}"),
                        differences,
                    );
                }
            }
        }
        (Value::Array(actual_items), Value::Array(expected_items)) => {
            if actual_items.len() != expected_items.len() {
                differences.push(format!(
                    "{path}: length {} != {}",
                    actual_items.len(),
                    expected_items.len()
                ));
                return;
            }
            for (index, (actual_item, expected_item)) in
                actual_items.iter().zip(expected_items).enumerate()
            {
                compare_default(
                    actual_item,
                    expected_item,
                    &format!("{path}[{index}]"),
                    differences,
                );
            }
        }
        (Value::Number(actual_number), Value::Number(expected_number)) => {
            let equal = match (actual_number.as_i64(), expected_number.as_i64()) {
                (Some(actual), Some(expected)) => actual == expected,
                _ => actual_number
                    .as_f64()
                    .zip(expected_number.as_f64())
                    .is_some_and(|(actual, expected)| (actual - expected).abs() <= f64::EPSILON),
            };
            if !equal {
                differences.push(format!("{path}: {actual_number} != {expected_number}"));
            }
        }
        _ => {
            if actual != expected {
                differences.push(format!("{path}: {actual} != {expected}"));
            }
        }
    }
}

#[test]
fn each_corpus_model_exposes_the_full_default_field_surface() {
    let golden = golden();
    let defaults = &golden["defaults"];
    for entry in golden["corpus"].as_array().expect("corpus") {
        let name = entry["path"].as_str().expect("path");
        for component in ["controller", "coordinator", "node_manager"] {
            let model_keys = keys(&entry[component]);
            let default_keys = keys(&defaults[component]);
            assert_eq!(
                model_keys,
                default_keys,
                "{name}.{component} field surface: {}",
                describe_keys(&model_keys, &default_keys)
            );
        }
        let deploy = entry["deploy"].as_object().expect("deploy object");
        assert!(
            deploy.contains_key("engine_config") && deploy.contains_key("model_config"),
            "{name}.deploy must expose engine_config and model_config"
        );
    }
}
