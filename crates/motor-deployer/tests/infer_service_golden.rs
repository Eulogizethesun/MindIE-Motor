// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p19 InferServiceSet golden: byte-identical PyYAML output frozen from
//! `examples/deployer/lib/generator/infer_service.py` and
//! `examples/deployer/lib/container_snapshot.py` by
//! `scripts/gen_p19_infer_service_fixtures.py`.
//!
//! Each case replays both halves of the reference pipeline:
//! `init_infer_service_domain_name` (compared field by field against the
//! recorded module globals) and then `generate_yaml_infer_service_set`
//! (compared byte for byte). Negative cases assert the frozen `ValueError`
//! message, and the update section covers
//! `update_infer_service_replicas_only`.

use std::fs;
use std::path::{Path, PathBuf};

use motor_deployer::generator::infer_service::{
    generate_yaml_infer_service_set, init_infer_service_domain_name,
    update_infer_service_replicas_only,
};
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
    let text = fs::read_to_string(root.join("fixtures/deploy/infer_service.json"))
        .expect("infer service fixture");
    JsonValue::parse(&text).expect("parse infer service fixture")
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

fn scalar_eq(expected: &JsonValue, actual: &JsonValue) -> bool {
    match (expected, actual) {
        (JsonValue::Str(left), JsonValue::Str(right)) => left == right,
        (JsonValue::Int(left), JsonValue::Int(right)) => left == right,
        (JsonValue::Float(left), JsonValue::Float(right)) => left == right,
        (JsonValue::Float(left), JsonValue::Int(right)) => *left == *right as f64,
        (JsonValue::Int(left), JsonValue::Float(right)) => *left as f64 == *right,
        _ => expected == actual,
    }
}

fn assert_state_eq(label: &str, expected: &JsonValue, actual: &ManifestState) {
    let strings = [
        ("kv_store_service", &actual.kv_store_service),
        ("controller_service", &actual.controller_service),
        ("coordinator_service", &actual.coordinator_service),
        (
            "coordinator_infer_service",
            &actual.coordinator_infer_service,
        ),
        ("coordinator_obs_service", &actual.coordinator_obs_service),
        ("kv_conductor_service", &actual.kv_conductor_service),
        ("kv_store_backend", &actual.kv_store_backend),
        ("mmc_local_service_mode", &actual.mmc_local_service_mode),
        ("yuanrong_etcd_address", &actual.yuanrong_etcd_address),
        ("mf_store_service", &actual.mf_store_service),
        ("engine_type", &actual.engine_type),
        ("engine_base_name", &actual.engine_base_name),
    ];
    for (key, value) in strings {
        assert_eq!(
            string_field(expected, key),
            *value,
            "{label}: state field {key}"
        );
    }
    let booleans = [
        ("kv_conductor_enabled", actual.kv_conductor_enabled),
        ("kv_store_enabled", actual.kv_store_enabled),
        ("kv_store_deploy_pod", actual.kv_store_deploy_pod),
        ("mf_store_enabled", actual.mf_store_enabled),
        ("a5_host_nic_overlay", actual.a5_host_nic_overlay),
        ("a5_ubg_host_network", actual.a5_ubg_host_network),
        ("host_ipc_enabled", actual.host_ipc_enabled),
    ];
    for (key, value) in booleans {
        assert_eq!(
            bool_field(expected, key),
            value,
            "{label}: state field {key}"
        );
    }
    for (key, value) in [
        ("kv_cache_store_port", &actual.kv_cache_store_port),
        ("mmc_config_store_port", &actual.mmc_config_store_port),
        ("mmc_metrics_port", &actual.mmc_metrics_port),
    ] {
        let expected_value = expected
            .get(key)
            .unwrap_or_else(|| panic!("{label}: fixture state field {key}"));
        assert!(
            scalar_eq(expected_value, value),
            "{label}: state field {key}: reference {expected_value:?}, port {value:?}"
        );
    }
    let expected_accelerator = expected
        .get("accelerator_type")
        .and_then(JsonValue::as_str)
        .map(str::to_string);
    assert_eq!(
        expected_accelerator, actual.accelerator_type,
        "{label}: state field accelerator_type"
    );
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

fn run_init_and_generate(
    root: &Path,
    case: &JsonValue,
    unique_id: &str,
    reuse_target_job_id: &str,
) -> Result<(ManifestState, Vec<motor_deployer::yaml::YamlValue>), String> {
    let template = fs::read_to_string(
        root.join("examples/deployer/yaml_template/infer_service_template.yaml"),
    )
    .expect("infer service template");
    let mut user_config = case_user_config(root, case);
    let deploy = user_config
        .get("motor_deploy_config")
        .cloned()
        .expect("motor_deploy_config");
    let mut initialized = manifest_state(
        case.get("state_before_infer_init")
            .unwrap_or_else(|| panic!("state_before_infer_init for {}", case_str(case, "id"))),
    );
    init_infer_service_domain_name(
        &template,
        &deploy,
        Some(&user_config),
        &mut initialized,
        |job: &str, _service: &str| job == reuse_target_job_id,
    )
    .map_err(|error| error.to_string())?;
    assert_state_eq(
        case_str(case, "id"),
        case.get("state")
            .unwrap_or_else(|| panic!("state for {}", case_str(case, "id"))),
        &initialized,
    );
    let mut state = manifest_state(
        case.get("state")
            .unwrap_or_else(|| panic!("state for {}", case_str(case, "id"))),
    );
    let documents =
        generate_yaml_infer_service_set(&template, &mut user_config, &mut state, unique_id)
            .map_err(|error| error.to_string())?;
    Ok((state, documents))
}

#[test]
fn infer_service_generator_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let unique_id = case_str(&fixture, "unique_id");
    let reuse_target = case_str(&fixture, "reuse_target_job_id");
    let cases = as_array(&fixture, "cases");
    assert!(!cases.is_empty(), "infer service corpus must not be empty");
    for case in cases {
        let id = case_str(case, "id");
        let (_, documents) = run_init_and_generate(&root, case, unique_id, reuse_target)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
        let rendered = yaml::dump_all(&documents);
        assert_same_bytes(id, case_str(case, "yaml"), &rendered);
    }
}

#[test]
fn infer_service_negative_cases_match_reference_messages() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let unique_id = case_str(&fixture, "unique_id");
    let reuse_target = case_str(&fixture, "reuse_target_job_id");
    let skipped = as_array(&fixture, "skipped");
    assert!(!skipped.is_empty(), "negative corpus must not be empty");
    for case in skipped {
        let id = case_str(case, "id");
        let expected = case_str(case, "error");
        let error = match run_init_and_generate(&root, case, unique_id, reuse_target) {
            Ok(_) => panic!("{id}: expected an error, got a manifest"),
            Err(error) => error,
        };
        assert_eq!(expected, error, "{id}: error message");
    }
}

#[test]
fn infer_service_replica_update_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let cases = as_array(&fixture, "cases");
    let updates = as_array(&fixture, "updates");
    assert!(!updates.is_empty(), "update corpus must not be empty");
    for update in updates {
        let id = case_str(update, "id");
        let input_id = case_str(update, "input_case");
        let base = cases
            .iter()
            .find(|case| case.get("id").and_then(JsonValue::as_str) == Some(input_id))
            .unwrap_or_else(|| panic!("{id}: missing input case {input_id}"));
        let infer_text = case_str(base, "yaml");
        let deploy = update
            .get("deploy")
            .unwrap_or_else(|| panic!("{id}: deploy is required"));
        let user_config = case_user_config(&root, update);
        let documents = update_infer_service_replicas_only(infer_text, deploy, Some(&user_config))
            .unwrap_or_else(|error| panic!("{id}: {error}"));
        let rendered = yaml::dump_all(&documents);
        assert_same_bytes(id, case_str(update, "yaml"), &rendered);
    }
    assert!(
        as_array(&fixture, "update_skipped").is_empty(),
        "update corpus must not contain skipped cases"
    );
}
