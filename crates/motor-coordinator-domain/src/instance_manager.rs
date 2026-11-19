// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Available / unavailable / paused instance pools (`domain/instance_manager.py`).
//!
//! The manager is pure: Python's `asyncio.Lock` is replaced by `&mut self`, so
//! the owner (the scheduler server, p12) is the single writer. Every identity,
//! SET-diff and workload-ledger rule is preserved:
//!
//! * ADD rejects an ID that belongs to a different instance identity;
//! * DEL with endpoints rejects an identity mismatch but accepts reordered
//!   endpoint groups;
//! * SET computes add/remove diffs, moves unavailable/paused entries back to
//!   available and refreshes structurally changed entries in place;
//! * workload updates clamp negative ledgers to zero and rebuild the aggregate
//!   from sibling endpoints when a floor happens.
//!
//! The only external action inherited from Python — conductor KV registration —
//! is a [`KvInstanceRegistrar`] port; the HTTP implementation lands in p17.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use motor_types::{Endpoint, Instance, PDRole, Workload};

use crate::scheduling::{readiness_from_instances, role_from_str, InstanceReadiness};

/// Scheduler-process instance manager.
pub const TYPE_SCHEDULER: &str = "schedule";
/// Management-process instance manager (the only one registering KV instances).
pub const TYPE_MGMT: &str = "mgmt";
/// Observability-process mirror.
pub const TYPE_OBS: &str = "obs";

/// Instance refresh event sent by the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshEvent {
    Add,
    Del,
    Set,
    Pause,
    Resume,
}

impl RefreshEvent {
    /// Parse the frozen wire value (`add|del|set|pause|resume`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "add" => Some(Self::Add),
            "del" => Some(Self::Del),
            "set" => Some(Self::Set),
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            _ => None,
        }
    }

    /// Frozen wire value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Del => "del",
            Self::Set => "set",
            Self::Pause => "pause",
            Self::Resume => "resume",
        }
    }
}

/// Update direction for [`InstanceManager::update_instance_state`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateInstanceMode {
    Available,
    Unavailable,
}

impl UpdateInstanceMode {
    /// Frozen enum value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Refresh validation failure. Callers map this to a 400-class response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshError {
    /// The same request carried one instance ID twice.
    DuplicateInstanceIds,
    /// The ID already belongs to a different instance identity.
    InstanceIdConflict(i64),
    /// An endpoint-based deletion does not match the registered identity.
    InstanceIdMismatch(i64),
    /// The submitted role is not a known `PDRole` value.
    InvalidRole { instance_id: i64, role: String },
}

impl fmt::Display for RefreshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateInstanceIds => {
                formatter.write_str("duplicate instance IDs in one request")
            }
            Self::InstanceIdConflict(instance_id) => write!(
                formatter,
                "instance ID {instance_id} already belongs to another instance"
            ),
            Self::InstanceIdMismatch(instance_id) => write!(
                formatter,
                "instance ID {instance_id} does not match the registered instance"
            ),
            Self::InvalidRole { instance_id, role } => write!(
                formatter,
                "instance ID {instance_id} has an invalid role {role:?}"
            ),
        }
    }
}

impl std::error::Error for RefreshError {}

/// Conductor KV registration port (implemented by `motor-coordinator-api`, p17).
pub trait KvInstanceRegistrar {
    /// Register instances with the conductor.
    fn register(&mut self, instances: &[Instance]);
    /// Unregister instances from the conductor.
    fn unregister(&mut self, instances: &[Instance]);
}

/// Default registrar: does nothing (scheduler/obs mirrors never call the API).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopKvInstanceRegistrar;

impl KvInstanceRegistrar for NoopKvInstanceRegistrar {
    fn register(&mut self, _instances: &[Instance]) {}

    fn unregister(&mut self, _instances: &[Instance]) {}
}

/// Available / unavailable / paused instance pools plus the workload ledger.
pub struct InstanceManager {
    typename: String,
    registrar: Box<dyn KvInstanceRegistrar>,
    available_pool: BTreeMap<i64, Instance>,
    unavailable_pool: BTreeMap<i64, Instance>,
    paused_pool: BTreeMap<i64, Instance>,
    encode_ids: BTreeSet<i64>,
    prefill_ids: BTreeSet<i64>,
    decode_ids: BTreeSet<i64>,
    union_ids: BTreeSet<i64>,
    endpoint_pods: HashMap<(i64, i64), String>,
    indexed_instances: BTreeSet<i64>,
}

impl InstanceManager {
    /// Build a manager with the given process typename and no KV registrar.
    #[must_use]
    pub fn new(typename: impl Into<String>) -> Self {
        Self::with_registrar(typename, Box::new(NoopKvInstanceRegistrar))
    }

    /// Build a manager with an injected KV registrar.
    #[must_use]
    pub fn with_registrar(
        typename: impl Into<String>,
        registrar: Box<dyn KvInstanceRegistrar>,
    ) -> Self {
        Self {
            typename: typename.into(),
            registrar,
            available_pool: BTreeMap::new(),
            unavailable_pool: BTreeMap::new(),
            paused_pool: BTreeMap::new(),
            encode_ids: BTreeSet::new(),
            prefill_ids: BTreeSet::new(),
            decode_ids: BTreeSet::new(),
            union_ids: BTreeSet::new(),
            endpoint_pods: HashMap::new(),
            indexed_instances: BTreeSet::new(),
        }
    }

    /// Process typename this manager was built for.
    #[must_use]
    pub fn typename(&self) -> &str {
        &self.typename
    }

    /// Readiness inferred from the available role pools.
    #[must_use]
    pub fn get_required_instances_status(&self) -> InstanceReadiness {
        let instances: Vec<&Instance> = self
            .encode_ids
            .iter()
            .chain(self.prefill_ids.iter())
            .chain(self.decode_ids.iter())
            .chain(self.union_ids.iter())
            .filter_map(|instance_id| self.available_pool.get(instance_id))
            .collect();
        readiness_from_instances(instances)
    }

    /// Whether the current topology can serve requests.
    #[must_use]
    pub fn has_required_instances(&self) -> bool {
        self.get_required_instances_status().is_run(false)
    }

    /// Drop every pool entry.
    pub fn stop(&mut self) {
        self.available_pool.clear();
        self.unavailable_pool.clear();
        self.paused_pool.clear();
        self.encode_ids.clear();
        self.prefill_ids.clear();
        self.decode_ids.clear();
        self.union_ids.clear();
        self.endpoint_pods.clear();
        self.indexed_instances.clear();
    }

    /// Available instances for a role (`None` = all roles).
    ///
    /// Returns owned clones; the Python API returns a read-only view over the
    /// live objects. Callers must treat the result as a snapshot.
    #[must_use]
    pub fn get_available_instances(&self, role: Option<PDRole>) -> BTreeMap<i64, Instance> {
        match role {
            None => {
                let mut merged = BTreeMap::new();
                for role in [
                    PDRole::Encode,
                    PDRole::Prefill,
                    PDRole::Decode,
                    PDRole::Union,
                ] {
                    merged.extend(self.collect_role(role));
                }
                merged
            }
            Some(role) => self.collect_role(role),
        }
    }

    /// Available instances for a wire role string; unknown roles return empty.
    #[must_use]
    pub fn get_available_instances_by_role(&self, role: &str) -> BTreeMap<i64, Instance> {
        role_from_str(role).map_or_else(BTreeMap::new, |role| {
            self.get_available_instances(Some(role))
        })
    }

    /// Copies of the available and unavailable pools.
    #[must_use]
    pub fn get_all_instances(&self) -> (BTreeMap<i64, Instance>, BTreeMap<i64, Instance>) {
        (self.available_pool.clone(), self.unavailable_pool.clone())
    }

    /// Available, unavailable and paused instances.
    #[must_use]
    pub fn snapshot_instances(&self) -> Vec<Instance> {
        self.available_pool
            .values()
            .chain(self.unavailable_pool.values())
            .chain(self.paused_pool.values())
            .cloned()
            .collect()
    }

    /// Pool name tracking `instance_id`, if any.
    #[must_use]
    pub fn get_tracked_instance_pool(&self, instance_id: i64) -> Option<&'static str> {
        if self.available_pool.contains_key(&instance_id) {
            return Some("available");
        }
        if self.unavailable_pool.contains_key(&instance_id) {
            return Some("unavailable");
        }
        if self.paused_pool.contains_key(&instance_id) {
            return Some("paused");
        }
        None
    }

    /// Validate an instance refresh without modifying pools.
    pub fn validate_refresh_instances(
        &self,
        event: RefreshEvent,
        instances: &[Instance],
    ) -> Result<(), RefreshError> {
        let mut seen = BTreeSet::new();
        for instance in instances {
            if !seen.insert(instance.id) {
                return Err(RefreshError::DuplicateInstanceIds);
            }
        }

        if matches!(
            event,
            RefreshEvent::Add | RefreshEvent::Set | RefreshEvent::Resume
        ) {
            for instance in instances {
                if role_from_str(&instance.role).is_none() {
                    return Err(RefreshError::InvalidRole {
                        instance_id: instance.id,
                        role: instance.role.clone(),
                    });
                }
            }
        }

        match event {
            RefreshEvent::Add => {
                for instance in instances {
                    if let Some(existing) = self.find_instance_by_id(instance.id) {
                        if !same_add_identity(existing, instance) {
                            return Err(RefreshError::InstanceIdConflict(instance.id));
                        }
                    }
                }
            }
            RefreshEvent::Del => {
                for instance in instances {
                    let Some(existing) = self.find_instance_by_id(instance.id) else {
                        continue;
                    };
                    if instance.endpoints.is_empty() {
                        continue;
                    }
                    if !same_delete_identity(existing, instance) {
                        return Err(RefreshError::InstanceIdMismatch(instance.id));
                    }
                }
            }
            RefreshEvent::Set | RefreshEvent::Pause | RefreshEvent::Resume => {}
        }
        Ok(())
    }

    /// Apply an instance refresh.
    ///
    /// Returns `(changed, removed_ids)`. `removed_ids` is non-empty only for
    /// SET: IDs absent from the payload that were removed from pools (a true
    /// delete, not a same-ID refresh or an unavailable/paused move).
    pub fn refresh_instances(
        &mut self,
        event: RefreshEvent,
        instances: &[Instance],
    ) -> Result<(bool, Vec<i64>), RefreshError> {
        self.validate_refresh_instances(event, instances)?;
        let outcome = match event {
            RefreshEvent::Add => (self.add_instances(instances)?, Vec::new()),
            RefreshEvent::Del => {
                let modified = self.delete_instances(instances);
                self.register_kv_instance(instances, false);
                (modified, Vec::new())
            }
            RefreshEvent::Set => self.apply_set_diff(instances)?,
            RefreshEvent::Pause => (self.pause_instances(instances), Vec::new()),
            RefreshEvent::Resume => (self.resume_instances(instances), Vec::new()),
        };
        Ok(outcome)
    }

    /// Apply a refresh addressed by the wire event string; unknown values are
    /// a no-op returning `(false, [])` (Python logs and ignores them).
    pub fn refresh_instances_by_name(
        &mut self,
        event: &str,
        instances: &[Instance],
    ) -> Result<(bool, Vec<i64>), RefreshError> {
        match RefreshEvent::parse(event) {
            Some(event) => self.refresh_instances(event, instances),
            None => Ok((false, Vec::new())),
        }
    }

    /// Synchronously update an endpoint workload and return its new ledger.
    pub fn update_instance_workload_sync(
        &mut self,
        instance_id: i64,
        endpoint_id: i64,
        workload_change: &Workload,
    ) -> (Option<PDRole>, Option<Workload>) {
        if !self.available_pool.contains_key(&instance_id) {
            return (None, None);
        }
        self.ensure_endpoint_index(instance_id);
        let Some(pod_ip) = self.endpoint_pods.get(&(instance_id, endpoint_id)).cloned() else {
            return (None, None);
        };
        let Some(instance) = self.available_pool.get_mut(&instance_id) else {
            return (None, None);
        };
        let floored;
        let new_workload = {
            let Some(endpoint) = instance
                .endpoints
                .get_mut(&pod_ip)
                .and_then(|endpoints| endpoints.get_mut(&endpoint_id))
            else {
                return (None, None);
            };
            endpoint.workload.active_tokens += workload_change.active_tokens;
            floored = endpoint.workload.active_tokens < 0.0;
            if floored {
                endpoint.workload.active_tokens = 0.0;
            }
            endpoint.workload.clone()
        };

        if floored {
            // Over-release path: a floored endpoint must not hide positive load
            // on its siblings, so rebuild the aggregate from the ledgers.
            rebuild_instance_workload(instance);
        } else {
            instance.gathered_workload.active_tokens += workload_change.active_tokens;
        }
        let role = role_from_str(&instance.role).unwrap_or(PDRole::Union);
        (Some(role), Some(new_workload))
    }

    /// Update an endpoint workload (async Python name).
    pub fn update_instance_workload(
        &mut self,
        instance_id: i64,
        endpoint_id: i64,
        workload_change: &Workload,
    ) {
        let _ = self.update_instance_workload_sync(instance_id, endpoint_id, workload_change);
    }

    /// Role and workload for an endpoint.
    #[must_use]
    pub fn get_endpoint_workload_sync(
        &self,
        instance_id: i64,
        endpoint_id: i64,
    ) -> (Option<PDRole>, Option<Workload>) {
        let Some(instance) = self.available_pool.get(&instance_id) else {
            return (None, None);
        };
        for pod_endpoints in instance.endpoints.values() {
            if let Some(endpoint) = pod_endpoints.get(&endpoint_id) {
                let role = role_from_str(&instance.role).unwrap_or(PDRole::Union);
                return (Some(role), Some(endpoint.workload.clone()));
            }
        }
        (None, None)
    }

    /// Whether `(instance_id, endpoint_id)` exists in the available pool.
    #[must_use]
    pub fn has_instance_endpoint(&self, instance_id: i64, endpoint_id: i64) -> bool {
        self.available_pool
            .get(&instance_id)
            .is_some_and(|instance| {
                instance
                    .endpoints
                    .values()
                    .any(|endpoints| endpoints.contains_key(&endpoint_id))
            })
    }

    /// Delete an instance from the unavailable pool. Returns `true` when removed.
    pub fn delete_unavailable_instance(&mut self, instance_id: i64) -> bool {
        self.unavailable_pool.remove(&instance_id).is_some()
    }

    /// Move an instance between available and unavailable pools.
    pub fn update_instance_state(
        &mut self,
        instance_id: i64,
        update_mode: UpdateInstanceMode,
    ) -> bool {
        match update_mode {
            UpdateInstanceMode::Available => {
                let Some(instance) = self.unavailable_pool.remove(&instance_id) else {
                    return false;
                };
                self.add_instance_to_available_pool(instance)
            }
            UpdateInstanceMode::Unavailable => {
                let Some(instance) = self.available_pool.get(&instance_id).cloned() else {
                    return false;
                };
                if !self.delete_instance_from_available_pool(instance_id) {
                    return false;
                }
                self.unavailable_pool.insert(instance_id, instance);
                true
            }
        }
    }

    /// Structural comparison used by SET to decide whether an ID is refreshed.
    ///
    /// Runtime state (workload, heartbeat timestamps, endpoint status) is
    /// ignored because it is coordinator-owned, not controller-owned.
    #[must_use]
    pub fn instance_needs_update(existing: &Instance, new: &Instance) -> bool {
        if existing.job_name != new.job_name
            || existing.model_name != new.model_name
            || existing.engine_type != new.engine_type
            || existing.dispatch_capabilities != new.dispatch_capabilities
            || existing.role != new.role
            || existing.parallel_config != new.parallel_config
            || existing.enable_multi_endpoints != new.enable_multi_endpoints
        {
            return true;
        }

        let existing_nms: Vec<(String, String, i64)> = existing
            .node_managers
            .iter()
            .map(|info| (info.pod_ip.clone(), info.port.clone(), info.device_num))
            .collect();
        let new_nms: Vec<(String, String, i64)> = new
            .node_managers
            .iter()
            .map(|info| (info.pod_ip.clone(), info.port.clone(), info.device_num))
            .collect();
        if existing_nms != new_nms {
            return true;
        }

        endpoint_signature(existing) != endpoint_signature(new)
    }

    fn collect_role(&self, role: PDRole) -> BTreeMap<i64, Instance> {
        self.role_ids(role)
            .iter()
            .filter_map(|instance_id| {
                self.available_pool
                    .get(instance_id)
                    .map(|instance| (*instance_id, instance.clone()))
            })
            .collect()
    }

    fn role_ids(&self, role: PDRole) -> &BTreeSet<i64> {
        match role {
            PDRole::Encode => &self.encode_ids,
            PDRole::Prefill => &self.prefill_ids,
            PDRole::Decode => &self.decode_ids,
            PDRole::Union => &self.union_ids,
        }
    }

    fn role_ids_mut(&mut self, role: PDRole) -> &mut BTreeSet<i64> {
        match role {
            PDRole::Encode => &mut self.encode_ids,
            PDRole::Prefill => &mut self.prefill_ids,
            PDRole::Decode => &mut self.decode_ids,
            PDRole::Union => &mut self.union_ids,
        }
    }

    fn find_instance_by_id(&self, instance_id: i64) -> Option<&Instance> {
        self.available_pool
            .get(&instance_id)
            .or_else(|| self.unavailable_pool.get(&instance_id))
            .or_else(|| self.paused_pool.get(&instance_id))
    }

    fn find_instance_by_job_name(&self, job_name: &str) -> Option<&Instance> {
        self.available_pool
            .values()
            .chain(self.unavailable_pool.values())
            .chain(self.paused_pool.values())
            .find(|instance| instance.job_name == job_name)
    }

    fn remove_instance_from_all_pools(&mut self, instance_id: i64) -> bool {
        if self.available_pool.contains_key(&instance_id) {
            return self.delete_instance_from_available_pool(instance_id);
        }
        if self.unavailable_pool.remove(&instance_id).is_some() {
            return true;
        }
        self.paused_pool.remove(&instance_id).is_some()
    }

    fn add_instances(&mut self, instances: &[Instance]) -> Result<bool, RefreshError> {
        let mut modified = false;
        let mut added: Vec<Instance> = Vec::new();
        let mut replaced: Vec<Instance> = Vec::new();
        for instance in instances {
            if let Some(existing) = self.find_instance_by_id(instance.id) {
                if !same_add_identity(existing, instance) {
                    return Err(RefreshError::InstanceIdConflict(instance.id));
                }
                // Same ID and identity: a duplicate, keep the existing entry.
                continue;
            }

            if let Some(existing) = self.find_instance_by_job_name(&instance.job_name) {
                if existing.id != instance.id {
                    let stale = existing.clone();
                    self.remove_instance_from_all_pools(stale.id);
                    replaced.push(stale);
                }
            }

            let mut normalized = instance.clone();
            normalized.gathered_workload = Workload::default();
            for pod_endpoints in normalized.endpoints.values_mut() {
                for endpoint in pod_endpoints.values_mut() {
                    endpoint.workload = Workload::default();
                }
            }
            if !self.add_instance_to_available_pool(normalized.clone()) {
                continue;
            }
            modified = true;
            added.push(normalized);
        }
        self.register_kv_instance(&added, true);
        self.register_kv_instance(&replaced, false);
        Ok(modified)
    }

    fn delete_instances(&mut self, instances: &[Instance]) -> bool {
        let mut modified = false;
        for instance in instances {
            if self.unavailable_pool.remove(&instance.id).is_some() {
                modified = true;
                continue;
            }
            if self.paused_pool.remove(&instance.id).is_some() {
                modified = true;
                continue;
            }
            if self.delete_instance_from_available_pool(instance.id) {
                modified = true;
            }
        }
        modified
    }

    fn compute_set_diff(&self, instances: &[Instance]) -> (Vec<Instance>, Vec<Instance>, Vec<i64>) {
        let current_ids: BTreeSet<i64> = self
            .available_pool
            .keys()
            .chain(self.unavailable_pool.keys())
            .chain(self.paused_pool.keys())
            .copied()
            .collect();
        let new_by_id: BTreeMap<i64, &Instance> = instances
            .iter()
            .map(|instance| (instance.id, instance))
            .collect();
        let new_ids: BTreeSet<i64> = new_by_id.keys().copied().collect();

        let mut to_remove_ids: BTreeSet<i64> = current_ids.difference(&new_ids).copied().collect();
        let mut to_add_ids: BTreeSet<i64> = new_ids.difference(&current_ids).copied().collect();

        for instance_id in current_ids.intersection(&new_ids) {
            let Some(existing) = self.find_instance_by_id(*instance_id) else {
                continue;
            };
            // Unavailable/paused entries always move to available; available
            // entries are refreshed only when structural fields differ.
            if !self.available_pool.contains_key(instance_id)
                || Self::instance_needs_update(existing, new_by_id[instance_id])
            {
                to_remove_ids.insert(*instance_id);
                to_add_ids.insert(*instance_id);
            }
        }

        let to_remove: Vec<Instance> = to_remove_ids
            .iter()
            .filter_map(|instance_id| self.find_instance_by_id(*instance_id).cloned())
            .collect();
        let to_add: Vec<Instance> = to_add_ids
            .iter()
            .filter_map(|instance_id| {
                new_by_id
                    .get(instance_id)
                    .map(|instance| (*instance).clone())
            })
            .collect();
        let removed_ids: Vec<i64> = to_remove
            .iter()
            .map(|instance| instance.id)
            .filter(|instance_id| !new_ids.contains(instance_id))
            .collect();
        (to_add, to_remove, removed_ids)
    }

    fn apply_set_diff(&mut self, instances: &[Instance]) -> Result<(bool, Vec<i64>), RefreshError> {
        let (to_add, to_remove, removed_ids) = self.compute_set_diff(instances);
        if to_remove.is_empty() && to_add.is_empty() {
            return Ok((false, removed_ids));
        }
        if !to_remove.is_empty() {
            self.delete_instances(&to_remove);
        }
        if !to_add.is_empty() {
            self.add_instances(&to_add)?;
        }
        Ok((true, removed_ids))
    }

    fn pause_instances(&mut self, instances: &[Instance]) -> bool {
        let mut modified = false;
        for instance in instances {
            if self.paused_pool.contains_key(&instance.id) {
                continue;
            }
            if !self.available_pool.contains_key(&instance.id) {
                continue;
            }
            if !self.delete_instance_from_available_pool(instance.id) {
                continue;
            }
            self.paused_pool.insert(instance.id, instance.clone());
            modified = true;
        }
        modified
    }

    fn resume_instances(&mut self, instances: &[Instance]) -> bool {
        let mut modified = false;
        for instance in instances {
            let Some(paused) = self.paused_pool.remove(&instance.id) else {
                continue;
            };
            if !self.add_instance_to_available_pool(instance.clone()) {
                // Never drop an instance out of every pool: restore it so the
                // caller can retry.
                self.paused_pool.insert(instance.id, paused);
                continue;
            }
            modified = true;
        }
        modified
    }

    fn add_instance_to_available_pool(&mut self, instance: Instance) -> bool {
        let Some(role) = role_from_str(&instance.role) else {
            return false;
        };
        if self.available_pool.contains_key(&instance.id) {
            return false;
        }
        let instance_id = instance.id;
        self.index_endpoints(&instance);
        self.role_ids_mut(role).insert(instance_id);
        self.available_pool.insert(instance_id, instance);
        true
    }

    fn delete_instance_from_available_pool(&mut self, instance_id: i64) -> bool {
        let Some(instance) = self.available_pool.get(&instance_id) else {
            return false;
        };
        if let Some(role) = role_from_str(&instance.role) {
            self.role_ids_mut(role).remove(&instance_id);
        }
        self.available_pool.remove(&instance_id);
        self.endpoint_pods
            .retain(|(tracked_instance, _), _| *tracked_instance != instance_id);
        self.indexed_instances.remove(&instance_id);
        true
    }

    fn index_endpoints(&mut self, instance: &Instance) {
        self.endpoint_pods
            .retain(|(tracked_instance, _), _| *tracked_instance != instance.id);
        for (pod_ip, endpoints) in &instance.endpoints {
            for endpoint_id in endpoints.keys() {
                self.endpoint_pods
                    .insert((instance.id, *endpoint_id), pod_ip.clone());
            }
        }
        self.indexed_instances.insert(instance.id);
    }

    fn ensure_endpoint_index(&mut self, instance_id: i64) {
        if self.indexed_instances.contains(&instance_id) {
            return;
        }
        if let Some(instance) = self.available_pool.get(&instance_id) {
            let instance = instance.clone();
            self.index_endpoints(&instance);
        }
    }

    fn register_kv_instance(&mut self, instances: &[Instance], is_register: bool) {
        if self.typename != TYPE_MGMT || instances.is_empty() {
            return;
        }
        if is_register {
            self.registrar.register(instances);
        } else {
            self.registrar.unregister(instances);
        }
    }
}

type EndpointIdentity = (
    String,
    i64,
    String,
    String,
    Option<u16>,
    Option<u16>,
    Option<u16>,
    bool,
);
type DeleteEndpointIdentity = (String, String, u16, bool);
type EndpointSignature = BTreeSet<(String, i64, String, String, Option<u16>, Option<u16>)>;

fn endpoint_identity(instance: &Instance) -> Vec<EndpointIdentity> {
    let mut identity: Vec<EndpointIdentity> = instance
        .endpoints
        .iter()
        .flat_map(|(pod_ip, endpoints)| {
            endpoints.values().map(move |endpoint| {
                (
                    pod_ip.clone(),
                    endpoint.id,
                    endpoint.ip.clone(),
                    endpoint.business_port.clone(),
                    endpoint.bootstrap_port,
                    endpoint.kv_events_port,
                    endpoint.kv_replay_port,
                    endpoint.headless,
                )
            })
        })
        .collect();
    identity.sort();
    identity
}

fn delete_endpoint_identity(instance: &Instance) -> Vec<DeleteEndpointIdentity> {
    let mut identity: Vec<DeleteEndpointIdentity> = instance
        .endpoints
        .values()
        .flat_map(|endpoints| {
            endpoints.values().map(|endpoint| {
                (
                    endpoint.ip.clone(),
                    endpoint.business_port.clone(),
                    endpoint.bootstrap_port.unwrap_or(0),
                    endpoint.headless,
                )
            })
        })
        .collect();
    identity.sort();
    identity
}

fn endpoint_signature(instance: &Instance) -> EndpointSignature {
    instance
        .endpoints
        .iter()
        .flat_map(|(pod_ip, endpoints)| {
            endpoints.values().map(move |endpoint| {
                (
                    pod_ip.clone(),
                    endpoint.id,
                    endpoint.ip.clone(),
                    endpoint.business_port.clone(),
                    endpoint.kv_events_port,
                    endpoint.kv_replay_port,
                )
            })
        })
        .collect()
}

fn same_add_identity(existing: &Instance, new: &Instance) -> bool {
    existing.role == new.role
        && existing.job_name == new.job_name
        && endpoint_identity(existing) == endpoint_identity(new)
}

fn same_delete_identity(existing: &Instance, requested: &Instance) -> bool {
    existing.role == requested.role
        && delete_endpoint_identity(existing) == delete_endpoint_identity(requested)
}

fn rebuild_instance_workload(instance: &mut Instance) {
    let mut active_tokens = 0.0;
    for pod_endpoints in instance.endpoints.values_mut() {
        for endpoint in pod_endpoints.values_mut() {
            if endpoint.workload.active_tokens < 0.0 {
                endpoint.workload.active_tokens = 0.0;
            }
            active_tokens += endpoint.workload.active_tokens;
        }
    }
    instance.gathered_workload = Workload { active_tokens };
}

/// Convenience: endpoint count across pods (Python `endpoints_num`).
#[must_use]
pub fn endpoints_num(instance: &Instance) -> usize {
    instance.endpoints_num()
}

/// Convenience: an `Endpoint` reference for `(pod_ip, endpoint_id)`.
#[must_use]
pub fn find_endpoint<'a>(
    instance: &'a Instance,
    pod_ip: &str,
    endpoint_id: i64,
) -> Option<&'a Endpoint> {
    instance
        .endpoints
        .get(pod_ip)
        .and_then(|endpoints| endpoints.get(&endpoint_id))
}
