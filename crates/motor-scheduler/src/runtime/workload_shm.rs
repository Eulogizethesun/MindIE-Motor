// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Workload-SHM reader/owner over the p5 `mindie-workload-shm` rlib.
//!
//! Ported from `workload_shm/reader.py` and `workload_shm/writer.py`. Both sides
//! go through [`mindie_workload_shm::SharedLedger`], so there is exactly one
//! layout (schema 5, 64-byte header, 32-byte entries); this module never defines
//! offsets of its own.
//!
//! Reader contract (`WorkloadSharedMemoryReader`):
//!
//! * the heartbeat is bumped outside the membership seqlock and is checked
//!   **before** the stable-snapshot loop, so it stays readable while the writer
//!   is mid-snapshot;
//! * a torn snapshot is retried at most `STABLE_SNAPSHOT_READ_ATTEMPTS` times;
//!   the snapshot is accepted only when `schema_version`, `sequence`,
//!   `entry_count` and `instance_version` are unchanged across the read;
//! * only `VALID` slots patch the cache; when a role filter (prefill / decode /
//!   union) is given, slots of other roles are recorded in `entry_meta` but do
//!   not patch the cache.
//!
//! Owner contract (`WorkloadSharedMemoryOwner`): the Mgmt side owns the
//! membership snapshot, the heartbeat and the BLOCKED flags. Tokens and request
//! counters are worker-owned and preserved by the native writer.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mindie_workload_shm::{layout, Header, LoadedEntry, ShmError};
use motor_types::PDRole;

/// Re-exports for worker-side CAS callers (the coordinator inference role)
/// that must not take a direct edge on the SHM rlib.
pub use mindie_workload_shm::layout::{FLAG_BLOCKED, FLAG_VALID};
pub use mindie_workload_shm::{layout as shm_layout, CasOutcome, SharedLedger, SlotKey};

use super::instance_version_seq::{shm_role_to_pdrole, OwnerEntry, SlotAssigner};

/// Reader-side heartbeat stale threshold (`HEARTBEAT_STALE_SEC = 5.0`).
pub const HEARTBEAT_STALE: Duration = Duration::from_secs(5);

/// Stable-snapshot read attempts before giving up for this pass.
pub const STABLE_SNAPSHOT_READ_ATTEMPTS: usize = 3;

/// Default `(instance, endpoint)` table size (`DEFAULT_WORKLOAD_SHM_MAX_ENTRIES`).
pub const DEFAULT_MAX_ENTRIES: u32 = layout::DEFAULT_MAX_ENTRIES;

/// Consumer of the workload values read from SHM.
///
/// The instance/endpoint cache that implements this lives in the service layer;
/// keeping it a trait means this crate never depends on the coordinator cache.
pub trait WorkloadCache {
    /// Patch one endpoint's `active_tokens`.
    ///
    /// The implementation decides what to do with a pair it does not know; the
    /// Python cache silently skips it.
    fn patch_workload_from_shm(
        &mut self,
        instance_id: i32,
        endpoint_id: i32,
        role: PDRole,
        active_tokens: f64,
    );
}

/// Outcome of one reader pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOutcome {
    /// Published `instance_version`, or `None` when no stable snapshot was read.
    pub instance_version: Option<u64>,
    /// Whether the writer's heartbeat looks stale.
    pub heartbeat_stale: bool,
}

impl ReadOutcome {
    /// Nothing was read and the writer is not known to be stale.
    pub const EMPTY: Self = Self {
        instance_version: None,
        heartbeat_stale: false,
    };
}

/// Worker-side reader for one workload-SHM segment.
pub struct WorkloadShmReader {
    name: String,
    ledger: Option<SharedLedger>,
    last_heartbeat_value: u64,
    last_heartbeat_at: Option<Instant>,
    meta: BTreeMap<(i32, i32), LoadedEntry>,
}

impl WorkloadShmReader {
    /// Attach to an existing segment (never unlinks on drop).
    ///
    /// # Errors
    /// Missing segment, foreign magic or foreign schema.
    pub fn attach(name: &str) -> Result<Self, ShmError> {
        let ledger = SharedLedger::attach(name)?;
        Ok(Self {
            name: ledger.name().to_string(),
            ledger: Some(ledger),
            last_heartbeat_value: 0,
            last_heartbeat_at: None,
            meta: BTreeMap::new(),
        })
    }

    /// Public POSIX name of the attached segment.
    #[must_use]
    pub fn shm_name(&self) -> &str {
        &self.name
    }

    /// The last loaded slot for a pair, or `None`.
    #[must_use]
    pub fn entry_meta(&self, instance_id: i32, endpoint_id: i32) -> Option<&LoadedEntry> {
        self.meta.get(&(instance_id, endpoint_id))
    }

    /// Detach without unlinking (the Mgmt owner owns the segment lifetime).
    pub fn detach(&mut self) {
        self.ledger = None;
        self.meta.clear();
    }

    /// Read tokens, validate the snapshot and patch `cache`.
    pub fn read_and_patch_cache(
        &mut self,
        cache: &mut dyn WorkloadCache,
        role: Option<PDRole>,
    ) -> ReadOutcome {
        self.read_and_patch_cache_at(Instant::now(), cache, role)
    }

    /// Same as [`Self::read_and_patch_cache`] with an injected clock.
    ///
    /// The clock only drives the heartbeat-stale decision, which keeps the
    /// 5-second rule testable without sleeping.
    pub fn read_and_patch_cache_at(
        &mut self,
        now: Instant,
        cache: &mut dyn WorkloadCache,
        role: Option<PDRole>,
    ) -> ReadOutcome {
        let Some(header) = self.ledger.as_ref().map(SharedLedger::header) else {
            return ReadOutcome::EMPTY;
        };
        if !is_valid_header(&header) {
            return ReadOutcome::EMPTY;
        }
        let heartbeat_stale = self.update_heartbeat(header.heartbeat, now);

        let mut stable: Option<(Header, Vec<LoadedEntry>)> = None;
        for _ in 0..STABLE_SNAPSHOT_READ_ATTEMPTS {
            let Some(ledger) = self.ledger.as_ref() else {
                return ReadOutcome::EMPTY;
            };
            let header = ledger.header();
            if !is_valid_header(&header) {
                return ReadOutcome {
                    instance_version: None,
                    heartbeat_stale,
                };
            }
            if header.sequence % 2 != 0 {
                continue;
            }
            let entries = self.load_entries(ledger, header.entry_count);
            let after = ledger.header();
            if after.schema_version == layout::SCHEMA_VERSION
                && after.sequence == header.sequence
                && after.sequence % 2 == 0
                && after.entry_count == header.entry_count
                && after.instance_version == header.instance_version
            {
                stable = Some((after, entries));
                break;
            }
        }
        let Some((header, entries)) = stable else {
            return ReadOutcome {
                instance_version: None,
                heartbeat_stale,
            };
        };

        self.patch_entries(cache, &entries, role);
        ReadOutcome {
            instance_version: Some(header.instance_version),
            heartbeat_stale,
        }
    }

    /// Update the heartbeat tracker and return whether the writer is stale.
    fn update_heartbeat(&mut self, heartbeat: u64, now: Instant) -> bool {
        if heartbeat != self.last_heartbeat_value {
            self.last_heartbeat_value = heartbeat;
            self.last_heartbeat_at = Some(now);
        }
        self.last_heartbeat_at
            .is_some_and(|last| now.saturating_duration_since(last) > HEARTBEAT_STALE)
    }

    fn load_entries(&self, ledger: &SharedLedger, entry_count: u32) -> Vec<LoadedEntry> {
        let limit = entry_count.min(ledger.header().max_entries);
        let mut entries = Vec::with_capacity(limit as usize);
        for slot in 0..limit {
            match ledger.entry(slot) {
                Some(entry) => entries.push(entry),
                None => break,
            }
        }
        entries
    }

    fn patch_entries(
        &mut self,
        cache: &mut dyn WorkloadCache,
        entries: &[LoadedEntry],
        role: Option<PDRole>,
    ) {
        let mut meta = BTreeMap::new();
        for entry in entries {
            if entry.flags & layout::FLAG_VALID == 0 {
                continue;
            }
            let pdrole = shm_role_to_pdrole(entry.role);
            let pair = (entry.instance_id, entry.endpoint_id);
            meta.insert(pair, *entry);
            if matches!(role, Some(PDRole::Prefill | PDRole::Decode | PDRole::Union))
                && Some(pdrole) != role
            {
                continue;
            }
            cache.patch_workload_from_shm(pair.0, pair.1, pdrole, entry.active_tokens);
        }
        self.meta = meta;
    }
}

fn is_valid_header(header: &Header) -> bool {
    header.schema_version == layout::SCHEMA_VERSION
}

/// Mgmt-side owner of one workload-SHM segment.
pub struct WorkloadSharedMemoryOwner {
    name: String,
    ledger: Option<SharedLedger>,
    owns_native: bool,
    assigner: SlotAssigner,
}

/// Result of one membership snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotStats {
    /// Published slot count (including holes below the highest used slot).
    pub slots: usize,
    /// Number of live pairs that did not fit in the table.
    pub dropped: usize,
}

impl WorkloadSharedMemoryOwner {
    /// Create (and own) a new segment named `name`.
    ///
    /// # Errors
    /// Creation failure or a segment that cannot be initialised.
    pub fn create(name: &str, max_entries: u32) -> Result<Self, ShmError> {
        let ledger = SharedLedger::create(name, max_entries)?;
        let name = ledger.name().to_string();
        Ok(Self {
            name,
            ledger: Some(ledger),
            owns_native: true,
            assigner: SlotAssigner::new(max_entries),
        })
    }

    /// Adopt an existing ledger handle (used by tests and the service layer).
    #[must_use]
    pub fn from_ledger(ledger: SharedLedger, owns_native: bool) -> Self {
        let header = ledger.header();
        let name = ledger.name().to_string();
        Self {
            name,
            ledger: Some(ledger),
            owns_native,
            assigner: SlotAssigner::new(header.max_entries),
        }
    }

    /// Public POSIX name advertised to readers.
    #[must_use]
    pub fn shm_name(&self) -> &str {
        &self.name
    }

    /// Current published `instance_version` (`0` when the segment is gone).
    #[must_use]
    pub fn instance_version(&self) -> u64 {
        self.ledger
            .as_ref()
            .map_or(0, |ledger| ledger.header().instance_version)
    }

    /// Bump the heartbeat so readers can detect a dead control-plane writer.
    pub fn write_heartbeat(&mut self) {
        if let Some(ledger) = self.ledger.as_mut() {
            ledger.heartbeat();
        }
    }

    /// Set/clear BLOCKED on every VALID slot of `instance_id`; returns slots touched.
    pub fn set_blocked(&mut self, instance_id: i32, blocked: bool) -> u32 {
        self.ledger
            .as_ref()
            .map_or(0, |ledger| ledger.set_blocked(instance_id, blocked))
    }

    /// Publish a full membership snapshot, preserving in-flight tokens.
    ///
    /// # Errors
    /// A failed native write leaves the segment in the writer-in-progress
    /// state; callers must treat it as fatal, never as a partial membership.
    pub fn write_snapshot(&mut self, live: &[OwnerEntry]) -> Result<SnapshotStats, ShmError> {
        let Some(ledger) = self.ledger.as_mut() else {
            return Ok(SnapshotStats {
                slots: 0,
                dropped: live.len(),
            });
        };
        let existing = load_existing_pairs(ledger);
        let plan = self.assigner.plan(live, &existing);
        ledger.snapshot(&plan.entries, true)?;
        Ok(SnapshotStats {
            slots: plan.slot_count(),
            dropped: live.len().saturating_sub(plan.slot_map.len()),
        })
    }

    /// Live per-pair workload `(active_tokens, request_count, total_requests)`.
    #[must_use]
    pub fn read_endpoint_workload(&self) -> BTreeMap<(i32, i32), (f64, u32, u64)> {
        let Some(ledger) = self.ledger.as_ref() else {
            return BTreeMap::new();
        };
        let count = ledger.header().entry_count;
        if count == 0 {
            return BTreeMap::new();
        }
        let mut out = BTreeMap::new();
        for slot in 0..count {
            let Some(entry) = ledger.entry(slot) else {
                break;
            };
            if entry.flags & layout::FLAG_VALID == 0 {
                continue;
            }
            out.insert(
                (entry.instance_id, entry.endpoint_id),
                (
                    entry.active_tokens,
                    entry.request_count,
                    entry.total_requests,
                ),
            );
        }
        out
    }

    /// Borrow the underlying ledger (workers CAS tokens against it).
    #[must_use]
    pub fn ledger(&self) -> Option<&SharedLedger> {
        self.ledger.as_ref()
    }

    /// Current slot map (diagnostics and tests).
    #[must_use]
    pub fn slot_map(&self) -> &BTreeMap<(i32, i32), u32> {
        self.assigner.slot_map()
    }

    /// Release the handle; unlinks only when this owner created the segment.
    pub fn release(mut self) {
        if let Some(ledger) = self.ledger.take() {
            ledger.close(self.owns_native);
        }
    }
}

fn load_existing_pairs(ledger: &SharedLedger) -> BTreeMap<(i32, i32), (u16, u8)> {
    let mut out = BTreeMap::new();
    let count = ledger.header().entry_count;
    for slot in 0..count {
        let Some(entry) = ledger.entry(slot) else {
            break;
        };
        if entry.flags & layout::FLAG_VALID == 0 {
            continue;
        }
        out.insert(
            (entry.instance_id, entry.endpoint_id),
            (entry.generation, entry.flags),
        );
    }
    out
}
