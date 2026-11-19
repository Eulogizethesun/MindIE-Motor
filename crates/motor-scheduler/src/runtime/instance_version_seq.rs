// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Membership slot assignment and the `instance_version` publish predicate.
//!
//! Ported from `workload_shm/writer.py` (`_collect_entries_and_slot_map`,
//! `_lowest_free_slot`, `write_snapshot`) and the version handling in
//! `scheduler_client.py` (`_on_instance_change_notify`,
//! `_try_apply_instance_delta`).
//!
//! Rules that the frozen Python reference makes observable:
//!
//! * a live pair keeps its slot for as long as it stays live;
//! * a new pair takes the **lowest free** slot; when the table is full the pair
//!   is skipped (truncated), never assigned a slot past `max_entries`;
//! * a pair seen for the first time gets generation `0`; a pair re-added after
//!   leaving bumps its generation (ABA guard);
//! * holes below the highest used slot are published as invalid placeholder
//!   entries (`flags = 0`), so readers skip them;
//! * `snapshot` bumps `instance_version` once per published membership.

use std::collections::{BTreeMap, BTreeSet};

use mindie_workload_shm::{layout, EntrySpec};
use motor_types::PDRole;

/// One live `(instance, endpoint)` candidate for a membership snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OwnerEntry {
    pub instance_id: i32,
    pub endpoint_id: i32,
    pub role: PDRole,
    pub active_tokens: f64,
}

impl OwnerEntry {
    /// Build one live entry.
    #[must_use]
    pub const fn new(instance_id: i32, endpoint_id: i32, role: PDRole, active_tokens: f64) -> Self {
        Self {
            instance_id,
            endpoint_id,
            role,
            active_tokens,
        }
    }
}

/// Map a `PDRole` to the workload-SHM layout role byte.
///
/// `union` maps to `hybrid` (2), matching `_pdrole_to_shm_role`.
#[must_use]
pub const fn pdrole_to_shm_role(role: PDRole) -> u8 {
    match role {
        PDRole::Encode => layout::ROLE_ENCODE,
        PDRole::Prefill => layout::ROLE_PREFILL,
        PDRole::Decode => layout::ROLE_DECODE,
        PDRole::Union => layout::ROLE_HYBRID,
    }
}

/// Map a workload-SHM layout role byte to `PDRole` (`_shm_role_to_pdrole`).
///
/// Unknown bytes fall back to `union`, exactly like the Python helper.
#[must_use]
pub const fn shm_role_to_pdrole(role: u8) -> PDRole {
    match role {
        layout::ROLE_ENCODE => PDRole::Encode,
        layout::ROLE_PREFILL => PDRole::Prefill,
        layout::ROLE_DECODE => PDRole::Decode,
        _ => PDRole::Union,
    }
}

/// Result of one slot-assignment pass.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotPlan {
    /// Entries to publish, indexed by slot. Holes carry `flags = 0`.
    pub entries: Vec<EntrySpec>,
    /// New `(instance, endpoint) -> slot` map.
    pub slot_map: BTreeMap<(i32, i32), u32>,
    /// Whether any live pair was dropped because the table was full.
    pub truncated: bool,
}

impl SnapshotPlan {
    /// Highest published slot count (`max(used slot) + 1`).
    #[must_use]
    pub fn slot_count(&self) -> usize {
        self.entries.len()
    }
}

fn placeholder_entry() -> EntrySpec {
    // Python: `[(0, 0, 0, 0, 0, 0.0)] * n` — an invalid slot (flags = 0).
    EntrySpec {
        instance_id: 0,
        endpoint_id: 0,
        role: 0,
        generation: 0,
        flags: 0,
        active_tokens: 0.0,
    }
}

fn lowest_free_slot(used: &BTreeSet<u32>, max_entries: u32) -> Option<u32> {
    let mut slot: u32 = 0;
    while used.contains(&slot) {
        slot += 1;
    }
    if slot >= max_entries {
        None
    } else {
        Some(slot)
    }
}

/// Stateful slot assigner; lives for the lifetime of one SHM owner.
#[derive(Debug, Clone)]
pub struct SlotAssigner {
    max_entries: u32,
    slot_map: BTreeMap<(i32, i32), u32>,
    generation: BTreeMap<(i32, i32), u16>,
}

impl SlotAssigner {
    /// New assigner for a table of `max_entries` slots.
    #[must_use]
    pub fn new(max_entries: u32) -> Self {
        Self {
            max_entries,
            slot_map: BTreeMap::new(),
            generation: BTreeMap::new(),
        }
    }

    /// Current `(instance, endpoint) -> slot` map.
    #[must_use]
    pub fn slot_map(&self) -> &BTreeMap<(i32, i32), u32> {
        &self.slot_map
    }

    /// Generation of a pair, if it has ever been published.
    #[must_use]
    pub fn generation(&self, pair: (i32, i32)) -> Option<u16> {
        self.generation.get(&pair).copied()
    }

    /// Assign slots for `live`, reusing the current map and `existing` slots.
    ///
    /// `existing` is the current on-SHM membership: for each live pair it
    /// carries the published `(generation, flags)`. The Python writer preserves
    /// both for a pair that already exists (the native writer preserves the
    /// worker-owned token counter in place).
    pub fn plan(
        &mut self,
        live: &[OwnerEntry],
        existing: &BTreeMap<(i32, i32), (u16, u8)>,
    ) -> SnapshotPlan {
        let mut truncated = false;
        let mut collected: Vec<OwnerEntry> = Vec::new();
        for entry in live {
            if collected.len() >= self.max_entries as usize {
                truncated = true;
                break;
            }
            collected.push(*entry);
        }

        // Insertion-ordered dedup: the first appearance of a pair wins, like the
        // Python dict built from the InstanceManager pools.
        let mut order: Vec<(i32, i32)> = Vec::new();
        let mut by_pair: BTreeMap<(i32, i32), OwnerEntry> = BTreeMap::new();
        for entry in &collected {
            let pair = (entry.instance_id, entry.endpoint_id);
            if by_pair.insert(pair, *entry).is_none() {
                order.push(pair);
            }
        }

        let mut used: BTreeSet<u32> = BTreeSet::new();
        let mut assignments: BTreeMap<(i32, i32), u32> = BTreeMap::new();
        for (pair, slot) in &self.slot_map {
            if by_pair.contains_key(pair) {
                assignments.insert(*pair, *slot);
                used.insert(*slot);
            }
        }
        for pair in &order {
            if assignments.contains_key(pair) {
                continue;
            }
            match lowest_free_slot(&used, self.max_entries) {
                Some(slot) => {
                    used.insert(slot);
                    assignments.insert(*pair, slot);
                }
                None => truncated = true,
            }
        }

        let slot_count = used.iter().next_back().map_or(0, |slot| *slot as usize + 1);
        let mut entries = vec![placeholder_entry(); slot_count];
        for (pair, slot) in &assignments {
            let entry = by_pair
                .get(pair)
                .expect("assigned pairs are a subset of the live set");
            let role = pdrole_to_shm_role(entry.role);
            match existing.get(pair) {
                Some((generation, flags)) => {
                    self.generation.insert(*pair, *generation);
                    entries[*slot as usize] = EntrySpec {
                        instance_id: pair.0,
                        endpoint_id: pair.1,
                        role,
                        generation: *generation,
                        flags: *flags | layout::FLAG_VALID,
                        // Worker-owned tokens are preserved by the native writer.
                        active_tokens: 0.0,
                    };
                }
                None => {
                    let generation = self
                        .generation
                        .get(pair)
                        .copied()
                        .map_or(0, |previous| previous.wrapping_add(1));
                    self.generation.insert(*pair, generation);
                    entries[*slot as usize] = EntrySpec {
                        instance_id: pair.0,
                        endpoint_id: pair.1,
                        role,
                        generation,
                        flags: layout::FLAG_VALID,
                        active_tokens: entry.active_tokens,
                    };
                }
            }
        }

        self.slot_map = assignments.clone();
        SnapshotPlan {
            entries,
            slot_map: assignments,
            truncated,
        }
    }
}

/// `instance_version` handling for the SUB side.
///
/// * a notification whose version equals the last applied version is ignored
///   (`_on_instance_change_notify`);
/// * an ADD/DEL delta is only applied when its version is exactly
///   `last + 1`; a gap or a missing version forces a full pull
///   (`_try_apply_instance_delta`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstanceVersionSeq {
    last: Option<u64>,
}

impl InstanceVersionSeq {
    /// Fresh sequence (nothing applied yet).
    #[must_use]
    pub const fn new() -> Self {
        Self { last: None }
    }

    /// Last applied version.
    #[must_use]
    pub const fn last(&self) -> Option<u64> {
        self.last
    }

    /// Record an applied version (full pull or accepted delta).
    pub fn record(&mut self, version: u64) {
        self.last = Some(version);
    }

    /// Whether a notification should trigger a refresh at all.
    #[must_use]
    pub fn should_refresh(&self, version: Option<u64>) -> bool {
        match (version, self.last) {
            (Some(incoming), Some(applied)) => incoming != applied,
            _ => true,
        }
    }

    /// Whether an incremental ADD/DEL delta is contiguous and can be applied.
    #[must_use]
    pub fn can_apply_delta(&self, version: Option<u64>, has_delta: bool) -> bool {
        if !has_delta {
            return false;
        }
        match (version, self.last) {
            (Some(incoming), Some(applied)) => incoming == applied + 1,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn existing(pairs: &[(i32, i32, u16, u8)]) -> BTreeMap<(i32, i32), (u16, u8)> {
        pairs
            .iter()
            .map(|(iid, eid, generation, flags)| ((*iid, *eid), (*generation, *flags)))
            .collect()
    }

    #[test]
    fn role_bytes_match_the_frozen_layout() {
        assert_eq!(pdrole_to_shm_role(PDRole::Prefill), 0);
        assert_eq!(pdrole_to_shm_role(PDRole::Decode), 1);
        assert_eq!(pdrole_to_shm_role(PDRole::Union), 2);
        assert_eq!(pdrole_to_shm_role(PDRole::Encode), 3);
        for role in [
            PDRole::Prefill,
            PDRole::Decode,
            PDRole::Union,
            PDRole::Encode,
        ] {
            assert_eq!(shm_role_to_pdrole(pdrole_to_shm_role(role)), role);
        }
        assert_eq!(shm_role_to_pdrole(9), PDRole::Union);
    }

    #[test]
    fn live_pairs_keep_their_slots_and_generation() {
        let mut assigner = SlotAssigner::new(8);
        let first = assigner.plan(
            &[
                OwnerEntry::new(1, 10, PDRole::Prefill, 4.0),
                OwnerEntry::new(2, 20, PDRole::Decode, 5.0),
            ],
            &BTreeMap::new(),
        );
        assert_eq!(first.slot_map[&(1, 10)], 0);
        assert_eq!(first.slot_map[&(2, 20)], 1);
        assert!(first
            .entries
            .iter()
            .all(|entry| entry.flags == layout::FLAG_VALID));
        assert_eq!(first.entries[0].active_tokens, 4.0);

        // Second snapshot with the same pairs: same slots, tokens preserved in
        // place (seeded only for a new pair), generation unchanged.
        let second = assigner.plan(
            &[
                OwnerEntry::new(1, 10, PDRole::Prefill, 999.0),
                OwnerEntry::new(2, 20, PDRole::Decode, 5.0),
            ],
            &existing(&[
                (1, 10, 0, layout::FLAG_VALID),
                (2, 20, 0, layout::FLAG_VALID),
            ]),
        );
        assert_eq!(second.slot_map, first.slot_map);
        assert_eq!(second.entries[0].generation, 0);
        assert_eq!(second.entries[0].active_tokens, 0.0);
    }

    #[test]
    fn removed_pair_frees_its_slot_for_the_lowest_new_pair() {
        let mut assigner = SlotAssigner::new(8);
        assigner.plan(
            &[
                OwnerEntry::new(1, 10, PDRole::Prefill, 1.0),
                OwnerEntry::new(2, 20, PDRole::Prefill, 1.0),
            ],
            &BTreeMap::new(),
        );
        let plan = assigner.plan(
            &[
                OwnerEntry::new(2, 20, PDRole::Prefill, 1.0),
                OwnerEntry::new(3, 30, PDRole::Prefill, 1.0),
            ],
            &existing(&[
                (1, 10, 0, layout::FLAG_VALID),
                (2, 20, 0, layout::FLAG_VALID),
            ]),
        );
        assert_eq!(plan.slot_map[&(3, 30)], 0);
        assert_eq!(plan.slot_map[&(2, 20)], 1);
        assert_eq!(plan.slot_count(), 2);
    }

    #[test]
    fn re_added_pair_bumps_generation() {
        let mut assigner = SlotAssigner::new(4);
        assigner.plan(
            &[OwnerEntry::new(1, 10, PDRole::Prefill, 0.0)],
            &BTreeMap::new(),
        );
        // Leave the membership.
        assigner.plan(&[], &BTreeMap::new());
        let plan = assigner.plan(
            &[OwnerEntry::new(1, 10, PDRole::Prefill, 0.0)],
            &BTreeMap::new(),
        );
        assert_eq!(plan.entries[0].generation, 1);
        assert_eq!(assigner.generation((1, 10)), Some(1));
    }

    #[test]
    fn full_table_truncates_instead_of_overflowing() {
        let mut assigner = SlotAssigner::new(2);
        let plan = assigner.plan(
            &[
                OwnerEntry::new(1, 10, PDRole::Prefill, 0.0),
                OwnerEntry::new(2, 20, PDRole::Prefill, 0.0),
                OwnerEntry::new(3, 30, PDRole::Prefill, 0.0),
            ],
            &BTreeMap::new(),
        );
        assert!(plan.truncated);
        assert_eq!(plan.slot_map.len(), 2);
        assert_eq!(plan.slot_count(), 2);
    }

    #[test]
    fn hole_below_the_highest_slot_is_published_invalid() {
        let mut assigner = SlotAssigner::new(4);
        assigner.plan(
            &[
                OwnerEntry::new(1, 10, PDRole::Prefill, 1.0),
                OwnerEntry::new(2, 20, PDRole::Prefill, 1.0),
            ],
            &BTreeMap::new(),
        );
        // Pair (1,10) leaves while (2,20) keeps slot 1: slot 0 becomes a hole.
        let plan = assigner.plan(
            &[OwnerEntry::new(2, 20, PDRole::Prefill, 1.0)],
            &existing(&[
                (1, 10, 0, layout::FLAG_VALID),
                (2, 20, 0, layout::FLAG_VALID),
            ]),
        );
        assert_eq!(plan.slot_count(), 2);
        assert_eq!(plan.entries[0], placeholder_entry());
        assert_eq!(plan.entries[1].instance_id, 2);
    }

    #[test]
    fn version_predicates_match_the_python_reference() {
        let mut seq = InstanceVersionSeq::new();
        assert!(seq.should_refresh(Some(1))); // no applied version yet
        assert!(!seq.can_apply_delta(Some(1), true)); // needs a baseline
        seq.record(1);
        assert!(!seq.should_refresh(Some(1))); // same version: ignored
        assert!(seq.should_refresh(Some(2)));
        assert!(seq.can_apply_delta(Some(2), true)); // contiguous
        assert!(!seq.can_apply_delta(Some(3), true)); // gap
        assert!(!seq.can_apply_delta(None, true)); // no version
        assert!(!seq.can_apply_delta(Some(2), false)); // no delta
    }
}
