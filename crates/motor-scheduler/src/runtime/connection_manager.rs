// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduler client connection lifecycle (`scheduler_connection_manager.py`).
//!
//! * `connect()` tries up to three times, one second apart, and never fails the
//!   caller: a service must be able to finish starting with the scheduler down.
//! * once the retry budget is exhausted a background retry keeps attempting at
//!   `reconnect_interval` (default 5s) until it succeeds or `disconnect()` runs.
//! * `disconnect()` is idempotent and only acts on the first call.
//! * `client()` exposes the connector only while connected.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Number of synchronous connect attempts (`_CONNECT_MAX_RETRIES`).
pub const CONNECT_MAX_RETRIES: usize = 3;
/// Delay between synchronous attempts (`_CONNECT_RETRY_SLEEP`).
pub const CONNECT_RETRY_SLEEP: Duration = Duration::from_secs(1);
/// Default background reconnect interval (`_reconnect_interval` fallback).
pub const DEFAULT_RECONNECT_INTERVAL: Duration = Duration::from_secs(5);
/// Sleep slice used to stay responsive to `disconnect()`.
const SHUTDOWN_POLL_SLICE: Duration = Duration::from_millis(10);

/// Something that can establish and tear down a scheduler connection.
pub trait Connector: Send + 'static {
    /// Attempt one connect. `true` means "connected".
    fn connect(&mut self) -> bool;
    /// Tear the connection down; must be safe to call when not connected.
    fn disconnect(&mut self);
}

/// Connect/retry timing knobs (tests shrink them; production uses defaults).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectTimings {
    pub retries: usize,
    pub retry_delay: Duration,
    pub reconnect_interval: Duration,
}

impl Default for ConnectTimings {
    fn default() -> Self {
        Self {
            retries: CONNECT_MAX_RETRIES,
            retry_delay: CONNECT_RETRY_SLEEP,
            reconnect_interval: DEFAULT_RECONNECT_INTERVAL,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Owns one connector and its reconnect lifecycle.
pub struct ConnectionManager<C: Connector> {
    connector: Arc<Mutex<C>>,
    timings: ConnectTimings,
    connected: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl<C: Connector> ConnectionManager<C> {
    /// New manager with the frozen default timings.
    pub fn new(connector: C) -> Self {
        Self::with_timings(connector, ConnectTimings::default())
    }

    /// New manager with explicit timings.
    pub fn with_timings(connector: C, timings: ConnectTimings) -> Self {
        Self {
            connector: Arc::new(Mutex::new(connector)),
            timings,
            connected: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }

    /// Whether the client is currently connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// The connector while connected; `None` otherwise (`get_client`).
    #[must_use]
    pub fn client(&self) -> Option<Arc<Mutex<C>>> {
        if self.is_connected() {
            Some(Arc::clone(&self.connector))
        } else {
            None
        }
    }

    /// Run the synchronous retry budget.
    ///
    /// Returns `true` when connected. On exhaustion the background reconnect is
    /// started and the method returns `false` without raising.
    pub fn connect(&mut self) -> bool {
        if self.is_connected() {
            return true;
        }
        self.shutdown.store(false, Ordering::Release);
        let retries = self.timings.retries.max(1);
        for attempt in 0..retries {
            let connected = lock(&self.connector).connect();
            if connected {
                self.connected.store(true, Ordering::Release);
                return true;
            }
            if attempt + 1 < retries && !self.timings.retry_delay.is_zero() {
                thread::sleep(self.timings.retry_delay);
            }
        }
        self.start_background_reconnect();
        false
    }

    /// Connect only when not already connected (`ensure_connected`).
    pub fn ensure_connected(&mut self) -> bool {
        if self.is_connected() {
            true
        } else {
            self.connect()
        }
    }

    /// Stop the background retry and disconnect the connector (idempotent).
    pub fn disconnect(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if !self.is_connected() {
            return;
        }
        lock(&self.connector).disconnect();
        self.connected.store(false, Ordering::Release);
    }

    fn start_background_reconnect(&mut self) {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return;
        }
        let connector = Arc::clone(&self.connector);
        let connected = Arc::clone(&self.connected);
        let shutdown = Arc::clone(&self.shutdown);
        let interval = self.timings.reconnect_interval;
        self.worker = Some(
            thread::Builder::new()
                .name("motor-scheduler-reconnect".to_string())
                .spawn(move || {
                    // Python sleeps first, then retries; a successful connect
                    // ends the loop and leaves the flag set for `client()`.
                    loop {
                        let mut waited = Duration::ZERO;
                        while waited < interval {
                            if shutdown.load(Ordering::Acquire) {
                                return;
                            }
                            let slice = SHUTDOWN_POLL_SLICE.min(interval - waited);
                            thread::sleep(slice);
                            waited += slice;
                        }
                        if shutdown.load(Ordering::Acquire) {
                            return;
                        }
                        if lock(&connector).connect() {
                            connected.store(true, Ordering::Release);
                            return;
                        }
                    }
                })
                .expect("failed to spawn scheduler reconnect thread"),
        );
    }
}

impl<C: Connector> Drop for ConnectionManager<C> {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Concrete connector over the blocking DEALER transport.
#[cfg(feature = "runtime")]
pub struct DealerConnector {
    address: String,
    config: super::bindings::DealerConfig,
    client: Option<super::bindings::DealerClient>,
}

#[cfg(feature = "runtime")]
impl DealerConnector {
    /// Connector for `address` with the given per-request timeout.
    #[must_use]
    pub fn new(address: impl Into<String>, config: super::bindings::DealerConfig) -> Self {
        Self {
            address: address.into(),
            config,
            client: None,
        }
    }

    /// The live client, when connected.
    #[must_use]
    pub fn client(&self) -> Option<&super::bindings::DealerClient> {
        self.client.as_ref()
    }
}

#[cfg(feature = "runtime")]
impl Connector for DealerConnector {
    fn connect(&mut self) -> bool {
        match super::bindings::DealerClient::connect(&self.address, self.config) {
            Ok(client) => {
                self.client = Some(client);
                true
            }
            Err(_) => false,
        }
    }

    fn disconnect(&mut self) {
        if let Some(client) = self.client.take() {
            client.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Fails a fixed number of times, then succeeds; counts every attempt.
    struct FakeConnector {
        failures_left: Arc<AtomicUsize>,
        attempts: Arc<AtomicUsize>,
        disconnects: Arc<AtomicUsize>,
    }

    impl FakeConnector {
        fn new(failures: usize) -> Self {
            Self {
                failures_left: Arc::new(AtomicUsize::new(failures)),
                attempts: Arc::new(AtomicUsize::new(0)),
                disconnects: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl Connector for FakeConnector {
        fn connect(&mut self) -> bool {
            self.attempts.fetch_add(1, Ordering::AcqRel);
            let remaining = self.failures_left.load(Ordering::Acquire);
            if remaining == 0 {
                return true;
            }
            self.failures_left.store(remaining - 1, Ordering::Release);
            false
        }

        fn disconnect(&mut self) {
            self.disconnects.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn fast_timings() -> ConnectTimings {
        ConnectTimings {
            retries: 3,
            retry_delay: Duration::ZERO,
            reconnect_interval: Duration::from_millis(20),
        }
    }

    #[test]
    fn connect_succeeds_inside_the_retry_budget() {
        let connector = FakeConnector::new(2);
        let attempts = Arc::clone(&connector.attempts);
        let mut manager = ConnectionManager::with_timings(connector, fast_timings());
        assert!(manager.connect());
        assert_eq!(attempts.load(Ordering::Acquire), 3);
        assert!(manager.client().is_some());
    }

    #[test]
    fn exhausted_budget_starts_background_reconnect() {
        let connector = FakeConnector::new(usize::MAX);
        let attempts = Arc::clone(&connector.attempts);
        let mut manager = ConnectionManager::with_timings(connector, fast_timings());
        assert!(!manager.connect());
        let after_budget = attempts.load(Ordering::Acquire);
        assert_eq!(after_budget, 3);
        assert!(!manager.is_connected());
        assert!(manager.client().is_none());

        // The background thread retries once and gives up on this fake; allow it
        // to run, then shut it down deterministically.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while attempts.load(Ordering::Acquire) == after_budget
            && std::time::Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(attempts.load(Ordering::Acquire) > after_budget);
        manager.disconnect();
    }

    #[test]
    fn background_reconnect_flips_connected_when_it_succeeds() {
        let connector = FakeConnector::new(3); // budget exactly exhausted
        let attempts = Arc::clone(&connector.attempts);
        let mut manager = ConnectionManager::with_timings(connector, fast_timings());
        assert!(!manager.connect());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !manager.is_connected() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(manager.is_connected());
        assert_eq!(attempts.load(Ordering::Acquire), 4);
        manager.disconnect();
    }

    #[test]
    fn disconnect_is_idempotent_and_clears_client() {
        let connector = FakeConnector::new(0);
        let disconnects = Arc::clone(&connector.disconnects);
        let mut manager = ConnectionManager::with_timings(connector, fast_timings());
        manager.connect();
        assert!(manager.client().is_some());
        manager.disconnect();
        manager.disconnect();
        assert!(!manager.is_connected());
        assert!(manager.client().is_none());
        assert_eq!(disconnects.load(Ordering::Acquire), 1);
    }

    #[test]
    fn ensure_connected_reuses_an_existing_connection() {
        let connector = FakeConnector::new(0);
        let attempts = Arc::clone(&connector.attempts);
        let mut manager = ConnectionManager::with_timings(connector, fast_timings());
        assert!(manager.ensure_connected());
        assert!(manager.ensure_connected());
        assert_eq!(attempts.load(Ordering::Acquire), 1);
    }
}
