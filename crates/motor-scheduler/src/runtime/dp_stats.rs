// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Per-DP request-count and `active_tokens` statistics for the coordinator.
//!
//! Ported from `motor/coordinator/scheduler/runtime/dp_stats.py` (frozen
//! Python reference `bed3374c`).
//!
//! Counts successfully committed `ALLOCATE_ONLY` requests per
//! `(instance_id, dp_rank)`. Emission is driven by the scheduler client's
//! `window_sec` timer (each inference worker): each tick snapshots SHM
//! `active_tokens` and reports them together with the request counts
//! accumulated since the previous tick. Only idle DPs with unchanged snapshots
//! are omitted; nonzero request windows are always emitted, even when their
//! values repeat. `window_sec <= 0` disables emission.
//!
//! The reference logs directly from `emit_window`; this port returns the
//! emission rows so the caller owns the logging sink and tests can assert the
//! exact decision set without capturing a logger.

use std::collections::{BTreeSet, HashMap};

/// Default emission window (`_DEFAULT_WINDOW_SEC`).
pub const DEFAULT_WINDOW_SEC: i64 = 60;

/// Safety valve for dynamic endpoint churn (`_MAX_TRACKED_KEYS`).
pub const MAX_TRACKED_KEYS: usize = 4096;

/// One emitted per-DP row.
#[derive(Debug, Clone, PartialEq)]
pub struct DpStatsEmission {
    /// Instance id rendered like the reference (`str(instance_id)`).
    pub instance_id: String,
    /// DP rank rendered like the reference (`str(dp_rank)`).
    pub dp_rank: String,
    /// Requests committed in this window.
    pub requests: i64,
    /// Latest SHM `active_tokens` snapshot.
    pub active_tokens: f64,
    /// Inference-worker index.
    pub worker_index: i64,
}

impl DpStatsEmission {
    /// Render the reference log line.
    #[must_use]
    pub fn format_line(&self) -> String {
        format!(
            "dp_stats instance={} dp_rank={} requests={} active_tokens={} worker={}",
            self.instance_id,
            self.dp_rank,
            self.requests,
            python_float(self.active_tokens),
            self.worker_index
        )
    }
}

fn python_float(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1.0e16 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

type Key = (String, String);

/// Per-DP request counters flushed together with SHM token snapshots.
///
/// `record` and `emit_window` run on the coordinator worker's event loop in the
/// reference, so no synchronization is provided here either.
#[derive(Debug, Clone)]
pub struct DpStatsLogger {
    window_sec: i64,
    worker_index: i64,
    counter: HashMap<Key, i64>,
    /// First-seen / last-seen order tick used by the eviction cap.
    key_order: HashMap<Key, u64>,
    tick: u64,
    /// Last emitted `(requests, active_tokens)` per DP.
    last_emitted: HashMap<Key, (i64, f64)>,
}

impl Default for DpStatsLogger {
    fn default() -> Self {
        Self::new(DEFAULT_WINDOW_SEC as f64, 0)
    }
}

impl DpStatsLogger {
    /// Build a logger with the reference's `int(window_sec)` coercion.
    #[must_use]
    pub fn new(window_sec: f64, worker_index: i64) -> Self {
        let window_sec = if window_sec.is_finite() {
            window_sec.trunc() as i64
        } else {
            0
        };
        Self {
            window_sec,
            worker_index,
            counter: HashMap::new(),
            key_order: HashMap::new(),
            tick: 0,
            last_emitted: HashMap::new(),
        }
    }

    /// Effective emission window (seconds).
    #[must_use]
    pub const fn window_sec(&self) -> i64 {
        self.window_sec
    }

    /// Whether emission is enabled.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.window_sec > 0
    }

    /// Count one successfully committed `ALLOCATE_ONLY` request.
    pub fn record(&mut self, instance_id: i64, dp_rank: i64) {
        if self.window_sec <= 0 {
            return;
        }
        let key = (instance_id.to_string(), dp_rank.to_string());
        *self.counter.entry(key.clone()).or_insert(0) += 1;
        self.tick = self.tick.wrapping_add(1);
        if let Some(tick) = self.key_order.get_mut(&key) {
            *tick = self.tick;
        } else {
            self.key_order.insert(key, self.tick);
            if self.key_order.len() > MAX_TRACKED_KEYS {
                self.evict_oldest_key();
            }
        }
    }

    /// Emit this window's request counts together with SHM `active_tokens`.
    pub fn emit_window(&mut self, snapshots: &[(i64, i64, f64)]) -> Vec<DpStatsEmission> {
        if self.window_sec <= 0 {
            return Vec::new();
        }
        let counts = std::mem::take(&mut self.counter);
        let mut tokens: HashMap<Key, f64> = HashMap::new();
        for (instance_id, dp_rank, active_tokens) in snapshots {
            tokens.insert(
                (instance_id.to_string(), dp_rank.to_string()),
                *active_tokens,
            );
        }
        let keys: BTreeSet<Key> = counts.keys().chain(tokens.keys()).cloned().collect();
        if keys.is_empty() {
            self.last_emitted.clear();
            return Vec::new();
        }
        let mut emitted = Vec::new();
        for key in &keys {
            let requests = counts.get(key).copied().unwrap_or(0);
            let active_tokens = tokens.get(key).copied().unwrap_or(0.0);
            let current = (requests, active_tokens);
            let previous = self.last_emitted.get(key).copied().unwrap_or((0, 0.0));
            if requests == 0 && previous == current {
                continue;
            }
            self.last_emitted.insert(key.clone(), current);
            emitted.push(DpStatsEmission {
                instance_id: key.0.clone(),
                dp_rank: key.1.clone(),
                requests,
                active_tokens,
                worker_index: self.worker_index,
            });
        }
        self.last_emitted.retain(|key, _value| keys.contains(key));
        emitted
    }

    fn evict_oldest_key(&mut self) {
        let Some(oldest) = self
            .key_order
            .iter()
            .min_by_key(|(_key, tick)| **tick)
            .map(|(key, _tick)| key.clone())
        else {
            return;
        };
        self.key_order.remove(&oldest);
        self.counter.remove(&oldest);
        self.last_emitted.remove(&oldest);
    }

    /// Number of tracked `(instance, dp_rank)` keys (tests / diagnostics).
    #[must_use]
    pub fn tracked_keys(&self) -> usize {
        self.key_order.len()
    }
}
