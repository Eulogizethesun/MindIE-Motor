// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p1: Python-reference role-adapter baseline (A8/A21/A22).
//!
//! `fixtures/contract/role_adapter.json` is recorded from the live Python
//! adapter (dev-only recorder).  The Rust side must reproduce this argv and
//! termination contract; changing either side alone fails the gate.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate is inside <repo>/crates/motor-conformance")
        .to_path_buf()
}

fn baseline() -> Value {
    let path = repo_root().join("fixtures/contract/role_adapter.json");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("cannot parse {}: {err}", path.display()))
}

#[test]
fn argv_template_is_frozen() {
    let data = baseline();
    assert_eq!(data["schema"], 1);
    assert_eq!(
        data["argv_template"],
        serde_json::json!([
            "<binary>",
            "--role",
            "<role>",
            "--daemon-pid",
            "<daemon_pid>",
            "--config",
            "<config_snapshot>"
        ])
    );
    assert_eq!(data["daemon_pid_transport"], "argv");
}

#[test]
fn termination_and_liveness_contract() {
    let data = baseline();
    assert_eq!(data["terminate_timeout_sec"], 10.0);
    assert_eq!(
        data["stop_sequence"],
        serde_json::json!(["terminate", "join(timeout)", "kill"])
    );
    assert_eq!(data["is_running"], "any(alive)");
}
