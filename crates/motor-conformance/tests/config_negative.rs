// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test config_negative`: rejection categories match the frozen Python
//! reference for at least eight classes (type / range / enum / missing).

use std::collections::BTreeMap;

use motor_config::controller::ControllerConfig;
use motor_config::coordinator::CoordinatorConfig;
use motor_config::deploy::EngineDeployConfig;
use motor_config::node_manager::NodeManagerConfig;
use motor_config::ConfigError;
use serde_json::Value;

fn golden() -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/config-golden/p3_config_golden.json");
    let raw = std::fs::read_to_string(path).expect("read p3_config_golden.json");
    serde_json::from_str(&raw).expect("parse p3_config_golden.json")
}

fn load(raw: &Value, component: &str, role: &str) -> Result<(), ConfigError> {
    std::env::set_var("ROLE", role);
    match component {
        "controller" => ControllerConfig::from_json_value(raw).map(|_| ()),
        "coordinator" => CoordinatorConfig::from_json_value(raw).map(|_| ()),
        "node_manager" => NodeManagerConfig::from_json_value(raw).map(|_| ()),
        "deploy" => EngineDeployConfig::load(raw, Some(role)).map(|_| ()),
        other => panic!("unknown component {other}"),
    }
}

#[test]
fn rejection_categories_match_frozen_python() {
    let golden = golden();
    let cases = golden["negative"].as_array().expect("negative cases");
    assert!(
        cases.len() >= 8,
        "the negative corpus must cover at least eight classes, got {}",
        cases.len()
    );
    let mut failures = Vec::new();
    let mut coverage: BTreeMap<String, usize> = BTreeMap::new();
    for case in cases {
        let name = case["name"].as_str().expect("case name");
        let component = case["component"].as_str().expect("component");
        let expected = case["category"].as_str().expect("category");
        let expected_message = case["message"].as_str().unwrap_or("");
        let raw = &case["config"];
        *coverage.entry(expected.to_string()).or_default() += 1;
        match load(raw, component, "prefill") {
            Ok(()) => failures.push(format!("{name}: Rust accepted a config Python rejects")),
            Err(error) => {
                let actual = error.category().as_str();
                if actual != expected {
                    failures.push(format!(
                        "{name}: category {actual} != {expected} (rust: {}; python: {expected_message})",
                        error.to_string().lines().next().unwrap_or("")
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "config_negative diffs:\n{}",
        failures.join("\n")
    );
    for required in ["type", "range", "enum", "missing"] {
        assert!(
            coverage.contains_key(required),
            "negative corpus must cover category {required}; coverage={coverage:?}"
        );
    }
    std::env::remove_var("ROLE");
}
