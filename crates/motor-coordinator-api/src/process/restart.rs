// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Restart rate limiting (`daemon/subprocess_supervisor.py`).
//!
//! The supervisor checks every managed child on a fixed interval. A child that
//! is not running is restarted at most **5 times per rolling 60 seconds**;
//! beyond the limit the supervisor logs
//! `Restart limit exceeded for <process key>` and leaves that child alone.
//! The limit is measured per child name, so one thrashing worker cannot stop
//! the other roles from recovering ("超限只记 ERROR 不连坐").

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

/// Maximum restarts inside [`RESTART_WINDOW`].
pub const MAX_RESTART_PER_MINUTE: usize = 5;
/// Rolling window for [`MAX_RESTART_PER_MINUTE`].
pub const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// Injectable monotonic clock (nanoseconds).
pub type ClockFn = Box<dyn Fn() -> u64>;

/// Sliding-window restart limiter for one child.
#[derive(Debug)]
pub struct RestartLimiter {
    max: usize,
    window_ns: u64,
    timestamps: VecDeque<u64>,
}

impl RestartLimiter {
    /// Limiter with the Python defaults (5 per 60 s).
    #[must_use]
    pub fn new() -> Self {
        Self::with_limit(MAX_RESTART_PER_MINUTE, RESTART_WINDOW)
    }

    /// Limiter with an explicit bound and window.
    #[must_use]
    pub fn with_limit(max: usize, window: Duration) -> Self {
        Self {
            max,
            window_ns: window.as_nanos() as u64,
            timestamps: VecDeque::new(),
        }
    }

    /// Record one restart at `now_ns`.
    pub fn record(&mut self, now_ns: u64) {
        self.timestamps.push_back(now_ns);
    }

    /// Whether another restart fits in the window ending at `now_ns`.
    #[must_use]
    pub fn can_restart(&mut self, now_ns: u64) -> bool {
        self.prune(now_ns);
        self.timestamps.len() < self.max
    }

    /// Restarts recorded inside the current window.
    #[must_use]
    pub fn count(&mut self, now_ns: u64) -> usize {
        self.prune(now_ns);
        self.timestamps.len()
    }

    fn prune(&mut self, now_ns: u64) {
        let cutoff = now_ns.saturating_sub(self.window_ns);
        while let Some(oldest) = self.timestamps.front() {
            if *oldest < cutoff {
                self.timestamps.pop_front();
            } else {
                break;
            }
        }
    }
}

impl Default for RestartLimiter {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of one supervision round for a single child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartOutcome {
    /// The child was running; nothing to do.
    Running,
    /// The child was restarted.
    Restarted,
    /// The child was restarted but the restart failed.
    RestartFailed,
    /// The child exceeded the per-minute restart limit.
    LimitExceeded,
}

/// Per-child restart supervision.
pub struct RestartSupervisor {
    limits: BTreeMap<String, RestartLimiter>,
    clock_ns: ClockFn,
}

impl std::fmt::Debug for RestartSupervisor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RestartSupervisor")
            .field("children", &self.limits.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl RestartSupervisor {
    /// Supervisor using the Python defaults and a monotonic clock.
    #[must_use]
    pub fn new() -> Self {
        Self {
            limits: BTreeMap::new(),
            clock_ns: Box::new(default_clock_ns),
        }
    }

    /// Inject the clock (tests drive the rolling window deterministically).
    #[must_use]
    pub fn with_clock(mut self, clock_ns: ClockFn) -> Self {
        self.clock_ns = clock_ns;
        self
    }

    /// Run one supervision round for `name`.
    ///
    /// `restart` is only invoked when the child is down and the limit admits
    /// another attempt; a successful restart is recorded against the window.
    pub fn supervise(
        &mut self,
        name: &str,
        running: bool,
        restart: &mut dyn FnMut() -> bool,
        log: &mut dyn FnMut(String),
    ) -> RestartOutcome {
        if running {
            return RestartOutcome::Running;
        }
        let now = (self.clock_ns)();
        let limiter = self.limits.entry(name.to_string()).or_default();
        if !limiter.can_restart(now) {
            log(format!("Restart limit exceeded for {name}"));
            return RestartOutcome::LimitExceeded;
        }
        if restart() {
            limiter.record(now);
            RestartOutcome::Restarted
        } else {
            RestartOutcome::RestartFailed
        }
    }

    /// Restarts recorded for `name` inside the current window.
    #[must_use]
    pub fn restart_count(&mut self, name: &str) -> usize {
        let now = (self.clock_ns)();
        self.limits
            .get_mut(name)
            .map_or(0, |limiter| limiter.count(now))
    }
}

impl Default for RestartSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

fn default_clock_ns() -> u64 {
    crate::role_shm::monotonic_ns()
}
