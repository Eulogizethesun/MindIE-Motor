// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-deploy --mode general_config` writes the same bytes as the frozen
//! reference (p19 config_tool CLI leg).

use std::path::{Path, PathBuf};
use std::process::Command;

use motor_deployer::json::JsonValue;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

#[test]
fn cli_writes_reference_bytes() {
    let root = repo_root();
    let fixture = JsonValue::parse(
        &std::fs::read_to_string(root.join("fixtures/deploy/config_tool.json")).expect("fixture"),
    )
    .expect("fixture JSON");
    let cases = fixture
        .get("cases")
        .and_then(|item| item.as_array())
        .expect("cases");
    let case = cases
        .iter()
        .find(|case| case.get("id").and_then(|item| item.as_str()) == Some("separate_a5_full"))
        .expect("separate_a5_full case");

    let out_dir = std::env::temp_dir().join(format!(
        "motor-deployer-cli-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let status = Command::new(env!("CARGO_BIN_EXE_motor-deploy"))
        .arg("--mode")
        .arg("general_config")
        .arg("--deploy-scenario")
        .arg("separate")
        .arg("--hardware-type")
        .arg("A5")
        .arg("--weight-path")
        .arg("/home/weights/DeepSeek-V4-Flash-w8a8-mtp")
        .arg("--image-name")
        .arg("mindie-motor-vllm:test-800I-A3-py311")
        .arg("--script-dir")
        .arg(root.join("examples/deployer/config_tool"))
        .arg("--out-dir")
        .arg(&out_dir)
        .status()
        .expect("run motor-deploy");
    assert!(status.success(), "motor-deploy exited with {}", status);

    let user = std::fs::read_to_string(out_dir.join("user_config.json")).expect("user_config");
    let env = std::fs::read_to_string(out_dir.join("env.json")).expect("env");
    let expected_user = case
        .get("user_config")
        .and_then(|item| item.as_str())
        .expect("user_config");
    let expected_env = case.get("env").and_then(|item| item.as_str()).expect("env");
    assert_eq!(
        user, expected_user,
        "user_config.json differs from reference"
    );
    assert_eq!(env, expected_env, "env.json differs from reference");
    let _ = std::fs::remove_dir_all(&out_dir);
}
