// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Endpoint-state facts owned by the heartbeat module
//! (`motor/node_manager/core/heartbeat_manager.py`).
//!
//! The heartbeat module maintains endpoint state only. The daemon's suicide
//! arbitration consumes these facts: it decides whether to kill the pod.
//! Retired (committed scale-down) endpoints are excluded from every fact.

use std::collections::{BTreeMap, HashSet};

use motor_types::{Endpoint, EndpointStatus, HeartbeatMsg, StartCmdMsg};

use crate::error::NodeManagerError;
use crate::runtime::RuntimeState;

/// Heartbeat-managed endpoint state.
#[derive(Debug, Clone)]
pub struct HeartbeatState {
    job_name: String,
    role: String,
    instance_id: i64,
    endpoints: Vec<Endpoint>,
    retired_endpoint_ids: HashSet<i64>,
    generation: u64,
    within_grace_period: bool,
    started_after_restore: bool,
}

impl Default for HeartbeatState {
    fn default() -> Self {
        Self {
            job_name: String::new(),
            role: "prefill".to_string(),
            instance_id: -1,
            endpoints: Vec::new(),
            retired_endpoint_ids: HashSet::new(),
            generation: 0,
            within_grace_period: true,
            started_after_restore: false,
        }
    }
}

impl HeartbeatState {
    /// Create the initial state (no endpoints, cold-start grace active).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Job name from the last start command.
    #[must_use]
    pub fn job_name(&self) -> &str {
        &self.job_name
    }

    /// Role from the last start command.
    #[must_use]
    pub fn role(&self) -> &str {
        &self.role
    }

    /// Instance id from the last start command.
    #[must_use]
    pub fn instance_id(&self) -> i64 {
        self.instance_id
    }

    /// `update_endpoint`: replace the managed set and restart the grace window.
    pub fn update_endpoint(&mut self, message: &StartCmdMsg) {
        self.job_name.clone_from(&message.job_name);
        self.role.clone_from(&message.role);
        self.instance_id = message.instance_id;
        self.endpoints.clone_from(&message.endpoints);
        self.retired_endpoint_ids.clear();
        self.generation = self.generation.wrapping_add(1);
        self.within_grace_period = true;
    }

    /// True when any managed endpoint is ABNORMAL.
    #[must_use]
    pub fn has_abnormal_endpoints(&self) -> bool {
        self.endpoints.iter().any(|endpoint| {
            !self.retired_endpoint_ids.contains(&endpoint.id)
                && endpoint.status == EndpointStatus::Abnormal
        })
    }

    /// Ids of the endpoints currently NORMAL.
    #[must_use]
    pub fn normal_endpoint_ids(&self) -> Vec<i64> {
        self.endpoints
            .iter()
            .filter(|endpoint| {
                !self.retired_endpoint_ids.contains(&endpoint.id)
                    && endpoint.status == EndpointStatus::Normal
            })
            .map(|endpoint| endpoint.id)
            .collect()
    }

    /// Ids of the endpoints currently ABNORMAL.
    #[must_use]
    pub fn abnormal_endpoint_ids(&self) -> Vec<i64> {
        self.endpoints
            .iter()
            .filter(|endpoint| {
                !self.retired_endpoint_ids.contains(&endpoint.id)
                    && endpoint.status == EndpointStatus::Abnormal
            })
            .map(|endpoint| endpoint.id)
            .collect()
    }

    /// Validate a retirement set without changing heartbeat state.
    ///
    /// # Errors
    /// Returns the unmanaged ids when the set contains ids this NodeManager
    /// does not own.
    pub fn validate_retire_endpoints(&self, endpoint_ids: &[i64]) -> Result<(), NodeManagerError> {
        let managed: HashSet<i64> = self.endpoints.iter().map(|endpoint| endpoint.id).collect();
        let mut missing: Vec<i64> = endpoint_ids
            .iter()
            .copied()
            .filter(|id| !managed.contains(id))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(NodeManagerError::UnmanagedEndpoints(missing))
        }
    }

    /// Commit retired ranks: validate, exclude them, bump the generation.
    ///
    /// # Errors
    /// Propagates [`NodeManagerError::UnmanagedEndpoints`].
    pub fn retire_endpoints(&mut self, endpoint_ids: &[i64]) -> Result<(), NodeManagerError> {
        self.validate_retire_endpoints(endpoint_ids)?;
        self.retired_endpoint_ids
            .extend(endpoint_ids.iter().copied());
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    /// Endpoint generation (bumped on every update/retirement).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// All endpoints, optionally including headless PCP slaves.
    #[must_use]
    pub fn endpoints(&self, include_headless: bool) -> Vec<Endpoint> {
        self.endpoints
            .iter()
            .filter(|endpoint| include_headless || !endpoint.headless)
            .cloned()
            .collect()
    }

    /// Endpoints that have not been committed as retired.
    #[must_use]
    pub fn active_endpoints(&self, include_headless: bool) -> Vec<Endpoint> {
        self.endpoints
            .iter()
            .filter(|endpoint| {
                !self.retired_endpoint_ids.contains(&endpoint.id)
                    && (include_headless || !endpoint.headless)
            })
            .cloned()
            .collect()
    }

    /// True during the cold-start window after endpoints were set.
    #[must_use]
    pub fn is_within_grace_period(&self) -> bool {
        self.within_grace_period
    }

    /// No active endpoint is ABNORMAL (relaxed readiness for engine relaunch).
    #[must_use]
    pub fn check_all_endpoints_recovering(&self) -> bool {
        if self.endpoints.is_empty() {
            return false;
        }
        self.endpoints.iter().all(|endpoint| {
            self.retired_endpoint_ids.contains(&endpoint.id)
                || endpoint.status != EndpointStatus::Abnormal
        })
    }

    /// Every active endpoint is NORMAL (strict readiness).
    #[must_use]
    pub fn check_all_endpoints_normal(&self) -> bool {
        if self.endpoints.is_empty() {
            return false;
        }
        self.endpoints.iter().all(|endpoint| {
            self.retired_endpoint_ids.contains(&endpoint.id)
                || endpoint.status == EndpointStatus::Normal
        })
    }

    /// Set every managed endpoint to PAUSED (PreStop graceful shutdown).
    pub fn pause_all_endpoints(&mut self) {
        for endpoint in &mut self.endpoints {
            endpoint.status = EndpointStatus::Paused;
        }
    }

    /// Resume PAUSED endpoints to NORMAL.
    pub fn resume_all_endpoints(&mut self) {
        for endpoint in &mut self.endpoints {
            if endpoint.status == EndpointStatus::Paused {
                endpoint.status = EndpointStatus::Normal;
            }
        }
    }

    /// Whether a host-side snapshot restore finished its start command.
    #[must_use]
    pub fn is_started_after_restore(&self) -> bool {
        self.started_after_restore
    }

    /// Record that the post-restore start command was handled.
    pub fn set_started_after_restore(&mut self, started: bool) {
        self.started_after_restore = started;
    }

    /// Apply one native runtime-state observation to an endpoint.
    ///
    /// Mirrors `_refresh_native_engine_status` for the non-snapshot path:
    /// STARTING/STOPPING keep the previous status, a manually PAUSED endpoint
    /// stays PAUSED, and the observation is dropped when the endpoint set was
    /// replaced while it was being probed (`generation_at_start`).
    ///
    /// Returns the endpoint status after the update, or `None` when the
    /// observation was ignored.
    pub fn apply_runtime_state(
        &mut self,
        endpoint_id: i64,
        state: RuntimeState,
        generation_at_start: u64,
    ) -> Option<EndpointStatus> {
        if generation_at_start != self.generation {
            return None;
        }
        let captured_generation = self.generation;
        let endpoint = self
            .endpoints
            .iter_mut()
            .find(|endpoint| endpoint.id == endpoint_id)?;
        if endpoint.status != EndpointStatus::Paused {
            if let Some(detected) = state.detected_status() {
                endpoint.status = detected;
            }
        }
        let status = endpoint.status;
        if status == EndpointStatus::Normal {
            self.within_grace_period = false;
        }
        debug_assert_eq!(captured_generation, self.generation);
        Some(status)
    }

    /// Active endpoint statuses keyed by id (heartbeat payload).
    #[must_use]
    pub fn active_statuses(&self) -> BTreeMap<i64, EndpointStatus> {
        self.endpoints
            .iter()
            .filter(|endpoint| !self.retired_endpoint_ids.contains(&endpoint.id))
            .map(|endpoint| (endpoint.id, endpoint.status))
            .collect()
    }

    /// Build the heartbeat message for the controller.
    #[must_use]
    pub fn heartbeat_message(&self, pod_ip: &str) -> HeartbeatMsg {
        HeartbeatMsg {
            job_name: self.job_name.clone(),
            ins_id: self.instance_id,
            ip: pod_ip.to_string(),
            status: self.active_statuses(),
        }
    }
}
