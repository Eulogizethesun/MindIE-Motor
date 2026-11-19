// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Mixed-version startup gate (p5): a foreign magic/schema or an old ABI must fail loudly.
//!
//! The ledger size per slot changed between schema 4 (24B) and schema 5 (32B). If an old
//! writer and a new reader ever mapped one segment, every slot after the first would be read
//! at the wrong stride and the token ledger would be silently wrong (symptom: uneven load,
//! not an error). Therefore attach must reject the segment and the Python binding must refuse
//! an older `.so`.

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use mindie_workload_shm::layout;
use mindie_workload_shm::layout::SCHEMA_VERSION;
use mindie_workload_shm::{EntrySpec, SharedLedger, ABI_VERSION};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("crate lives under motor/coordinator/workload_shm_rs")
        .to_path_buf()
}

fn unique_name(tag: &str) -> String {
    format!("mwver{}_{}", std::process::id(), tag)
}

/// `/dev/shm/<name>` for a POSIX shm name with or without the leading slash.
fn dev_shm_path(name: &str) -> PathBuf {
    Path::new("/dev/shm").join(name.trim_start_matches('/'))
}

fn patch_u16(path: &Path, offset: u64, value: u16) {
    let mut file = OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|e| panic!("open {} for patching: {e}", path.display()));
    file.seek(SeekFrom::Start(offset)).expect("seek");
    file.write_all(&value.to_le_bytes()).expect("write schema");
    file.sync_all().expect("sync");
}

fn patch_u32(path: &Path, offset: u64, value: u32) {
    let mut file = OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|e| panic!("open {} for patching: {e}", path.display()));
    file.seek(SeekFrom::Start(offset)).expect("seek");
    file.write_all(&value.to_le_bytes()).expect("write magic");
    file.sync_all().expect("sync");
}

fn created_ledger(tag: &str) -> (SharedLedger, PathBuf) {
    let name = unique_name(tag);
    let mut ledger = SharedLedger::create(&name, 8).expect("create segment");
    ledger
        .snapshot(
            &[EntrySpec::live(1, 10, layout::ROLE_PREFILL, 0, 0.0)],
            true,
        )
        .expect("publish snapshot");
    (ledger, dev_shm_path(&name))
}

#[test]
fn attach_rejects_foreign_schema() {
    let (ledger, raw) = created_ledger("schema");
    // Simulate a schema-4 writer: on-wire schema becomes 4, entry stride would be 24B.
    patch_u16(&raw, layout::OFF_SCHEMA as u64, 4);

    let err = SharedLedger::attach(ledger.name()).expect_err("schema 4 must be refused");
    assert!(
        err.is_schema_mismatch(),
        "expected SchemaMismatch, got {err:?}"
    );
    ledger.close(true);
}

#[test]
fn attach_rejects_foreign_magic() {
    let (ledger, raw) = created_ledger("magic");
    patch_u32(&raw, layout::OFF_MAGIC as u64, 0xDEAD_BEEF);

    let err = SharedLedger::attach(ledger.name()).expect_err("foreign magic must be refused");
    assert!(
        err.is_schema_mismatch(),
        "expected SchemaMismatch, got {err:?}"
    );
    ledger.close(true);
}

#[test]
fn created_segment_carries_the_frozen_schema_and_abi() {
    let name = unique_name("frozen");
    let ledger = SharedLedger::create(&name, 4).expect("create");
    assert_eq!(ledger.schema_version(), SCHEMA_VERSION);
    assert_eq!(ledger.abi_version(), ABI_VERSION);
    assert_eq!(ledger.header().schema_version, 5);
    assert_eq!(
        mindie_workload_shm::mindie_wl_schema_version(),
        u32::from(SCHEMA_VERSION)
    );
    assert_eq!(mindie_workload_shm::mindie_wl_abi_version(), ABI_VERSION);
    ledger.close(true);
}

#[test]
fn python_binding_refuses_older_abi_and_declares_the_frozen_schema() {
    let path = repo_root().join("tools/p5/native.py");
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    assert!(
        source.contains(&format!("MIN_ABI_VERSION = {ABI_VERSION}")),
        "native.py must refuse any .so with ABI < {ABI_VERSION}"
    );
    assert!(
        source.contains("abi < MIN_ABI_VERSION"),
        "native.py must hard-fail on an older .so (no silent fallback)"
    );
    // A reader that still claims schema 4 would silently misread the 32B stride.
    assert!(
        !source.contains("schema 4"),
        "native.py documentation must describe schema 5"
    );
    let layout_py = repo_root().join("tools/p5/layout.py");
    let layout_source = std::fs::read_to_string(&layout_py)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", layout_py.display()));
    assert!(
        layout_source.contains(&format!("SCHEMA_VERSION = {SCHEMA_VERSION}")),
        "layout.py must declare schema {SCHEMA_VERSION}"
    );
}
