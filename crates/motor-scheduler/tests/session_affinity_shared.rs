// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2: the cross-process `/dev/shm` session-affinity table.
//!
//! The frozen fixture carries a Python-generated 8-slot image with one live
//! pin and one tombstone, so the Rust reader must decode a real reference
//! image instead of only round-tripping its own writes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use motor_scheduler::runtime::session_affinity::select_balanced_instance;
use motor_scheduler::runtime::session_affinity_shared::{
    key_digest, monotonic_seconds, SessionPin, SharedSessionAffinityTable, COUNTERS_SIZE,
    EPOCH_NONE, HEADER_SIZE, MAGIC, ROLES, SLOT_OFFSET, SLOT_SIZE,
};
use serde_json::Value;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p12/session_affinity_golden.json");
    let text = std::fs::read_to_string(&path).expect("read session affinity golden");
    serde_json::from_str(&text).expect("parse session affinity golden")
}

fn from_hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "hex length must be even");
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("valid hex"))
        .collect()
}

fn unique_key() -> String {
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("r48test_{}_{}", std::process::id(), counter)
}

fn cleanup(table: &SharedSessionAffinityTable) {
    let path = table.path().to_path_buf();
    std::fs::remove_file(path).ok();
}

#[test]
fn layout_constants_match_the_frozen_reference() {
    let golden = fixture();
    let layout = &golden["layout"];
    assert_eq!(
        HEADER_SIZE,
        layout["header_size"].as_u64().unwrap() as usize
    );
    assert_eq!(
        COUNTERS_SIZE,
        layout["counters_size"].as_u64().unwrap() as usize
    );
    assert_eq!(
        SLOT_OFFSET,
        layout["slot_offset"].as_u64().unwrap() as usize
    );
    assert_eq!(SLOT_SIZE, layout["slot_size"].as_u64().unwrap() as usize);
    assert_eq!(
        SLOT_SIZE,
        layout["slot_fmt_size"].as_u64().unwrap() as usize,
        "the slot encoder must cover the reference format"
    );
    assert_eq!(
        MAGIC.to_vec(),
        from_hex(layout["magic_hex"].as_str().unwrap())
    );
    assert_eq!(EPOCH_NONE, layout["epoch_none"].as_i64().unwrap());
    let roles: Vec<String> = layout["roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|role| role.as_str().unwrap().to_string())
        .collect();
    assert_eq!(roles, ROLES.to_vec());
}

#[test]
fn decodes_a_python_generated_table_image() -> std::io::Result<()> {
    let golden = fixture();
    let key = unique_key();
    let path = Path::new("/dev/shm").join(format!("motor_session_affinity_{key}.bin"));
    let image = from_hex(golden["image"]["hex"].as_str().expect("image hex"));
    std::fs::write(&path, &image)?;

    let table = SharedSessionAffinityTable::new(
        golden["image"]["max_entries"].as_u64().unwrap() as usize,
        &key,
    )?;
    assert_eq!(table.len()?, 1, "one live pin, one tombstone");
    let live = &golden["image"]["live"];
    let session_id = live["session_id"].as_str().unwrap();
    let role = live["role"].as_str().unwrap();
    let pin = table.get(session_id, role)?.expect("live slot decodes");
    assert_eq!(
        pin,
        SessionPin::new(
            live["instance_id"].as_i64().unwrap(),
            Some(live["epoch"].as_i64().unwrap()),
            live["endpoint_id"].as_i64(),
        )
    );
    let counts = table.count_pins_by_instance(role)?;
    assert_eq!(counts.get(&7).copied(), Some(1));
    assert!(
        table.get("session-alpha", "decode")?.is_none(),
        "role scoping"
    );
    assert!(table.get("absent", role)?.is_none());
    cleanup(&table);
    Ok(())
}

#[test]
fn record_get_drop_are_visible_to_every_attacher() -> std::io::Result<()> {
    let key = unique_key();
    let first = SharedSessionAffinityTable::new(16, &key)?;
    let second = SharedSessionAffinityTable::new(16, &key)?;
    assert_eq!(first.len()?, 0);

    first.record("s", 4, "prefill", Some(7), Some(44))?;
    let seen = second
        .get("s", "prefill")?
        .expect("second attacher sees the pin");
    assert_eq!(seen, SessionPin::new(4, Some(7), Some(44)));
    assert_eq!(first.len()?, 1);
    assert_eq!(first.count_pins_by_instance("prefill")?.get(&4), Some(&1));

    // Rebinding the same key to another instance moves the counter.
    first.record("s", 5, "prefill", Some(7), None)?;
    assert_eq!(first.count_pins_by_instance("prefill")?.get(&5), Some(&1));
    assert_eq!(first.count_pins_by_instance("prefill")?.get(&4), None);

    first.drop_entry("s", "prefill")?;
    assert!(second.get("s", "prefill")?.is_none());
    assert_eq!(first.len()?, 0);
    assert_eq!(first.count_pins_by_instance("prefill")?.len(), 0);

    // Dropping a missing key is a no-op.
    first.drop_entry("missing", "prefill")?;
    cleanup(&first);
    cleanup(&second);
    Ok(())
}

#[test]
fn tombstones_keep_the_linear_probe_chain_reachable() -> std::io::Result<()> {
    let key = unique_key();
    let table = SharedSessionAffinityTable::new(8, &key)?;
    let sessions: Vec<String> = (0..8).map(|index| format!("s{index}")).collect();
    for (index, session) in sessions.iter().enumerate() {
        table.record(session, index as i64, "prefill", None, None)?;
    }
    assert_eq!(table.len()?, 8, "the table is full");
    // Drop a slot in the middle; every later key must stay reachable.
    table.drop_entry("s4", "prefill")?;
    assert!(table.get("s4", "prefill")?.is_none());
    for (index, session) in sessions.iter().enumerate() {
        if index == 4 {
            continue;
        }
        assert!(
            table.get(session, "prefill")?.is_some(),
            "{session} must remain reachable after a tombstone"
        );
    }
    // A new pin reuses the tombstone.
    table.record("new", 11, "prefill", None, None)?;
    assert!(table.get("new", "prefill")?.is_some());
    let counts = table.count_pins_by_instance("prefill")?;
    assert_eq!(counts.values().sum::<usize>(), 8);
    cleanup(&table);
    Ok(())
}

#[test]
fn drop_all_roles_clears_every_role_for_one_session() -> std::io::Result<()> {
    let key = unique_key();
    let table = SharedSessionAffinityTable::new(16, &key)?;
    table.record("s", 1, "prefill", None, None)?;
    table.record("s", 2, "decode", None, None)?;
    table.record("other", 3, "prefill", None, None)?;
    assert_eq!(table.drop_all_roles("s")?, 2);
    assert!(table.get("s", "prefill")?.is_none());
    assert!(table.get("s", "decode")?.is_none());
    assert!(table.get("other", "prefill")?.is_some());
    assert_eq!(table.drop_all_roles("absent")?, 0);
    cleanup(&table);
    Ok(())
}

#[test]
fn balanced_record_sees_previous_commits_under_one_lock() -> std::io::Result<()> {
    let key = unique_key();
    let table = SharedSessionAffinityTable::new(16, &key)?;
    let loads = || BTreeMap::from([(1_i64, 0.0), (2, 0.0), (3, 0.0)]);
    let first = table.record_balanced("a", &[1, 2, 3], "prefill", None, loads, 0, None)?;
    let second = table.record_balanced("b", &[1, 2, 3], "prefill", None, loads, 0, None)?;
    let third = table.record_balanced("c", &[1, 2, 3], "prefill", None, loads, 0, None)?;
    assert_eq!(
        [first, second, third],
        [Some(1), Some(2), Some(3)],
        "each commit must be visible to the next decision"
    );
    let counts = table.count_pins_by_instance("prefill")?;
    assert_eq!(counts, BTreeMap::from([(1, 1), (2, 1), (3, 1)]));
    assert_eq!(
        table.record_balanced("", &[1], "prefill", None, loads, 0, None)?,
        None
    );
    assert_eq!(
        table.record_balanced("d", &[], "prefill", None, loads, 0, None)?,
        None
    );
    cleanup(&table);
    Ok(())
}

#[test]
fn retention_and_peek_fields_follow_the_reference() -> std::io::Result<()> {
    let key = unique_key();
    let table = SharedSessionAffinityTable::new(16, &key)?;
    table.record("s", 3, "decode", None, None)?;
    let last_used = table.peek_last_used("s", "decode")?.expect("live pin");
    let renewed = table.peek_renewal("s", "decode")?.expect("live pin");
    assert!(last_used > 0.0 && renewed > 0.0);
    assert_eq!(table.peek_retention_expires("s", "decode")?, 0.0);

    table.declare_retention("s", "decode", 1234.5)?;
    assert_eq!(table.peek_retention_expires("s", "decode")?, 1234.5);
    table.declare_retention("s", "decode", 100.0)?;
    assert_eq!(
        table.peek_retention_expires("s", "decode")?,
        1234.5,
        "declarations max-merge"
    );

    // get() refreshes last_used but never renewed_at.
    std::thread::sleep(std::time::Duration::from_millis(5));
    table.get("s", "decode")?;
    let touched = table.peek_last_used("s", "decode")?.unwrap();
    assert!(touched > last_used);
    assert_eq!(table.peek_renewal("s", "decode")?.unwrap(), renewed);

    // Rebinding keeps the strongest retention promise for the same key.
    table.record("s", 4, "decode", None, None)?;
    assert_eq!(table.peek_retention_expires("s", "decode")?, 1234.5);
    assert!(table.peek_last_used("absent", "decode")?.is_none());
    assert_eq!(table.peek_retention_expires("absent", "decode")?, 0.0);
    cleanup(&table);
    Ok(())
}

#[test]
fn probe_window_evicts_the_least_recently_used_unprotected_slot() -> std::io::Result<()> {
    let key = unique_key();
    let table = SharedSessionAffinityTable::new(4, &key)?;
    for index in 0..4 {
        table.record(&format!("s{index}"), index as i64, "prefill", None, None)?;
    }
    // Force the first slot to be the LRU by touching the others.
    for index in 1..4 {
        table.get(&format!("s{index}"), "prefill")?;
    }
    std::thread::sleep(std::time::Duration::from_millis(5));
    table.record("s4", 4, "prefill", None, None)?;
    assert_eq!(table.len()?, 4);
    assert!(
        table.get("s0", "prefill")?.is_none(),
        "the least recently used unprotected slot is evicted"
    );
    for index in 1..=4 {
        assert!(table.get(&format!("s{index}"), "prefill")?.is_some());
    }
    cleanup(&table);
    Ok(())
}

#[test]
fn helper_primitives_match_the_reference() {
    let digest = key_digest("session-alpha", "prefill");
    let counts: BTreeMap<i64, usize> = BTreeMap::from([(5, 1), (9, 1)]);
    let loads: BTreeMap<i64, f64> = BTreeMap::from([(5, 0.5), (9, 0.5)]);
    assert_eq!(
        select_balanced_instance(&[5, 9], &counts, &loads, 1),
        Some(9)
    );
    assert!(monotonic_seconds() > 0.0);
    assert_ne!(digest, [0_u8; 16]);
}
