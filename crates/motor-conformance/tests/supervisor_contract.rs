// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p1: Python-reference supervisor baseline (A21).
//!
//! Four frozen facts: the process-name table, fatal exit-code handling,
//! `TERM -> join(10s) -> KILL`, and `is_running = any(alive)` plus the
//! restart-rate limit (5 per 60s, 2s check interval).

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
    let path = repo_root().join("fixtures/contract/supervisor.json");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("cannot parse {}: {err}", path.display()))
}

#[test]
fn process_name_table_and_orders_are_frozen() {
    let data = baseline();
    assert_eq!(data["schema"], 1);
    assert_eq!(
        data["process_names"],
        serde_json::json!({
            "mgmt": "MgmtProcess",
            "obs": "ObsProcess",
            "inference": "InferenceWorkers"
        })
    );
    assert_eq!(
        data["start_order"],
        serde_json::json!(["MgmtProcess", "ObsProcess", "InferenceWorkers"])
    );
    assert_eq!(
        data["stop_order"],
        serde_json::json!(["InferenceWorkers", "ObsProcess", "MgmtProcess"])
    );
}

#[test]
fn termination_and_liveness_contract() {
    let data = baseline();
    assert_eq!(data["terminate_timeout_sec"], 10.0);
    assert_eq!(data["is_running"], "any(alive)");
    assert_eq!(data["exitcode_nonzero_is_fatal"], true);
}

#[test]
fn restart_limit_is_frozen() {
    let data = baseline();
    assert_eq!(data["check_interval_sec"], 2.0);
    assert_eq!(data["restart_window_seconds"], 60.0);
    assert_eq!(data["max_restart_per_minute"], 5);
}
