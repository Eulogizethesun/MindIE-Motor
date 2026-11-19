// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p7 `kv_launcher_argv`: replay the frozen KV payload launch contract.
//!
//! The fixture is generated from the Python reference lifecycles by
//! `scripts/gen_p7_kv_launcher_golden.py`. Every case asserts the full argv
//! token order, the final child env, the process title, the store config file
//! bytes and the sha256 of the frozen `python3 -c` literal.

#![cfg(feature = "aux")]

use std::collections::BTreeMap;
use std::path::PathBuf;

use motor_config::node_manager::KVCacheStoreConfig;
use motor_node_manager::aux::kv_launcher::{
    build_spec, kind_for, resolve_python, KvShimKind, KvShimSpec,
};
use motor_rt::key_encryption::sha256_hex;
use serde_json::Value;

const CONF_PLACEHOLDER: &str = "{conf_root}";
const PYTHON_PLACEHOLDER: &str = "{python}";

fn fixture() -> Value {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p7/kv_launcher_golden.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    serde_json::from_str(&text).expect("invalid kv launcher golden")
}

fn substitute(value: &str, conf_root: &str, python: &str) -> String {
    value
        .replace(CONF_PLACEHOLDER, conf_root)
        .replace(PYTHON_PLACEHOLDER, python)
}

fn conf_root() -> String {
    let root = std::env::temp_dir().join(format!("p7-kv-golden-{}", std::process::id()));
    let conf = root.join("conf");
    std::fs::create_dir_all(&conf).expect("create conf root");
    std::fs::write(conf.join("mmc-local-standalone.conf"), "").expect("create standalone conf");
    root.to_string_lossy().into_owned()
}

fn interpreter() -> String {
    std::env::current_exe()
        .expect("current exe")
        .to_string_lossy()
        .into_owned()
}

fn python_of(value: &Value) -> Option<&str> {
    value.as_str()
}

fn substitute_value(value: &Value, conf: &str, python: &str) -> Value {
    match value {
        Value::String(text) => Value::String(substitute(text, conf, python)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| substitute_value(item, conf, python))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, item)| (key.clone(), substitute_value(item, conf, python)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn case_config(value: &Value, conf: &str, python: &str) -> KVCacheStoreConfig {
    serde_json::from_value(substitute_value(value, conf, python)).expect("kv cache store config")
}

fn build_env(value: &Value, conf: &str, python: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(object) = value.as_object() {
        for (key, entry) in object {
            if let Some(text) = entry.as_str() {
                env.insert(key.clone(), substitute(text, conf, python));
            }
        }
    }
    env.insert("MOTOR_KV_STORE_PYTHON".to_string(), python.to_string());
    env
}

fn expected_env(value: &Value, conf: &str, python: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for (key, entry) in value.as_object().expect("env object") {
        env.insert(
            key.clone(),
            substitute(entry.as_str().expect("env value"), conf, python),
        );
    }
    env
}

fn spec_for(case: &Value, conf: &str, python: &str) -> KvShimSpec {
    let kind: KvShimKind = python_of(&case["kind"])
        .expect("kind")
        .parse()
        .expect("known kind");
    let hardware = python_of(&case["hardware_type"]).expect("hardware type");
    let config = case_config(&case["config"], conf, python);
    assert_eq!(
        kind_for(&config, hardware).expect("configured kind"),
        kind,
        "kind_for must resolve the configured payload"
    );
    build_spec(
        kind,
        &config,
        hardware,
        &build_env(&case["env"], conf, python),
    )
    .expect("launcher spec")
}

#[test]
fn golden_cases_reproduce_the_frozen_launcher_contract() {
    let document = fixture();
    let conf = conf_root();
    let python = interpreter();
    let cases = document["cases"].as_array().expect("cases array");
    assert!(cases.len() >= 5, "fixture must cover every payload kind");
    for case in cases {
        let id = case["id"].as_str().expect("case id");
        let spec = spec_for(case, &conf, &python);
        let expected = &case["expected"];

        let expected_argv: Vec<String> = expected["argv"]
            .as_array()
            .expect("argv")
            .iter()
            .map(|token| substitute(token.as_str().expect("argv token"), &conf, &python))
            .collect();
        assert_eq!(spec.argv, expected_argv, "{id}: argv token order");

        let expected_argv0 = expected["argv0"].as_str().map(ToOwned::to_owned);
        assert_eq!(spec.argv0, expected_argv0, "{id}: process title");

        assert_eq!(
            spec.env,
            expected_env(&expected["env"], &conf, &python),
            "{id}: child environment"
        );

        let expected_path = expected["config_path"]
            .as_str()
            .map(|path| substitute(path, &conf, &python));
        assert_eq!(spec.config_path, expected_path, "{id}: store config path");
        let expected_contents = expected["config_contents"].as_str().map(ToOwned::to_owned);
        assert_eq!(
            spec.config_contents, expected_contents,
            "{id}: store config bytes"
        );

        let literal_sha = expected["literal_sha256"].as_str().expect("literal sha");
        let literal = find_literal(&spec);
        assert_eq!(
            sha256_hex(literal.as_bytes()),
            literal_sha,
            "{id}: frozen python3 -c literal sha256"
        );
        assert_eq!(
            spec.startup_grace_sec,
            document["startup_grace_sec"].as_f64().expect("grace"),
            "{id}: startup grace"
        );
    }
}

fn find_literal(spec: &KvShimSpec) -> String {
    let index = spec
        .argv
        .iter()
        .position(|token| token == "-c")
        .expect("-c");
    spec.argv[index + 1].clone()
}

#[test]
fn missing_interpreter_fails_closed() {
    let mut env = BTreeMap::new();
    env.insert(
        "MOTOR_KV_STORE_PYTHON".to_string(),
        "/nonexistent/python3".to_string(),
    );
    let error = resolve_python(&env).expect_err("missing interpreter must fail");
    assert!(error.0.contains("not found"), "{error}");
}

#[test]
fn kind_parsing_rejects_unknown_names() {
    let error = "memcache".parse::<KvShimKind>().expect_err("unknown kind");
    assert!(error.0.contains("unknown KV payload kind"), "{error}");
    for name in [
        "memcache-ls",
        "mooncake-ascend-850",
        "mooncake-ascend-800i",
        "mooncake-tcp",
    ] {
        assert_eq!(name.parse::<KvShimKind>().expect("kind").as_str(), name);
    }
}

#[test]
fn mooncake_tcp_is_selected_for_non_ascend_protocol() {
    let config = KVCacheStoreConfig {
        enable: true,
        backend: "mooncake".to_string(),
        store_mode: "standalone".to_string(),
        protocol: "http".to_string(),
        ..KVCacheStoreConfig::default()
    };
    assert_eq!(
        kind_for(&config, "800I-A3").expect("kind"),
        KvShimKind::MooncakeTcp
    );
    let config = KVCacheStoreConfig {
        protocol: "ascend".to_string(),
        ..config
    };
    assert_eq!(
        kind_for(&config, "Ascend950").expect("kind"),
        KvShimKind::MooncakeAscend850
    );
    assert_eq!(
        kind_for(&config, "800I-A3").expect("kind"),
        KvShimKind::MooncakeAscend800i
    );
}
