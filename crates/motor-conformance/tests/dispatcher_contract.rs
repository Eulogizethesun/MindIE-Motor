// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p1: frozen startup-dispatcher mapping (A8/A20); p22 cutover form.
//!
//! The baseline lives in `capabilities/runtime-dispatch.json`; the shell
//! dispatcher must reference every entry verbatim, so a silent mapping drift
//! fails here before it can reach the role scripts. p22 removed the Python
//! runtime: the table is schema 2, every component names only a Rust binary and
//! `legal_runtime_values` is `["rust"]`.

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

fn load(relative: &str) -> Value {
    let path = repo_root().join(relative);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("cannot parse {}: {err}", path.display()))
}

#[test]
fn dispatch_table_is_frozen() {
    let table = load("capabilities/runtime-dispatch.json");
    assert_eq!(table["schema"], 2);
    let expected = [
        ("coordinator", "motor-coordinator"),
        ("controller", "motor-controller"),
        ("node-manager", "motor-node-manager"),
    ];
    let components = table["components"]
        .as_object()
        .expect("components must be an object");
    assert_eq!(components.len(), expected.len());
    for (component, binary) in expected {
        let row = &components[component];
        assert_eq!(row["rust_bin"], binary, "{component}");
        assert!(
            row.get("python_module").is_none(),
            "{component}: p22 removed the python module entry"
        );
    }
    assert_eq!(
        table["coordinator_roles"],
        serde_json::json!(["daemon", "obs", "mgmt", "infer"])
    );
    assert_eq!(table["legal_runtime_values"], serde_json::json!(["rust"]));
    assert_eq!(
        table["role_values"],
        serde_json::json!(["rust", "daemon", "obs", "mgmt", "infer"])
    );
    assert_eq!(table["strict_default"], "0");
    // p17 (A8) + p18 batch B: obs/mgmt/infer Rust roles are supervised by the
    // daemon; the daemon entry is the one role that names a Rust binary.
    let entries = table["coordinator_role_entries"]
        .as_object()
        .expect("coordinator_role_entries must be an object");
    for role in ["daemon", "obs", "mgmt", "infer"] {
        assert!(entries.contains_key(role), "{role}");
    }
    for role in ["obs", "mgmt", "infer"] {
        assert_eq!(entries[role]["rust"], "role_adapter_rust", "{role}");
    }
    assert_eq!(entries["daemon"]["rust"], "rust_bin");
}

#[test]
fn dispatcher_script_references_every_entry() {
    let script = fs::read_to_string(repo_root().join("scripts/motor-run"))
        .expect("scripts/motor-run must exist");
    for token in [
        "motor-coordinator",
        "motor-controller",
        "motor-node-manager",
        "MOTOR_RUNTIME_STRICT",
        "MOTOR_RUNTIME_BIN_DIR",
        "the p22 cutover has no python fallback",
    ] {
        assert!(script.contains(token), "dispatcher is missing {token}");
    }
}

#[test]
fn dispatcher_is_shell_based() {
    // A20: the dispatcher is a shell entry.  Gates invoke it as
    // `bash scripts/motor-run`, so the POSIX executable bit is not part of the
    // contract (the Windows snapshot stores 100644; the linux-gate runner uses
    // explicit `bash <path>` invocation).
    let text = fs::read_to_string(repo_root().join("scripts/motor-run"))
        .expect("dispatcher must be readable");
    assert!(
        text.starts_with("#!/bin/bash"),
        "dispatcher must stay a bash entry (A20)"
    );
}
