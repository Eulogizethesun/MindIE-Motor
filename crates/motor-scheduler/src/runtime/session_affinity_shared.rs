// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Cross-process session-affinity table backed by POSIX shared memory.
//!
//! Ported from `motor/coordinator/scheduler/runtime/session_affinity_shared.py`
//! (frozen Python reference `bed3374c`). The coordinator dispatches requests to
//! multiple InferenceWorker *processes*, so the in-process table cannot provide
//! stickiness; this table stores the same `(role, session_id) -> pin` mapping in
//! a `/dev/shm` file guarded by an advisory `flock`, and keeps the exact same
//! 144-byte slot layout as the Python implementation so both runtimes can share
//! one table.
//!
//! Slot layout (144 bytes, little-endian, format `<QQ64s16sqqdddq`):
//!
//! | offset | field |
//! |---|---|
//! | 0 | `key_lo` — first half of blake2b-16(session_id + NUL + role) |
//! | 8 | `key_hi` — second half of the same digest |
//! | 16 | session tag (`sha256(session_id)` hex\[..32\], NUL padded, 64 B) |
//! | 80 | role (NUL padded UTF-8, truncated to 16 B) |
//! | 96 | instance id (i64) |
//! | 104 | epoch (i64, -1 when the client sent none) |
//! | 112 | `last_used` (`CLOCK_MONOTONIC` seconds, LRU ordering) |
//! | 120 | `renewed_at` (wall clock seconds, record only) |
//! | 128 | `retention_expires` (wall clock expiry, 0 when none) |
//! | 136 | endpoint id (i64, -1 when not carried) |
//!
//! `key_lo == key_hi == 0` marks an EMPTY slot, the reserved pair `(1, 1)`
//! marks a TOMBSTONE. Tombstones stay in the linear-probe chain so later keys
//! hashing into the same run stay reachable.
//!
//! File layout: `MAGIC(6 bytes) | reserved to 16 | counters[4 roles][64 + 1] u64`
//! followed by the slot array. The per-role overflow counter marks pins whose
//! instance id falls outside the id-indexed counter region; a non-zero overflow
//! forces a full slot scan, mirroring the Python reader.
//!
//! Every operation takes an exclusive `flock` on the backing file, so readers
//! and writers across processes are serialized machine-wide.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use blake2::digest::{Update, VariableOutput};
use blake2::Blake2bVar;
use nix::fcntl::{Flock, FlockArg};
use sha2::{Digest, Sha256};

/// Default table size (`_DEFAULT_MAX_ENTRIES`), also the slot count.
pub const DEFAULT_MAX_ENTRIES: usize = 65536;

/// Directory holding the backing files (`_SHM_DIR`).
pub const SHM_DIR: &str = "/dev/shm";

/// Backing-file name prefix (`_SHM_NAME_PREFIX`).
pub const SHM_NAME_PREFIX: &str = "motor_session_affinity_";

/// Six-byte magic written at offset 0 (`_MAGIC = b"MSAFF7"`).
pub const MAGIC: &[u8; 6] = b"MSAFF7";

/// Header size before the counter region (`_HEADER_SIZE`).
pub const HEADER_SIZE: usize = 16;

/// Id-indexed counters per role (`_COUNTER_INSTANCES`).
pub const COUNTER_INSTANCES: usize = 64;

/// One id counter plus the overflow marker (`_COUNTER_SLOTS`).
pub const COUNTER_SLOTS: usize = COUNTER_INSTANCES + 1;

/// Counter region size (`_COUNTERS_SIZE`).
pub const COUNTERS_SIZE: usize = COUNTER_SLOTS * ROLES.len() * 8;

/// First slot offset (`_SLOT_OFFSET`).
pub const SLOT_OFFSET: usize = HEADER_SIZE + COUNTERS_SIZE;

/// Slot size (`_SLOT_SIZE`).
pub const SLOT_SIZE: usize = 144;

/// Session-tag field size (`_SESSION_BYTES`).
pub const SESSION_BYTES: usize = 64;

/// Role field size (`_ROLE_BYTES`).
pub const ROLE_BYTES: usize = 16;

/// Wire value for "no epoch" (`_EPOCH_NONE`).
pub const EPOCH_NONE: i64 = -1;

/// Maximum linear-probe window (`_PROBE_WINDOW`).
pub const PROBE_WINDOW: usize = 256;

/// Role columns in the counter region (`_ROLES`).
pub const ROLES: [&str; 4] = ["prefill", "decode", "union", "encode"];

const TOMB_LO: u64 = 1;
const TOMB_HI: u64 = 1;

/// A pinned instance for one `(role, session)` pair (`SessionPin`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPin {
    /// Instance that owns the session's KV cache.
    pub instance_id: i64,
    /// Session context version recorded with the pin; `None` when absent.
    pub epoch: Option<i64>,
    /// Endpoint (DP rank) that owns the pin's KV; `None` when not carried.
    pub endpoint_id: Option<i64>,
}

impl SessionPin {
    /// Build a pin with explicit endpoint information.
    #[must_use]
    pub const fn new(instance_id: i64, epoch: Option<i64>, endpoint_id: Option<i64>) -> Self {
        Self {
            instance_id,
            epoch,
            endpoint_id,
        }
    }
}

fn role_index(role: &str) -> Option<usize> {
    ROLES.iter().position(|candidate| *candidate == role)
}

/// 16-byte digest identifying one `(role, session_id)` pair (`_key_digest`).
#[must_use]
pub fn key_digest(session_id: &str, role: &str) -> [u8; 16] {
    let mut hasher = Blake2bVar::new(16).expect("blake2b supports 16-byte digests");
    hasher.update(session_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(role.as_bytes());
    let mut digest = [0_u8; 16];
    hasher
        .finalize_variable(&mut digest)
        .expect("digest buffer matches output size");
    digest
}

/// Fixed-width session tag (`_slot_session`): `sha256(id)` hex\[..32\].
#[must_use]
pub fn slot_session(session_id: &str) -> String {
    let digest = Sha256::digest(session_id.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex.truncate(32);
    hex
}

fn pack_text(value: &str, size: usize) -> Vec<u8> {
    let mut out = vec![0_u8; size];
    let raw = value.as_bytes();
    let copied = raw.len().min(size);
    out[..copied].copy_from_slice(&raw[..copied]);
    out
}

fn unpack_text(raw: &[u8]) -> String {
    let end = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

fn digest_key(digest: &[u8; 16]) -> (u64, u64) {
    let mut lo = [0_u8; 8];
    let mut hi = [0_u8; 8];
    lo.copy_from_slice(&digest[..8]);
    hi.copy_from_slice(&digest[8..]);
    (u64::from_le_bytes(lo), u64::from_le_bytes(hi))
}

fn put_u64(buffer: &mut [u8], offset: usize, value: u64) {
    buffer[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_i64(buffer: &mut [u8], offset: usize, value: i64) {
    buffer[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_f64(buffer: &mut [u8], offset: usize, value: f64) {
    buffer[offset..offset + 8].copy_from_slice(&value.to_bits().to_le_bytes());
}

fn get_u64(buffer: &[u8], offset: usize) -> u64 {
    let mut raw = [0_u8; 8];
    raw.copy_from_slice(&buffer[offset..offset + 8]);
    u64::from_le_bytes(raw)
}

fn get_i64(buffer: &[u8], offset: usize) -> i64 {
    let mut raw = [0_u8; 8];
    raw.copy_from_slice(&buffer[offset..offset + 8]);
    i64::from_le_bytes(raw)
}

fn get_f64(buffer: &[u8], offset: usize) -> f64 {
    let mut raw = [0_u8; 8];
    raw.copy_from_slice(&buffer[offset..offset + 8]);
    f64::from_bits(u64::from_le_bytes(raw))
}

/// Monotonic seconds (`time.monotonic`) comparable across processes.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn monotonic_seconds() -> f64 {
    nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).map_or(0.0, |spec| {
        spec.tv_sec() as f64 + spec.tv_nsec() as f64 / 1_000_000_000.0
    })
}

/// Wall-clock seconds (`time.time`).
#[must_use]
pub fn wall_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

/// One decoded slot.
#[derive(Debug, Clone, PartialEq)]
struct Slot {
    key_lo: u64,
    key_hi: u64,
    session: Vec<u8>,
    role: Vec<u8>,
    instance_id: i64,
    epoch: i64,
    last_used: f64,
    renewed_at: f64,
    retention_expires: f64,
    endpoint_id: i64,
}

impl Slot {
    fn empty() -> Self {
        Self {
            key_lo: 0,
            key_hi: 0,
            session: vec![0; SESSION_BYTES],
            role: vec![0; ROLE_BYTES],
            instance_id: 0,
            epoch: 0,
            last_used: 0.0,
            renewed_at: 0.0,
            retention_expires: 0.0,
            endpoint_id: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.key_lo == 0 && self.key_hi == 0
    }

    fn is_tombstone(&self) -> bool {
        self.key_lo == TOMB_LO && self.key_hi == TOMB_HI
    }

    fn is_live(&self) -> bool {
        !self.is_empty() && !self.is_tombstone()
    }

    fn session_tag(&self) -> String {
        unpack_text(&self.session)
    }

    fn role_text(&self) -> String {
        unpack_text(&self.role)
    }

    fn encode(&self) -> [u8; SLOT_SIZE] {
        let mut buffer = [0_u8; SLOT_SIZE];
        put_u64(&mut buffer, 0, self.key_lo);
        put_u64(&mut buffer, 8, self.key_hi);
        buffer[16..16 + SESSION_BYTES].copy_from_slice(&self.session[..SESSION_BYTES]);
        buffer[80..80 + ROLE_BYTES].copy_from_slice(&self.role[..ROLE_BYTES]);
        put_i64(&mut buffer, 96, self.instance_id);
        put_i64(&mut buffer, 104, self.epoch);
        put_f64(&mut buffer, 112, self.last_used);
        put_f64(&mut buffer, 120, self.renewed_at);
        put_f64(&mut buffer, 128, self.retention_expires);
        put_i64(&mut buffer, 136, self.endpoint_id);
        buffer
    }

    fn decode(raw: &[u8; SLOT_SIZE]) -> Self {
        Self {
            key_lo: get_u64(raw, 0),
            key_hi: get_u64(raw, 8),
            session: raw[16..16 + SESSION_BYTES].to_vec(),
            role: raw[80..80 + ROLE_BYTES].to_vec(),
            instance_id: get_i64(raw, 96),
            epoch: get_i64(raw, 104),
            last_used: get_f64(raw, 112),
            renewed_at: get_f64(raw, 120),
            retention_expires: get_f64(raw, 128),
            endpoint_id: get_i64(raw, 136),
        }
    }
}

/// Bounded `(role, session_id) -> instance` mapping shared machine-wide.
///
/// Drop-in replacement for the in-process table: same public contract, but the
/// state lives in a `/dev/shm` file shared by every process that attaches with
/// the same `shm_key`, and it survives worker restarts.
#[derive(Debug)]
pub struct SharedSessionAffinityTable {
    file: File,
    path: PathBuf,
    slot_count: usize,
    total_size: usize,
}

/// Exclusive advisory lock held for one critical section.
struct FileGuard {
    _lock: Flock<File>,
}

fn lock_exclusive(file: &File) -> io::Result<FileGuard> {
    let cloned = file.try_clone()?;
    let lock = Flock::lock(cloned, FlockArg::LockExclusive)
        .map_err(|(_file, errno)| io::Error::from(errno))?;
    Ok(FileGuard { _lock: lock })
}

impl SharedSessionAffinityTable {
    /// Attach (creating/resetting as needed) the table for `shm_key`.
    ///
    /// # Errors
    ///
    /// Propagates `/dev/shm` open/truncate/read failures.
    pub fn new(max_entries: usize, shm_key: &str) -> io::Result<Self> {
        let max_entries = max_entries.max(1);
        let path = Path::new(SHM_DIR).join(format!("{SHM_NAME_PREFIX}{shm_key}.bin"));
        let total_size = SLOT_OFFSET + max_entries * SLOT_SIZE;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let mut table = Self {
            file,
            path,
            slot_count: max_entries,
            total_size,
        };
        table.init_file()?;
        table.rebuild_counters()?;
        Ok(table)
    }

    /// Backing file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Slot count (`max_entries`).
    #[must_use]
    pub const fn slot_count(&self) -> usize {
        self.slot_count
    }

    fn init_file(&mut self) -> io::Result<()> {
        let _guard = lock_exclusive(&self.file)?;
        let size = self.file.metadata()?.len() as usize;
        let mut magic = [0_u8; 6];
        let magic_matches = if size >= MAGIC.len() {
            self.file.read_exact_at(&mut magic, 0)?;
            magic == *MAGIC
        } else {
            false
        };
        if size != self.total_size || !magic_matches {
            self.file.set_len(self.total_size as u64)?;
            self.file.write_all_at(MAGIC, 0)?;
        }
        Ok(())
    }

    fn counter_offset(&self, role: &str, instance_id: i64) -> Option<usize> {
        let role_idx = role_index(role)?;
        let instance = usize::try_from(instance_id).ok()?;
        if instance >= COUNTER_INSTANCES {
            return None;
        }
        Some(HEADER_SIZE + (role_idx * COUNTER_SLOTS + instance) * 8)
    }

    fn overflow_counter_offset(&self, role: &str) -> Option<usize> {
        let role_idx = role_index(role)?;
        Some(HEADER_SIZE + (role_idx * COUNTER_SLOTS + COUNTER_INSTANCES) * 8)
    }

    fn counter_add(&self, role: &str, instance_id: i64, delta: i64) -> io::Result<()> {
        let offset = self
            .counter_offset(role, instance_id)
            .or_else(|| self.overflow_counter_offset(role));
        let Some(offset) = offset else {
            return Ok(());
        };
        let mut raw = [0_u8; 8];
        self.file.read_exact_at(&mut raw, offset as u64)?;
        let current = u64::from_le_bytes(raw) as i64;
        let next = (current + delta).max(0) as u64;
        self.file.write_all_at(&next.to_le_bytes(), offset as u64)
    }

    fn read_counters_locked(&self, role: &str) -> io::Result<(BTreeMap<i64, usize>, bool)> {
        let Some(role_idx) = role_index(role) else {
            return Ok((BTreeMap::new(), true));
        };
        let base = HEADER_SIZE + role_idx * COUNTER_SLOTS * 8;
        let mut raw = vec![0_u8; COUNTER_SLOTS * 8];
        self.file.read_exact_at(&mut raw, base as u64)?;
        let overflow = get_u64(&raw, COUNTER_INSTANCES * 8);
        if overflow != 0 {
            return Ok((BTreeMap::new(), true));
        }
        let mut counts = BTreeMap::new();
        for instance in 0..COUNTER_INSTANCES {
            let count = get_u64(&raw, instance * 8);
            if count != 0 {
                counts.insert(instance as i64, count as usize);
            }
        }
        Ok((counts, false))
    }

    fn scan_counts_locked(&self, role: &str) -> io::Result<BTreeMap<i64, usize>> {
        let mut counts = BTreeMap::new();
        for slot_index in 0..self.slot_count {
            let slot = self.read_slot(slot_index)?;
            if !slot.is_live() || slot.role_text() != role {
                continue;
            }
            *counts.entry(slot.instance_id).or_insert(0) += 1;
        }
        Ok(counts)
    }

    fn rebuild_counters(&self) -> io::Result<()> {
        let _guard = lock_exclusive(&self.file)?;
        let mut counts: BTreeMap<(String, i64), i64> = BTreeMap::new();
        for slot_index in 0..self.slot_count {
            let slot = self.read_slot(slot_index)?;
            if !slot.is_live() {
                continue;
            }
            *counts
                .entry((slot.role_text(), slot.instance_id))
                .or_insert(0) += 1;
        }
        let zeros = vec![0_u8; COUNTERS_SIZE];
        self.file.write_all_at(&zeros, HEADER_SIZE as u64)?;
        for ((role, instance_id), count) in counts {
            self.counter_add(&role, instance_id, count)?;
        }
        Ok(())
    }

    fn read_raw(&self, slot: usize) -> io::Result<[u8; SLOT_SIZE]> {
        let mut raw = [0_u8; SLOT_SIZE];
        self.file
            .read_exact_at(&mut raw, (SLOT_OFFSET + slot * SLOT_SIZE) as u64)?;
        Ok(raw)
    }

    fn read_slot(&self, slot: usize) -> io::Result<Slot> {
        Ok(Slot::decode(&self.read_raw(slot)?))
    }

    fn write_slot(&self, slot: usize, value: &Slot) -> io::Result<()> {
        self.file
            .write_all_at(&value.encode(), (SLOT_OFFSET + slot * SLOT_SIZE) as u64)
    }

    fn make_tombstone(&self, slot: usize, role: &str, instance_id: i64) -> io::Result<()> {
        self.counter_add(role, instance_id, -1)?;
        self.write_slot(slot, &Slot::empty_with_tombstone())
    }

    fn prepare_slot_overwrite_locked(
        &self,
        slot: usize,
        key_lo: u64,
        key_hi: u64,
        role: &str,
        instance_id: i64,
    ) -> io::Result<f64> {
        let occupant = self.read_slot(slot)?;
        if !occupant.is_live() {
            self.counter_add(role, instance_id, 1)?;
            return Ok(0.0);
        }
        if occupant.key_lo == key_lo && occupant.key_hi == key_hi && occupant.role_text() == role {
            if occupant.instance_id != instance_id {
                self.counter_add(role, occupant.instance_id, -1)?;
                self.counter_add(role, instance_id, 1)?;
            }
            return Ok(occupant.retention_expires);
        }
        self.counter_add(&occupant.role_text(), occupant.instance_id, -1)?;
        self.counter_add(role, instance_id, 1)?;
        Ok(0.0)
    }

    fn find_slot(&self, key_lo: u64, key_hi: u64) -> io::Result<(Option<usize>, Option<usize>)> {
        let start = (key_lo % self.slot_count as u64) as usize;
        let now_wall = wall_seconds();
        let mut oldest_slot: Option<usize> = None;
        let mut oldest_ts = f64::INFINITY;
        let mut oldest_protected_slot: Option<usize> = None;
        let mut oldest_protected_ts = f64::INFINITY;
        let mut first_tombstone: Option<usize> = None;
        for offset in 0..PROBE_WINDOW.min(self.slot_count) {
            let slot_index = (start + offset) % self.slot_count;
            let slot = self.read_slot(slot_index)?;
            if slot.is_tombstone() {
                if first_tombstone.is_none() {
                    first_tombstone = Some(slot_index);
                }
                continue;
            }
            if slot.is_empty() {
                return Ok((None, Some(first_tombstone.unwrap_or(slot_index))));
            }
            if slot.key_lo == key_lo && slot.key_hi == key_hi {
                return Ok((Some(slot_index), None));
            }
            if slot.retention_expires > now_wall {
                if slot.last_used < oldest_protected_ts {
                    oldest_protected_ts = slot.last_used;
                    oldest_protected_slot = Some(slot_index);
                }
            } else if slot.last_used < oldest_ts {
                oldest_ts = slot.last_used;
                oldest_slot = Some(slot_index);
            }
        }
        if first_tombstone.is_some() {
            return Ok((None, first_tombstone));
        }
        Ok((None, oldest_slot.or(oldest_protected_slot)))
    }

    /// Number of live pins.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn len(&self) -> io::Result<usize> {
        let _guard = lock_exclusive(&self.file)?;
        let mut count = 0;
        for slot_index in 0..self.slot_count {
            let slot = self.read_slot(slot_index)?;
            if slot.is_live() {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Whether the table holds no live pin.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Return the pinned entry, refreshing recency on hit.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read/write failures.
    pub fn get(&self, session_id: &str, role: &str) -> io::Result<Option<SessionPin>> {
        if session_id.is_empty() {
            return Ok(None);
        }
        let tag = slot_session(session_id);
        let (key_lo, key_hi) = digest_key(&key_digest(session_id, role));
        let _guard = lock_exclusive(&self.file)?;
        let (found, _) = self.find_slot(key_lo, key_hi)?;
        let Some(slot_index) = found else {
            return Ok(None);
        };
        let mut slot = self.read_slot(slot_index)?;
        if slot.session_tag() != tag || slot.role_text() != role {
            return Ok(None);
        }
        slot.last_used = monotonic_seconds();
        self.write_slot(slot_index, &slot)?;
        Ok(Some(SessionPin {
            instance_id: slot.instance_id,
            epoch: (slot.epoch != EPOCH_NONE).then_some(slot.epoch),
            endpoint_id: (slot.endpoint_id != -1).then_some(slot.endpoint_id),
        }))
    }

    /// Pin `session_id` to `instance_id` for `role` (machine-wide, serialized).
    ///
    /// # Errors
    ///
    /// Propagates backing-file read/write failures.
    pub fn record(
        &self,
        session_id: &str,
        instance_id: i64,
        role: &str,
        epoch: Option<i64>,
        endpoint_id: Option<i64>,
    ) -> io::Result<()> {
        if session_id.is_empty() {
            return Ok(());
        }
        let tag = slot_session(session_id);
        let (key_lo, key_hi) = digest_key(&key_digest(session_id, role));
        let _guard = lock_exclusive(&self.file)?;
        let (found, free) = self.find_slot(key_lo, key_hi)?;
        let Some(slot_index) = found.or(free) else {
            return Ok(());
        };
        let retention =
            self.prepare_slot_overwrite_locked(slot_index, key_lo, key_hi, role, instance_id)?;
        let slot = Slot {
            key_lo,
            key_hi,
            session: pack_text(&tag, SESSION_BYTES),
            role: pack_text(role, ROLE_BYTES),
            instance_id,
            epoch: epoch.unwrap_or(EPOCH_NONE),
            last_used: monotonic_seconds(),
            renewed_at: wall_seconds(),
            retention_expires: retention,
            endpoint_id: endpoint_id.unwrap_or(-1),
        };
        self.write_slot(slot_index, &slot)
    }

    /// Forget the pin for `(role, session_id)`; no-op when absent.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read/write failures.
    pub fn drop_entry(&self, session_id: &str, role: &str) -> io::Result<()> {
        if session_id.is_empty() {
            return Ok(());
        }
        let tag = slot_session(session_id);
        let (key_lo, key_hi) = digest_key(&key_digest(session_id, role));
        let _guard = lock_exclusive(&self.file)?;
        let (found, _) = self.find_slot(key_lo, key_hi)?;
        let Some(slot_index) = found else {
            return Ok(());
        };
        let slot = self.read_slot(slot_index)?;
        if slot.session_tag() == tag && slot.role_text() == role {
            self.make_tombstone(slot_index, role, slot.instance_id)?;
        }
        Ok(())
    }

    /// Forget every role pin for `session_id`; returns the number removed.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read/write failures.
    pub fn drop_all_roles(&self, session_id: &str) -> io::Result<usize> {
        if session_id.is_empty() {
            return Ok(0);
        }
        let tag = slot_session(session_id);
        let _guard = lock_exclusive(&self.file)?;
        let mut dropped = 0;
        for slot_index in 0..self.slot_count {
            let slot = self.read_slot(slot_index)?;
            if !slot.is_live() || slot.session_tag() != tag {
                continue;
            }
            self.make_tombstone(slot_index, &slot.role_text(), slot.instance_id)?;
            dropped += 1;
        }
        Ok(dropped)
    }

    /// Select-and-commit one balanced fresh pin under a single file lock.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read/write failures.
    #[allow(clippy::too_many_arguments)]
    pub fn record_balanced<F>(
        &self,
        session_id: &str,
        candidate_instance_ids: &[i64],
        role: &str,
        epoch: Option<i64>,
        load_fn: F,
        placement_seq: i64,
        endpoint_id: Option<i64>,
    ) -> io::Result<Option<i64>>
    where
        F: FnOnce() -> BTreeMap<i64, f64>,
    {
        if session_id.is_empty() {
            return Ok(None);
        }
        let mut ids: Vec<i64> = candidate_instance_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(None);
        }
        let tag = slot_session(session_id);
        let (key_lo, key_hi) = digest_key(&key_digest(session_id, role));
        let _guard = lock_exclusive(&self.file)?;
        let (mut counts, incomplete) = self.read_counters_locked(role)?;
        if incomplete {
            counts = self.scan_counts_locked(role)?;
        }
        let active_tokens = load_fn();
        let loads: BTreeMap<i64, f64> = ids
            .iter()
            .map(|id| (*id, active_tokens.get(id).copied().unwrap_or(0.0)))
            .collect();
        let Some(chosen) =
            super::session_affinity::select_balanced_instance(&ids, &counts, &loads, placement_seq)
        else {
            return Ok(None);
        };
        let (found, free) = self.find_slot(key_lo, key_hi)?;
        let Some(slot_index) = found.or(free) else {
            return Ok(None);
        };
        let retention =
            self.prepare_slot_overwrite_locked(slot_index, key_lo, key_hi, role, chosen)?;
        let slot = Slot {
            key_lo,
            key_hi,
            session: pack_text(&tag, SESSION_BYTES),
            role: pack_text(role, ROLE_BYTES),
            instance_id: chosen,
            epoch: epoch.unwrap_or(EPOCH_NONE),
            last_used: monotonic_seconds(),
            renewed_at: wall_seconds(),
            retention_expires: retention,
            endpoint_id: endpoint_id.unwrap_or(-1),
        };
        self.write_slot(slot_index, &slot)?;
        Ok(Some(chosen))
    }

    /// Return the slot's `last_used` stamp without refreshing it.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn peek_last_used(&self, session_id: &str, role: &str) -> io::Result<Option<f64>> {
        self.peek_field(session_id, role, |slot| slot.last_used)
    }

    /// Return the slot's `renewed_at` stamp without touching anything.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn peek_renewal(&self, session_id: &str, role: &str) -> io::Result<Option<f64>> {
        self.peek_field(session_id, role, |slot| slot.renewed_at)
    }

    fn peek_field<T>(
        &self,
        session_id: &str,
        role: &str,
        extract: impl Fn(&Slot) -> T,
    ) -> io::Result<Option<T>> {
        if session_id.is_empty() {
            return Ok(None);
        }
        let tag = slot_session(session_id);
        let (key_lo, key_hi) = digest_key(&key_digest(session_id, role));
        let _guard = lock_exclusive(&self.file)?;
        let (found, _) = self.find_slot(key_lo, key_hi)?;
        let Some(slot_index) = found else {
            return Ok(None);
        };
        let slot = self.read_slot(slot_index)?;
        if slot.session_tag() != tag || slot.role_text() != role {
            return Ok(None);
        }
        Ok(Some(extract(&slot)))
    }

    /// Record (max-merge) the wall expiry of a retention promise on the pin.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read/write failures.
    pub fn declare_retention(
        &self,
        session_id: &str,
        role: &str,
        expires_at: f64,
    ) -> io::Result<()> {
        if session_id.is_empty() {
            return Ok(());
        }
        let tag = slot_session(session_id);
        let (key_lo, key_hi) = digest_key(&key_digest(session_id, role));
        let _guard = lock_exclusive(&self.file)?;
        let (found, _) = self.find_slot(key_lo, key_hi)?;
        let Some(slot_index) = found else {
            return Ok(());
        };
        let mut slot = self.read_slot(slot_index)?;
        if slot.session_tag() != tag || slot.role_text() != role {
            return Ok(());
        }
        slot.retention_expires = slot.retention_expires.max(expires_at);
        self.write_slot(slot_index, &slot)
    }

    /// Return the slot's retention promise expiry (`0.0` when absent).
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn peek_retention_expires(&self, session_id: &str, role: &str) -> io::Result<f64> {
        Ok(self
            .peek_field(session_id, role, |slot| slot.retention_expires)?
            .unwrap_or(0.0))
    }

    /// Count pinned sessions per instance for one role pool (machine-wide).
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn count_pins_by_instance(&self, role: &str) -> io::Result<BTreeMap<i64, usize>> {
        let _guard = lock_exclusive(&self.file)?;
        let (counts, incomplete) = self.read_counters_locked(role)?;
        if incomplete {
            return self.scan_counts_locked(role);
        }
        Ok(counts)
    }
}

impl Slot {
    fn empty_with_tombstone() -> Self {
        let mut slot = Self::empty();
        slot.key_lo = TOMB_LO;
        slot.key_hi = TOMB_HI;
        slot.endpoint_id = -1;
        slot
    }
}
