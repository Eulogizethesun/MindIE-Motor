// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p1: effective-config snapshot baseline (A22).
//!
//! The daemon owns the snapshot, writes it atomically (`tmp + rename`), hands
//! the path to children via `--config`, and children never re-read
//! `user_config.json`.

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
    let path = repo_root().join("fixtures/contract/config_snapshot.json");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("cannot parse {}: {err}", path.display()))
}

#[test]
fn snapshot_is_atomic_and_daemon_owned() {
    let data = baseline();
    assert_eq!(data["schema"], 1);
    assert_eq!(data["atomic"], "tmp+rename");
    assert_eq!(data["daemon_only_owner"], true);
    assert_eq!(data["child_rereads_user_config"], false);
}

#[test]
fn snapshot_is_delivered_through_argv() {
    let data = baseline();
    assert_eq!(data["argv_flag"], "--config");
    assert_eq!(
        data["required_fields"],
        serde_json::json!(["schema", "component", "generated_at", "config"])
    );
    assert_eq!(data["snapshot_schema"], 1);
}
