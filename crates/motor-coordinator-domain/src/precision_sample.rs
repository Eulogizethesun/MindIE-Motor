// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Precision-sampling admission (`fault_tolerance/precision/sample_controller.py`).
//!
//! The Python controller has two modes: a scheduler-side shared table
//! (`claim_sample` over ZMQ, `CONFIRM_SAMPLE`) and a local per-worker table used
//! when no scheduler client is configured (tests). Both use the same admission
//! rule: at most one claim per decode instance per `interval_seconds`, evaluated
//! against a caller-supplied wall clock.
//!
//! The ZMQ transport is p12's job; this module owns the pure table. Because the
//! scheduler process is the single owner of the table, the Rust version takes
//! `&mut self` instead of an `asyncio.Lock`; every worker's claim resolves
//! through the same table, so N concurrent workers still produce exactly one
//! winner.

use std::collections::BTreeMap;

/// Per-decode-instance sampling admission table.
///
/// `None` in the Python `PDGroupKey` is only a grouping detail for samples;
/// admission is keyed by the decode instance id alone.
#[derive(Debug, Clone, Default)]
pub struct SampleAdmissionTable {
    last_claim: BTreeMap<i64, f64>,
}

impl SampleAdmissionTable {
    /// Empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Claim the next sampling window for `d_instance_id`.
    ///
    /// `now` is the caller's clock in seconds (Python passes `time.time()`);
    /// `interval` is `PrecisionDetectionConfig.interval_seconds`. The very
    /// first claim for an id always wins (`last_claim` defaults to `0.0`).
    /// A non-positive or non-finite interval never admits a second claim, which
    /// matches the Python arithmetic for such configurations.
    pub fn claim(&mut self, d_instance_id: i64, now: f64, interval: f64) -> bool {
        if !now.is_finite() {
            return false;
        }
        let last = self.last_claim.get(&d_instance_id).copied().unwrap_or(0.0);
        if now - last >= interval {
            self.last_claim.insert(d_instance_id, now);
            return true;
        }
        false
    }

    /// Last admitted claim time, if any.
    #[must_use]
    pub fn last_claim_at(&self, d_instance_id: i64) -> Option<f64> {
        self.last_claim.get(&d_instance_id).copied()
    }

    /// Number of decode instances that have ever been admitted.
    #[must_use]
    pub fn len(&self) -> usize {
        self.last_claim.len()
    }

    /// Whether no decode instance has been admitted yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.last_claim.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_of_eight_workers_wins_the_same_window() {
        let mut table = SampleAdmissionTable::new();
        let winners = (0..8).filter(|_| table.claim(7, 100.0, 30.0)).count();
        assert_eq!(winners, 1);
    }

    #[test]
    fn next_window_opens_after_the_interval() {
        let mut table = SampleAdmissionTable::new();
        assert!(table.claim(7, 100.0, 30.0));
        assert!(!table.claim(7, 129.999, 30.0));
        assert!(table.claim(7, 130.0, 30.0));
        assert_eq!(table.last_claim_at(7), Some(130.0));
    }

    #[test]
    fn decode_instances_are_independent() {
        let mut table = SampleAdmissionTable::new();
        assert!(table.claim(1, 100.0, 30.0));
        assert!(table.claim(2, 100.0, 30.0));
        assert!(!table.claim(1, 100.0, 30.0));
        assert_eq!(table.len(), 2);
        assert!(!table.is_empty());
    }

    #[test]
    fn non_finite_clock_never_admits() {
        let mut table = SampleAdmissionTable::new();
        assert!(!table.claim(1, f64::NAN, 30.0));
        assert!(!table.claim(1, f64::INFINITY, 30.0));
        assert!(table.is_empty());
    }
}
