// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p19 engine / single-container golden: byte-identical PyYAML output frozen
//! from `examples/deployer/lib/generator/engine.py` and `single_container.py`
//! by `scripts/gen_p19_engine_fixtures.py`.

use std::fs;
use std::path::{Path, PathBuf};

use motor_deployer::generator::engine::generate_yaml_engine;
use motor_deployer::generator::single_container::generate_yaml_single_container;
use motor_deployer::json::JsonValue;
use motor_deployer::manifest::ManifestState;
use motor_deployer::yaml;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn fixtures(root: &Path) -> JsonValue {
    let text = fs::read_to_string(root.join("fixtures/deploy/engine_single.json"))
        .expect("engine/single fixture");
    JsonValue::parse(&text).expect("parse engine/single fixture")
}

fn as_array<'a>(value: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    value
        .get(key)
        .and_then(JsonValue::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| panic!("fixture section {key}"))
}

fn case_str<'a>(case: &'a JsonValue, key: &str) -> &'a str {
    case.get(key)
        .and_then(JsonValue::as_str)
        .unwrap_or_else(|| panic!("fixture key {key}"))
}

fn string_field(value: &JsonValue, key: &str) -> String {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string()
}

fn bool_field(value: &JsonValue, key: &str) -> bool {
    value.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

fn manifest_state(value: &JsonValue) -> ManifestState {
    let mut state = ManifestState::new();
    state.kv_store_service = string_field(value, "kv_store_service");
    state.controller_service = string_field(value, "controller_service");
    state.coordinator_service = string_field(value, "coordinator_service");
    state.coordinator_infer_service = string_field(value, "coordinator_infer_service");
    state.coordinator_obs_service = string_field(value, "coordinator_obs_service");
    state.kv_conductor_service = string_field(value, "kv_conductor_service");
    state.kv_conductor_enabled = bool_field(value, "kv_conductor_enabled");
    state.kv_store_enabled = bool_field(value, "kv_store_enabled");
    state.kv_store_deploy_pod = value
        .get("kv_store_deploy_pod")
        .and_then(JsonValue::as_bool)
        .unwrap_or(true);
    state.kv_store_backend = string_field(value, "kv_store_backend");
    if let Some(port) = value.get("kv_cache_store_port") {
        state.kv_cache_store_port = port.clone();
    }
    if let Some(port) = value.get("mmc_config_store_port") {
        state.mmc_config_store_port = port.clone();
    }
    if let Some(port) = value.get("mmc_metrics_port") {
        state.mmc_metrics_port = port.clone();
    }
    state.mmc_local_service_mode = string_field(value, "mmc_local_service_mode");
    state.yuanrong_etcd_address = string_field(value, "yuanrong_etcd_address");
    state.mf_store_service = string_field(value, "mf_store_service");
    state.mf_store_enabled = bool_field(value, "mf_store_enabled");
    state.engine_type = string_field(value, "engine_type");
    state.engine_base_name = string_field(value, "engine_base_name");
    state.a5_host_nic_overlay = bool_field(value, "a5_host_nic_overlay");
    state.a5_ubg_host_network = bool_field(value, "a5_ubg_host_network");
    state.host_ipc_enabled = bool_field(value, "host_ipc_enabled");
    state.accelerator_type = value
        .get("accelerator_type")
        .and_then(JsonValue::as_str)
        .map(str::to_string);
    state
}

fn case_user_config(root: &Path, case: &JsonValue) -> JsonValue {
    if let Some(path) = case.get("config_path").and_then(JsonValue::as_str) {
        let text = fs::read_to_string(root.join(path)).expect("user config");
        return JsonValue::parse(&text).expect("parse user config");
    }
    case.get("config")
        .unwrap_or_else(|| panic!("fixture config for {}", case_str(case, "id")))
        .clone()
}

fn assert_same_bytes(label: &str, expected: &str, actual: &str) {
    if expected == actual {
        return;
    }
    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    let limit = expected_lines.len().max(actual_lines.len());
    for index in 0..limit {
        let left = expected_lines.get(index).copied().unwrap_or("<missing>");
        let right = actual_lines.get(index).copied().unwrap_or("<missing>");
        if left != right {
            panic!(
                "{label}: first mismatch at line {}:\n  reference: {left:?}\n  port:      {right:?}",
                index + 1
            );
        }
    }
    panic!(
        "{label}: byte length differs (reference {} vs port {})",
        expected.len(),
        actual.len()
    );
}

#[test]
fn engine_generator_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let unique_id = case_str(&fixture, "unique_id");
    let template =
        fs::read_to_string(root.join("examples/deployer/yaml_template/engine_template.yaml"))
            .expect("engine template");
    let cases = as_array(&fixture, "engine");
    assert!(!cases.is_empty(), "engine corpus must not be empty");
    for case in cases {
        let id = case_str(case, "id");
        let user_config = case_user_config(&root, case);
        let state = manifest_state(
            case.get("state")
                .unwrap_or_else(|| panic!("state for {id}")),
        );
        let generated = generate_yaml_engine(&template, "engine", &user_config, &state, unique_id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
        let expected_files = as_array(case, "files");
        assert_eq!(
            generated.len(),
            expected_files.len(),
            "{id}: generated file count"
        );
        let mut generated = generated;
        generated.sort_by(|left, right| left.0.cmp(&right.0));
        for ((name, documents), expected) in generated.iter().zip(expected_files.iter()) {
            assert_eq!(name, case_str(expected, "name"), "{id}: file name");
            let rendered = yaml::dump_all(documents);
            assert_same_bytes(id, case_str(expected, "yaml"), &rendered);
        }
    }
}

#[test]
fn single_container_generator_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let unique_id = case_str(&fixture, "unique_id");
    let template = fs::read_to_string(
        root.join("examples/deployer/yaml_template/single_container_template.yaml"),
    )
    .expect("single container template");
    let pvc_template =
        fs::read_to_string(root.join("examples/deployer/yaml_template/storage_pvc_template.yaml"))
            .expect("storage pvc template");
    let cases = as_array(&fixture, "single_container");
    assert!(
        !cases.is_empty(),
        "single container corpus must not be empty"
    );
    for case in cases {
        let id = case_str(case, "id");
        let mut user_config = case_user_config(&root, case);
        let mut state = manifest_state(
            case.get("state")
                .unwrap_or_else(|| panic!("state for {id}")),
        );
        let documents = generate_yaml_single_container(
            &template,
            Some(&pvc_template),
            &mut user_config,
            &mut state,
            unique_id,
        )
        .unwrap_or_else(|error| panic!("{id}: {error}"));
        let rendered = yaml::dump_all(&documents);
        assert_same_bytes(id, case_str(case, "yaml"), &rendered);
    }
}
