// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! KV cache usage cache fed by `MetricsCollector` (ObsServer) via shared memory.
//!
//! Ported from `motor/coordinator/scheduler/runtime/kv_usage.py` (frozen
//! Python reference `bed3374c`).
//!
//! `MetricsCollector` (Obs process) is the single engine-metrics querier: after
//! every collect cycle it extracts each endpoint's `vllm:kv_cache_usage_perc`
//! and publishes the snapshot into a small shared-memory region
//! ([`KvUsageShmWriter`]). `SchedulerServer` attaches the region
//! ([`KvUsageShmReader`]) and reads it **on demand**: every
//! [`KvUsageCache::get_endpoint_kv_cache_usage`] pulls the latest snapshot when
//! the collector published a new one (pure in-memory read, no I/O and no
//! periodic sync thread).
//!
//! Cache key is `(instance_id, endpoint_id)` so load-balance exclusion can act
//! at endpoint granularity. A failed scrape keeps the previous snapshot, a
//! successful scrape with no kv usage data publishes an empty snapshot that
//! clears stale entries, and entries expire after `KV_USAGE_CACHE_TTL_SECONDS`
//! when the publisher stops updating entirely.
//!
//! Shared-memory layout (little-endian):
//!
//! * header 64 B — magic `"KVUS"` (u32), schema v2 (u16), pad (u16), sequence
//!   (i64, seqlock), entry count (u32), max entries (u32), instance version
//!   (u64), 32 pad bytes;
//! * entry 16 B — instance id (i32), endpoint id (i32), kv usage (f64).

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Directory holding the backing files.
pub const SHM_DIR: &str = "/dev/shm";

/// MetricsCollector's parsed endpoint metrics key (`_METRICS_KEY`).
pub const METRICS_KEY: &str = "metrics";

/// Engine metric name carrying per-endpoint kv usage.
pub const KV_USAGE_METRIC_NAME: &str = "vllm:kv_cache_usage_perc";

/// Default shared-memory capacity (`DEFAULT_KV_USAGE_SHM_MAX_ENTRIES`).
pub const DEFAULT_KV_USAGE_SHM_MAX_ENTRIES: usize = 10_240;

/// Entry TTL after the publisher stops refreshing (`_kv_usage_cache_ttl`).
pub const KV_USAGE_CACHE_TTL_SECONDS: f64 = 30.0;

/// Magic `"KVUS"` (`_KV_USAGE_MAGIC`).
pub const KV_USAGE_MAGIC: u32 = 0x4B56_5553;

/// Entry layout version (`_KV_USAGE_SCHEMA_VERSION`).
pub const KV_USAGE_SCHEMA_VERSION: u16 = 2;

/// Header size (`_KV_USAGE_HEADER_SIZE`).
pub const KV_USAGE_HEADER_SIZE: usize = 64;

/// Entry size (`_KV_USAGE_ENTRY_SIZE`).
pub const KV_USAGE_ENTRY_SIZE: usize = 16;

/// Seqlock read attempts (`_SEQLOCK_READ_ATTEMPTS`).
pub const SEQLOCK_READ_ATTEMPTS: usize = 4;

/// One `(instance_id, endpoint_id) -> kv usage` entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KvUsageEntry {
    /// Instance id (`i32` on the wire).
    pub instance_id: i32,
    /// Endpoint id (`i32` on the wire).
    pub endpoint_id: i32,
    /// Usage ratio, clamped to `[0, 1]` by the reader.
    pub usage: f64,
}

impl KvUsageEntry {
    /// Build one entry.
    #[must_use]
    pub const fn new(instance_id: i32, endpoint_id: i32, usage: f64) -> Self {
        Self {
            instance_id,
            endpoint_id,
            usage,
        }
    }

    /// Cache key used by [`KvUsageCache`].
    #[must_use]
    pub const fn key(self) -> (i64, i64) {
        (self.instance_id as i64, self.endpoint_id as i64)
    }
}

/// Total shared memory size in bytes.
#[must_use]
pub const fn kv_usage_shm_total_size(max_entries: usize) -> usize {
    KV_USAGE_HEADER_SIZE + max_entries * KV_USAGE_ENTRY_SIZE
}

fn shm_path(name: &str) -> PathBuf {
    Path::new(SHM_DIR).join(name)
}

fn encode_header(
    sequence: i64,
    entry_count: usize,
    max_entries: usize,
    instance_version: u64,
) -> [u8; KV_USAGE_HEADER_SIZE] {
    let mut header = [0_u8; KV_USAGE_HEADER_SIZE];
    header[0..4].copy_from_slice(&KV_USAGE_MAGIC.to_le_bytes());
    header[4..6].copy_from_slice(&KV_USAGE_SCHEMA_VERSION.to_le_bytes());
    header[8..16].copy_from_slice(&sequence.to_le_bytes());
    header[16..20].copy_from_slice(&(entry_count as u32).to_le_bytes());
    header[20..24].copy_from_slice(&(max_entries as u32).to_le_bytes());
    header[24..32].copy_from_slice(&instance_version.to_le_bytes());
    header
}

struct Header {
    magic: u32,
    schema: u16,
    sequence: i64,
    entry_count: usize,
    max_entries: usize,
}

fn decode_header(raw: &[u8; KV_USAGE_HEADER_SIZE]) -> Header {
    let mut magic = [0_u8; 4];
    let mut schema = [0_u8; 2];
    let mut sequence = [0_u8; 8];
    let mut entry_count = [0_u8; 4];
    let mut max_entries = [0_u8; 4];
    magic.copy_from_slice(&raw[0..4]);
    schema.copy_from_slice(&raw[4..6]);
    sequence.copy_from_slice(&raw[8..16]);
    entry_count.copy_from_slice(&raw[16..20]);
    max_entries.copy_from_slice(&raw[20..24]);
    Header {
        magic: u32::from_le_bytes(magic),
        schema: u16::from_le_bytes(schema),
        sequence: i64::from_le_bytes(sequence),
        entry_count: u32::from_le_bytes(entry_count) as usize,
        max_entries: u32::from_le_bytes(max_entries) as usize,
    }
}

/// Writer for the kv usage snapshot in shared memory.
pub struct KvUsageShmWriter {
    file: File,
    max_entries: usize,
    sequence: i64,
    instance_version: u64,
}

impl KvUsageShmWriter {
    /// Wrap an already-open shared-memory file (the owner is the scheduler side).
    #[must_use]
    pub const fn from_file(file: File, max_entries: usize) -> Self {
        Self {
            file,
            max_entries,
            sequence: 0,
            instance_version: 0,
        }
    }

    /// Open an existing named region read/write (never creates or unlinks it).
    ///
    /// # Errors
    ///
    /// Propagates open failures (including "not found").
    pub fn open(name: &str, max_entries: usize) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(shm_path(name))?;
        Ok(Self::from_file(file, max_entries))
    }

    /// Write the full kv usage snapshot (seqlock: odd sequence while writing).
    ///
    /// # Errors
    ///
    /// Propagates backing-file write failures.
    pub fn write_snapshot(&mut self, entries: &[KvUsageEntry]) -> io::Result<()> {
        let capped = entries.len().min(self.max_entries);
        let entries = &entries[..capped];
        self.sequence += 1; // odd: writer in progress
        self.file.write_all_at(
            &encode_header(
                self.sequence,
                entries.len(),
                self.max_entries,
                self.instance_version,
            ),
            0,
        )?;
        for (slot, entry) in entries.iter().enumerate() {
            let mut raw = [0_u8; KV_USAGE_ENTRY_SIZE];
            raw[0..4].copy_from_slice(&entry.instance_id.to_le_bytes());
            raw[4..8].copy_from_slice(&entry.endpoint_id.to_le_bytes());
            raw[8..16].copy_from_slice(&entry.usage.to_bits().to_le_bytes());
            self.file.write_all_at(
                &raw,
                (KV_USAGE_HEADER_SIZE + slot * KV_USAGE_ENTRY_SIZE) as u64,
            )?;
        }
        self.instance_version = self.instance_version.wrapping_add(1);
        self.sequence += 1; // even: stable snapshot
        self.file.write_all_at(
            &encode_header(
                self.sequence,
                entries.len(),
                self.max_entries,
                self.instance_version,
            ),
            0,
        )
    }
}

/// Reader for the kv usage snapshot in shared memory.
pub struct KvUsageShmReader {
    name: String,
    file: Option<File>,
    last_sequence: Option<i64>,
}

impl KvUsageShmReader {
    /// Build an unattached reader.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            file: None,
            last_sequence: None,
        }
    }

    /// Shared-memory name.
    #[must_use]
    pub fn shm_name(&self) -> &str {
        &self.name
    }

    /// Last stable snapshot sequence read from shared memory.
    #[must_use]
    pub const fn last_sequence(&self) -> Option<i64> {
        self.last_sequence
    }

    /// Attach to the existing shared-memory region.
    ///
    /// # Errors
    ///
    /// Propagates open failures (including "not found").
    pub fn attach(&mut self) -> io::Result<()> {
        let file = OpenOptions::new().read(true).open(shm_path(&self.name))?;
        self.file = Some(file);
        Ok(())
    }

    /// Detach from shared memory.
    pub fn detach(&mut self) {
        self.file = None;
    }

    /// Read the current stable snapshot; empty when unavailable or unchanged.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn read_snapshot(&mut self) -> io::Result<Vec<KvUsageEntry>> {
        let (changed, entries) = self.read_snapshot_ex()?;
        Ok(if changed { entries } else { Vec::new() })
    }

    /// Read the current stable snapshot with seqlock validation.
    ///
    /// Returns `(changed, entries)`. `changed` is true only when a NEW stable
    /// snapshot was fully read (its sequence is committed as `last_sequence`);
    /// a changed-but-empty snapshot lets callers distinguish "publisher cleared
    /// all entries" from "nothing new". A torn read is retried; after
    /// exhausting retries the read reports unchanged without consuming any
    /// sequence. Usage values are clamped to `[0, 1]` and non-finite (torn)
    /// doubles are dropped.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn read_snapshot_ex(&mut self) -> io::Result<(bool, Vec<KvUsageEntry>)> {
        self.read_checked()
    }

    fn read_checked(&mut self) -> io::Result<(bool, Vec<KvUsageEntry>)> {
        let Some(file) = &self.file else {
            return Ok((false, Vec::new()));
        };
        let size = file.metadata()?.len() as usize;
        if size < KV_USAGE_HEADER_SIZE {
            return Ok((false, Vec::new()));
        }
        let mut header_raw = [0_u8; KV_USAGE_HEADER_SIZE];
        for _attempt in 0..SEQLOCK_READ_ATTEMPTS {
            if file.read_exact_at(&mut header_raw, 0).is_err() {
                return Ok((false, Vec::new()));
            }
            let header = decode_header(&header_raw);
            if header.magic != KV_USAGE_MAGIC
                || header.schema != KV_USAGE_SCHEMA_VERSION
                || header.sequence % 2 != 0
            {
                return Ok((false, Vec::new()));
            }
            if self.last_sequence == Some(header.sequence) {
                return Ok((false, Vec::new()));
            }
            let mut entries = Vec::new();
            let mut torn = header.entry_count > header.max_entries;
            if !torn {
                for slot in 0..header.entry_count {
                    let offset = KV_USAGE_HEADER_SIZE + slot * KV_USAGE_ENTRY_SIZE;
                    if offset + KV_USAGE_ENTRY_SIZE > size {
                        torn = true;
                        break;
                    }
                    let mut raw = [0_u8; KV_USAGE_ENTRY_SIZE];
                    if file.read_exact_at(&mut raw, offset as u64).is_err() {
                        torn = true;
                        break;
                    }
                    let mut instance = [0_u8; 4];
                    let mut endpoint = [0_u8; 4];
                    let mut usage = [0_u8; 8];
                    instance.copy_from_slice(&raw[0..4]);
                    endpoint.copy_from_slice(&raw[4..8]);
                    usage.copy_from_slice(&raw[8..16]);
                    let usage = f64::from_bits(u64::from_le_bytes(usage));
                    if !usage.is_finite() {
                        // Torn/corrupt double: drop the entry instead of
                        // poisoning the scheduling score.
                        continue;
                    }
                    entries.push(KvUsageEntry::new(
                        i32::from_le_bytes(instance),
                        i32::from_le_bytes(endpoint),
                        usage.clamp(0.0, 1.0),
                    ));
                }
            }
            let mut header_again = [0_u8; KV_USAGE_HEADER_SIZE];
            if file.read_exact_at(&mut header_again, 0).is_err() {
                return Ok((false, Vec::new()));
            }
            if decode_header(&header_again).sequence != header.sequence {
                continue;
            }
            if torn {
                continue;
            }
            self.last_sequence = Some(header.sequence);
            return Ok((true, entries));
        }
        Ok((false, Vec::new()))
    }
}

/// One parsed engine metric sample (subset of `Metric` used by extraction).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricSample {
    /// Metric family name.
    pub name: String,
    /// Sample values.
    pub values: Vec<f64>,
}

/// One endpoint's parsed metrics for one collect cycle.
#[derive(Debug, Clone, PartialEq)]
pub struct EndpointCollect {
    /// Endpoint id.
    pub endpoint_id: i32,
    /// Parsed metric families (`collects[..]["metrics"]`, in order).
    pub metrics: Vec<MetricSample>,
}

/// One instance's endpoints for one collect cycle.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceCollect {
    /// Instance id.
    pub instance_id: i32,
    /// Endpoints in collect order.
    pub endpoints: Vec<EndpointCollect>,
}

/// Extract per-endpoint `vllm:kv_cache_usage_perc` from `MetricsCollector` collects.
///
/// Returns entries in first-seen order, keeping the max across samples (and
/// across duplicate keys), matching the reference dict semantics.
#[must_use]
pub fn extract_kv_usage_from_collects(collects: &[InstanceCollect]) -> Vec<KvUsageEntry> {
    let mut entries: Vec<KvUsageEntry> = Vec::new();
    let mut index: HashMap<(i32, i32), usize> = HashMap::new();
    for instance in collects {
        for endpoint in &instance.endpoints {
            for metric in &endpoint.metrics {
                if metric.name != KV_USAGE_METRIC_NAME || metric.values.is_empty() {
                    continue;
                }
                let usage = metric
                    .values
                    .iter()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max);
                let key = (instance.instance_id, endpoint.endpoint_id);
                match index.get(&key) {
                    Some(position) => {
                        let existing = &mut entries[*position];
                        existing.usage = existing.usage.max(usage);
                    }
                    None => {
                        index.insert(key, entries.len());
                        entries.push(KvUsageEntry::new(key.0, key.1, usage));
                    }
                }
            }
        }
    }
    entries
}

/// Reader abstraction so the cache can be driven by tests.
pub trait SnapshotReader: Send {
    /// Read the latest stable snapshot; `(changed, entries)`.
    ///
    /// # Errors
    ///
    /// Backing-store read failures.
    fn read_snapshot_ex(&mut self) -> io::Result<(bool, Vec<KvUsageEntry>)>;
}

impl SnapshotReader for KvUsageShmReader {
    fn read_snapshot_ex(&mut self) -> io::Result<(bool, Vec<KvUsageEntry>)> {
        self.read_checked()
    }
}

struct CacheInner {
    cache: HashMap<(i64, i64), f64>,
    timestamps: HashMap<(i64, i64), Instant>,
}

/// On-demand kv-usage cache backed by the shared snapshot.
pub struct KvUsageCache {
    ttl: Duration,
    inner: Mutex<CacheInner>,
    reader: Mutex<Option<Box<dyn SnapshotReader>>>,
}

impl Default for KvUsageCache {
    fn default() -> Self {
        Self::new(Duration::from_secs_f64(KV_USAGE_CACHE_TTL_SECONDS))
    }
}

impl KvUsageCache {
    /// Build a cache with an explicit entry TTL.
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            inner: Mutex::new(CacheInner {
                cache: HashMap::new(),
                timestamps: HashMap::new(),
            }),
            reader: Mutex::new(None),
        }
    }

    /// Register the shared-memory reader (`None` clears it).
    pub fn set_reader(&self, reader: Option<Box<dyn SnapshotReader>>) {
        *self
            .reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reader;
    }

    fn refresh_if_new_snapshot(&self) {
        let result = {
            let mut reader = self
                .reader
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(reader) = reader.as_mut() else {
                return;
            };
            reader.read_snapshot_ex()
        };
        let Ok((changed, entries)) = result else {
            return;
        };
        if changed {
            self.update(&entries, true);
        }
    }

    /// Return the cached KV usage ratio of the endpoint, or `None`.
    ///
    /// Refreshes the local cache from shared memory only when the collector
    /// published a new snapshot; entries older than the TTL are reported as
    /// `None` so a dead publisher cannot pin a stale value forever.
    pub fn get_endpoint_kv_cache_usage(&self, instance_id: i64, endpoint_id: i64) -> Option<f64> {
        self.refresh_if_new_snapshot();
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (instance_id, endpoint_id);
        let timestamp = inner.timestamps.get(&key)?;
        if timestamp.elapsed() > self.ttl {
            return None;
        }
        inner.cache.get(&key).copied()
    }

    /// Overwrite the cache from a snapshot.
    ///
    /// An empty snapshot is ignored unless `allow_clear` is set (the shm sync
    /// path sets it once it knows a new *empty* snapshot was published, which
    /// then clears stale entries).
    pub fn update(&self, entries: &[KvUsageEntry], allow_clear: bool) {
        let now = Instant::now();
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if entries.is_empty() {
            if allow_clear {
                inner.cache.clear();
                inner.timestamps.clear();
            }
            return;
        }
        inner.cache.clear();
        inner.timestamps.clear();
        for entry in entries {
            inner.cache.insert(entry.key(), entry.usage);
            inner.timestamps.insert(entry.key(), now);
        }
    }

    /// Copy of the cache (tests / debug).
    #[must_use]
    pub fn snapshot(&self) -> HashMap<(i64, i64), f64> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache
            .clone()
    }

    /// Clear the cache.
    pub fn clear(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.cache.clear();
        inner.timestamps.clear();
    }
}

/// Obs-side publisher: writes `MetricsCollector`'s kv usage into the shm.
///
/// `get_shm_name` returns the region name (published by SchedulerServer and
/// forwarded to ObsServer through the scheduler client); the publisher attaches
/// lazily, re-attaches when the name changes, and never creates or unlinks the
/// region.
pub struct KvUsageShmPublisher {
    get_shm_name: Box<dyn Fn() -> Option<String> + Send + Sync>,
    max_entries: usize,
    name: Option<String>,
    writer: Option<KvUsageShmWriter>,
}

impl KvUsageShmPublisher {
    /// Build a publisher.
    #[must_use]
    pub fn new(
        get_shm_name: Box<dyn Fn() -> Option<String> + Send + Sync>,
        max_entries: usize,
    ) -> Self {
        Self {
            get_shm_name,
            max_entries,
            name: None,
            writer: None,
        }
    }

    /// Extract kv usage from the latest collect and write it to the shm.
    ///
    /// # Errors
    ///
    /// Propagates write failures; attach failures (missing region) are retried
    /// on the next publish.
    pub fn publish(&mut self, collects: &[InstanceCollect]) -> io::Result<()> {
        let Some(name) = (self.get_shm_name)() else {
            return Ok(());
        };
        if name.is_empty() {
            return Ok(());
        }
        if self.name.as_deref() != Some(name.as_str()) || self.writer.is_none() {
            self.attach(&name);
            if self.writer.is_none() {
                return Ok(());
            }
        }
        let entries = extract_kv_usage_from_collects(collects);
        if let Some(writer) = self.writer.as_mut() {
            writer.write_snapshot(&entries)?;
        }
        Ok(())
    }

    fn attach(&mut self, name: &str) {
        self.detach();
        if let Ok(writer) = KvUsageShmWriter::open(name, self.max_entries) {
            self.writer = Some(writer);
            self.name = Some(name.to_string());
        }
    }

    fn detach(&mut self) {
        self.writer = None;
        self.name = None;
    }
}
