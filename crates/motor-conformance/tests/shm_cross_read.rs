// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Rust <-> Python workload-SHM cross-read gate (p5).
//!
//! Both directions must agree byte-for-byte on the frozen layout (64B header / 32B entry,
//! magic `WKLD`, schema 5) and on the frozen C ABI (3):
//!
//! * Rust writes through the safe rlib API, Python reads through the shipped `native.py`
//!   ctypes binding **and** through a raw `/dev/shm` hexdump parsed with `layout.py`;
//! * Python creates/writes through `native.py`, Rust attaches and reads through the safe API;
//! * a schema-4 segment (simulated mixed-version startup) must be refused loudly by Python.
//!
//! The Python peer is `scripts/p5_shm_cross_read_peer.py`; the interpreter resolution order is
//! `MOTOR_SHM_CROSS_PYTHON` -> the linux-gate venv311 path (when it exists) -> `python3`.
//! A chosen interpreter without `pydantic`/`zmq` is a hard failure that prints the gap (never skip).
#![cfg(target_os = "linux")]

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use mindie_workload_shm::layout;
use mindie_workload_shm::{EntrySpec, SharedLedger, SlotKey};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/motor-conformance lives under <repo>/crates")
        .to_path_buf()
}

fn target_dir() -> PathBuf {
    env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_root().join("target"))
}

/// Locate the built cdylib. `rust_ci.sh` builds it before `cargo test`; `build.sh` copies it
/// into the packaged lib dir. Missing library is a hard failure (never skip).
fn library_path() -> PathBuf {
    if let Some(path) = env::var_os("WORKLOAD_SHM_LIB") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
        panic!("WORKLOAD_SHM_LIB={} does not exist", path.display());
    }
    let root = repo_root();
    let candidates = [
        target_dir().join("debug/libmindie_workload_shm.so"),
        target_dir().join("release/libmindie_workload_shm.so"),
        root.join("motor/coordinator/workload_shm_rs/lib/libmindie_workload_shm.so"),
    ];
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }
    panic!(
        "libmindie_workload_shm.so not found; build it with \
         `cargo build -p mindie-workload-shm` or `bash build.sh`. Searched: {:?}",
        candidates
    );
}

/// Pick the peer interpreter and prove it can import the peer's dependencies.
///
/// Order (PLAN §p5 细节, 27th revision): `MOTOR_SHM_CROSS_PYTHON` -> the operator-provided
/// linux-gate venv311 (when it exists) -> `python3`. Never skip on a missing package: print
/// the gap and fail the test.
fn peer_python() -> String {
    const GATE_VENV: &str = "/srv/workspace/mindie-motor-gate/venv311/bin/python3";
    let python = match env::var("MOTOR_SHM_CROSS_PYTHON") {
        Ok(value) if !value.is_empty() => value,
        _ if Path::new(GATE_VENV).is_file() => GATE_VENV.to_string(),
        _ => "python3".to_string(),
    };
    match Command::new(&python)
        .args(["-c", "import pydantic, zmq"])
        .output()
    {
        Ok(output) if output.status.success() => python,
        Ok(output) => panic!(
            "Python peer interpreter {python} is missing required modules (pydantic/zmq); \
             rc={:?}, stderr={}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) => panic!("cannot spawn Python peer interpreter {python}: {error}"),
    }
}

fn peer_script() -> PathBuf {
    repo_root().join("scripts/p5_shm_cross_read_peer.py")
}

fn run_peer(mode: &str, name: &str) -> Output {
    let library = library_path();
    let root = repo_root();
    let output = Command::new(peer_python())
        .arg(peer_script())
        .arg(mode)
        .arg(name)
        .arg(&library)
        .current_dir(&root)
        .env("PYTHONPATH", &root)
        .env("WORKLOAD_SHM_LIB", &library)
        .output()
        .expect("spawn Python cross-read peer");
    if !output.status.success() {
        eprintln!(
            "p5 peer ({mode}) rc={:?}\nstdout:\n{}\nstderr:\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    output
}

fn unique_name(tag: &str) -> String {
    format!("mwcross{}_{}", std::process::id(), tag)
}

fn parse_peer_json(output: &Output) -> serde_json::Value {
    // The shipped binding logs to stdout; the payload is the single `P5_JSON ` line.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let payload = stdout
        .lines()
        .find_map(|line| line.strip_prefix("P5_JSON "))
        .unwrap_or_else(|| panic!("peer did not emit a P5_JSON line: {stdout}"));
    serde_json::from_str(payload)
        .unwrap_or_else(|e| panic!("peer P5_JSON payload is invalid ({e}): {payload}"))
}

fn dev_shm_path(name: &str) -> PathBuf {
    Path::new("/dev/shm").join(name.trim_start_matches('/'))
}

#[test]
fn rust_writes_python_reads_with_hexdump_match() {
    let name = unique_name("r2p");
    let mut ledger = SharedLedger::create(&name, 8).expect("create segment");
    ledger
        .snapshot(
            &[
                EntrySpec::live(1, 10, layout::ROLE_PREFILL, 0, 0.0),
                EntrySpec::live(2, 20, layout::ROLE_HYBRID, 0, 2.5),
            ],
            true,
        )
        .expect("publish snapshot");
    assert_eq!(
        ledger.cas_add(SlotKey::new(1, 10, 0), 0.0, 7.5),
        mindie_workload_shm::CasOutcome::Applied { active_tokens: 7.5 }
    );

    let output = run_peer("read", &name);
    assert!(
        output.status.success(),
        "Python native.py must read the Rust-written segment"
    );
    let payload = parse_peer_json(&output);
    assert_eq!(payload["schema_version"], 5);
    assert_eq!(payload["entry_count"], 2);
    assert_eq!(payload["max_entries"], 8);
    assert_eq!(payload["hexdump_ok"], true, "payload={payload}");

    let entries = payload["entries"].as_array().expect("entries array");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["instance_id"], 1);
    assert_eq!(entries[0]["endpoint_id"], 10);
    assert_eq!(entries[0]["role"], layout::ROLE_PREFILL);
    assert_eq!(entries[0]["generation"], 0);
    assert_eq!(entries[0]["flags"], layout::FLAG_VALID);
    assert_eq!(entries[0]["active_tokens"], 7.5);
    assert_eq!(entries[0]["request_count"], 1);
    assert_eq!(entries[0]["total_requests"], 1);
    assert_eq!(entries[1]["instance_id"], 2);
    assert_eq!(entries[1]["role"], layout::ROLE_HYBRID);
    assert_eq!(entries[1]["active_tokens"], 2.5);
    assert_eq!(entries[1]["total_requests"], 0);

    // The raw hexdump (not just native.py's view) must be the frozen 64 + N*32 layout.
    let raw_hex = payload["raw_hex"].as_str().expect("raw_hex");
    assert_eq!(
        raw_hex.len(),
        (layout::HEADER_SIZE + 8 * layout::ENTRY_SIZE) * 2
    );
    assert!(
        raw_hex.starts_with("444c4b57"),
        "little-endian 'WKLD' magic must lead the segment"
    );
    ledger.close(true);
}

#[test]
fn python_writes_rust_reads() {
    let name = unique_name("p2r");
    // The peer deliberately exits without unlinking so the segment outlives its process.
    let output = run_peer("write", &name);
    assert!(
        output.status.success(),
        "Python native.py must create/write a segment"
    );
    let written = parse_peer_json(&output);
    assert_eq!(written["cas_status"], 0);
    assert_eq!(written["cas_actual"], 4.25);

    let ledger = SharedLedger::attach(&name).expect("Rust attaches to Python-created segment");
    let header = ledger.header();
    assert_eq!(header.schema_version, 5);
    assert_eq!(header.entry_count, 2);
    assert_eq!(header.max_entries, 8);

    let entries = ledger.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].instance_id, 3);
    assert_eq!(entries[0].endpoint_id, 30);
    assert_eq!(entries[0].role, layout::ROLE_DECODE);
    assert_eq!(entries[0].flags, layout::FLAG_VALID);
    assert_eq!(entries[0].generation, 0);
    assert_eq!(entries[0].active_tokens, 4.25);
    assert_eq!(entries[0].request_count, 1);
    assert_eq!(entries[0].total_requests, 1);
    assert_eq!(entries[1].instance_id, 4);
    assert_eq!(entries[1].role, layout::ROLE_ENCODE);
    assert_eq!(entries[1].generation, 1);
    assert_eq!(entries[1].active_tokens, 0.0);

    ledger.close(true);
}

#[test]
fn python_rejects_a_schema4_segment_loudly() {
    let name = unique_name("mixed");
    let mut ledger = SharedLedger::create(&name, 4).expect("create");
    ledger
        .snapshot(
            &[EntrySpec::live(9, 90, layout::ROLE_PREFILL, 0, 0.0)],
            true,
        )
        .expect("snapshot");

    // Simulate a schema-4 writer over the same name (24B entries -> wrong stride for error
    // checking if the reader accepted it).
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(dev_shm_path(&name))
        .expect("open /dev/shm entry");
    use std::io::{Seek, SeekFrom, Write};
    file.seek(SeekFrom::Start(layout::OFF_SCHEMA as u64))
        .expect("seek schema offset");
    file.write_all(&4u16.to_le_bytes()).expect("write schema 4");
    file.sync_all().expect("sync");

    let output = run_peer("read", &name);
    assert!(
        !output.status.success(),
        "a schema-4 segment must be refused, not read silently"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("SchemaMismatch"),
        "refusal must name SchemaMismatch; stderr={stderr}"
    );
    ledger.close(true);
}
