// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Kubernetes Node / ConfigMap watch replay state machine (p9).
//!
//! Mirrors `motor/controller/fault_tolerance/k8s/resource_monitor.py`: duplicate
//! state changes are suppressed, `DELETED` always notifies, a `410 Gone`
//! invalidates the resourceVersion and forces a fresh LIST, and reconnects use
//! the same exponential schedule as the Python monitor. The session is a pure
//! state machine; the transport (kube-rs / HTTP) only feeds recorded events in.

use std::collections::BTreeMap;

use super::configmap::process_configmap_data;
use super::types::{FaultInfo, FaultLevel, NodeStatus};

/// Watch event type as delivered by the Kubernetes API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchEventType {
    Added,
    Modified,
    Deleted,
}

impl WatchEventType {
    /// Parse the wire spelling; unknown values are ignored by callers.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ADDED" => Some(Self::Added),
            "MODIFIED" => Some(Self::Modified),
            "DELETED" => Some(Self::Deleted),
            _ => None,
        }
    }

    /// A live object event (as opposed to a deletion).
    #[must_use]
    pub const fn is_live(self) -> bool {
        matches!(self, Self::Added | Self::Modified)
    }
}

/// Backoff constants of the Python monitor.
pub const BACKOFF_INITIAL: f64 = 1.0;
/// Ceiling for ordinary reconnect backoff.
pub const BACKOFF_MAX: f64 = 60.0;
/// Multiplier applied per consecutive failure.
pub const BACKOFF_MULTIPLIER: f64 = 2.0;
/// Short fixed base used after a `410 Gone`.
pub const BACKOFF_410: f64 = 2.0;

/// Delay before the next reconnect attempt.
///
/// `410` uses the short base with a ceiling of `BACKOFF_MAX / 2`, ordinary
/// errors double from [`BACKOFF_INITIAL`] up to [`BACKOFF_MAX`].
#[must_use]
pub fn compute_backoff(consecutive_failures: u32, expired: bool) -> f64 {
    let exponent = i32::try_from(consecutive_failures).unwrap_or(i32::MAX);
    if expired {
        (BACKOFF_410 * BACKOFF_MULTIPLIER.powi(exponent)).min(BACKOFF_MAX / 2.0)
    } else {
        (BACKOFF_INITIAL * BACKOFF_MULTIPLIER.powi(exponent)).min(BACKOFF_MAX)
    }
}

/// Node watch session: suppresses duplicate readiness and forces a re-list on
/// `410 Gone`.
#[derive(Debug, Default)]
pub struct NodeWatchSession {
    resource_version: Option<String>,
    last_status: Option<NodeStatus>,
    consecutive_failures: u32,
}

impl NodeWatchSession {
    /// Start a session; `resource_version` is `None` until the first LIST.
    #[must_use]
    pub fn new() -> Self {
        Self {
            resource_version: None,
            last_status: None,
            consecutive_failures: 0,
        }
    }

    /// Current resourceVersion (also updated from live events).
    #[must_use]
    pub fn resource_version(&self) -> Option<&str> {
        self.resource_version.as_deref()
    }

    /// True until a LIST provided a resourceVersion, and again after a 410.
    #[must_use]
    pub fn needs_relist(&self) -> bool {
        self.resource_version.is_none()
    }

    /// Feed the resourceVersion obtained from a fresh LIST.
    pub fn on_relist(&mut self, resource_version: &str) {
        self.resource_version = Some(resource_version.to_string());
    }

    /// A re-list found no Node object (deleted during the watch gap).
    ///
    /// The Python monitor only handles `ADDED` when the LIST returns an item;
    /// the evidence layer must not lose the deletion, so it notifies `NOT_READY`.
    pub fn on_relist_missing(&mut self) -> Option<NodeStatus> {
        self.last_status = None;
        Some(NodeStatus::NotReady)
    }

    /// Handle one Node event; returns the notification to deliver, if any.
    pub fn on_event(
        &mut self,
        event: WatchEventType,
        ready: bool,
        resource_version: Option<&str>,
    ) -> Option<NodeStatus> {
        if let Some(version) = resource_version {
            self.resource_version = Some(version.to_string());
        }
        self.consecutive_failures = 0;
        if event.is_live() {
            let status = if ready {
                NodeStatus::Ready
            } else {
                NodeStatus::NotReady
            };
            if self.last_status == Some(status) {
                return None;
            }
            self.last_status = Some(status);
            Some(status)
        } else {
            // Node deletion resets the cache and always notifies NOT_READY.
            self.last_status = None;
            Some(NodeStatus::NotReady)
        }
    }

    /// Record a watch error; returns the reconnect delay.
    pub fn on_error(&mut self, http_status: Option<u16>) -> f64 {
        let expired = http_status == Some(410);
        if expired {
            self.resource_version = None;
        }
        let delay = compute_backoff(self.consecutive_failures, expired);
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        delay
    }
}

/// ConfigMap watch session: suppresses re-notification when only the affected
/// NPU names shift, but notifies on any level / type change.
#[derive(Debug, Default)]
pub struct ConfigMapWatchSession {
    resource_version: Option<String>,
    last_faults: Option<Vec<FaultInfo>>,
    consecutive_failures: u32,
}

impl ConfigMapWatchSession {
    /// Start a session; the first event is always delivered.
    #[must_use]
    pub fn new() -> Self {
        Self {
            resource_version: None,
            last_faults: None,
            consecutive_failures: 0,
        }
    }

    /// Current resourceVersion.
    #[must_use]
    pub fn resource_version(&self) -> Option<&str> {
        self.resource_version.as_deref()
    }

    /// True until a LIST supplied a resourceVersion, and again after a 410.
    #[must_use]
    pub fn needs_relist(&self) -> bool {
        self.resource_version.is_none()
    }

    /// Feed the resourceVersion obtained from a fresh LIST.
    pub fn on_relist(&mut self, resource_version: &str) {
        self.resource_version = Some(resource_version.to_string());
    }

    /// A re-list found no ConfigMap object (deleted during the watch gap).
    ///
    /// Delivers an empty fault list so the deletion is never lost.
    pub fn on_relist_missing(&mut self) -> Option<Vec<FaultInfo>> {
        self.last_faults = None;
        Some(Vec::new())
    }

    /// Handle one ConfigMap event; returns the fault list to deliver, if any.
    pub fn on_event(
        &mut self,
        event: WatchEventType,
        data: &BTreeMap<String, String>,
        resource_version: Option<&str>,
    ) -> Option<Vec<FaultInfo>> {
        if let Some(version) = resource_version {
            self.resource_version = Some(version.to_string());
        }
        self.consecutive_failures = 0;
        if event.is_live() {
            let faults = process_configmap_data(data);
            if !fault_info_changed(self.last_faults.as_deref(), &faults) {
                return None;
            }
            self.last_faults = Some(faults.clone());
            Some(faults)
        } else {
            self.last_faults = None;
            Some(Vec::new())
        }
    }

    /// Record a watch error; returns the reconnect delay.
    pub fn on_error(&mut self, http_status: Option<u16>) -> f64 {
        let expired = http_status == Some(410);
        if expired {
            self.resource_version = None;
        }
        let delay = compute_backoff(self.consecutive_failures, expired);
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        delay
    }
}

/// Whether the deduplicated `(code -> level, type)` view changed.
///
/// Comparison is done on the dict keyed by fault code (last entry wins), which
/// is exactly `_has_fault_info_changed` in the Python monitor: an affected-NPU
/// shift with the same codes keeps the state unchanged.
#[must_use]
pub fn fault_info_changed(previous: Option<&[FaultInfo]>, next: &[FaultInfo]) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    let old = dedup(previous);
    let new = dedup(next);
    if old.keys().ne(new.keys()) {
        return true;
    }
    old.iter().any(|(code, (level, fault_type))| {
        !new.get(code)
            .is_some_and(|candidate| candidate == &(*level, *fault_type))
    })
}

type DedupValue = (FaultLevel, Option<super::types::HardwareFaultType>);

fn dedup(faults: &[FaultInfo]) -> BTreeMap<i64, DedupValue> {
    let mut deduplicated = BTreeMap::new();
    for fault in faults {
        deduplicated.insert(fault.fault_code, (fault.fault_level, fault.fault_type));
    }
    deduplicated
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blame(code: i64) -> FaultInfo {
        FaultInfo {
            fault_code: code,
            fault_level: FaultLevel::L6,
            ..FaultInfo::default()
        }
    }

    #[test]
    fn backoff_matches_the_python_schedule() {
        let normal: Vec<f64> = (0..8).map(|index| compute_backoff(index, false)).collect();
        assert_eq!(normal, vec![1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 60.0, 60.0]);
        let expired: Vec<f64> = (0..8).map(|index| compute_backoff(index, true)).collect();
        assert_eq!(expired, vec![2.0, 4.0, 8.0, 16.0, 30.0, 30.0, 30.0, 30.0]);
    }

    #[test]
    fn duplicate_node_status_is_suppressed() {
        let mut session = NodeWatchSession::new();
        assert_eq!(
            session.on_event(WatchEventType::Added, true, Some("1")),
            Some(NodeStatus::Ready)
        );
        assert_eq!(
            session.on_event(WatchEventType::Modified, true, Some("2")),
            None
        );
        assert_eq!(
            session.on_event(WatchEventType::Modified, false, Some("3")),
            Some(NodeStatus::NotReady)
        );
        assert_eq!(
            session.on_event(WatchEventType::Deleted, false, Some("4")),
            Some(NodeStatus::NotReady)
        );
    }

    #[test]
    fn expired_resource_version_forces_a_relist() {
        let mut session = ConfigMapWatchSession::new();
        let mut data = BTreeMap::new();
        data.insert("DeviceInfoCfg".to_string(), "{}".to_string());
        assert_eq!(
            session.on_event(WatchEventType::Added, &data, Some("10")),
            Some(Vec::new())
        );
        let _ = session.on_event(WatchEventType::Added, &data, Some("10"));
        assert!(!session.needs_relist());
        let delay = session.on_error(Some(410));
        assert_eq!(delay, 2.0);
        assert!(session.needs_relist());
        assert_eq!(session.resource_version(), None);
        session.on_relist("20");
        assert!(!session.needs_relist());
    }

    #[test]
    fn changed_comparison_uses_code_level_and_type() {
        assert!(fault_info_changed(None, &[blame(1)]));
        assert!(!fault_info_changed(Some(&[blame(1)]), &[blame(1)]));
        assert!(fault_info_changed(
            Some(&[blame(1)]),
            &[FaultInfo {
                fault_level: FaultLevel::L2,
                ..blame(1)
            }]
        ));
    }
}
