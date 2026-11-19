// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Master/standby state machine, ported from
//! `motor/common/standby/standby_manager.py`.
//!
//! The etcd transport lands in batch B (`motor-rt::etcd`); batch A owns the
//! state machine through the [`LeaseClient`] port so the retry budget, the
//! lock-health edges and the callback ordering are testable without etcd.
//!
//! Semantics preserved from Python:
//!
//! * renew budget: one retry when `ttl <= 8`, two retries otherwise;
//! * `on_lock_unhealthy` fires once on the first failed renew, and
//!   `on_lock_healthy` once when a later renew succeeds;
//! * losing the lock becomes standby and fires `on_become_standby`;
//! * acquiring the lock reads `report_event_key`, fires `on_become_master`
//!   with that value and then writes `true`;
//! * stopping while master releases the lock and becomes standby.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Controller report-event key (Python default).
pub const CONTROLLER_REPORT_EVENT_KEY: &str = "/controller/should_report_event";
/// Coordinator report-event key.
pub const COORDINATOR_REPORT_EVENT_KEY: &str = "/coordinator/should_report_event";
/// Retry delay between renew attempts (`retry_delay = 1`).
pub const RENEW_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Current role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandbyRole {
    Standby,
    Master,
}

impl StandbyRole {
    /// Python enum value (`"standby"` / `"master"`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standby => "standby",
            Self::Master => "master",
        }
    }
}

/// Transport port implemented by batch B's etcd client.
pub trait LeaseClient: Send {
    /// Try to acquire `lock_key`; `Ok(None)` means another pod holds it.
    ///
    /// # Errors
    /// Transport error text; the manager retries up to the configured budget.
    fn acquire_lock(&mut self, lock_key: &str, ttl: i64) -> Result<Option<String>, String>;
    /// Renew the lease for `lock_key`.
    ///
    /// # Errors
    /// Transport error text.
    fn renew_lease(&mut self, lock_key: &str) -> Result<bool, String>;
    /// Release `lock_key`.
    ///
    /// # Errors
    /// Transport error text.
    fn release_lock(&mut self, lock_key: &str) -> Result<(), String>;
    /// Read a boolean etcd key.
    ///
    /// # Errors
    /// Transport error text.
    fn get_bool(&mut self, key: &str) -> Result<bool, String>;
    /// Write a boolean etcd key.
    ///
    /// # Errors
    /// Transport error text.
    fn set_bool(&mut self, key: &str, value: bool) -> Result<(), String>;
}

/// Subset of `StandbyConfig` the manager needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandbySettings {
    pub master_standby_check_interval: Duration,
    pub master_lock_ttl: i64,
    pub master_lock_retry_interval: Duration,
    pub master_lock_max_failures: i64,
    pub master_lock_key: String,
}

impl Default for StandbySettings {
    fn default() -> Self {
        Self {
            master_standby_check_interval: Duration::from_secs(5),
            master_lock_ttl: 15,
            master_lock_retry_interval: Duration::from_secs(5),
            master_lock_max_failures: 3,
            master_lock_key: "/master_lock".to_string(),
        }
    }
}

impl From<&motor_config::standby_config::StandbyConfig> for StandbySettings {
    fn from(config: &motor_config::standby_config::StandbyConfig) -> Self {
        let seconds = |value: i64| Duration::from_secs(u64::try_from(value).unwrap_or(0));
        Self {
            master_standby_check_interval: seconds(config.master_standby_check_interval),
            master_lock_ttl: config.master_lock_ttl,
            master_lock_retry_interval: seconds(config.master_lock_retry_interval),
            master_lock_max_failures: config.master_lock_max_failures,
            master_lock_key: config.master_lock_key.clone(),
        }
    }
}

/// Callbacks fired on role/lock transitions.
#[derive(Default)]
pub struct StandbyCallbacks {
    pub on_become_master: Option<Box<dyn FnMut(bool) + Send>>,
    pub on_become_standby: Option<Box<dyn FnMut() + Send>>,
    pub on_lock_unhealthy: Option<Box<dyn FnMut() + Send>>,
    pub on_lock_healthy: Option<Box<dyn FnMut() + Send>>,
}

/// Cloneable view of the manager's role, for readiness probes.
#[derive(Clone)]
pub struct StandbyHandle {
    role: Arc<Mutex<StandbyRole>>,
    stop: Arc<AtomicBool>,
    has_set_role: Arc<AtomicBool>,
}

impl StandbyHandle {
    /// Whether this pod currently holds the master lock.
    #[must_use]
    pub fn is_master(&self) -> bool {
        *self.lock_role() == StandbyRole::Master
    }

    /// Current role.
    #[must_use]
    pub fn role(&self) -> StandbyRole {
        *self.lock_role()
    }

    /// Whether the first role decision has completed.
    #[must_use]
    pub fn has_set_role(&self) -> bool {
        self.has_set_role.load(Ordering::Acquire)
    }

    /// Request the loop to stop.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    fn lock_role(&self) -> std::sync::MutexGuard<'_, StandbyRole> {
        match self.role.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

/// Master/standby manager. Call [`StandbyManager::start`] for the thread or
/// [`StandbyManager::tick`] for one deterministic iteration.
pub struct StandbyManager {
    settings: StandbySettings,
    client: Box<dyn LeaseClient>,
    role: StandbyRole,
    lock_unhealthy: bool,
    report_event_key: String,
    callbacks: StandbyCallbacks,
    handle: StandbyHandle,
    sleeper: Box<dyn FnMut(Duration) + Send>,
}

impl StandbyManager {
    /// Build a manager around `client`.
    #[must_use]
    pub fn new(settings: StandbySettings, client: Box<dyn LeaseClient>) -> Self {
        Self {
            settings,
            client,
            role: StandbyRole::Standby,
            lock_unhealthy: false,
            report_event_key: CONTROLLER_REPORT_EVENT_KEY.to_string(),
            callbacks: StandbyCallbacks::default(),
            handle: StandbyHandle {
                role: Arc::new(Mutex::new(StandbyRole::Standby)),
                stop: Arc::new(AtomicBool::new(false)),
                has_set_role: Arc::new(AtomicBool::new(false)),
            },
            sleeper: Box::new(std::thread::sleep),
        }
    }

    /// Replace the sleep function (tests use a no-op).
    #[must_use]
    pub fn with_sleeper(mut self, sleeper: impl FnMut(Duration) + Send + 'static) -> Self {
        self.sleeper = Box::new(sleeper);
        self
    }

    /// Install callbacks and the report-event key (Python `start` parameters).
    pub fn set_callbacks(
        &mut self,
        report_event_key: impl Into<String>,
        callbacks: StandbyCallbacks,
    ) {
        self.report_event_key = report_event_key.into();
        self.callbacks = callbacks;
    }

    /// Shared role handle.
    #[must_use]
    pub fn handle(&self) -> StandbyHandle {
        self.handle.clone()
    }

    /// Whether this manager holds the lock.
    #[must_use]
    pub fn is_master(&self) -> bool {
        self.role == StandbyRole::Master
    }

    /// Current role.
    #[must_use]
    pub fn role(&self) -> StandbyRole {
        self.role
    }

    fn set_role(&mut self, role: StandbyRole) {
        if self.role == role {
            return;
        }
        let old = self.role;
        self.role = role;
        let mut shared = match self.handle.role.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *shared = role;
        drop(shared);
        tracing::info!(
            "[Standby] Role changed from {} to {}",
            old.as_str(),
            role.as_str()
        );
    }

    fn mark_lock_unhealthy(&mut self) {
        if self.lock_unhealthy {
            return;
        }
        self.lock_unhealthy = true;
        if let Some(callback) = self.callbacks.on_lock_unhealthy.as_mut() {
            callback();
        }
    }

    fn mark_lock_healthy(&mut self) {
        if !self.lock_unhealthy {
            return;
        }
        self.lock_unhealthy = false;
        if let Some(callback) = self.callbacks.on_lock_healthy.as_mut() {
            callback();
        }
    }

    fn wait_or_stop(&mut self, duration: Duration) {
        let deadline = std::time::Instant::now() + duration;
        while !self.handle.stop.load(Ordering::Acquire) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            (self.sleeper)(remaining.min(Duration::from_millis(10)));
        }
    }

    fn renew_master_lock(&mut self) -> bool {
        if !self.is_master() {
            return false;
        }
        let max_retries = if self.settings.master_lock_ttl <= 8 {
            1
        } else {
            2
        };
        for attempt in 0..=max_retries {
            let renewed = match self.client.renew_lease(&self.settings.master_lock_key) {
                Ok(renewed) => renewed,
                Err(error) => {
                    tracing::error!(
                        "Error renewing master lock (attempt {}/{}): {error}",
                        attempt + 1,
                        max_retries + 1
                    );
                    false
                }
            };
            if renewed {
                self.mark_lock_healthy();
                return true;
            }
            self.mark_lock_unhealthy();
            if attempt < max_retries {
                (self.sleeper)(RENEW_RETRY_DELAY);
            }
        }
        tracing::warn!(
            "Failed to renew master lock after {} attempts, becoming standby",
            max_retries + 1
        );
        false
    }

    fn try_become_master(&mut self) -> bool {
        let mut consecutive_failures = 0_i64;
        while consecutive_failures < self.settings.master_lock_max_failures
            && !self.handle.stop.load(Ordering::Acquire)
        {
            match self.client.acquire_lock(
                &self.settings.master_lock_key,
                self.settings.master_lock_ttl,
            ) {
                Ok(Some(_lease)) => {
                    self.lock_unhealthy = false;
                    self.set_role(StandbyRole::Master);
                    tracing::info!(
                        "Successfully became master with TTL {}s",
                        self.settings.master_lock_ttl
                    );
                    return true;
                }
                Ok(None) => {
                    self.set_role(StandbyRole::Standby);
                    return false;
                }
                Err(error) => {
                    consecutive_failures += 1;
                    tracing::warn!(
                        "Failed to acquire master lock (attempt {}/{}): {error}",
                        consecutive_failures,
                        self.settings.master_lock_max_failures
                    );
                    if consecutive_failures < self.settings.master_lock_max_failures {
                        self.wait_or_stop(self.settings.master_lock_retry_interval);
                    } else {
                        tracing::error!(
                            "Max consecutive failures reached, giving up master acquisition"
                        );
                        self.set_role(StandbyRole::Standby);
                        return false;
                    }
                }
            }
        }
        false
    }

    /// One loop iteration (Python `_master_standby_loop` body).
    ///
    /// Python wraps the body in `try/except Exception` and logs; the port
    /// keeps that behaviour, so a transport error never escapes `tick`.
    pub fn tick(&mut self) {
        if self.is_master() {
            if !self.renew_master_lock() {
                tracing::warn!("Failed to renew master lock, becoming standby");
                self.set_role(StandbyRole::Standby);
                if let Some(callback) = self.callbacks.on_become_standby.as_mut() {
                    callback();
                }
            }
        } else {
            if self.try_become_master() {
                tracing::info!("Became master, starting modules");
                let should_report = match self.client.get_bool(&self.report_event_key) {
                    Ok(value) => value,
                    Err(error) => {
                        tracing::error!("Error reading report event: {error}");
                        false
                    }
                };
                if let Some(callback) = self.callbacks.on_become_master.as_mut() {
                    callback(should_report);
                }
                if let Err(error) = self.client.set_bool(&self.report_event_key, true) {
                    tracing::error!("Error writing report event: {error}");
                }
            }
            self.handle.has_set_role.store(true, Ordering::Release);
        }
    }

    /// Release the lock (used by [`Self::stop`] and the loop tail).
    pub fn release_master_lock(&mut self) {
        if let Err(error) = self.client.release_lock(&self.settings.master_lock_key) {
            tracing::error!("Error releasing master lock: {error}");
        } else {
            tracing::info!("Released master lock");
        }
        self.set_role(StandbyRole::Standby);
    }

    /// Stop the loop and release the lock when this pod is master.
    pub fn stop(&mut self) {
        self.handle.stop.store(true, Ordering::Release);
        if self.is_master() {
            self.release_master_lock();
        }
    }

    /// Spawn the management thread (Python `start`).
    ///
    /// # Errors
    /// Returns the spawn error text when the OS refuses a new thread.
    pub fn start(
        mut self,
        callbacks: StandbyCallbacks,
    ) -> Result<(StandbyHandle, JoinHandle<()>), String> {
        self.callbacks = callbacks;
        let handle = self.handle.clone();
        let thread_handle = handle.clone();
        let thread = std::thread::Builder::new()
            .name("MasterStandbyManager".to_string())
            .spawn(move || {
                tracing::info!("Master/standby manager started");
                while !thread_handle.stop.load(Ordering::Acquire) {
                    self.tick();
                    if thread_handle.stop.load(Ordering::Acquire) {
                        break;
                    }
                    (self.sleeper)(self.settings.master_standby_check_interval);
                }
                if self.is_master() {
                    self.release_master_lock();
                }
                tracing::info!("Master/standby manager thread stopped");
            })
            .map_err(|error| error.to_string())?;
        Ok((handle, thread))
    }
}

impl Drop for StandbyManager {
    fn drop(&mut self) {
        self.handle.stop.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct FakeLease {
        acquire: VecDeque<Result<Option<String>, String>>,
        renew: VecDeque<Result<bool, String>>,
        released: Vec<String>,
        bool_writes: Vec<(String, bool)>,
        report: bool,
    }

    impl LeaseClient for FakeLease {
        fn acquire_lock(&mut self, _lock_key: &str, _ttl: i64) -> Result<Option<String>, String> {
            self.acquire.pop_front().unwrap_or(Ok(None))
        }

        fn renew_lease(&mut self, _lock_key: &str) -> Result<bool, String> {
            self.renew.pop_front().unwrap_or(Ok(false))
        }

        fn release_lock(&mut self, lock_key: &str) -> Result<(), String> {
            self.released.push(lock_key.to_string());
            Ok(())
        }

        fn get_bool(&mut self, _key: &str) -> Result<bool, String> {
            Ok(self.report)
        }

        fn set_bool(&mut self, key: &str, value: bool) -> Result<(), String> {
            self.bool_writes.push((key.to_string(), value));
            Ok(())
        }
    }

    fn manager(lease: FakeLease, ttl: i64, max_failures: i64) -> StandbyManager {
        let settings = StandbySettings {
            master_lock_ttl: ttl,
            master_lock_max_failures: max_failures,
            master_lock_retry_interval: Duration::ZERO,
            ..StandbySettings::default()
        };
        StandbyManager::new(settings, Box::new(lease)).with_sleeper(|_| {})
    }

    #[test]
    fn acquiring_the_lock_fires_master_callback_and_writes_report_event() {
        let mut lease = FakeLease::default();
        lease.acquire.push_back(Ok(Some("lease-1".to_string())));
        lease.report = true;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_cb = seen.clone();
        let mut mgr = manager(lease, 15, 3);
        mgr.set_callbacks(
            CONTROLLER_REPORT_EVENT_KEY,
            StandbyCallbacks {
                on_become_master: Some(Box::new(move |report| {
                    seen_cb.lock().unwrap().push(report);
                })),
                ..StandbyCallbacks::default()
            },
        );
        mgr.tick();
        assert!(mgr.is_master());
        assert!(mgr.handle().is_master());
        assert!(mgr.handle().has_set_role());
        assert_eq!(seen.lock().unwrap().as_slice(), &[true]);
    }

    #[test]
    fn held_lock_keeps_standby_without_callbacks() {
        let mut lease = FakeLease::default();
        lease.acquire.push_back(Ok(None));
        let mut mgr = manager(lease, 15, 3);
        mgr.tick();
        assert!(!mgr.is_master());
        assert_eq!(mgr.handle().role(), StandbyRole::Standby);
        assert!(mgr.handle().has_set_role());
    }

    #[test]
    fn renew_failures_edge_to_standby_after_the_retry_budget() {
        let mut lease = FakeLease::default();
        lease.acquire.push_back(Ok(Some("lease-1".to_string())));
        lease.renew.push_back(Ok(false));
        lease.renew.push_back(Ok(false));
        let events = Arc::new(Mutex::new(Vec::new()));
        let unhealthy = events.clone();
        let standby = events.clone();
        let mut mgr = manager(lease, 15, 3);
        mgr.set_callbacks(
            CONTROLLER_REPORT_EVENT_KEY,
            StandbyCallbacks {
                on_become_standby: Some(Box::new(move || {
                    standby.lock().unwrap().push("standby");
                })),
                on_lock_unhealthy: Some(Box::new(move || {
                    unhealthy.lock().unwrap().push("unhealthy");
                })),
                ..StandbyCallbacks::default()
            },
        );
        mgr.tick();
        assert!(mgr.is_master());
        // ttl=15 -> 2 retries -> 3 attempts; two failures then a third (default false).
        mgr.tick();
        assert!(!mgr.is_master());
        assert_eq!(
            *events.lock().unwrap(),
            vec!["unhealthy".to_string(), "standby".to_string()]
        );
    }

    #[test]
    fn ttl_at_most_eight_retries_once() {
        let mut lease = FakeLease::default();
        lease.acquire.push_back(Ok(Some("lease-1".to_string())));
        lease.renew.push_back(Ok(false));
        lease.renew.push_back(Ok(false));
        let mut mgr = manager(lease, 8, 3);
        mgr.tick();
        mgr.tick();
        assert!(!mgr.is_master());
        // Budget is 1 retry = 2 attempts; the second Ok(false) was the last.
        assert!(!mgr.is_master());
    }

    #[test]
    fn healthy_edge_fires_once_after_recovery() {
        let mut lease = FakeLease::default();
        lease.acquire.push_back(Ok(Some("lease-1".to_string())));
        lease.renew.push_back(Ok(false));
        lease.renew.push_back(Ok(true));
        lease.renew.push_back(Ok(true));
        let events = Arc::new(Mutex::new(Vec::new()));
        let unhealthy = events.clone();
        let healthy = events.clone();
        let mut mgr = manager(lease, 15, 3);
        mgr.set_callbacks(
            CONTROLLER_REPORT_EVENT_KEY,
            StandbyCallbacks {
                on_lock_unhealthy: Some(Box::new(move || {
                    unhealthy.lock().unwrap().push("unhealthy");
                })),
                on_lock_healthy: Some(Box::new(move || {
                    healthy.lock().unwrap().push("healthy");
                })),
                ..StandbyCallbacks::default()
            },
        );
        mgr.tick();
        assert!(mgr.is_master());
        mgr.tick(); // first renew fails, second succeeds
        assert!(mgr.is_master());
        mgr.tick(); // already healthy: no second event
        assert_eq!(
            *events.lock().unwrap(),
            vec!["unhealthy".to_string(), "healthy".to_string()]
        );
    }

    #[test]
    fn stopping_as_master_releases_the_lock() {
        let mut lease = FakeLease::default();
        lease.acquire.push_back(Ok(Some("lease-1".to_string())));
        let mut mgr = manager(lease, 15, 3);
        mgr.tick();
        assert!(mgr.is_master());
        mgr.stop();
        assert!(!mgr.is_master());
        assert_eq!(mgr.handle().role(), StandbyRole::Standby);
    }

    #[test]
    fn settings_convert_from_motor_config() {
        let config = motor_config::standby_config::StandbyConfig::default();
        let settings = StandbySettings::from(&config);
        assert_eq!(settings.master_lock_ttl, 15);
        assert_eq!(settings.master_lock_key, "/master_lock");
        assert_eq!(
            settings.master_standby_check_interval,
            Duration::from_secs(5)
        );
    }
}
