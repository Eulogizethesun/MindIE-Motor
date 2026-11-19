// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Per-instance circuit breaker state machine (`domain/circuit_breaker.py`).
//!
//! The manager is a pure in-memory pool: timers, logging and PUB/SUB state
//! broadcasts stay in the scheduler/server layer (p12). Tunables come from
//! [`CircuitConfig`] and are snapshotted at construction, matching the Python
//! "config hot-reload does not mutate a live manager" contract.

use std::collections::BTreeMap;

use motor_config::coordinator::CircuitConfig;

/// Circuit breaker state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    /// Normal; the instance may be scheduled.
    Closed,
    /// Tripped; the instance is blocked from scheduling.
    Open,
}

impl BreakerState {
    /// Frozen state string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open => "open",
        }
    }
}

/// Per-instance circuit breaker state.
#[derive(Debug, Clone, PartialEq)]
pub struct CircuitBreakerState {
    pub state: BreakerState,
    pub trip_count: u64,
    /// Consecutive failures; reset on success or auto-recovery.
    pub failure_count: u64,
    pub current_timeout: f64,
}

impl Default for CircuitBreakerState {
    fn default() -> Self {
        Self {
            state: BreakerState::Closed,
            trip_count: 0,
            failure_count: 0,
            current_timeout: 0.0,
        }
    }
}

impl CircuitBreakerState {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state == BreakerState::Open
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.state == BreakerState::Closed
    }
}

/// Global circuit breaker pool + state machine.
#[derive(Debug, Clone)]
pub struct CircuitBreakerManager {
    enabled: bool,
    failure_threshold: i64,
    base_timeout: f64,
    max_timeout: f64,
    pool: BTreeMap<i64, CircuitBreakerState>,
}

impl Default for CircuitBreakerManager {
    fn default() -> Self {
        Self::new(CircuitConfig::default())
    }
}

impl CircuitBreakerManager {
    /// Build a manager from `CircuitConfig`; values are snapshotted here.
    #[must_use]
    pub fn new(config: CircuitConfig) -> Self {
        Self {
            enabled: config.enable,
            failure_threshold: config.failure_threshold,
            base_timeout: config.base_timeout_s,
            max_timeout: config.max_timeout_s,
            pool: BTreeMap::new(),
        }
    }

    /// Snapshot of one instance's breaker state.
    #[must_use]
    pub fn get(&self, instance_id: i64) -> Option<&CircuitBreakerState> {
        self.pool.get(&instance_id)
    }

    /// Whether the instance is tripped (unknown instances are closed).
    #[must_use]
    pub fn is_open(&self, instance_id: i64) -> bool {
        self.pool
            .get(&instance_id)
            .is_some_and(CircuitBreakerState::is_open)
    }

    /// Whether the instance may be scheduled (unknown instances are closed).
    #[must_use]
    pub fn is_closed(&self, instance_id: i64) -> bool {
        self.pool
            .get(&instance_id)
            .is_none_or(CircuitBreakerState::is_closed)
    }

    /// Report a failure. Returns `(should_trip, timeout)`.
    pub fn process_failure(&mut self, instance_id: i64) -> (bool, f64) {
        if !self.enabled {
            return (false, 0.0);
        }
        let state = self.pool.entry(instance_id).or_default();
        if state.is_open() {
            // Already tripped; ignore extra failure reports (race window).
            return (false, 0.0);
        }

        state.failure_count += 1;
        if (state.failure_count as i128) < i128::from(self.failure_threshold) {
            return (false, 0.0);
        }

        state.trip_count += 1;
        let timeout = compute_timeout(self.base_timeout, self.max_timeout, state.trip_count);
        state.state = BreakerState::Open;
        state.current_timeout = timeout;
        (true, timeout)
    }

    /// Report a success. Returns `true` when an open circuit closed early.
    pub fn process_success(&mut self, instance_id: i64) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(state) = self.pool.get_mut(&instance_id) else {
            return false;
        };
        state.trip_count = 0;
        state.failure_count = 0;
        state.current_timeout = 0.0;
        if state.is_open() {
            // A worker that has not yet received the PUB "open" notification
            // reported success; trust it and close the circuit immediately.
            state.state = BreakerState::Closed;
            return true;
        }
        false
    }

    /// Auto-recovery probe failed: keep the circuit open and extend the timeout.
    pub fn process_probe_failure(&mut self, instance_id: i64) -> Option<f64> {
        if !self.enabled {
            return None;
        }
        let state = self.pool.get_mut(&instance_id)?;
        if !state.is_open() {
            return None;
        }
        state.trip_count += 1;
        let timeout = compute_timeout(self.base_timeout, self.max_timeout, state.trip_count);
        state.current_timeout = timeout;
        Some(timeout)
    }

    /// Called by the recovery timer. Returns `true` when it actually recovered.
    pub fn auto_recover(&mut self, instance_id: i64) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(state) = self.pool.get_mut(&instance_id) else {
            return false;
        };
        if !state.is_open() {
            return false;
        }
        state.state = BreakerState::Closed;
        state.failure_count = 0;
        state.trip_count = 0;
        state.current_timeout = 0.0;
        true
    }

    /// Remove the breaker record for one instance. Returns `true` when it existed.
    pub fn clear_instance(&mut self, instance_id: i64) -> bool {
        self.pool.remove(&instance_id).is_some()
    }

    /// Remove all breaker records. Returns the number cleared.
    pub fn clear_all(&mut self) -> usize {
        let count = self.pool.len();
        self.pool.clear();
        count
    }

    /// IDs of all currently-open instances, ascending.
    #[must_use]
    pub fn get_open_instance_ids(&self) -> Vec<i64> {
        self.pool
            .iter()
            .filter(|(_, state)| state.is_open())
            .map(|(instance_id, _)| *instance_id)
            .collect()
    }
}

fn compute_timeout(base_timeout: f64, max_timeout: f64, trip_count: u64) -> f64 {
    let exponent = trip_count.saturating_sub(1).min(u64::from(u32::MAX)) as i32;
    (base_timeout * 2.0_f64.powi(exponent)).min(max_timeout)
}
