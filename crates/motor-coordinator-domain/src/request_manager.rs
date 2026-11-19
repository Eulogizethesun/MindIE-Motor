// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Request / workload ledger (`domain/request_manager.py`).
//!
//! Python protects the hot path with `asyncio.Lock`; this is a pure Rust
//! structure owned by a single writer (the p12 scheduler runtime), so the
//! replacement is `&mut self`. Every observable rule is kept:
//!
//! * request ids are `timestamp(µs) + counter(4) + random(8)` and the counter
//!   resets whenever the microsecond timestamp changes;
//! * `add_req_info` rejects a duplicate id, `del_req_info` returns `false` for
//!   an unknown id and drops any orphan workload records (reported back so the
//!   caller can log the leak);
//! * workload records use the legacy `(req_id, role)` key or the unified
//!   dispatch key `(req_id, attempt_seq, role)`; a late cleanup from an older
//!   attempt therefore cannot release a newer attempt's allocation;
//! * `pop_residual_workloads` atomically returns every workload left behind
//!   after the request lifecycle, together with its `(instance, endpoint)`
//!   owner for ledger release.

use std::collections::BTreeMap;
use std::fmt;

use motor_types::{PDRole, RequestInfo, Workload};

/// Ledger key. The legacy form has no `attempt_seq`; the unified P/D dispatch
/// path adds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkloadKey {
    /// `(req_id, role)` — legacy routers.
    Legacy { req_id: String, role: PDRole },
    /// `(req_id, attempt_seq, role)` — unified dispatch.
    Attempt {
        req_id: String,
        attempt_seq: i64,
        role: PDRole,
    },
}

impl WorkloadKey {
    /// Request id component (the first tuple element in Python).
    #[must_use]
    pub fn req_id(&self) -> &str {
        match self {
            Self::Legacy { req_id, .. } | Self::Attempt { req_id, .. } => req_id,
        }
    }

    /// Role component.
    #[must_use]
    pub const fn role(&self) -> PDRole {
        match self {
            Self::Legacy { role, .. } | Self::Attempt { role, .. } => *role,
        }
    }

    /// Attempt sequence, `None` for the legacy key.
    #[must_use]
    pub const fn attempt_seq(&self) -> Option<i64> {
        match self {
            Self::Legacy { .. } => None,
            Self::Attempt { attempt_seq, .. } => Some(*attempt_seq),
        }
    }
}

impl Ord for WorkloadKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.req_id()
            .cmp(other.req_id())
            .then_with(|| self.attempt_seq().cmp(&other.attempt_seq()))
            .then_with(|| self.role().as_str().cmp(other.role().as_str()))
    }
}

impl PartialOrd for WorkloadKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for WorkloadKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Legacy { req_id, role } => write!(formatter, "({req_id}, {})", role.as_str()),
            Self::Attempt {
                req_id,
                attempt_seq,
                role,
            } => write!(formatter, "({req_id}, {attempt_seq}, {})", role.as_str()),
        }
    }
}

/// Outcome of [`RequestManager::del_req_info`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DelReqOutcome {
    /// `true` when the request existed and was removed.
    pub deleted: bool,
    /// Workload records dropped because the request lifecycle ended first.
    /// Python logs these at ERROR level (`Orphan workload record dropped`).
    pub orphan_workloads: Vec<WorkloadKey>,
}

/// One residual workload: key, ledger value and optional `(instance, endpoint)`.
pub type ResidualWorkload = (WorkloadKey, Workload, Option<(i64, i64)>);

/// Request-id generator state (timestamp µs + 4-digit counter).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestIdGenerator {
    counter: u64,
    last_timestamp_us: i64,
}

impl RequestIdGenerator {
    /// Generate the next id. `suffix` is the 8-hex random part supplied by the
    /// caller (Python uses `uuid.uuid4().hex[:8]`).
    ///
    /// Returns `timestamp + counter(4) + suffix`. The timestamp is not padded,
    /// matching Python's f-string; the counter widens past 9999 rather than
    /// truncating.
    pub fn generate(&mut self, now_us: i64, suffix: &str) -> String {
        if now_us == self.last_timestamp_us {
            self.counter += 1;
        } else {
            self.counter = 0;
            self.last_timestamp_us = now_us;
        }
        format!("{now_us}{:04}{suffix}", self.counter)
    }
}

/// Coordinator request/workload state.
#[derive(Debug, Default)]
pub struct RequestManager {
    req_info: BTreeMap<String, RequestInfo>,
    workloads: BTreeMap<WorkloadKey, Workload>,
    owners: BTreeMap<WorkloadKey, (i64, i64)>,
    id_generator: RequestIdGenerator,
}

impl RequestManager {
    /// New empty manager.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Generate a request id (Python: `generate_request_id`).
    pub fn generate_request_id(&mut self, now_us: i64, suffix: &str) -> String {
        self.id_generator.generate(now_us, suffix)
    }

    /// Look up a request by id.
    #[must_use]
    pub fn get_req_info(&self, req_id: &str) -> Option<&RequestInfo> {
        self.req_info.get(req_id)
    }

    /// Insert a request; duplicate ids are rejected.
    pub fn add_req_info(&mut self, req_info: RequestInfo) -> bool {
        if self.req_info.contains_key(&req_info.req_id) {
            return false;
        }
        self.req_info.insert(req_info.req_id.clone(), req_info);
        true
    }

    /// Remove a request and every workload record that still belongs to it.
    pub fn del_req_info(&mut self, req_id: &str) -> DelReqOutcome {
        if self.req_info.remove(req_id).is_none() {
            return DelReqOutcome::default();
        }
        let orphans: Vec<WorkloadKey> = self
            .workloads
            .keys()
            .filter(|key| key.req_id() == req_id)
            .cloned()
            .collect();
        for key in &orphans {
            self.workloads.remove(key);
            self.owners.remove(key);
        }
        DelReqOutcome {
            deleted: true,
            orphan_workloads: orphans,
        }
    }

    fn key(req_id: &str, role: PDRole, attempt_seq: Option<i64>) -> WorkloadKey {
        match attempt_seq {
            None => WorkloadKey::Legacy {
                req_id: req_id.to_string(),
                role,
            },
            Some(attempt_seq) => WorkloadKey::Attempt {
                req_id: req_id.to_string(),
                attempt_seq,
                role,
            },
        }
    }

    /// Add a legacy `(req_id, role)` workload, optionally recording the owner.
    pub fn add_req_workload(
        &mut self,
        req_id: &str,
        role: PDRole,
        workload: Workload,
        instance_id: Option<i64>,
        endpoint_id: Option<i64>,
    ) -> bool {
        self.add_req_attempt_workload(req_id, None, role, workload, instance_id, endpoint_id)
    }

    /// Add a workload for a request / attempt / role.
    pub fn add_req_attempt_workload(
        &mut self,
        req_id: &str,
        attempt_seq: Option<i64>,
        role: PDRole,
        workload: Workload,
        instance_id: Option<i64>,
        endpoint_id: Option<i64>,
    ) -> bool {
        let key = Self::key(req_id, role, attempt_seq);
        if self.workloads.contains_key(&key) {
            return false;
        }
        if let (Some(instance_id), Some(endpoint_id)) = (instance_id, endpoint_id) {
            self.owners.insert(key.clone(), (instance_id, endpoint_id));
        }
        self.workloads.insert(key, workload);
        true
    }

    /// Read a legacy workload.
    #[must_use]
    pub fn get_req_workload(&self, req_id: &str, role: PDRole) -> Option<&Workload> {
        self.get_req_attempt_workload(req_id, None, role)
    }

    /// Read a workload for a request / attempt / role.
    #[must_use]
    pub fn get_req_attempt_workload(
        &self,
        req_id: &str,
        attempt_seq: Option<i64>,
        role: PDRole,
    ) -> Option<&Workload> {
        self.workloads.get(&Self::key(req_id, role, attempt_seq))
    }

    /// Replace a legacy workload.
    pub fn update_req_workload(&mut self, req_id: &str, role: PDRole, workload: Workload) -> bool {
        self.update_req_attempt_workload(req_id, None, role, workload)
    }

    /// Replace a workload for a request / attempt / role.
    pub fn update_req_attempt_workload(
        &mut self,
        req_id: &str,
        attempt_seq: Option<i64>,
        role: PDRole,
        workload: Workload,
    ) -> bool {
        let key = Self::key(req_id, role, attempt_seq);
        if !self.workloads.contains_key(&key) {
            return false;
        }
        self.workloads.insert(key, workload);
        true
    }

    /// Delete a legacy workload.
    pub fn del_req_workload(&mut self, req_id: &str, role: PDRole) -> bool {
        self.del_req_attempt_workload(req_id, None, role)
    }

    /// Delete a workload for a request / attempt / role (also clears the owner).
    pub fn del_req_attempt_workload(
        &mut self,
        req_id: &str,
        attempt_seq: Option<i64>,
        role: PDRole,
    ) -> bool {
        let key = Self::key(req_id, role, attempt_seq);
        if self.workloads.remove(&key).is_none() {
            return false;
        }
        self.owners.remove(&key);
        true
    }

    /// Atomically pop every workload record that survived the request
    /// lifecycle. The caller is responsible for releasing each ledger entry.
    pub fn pop_residual_workloads(&mut self, req_id: &str) -> Vec<ResidualWorkload> {
        let keys: Vec<WorkloadKey> = self
            .workloads
            .keys()
            .filter(|key| key.req_id() == req_id)
            .cloned()
            .collect();
        let mut popped = Vec::with_capacity(keys.len());
        for key in keys {
            let workload = self.workloads.remove(&key).expect("key came from the map");
            let owner = self.owners.remove(&key);
            popped.push((key, workload, owner));
        }
        popped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(req_id: &str) -> RequestInfo {
        RequestInfo {
            req_id: req_id.to_string(),
            req_data: json!({"test": "data"}),
            req_len: 100,
            token_ids: None,
            api: "/test/api".to_string(),
            entry_api: String::new(),
            recompute_engine_mode: None,
            client_expects_token_ids: false,
            client_expects_chat_shape: false,
            state: Default::default(),
            status: BTreeMap::new(),
            trace_obj: serde_json::Value::Null,
            prompt_tokens_details: serde_json::Value::Null,
            prompt_token_ids: Vec::new(),
            cached_token_ids: Vec::new(),
            scheduling_constraint: None,
            agent_hint_info: serde_json::Value::Null,
        }
    }

    #[test]
    fn request_id_format_and_counter_reset() {
        let mut generator = RequestIdGenerator::default();
        let first = generator.generate(1_691_234_567_890_123, "deadbeef");
        let second = generator.generate(1_691_234_567_890_123, "deadbeef");
        let third = generator.generate(1_691_234_567_890_124, "cafebabe");
        assert_eq!(first, "16912345678901230000deadbeef");
        assert_eq!(second, "16912345678901230001deadbeef");
        assert_eq!(third, "16912345678901240000cafebabe");
        assert_eq!(first.len(), 28);
    }

    #[test]
    fn add_get_del_request_info() {
        let mut manager = RequestManager::new();
        let id = manager.generate_request_id(1, "00000000");
        assert!(manager.add_req_info(request(&id)));
        assert!(manager.get_req_info(&id).is_some());
        assert!(!manager.add_req_info(request(&id)));
        let outcome = manager.del_req_info(&id);
        assert!(outcome.deleted);
        assert!(outcome.orphan_workloads.is_empty());
        assert!(!manager.del_req_info("missing").deleted);
    }

    #[test]
    fn workload_legacy_and_attempt_keys_are_independent() {
        let mut manager = RequestManager::new();
        let workload = Workload { active_tokens: 5.0 };
        assert!(manager.add_req_workload("r", PDRole::Prefill, workload.clone(), None, None));
        assert!(!manager.add_req_workload("r", PDRole::Prefill, workload.clone(), None, None));
        assert!(manager.add_req_attempt_workload(
            "r",
            Some(1),
            PDRole::Prefill,
            Workload { active_tokens: 3.0 },
            Some(1),
            Some(10),
        ));
        assert_eq!(
            manager
                .get_req_workload("r", PDRole::Prefill)
                .map(|w| w.active_tokens),
            Some(5.0)
        );
        assert_eq!(
            manager
                .get_req_attempt_workload("r", Some(1), PDRole::Prefill)
                .map(|w| w.active_tokens),
            Some(3.0)
        );
        assert_eq!(
            manager
                .get_req_attempt_workload("r", Some(2), PDRole::Prefill)
                .map(|w| w.active_tokens),
            None
        );
    }

    #[test]
    fn update_and_delete_clear_the_owner() {
        let mut manager = RequestManager::new();
        assert!(manager.add_req_attempt_workload(
            "r",
            Some(1),
            PDRole::Prefill,
            Workload { active_tokens: 2.0 },
            Some(1),
            Some(10),
        ));
        assert!(manager.update_req_attempt_workload(
            "r",
            Some(1),
            PDRole::Prefill,
            Workload { active_tokens: 4.0 },
        ));
        assert_eq!(
            manager
                .get_req_attempt_workload("r", Some(1), PDRole::Prefill)
                .map(|w| w.active_tokens),
            Some(4.0)
        );
        assert!(manager.del_req_attempt_workload("r", Some(1), PDRole::Prefill));
        let residuals = manager.pop_residual_workloads("r");
        assert!(residuals.is_empty());
    }

    #[test]
    fn residual_pop_returns_owner_and_clears_records() {
        let mut manager = RequestManager::new();
        assert!(manager.add_req_attempt_workload(
            "req",
            Some(1),
            PDRole::Prefill,
            Workload { active_tokens: 3.0 },
            Some(1),
            Some(10),
        ));
        assert!(manager.add_req_workload(
            "req",
            PDRole::Decode,
            Workload { active_tokens: 5.0 },
            Some(2),
            Some(20),
        ));
        let mut residuals = manager.pop_residual_workloads("req");
        residuals.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(residuals.len(), 2);
        let attempt = residuals
            .iter()
            .find(|(key, _, _)| {
                *key == WorkloadKey::Attempt {
                    req_id: "req".to_string(),
                    attempt_seq: 1,
                    role: PDRole::Prefill,
                }
            })
            .expect("attempt residual");
        assert_eq!(attempt.1.active_tokens, 3.0);
        assert_eq!(attempt.2, Some((1, 10)));
        let legacy = residuals
            .iter()
            .find(|(key, _, _)| {
                *key == WorkloadKey::Legacy {
                    req_id: "req".to_string(),
                    role: PDRole::Decode,
                }
            })
            .expect("legacy residual");
        assert_eq!(legacy.2, Some((2, 20)));
        assert!(manager.pop_residual_workloads("req").is_empty());
    }

    #[test]
    fn delete_request_drops_orphan_workloads() {
        let mut manager = RequestManager::new();
        assert!(manager.add_req_info(request("r")));
        assert!(manager.add_req_workload(
            "r",
            PDRole::Prefill,
            Workload { active_tokens: 5.0 },
            None,
            None,
        ));
        let outcome = manager.del_req_info("r");
        assert!(outcome.deleted);
        assert_eq!(
            outcome.orphan_workloads,
            vec![WorkloadKey::Legacy {
                req_id: "r".to_string(),
                role: PDRole::Prefill
            }]
        );
        assert!(manager.get_req_workload("r", PDRole::Prefill).is_none());
    }
}
