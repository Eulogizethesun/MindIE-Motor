// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 1: workload-SHM reader/owner use the p5 rlib and a single layout.
//!
//! POSIX shared memory is Linux-only; the suite is skipped on other platforms.

#![cfg(unix)]

use std::time::{Duration, Instant};

use mindie_workload_shm::{layout, CasOutcome, SharedLedger, SlotKey};
use motor_scheduler::runtime::instance_version_seq::OwnerEntry;
use motor_scheduler::runtime::workload_shm::{
    SnapshotStats, WorkloadCache, WorkloadSharedMemoryOwner, WorkloadShmReader, HEARTBEAT_STALE,
};
use motor_types::PDRole;

#[derive(Default)]
struct RecordingCache {
    patches: Vec<(i32, i32, PDRole, f64)>,
}

impl WorkloadCache for RecordingCache {
    fn patch_workload_from_shm(
        &mut self,
        instance_id: i32,
        endpoint_id: i32,
        role: PDRole,
        active_tokens: f64,
    ) {
        self.patches
            .push((instance_id, endpoint_id, role, active_tokens));
    }
}

fn unique_name(tag: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("/motor_p12_{}_{}_{}", tag, std::process::id(), counter)
}

fn live_entries() -> Vec<OwnerEntry> {
    vec![
        OwnerEntry::new(1, 11, PDRole::Prefill, 12.5),
        OwnerEntry::new(2, 22, PDRole::Decode, 3.0),
    ]
}

#[test]
fn owner_and_reader_share_the_frozen_layout() {
    let name = unique_name("layout");
    let mut owner = WorkloadSharedMemoryOwner::create(&name, 8).expect("create owner");
    assert_eq!(
        owner.write_snapshot(&live_entries()).expect("snapshot"),
        SnapshotStats {
            slots: 2,
            dropped: 0
        }
    );
    assert_eq!(owner.instance_version(), 1);
    assert_eq!(layout::HEADER_SIZE, 64);
    assert_eq!(layout::ENTRY_SIZE, 32);
    assert_eq!(layout::SCHEMA_VERSION, 5);
    assert_eq!(layout::MAGIC, 0x574B_4C44);

    let mut reader = WorkloadShmReader::attach(&name).expect("attach reader");
    let mut cache = RecordingCache::default();
    let outcome = reader.read_and_patch_cache(&mut cache, None);
    assert_eq!(outcome.instance_version, Some(1));
    assert!(!outcome.heartbeat_stale);
    assert_eq!(
        cache.patches,
        vec![(1, 11, PDRole::Prefill, 12.5), (2, 22, PDRole::Decode, 3.0),]
    );
    let meta = reader.entry_meta(1, 11).expect("slot meta");
    assert_eq!(meta.role, layout::ROLE_PREFILL);
    assert_eq!(meta.flags & layout::FLAG_VALID, layout::FLAG_VALID);

    // A role filter records meta but only patches matching slots.
    let mut prefill_only = RecordingCache::default();
    let outcome = reader.read_and_patch_cache(&mut prefill_only, Some(PDRole::Prefill));
    assert_eq!(outcome.instance_version, Some(1));
    assert_eq!(prefill_only.patches, vec![(1, 11, PDRole::Prefill, 12.5)]);

    reader.detach();
    let mut detached = RecordingCache::default();
    let outcome = reader.read_and_patch_cache(&mut detached, None);
    assert_eq!(outcome.instance_version, None);
    assert!(detached.patches.is_empty());
    drop(reader);
    owner.release();
}

#[test]
fn snapshot_preserves_worker_owned_tokens_and_blocked_flags() {
    let name = unique_name("tokens");
    let mut owner = WorkloadSharedMemoryOwner::create(&name, 8).expect("create owner");
    owner
        .write_snapshot(&live_entries())
        .expect("first snapshot");

    // Worker side: a second attach CAS-es tokens and request counters.
    let worker = SharedLedger::attach(&name).expect("worker attach");
    let slot = worker.find_slot(1, 11).expect("slot 0");
    assert_eq!(slot, 0);
    let key = SlotKey::new(1, 11, 0);
    assert_eq!(
        worker.cas_add(key, 12.5, 2.5),
        CasOutcome::Applied {
            active_tokens: 15.0
        }
    );
    assert_eq!(
        worker.cas_sub_floor0(key, 5.0),
        CasOutcome::Applied {
            active_tokens: 10.0
        }
    );
    // A stale expected value must be rejected without writing.
    assert_eq!(
        worker.cas_add(key, 12.5, 1.0),
        CasOutcome::Changed { current: 10.0 }
    );

    // Mgmt refreshes the membership with the stale InstanceManager token value;
    // the native writer must keep the worker's 10.0 and the request counters.
    owner
        .write_snapshot(&live_entries())
        .expect("second snapshot");
    assert_eq!(owner.instance_version(), 2);
    let mut reader = WorkloadShmReader::attach(&name).expect("reader attach");
    let mut cache = RecordingCache::default();
    let outcome = reader.read_and_patch_cache(&mut cache, None);
    assert_eq!(outcome.instance_version, Some(2));
    let meta = reader.entry_meta(1, 11).expect("slot meta");
    assert_eq!(meta.active_tokens, 10.0);
    // Allocate then release: the in-flight count returns to 0, the cumulative
    // allocation counter stays at 1 (`total_cnt` metric source).
    assert_eq!(meta.request_count, 0);
    assert_eq!(meta.total_requests, 1);

    // Circuit breaker: BLOCKED refuses allocation, the flag is visible to readers.
    assert_eq!(owner.set_blocked(1, true), 1);
    assert_eq!(
        worker.cas_add(key, 10.0, 1.0),
        CasOutcome::Blocked { current: 10.0 }
    );
    let workload = owner.read_endpoint_workload();
    assert_eq!(workload[&(1, 11)], (10.0, 0, 1));
    let mut refreshed = RecordingCache::default();
    reader.read_and_patch_cache(&mut refreshed, None);
    let flags = reader.entry_meta(1, 11).expect("slot meta").flags;
    assert_eq!(flags & layout::FLAG_BLOCKED, layout::FLAG_BLOCKED);
    assert_eq!(owner.set_blocked(1, false), 1);

    drop(worker);
    drop(reader);
    owner.release();
}

#[test]
fn heartbeat_staleness_uses_the_injected_clock() {
    let name = unique_name("heartbeat");
    let mut owner = WorkloadSharedMemoryOwner::create(&name, 4).expect("create owner");
    owner.write_snapshot(&live_entries()).expect("snapshot");
    let mut reader = WorkloadShmReader::attach(&name).expect("attach reader");
    let mut cache = RecordingCache::default();
    let start = Instant::now();

    // The reference only starts the stale clock once it observes a *change* in
    // the heartbeat (initial value 0 is "never bumped"); a real writer bumps it
    // about once a second, so seed one beat first.
    owner.write_heartbeat();
    assert!(
        !reader
            .read_and_patch_cache_at(start, &mut cache, None)
            .heartbeat_stale
    );
    // No heartbeat for > HEARTBEAT_STALE_SEC: the writer looks dead.
    let stale = reader.read_and_patch_cache_at(
        start + HEARTBEAT_STALE + Duration::from_secs(1),
        &mut cache,
        None,
    );
    assert!(stale.heartbeat_stale);

    owner.write_heartbeat();
    let fresh = reader.read_and_patch_cache_at(
        start + HEARTBEAT_STALE + Duration::from_secs(1),
        &mut cache,
        None,
    );
    assert!(!fresh.heartbeat_stale);

    reader.detach();
    owner.release();
}
