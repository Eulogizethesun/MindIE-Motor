// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 1: slot/generation assignment and the `instance_version` sequence.
//!
//! The "负载不均" failure mode in roadmap §Phase 12 comes from a version
//! sequence that repeats or skips: a repeated version makes workers ignore a
//! real membership change, a skipped one makes the delta path silently stale.
//! These tests pin the predicates and the published `instance_version`.

use std::collections::BTreeMap;

use mindie_workload_shm::layout;
use motor_scheduler::runtime::instance_version_seq::{
    shm_role_to_pdrole, InstanceVersionSeq, OwnerEntry, SlotAssigner,
};
use motor_types::PDRole;

fn existing(pairs: &[(i32, i32, u16)]) -> BTreeMap<(i32, i32), (u16, u8)> {
    pairs
        .iter()
        .map(|(instance, endpoint, generation)| {
            ((*instance, *endpoint), (*generation, layout::FLAG_VALID))
        })
        .collect()
}

#[test]
fn version_predicates_reject_repeats_and_gaps() {
    let mut seq = InstanceVersionSeq::new();
    assert!(
        seq.should_refresh(Some(4)),
        "first notification always refreshes"
    );
    seq.record(4);
    assert!(!seq.should_refresh(Some(4)), "same version is deduped");
    assert!(seq.should_refresh(Some(5)));
    assert!(
        !seq.can_apply_delta(Some(4), true),
        "a delta equal to the applied version is stale"
    );
    assert!(seq.can_apply_delta(Some(5), true), "contiguous version");
    assert!(
        !seq.can_apply_delta(Some(6), true),
        "a skipped version must fall back to a full pull"
    );
    assert!(!seq.can_apply_delta(Some(5), false));
    assert!(!seq.can_apply_delta(None, true));
}

#[test]
fn assigner_reuses_slots_across_snapshots() {
    let mut assigner = SlotAssigner::new(16);
    let first = assigner.plan(
        &[
            OwnerEntry::new(7, 70, PDRole::Prefill, 1.0),
            OwnerEntry::new(8, 80, PDRole::Decode, 2.0),
        ],
        &BTreeMap::new(),
    );
    assert_eq!(first.slot_map[&(7, 70)], 0);
    assert_eq!(first.slot_map[&(8, 80)], 1);

    let second = assigner.plan(
        &[
            OwnerEntry::new(8, 80, PDRole::Decode, 2.0),
            OwnerEntry::new(9, 90, PDRole::Union, 3.0),
        ],
        &existing(&[(7, 70, 0), (8, 80, 0)]),
    );
    // The removed pair's slot 0 is reused by the new pair; the survivor keeps 1.
    assert_eq!(second.slot_map[&(9, 90)], 0);
    assert_eq!(second.slot_map[&(8, 80)], 1);
    assert_eq!(second.entries[0].generation, 0);
    assert_eq!(second.entries[1].generation, 0);

    // Re-adding (7,70) bumps its generation on top of the remembered one.
    let third = assigner.plan(
        &[
            OwnerEntry::new(7, 70, PDRole::Prefill, 1.0),
            OwnerEntry::new(8, 80, PDRole::Decode, 2.0),
            OwnerEntry::new(9, 90, PDRole::Union, 3.0),
        ],
        &existing(&[(8, 80, 0), (9, 90, 0)]),
    );
    let slot = third.slot_map[&(7, 70)];
    assert_eq!(third.entries[slot as usize].generation, 1);
    assert_eq!(third.entries[slot as usize].role, layout::ROLE_PREFILL);
}

#[test]
fn role_byte_mapping_is_stable() {
    assert_eq!(shm_role_to_pdrole(layout::ROLE_PREFILL), PDRole::Prefill);
    assert_eq!(shm_role_to_pdrole(layout::ROLE_DECODE), PDRole::Decode);
    assert_eq!(shm_role_to_pdrole(layout::ROLE_HYBRID), PDRole::Union);
    assert_eq!(shm_role_to_pdrole(layout::ROLE_ENCODE), PDRole::Encode);
}

#[cfg(unix)]
mod shm_owner {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    use motor_scheduler::runtime::workload_shm::{WorkloadSharedMemoryOwner, WorkloadShmReader};

    fn unique_name() -> String {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        format!(
            "/motor_p12_ver_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )
    }

    #[test]
    fn owner_bumps_instance_version_on_every_snapshot_and_tracks_generation() {
        let name = unique_name();
        let mut owner = WorkloadSharedMemoryOwner::create(&name, 8).expect("create owner");
        let live = vec![OwnerEntry::new(1, 10, PDRole::Prefill, 4.0)];

        owner.write_snapshot(&live).expect("snapshot 1");
        assert_eq!(owner.instance_version(), 1);
        owner.write_snapshot(&live).expect("snapshot 2");
        assert_eq!(owner.instance_version(), 2);
        owner.write_snapshot(&[]).expect("snapshot 3 (empty)");
        assert_eq!(owner.instance_version(), 3);
        owner.write_snapshot(&live).expect("snapshot 4 (re-added)");
        assert_eq!(owner.instance_version(), 4);

        let mut reader = WorkloadShmReader::attach(&name).expect("attach reader");
        let mut cache = NoopCache;
        let outcome = reader.read_and_patch_cache(&mut cache, None);
        assert_eq!(outcome.instance_version, Some(4));
        let meta = reader.entry_meta(1, 10).expect("re-added pair");
        assert_eq!(meta.generation, 1, "re-added pair bumps its generation");

        reader.detach();
        owner.release();
    }

    struct NoopCache;

    impl motor_scheduler::runtime::workload_shm::WorkloadCache for NoopCache {
        fn patch_workload_from_shm(&mut self, _: i32, _: i32, _: PDRole, _: f64) {}
    }
}
