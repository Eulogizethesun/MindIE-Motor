// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! API-ready handoff (`motor/node_manager/core/api_ready_event.py`).
//!
//! The registration loop waits for the management API to accept connections;
//! the server marks the gate after binding and clears it on shutdown.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// One-shot readiness gate with a timed wait.
#[derive(Debug, Default)]
pub struct ApiReadyGate {
    ready: Mutex<bool>,
    condvar: Condvar,
}

impl ApiReadyGate {
    /// Create a cleared gate.
    #[must_use]
    pub fn new() -> Self {
        Self {
            ready: Mutex::new(false),
            condvar: Condvar::new(),
        }
    }

    /// `mark_api_ready`.
    pub fn mark(&self) {
        if let Ok(mut ready) = self.ready.lock() {
            *ready = true;
            self.condvar.notify_all();
        }
    }

    /// `clear_api_ready`.
    pub fn clear(&self) {
        if let Ok(mut ready) = self.ready.lock() {
            *ready = false;
        }
    }

    /// Whether the gate is currently set.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.ready.lock().map(|ready| *ready).unwrap_or(false)
    }

    /// `wait_until_api_ready(timeout=...)`; `None` waits indefinitely.
    #[must_use]
    pub fn wait(&self, timeout: Option<Duration>) -> bool {
        let Ok(mut ready) = self.ready.lock() else {
            return false;
        };
        match timeout {
            None => {
                while !*ready {
                    match self.condvar.wait(ready) {
                        Ok(guard) => ready = guard,
                        Err(poisoned) => {
                            ready = poisoned.into_inner();
                        }
                    }
                }
                true
            }
            Some(limit) => {
                let deadline = Instant::now() + limit;
                while !*ready {
                    let now = Instant::now();
                    if now >= deadline {
                        return false;
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    match self.condvar.wait_timeout(ready, remaining) {
                        Ok((guard, _)) => ready = guard,
                        Err(poisoned) => {
                            ready = poisoned.into_inner().0;
                        }
                    }
                }
                true
            }
        }
    }
}
