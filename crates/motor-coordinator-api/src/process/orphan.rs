// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `ppid`-based orphan detection.
//!
//! The daemon passes its PID through argv (`--daemon-pid`). A role process that
//! observes a *different* parent is an orphan: it must report unhealthy and
//! refuse to serve, otherwise a killed daemon leaves a half-alive Coordinator
//! behind. When this process is PID 1 (`getppid()` is unreliable) the daemon
//! PID is absent and the check is disabled, exactly like the Python
//! `RoleShmDaemonLivenessProvider` / `ManagementServer` pair.

/// Injectable parent-PID source (`motor_sys::getppid` in production).
pub type ParentPidFn = Box<dyn Fn() -> Option<u32> + Send + Sync>;

/// Parent-PID guard shared by the role processes.
pub struct OrphanGuard {
    daemon_pid: Option<u32>,
    parent_pid: ParentPidFn,
}

impl std::fmt::Debug for OrphanGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OrphanGuard")
            .field("daemon_pid", &self.daemon_pid)
            .finish_non_exhaustive()
    }
}

impl OrphanGuard {
    /// Guard for the production parent-PID source.
    #[must_use]
    pub fn new(daemon_pid: Option<u32>) -> Self {
        Self {
            daemon_pid,
            parent_pid: Box::new(motor_sys::getppid),
        }
    }

    /// Guard with an injected parent-PID source (tests, PID 1).
    #[must_use]
    pub fn with_parent_pid(mut self, parent_pid: ParentPidFn) -> Self {
        self.parent_pid = parent_pid;
        self
    }

    /// The daemon PID advertised through argv.
    #[must_use]
    pub fn daemon_pid(&self) -> Option<u32> {
        self.daemon_pid
    }

    /// Whether this process is orphaned.
    ///
    /// Only a *known* parent that differs from the daemon counts; a source that
    /// cannot answer (or a missing `--daemon-pid`) never reports an orphan, so
    /// a PID-1 daemon does not poison its children.
    #[must_use]
    pub fn is_orphan(&self) -> bool {
        match (self.daemon_pid, (self.parent_pid)()) {
            (Some(daemon_pid), Some(parent_pid)) => parent_pid != daemon_pid,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orphan_ppid_reports_a_different_parent() {
        let guard = OrphanGuard::new(Some(100)).with_parent_pid(Box::new(|| Some(200)));
        assert!(guard.is_orphan());
    }

    #[test]
    fn orphan_ppid_accepts_the_daemon_parent() {
        let guard = OrphanGuard::new(Some(100)).with_parent_pid(Box::new(|| Some(100)));
        assert!(!guard.is_orphan());
    }

    #[test]
    fn orphan_ppid_is_disabled_without_a_daemon_pid() {
        let guard = OrphanGuard::new(None).with_parent_pid(Box::new(|| Some(1)));
        assert!(!guard.is_orphan());
    }

    #[test]
    fn orphan_ppid_ignores_an_unknown_parent() {
        let guard = OrphanGuard::new(Some(100)).with_parent_pid(Box::new(|| None));
        assert!(!guard.is_orphan());
    }
}
