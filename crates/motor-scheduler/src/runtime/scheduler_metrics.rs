// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduler-side per-endpoint scheduling metrics published via shared memory.
//!
//! Ported from `motor/coordinator/scheduler/runtime/scheduler_metrics.py`
//! (frozen Python reference `bed3374c`). The SchedulerServer is the only process
//! that knows the authoritative scheduling state: per-endpoint request counts
//! (`cnt`), the load-balance score (`fresh_load`), the active tokens
//! (`a_tokens`) and the cumulative request count (`total_cnt`). A background
//! thread periodically snapshots these values and writes them to a small
//! shared-memory region; the Obs process's MetricsCollector reads the region
//! and exposes them as `motor:*` metrics.
//!
//! Layout (little-endian):
//!
//! * header 64 B — magic `"SHMT"` (u32), schema v2 (u16), pad (u16), sequence
//!   (i64, seqlock), entry count (u32), max entries (u32), instance version
//!   (u64), 32 pad bytes;
//! * entry 48 B — instance id (i32), endpoint id (i32), role byte (u8 + 3 pad),
//!   fresh load (f64), active tokens (f64), cnt (i64), total_cnt (i64),
//!   4 pad bytes.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use motor_types::{Metric, MetricType};

/// Directory holding the backing files.
pub const SHM_DIR: &str = "/dev/shm";

/// Magic `"SHMT"` (`_SCHED_METRICS_MAGIC`).
pub const SCHED_METRICS_MAGIC: u32 = 0x5348_4D54;

/// Layout schema version (`_SCHED_METRICS_SCHEMA_VERSION`).
pub const SCHED_METRICS_SCHEMA_VERSION: u16 = 2;

/// Prefill role byte (`ROLE_PREFILL`).
pub const ROLE_PREFILL: u8 = 0;
/// Decode role byte (`ROLE_DECODE`).
pub const ROLE_DECODE: u8 = 1;
/// Hybrid/union role byte (`ROLE_HYBRID`).
pub const ROLE_HYBRID: u8 = 2;
/// Encode role byte (`ROLE_ENCODE`).
pub const ROLE_ENCODE: u8 = 3;

/// Header size (`_HEADER_SIZE`).
pub const HEADER_SIZE: usize = 64;

/// Entry size (`_ENTRY_SIZE`).
pub const ENTRY_SIZE: usize = 48;

/// Seqlock read attempts (`_SEQLOCK_READ_ATTEMPTS`).
pub const SEQLOCK_READ_ATTEMPTS: usize = 4;

/// Default shared-memory capacity (`DEFAULT_SCHED_METRICS_SHM_MAX_ENTRIES`).
pub const DEFAULT_SCHED_METRICS_SHM_MAX_ENTRIES: usize = 10_240;

/// `motor:endpoint_state` metric family name.
pub const MOTOR_ENDPOINT_STATE_METRIC: &str = "motor:endpoint_state";

/// `motor:endpoint_state` HELP text.
pub const MOTOR_ENDPOINT_STATE_HELP: &str = "Per-endpoint scheduling state (request_count / fresh_load / active_tokens / total_cnt / kv_usage / kv_hit_tokens / kv_input_tokens / kv_hit_rate / running / waiting)";

/// One per-endpoint scheduling snapshot row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SchedMetricsEntry {
    /// Instance id.
    pub instance_id: i32,
    /// Endpoint id.
    pub endpoint_id: i32,
    /// Layout role byte ([`ROLE_PREFILL`] and friends).
    pub role: u8,
    /// Authoritative load-balance score.
    pub fresh_load: f64,
    /// Active tokens.
    pub active_tokens: f64,
    /// Current per-endpoint request count.
    pub cnt: i64,
    /// Cumulative allocated requests (never decremented).
    pub total_cnt: i64,
}

impl SchedMetricsEntry {
    /// Build one snapshot row.
    #[must_use]
    pub const fn new(
        instance_id: i32,
        endpoint_id: i32,
        role: u8,
        fresh_load: f64,
        active_tokens: f64,
        cnt: i64,
        total_cnt: i64,
    ) -> Self {
        Self {
            instance_id,
            endpoint_id,
            role,
            fresh_load,
            active_tokens,
            cnt,
            total_cnt,
        }
    }
}

/// Total shared memory size in bytes.
#[must_use]
pub const fn sched_metrics_shm_total_size(max_entries: usize) -> usize {
    HEADER_SIZE + max_entries * ENTRY_SIZE
}

fn shm_path(name: &str) -> PathBuf {
    Path::new(SHM_DIR).join(name)
}

/// Map a role string to the layout role byte (`_pack_role`).
#[must_use]
pub fn pack_role(role: &str) -> u8 {
    match role {
        "prefill" => ROLE_PREFILL,
        "decode" => ROLE_DECODE,
        "union" | "both" => ROLE_HYBRID,
        "encode" => ROLE_ENCODE,
        _ => ROLE_HYBRID,
    }
}

/// Map a layout role byte back to its role string (`_unpack_role`).
#[must_use]
pub const fn unpack_role(role_byte: u8) -> &'static str {
    match role_byte {
        ROLE_PREFILL => "prefill",
        ROLE_DECODE => "decode",
        ROLE_ENCODE => "encode",
        _ => "union",
    }
}

fn encode_header(
    sequence: i64,
    entry_count: usize,
    max_entries: usize,
    instance_version: u64,
) -> [u8; HEADER_SIZE] {
    let mut header = [0_u8; HEADER_SIZE];
    header[0..4].copy_from_slice(&SCHED_METRICS_MAGIC.to_le_bytes());
    header[4..6].copy_from_slice(&SCHED_METRICS_SCHEMA_VERSION.to_le_bytes());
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

fn decode_header(raw: &[u8; HEADER_SIZE]) -> Header {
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

fn encode_entry(entry: &SchedMetricsEntry) -> [u8; ENTRY_SIZE] {
    let mut raw = [0_u8; ENTRY_SIZE];
    raw[0..4].copy_from_slice(&entry.instance_id.to_le_bytes());
    raw[4..8].copy_from_slice(&entry.endpoint_id.to_le_bytes());
    raw[8] = entry.role;
    raw[12..20].copy_from_slice(&entry.fresh_load.to_bits().to_le_bytes());
    raw[20..28].copy_from_slice(&entry.active_tokens.to_bits().to_le_bytes());
    raw[28..36].copy_from_slice(&entry.cnt.to_le_bytes());
    raw[36..44].copy_from_slice(&entry.total_cnt.to_le_bytes());
    raw
}

fn decode_entry(raw: &[u8; ENTRY_SIZE]) -> SchedMetricsEntry {
    let mut instance = [0_u8; 4];
    let mut endpoint = [0_u8; 4];
    let mut fresh = [0_u8; 8];
    let mut tokens = [0_u8; 8];
    let mut cnt = [0_u8; 8];
    let mut total = [0_u8; 8];
    instance.copy_from_slice(&raw[0..4]);
    endpoint.copy_from_slice(&raw[4..8]);
    fresh.copy_from_slice(&raw[12..20]);
    tokens.copy_from_slice(&raw[20..28]);
    cnt.copy_from_slice(&raw[28..36]);
    total.copy_from_slice(&raw[36..44]);
    SchedMetricsEntry {
        instance_id: i32::from_le_bytes(instance),
        endpoint_id: i32::from_le_bytes(endpoint),
        role: raw[8],
        fresh_load: f64::from_bits(u64::from_le_bytes(fresh)),
        active_tokens: f64::from_bits(u64::from_le_bytes(tokens)),
        cnt: i64::from_le_bytes(cnt),
        total_cnt: i64::from_le_bytes(total),
    }
}

/// Scheduler-side writer: publishes per-endpoint scheduling metrics.
pub struct SchedulerMetricsShmWriter {
    file: File,
    max_entries: usize,
    sequence: i64,
    instance_version: u64,
}

impl SchedulerMetricsShmWriter {
    /// Wrap an already-open shared-memory file (the scheduler side owns it).
    #[must_use]
    pub const fn from_file(file: File, max_entries: usize) -> Self {
        Self {
            file,
            max_entries,
            sequence: 0,
            instance_version: 0,
        }
    }

    /// Open an existing named region read/write.
    ///
    /// # Errors
    ///
    /// Propagates open failures.
    pub fn open(name: &str, max_entries: usize) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(shm_path(name))?;
        Ok(Self::from_file(file, max_entries))
    }

    /// Write the full scheduling-metrics snapshot (seqlock: odd while writing).
    ///
    /// # Errors
    ///
    /// Propagates backing-file write failures.
    pub fn write_snapshot(&mut self, snapshot: &[SchedMetricsEntry]) -> io::Result<()> {
        let capped = snapshot.len().min(self.max_entries);
        let entries = &snapshot[..capped];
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
            self.file.write_all_at(
                &encode_entry(entry),
                (HEADER_SIZE + slot * ENTRY_SIZE) as u64,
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

/// Obs-side reader for the scheduler-metrics snapshot.
pub struct SchedulerMetricsShmReader {
    name: String,
    file: Option<File>,
    last_sequence: Option<i64>,
}

impl SchedulerMetricsShmReader {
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
    /// Propagates open failures.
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
    pub fn read_snapshot(&mut self) -> io::Result<Vec<SchedMetricsEntry>> {
        let Some(file) = &self.file else {
            return Ok(Vec::new());
        };
        let size = file.metadata()?.len() as usize;
        if size < HEADER_SIZE {
            return Ok(Vec::new());
        }
        let mut header_raw = [0_u8; HEADER_SIZE];
        for _attempt in 0..SEQLOCK_READ_ATTEMPTS {
            if file.read_exact_at(&mut header_raw, 0).is_err() {
                return Ok(Vec::new());
            }
            let header = decode_header(&header_raw);
            if header.magic != SCHED_METRICS_MAGIC
                || header.schema != SCHED_METRICS_SCHEMA_VERSION
                || header.sequence % 2 != 0
            {
                return Ok(Vec::new());
            }
            if self.last_sequence == Some(header.sequence) {
                return Ok(Vec::new());
            }
            let mut snapshot = Vec::new();
            let mut torn = header.entry_count > header.max_entries;
            if !torn {
                for slot in 0..header.entry_count {
                    let offset = HEADER_SIZE + slot * ENTRY_SIZE;
                    if offset + ENTRY_SIZE > size {
                        torn = true;
                        break;
                    }
                    let mut raw = [0_u8; ENTRY_SIZE];
                    if file.read_exact_at(&mut raw, offset as u64).is_err() {
                        torn = true;
                        break;
                    }
                    let entry = decode_entry(&raw);
                    if !(entry.fresh_load.is_finite() && entry.active_tokens.is_finite()) {
                        // Torn/corrupt doubles are dropped rather than exported
                        // as NaN samples.
                        continue;
                    }
                    snapshot.push(entry);
                }
            }
            let mut header_again = [0_u8; HEADER_SIZE];
            if file.read_exact_at(&mut header_again, 0).is_err() {
                return Ok(Vec::new());
            }
            if decode_header(&header_again).sequence != header.sequence {
                continue;
            }
            if torn {
                continue;
            }
            self.last_sequence = Some(header.sequence);
            return Ok(snapshot);
        }
        Ok(Vec::new())
    }
}

/// Convert a scheduler-metrics snapshot into one `motor:endpoint_state` family.
///
/// Each row yields four labelled samples distinguished by `stat`:
/// `request_count` (cnt), `fresh_load`, `active_tokens`, `total_cnt`. All
/// samples are merged into a single [`Metric`] with parallel label/value arrays.
#[must_use]
pub fn sched_metrics_snapshot_to_motor_metrics(snapshot: &[SchedMetricsEntry]) -> Vec<Metric> {
    let mut labels: Vec<String> = Vec::with_capacity(snapshot.len() * 4);
    let mut values: Vec<f64> = Vec::with_capacity(snapshot.len() * 4);
    for entry in snapshot {
        let role = unpack_role(entry.role);
        let base = format!(
            "instance_id=\"{}\",endpoint_id=\"{}\",role=\"{role}\"",
            entry.instance_id, entry.endpoint_id
        );
        labels.push(format!(
            "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"request_count\"}}"
        ));
        #[allow(clippy::cast_precision_loss)]
        values.push(entry.cnt as f64);
        labels.push(format!(
            "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"fresh_load\"}}"
        ));
        values.push(entry.fresh_load);
        labels.push(format!(
            "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"active_tokens\"}}"
        ));
        values.push(entry.active_tokens);
        labels.push(format!(
            "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"total_cnt\"}}"
        ));
        #[allow(clippy::cast_precision_loss)]
        values.push(entry.total_cnt as f64);
    }
    if labels.is_empty() {
        return Vec::new();
    }
    vec![Metric {
        name: MOTOR_ENDPOINT_STATE_METRIC.to_string(),
        help: MOTOR_ENDPOINT_STATE_HELP.to_string(),
        metric_type: MetricType::Gauge,
        label: labels,
        value: values,
    }]
}

/// Snapshot provider invoked once per collector cycle.
pub type SnapshotFn = Arc<dyn Fn() -> Vec<SchedMetricsEntry> + Send + Sync>;

/// Publish sink invoked with each published snapshot.
pub type PublishFn = Arc<dyn Fn(&[SchedMetricsEntry]) + Send + Sync>;

struct StopSignal {
    stopped: Mutex<bool>,
    wake: Condvar,
}

/// Background daemon thread that snapshots and publishes scheduling metrics.
pub struct SchedulerMetricsCollector {
    snapshot_fn: SnapshotFn,
    on_publish: PublishFn,
    interval: Duration,
    stop: Arc<StopSignal>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    started: AtomicBool,
}

impl SchedulerMetricsCollector {
    /// Build a collector (`interval` is clamped to at least 0.5 s).
    #[must_use]
    pub fn new(snapshot_fn: SnapshotFn, on_publish: PublishFn, interval: Duration) -> Self {
        let interval = interval.max(Duration::from_millis(500));
        Self {
            snapshot_fn,
            on_publish,
            interval,
            stop: Arc::new(StopSignal {
                stopped: Mutex::new(false),
                wake: Condvar::new(),
            }),
            thread: Mutex::new(None),
            started: AtomicBool::new(false),
        }
    }

    /// Effective cycle interval.
    #[must_use]
    pub const fn interval(&self) -> Duration {
        self.interval
    }

    /// Start the collector thread (idempotent).
    pub fn start(&self) {
        let mut thread = self
            .thread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if thread.as_ref().is_some_and(|handle| !handle.is_finished()) {
            return;
        }
        *self
            .stop
            .stopped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        self.started.store(true, Ordering::Relaxed);
        let snapshot_fn = Arc::clone(&self.snapshot_fn);
        let on_publish = Arc::clone(&self.on_publish);
        let stop = Arc::clone(&self.stop);
        let interval = self.interval;
        *thread = std::thread::Builder::new()
            .name("SchedulerMetricsCollector".to_string())
            .spawn(move || {
                loop {
                    {
                        let stopped = stop
                            .stopped
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if *stopped {
                            return;
                        }
                    }
                    // A broken snapshot must not stop the collector.
                    let snapshot: Vec<SchedMetricsEntry> =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| snapshot_fn()))
                            .unwrap_or_default();
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        on_publish(&snapshot);
                    }));
                    let stopped = stop
                        .stopped
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let (_guard, _timeout) = stop
                        .wake
                        .wait_timeout_while(stopped, interval, |stopped| !*stopped)
                        .unwrap_or_else(|error| {
                            let (guard, timeout) = error.into_inner();
                            (guard, timeout)
                        });
                }
            })
            .ok();
    }

    /// Stop the collector thread and wait for it to finish.
    pub fn stop(&self) {
        *self
            .stop
            .stopped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.stop.wake.notify_all();
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
        self.started.store(false, Ordering::Relaxed);
    }

    /// Whether the collector was started and not yet stopped.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }
}
