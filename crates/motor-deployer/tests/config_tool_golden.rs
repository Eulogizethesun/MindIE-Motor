// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p19 config_tool golden: 12 frozen reference outputs (2 scenarios × 3
//! hardware presets × weight/image placeholders). The Rust port must reproduce
//! `user_config.json`/`env.json` byte for byte.

use std::path::{Path, PathBuf};

use motor_deployer::config_tool::convert::{
    convert_vllm_hybrid_script_to_user_config, convert_vllm_scripts_to_user_config,
    SeparateConversion, Variables,
};
use motor_deployer::config_tool::{format_user_config, MANUAL_FILL_IMAGE_NAME};
use motor_deployer::json::JsonValue;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn optional_str(value: Option<&JsonValue>) -> Option<String> {
    match value {
        Some(JsonValue::Str(text)) => Some(text.clone()),
        _ => None,
    }
}

fn render(case: &JsonValue, root: &Path) -> (String, String) {
    let tool_dir = root.join("examples/deployer/config_tool");
    let scenario = case
        .get("scenario")
        .and_then(|item| item.as_str())
        .expect("scenario");
    let hardware = case
        .get("hardware_type")
        .and_then(|item| item.as_str())
        .expect("hardware_type");
    let weight = optional_str(case.get("weight_path"));
    let image = optional_str(case.get("image_name"));

    let mut deploy_overrides = JsonValue::object();
    if let Some(image) = image.as_deref() {
        deploy_overrides.set("image_name", JsonValue::Str(image.to_string()));
    }
    let deploy_option = if deploy_overrides
        .as_object()
        .map(|items| items.is_empty())
        .unwrap_or(true)
    {
        None
    } else {
        Some(&deploy_overrides)
    };

    let variables = Variables::new();
    let (mut user_config, env_config) = if scenario == "hybrid" {
        let script = std::fs::read_to_string(tool_dir.join("run_dp_template_hybrid.sh"))
            .expect("hybrid script");
        convert_vllm_hybrid_script_to_user_config(
            &script,
            &variables,
            weight.as_deref(),
            Some(hardware),
            deploy_option,
            None,
        )
        .expect("hybrid conversion")
    } else {
        let prefill = std::fs::read_to_string(tool_dir.join("run_dp_template_prefill.sh"))
            .expect("prefill script");
        let decode = std::fs::read_to_string(tool_dir.join("run_dp_template_decode.sh"))
            .expect("decode script");
        convert_vllm_scripts_to_user_config(SeparateConversion {
            prefill_script: &prefill,
            decode_script: &decode,
            variables: &variables,
            weight_mount_path: weight.as_deref(),
            hardware_type: Some(hardware),
            deploy_config: deploy_option,
            prefill_overrides: None,
            decode_overrides: None,
        })
        .expect("separate conversion")
    };

    if image.is_none() {
        if let Some(deploy) = user_config.get_mut("motor_deploy_config") {
            deploy.set(
                "image_name",
                JsonValue::Str(MANUAL_FILL_IMAGE_NAME.to_string()),
            );
        }
    }

    let mut user_text = format_user_config(&user_config).to_pretty();
    user_text.push('\n');
    let mut env_text = env_config.to_pretty();
    env_text.push('\n');
    (user_text, env_text)
}

#[test]
fn config_tool_matches_the_frozen_reference() {
    let root = repo_root();
    let fixture_path = root.join("fixtures/deploy/config_tool.json");
    let fixture =
        JsonValue::parse(&std::fs::read_to_string(&fixture_path).expect("config_tool fixture"))
            .expect("fixture JSON");
    let cases = fixture
        .get("cases")
        .and_then(|item| item.as_array())
        .expect("cases array");
    assert_eq!(cases.len(), 12, "corpus size is frozen");

    let mut mismatches = Vec::new();
    for case in cases {
        let id = case
            .get("id")
            .and_then(|item| item.as_str())
            .expect("case id");
        let (user_text, env_text) = render(case, &root);
        let expected_user = case
            .get("user_config")
            .and_then(|item| item.as_str())
            .expect("user_config");
        let expected_env = case.get("env").and_then(|item| item.as_str()).expect("env");
        if user_text != expected_user {
            mismatches.push(format!("{}: user_config.json differs", id));
        }
        if env_text != expected_env {
            mismatches.push(format!("{}: env.json differs", id));
        }
    }
    assert!(
        mismatches.is_empty(),
        "config_tool golden mismatches:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn json_model_keeps_insertion_order() {
    let value = JsonValue::parse(r#"{"b":1,"a":{"z":true,"y":null},"c":[1,2.5,"x"]}"#)
        .expect("ordered parse");
    assert_eq!(
        value.to_pretty(),
        "{\n  \"b\": 1,\n  \"a\": {\n    \"z\": true,\n    \"y\": null\n  },\n  \"c\": [\n    1,\n    2.5,\n    \"x\"\n  ]\n}"
    );
}
