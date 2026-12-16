// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Safe Rust API over the workload shared-memory ledger.
//!
//! This is the rlib surface Rust components (Coordinator scheduler, p12+) consume directly,
//! replacing the ctypes round trip. It is a thin typed layer over the same `Segment`
//! implementation that backs the frozen C ABI, so both paths share one layout and one set of
//! CAS rules. Nothing here is `unsafe` for the caller: create/attach return `Result`, and the
//! CAS entry points return a typed [`CasOutcome`] instead of a raw status integer.
//!
//! Contract (frozen by p5): the on-wire layout is [`crate::layout`] (64B header / 32B entry,
//! magic `WKLD`, schema 5), the C ABI version is [`crate::ABI_VERSION`] (3), and the segment
//! has zero internal crate dependencies.

use std::fmt;
use std::os::raw::c_char;
use std::sync::atomic::Ordering;

use crate::error::{self, ShmStatus};
use crate::layout;
use crate::{LoadedEntry, Segment, ABI_VERSION, SCHEMA_VERSION};

/// Failure of a segment create/attach/snapshot operation, carrying the frozen C ABI code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShmError(pub ShmStatus);

impl ShmError {
    /// Frozen integer status code (see [`crate::error`]).
    pub fn code(self) -> ShmStatus {
        self.0
    }

    /// `true` when the segment belongs to another magic/schema (mixed-version startup).
    pub fn is_schema_mismatch(self) -> bool {
        self.0 == error::SCHEMA_MISMATCH
    }
}

impl fmt::Debug for ShmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ShmError({}: {})", self.0, status_name(self.0))
    }
}

impl fmt::Display for ShmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "workload-shm status {} ({})",
            self.0,
            status_name(self.0)
        )
    }
}

impl std::error::Error for ShmError {}

/// Human-readable name of a frozen status code (mirrors `native.py::_STATUS`).
pub fn status_name(status: ShmStatus) -> &'static str {
    match status {
        error::OK => "Ok",
        error::CHANGED => "Changed",
        error::BLOCKED => "Blocked",
        error::SLOT_INVALID => "SlotInvalid",
        error::SCHEMA_MISMATCH => "SchemaMismatch",
        error::NOT_ATTACHED => "NotAttached",
        error::NO_SPACE => "NoSpace",
        error::SYSCALL => "Syscall",
        error::BAD_ARG => "BadArg",
        _ => "Unknown",
    }
}

/// Header scalar view (64B header; membership seqlock sequence included).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub schema_version: u16,
    pub sequence: i64,
    pub entry_count: u32,
    pub max_entries: u32,
    pub instance_version: u64,
    pub heartbeat: u64,
}

/// One membership entry to publish in a snapshot (Mgmt side).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntrySpec {
    pub instance_id: i32,
    pub endpoint_id: i32,
    pub role: u8,
    pub generation: u16,
    pub flags: u8,
    pub active_tokens: f64,
}

impl EntrySpec {
    /// A live `(instance, endpoint)` entry with the VALID flag set.
    ///
    /// Snapshot semantics guard the worker-owned fields: a pair that stays in the same slot
    /// keeps its in-flight tokens/request counters, a pair that moved slots carries them along,
    /// and only a newly appearing pair seeds `active_tokens`.
    pub fn live(
        instance_id: i32,
        endpoint_id: i32,
        role: u8,
        generation: u16,
        active_tokens: f64,
    ) -> Self {
        EntrySpec {
            instance_id,
            endpoint_id,
            role,
            generation,
            flags: layout::FLAG_VALID,
            active_tokens,
        }
    }
}

/// Worker-side identity of a slot: the `(instance, endpoint)` pair plus the generation the
/// caller observed. A generation mismatch means the slot was re-published under a new pair
/// lifetime (ABA guard) and the caller must re-score instead of CAS-ing a stale slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotKey {
    pub instance_id: i32,
    pub endpoint_id: i32,
    pub generation: u16,
}

impl SlotKey {
    pub fn new(instance_id: i32, endpoint_id: i32, generation: u16) -> Self {
        SlotKey {
            instance_id,
            endpoint_id,
            generation,
        }
    }
}

/// Result of `cas_add` / `cas_sub_floor0`; mirrors the frozen status codes without integers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CasOutcome {
    /// CAS applied; `active_tokens` is the new value.
    Applied { active_tokens: f64 },
    /// The slot moved since `expected` was read; `current` is the value to re-score with.
    Changed { current: f64 },
    /// The slot is circuit-broken (BLOCKED flag); allocation must be refused.
    Blocked { current: f64 },
    /// No slot for the pair, or the caller's generation is stale (ABA).
    SlotInvalid { current: f64 },
    /// Non-finite or negative delta; nothing was written.
    BadArgument,
}

/// Owned handle over one mapped workload-SHM segment.
///
/// Membership writes (`snapshot`, `heartbeat`) need `&mut self` because they advance cached
/// header scalars; CAS/read operations take `&self` and are safe to call concurrently from
/// multiple threads (the underlying slots are atomics).
pub struct SharedLedger {
    seg: Segment,
    unlink_on_drop: bool,
}

// SAFETY: every mutable field in `Segment` is either published through atomics or only
// mutated behind `&mut self`. Read/CAS operations (`cas_add`, `cas_sub_floor0`, `entries`,
// `find_slot`, `set_blocked`) take `&self` and only touch atomics in the mapped region, so
// sharing the handle across threads observes the same memory ordering the Python workers
// rely on. Ownership operations that unlink the segment still take `&mut self`/`self`.
unsafe impl Send for SharedLedger {}
unsafe impl Sync for SharedLedger {}

impl SharedLedger {
    /// Create (and own) a new segment. An orphan left by a crashed owner is replaced.
    ///
    /// `name` is a POSIX SHM name (a leading `/` is added when absent).
    pub fn create(name: &str, max_entries: u32) -> Result<Self, ShmError> {
        match crate::create_segment_impl(name, max_entries) {
            Ok(seg) => Ok(SharedLedger {
                seg,
                unlink_on_drop: true,
            }),
            Err(status) => Err(ShmError(status)),
        }
    }

    /// Attach to an existing segment. Foreign magic/schema is rejected with
    /// [`ShmError::is_schema_mismatch`] (mixed-version startup must fail loudly).
    pub fn attach(name: &str) -> Result<Self, ShmError> {
        match crate::attach_segment_impl(name) {
            Ok(seg) => Ok(SharedLedger {
                seg,
                unlink_on_drop: false,
            }),
            Err(status) => Err(ShmError(status)),
        }
    }

    /// POSIX name including the leading `/`.
    pub fn name(&self) -> &str {
        std::str::from_utf8(&self.seg.name)
            .unwrap_or("")
            .trim_end_matches('\0')
    }

    /// `true` when this handle created the segment (and therefore owns unlink).
    pub fn is_creator(&self) -> bool {
        self.seg.created
    }

    /// Frozen schema version carried by this segment (5 for this build).
    pub fn schema_version(&self) -> u16 {
        self.seg.schema
    }

    /// Frozen C ABI version implemented by this build (3).
    pub fn abi_version(&self) -> u32 {
        ABI_VERSION
    }

    /// Snapshot of the header scalars. `sequence` odd means a membership write is in progress.
    pub fn header(&self) -> Header {
        Header {
            schema_version: unsafe {
                self.seg
                    .atomic_u32(layout::OFF_SCHEMA)
                    .load(Ordering::Acquire)
                    & 0xFFFF
            } as u16,
            sequence: unsafe {
                self.seg
                    .atomic_i64(layout::OFF_SEQUENCE)
                    .load(Ordering::Acquire)
            },
            entry_count: unsafe {
                self.seg
                    .atomic_u32(layout::OFF_ENTRY_COUNT)
                    .load(Ordering::Acquire)
            },
            max_entries: self.seg.max_entries,
            instance_version: unsafe {
                self.seg
                    .atomic_u64(layout::OFF_INSTANCE_VERSION)
                    .load(Ordering::Acquire)
            },
            heartbeat: unsafe {
                self.seg
                    .atomic_u64(layout::OFF_HEARTBEAT)
                    .load(Ordering::Acquire)
            },
        }
    }

    /// Bump the heartbeat counter (~1/s) so readers can detect a dead writer.
    pub fn heartbeat(&mut self) {
        self.seg.heartbeat();
    }

    /// Publish a membership snapshot: begin (odd seqlock) → write entries → commit (even).
    ///
    /// `entries[i]` is written to slot `i`; slots beyond `entries.len()` keep their old bytes
    /// but are excluded by `entry_count`. In-flight token/request counters of live pairs are
    /// preserved (see [`EntrySpec::live`]); a pair that moved slots carries them along.
    pub fn snapshot(
        &mut self,
        entries: &[EntrySpec],
        bump_instance_version: bool,
    ) -> Result<(), ShmError> {
        self.seg.snapshot_begin();
        for (slot, entry) in entries.iter().enumerate() {
            let status = self.seg.write_entry_v4(
                slot as u32,
                entry.instance_id,
                entry.endpoint_id,
                entry.role,
                entry.generation,
                entry.flags,
                entry.active_tokens,
            );
            if status != error::OK {
                // Leave the segment in the writer-in-progress state and report; the caller
                // must treat a failed snapshot as fatal (never publish a partial membership).
                return Err(ShmError(status));
            }
        }
        self.seg
            .snapshot_commit(entries.len() as u32, bump_instance_version);
        Ok(())
    }

    /// CAS-add `delta` iff the slot still holds `expected` and is not BLOCKED.
    ///
    /// A successful allocation bumps the slot's in-flight `request_count` and the cumulative
    /// `total_requests` (the `stat="total_cnt"` metric source); neither is touched on failure.
    pub fn cas_add(&self, key: SlotKey, expected: f64, delta: f64) -> CasOutcome {
        let (status, bits) = self.seg.cas_add(
            crate::SLOT_HINT_NONE,
            key.instance_id,
            key.endpoint_id,
            key.generation,
            expected,
            delta,
        );
        cas_outcome(status, bits)
    }

    /// CAS-add for callers that already know the slot index (O(1), no linear scan).
    pub fn cas_add_at_slot(
        &self,
        slot: u32,
        key: SlotKey,
        expected: f64,
        delta: f64,
    ) -> CasOutcome {
        let (status, bits) = self.seg.cas_add(
            slot,
            key.instance_id,
            key.endpoint_id,
            key.generation,
            expected,
            delta,
        );
        cas_outcome(status, bits)
    }

    /// CAS-subtract `delta` flooring at 0 (release path). No `expected`: a slot value that
    /// moved since allocate is normal. A successful release decrements `request_count` but
    /// never `total_requests`.
    pub fn cas_sub_floor0(&self, key: SlotKey, delta: f64) -> CasOutcome {
        let (status, bits) = self.seg.cas_sub_floor0(
            crate::SLOT_HINT_NONE,
            key.instance_id,
            key.endpoint_id,
            key.generation,
            delta,
        );
        cas_outcome(status, bits)
    }

    /// Set/clear the BLOCKED flag on every VALID slot of `instance_id`. Returns slots touched.
    pub fn set_blocked(&self, instance_id: i32, blocked: bool) -> u32 {
        self.seg.set_blocked(instance_id, blocked)
    }

    /// Slot index of a live `(instance, endpoint)` pair within the current membership.
    pub fn find_slot(&self, instance_id: i32, endpoint_id: i32) -> Option<u32> {
        self.seg.find_slot(instance_id, endpoint_id)
    }

    /// Copy all currently published slots in one pass (one atomic load per field).
    pub fn entries(&self) -> Vec<LoadedEntry> {
        let count = self.seg.current_entry_count().min(self.seg.max_entries) as usize;
        let mut out = vec![empty_entry(); count];
        let written = self.seg.load_entries_into(&mut out);
        out.truncate(written as usize);
        out
    }

    /// Read one slot by index, or `None` when `slot >= max_entries`.
    pub fn entry(&self, slot: u32) -> Option<LoadedEntry> {
        if slot >= self.seg.max_entries {
            return None;
        }
        let mut out = [empty_entry(); 1];
        let seg = &self.seg;
        unsafe {
            out[0] = LoadedEntry {
                instance_id: seg.v4_read_i32(slot, layout::ENTRY_V4_OFF_INSTANCE_ID),
                endpoint_id: seg.v4_read_i32(slot, layout::ENTRY_V4_OFF_ENDPOINT_ID),
                role: seg.v4_role(slot),
                flags: seg.v4_flags(slot).load(Ordering::Acquire),
                generation: seg.v4_generation(slot),
                request_count: seg.v4_request_count(slot).load(Ordering::Acquire),
                active_tokens: f64::from_bits(seg.v4_tokens(slot).load(Ordering::Acquire)),
                total_requests: seg.v4_total_requests(slot).load(Ordering::Acquire),
            };
        }
        Some(out[0])
    }

    /// Close the handle; `unlink` removes the SHM object when this handle is the creator.
    /// Dropping without `close` unlinks only for creators (matching `native.py`).
    pub fn close(mut self, unlink: bool) {
        self.unlink_on_drop = unlink && self.seg.created;
        drop(self);
    }
}

impl Drop for SharedLedger {
    fn drop(&mut self) {
        if self.seg.created && self.unlink_on_drop {
            let ptr = self.seg.name.as_ptr() as *const c_char;
            if !ptr.is_null() {
                unsafe { libc::shm_unlink(ptr) };
            }
        }
    }
}

impl fmt::Debug for SharedLedger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedLedger")
            .field("name", &self.name())
            .field("creator", &self.seg.created)
            .field("schema_version", &self.seg.schema)
            .field("max_entries", &self.seg.max_entries)
            .finish()
    }
}

/// Frozen constants exposed for gate assertions (layout freeze / ABI freeze).
pub const FROZEN_SCHEMA_VERSION: u16 = SCHEMA_VERSION;
pub const FROZEN_ABI_VERSION: u32 = ABI_VERSION;

fn cas_outcome(status: ShmStatus, bits: u64) -> CasOutcome {
    let value = f64::from_bits(bits);
    match status {
        error::OK => CasOutcome::Applied {
            active_tokens: value,
        },
        error::CHANGED => CasOutcome::Changed { current: value },
        error::BLOCKED => CasOutcome::Blocked { current: value },
        error::SLOT_INVALID => CasOutcome::SlotInvalid { current: value },
        _ => CasOutcome::BadArgument,
    }
}

fn empty_entry() -> LoadedEntry {
    LoadedEntry {
        instance_id: 0,
        endpoint_id: 0,
        role: 0,
        flags: 0,
        generation: 0,
        request_count: 0,
        active_tokens: 0.0,
        total_requests: 0,
    }
}
