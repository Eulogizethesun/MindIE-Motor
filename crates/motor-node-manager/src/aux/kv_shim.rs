// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! KV payload supervision (`memcache/lifecycle.py`, `mooncake/lifecycle.py`).
//!
//! The payload is a bare third-party process, so the supervisor only owns the
//! spawn/health/restart decisions: a payload that exits inside the startup
//! grace window is a start failure, a stop is `SIGKILL` + bounded wait (5s),
//! and the mooncake store keeps a *desired running* intent so a failed start
//! is retried on the next monitor tick instead of being abandoned.

use std::time::Duration;

use crate::supervisor::{CommandSpec, ProcessSpawner, SpawnedProcess, WaitOutcome};

/// Stop timeout after `SIGKILL` (`wait(timeout=5.0)` in both lifecycles).
pub const KILL_WAIT_TIMEOUT_SEC: f64 = 5.0;

/// Result of [`KvShimSupervisor::start`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShimStartOutcome {
    /// The payload was spawned and survived the startup grace window.
    Started,
    /// An identical payload is already alive; nothing was spawned.
    AlreadyRunning,
}

/// Result of [`KvShimSupervisor::stop`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShimStopOutcome {
    /// The payload exited inside the wait timeout.
    Stopped,
    /// No payload handle was held.
    NotRunning,
    /// The payload did not exit within the bounded wait.
    TimedOut,
}

/// Result of one monitor tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShimHealth {
    /// The store intent is false: nothing should run.
    NotDesired,
    /// The payload is alive.
    Alive,
    /// The payload was dead and has been restarted.
    Restarted,
    /// The payload is dead but restarts are disabled.
    Disarmed,
    /// The dead payload could not be restarted (reason).
    RestartFailed(String),
}

/// One supervised KV payload process.
#[derive(Debug)]
pub struct KvShimSupervisor<P: ProcessSpawner> {
    name: String,
    spawner: P,
    process: Option<P::Process>,
    desired_running: bool,
    retry_failed_start: bool,
    startup_grace: Duration,
    kill_timeout: Duration,
}

impl<P: ProcessSpawner> KvShimSupervisor<P> {
    /// Build a supervisor.
    ///
    /// `retry_failed_start` mirrors the mooncake intent flag: `true` keeps the
    /// desired-running intent after a failed start so the next monitor tick
    /// retries; `false` (memcache LocalService) clears it.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        spawner: P,
        retry_failed_start: bool,
        startup_grace: Duration,
    ) -> Self {
        Self {
            name: name.into(),
            spawner,
            process: None,
            desired_running: false,
            retry_failed_start,
            startup_grace,
            kill_timeout: Duration::from_secs_f64(KILL_WAIT_TIMEOUT_SEC),
        }
    }

    /// Test seam: override the stop wait timeout.
    pub fn set_kill_timeout(&mut self, timeout: Duration) {
        self.kill_timeout = timeout;
    }

    /// Payload name used in errors.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether an intent to run is recorded.
    #[must_use]
    pub fn desired_running(&self) -> bool {
        self.desired_running
    }

    /// Start the payload unless it is already alive.
    ///
    /// # Errors
    /// Spawn failures and an exit observed inside the startup grace window.
    pub fn start(&mut self, spec: &CommandSpec) -> Result<ShimStartOutcome, String> {
        if self.is_alive() {
            self.desired_running = true;
            return Ok(ShimStartOutcome::AlreadyRunning);
        }
        self.desired_running = true;
        let mut process = match self.spawner.spawn(spec) {
            Ok(process) => process,
            Err(error) => {
                if !self.retry_failed_start {
                    self.desired_running = false;
                }
                return Err(format!("failed to start {}: {error:?}", self.name));
            }
        };
        std::thread::sleep(self.startup_grace);
        if let Some(code) = process.poll() {
            if !self.retry_failed_start {
                self.desired_running = false;
            }
            return Err(format!("{} exited immediately with code {code}", self.name));
        }
        self.process = Some(process);
        Ok(ShimStartOutcome::Started)
    }

    /// Whether a supervised payload is still running.
    pub fn is_alive(&mut self) -> bool {
        match self.process.as_mut() {
            Some(process) => process.poll().is_none(),
            None => false,
        }
    }

    /// Drop the process handle after an observed death (non-blocking reap).
    pub fn mark_dead(&mut self) {
        if let Some(process) = self.process.as_mut() {
            let _ = process.poll();
        }
        self.process = None;
    }

    /// `SIGKILL` the payload and wait at most [`KILL_WAIT_TIMEOUT_SEC`].
    pub fn stop(&mut self) -> ShimStopOutcome {
        self.desired_running = false;
        let Some(mut process) = self.process.take() else {
            return ShimStopOutcome::NotRunning;
        };
        process.kill_group();
        match process.wait(self.kill_timeout) {
            WaitOutcome::Exited => ShimStopOutcome::Stopped,
            WaitOutcome::TimedOut => {
                tracing::warn!(
                    component = %self.name,
                    "{} did not terminate in time after SIGKILL",
                    self.name
                );
                ShimStopOutcome::TimedOut
            }
        }
    }

    /// Restart the payload in place when it should be running but is not.
    pub fn health_check(&mut self, spec: &CommandSpec, restart_managed: bool) -> ShimHealth {
        if !self.desired_running {
            return ShimHealth::NotDesired;
        }
        if self.is_alive() {
            return ShimHealth::Alive;
        }
        tracing::warn!(
            component = %self.name,
            restart_managed,
            "{} is not running",
            self.name
        );
        self.mark_dead();
        if !restart_managed {
            if !self.retry_failed_start {
                self.desired_running = false;
            }
            return ShimHealth::Disarmed;
        }
        match self.start(spec) {
            Ok(_) => ShimHealth::Restarted,
            Err(error) => ShimHealth::RestartFailed(error),
        }
    }
}
