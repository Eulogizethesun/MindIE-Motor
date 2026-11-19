// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2: in-process session affinity, pin resolution and placement.
//!
//! Expected hash vectors, outcome names and the balanced-placement answer come
//! from the frozen Python reference (`fixtures/p12/session_affinity_golden.json`,
//! tag `python-reference`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

use motor_scheduler::runtime::session_affinity::{
    create_session_affinity_from_env, resolve_session_pin, select_balanced_instance,
    session_affinity_placement_mode, session_affinity_route_enabled, AffinityOutcome,
    AffinityTable, PlacementMode, SessionAffinityTable, DEFAULT_MAX_ENTRIES,
};
use motor_scheduler::runtime::session_affinity_shared::{
    key_digest, slot_session, SessionPin, SharedSessionAffinityTable,
};
use serde_json::Value;

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p12/session_affinity_golden.json");
    let text = std::fs::read_to_string(&path).expect("read session affinity golden");
    serde_json::from_str(&text).expect("parse session affinity golden")
}

fn eligible(ids: &[i64]) -> BTreeSet<i64> {
    ids.iter().copied().collect()
}

fn env_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn digest_and_tag_match_the_frozen_reference() {
    let golden = fixture();
    for vector in golden["digest_vectors"].as_array().expect("vectors") {
        let session_id = vector["session_id"].as_str().expect("session id");
        let role = vector["role"].as_str().expect("role");
        let digest = key_digest(session_id, role);
        assert_eq!(
            digest.to_vec(),
            (0..16)
                .map(|index| {
                    u8::from_str_radix(
                        &vector["digest_hex"].as_str().unwrap()[index * 2..index * 2 + 2],
                        16,
                    )
                    .unwrap()
                })
                .collect::<Vec<u8>>(),
            "blake2b-16 digest mismatch for ({session_id:?}, {role})"
        );
        assert_eq!(
            format!(
                "{:016x}",
                u64::from_le_bytes(digest[..8].try_into().unwrap())
            ),
            format!("{:016x}", vector["key_lo"].as_u64().unwrap())
        );
        assert_eq!(
            format!(
                "{:016x}",
                u64::from_le_bytes(digest[8..].try_into().unwrap())
            ),
            format!("{:016x}", vector["key_hi"].as_u64().unwrap())
        );
        assert_eq!(slot_session(session_id), vector["tag"].as_str().unwrap());
    }
    assert_eq!(
        DEFAULT_MAX_ENTRIES,
        golden["layout"]["default_max_entries"].as_u64().unwrap() as usize
    );
}

#[test]
fn placement_selects_the_reference_instance() {
    let golden = fixture();
    let case = &golden["balanced_selection"];
    let chosen = case["chosen"]
        .as_i64()
        .expect("reference chose an instance");
    let mut eligible_ids: Vec<i64> = case["eligible"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect();
    let counts: BTreeMap<i64, usize> = [(2_i64, 3_usize), (5, 1), (9, 1)].into_iter().collect();
    let loads: BTreeMap<i64, f64> = [(2, 0.0), (5, 0.5), (9, 0.5)].into_iter().collect();
    let sequence = case["placement_seq"].as_i64().unwrap();
    assert_eq!(
        select_balanced_instance(&eligible_ids, &counts, &loads, sequence),
        Some(chosen)
    );
    eligible_ids.clear();
    assert_eq!(
        select_balanced_instance(&eligible_ids, &counts, &loads, sequence),
        None
    );
}

#[test]
fn resolution_applies_own_parent_and_stale_rules() -> std::io::Result<()> {
    let mut table = SessionAffinityTable::new(8);
    let pool = eligible(&[5]);

    assert_eq!(
        resolve_session_pin(
            None::<&mut SessionAffinityTable>,
            Some("s"),
            None,
            None,
            "prefill",
            Some(&pool)
        )?
        .outcome,
        AffinityOutcome::None
    );
    assert_eq!(
        resolve_session_pin(
            Some(&mut table),
            Some(""),
            None,
            None,
            "prefill",
            Some(&pool)
        )?
        .outcome,
        AffinityOutcome::None
    );
    assert_eq!(
        resolve_session_pin(
            Some(&mut table),
            Some("s"),
            None,
            None,
            "prefill",
            Some(&pool)
        )?
        .outcome,
        AffinityOutcome::Fresh
    );

    table.record("s", 5, "prefill", Some(2), Some(55));
    let hit = resolve_session_pin(
        Some(&mut table),
        Some("s"),
        None,
        Some(2),
        "prefill",
        Some(&pool),
    )?;
    assert_eq!(hit.outcome, AffinityOutcome::Hit);
    assert_eq!(hit.instance_id, Some(5));
    assert_eq!(hit.endpoint_id, Some(55));

    // A newer epoch invalidates the own pin but must not block a parent pin.
    table.record("parent", 5, "prefill", None, None);
    let epoch = resolve_session_pin(
        Some(&mut table),
        Some("s"),
        Some("parent"),
        Some(3),
        "prefill",
        Some(&pool),
    )?;
    assert_eq!(epoch.outcome, AffinityOutcome::Parent);
    assert_eq!(epoch.instance_id, Some(5));
    // The stale own pin was dropped.
    assert!(table.get("s", "prefill").is_none());

    // A pin outside the eligible pool is stale; the parent still wins.
    table.record("s", 9, "prefill", None, None);
    let stale = resolve_session_pin(
        Some(&mut table),
        Some("s"),
        Some("parent"),
        None,
        "prefill",
        Some(&pool),
    )?;
    assert_eq!(stale.outcome, AffinityOutcome::Parent);
    assert!(table.get("s", "prefill").is_none());

    // No usable parent: report the own-drop reason.
    let stale = resolve_session_pin(
        Some(&mut table),
        Some("s2"),
        None,
        None,
        "prefill",
        Some(&pool),
    )?;
    assert_eq!(stale.outcome, AffinityOutcome::Fresh);
    table.record("s2", 9, "prefill", None, None);
    let stale = resolve_session_pin(
        Some(&mut table),
        Some("s2"),
        None,
        None,
        "prefill",
        Some(&pool),
    )?;
    assert_eq!(stale.outcome, AffinityOutcome::Stale);
    assert_eq!(stale.instance_id, None);

    // Role scoping: a decode query never sees the prefill pin.
    assert_eq!(
        resolve_session_pin(
            Some(&mut table),
            Some("s"),
            None,
            None,
            "decode",
            Some(&pool)
        )?
        .outcome,
        AffinityOutcome::Fresh
    );
    Ok(())
}

#[test]
fn table_is_bounded_and_evicts_the_least_recently_used() {
    let mut table = SessionAffinityTable::new(2);
    table.record("a", 1, "prefill", None, None);
    table.record("b", 2, "prefill", None, None);
    assert_eq!(table.len(), 2);
    assert!(table.get("a", "prefill").is_some(), "refresh a recency");
    table.record("c", 3, "prefill", None, None);
    assert_eq!(table.len(), 2);
    assert!(table.get("b", "prefill").is_none(), "b is the LRU entry");
    assert!(table.get("a", "prefill").is_some());
    assert!(table.get("c", "prefill").is_some());

    assert_eq!(table.count_pins_by_instance("prefill").get(&3), Some(&1));
    table.record("d", 3, "decode", None, None);
    assert_eq!(table.drop_all_roles("c"), 1);
    assert_eq!(table.drop_all_roles("c"), 0);
    assert_eq!(table.drop_all_roles(""), 0);
}

#[test]
fn balanced_record_commits_the_selected_instance() {
    let mut table = SessionAffinityTable::new(8);
    let loads = || -> BTreeMap<i64, f64> { BTreeMap::from([(1_i64, 0.0), (2, 0.0)]) };
    let first = table.record_balanced("s1", &[1, 2], "prefill", Some(1), loads, 0, Some(10));
    let second = table.record_balanced("s2", &[1, 2], "prefill", Some(1), loads, 0, None);
    assert_eq!(first, Some(1));
    assert_eq!(
        second,
        Some(2),
        "the second fresh pin spreads to the free instance"
    );
    assert_eq!(table.count_pins_by_instance("prefill").get(&1), Some(&1));
    assert_eq!(table.get("s1", "prefill").unwrap().endpoint_id, Some(10));
    assert_eq!(
        table.record_balanced("", &[1], "prefill", None, loads, 0, None),
        None
    );
}

#[test]
fn env_flags_follow_the_reference_defaults() {
    let _guard = env_lock();
    std::env::remove_var("MOTOR_SESSION_AFFINITY");
    assert!(create_session_affinity_from_env().is_none());

    std::env::set_var("MOTOR_SESSION_AFFINITY", "1");
    std::env::set_var("MOTOR_SESSION_AFFINITY_MAX", "7");
    let table = create_session_affinity_from_env().expect("flag enables the table");
    match table {
        AffinityTable::InProcess(table) => assert_eq!(table.max_entries(), 7),
        AffinityTable::Shared(_) => panic!("shared table not requested"),
    }

    std::env::set_var("MOTOR_SESSION_AFFINITY_MAX", "not-a-number");
    let table = create_session_affinity_from_env().expect("invalid max falls back");
    match table {
        AffinityTable::InProcess(table) => assert_eq!(table.max_entries(), DEFAULT_MAX_ENTRIES),
        AffinityTable::Shared(_) => panic!("shared table not requested"),
    }

    std::env::remove_var("MOTOR_SESSION_AFFINITY_ROUTE");
    assert!(session_affinity_route_enabled());
    std::env::set_var("MOTOR_SESSION_AFFINITY_ROUTE", "FALSE");
    assert!(!session_affinity_route_enabled());
    std::env::set_var("MOTOR_SESSION_AFFINITY_ROUTE", "1");
    assert!(session_affinity_route_enabled());

    std::env::remove_var("MOTOR_SESSION_AFFINITY_PLACEMENT");
    assert_eq!(session_affinity_placement_mode(), PlacementMode::Policy);
    std::env::set_var("MOTOR_SESSION_AFFINITY_PLACEMENT", "Balanced");
    assert_eq!(session_affinity_placement_mode(), PlacementMode::Balanced);
    std::env::set_var("MOTOR_SESSION_AFFINITY_PLACEMENT", "bogus");
    assert_eq!(
        session_affinity_placement_mode(),
        PlacementMode::Policy,
        "an unknown mode must fall back to policy"
    );

    std::env::remove_var("MOTOR_SESSION_AFFINITY");
    std::env::remove_var("MOTOR_SESSION_AFFINITY_MAX");
    std::env::remove_var("MOTOR_SESSION_AFFINITY_ROUTE");
    std::env::remove_var("MOTOR_SESSION_AFFINITY_PLACEMENT");
}

#[test]
fn dual_attach_shared_session_affinity_is_visible_across_attaches() -> std::io::Result<()> {
    // R48-4(d): the shared table must provide stickiness across two independent
    // attaches, not only inside one in-process HashMap.
    let key = format!("r48_dual_attach_{}", std::process::id());
    let path = std::path::Path::new("/dev/shm").join(format!("motor_session_affinity_{key}.bin"));
    std::fs::remove_file(&path).ok();
    let first = SharedSessionAffinityTable::new(16, &key)?;
    let mut second = SharedSessionAffinityTable::new(16, &key)?;

    first.record("session-dual", 7, "prefill", Some(1), Some(70))?;
    let seen = second
        .get("session-dual", "prefill")?
        .expect("second attach observes the first attach's pin");
    assert_eq!(seen, SessionPin::new(7, Some(1), Some(70)));
    let decision = resolve_session_pin(
        Some(&mut second),
        Some("session-dual"),
        None,
        Some(1),
        "prefill",
        Some(&eligible(&[7])),
    )?;
    assert_eq!(decision.outcome, AffinityOutcome::Hit);
    assert_eq!(decision.instance_id, Some(7));
    assert_eq!(decision.endpoint_id, Some(70));

    // The reverse direction is symmetric.
    second.record("session-dual-2", 8, "decode", None, None)?;
    assert!(first.get("session-dual-2", "decode")?.is_some());
    assert_eq!(first.count_pins_by_instance("prefill")?.get(&7), Some(&1));
    std::fs::remove_file(&path).ok();
    Ok(())
}
