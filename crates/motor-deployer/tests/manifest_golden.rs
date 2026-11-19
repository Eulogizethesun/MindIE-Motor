// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p19 manifest golden: PyYAML layout for all nine templates plus the
//! `mf_store`/`kv_conductor` generator outputs. Everything is frozen from the
//! Python reference by `scripts/gen_p19_manifest_fixtures.py`.

use std::fs;
use std::path::{Path, PathBuf};

use motor_deployer::generator::controller::generate_yaml_controller;
use motor_deployer::generator::coordinator::generate_yaml_coordinator;
use motor_deployer::generator::render::{build_render_exec_argv, configure_render_sidecar};
use motor_deployer::generator::storage::{
    apply_dshm_size, apply_storage_volumes, build_storage_pvc_docs, get_storage_entries,
};
use motor_deployer::json::JsonValue;
use motor_deployer::manifest::{generate_kv_conductor, generate_mf_store, ManifestState};
use motor_deployer::yaml::{self, YamlValue};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn fixtures(root: &Path) -> JsonValue {
    let text =
        fs::read_to_string(root.join("fixtures/deploy/manifest.json")).expect("manifest fixture");
    JsonValue::parse(&text).expect("parse manifest fixture")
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
fn template_layout_matches_pyyaml() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let cases = as_array(&fixture, "templates");
    assert_eq!(cases.len(), 9, "all nine templates are frozen");
    for case in cases {
        let name = case_str(case, "name");
        let relative = case_str(case, "path");
        let source = fs::read_to_string(root.join("examples/deployer").join(relative))
            .expect("template source");
        let documents = yaml::parse_all(&source).unwrap_or_else(|error| panic!("{name}: {error}"));
        let rendered = yaml::dump_all(&documents);
        assert_same_bytes(name, case_str(case, "yaml"), &rendered);
    }
}

#[test]
fn mf_store_generator_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let cases = as_array(&fixture, "mf_store");
    assert_eq!(cases.len(), 26, "25 model_configs + 1 config_tool example");
    for case in cases {
        let config_path = root.join(case_str(case, "config"));
        let config_text = fs::read_to_string(&config_path).expect("user config");
        let user_config = JsonValue::parse(&config_text).expect("parse user config");
        let template_path = root
            .join("examples/deployer")
            .join(case_str(case, "template"));
        let template_text = fs::read_to_string(&template_path).expect("template source");
        let documents = generate_mf_store(&template_text, case_str(case, "template"), &user_config)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "id")));
        let rendered = yaml::dump_all(&documents);
        assert_same_bytes(case_str(case, "id"), case_str(case, "yaml"), &rendered);
    }
}

#[test]
fn kv_conductor_generator_matches_reference() {
    let root = repo_root();
    let fixture = fixtures(&root);
    let cases = as_array(&fixture, "kv_conductor");
    assert!(!cases.is_empty(), "kv_conductor corpus must not be empty");
    for case in cases {
        let config_path = root.join(case_str(case, "config"));
        let config_text = fs::read_to_string(&config_path).expect("user config");
        let user_config = JsonValue::parse(&config_text).expect("parse user config");
        let template_path = root
            .join("examples/deployer")
            .join(case_str(case, "template"));
        let template_text = fs::read_to_string(&template_path).expect("template source");
        let mut state = ManifestState::new();
        state.kv_store_service = case_str(case, "kv_store_service").to_string();
        let documents = generate_kv_conductor(&template_text, &user_config, &state)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "id")));
        let rendered = yaml::dump_all(&documents);
        assert_same_bytes(case_str(case, "id"), case_str(case, "yaml"), &rendered);
    }
}

fn storage_render_fixtures(root: &Path) -> JsonValue {
    let text = fs::read_to_string(root.join("fixtures/deploy/storage_render.json"))
        .expect("storage/render fixture");
    JsonValue::parse(&text).expect("parse storage/render fixture")
}

fn case_config(case: &JsonValue) -> JsonValue {
    case.get("config")
        .unwrap_or_else(|| panic!("fixture config for {}", case_str(case, "name")))
        .clone()
}

fn render_document(root: &Path, template: &str) -> YamlValue {
    let text =
        fs::read_to_string(root.join("examples/deployer").join(template)).expect("template source");
    let mut documents = yaml::parse_all(&text).expect("parse template");
    documents.remove(0)
}

fn pod_spec_mut(document: &mut YamlValue) -> &mut YamlValue {
    document
        .get_mut("spec")
        .and_then(|spec| spec.get_mut("template"))
        .and_then(|template| template.get_mut("spec"))
        .expect("pod spec")
}

#[test]
fn storage_pvc_generator_matches_reference() {
    let root = repo_root();
    let fixture = storage_render_fixtures(&root);
    let cases = as_array(&fixture, "storage_pvc");
    assert_eq!(cases.len(), 26, "25 model_configs + 1 config_tool example");
    for case in cases {
        let config_text =
            fs::read_to_string(root.join(case_str(case, "config"))).expect("user config");
        let user_config = JsonValue::parse(&config_text).expect("parse user config");
        let template_text = fs::read_to_string(
            root.join("examples/deployer")
                .join(case_str(case, "template")),
        )
        .expect("template source");
        let docs = build_storage_pvc_docs(&template_text, &user_config, None)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "id")));
        assert_eq!(
            docs.len() as i64,
            case.get("documents")
                .and_then(JsonValue::as_i64)
                .expect("documents count"),
            "{} document count",
            case_str(case, "id")
        );
        let rendered = if docs.is_empty() {
            String::new()
        } else {
            yaml::dump_all(&docs)
        };
        assert_same_bytes(case_str(case, "id"), case_str(case, "yaml"), &rendered);
    }
}

#[test]
fn storage_apply_matches_reference() {
    let root = repo_root();
    let fixture = storage_render_fixtures(&root);
    for case in as_array(&fixture, "storage_apply") {
        let config = case_config(case);
        let mut document = render_document(&root, "yaml_template/engine_template.yaml");
        let pod = pod_spec_mut(&mut document);
        let mut container = pod
            .get_mut("containers")
            .and_then(YamlValue::as_seq_mut)
            .expect("containers")
            .remove(0);
        apply_storage_volumes(pod, &mut container, &config, None)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "name")));
        pod.get_mut("containers")
            .and_then(YamlValue::as_seq_mut)
            .expect("containers")
            .insert(0, container);
        apply_dshm_size(pod_spec_mut(&mut document), &config)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "name")));
        let rendered = yaml::dump(&document);
        assert_same_bytes(case_str(case, "name"), case_str(case, "yaml"), &rendered);
    }
}

#[test]
fn storage_negatives_match_reference() {
    let root = repo_root();
    let fixture = storage_render_fixtures(&root);
    let cases = as_array(&fixture, "storage_negatives");
    assert!(!cases.is_empty(), "storage negatives must not be empty");
    for case in cases {
        let config = case_config(case);
        let name = case_str(case, "name");
        let error = match case_str(case, "op") {
            "dshm" => {
                let mut document = render_document(&root, "yaml_template/engine_template.yaml");
                apply_dshm_size(pod_spec_mut(&mut document), &config)
                    .expect_err("negative case must fail")
                    .message
            }
            "storage_entries" => {
                get_storage_entries(&config)
                    .expect_err("negative case must fail")
                    .message
            }
            other => panic!("{name}: unknown op {other}"),
        };
        assert_eq!(error, case_str(case, "error"), "{name}: error message");
    }
}

#[test]
fn render_sidecar_matches_reference() {
    let root = repo_root();
    let fixture = storage_render_fixtures(&root);
    for case in as_array(&fixture, "render_sidecar") {
        let config = case_config(case);
        let mut document = render_document(&root, "yaml_template/coordinator_template.yaml");
        configure_render_sidecar(pod_spec_mut(&mut document), &config)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "name")));
        let rendered = yaml::dump(&document);
        assert_same_bytes(case_str(case, "name"), case_str(case, "yaml"), &rendered);
    }
}

#[test]
fn render_exec_argv_matches_reference() {
    let root = repo_root();
    let fixture = storage_render_fixtures(&root);
    for case in as_array(&fixture, "render_argv") {
        let config = case_config(case);
        let argv = build_render_exec_argv(&config)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "name")));
        let expected: Vec<String> = case
            .get("argv")
            .and_then(JsonValue::as_array)
            .expect("argv")
            .iter()
            .map(|item| item.as_str().expect("argv item").to_string())
            .collect();
        assert_eq!(argv, expected, "{} argv", case_str(case, "name"));
    }
}

#[test]
fn render_negatives_match_reference() {
    let root = repo_root();
    let fixture = storage_render_fixtures(&root);
    for case in as_array(&fixture, "render_negatives") {
        let config = case_config(case);
        let mut document = render_document(&root, "yaml_template/coordinator_template.yaml");
        let error = configure_render_sidecar(pod_spec_mut(&mut document), &config)
            .expect_err("negative case must fail")
            .message;
        assert_eq!(
            error,
            case_str(case, "error"),
            "{}: error message",
            case_str(case, "name")
        );
    }
}

fn controller_coordinator_fixtures(root: &Path) -> JsonValue {
    let text = fs::read_to_string(root.join("fixtures/deploy/controller_coordinator.json"))
        .expect("controller/coordinator fixture");
    JsonValue::parse(&text).expect("parse controller/coordinator fixture")
}

fn string_field(value: &JsonValue, key: &str) -> String {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string()
}

fn manifest_state(value: &JsonValue) -> ManifestState {
    let mut state = ManifestState::new();
    state.kv_store_service = string_field(value, "kv_store_service");
    state.controller_service = string_field(value, "controller_service");
    state.coordinator_service = string_field(value, "coordinator_service");
    state.coordinator_infer_service = string_field(value, "coordinator_infer_service");
    state.coordinator_obs_service = string_field(value, "coordinator_obs_service");
    state.kv_conductor_service = string_field(value, "kv_conductor_service");
    state.kv_conductor_enabled = value
        .get("kv_conductor_enabled")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    state.kv_store_enabled = value
        .get("kv_store_enabled")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    state.kv_store_backend = string_field(value, "kv_store_backend");
    state.mmc_local_service_mode = string_field(value, "mmc_local_service_mode");
    state.yuanrong_etcd_address = string_field(value, "yuanrong_etcd_address");
    state.mf_store_service = string_field(value, "mf_store_service");
    state.mf_store_enabled = value
        .get("mf_store_enabled")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    state.engine_type = string_field(value, "engine_type");
    state.engine_base_name = string_field(value, "engine_base_name");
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

#[test]
fn controller_generator_matches_reference() {
    let root = repo_root();
    let fixture = controller_coordinator_fixtures(&root);
    let unique_id = case_str(&fixture, "unique_id");
    let template =
        fs::read_to_string(root.join("examples/deployer/yaml_template/controller_template.yaml"))
            .expect("controller template");
    let cases = as_array(&fixture, "controller");
    assert!(!cases.is_empty(), "controller corpus must not be empty");
    for case in cases {
        let user_config = case_user_config(&root, case);
        let state = manifest_state(
            case.get("state")
                .unwrap_or_else(|| panic!("state for {}", case_str(case, "id"))),
        );
        let documents = generate_yaml_controller(&template, &user_config, &state, unique_id)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "id")));
        let rendered = yaml::dump_all(&documents);
        assert_same_bytes(case_str(case, "id"), case_str(case, "yaml"), &rendered);
    }
}

#[test]
fn coordinator_generator_matches_reference() {
    let root = repo_root();
    let fixture = controller_coordinator_fixtures(&root);
    let unique_id = case_str(&fixture, "unique_id");
    let template =
        fs::read_to_string(root.join("examples/deployer/yaml_template/coordinator_template.yaml"))
            .expect("coordinator template");
    let cases = as_array(&fixture, "coordinator");
    assert!(!cases.is_empty(), "coordinator corpus must not be empty");
    for case in cases {
        let user_config = case_user_config(&root, case);
        let state = manifest_state(
            case.get("state")
                .unwrap_or_else(|| panic!("state for {}", case_str(case, "id"))),
        );
        let documents = generate_yaml_coordinator(&template, &user_config, &state, unique_id)
            .unwrap_or_else(|error| panic!("{}: {error}", case_str(case, "id")));
        let rendered = yaml::dump_all(&documents);
        assert_same_bytes(case_str(case, "id"), case_str(case, "yaml"), &rendered);
    }
}
