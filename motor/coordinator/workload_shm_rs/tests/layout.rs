// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Layout freeze gate (p5): magic / schema 5 / ABI 3 / 64B header / 32B entry / offsets.
//!
//! The Rust constants and the Python `layout.py` constants are two copies of one contract.
//! A drift on either side silently misreads the shared ledger, so this test parses the Python
//! module and compares it field by field instead of trusting comments.

use std::mem::{offset_of, size_of};
use std::path::PathBuf;

use mindie_workload_shm::layout::{self, ENTRY_SIZE, HEADER_SIZE, MAGIC, SCHEMA_VERSION};
use mindie_workload_shm::{LoadedEntry, ABI_VERSION};

fn repo_root() -> PathBuf {
    // <repo>/motor/coordinator/workload_shm_rs -> <repo>
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(3)
        .expect("crate lives under motor/coordinator/workload_shm_rs")
        .to_path_buf()
}

fn python_layout_source() -> String {
    let path = repo_root().join("tools/p5/layout.py");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

/// Read a Python module-level `NAME = <literal>` value (comment stripped).
fn py_const(source: &str, name: &str) -> String {
    let needle = format!("{name} = ");
    for line in source.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&needle) {
            return rest.split('#').next().unwrap_or("").trim().to_string();
        }
    }
    panic!("layout.py has no `{name} = ...` assignment")
}

fn py_int(source: &str, name: &str) -> u64 {
    let raw = py_const(source, name);
    let normalized = raw.replace('_', "");
    if let Some(hex) = normalized.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).unwrap_or_else(|e| panic!("{name}={raw}: {e}"))
    } else if let Some(bin) = normalized.strip_prefix("0b") {
        u64::from_str_radix(bin, 2).unwrap_or_else(|e| panic!("{name}={raw}: {e}"))
    } else {
        normalized
            .parse::<u64>()
            .unwrap_or_else(|e| panic!("{name}={raw}: {e}"))
    }
}

/// Size in bytes of a `struct` format string (little-endian, no alignment padding needed for
/// this contract because Python packs exactly as `layout.py` declares).
fn struct_format_size(fmt: &str) -> usize {
    let fmt = fmt.trim_matches('"');
    let mut chars = fmt.chars().peekable();
    if chars.peek() == Some(&'<') {
        chars.next();
    }
    let mut total = 0usize;
    let mut count = String::new();
    for ch in chars {
        if ch == ' ' {
            continue;
        }
        if ch.is_ascii_digit() {
            count.push(ch);
            continue;
        }
        let repeat = if count.is_empty() {
            1
        } else {
            count.parse::<usize>().expect("repeat count")
        };
        count.clear();
        let width = match ch {
            'b' | 'B' | '?' | 'x' => 1,
            'h' | 'H' => 2,
            'i' | 'I' | 'l' | 'L' | 'f' => 4,
            'q' | 'Q' | 'd' => 8,
            other => panic!("unsupported struct code {other:?} in {fmt:?}"),
        };
        total += repeat * width;
    }
    total
}

#[test]
fn frozen_identity_matches_the_contract() {
    assert_eq!(MAGIC, 0x574B_4C44, "magic must stay 'WKLD' little-endian");
    assert_eq!(SCHEMA_VERSION, 5, "schema 5 is frozen for p5");
    assert_eq!(ABI_VERSION, 3, "ABI 3 is frozen for p5");
    assert_eq!(HEADER_SIZE, 64, "header must stay 64 bytes");
    assert_eq!(ENTRY_SIZE, 32, "entry must stay 32 bytes");
    assert_eq!(layout::DEFAULT_MAX_ENTRIES, 10240);
    assert_eq!(layout::total_size(10240), 64 + 10240 * 32);
    assert_eq!(layout::total_size(0), 64);
}

#[test]
fn header_offsets_are_frozen() {
    let expected = [
        ("magic", layout::OFF_MAGIC, 0usize),
        ("schema", layout::OFF_SCHEMA, 4),
        ("sequence", layout::OFF_SEQUENCE, 8),
        ("entry_count", layout::OFF_ENTRY_COUNT, 16),
        ("max_entries", layout::OFF_MAX_ENTRIES, 20),
        ("instance_version", layout::OFF_INSTANCE_VERSION, 24),
        ("heartbeat", layout::OFF_HEARTBEAT, 32),
        ("prefill_seq", layout::OFF_PREFILL_SEQ, 40),
        ("decode_seq", layout::OFF_DECODE_SEQ, 48),
        ("hybrid_seq", layout::OFF_HYBRID_SEQ, 56),
    ];
    for (name, actual, want) in expected {
        assert_eq!(actual, want, "header offset of {name}");
    }
    // Every frozen header field ends inside the 64B header, and the last one is 8B wide.
    assert_eq!(layout::OFF_HYBRID_SEQ + 8, HEADER_SIZE);
}

#[test]
fn entry_offsets_flags_and_roles_are_frozen() {
    let expected = [
        ("instance_id", layout::ENTRY_V4_OFF_INSTANCE_ID, 0usize),
        ("endpoint_id", layout::ENTRY_V4_OFF_ENDPOINT_ID, 4),
        ("role", layout::ENTRY_V4_OFF_ROLE, 8),
        ("flags", layout::ENTRY_V4_OFF_FLAGS, 9),
        ("generation", layout::ENTRY_V4_OFF_GENERATION, 10),
        ("request_count", layout::ENTRY_V4_OFF_REQUEST_COUNT, 12),
        ("active_tokens", layout::ENTRY_V4_OFF_ACTIVE_TOKENS, 16),
        ("total_requests", layout::ENTRY_V4_OFF_TOTAL_REQUESTS, 24),
    ];
    for (name, actual, want) in expected {
        assert_eq!(actual, want, "entry offset of {name}");
    }
    assert_eq!(layout::ENTRY_V4_OFF_TOTAL_REQUESTS + 8, ENTRY_SIZE);
    assert_eq!(layout::FLAG_BLOCKED, 0b0000_0001);
    assert_eq!(layout::FLAG_VALID, 0b0000_0010);
    assert_eq!(layout::ROLE_PREFILL, 0);
    assert_eq!(layout::ROLE_DECODE, 1);
    assert_eq!(layout::ROLE_HYBRID, 2);
    assert_eq!(layout::ROLE_ENCODE, 3);
    assert_eq!(layout::entry_offset(0), 64);
    assert_eq!(layout::entry_offset(1), 96);
    // CAS targets must be 8-byte aligned for a sound AtomicU64 on every slot.
    for slot in 0..1024u32 {
        assert_eq!(
            (layout::entry_offset(slot) + layout::ENTRY_V4_OFF_ACTIVE_TOKENS) % 8,
            0
        );
        assert_eq!(
            (layout::entry_offset(slot) + layout::ENTRY_V4_OFF_TOTAL_REQUESTS) % 8,
            0
        );
    }
}

#[test]
fn loaded_entry_matches_the_entry_layout() {
    assert_eq!(size_of::<LoadedEntry>(), ENTRY_SIZE);
    assert_eq!(offset_of!(LoadedEntry, instance_id), 0);
    assert_eq!(offset_of!(LoadedEntry, endpoint_id), 4);
    assert_eq!(offset_of!(LoadedEntry, role), 8);
    assert_eq!(offset_of!(LoadedEntry, flags), 9);
    assert_eq!(offset_of!(LoadedEntry, generation), 10);
    assert_eq!(offset_of!(LoadedEntry, request_count), 12);
    assert_eq!(offset_of!(LoadedEntry, active_tokens), 16);
    assert_eq!(offset_of!(LoadedEntry, total_requests), 24);
}

#[test]
fn python_layout_py_agrees_with_rust() {
    let source = python_layout_source();
    assert_eq!(py_int(&source, "MAGIC"), MAGIC as u64);
    assert_eq!(py_int(&source, "SCHEMA_VERSION") as u16, SCHEMA_VERSION);
    assert_eq!(py_int(&source, "HEADER_SIZE") as usize, HEADER_SIZE);
    assert_eq!(py_int(&source, "ENTRY_SIZE") as usize, ENTRY_SIZE);
    assert_eq!(
        py_int(&source, "DEFAULT_WORKLOAD_SHM_MAX_ENTRIES") as u32,
        layout::DEFAULT_MAX_ENTRIES
    );
    assert_eq!(py_int(&source, "FLAG_BLOCKED"), layout::FLAG_BLOCKED as u64);
    assert_eq!(py_int(&source, "FLAG_VALID"), layout::FLAG_VALID as u64);
    assert_eq!(py_int(&source, "ROLE_PREFILL"), layout::ROLE_PREFILL as u64);
    assert_eq!(py_int(&source, "ROLE_DECODE"), layout::ROLE_DECODE as u64);
    assert_eq!(py_int(&source, "ROLE_HYBRID"), layout::ROLE_HYBRID as u64);
    assert_eq!(py_int(&source, "ROLE_ENCODE"), layout::ROLE_ENCODE as u64);
    assert_eq!(
        py_int(&source, "HEARTBEAT_OFFSET"),
        layout::OFF_HEARTBEAT as u64
    );
}

#[test]
fn python_struct_formats_reconstruct_header_and_entry() {
    let source = python_layout_source();
    let header_fmt = py_const(&source, "HEADER_FMT");
    let entry_fmt = py_const(&source, "ENTRY_FMT");
    assert_eq!(header_fmt, "\"<I H H q I I Q Q Q Q Q\"");
    assert_eq!(entry_fmt, "\"<i i B B H I d Q\"");
    assert_eq!(struct_format_size(&header_fmt), HEADER_SIZE);
    assert_eq!(struct_format_size(&entry_fmt), ENTRY_SIZE);
}
