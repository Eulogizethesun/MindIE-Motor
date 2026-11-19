// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! DP fault-tolerance runtime state (p10).
//!
//! Mirrors `motor/controller/fault_tolerance/dp_scale_down.py`: the externally
//! visible [`FtPhase`] machine, the per-instance [`FtRuntime`] record, the
//! durable [`FtRuntimeStore`], the original DP-rank topology resolver and the
//! evidence normalizer. Everything here is pure state; the four-phase
//! NodeManager transaction lives in [`super::dp_scale_down`].

use std::collections::{BTreeMap, BTreeSet};

use motor_types::resources::Instance;
use serde::{Deserialize, Serialize};

use crate::fault_types::{parse_npu_chip_ids, FaultInfo};

/// Externally visible instance-level fault-tolerance phases.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FtPhase {
    Disabled,
    #[default]
    Normal,
    Deciding,
    WaitingEngineFault,
    ScalingDown,
    PostScaleCleanup,
    ScaledDownRunning,
    WarmingUp,
    Reconfiguring,
}

impl FtPhase {
    /// Wire spelling (`FtPhase.value` in Python).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "DISABLED",
            Self::Normal => "NORMAL",
            Self::Deciding => "DECIDING",
            Self::WaitingEngineFault => "WAITING_ENGINE_FAULT",
            Self::ScalingDown => "SCALING_DOWN",
            Self::PostScaleCleanup => "POST_SCALE_CLEANUP",
            Self::ScaledDownRunning => "SCALED_DOWN_RUNNING",
            Self::WarmingUp => "WARMING_UP",
            Self::Reconfiguring => "RECONFIGURING",
        }
    }

    /// Inverse of [`Self::as_str`].
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "DISABLED" => Some(Self::Disabled),
            "NORMAL" => Some(Self::Normal),
            "DECIDING" => Some(Self::Deciding),
            "WAITING_ENGINE_FAULT" => Some(Self::WaitingEngineFault),
            "SCALING_DOWN" => Some(Self::ScalingDown),
            "POST_SCALE_CLEANUP" => Some(Self::PostScaleCleanup),
            "SCALED_DOWN_RUNNING" => Some(Self::ScaledDownRunning),
            "WARMING_UP" => Some(Self::WarmingUp),
            "RECONFIGURING" => Some(Self::Reconfiguring),
            _ => None,
        }
    }

    /// Phases whose traffic must stay withdrawn from the Coordinator.
    #[must_use]
    pub fn withdraws_serving(self) -> bool {
        matches!(
            self,
            Self::Deciding
                | Self::WaitingEngineFault
                | Self::ScalingDown
                | Self::PostScaleCleanup
                | Self::Reconfiguring
        )
    }

    /// Phases that may serve traffic when the overlay is published.
    #[must_use]
    pub fn can_serve_phase(self) -> bool {
        matches!(
            self,
            Self::Normal | Self::ScaledDownRunning | Self::WarmingUp
        )
    }
}

/// Auditable DP scale-down admission result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateSnapshot {
    #[serde(default)]
    pub allowed: bool,
    #[serde(default)]
    pub reason_codes: Vec<String>,
}

/// Immutable rank candidates and fallback provenance for one attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScaleDownContext {
    pub pending_removed_ranks: Vec<i64>,
    pub source: String,
    pub fallback_strategy: String,
    pub fault_keys: Vec<String>,
    pub all_dp_unhealthy: bool,
    pub collection_complete: bool,
    pub collection_timed_out: bool,
    pub engine_fault_observed: bool,
    pub all_dp_removed: bool,
    pub hardware_fault_observed: bool,
    pub hardware_wait_timed_out: bool,
    pub hardware_affected_ranks: Vec<i64>,
    pub hardware_ft_observed: bool,
    pub already_removed_fault_keys: Vec<String>,
    pub engine_recovery_eligible: bool,
    pub hardware_mapping_complete: bool,
}

impl Default for ScaleDownContext {
    fn default() -> Self {
        Self {
            pending_removed_ranks: Vec::new(),
            source: "software".to_string(),
            fallback_strategy: String::new(),
            fault_keys: Vec::new(),
            all_dp_unhealthy: false,
            collection_complete: false,
            collection_timed_out: false,
            engine_fault_observed: false,
            all_dp_removed: false,
            hardware_fault_observed: false,
            hardware_wait_timed_out: false,
            hardware_affected_ranks: Vec::new(),
            hardware_ft_observed: false,
            already_removed_fault_keys: Vec::new(),
            engine_recovery_eligible: true,
            hardware_mapping_complete: true,
        }
    }
}

/// One engine FT entry (`NodeManager` fault-tolerance status payload).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtEntryStatus {
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ft_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ft_error: Option<String>,
    /// Unknown NodeManager fields are preserved verbatim.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl FtEntryStatus {
    /// Build a status with only the `status` field.
    #[must_use]
    pub fn new(status: &str) -> Self {
        Self {
            status: status.to_string(),
            ..Self::default()
        }
    }

    /// Build a status with `status` and `ft_state`.
    #[must_use]
    pub fn with_state(status: &str, ft_state: &str) -> Self {
        Self {
            status: status.to_string(),
            ft_state: Some(ft_state.to_string()),
            ..Self::default()
        }
    }

    /// State tuple used by the Python classifiers `(status, ft_state)`.
    #[must_use]
    pub fn state(&self) -> (&str, Option<&str>) {
        (self.status.as_str(), self.ft_state.as_deref())
    }
}

/// Persistable shape of one instance's DP scale-down runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtRuntime {
    pub instance_id: i64,
    pub phase: FtPhase,
    pub original_dp_ranks: Vec<i64>,
    pub request_id: String,
    pub dead_committed: Vec<i64>,
    /// Ranks still advertised to the Coordinator while phase is WARMING_UP.
    pub serving_dp_ranks: Vec<i64>,
    pub pending_removed_ranks: Vec<i64>,
    pub fallback_strategy: String,
    pub gate: GateSnapshot,
    pub engine_statuses: BTreeMap<i64, FtEntryStatus>,
    pub serving_published: bool,
    pub reconfiguration_dispatched: bool,
    pub last_error: Option<String>,
    /// Elastic-EP DP master elected at scale-down.
    pub dp_master_rank: Option<i64>,
    pub dp_master_ip: Option<String>,
}

impl Default for FtRuntime {
    fn default() -> Self {
        Self {
            instance_id: 0,
            phase: FtPhase::Normal,
            original_dp_ranks: Vec::new(),
            request_id: String::new(),
            dead_committed: Vec::new(),
            serving_dp_ranks: Vec::new(),
            pending_removed_ranks: Vec::new(),
            fallback_strategy: String::new(),
            gate: GateSnapshot::default(),
            engine_statuses: BTreeMap::new(),
            serving_published: true,
            reconfiguration_dispatched: false,
            last_error: None,
            dp_master_rank: None,
            dp_master_ip: None,
        }
    }
}

impl FtRuntime {
    /// Create a runtime row for `instance_id` with Python defaults.
    #[must_use]
    pub fn new(instance_id: i64) -> Self {
        Self {
            instance_id,
            ..Self::default()
        }
    }

    /// Python `FtRuntime.to_dict()`: the record plus derived `alive_dp_ranks`
    /// and `can_serve`.
    #[must_use]
    pub fn to_dict(&self) -> serde_json::Value {
        let unavailable: BTreeSet<i64> = self
            .dead_committed
            .iter()
            .copied()
            .chain(self.pending_removed_ranks.iter().copied())
            .collect();
        let alive: Vec<i64> = self
            .original_dp_ranks
            .iter()
            .copied()
            .filter(|rank| !unavailable.contains(rank))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let engine_statuses: BTreeMap<String, serde_json::Value> = self
            .engine_statuses
            .iter()
            .map(|(rank, status)| {
                (
                    rank.to_string(),
                    serde_json::to_value(status).unwrap_or(serde_json::Value::Null),
                )
            })
            .collect();
        serde_json::json!({
            "instance_id": self.instance_id,
            "phase": self.phase.as_str(),
            "original_dp_ranks": self.original_dp_ranks,
            "request_id": self.request_id,
            "dead_committed": self.dead_committed,
            "serving_dp_ranks": self.serving_dp_ranks,
            "pending_removed_ranks": self.pending_removed_ranks,
            "fallback_strategy": self.fallback_strategy,
            "gate": {
                "allowed": self.gate.allowed,
                "reason_codes": self.gate.reason_codes,
            },
            "engine_statuses": engine_statuses,
            "serving_published": self.serving_published,
            "reconfiguration_dispatched": self.reconfiguration_dispatched,
            "last_error": self.last_error,
            "dp_master_rank": self.dp_master_rank,
            "dp_master_ip": self.dp_master_ip,
            "alive_dp_ranks": alive,
            "can_serve": self.phase.can_serve_phase() && self.serving_published,
        })
    }
}

/// A typed field assignment for [`FtRuntimeStore::transition`].
#[derive(Debug, Clone, Default)]
pub struct FtRuntimePatch {
    pub phase: Option<FtPhase>,
    pub original_dp_ranks: Option<Vec<i64>>,
    pub request_id: Option<String>,
    pub dead_committed: Option<Vec<i64>>,
    pub serving_dp_ranks: Option<Vec<i64>>,
    pub pending_removed_ranks: Option<Vec<i64>>,
    pub fallback_strategy: Option<String>,
    pub gate: Option<GateSnapshot>,
    pub engine_statuses: Option<BTreeMap<i64, FtEntryStatus>>,
    pub serving_published: Option<bool>,
    pub reconfiguration_dispatched: Option<bool>,
    /// Outer `Some` sets the field; `Some(None)` clears it.
    pub last_error: Option<Option<String>>,
    pub dp_master_rank: Option<Option<i64>>,
    pub dp_master_ip: Option<Option<String>>,
}

impl FtRuntimePatch {
    /// Apply the patch; returns whether a durable field actually changed.
    fn apply(&self, runtime: &mut FtRuntime) -> bool {
        let mut durable = false;
        if let Some(value) = self.phase {
            durable |= runtime.phase != value;
            runtime.phase = value;
        }
        if let Some(value) = &self.original_dp_ranks {
            durable |= runtime.original_dp_ranks != *value;
            runtime.original_dp_ranks.clone_from(value);
        }
        if let Some(value) = &self.request_id {
            runtime.request_id.clone_from(value);
        }
        if let Some(value) = &self.dead_committed {
            durable |= runtime.dead_committed != *value;
            runtime.dead_committed.clone_from(value);
        }
        if let Some(value) = &self.serving_dp_ranks {
            runtime.serving_dp_ranks.clone_from(value);
        }
        if let Some(value) = &self.pending_removed_ranks {
            runtime.pending_removed_ranks.clone_from(value);
        }
        if let Some(value) = &self.fallback_strategy {
            durable |= runtime.fallback_strategy != *value;
            runtime.fallback_strategy.clone_from(value);
        }
        if let Some(value) = &self.gate {
            runtime.gate = value.clone();
        }
        if let Some(value) = &self.engine_statuses {
            runtime.engine_statuses.clone_from(value);
        }
        if let Some(value) = self.serving_published {
            runtime.serving_published = value;
        }
        if let Some(value) = self.reconfiguration_dispatched {
            durable |= runtime.reconfiguration_dispatched != value;
            runtime.reconfiguration_dispatched = value;
        }
        if let Some(value) = &self.last_error {
            runtime.last_error.clone_from(value);
        }
        if let Some(value) = &self.dp_master_rank {
            durable |= runtime.dp_master_rank != *value;
            runtime.dp_master_rank = *value;
        }
        if let Some(value) = &self.dp_master_ip {
            durable |= runtime.dp_master_ip != *value;
            runtime.dp_master_ip.clone_from(value);
        }
        durable
    }
}

/// Thread-safe runtime store with minimal durable recovery state.
#[derive(Default)]
pub struct FtRuntimeStore {
    instances: BTreeMap<i64, FtRuntime>,
    persist_callback: Option<Box<dyn FnMut() -> bool>>,
}

impl std::fmt::Debug for FtRuntimeStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FtRuntimeStore")
            .field("instances", &self.instances)
            .finish_non_exhaustive()
    }
}

impl FtRuntimeStore {
    /// Create an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the callback fired after a durable field changes.
    pub fn set_persist_callback(&mut self, callback: Option<Box<dyn FnMut() -> bool>>) {
        self.persist_callback = callback;
    }

    /// Return a detached copy, creating the row when missing.
    pub fn get_or_create(&mut self, instance_id: i64) -> FtRuntime {
        self.instances
            .entry(instance_id)
            .or_insert_with(|| FtRuntime::new(instance_id))
            .clone()
    }

    /// Insert a detached copy of `runtime`.
    pub fn put(&mut self, runtime: FtRuntime) {
        self.instances.insert(runtime.instance_id, runtime);
    }

    /// Atomically update selected runtime fields and return a detached snapshot.
    pub fn transition(&mut self, instance_id: i64, patch: FtRuntimePatch) -> FtRuntime {
        let entry = self
            .instances
            .entry(instance_id)
            .or_insert_with(|| FtRuntime::new(instance_id));
        let durable_changed = patch.apply(entry);
        let snapshot = entry.clone();
        if durable_changed {
            if let Some(callback) = self.persist_callback.as_mut() {
                callback();
            }
        }
        snapshot
    }

    /// Dict view of one runtime row, or `None`.
    #[must_use]
    pub fn get(&self, instance_id: i64) -> Option<serde_json::Value> {
        self.instances.get(&instance_id).map(FtRuntime::to_dict)
    }

    /// Typed snapshot of one runtime row.
    #[must_use]
    pub fn snapshot(&self, instance_id: i64) -> Option<&FtRuntime> {
        self.instances.get(&instance_id)
    }

    /// Dict view of every row, ordered by instance id.
    #[must_use]
    pub fn list(&self) -> Vec<serde_json::Value> {
        self.instances.values().map(FtRuntime::to_dict).collect()
    }

    /// Remove one obsolete instance runtime and persist durable deletion.
    pub fn remove(&mut self, instance_id: i64) -> bool {
        let removed = self.instances.remove(&instance_id);
        let persist = removed.as_ref().is_some_and(|runtime| {
            !matches!(runtime.phase, FtPhase::Disabled | FtPhase::Normal)
                || !runtime.dead_committed.is_empty()
        });
        if persist {
            if let Some(callback) = self.persist_callback.as_mut() {
                callback();
            }
        }
        removed.is_some()
    }

    /// Fields required to restore committed topology or fail an interrupted attempt.
    #[must_use]
    pub fn persistent_data(&self) -> BTreeMap<String, serde_json::Value> {
        let mut out = BTreeMap::new();
        for (instance_id, runtime) in &self.instances {
            if matches!(runtime.phase, FtPhase::Disabled | FtPhase::Normal)
                && runtime.dead_committed.is_empty()
            {
                continue;
            }
            let mut payload = serde_json::json!({
                "instance_id": instance_id,
                "phase": runtime.phase.as_str(),
                "original_dp_ranks": runtime.original_dp_ranks,
                "dead_committed": runtime.dead_committed,
                "fallback_strategy": runtime.fallback_strategy,
                "reconfiguration_dispatched": runtime.reconfiguration_dispatched,
            });
            if let Some(master) = runtime.dp_master_rank {
                payload["dp_master_rank"] = serde_json::json!(master);
            }
            if let Some(ip) = &runtime.dp_master_ip {
                payload["dp_master_ip"] = serde_json::json!(ip);
            }
            out.insert(instance_id.to_string(), payload);
        }
        out
    }

    /// Drop the scale-down elected master (whole-instance restart / reconfig).
    pub fn clear_dp_master(&mut self, instance_id: i64) {
        let Some(runtime) = self.instances.get(&instance_id) else {
            return;
        };
        if runtime.dp_master_rank.is_none() && runtime.dp_master_ip.is_none() {
            return;
        }
        self.transition(
            instance_id,
            FtRuntimePatch {
                dp_master_rank: Some(None),
                dp_master_ip: Some(None),
                ..FtRuntimePatch::default()
            },
        );
    }

    /// Restore committed views; returns interrupted attempts that must use
    /// their fallback (`instance_id -> fallback strategy`).
    pub fn restore_persistent_data(&mut self, data: &serde_json::Value) -> BTreeMap<i64, String> {
        let Some(object) = data.as_object() else {
            return BTreeMap::new();
        };
        let mut restored = BTreeMap::new();
        let mut interrupted = BTreeMap::new();
        for (raw_id, raw) in object {
            let Some(raw) = raw.as_object() else {
                continue;
            };
            let Some((runtime, interrupted_fallback)) = Self::restore_row(raw_id, raw) else {
                continue;
            };
            if let Some(fallback) = interrupted_fallback {
                interrupted.insert(runtime.instance_id, fallback);
            }
            restored.insert(runtime.instance_id, runtime);
        }
        self.instances = restored;
        interrupted
    }

    fn restore_row(
        raw_id: &str,
        raw: &serde_json::Map<String, serde_json::Value>,
    ) -> Option<(FtRuntime, Option<String>)> {
        let instance_id = match raw.get("instance_id") {
            Some(value) => value.as_i64()?,
            None => raw_id.parse::<i64>().ok()?,
        };
        let phase = match raw.get("phase") {
            None => FtPhase::Normal,
            Some(value) => FtPhase::parse(value.as_str()?)?,
        };
        let original_dp_ranks = Self::restore_ranks(raw.get("original_dp_ranks"))?;
        let dead_committed = Self::restore_ranks(raw.get("dead_committed"))?;
        let mut fallback = raw
            .get("fallback_strategy")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        let reconfiguration_dispatched = raw
            .get("reconfiguration_dispatched")
            .and_then(serde_json::Value::as_bool)
            == Some(true);

        let (restored_phase, error, interrupted_fallback) = if matches!(
            phase,
            FtPhase::PostScaleCleanup | FtPhase::ScaledDownRunning
        ) {
            (FtPhase::ScaledDownRunning, None, None)
        } else if phase == FtPhase::Reconfiguring && reconfiguration_dispatched {
            (FtPhase::Reconfiguring, None, None)
        } else if matches!(
            phase,
            FtPhase::Deciding
                | FtPhase::WaitingEngineFault
                | FtPhase::ScalingDown
                | FtPhase::Reconfiguring
                | FtPhase::WarmingUp
        ) {
            if fallback.is_empty() {
                fallback = "InstanceReconfigurationStrategy".to_string();
            }
            let message = if phase == FtPhase::WarmingUp {
                "controller restarted during DP scale-up; original fallback required"
            } else {
                "controller restarted during DP scale-down; original fallback required"
            };
            (
                FtPhase::Reconfiguring,
                Some(message.to_string()),
                Some(fallback.clone()),
            )
        } else {
            (phase, None, None)
        };

        let (dp_master_rank, dp_master_ip) = if restored_phase == FtPhase::ScaledDownRunning {
            (
                Self::restore_optional_rank(raw.get("dp_master_rank"))?,
                Self::restore_optional_ip(raw.get("dp_master_ip"))?,
            )
        } else {
            (None, None)
        };

        Some((
            FtRuntime {
                instance_id,
                phase: restored_phase,
                original_dp_ranks,
                dead_committed: dead_committed.clone(),
                fallback_strategy: fallback,
                reconfiguration_dispatched,
                serving_published: dead_committed.is_empty() && restored_phase == FtPhase::Normal,
                last_error: error,
                dp_master_rank,
                dp_master_ip,
                ..FtRuntime::new(instance_id)
            },
            interrupted_fallback,
        ))
    }

    fn restore_ranks(raw: Option<&serde_json::Value>) -> Option<Vec<i64>> {
        let value = raw?;
        let array = value.as_array()?;
        let mut ranks = Vec::with_capacity(array.len());
        for item in array {
            let rank = item.as_i64()?;
            if rank < 0 {
                return None;
            }
            ranks.push(rank);
        }
        ranks.sort_unstable();
        ranks.dedup();
        Some(ranks)
    }

    fn restore_optional_rank(raw: Option<&serde_json::Value>) -> Option<Option<i64>> {
        match raw {
            None | Some(serde_json::Value::Null) => Some(None),
            Some(value) => {
                let rank = value.as_i64()?;
                (rank >= 0).then_some(Some(rank))
            }
        }
    }

    fn restore_optional_ip(raw: Option<&serde_json::Value>) -> Option<Option<String>> {
        match raw {
            None | Some(serde_json::Value::Null) => Some(None),
            Some(serde_json::Value::String(value)) => {
                Some((!value.is_empty()).then(|| value.clone()))
            }
            Some(_) => None,
        }
    }

    /// Atomically converge serving publication without overwriting a newer phase.
    pub fn mark_serving_published(&mut self, instance_ids: &BTreeSet<i64>) {
        for instance_id in instance_ids {
            let Some(runtime) = self.instances.get_mut(instance_id) else {
                continue;
            };
            if !runtime.phase.can_serve_phase() {
                continue;
            }
            runtime.serving_published = true;
            if let Some(error) = &runtime.last_error {
                let kept: Vec<&str> = error
                    .split("; ")
                    .filter(|part| !part.starts_with("ServingOverlay publication pending"))
                    .collect();
                let joined = kept.join("; ");
                runtime.last_error = (!joined.is_empty()).then_some(joined);
            }
        }
    }

    /// Restore the last committed topology and wait for Coordinator republication.
    pub fn prepare_after_engine_relaunch(&mut self, instance_id: i64) {
        let Some(runtime) = self.instances.get_mut(&instance_id) else {
            return;
        };
        if runtime.phase != FtPhase::Reconfiguring {
            return;
        }
        runtime.phase = if runtime.dead_committed.is_empty() {
            FtPhase::Normal
        } else {
            FtPhase::ScaledDownRunning
        };
        runtime.pending_removed_ranks.clear();
        runtime.serving_published = false;
        runtime.last_error = None;
    }

    /// Restore the last committed serving topology after evidence self-clears.
    pub fn resume_after_fault_clear(&mut self, instance_id: i64) -> Option<FtRuntime> {
        let runtime = self.instances.get_mut(&instance_id)?;
        if runtime.phase != FtPhase::WaitingEngineFault {
            return None;
        }
        runtime.phase = if runtime.dead_committed.is_empty() {
            FtPhase::Normal
        } else {
            FtPhase::ScaledDownRunning
        };
        runtime.pending_removed_ranks.clear();
        runtime.engine_statuses.clear();
        runtime.serving_published = false;
        runtime.last_error = None;
        Some(runtime.clone())
    }

    /// Close scale-down history after recovery dispatch.
    pub fn mark_instance_reconfiguration_dispatched(&mut self, instance_id: i64) {
        self.transition(
            instance_id,
            FtRuntimePatch {
                phase: Some(FtPhase::Reconfiguring),
                original_dp_ranks: Some(Vec::new()),
                request_id: Some(String::new()),
                dead_committed: Some(Vec::new()),
                pending_removed_ranks: Some(Vec::new()),
                gate: Some(GateSnapshot::default()),
                engine_statuses: Some(BTreeMap::new()),
                serving_published: Some(false),
                reconfiguration_dispatched: Some(true),
                last_error: Some(None),
                ..FtRuntimePatch::default()
            },
        );
    }

    /// Drop every row.
    pub fn clear(&mut self) {
        self.instances.clear();
    }
}

/// Resolve stable original DP ranks from the Instance endpoint topology.
pub struct TopologyResolver;

impl TopologyResolver {
    /// Return and validate the immutable external-LB DP rank coordinate space.
    pub fn original_dp_ranks(instance: &Instance) -> Result<Vec<i64>, String> {
        let dp_size = instance
            .parallel_config
            .as_ref()
            .map_or(0, |parallel| parallel.dp_size);
        if dp_size <= 0 {
            return Err("instance DP size is unavailable".to_string());
        }
        let ranks: Vec<i64> = instance
            .all_endpoints(false)
            .iter()
            .map(|endpoint| endpoint.id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let expected: Vec<i64> = (0..dp_size).collect();
        if ranks != expected {
            return Err(format!(
                "routable endpoint ids do not match original DP ranks: {ranks:?}"
            ));
        }
        Ok(ranks)
    }

    /// Return the original DP ranks hosted by each Pod IP.
    pub fn pod_dp_ranks(instance: &Instance) -> Result<BTreeMap<String, BTreeSet<i64>>, String> {
        let original_ranks: BTreeSet<i64> =
            Self::original_dp_ranks(instance)?.into_iter().collect();
        let mut result = BTreeMap::new();
        for (pod_ip, pod_endpoints) in &instance.endpoints {
            let ranks: BTreeSet<i64> = pod_endpoints
                .values()
                .map(|endpoint| endpoint.id)
                .filter(|id| original_ranks.contains(id))
                .collect();
            if !ranks.is_empty() {
                result.insert(pod_ip.clone(), ranks);
            }
        }
        Ok(result)
    }

    /// Expand seed ranks to every original DP rank on any touched Pod.
    pub fn expand_problem_pod_ranks(
        instance: &Instance,
        seed_ranks: &BTreeSet<i64>,
    ) -> Result<BTreeSet<i64>, String> {
        if seed_ranks.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut expanded = BTreeSet::new();
        for pod_ranks in Self::pod_dp_ranks(instance)?.values() {
            if !pod_ranks.is_disjoint(seed_ranks) {
                expanded.extend(pod_ranks.iter().copied());
            }
        }
        Ok(expanded)
    }

    /// Keep-size for Elastic EP recovery after emptying whole problem Pods.
    ///
    /// `expanded` must already be the union of whole Pods. At least one rank
    /// must survive.
    #[must_use]
    pub fn elastic_pod_cut_target_dp(
        original_ranks: &BTreeSet<i64>,
        expanded_ranks: &BTreeSet<i64>,
    ) -> Option<i64> {
        if expanded_ranks.is_empty() {
            return None;
        }
        if original_ranks.is_empty() || !expanded_ranks.is_subset(original_ranks) {
            return None;
        }
        let keep = original_ranks.len() as i64 - expanded_ranks.len() as i64;
        (keep >= 1).then_some(keep)
    }

    /// Pods whose complete original DP set has been removed.
    pub fn recyclable_pods(
        instance: &Instance,
        dead_committed: &BTreeSet<i64>,
    ) -> Result<Vec<String>, String> {
        Ok(Self::pod_dp_ranks(instance)?
            .into_iter()
            .filter(|(_, ranks)| ranks.is_subset(dead_committed))
            .map(|(pod_ip, _)| pod_ip)
            .collect())
    }

    /// True when every failed rank sits on a Pod that can be stopped entirely.
    #[must_use]
    pub fn can_stop_all_problem_pods(instance: &Instance, dead_ranks: &BTreeSet<i64>) -> bool {
        if dead_ranks.is_empty() {
            return false;
        }
        let Ok(pod_ranks) = Self::pod_dp_ranks(instance) else {
            return false;
        };
        let mut covered = BTreeSet::new();
        for ranks in pod_ranks.values() {
            if !ranks.is_empty() && ranks.is_subset(dead_ranks) {
                covered.extend(ranks.iter().copied());
            }
        }
        dead_ranks.is_subset(&covered)
    }
}

/// Normalize fault-manager evidence into original DP-rank coordinates.
pub struct FaultNormalizer;

impl FaultNormalizer {
    /// Whether node hardware evidence belongs to this instance.
    #[must_use]
    pub fn hardware_fault_affects_instance(
        instance: &Instance,
        pod_ip: &str,
        fault: &FaultInfo,
    ) -> bool {
        if fault.npu_name.is_empty() {
            return true;
        }
        let device_ids = parse_npu_chip_ids(&fault.npu_name);
        if device_ids.is_empty() {
            return true;
        }
        let Some(pod_endpoints) = instance.endpoints.get(pod_ip) else {
            return true;
        };
        let owned: BTreeSet<i64> = pod_endpoints
            .values()
            .flat_map(|endpoint| endpoint.device_infos.iter())
            .filter_map(|device| device.device_id.trim().parse::<i64>().ok())
            .collect();
        // Preserve conservative node-level behavior for legacy registrations
        // that do not carry endpoint device ownership.
        owned.is_empty() || !device_ids.is_disjoint(&owned)
    }

    /// Definitively dead engine ranks (engine status `1`), ignoring Mask.
    #[must_use]
    pub fn software_dp_ranks(faults: &[FaultInfo]) -> BTreeSet<i64> {
        let mut dead = BTreeSet::new();
        for fault in faults {
            let Some(engine_id) = fault.engine_id else {
                continue;
            };
            if fault.engine_status == Some(1) {
                dead.insert(engine_id);
            }
        }
        // UNHEALTHY identifies an apply-capable engine, not the failed rank:
        // peer survivors can all become UNHEALTHY after a collective failure.
        dead
    }

    /// Map MindCluster node/device evidence to Motor-owned DP endpoint topology.
    ///
    /// Returns the candidate endpoint ids and the fault keys that matched at
    /// least one endpoint.
    #[must_use]
    pub fn hardware_dp_ranks(
        instance: &Instance,
        faults: &[(String, String, FaultInfo)],
    ) -> (BTreeSet<i64>, BTreeSet<String>) {
        let mut candidates = BTreeSet::new();
        let mut mapped = BTreeSet::new();
        for (fault_key, pod_ip, fault) in faults {
            let Some(pod_endpoints) = instance.endpoints.get(pod_ip) else {
                continue;
            };
            if pod_endpoints.is_empty() {
                continue;
            }
            if fault.npu_name.is_empty() {
                candidates.extend(pod_endpoints.values().map(|endpoint| endpoint.id));
                mapped.insert(fault_key.clone());
                continue;
            }
            let device_ids = parse_npu_chip_ids(&fault.npu_name);
            if device_ids.is_empty() {
                continue;
            }
            let mut matched = false;
            for endpoint in pod_endpoints.values() {
                if endpoint.device_infos.iter().any(|device| {
                    device
                        .device_id
                        .trim()
                        .parse::<i64>()
                        .is_ok_and(|id| device_ids.contains(&id))
                }) {
                    candidates.insert(endpoint.id);
                    matched = true;
                }
            }
            if matched {
                mapped.insert(fault_key.clone());
            }
        }
        (candidates, mapped)
    }
}

/// How legacy partial-loss handling yields to the current DP runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialLossPolicy {
    pub protect_transaction: bool,
    pub ignored_dead_ranks: BTreeSet<i64>,
    pub suppress_legacy_shutdown: bool,
}

impl PartialLossPolicy {
    /// Return one coherent policy from a single runtime snapshot.
    #[must_use]
    pub fn for_instance(store: &FtRuntimeStore, instance_id: i64) -> Self {
        let Some(runtime) = store.snapshot(instance_id) else {
            return Self::default();
        };
        match runtime.phase {
            FtPhase::Deciding
            | FtPhase::WaitingEngineFault
            | FtPhase::ScalingDown
            | FtPhase::PostScaleCleanup => Self {
                protect_transaction: true,
                ignored_dead_ranks: BTreeSet::new(),
                suppress_legacy_shutdown: true,
            },
            FtPhase::ScaledDownRunning | FtPhase::WarmingUp => Self {
                protect_transaction: false,
                ignored_dead_ranks: runtime.dead_committed.iter().copied().collect(),
                suppress_legacy_shutdown: true,
            },
            _ => Self::default(),
        }
    }
}

/// Ranks already committed by successful scale-down rounds.
#[must_use]
pub fn committed_dp_ranks(store: &FtRuntimeStore, instance_id: i64) -> BTreeSet<i64> {
    store
        .snapshot(instance_id)
        .map(|runtime| runtime.dead_committed.iter().copied().collect())
        .unwrap_or_default()
}
