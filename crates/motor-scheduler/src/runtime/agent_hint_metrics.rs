// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Cross-process export of Agent Hint KVC counters.
//!
//! Ported from `motor/coordinator/scheduler/runtime/agent_hint_metrics.py`
//! (frozen Python reference `bed3374c`). The lifecycle controller runs in the
//! inference process while `/metrics` is served by the Obs process; a tiny
//! fixed-size shared-memory block carries the counters between them, mirroring
//! the sched / kv-usage shm patterns.
//!
//! Layout (little-endian):
//!
//! * header 32 B — magic `"KVCM"` (u32), schema (u16), pad (u16), sequence
//!   (i64, seqlock), counter count (u32), 12 pad bytes;
//! * entry block 72 B — the nine counters as `i64`.
//!
//! The writer publishes with an odd-then-even sequence pair; a reader accepts a
//! snapshot only when both the pre- and post-read header agree.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use motor_types::{Metric, MetricType};

use super::agent_hint_lifecycle::KvcCounters;

/// Default shared-memory name (`DEFAULT_KVC_METRICS_SHM_NAME`).
pub const DEFAULT_KVC_METRICS_SHM_NAME: &str = "motor_kvc_metrics";

/// Directory holding the backing files.
pub const SHM_DIR: &str = "/dev/shm";

/// Magic `"KVCM"` (`_MAGIC`).
pub const MAGIC: u32 = 0x4B56_434D;

/// Layout schema version (`_SCHEMA_VERSION`).
pub const SCHEMA_VERSION: u16 = 1;

/// Header size (`struct.calcsize("<I H H q I 12x")`).
pub const HEADER_SIZE: usize = 32;

/// Counter keys in wire order (`COUNTER_KEYS`).
pub const COUNTER_KEYS: [&str; 9] = KvcCounters::KEYS;

/// One counter entry (i64) size.
pub const ENTRY_SIZE: usize = 8;

/// Total block size (`TOTAL_SIZE`).
pub const TOTAL_SIZE: usize = HEADER_SIZE + ENTRY_SIZE * COUNTER_KEYS.len();

/// Seqlock read attempts.
pub const READ_ATTEMPTS: usize = 4;

/// Prometheus name/help pair for each counter (`_METRIC_NAMES`).
pub const METRIC_NAMES: [(&str, &str); 9] = [
    ("motor:kvc_evict_total", "KVC evict actions dispatched"),
    ("motor:kvc_offload_total", "KVC offload actions dispatched"),
    (
        "motor:kvc_prefetch_total",
        "KVC prefetch actions dispatched",
    ),
    (
        "motor:kvc_edit_success_total",
        "KVC engine edits that returned op_status=true",
    ),
    (
        "motor:kvc_edit_fail_total",
        "KVC engine edits that returned op_status=false",
    ),
    (
        "motor:kvc_send_fail_total",
        "KVC management requests that failed to send",
    ),
    (
        "motor:kvc_gate_skip_total",
        "KVC actions skipped by the capacity gate",
    ),
    (
        "motor:kvc_queue_full_total",
        "KVC actions dropped because the queue was full",
    ),
    (
        "motor:kvc_epoch_revive_total",
        "Sessions revived by a newer epoch",
    ),
];

fn shm_path(name: &str) -> PathBuf {
    Path::new(SHM_DIR).join(name)
}

fn encode_header(sequence: i64, count: usize) -> [u8; HEADER_SIZE] {
    let mut header = [0_u8; HEADER_SIZE];
    header[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    header[4..6].copy_from_slice(&SCHEMA_VERSION.to_le_bytes());
    // bytes 6..8 are the reserved u16 padding
    header[8..16].copy_from_slice(&sequence.to_le_bytes());
    header[16..20].copy_from_slice(&(count as u32).to_le_bytes());
    // bytes 20..32 are the trailing 12-byte padding
    header
}

fn decode_header(raw: &[u8; HEADER_SIZE]) -> (u32, u16, i64, usize) {
    let mut magic = [0_u8; 4];
    let mut schema = [0_u8; 2];
    let mut sequence = [0_u8; 8];
    let mut count = [0_u8; 4];
    magic.copy_from_slice(&raw[0..4]);
    schema.copy_from_slice(&raw[4..6]);
    sequence.copy_from_slice(&raw[8..16]);
    count.copy_from_slice(&raw[16..20]);
    (
        u32::from_le_bytes(magic),
        u16::from_le_bytes(schema),
        i64::from_le_bytes(sequence),
        u32::from_le_bytes(count) as usize,
    )
}

/// Inference-process writer: publish the lifecycle counter snapshot.
pub struct KvcMetricsShmWriter {
    file: File,
    path: PathBuf,
    name: String,
    sequence: i64,
}

impl KvcMetricsShmWriter {
    /// Create (or reset) the named shared-memory block.
    ///
    /// # Errors
    ///
    /// Propagates `/dev/shm` create/truncate failures.
    pub fn create(name: &str) -> io::Result<Self> {
        let path = shm_path(name);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;
        file.set_len(TOTAL_SIZE as u64)?;
        Ok(Self {
            file,
            path,
            name: name.to_string(),
            sequence: 0,
        })
    }

    /// Shared-memory name.
    #[must_use]
    pub fn shm_name(&self) -> &str {
        &self.name
    }

    /// Backing file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Overwrite the whole counter block with a seqlock-consistent snapshot.
    ///
    /// # Errors
    ///
    /// Propagates backing-file write failures.
    pub fn update(&mut self, stats: &KvcCounters) -> io::Result<()> {
        self.sequence += 1; // odd: writer in progress
        self.file
            .write_all_at(&encode_header(self.sequence, COUNTER_KEYS.len()), 0)?;
        for (index, key) in COUNTER_KEYS.iter().enumerate() {
            let value = stats.get(key).unwrap_or(0);
            self.file.write_all_at(
                &value.to_le_bytes(),
                (HEADER_SIZE + index * ENTRY_SIZE) as u64,
            )?;
        }
        self.sequence += 1; // even: stable snapshot
        self.file
            .write_all_at(&encode_header(self.sequence, COUNTER_KEYS.len()), 0)
    }

    /// Release the block and unlink it, like the reference `close()`.
    ///
    /// # Errors
    ///
    /// Propagates unlink failures.
    pub fn close(self) -> io::Result<()> {
        drop(self.file);
        std::fs::remove_file(&self.path)
    }
}

/// Obs-process reader: attach lazily and decode the latest snapshot.
pub struct KvcMetricsShmReader {
    name: String,
    file: Option<File>,
}

impl KvcMetricsShmReader {
    /// Build an unattached reader for `name`.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            file: None,
        }
    }

    /// Shared-memory name.
    #[must_use]
    pub fn shm_name(&self) -> &str {
        &self.name
    }

    /// Attach to the existing block; `false` when it does not exist yet.
    ///
    /// # Errors
    ///
    /// Propagates open failures other than "not found".
    pub fn attach(&mut self) -> io::Result<bool> {
        match OpenOptions::new()
            .read(true)
            .write(false)
            .open(shm_path(&self.name))
        {
            Ok(file) => {
                self.file = Some(file);
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Decode the latest stable snapshot; `None` when unattached or torn.
    ///
    /// # Errors
    ///
    /// Propagates backing-file read failures.
    pub fn read(&self) -> io::Result<Option<KvcCounters>> {
        let Some(file) = &self.file else {
            return Ok(None);
        };
        for _attempt in 0..READ_ATTEMPTS {
            let mut header = [0_u8; HEADER_SIZE];
            if file.read_exact_at(&mut header, 0).is_err() {
                return Ok(None);
            }
            let (magic, schema, sequence, count) = decode_header(&header);
            if magic != MAGIC || schema != SCHEMA_VERSION || sequence % 2 != 0 {
                continue;
            }
            if count != COUNTER_KEYS.len() {
                return Ok(None);
            }
            let mut entries = [0_u8; ENTRY_SIZE * 9];
            if file
                .read_exact_at(&mut entries, HEADER_SIZE as u64)
                .is_err()
            {
                return Ok(None);
            }
            let mut values = [0_i64; 9];
            for (index, value) in values.iter_mut().enumerate() {
                let mut raw = [0_u8; 8];
                raw.copy_from_slice(&entries[index * 8..index * 8 + 8]);
                *value = i64::from_le_bytes(raw);
            }
            let mut header_again = [0_u8; HEADER_SIZE];
            if file.read_exact_at(&mut header_again, 0).is_err() {
                return Ok(None);
            }
            let (magic2, schema2, sequence2, count2) = decode_header(&header_again);
            if (magic2, schema2, sequence2, count2) == (magic, schema, sequence, count) {
                return Ok(Some(counters_from_values(&values)));
            }
        }
        Ok(None)
    }

    /// Release the backing file handle.
    pub fn detach(&mut self) {
        self.file = None;
    }
}

fn counters_from_values(values: &[i64; 9]) -> KvcCounters {
    KvcCounters {
        evict_total: values[0],
        offload_total: values[1],
        prefetch_total: values[2],
        edit_success: values[3],
        edit_fail: values[4],
        send_fail: values[5],
        gate_skip: values[6],
        queue_full: values[7],
        epoch_revive: values[8],
    }
}

/// Convert one KVC snapshot into Prometheus counter [`Metric`] objects.
///
/// `worker_index` labels the historical per-worker shm snapshots; `scope`
/// labels the single central-owner snapshot. Both render as complete sample
/// lines because `MetricsCollector` treats `Metric.label` as the line.
#[must_use]
pub fn kvc_metrics_to_motor_metrics(
    stats: Option<&KvcCounters>,
    worker_index: Option<i64>,
    scope: Option<&str>,
) -> Vec<Metric> {
    let Some(stats) = stats else {
        return Vec::new();
    };
    let mut metrics = Vec::with_capacity(COUNTER_KEYS.len());
    for (index, key) in COUNTER_KEYS.iter().enumerate() {
        let (name, help) = METRIC_NAMES[index];
        let label = if let Some(worker) = worker_index {
            vec![format!("{name}{{worker=\"{worker}\"}}")]
        } else if let Some(scope) = scope {
            vec![format!("{name}{{scope=\"{scope}\"}}")]
        } else {
            Vec::new()
        };
        #[allow(clippy::cast_precision_loss)]
        let value = stats.get(key).unwrap_or(0) as f64;
        metrics.push(Metric {
            name: name.to_string(),
            help: help.to_string(),
            metric_type: MetricType::Counter,
            label,
            value: vec![value],
        });
    }
    metrics
}
