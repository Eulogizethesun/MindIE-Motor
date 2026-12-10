// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Instance assembler (`motor/controller/core/instance_assembler.py`).
//!
//! Multiple NodeManagers register the same job; the assembler collects the
//! pods, builds the DP endpoints and hands the finished instance to
//! [`InstanceManager`]. ETCD persistence stores the Python-shaped
//! `PersistentState` envelope (`data` / `version` / `timestamp` / `checksum`)
//! so a state written by the Python reference can be restored by this crate —
//! the `etcd_restore` gate asserts exactly that (`p8`).
//!
//! IO is kept behind [`AssemblerStore`] (ETCD in production, in-memory in
//! tests) and [`StartCommandSink`] (HTTP to NodeManagers). The register
//! decision logic itself is pure.

use std::collections::{BTreeMap, BTreeSet};

use motor_rt::etcd::{calculate_checksum, Json, PersistentState};
use motor_types::{Endpoint, Instance, Ranktable, RegisterMsg, ReregisterMsg};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::instance_manager::{Clock, InstanceManager, SystemClock};

/// Registration status of one job in the assembler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegisterStatus {
    /// No pod has registered yet.
    #[serde(rename = "NOT_REGISTERED")]
    NotRegistered,
    /// Pods are still registering (`instances` holds the partial metadata).
    #[serde(rename = "ASSEMBLING")]
    Assembling,
    /// The instance is already owned by [`InstanceManager`].
    #[serde(rename = "ASSEMBLED")]
    Assembled,
}

/// Partial instance metadata while pods register.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssembleMetadata {
    /// The instance being assembled.
    pub instance: Instance,
    /// Registration status snapshot at the time of persistence.
    #[serde(default = "default_status")]
    pub register_status: RegisterStatus,
    /// Start-command retry counter.
    #[serde(default)]
    pub start_command_send_times: i64,
    /// Last register timestamp (unix seconds).
    #[serde(default)]
    pub register_timestamp: f64,
    /// True when the job is recovering after a Controller restart.
    #[serde(default)]
    pub is_reregister: bool,
    /// Instance-level ranktable (A2/A3); `None` for A5.
    #[serde(default)]
    pub ranktable: Option<Ranktable>,
    /// Expected PCP cross-node count.
    #[serde(default = "default_nnodes")]
    pub nnodes: i64,
    /// DP master IP reported by `is_master` during snapshot restore.
    #[serde(default)]
    pub snapshot_dp_master_ip: Option<String>,
}

const fn default_status() -> RegisterStatus {
    RegisterStatus::NotRegistered
}

const fn default_nnodes() -> i64 {
    1
}

impl AssembleMetadata {
    fn new(instance: Instance, timestamp: f64, is_reregister: bool, nnodes: i64) -> Self {
        Self {
            instance,
            register_status: RegisterStatus::NotRegistered,
            start_command_send_times: 0,
            register_timestamp: timestamp,
            is_reregister,
            ranktable: None,
            nnodes,
            snapshot_dp_master_ip: None,
        }
    }
}

/// Persistence port for the assembler state.
pub trait AssemblerStore {
    /// Persist `payload` under `prefix`; `false` on transport failure.
    fn persist(&mut self, prefix: &str, payload: &Json) -> bool;
    /// Read the persisted dictionary under `prefix`; `None` when absent.
    fn restore(&mut self, prefix: &str) -> Option<BTreeMap<String, Json>>;
}

/// In-memory store used by tests and by the contract binary when ETCD is off.
#[derive(Debug, Default, Clone)]
pub struct MemoryAssemblerStore {
    entries: BTreeMap<String, Json>,
    pub persist_calls: usize,
    pub fail_persist: bool,
}
impl MemoryAssemblerStore {
    /// Snapshot the stored dictionary (diagnostics).
    #[must_use]
    pub fn entries(&self) -> &BTreeMap<String, Json> {
        &self.entries
    }
}

impl AssemblerStore for MemoryAssemblerStore {
    fn persist(&mut self, prefix: &str, payload: &Json) -> bool {
        self.persist_calls += 1;
        if self.fail_persist {
            return false;
        }
        let Some(entries) = payload.as_object() else {
            return false;
        };
        for (key, value) in entries {
            self.entries
                .insert(format!("{prefix}/{key}"), value.clone());
        }
        true
    }

    fn restore(&mut self, prefix: &str) -> Option<BTreeMap<String, Json>> {
        let prefix = format!("{prefix}/");
        let entries: BTreeMap<String, Json> = self
            .entries
            .iter()
            .filter_map(|(key, value)| {
                key.strip_prefix(&prefix)
                    .map(|suffix| (suffix.to_string(), value.clone()))
            })
            .collect();
        (!entries.is_empty()).then_some(entries)
    }
}

/// ETCD-backed store: the Python `EtcdClient` key layout
/// (`<prefix>/state`) over the v3 JSON gateway transport.
pub struct EtcdAssemblerStore {
    client: motor_rt::etcd::EtcdClient<motor_rt::etcd::HttpEtcdTransport>,
}

impl EtcdAssemblerStore {
    /// Build a store from `etcd_config` (`etcd_host` / `etcd_port` / timeout).
    ///
    /// # Errors
    /// Returns the transport/HTTP-client error text.
    pub fn new(config: &motor_config::etcd_config::EtcdConfig) -> Result<Self, String> {
        let timeout = std::time::Duration::from_secs(config.etcd_timeout.max(1) as u64);
        let transport = motor_rt::etcd::HttpEtcdTransport::new(
            &config.etcd_host,
            config.etcd_port,
            None,
            timeout,
        )?;
        let client = motor_rt::etcd::EtcdClient::from_env(transport, config.etcd_timeout);
        Ok(Self { client })
    }
}

impl AssemblerStore for EtcdAssemblerStore {
    fn persist(&mut self, prefix: &str, payload: &Json) -> bool {
        // Python stores one key per top-level entry (`state`); the lock and
        // delete/put ordering are handled by `EtcdClient::persist_data`.
        self.client.persist_data(prefix, payload)
    }

    fn restore(&mut self, prefix: &str) -> Option<BTreeMap<String, Json>> {
        let entries = self.client.restore_data(prefix)?;
        Some(entries.into_iter().collect())
    }
}

/// Side-effect port used when a replacement pod joins an assembled instance.
pub trait StartCommandSink {
    /// Send the start command; `true` when the NodeManager accepted it.
    fn send_start_command(
        &mut self,
        instance: &Instance,
        pod_ip: &str,
        endpoints: &BTreeMap<i64, Endpoint>,
        master_dp_ip: &str,
    ) -> bool;
}

/// Assembler configuration consumed by the decision logic.
#[derive(Debug, Clone, Copy)]
pub struct AssemblerConfig {
    /// `fault_tolerance_config.enable_dp_scale_up` (replacement joins).
    pub enable_dp_scale_up: bool,
    /// Callback into [`InstanceManager`] after a successful replacement join.
    pub persist_after_replace: bool,
}

impl Default for AssemblerConfig {
    fn default() -> Self {
        Self {
            enable_dp_scale_up: false,
            persist_after_replace: true,
        }
    }
}

/// ETCD key prefix used by the Python assembler.
pub const ASSEMBLER_PREFIX: &str = "/controller/instance_assembler";

/// One [`RegisterStatus::Assembled`] instance whose start command has not been
/// acknowledged yet by every NodeManager (`_start_commmand_sender` works from
/// the same snapshot: the instance is already in the [`InstanceManager`] and
/// the metadata stays here until the send succeeds).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingStart {
    /// Job name keyed in [`InstanceAssembler::instances`].
    pub job_name: String,
    /// Instance snapshot handed to the NodeManagers.
    pub instance: Instance,
    /// Expected PCP cross-node count.
    pub nnodes: i64,
    /// Master DP IP (`snapshot_dp_master_ip` or the first registered pod).
    pub master_dp_ip: Option<String>,
    /// Instance-level ranktable carried by the start command.
    pub ranktable: Option<Ranktable>,
    /// Failed send attempts so far.
    pub attempts: i64,
}

/// Result of one registration attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterOutcome {
    /// Pod accepted (Python returns `0`).
    Accepted,
    /// Duplicate pod: already in `node_managers` (Python returns `0`).
    DuplicateAccepted,
    /// Rejected (Python returns `-1`).
    Rejected,
}

impl RegisterOutcome {
    /// Python-compatible integer code.
    #[must_use]
    pub const fn code(self) -> i64 {
        match self {
            Self::Accepted | Self::DuplicateAccepted => 0,
            Self::Rejected => -1,
        }
    }

    /// True when the pod was rejected.
    #[must_use]
    pub const fn rejected(self) -> bool {
        matches!(self, Self::Rejected)
    }
}

/// The instance assembler state machine.
pub struct InstanceAssembler<C: Clock = SystemClock, S: AssemblerStore = MemoryAssemblerStore> {
    /// Next instance id (Python `ins_id_cnt`, starts at 1).
    pub ins_id_cnt: i64,
    /// Partial instances keyed by job name.
    pub instances: BTreeMap<String, AssembleMetadata>,
    config: AssemblerConfig,
    clock: C,
    store: S,
    data_version: i64,
    persistence_enabled: bool,
}

impl Default for InstanceAssembler<SystemClock, MemoryAssemblerStore> {
    fn default() -> Self {
        Self::new(
            AssemblerConfig::default(),
            SystemClock,
            MemoryAssemblerStore::default(),
        )
    }
}

impl<C: Clock, S: AssemblerStore> InstanceAssembler<C, S> {
    /// Build an assembler over a clock and a persistence store.
    pub fn new(config: AssemblerConfig, clock: C, store: S) -> Self {
        Self {
            ins_id_cnt: 1,
            instances: BTreeMap::new(),
            config,
            clock,
            store,
            data_version: 0,
            persistence_enabled: true,
        }
    }

    /// Disable the post-change persistence write (used by pure tests).
    pub fn set_persistence_enabled(&mut self, enabled: bool) {
        self.persistence_enabled = enabled;
    }

    /// Current data version (diagnostics).
    #[must_use]
    pub fn data_version(&self) -> i64 {
        self.data_version
    }

    /// Borrow the store (diagnostics/tests).
    #[must_use]
    pub fn store(&self) -> &S {
        &self.store
    }

    /// `_eval_register_status`: assembled, assembling or absent.
    #[must_use]
    pub fn eval_register_status(
        &self,
        job_name: &str,
        manager: &InstanceManager,
    ) -> RegisterStatus {
        if manager.has_active_instance_by_job_name(job_name) {
            return RegisterStatus::Assembled;
        }
        if self.instances.contains_key(job_name) {
            return RegisterStatus::Assembling;
        }
        RegisterStatus::NotRegistered
    }

    /// Register a pod that starts before the Controller restarted.
    pub fn register(
        &mut self,
        msg: &RegisterMsg,
        manager: &InstanceManager,
        sink: &mut dyn StartCommandSink,
    ) -> RegisterOutcome {
        let status = self.eval_register_status(&msg.job_name, manager);
        if status == RegisterStatus::Assembled {
            return self.join_or_reject(msg, manager, sink);
        }
        let now = self.clock.now();
        if status == RegisterStatus::NotRegistered {
            let instance = Instance {
                job_name: msg.job_name.clone(),
                model_name: msg.model_name.clone(),
                engine_type: msg.engine_type.clone(),
                dispatch_capabilities: msg.dispatch_capabilities.clone(),
                ft_capability: msg.ft_capability.clone(),
                id: self.ins_id_cnt,
                role: msg.role.clone(),
                status: motor_types::InsStatus::Initial,
                parallel_config: Some(msg.parallel_config.clone()),
                enable_multi_endpoints: msg.enable_multi_endpoints,
                node_managers: Vec::new(),
                endpoints: BTreeMap::new(),
                gathered_workload: motor_types::Workload::default(),
            };
            self.instances.insert(
                msg.job_name.clone(),
                AssembleMetadata::new(instance, now, false, msg.nnodes),
            );
            self.ins_id_cnt += 1;
        } else {
            let Some(metadata) = self.instances.get_mut(&msg.job_name) else {
                return RegisterOutcome::Rejected;
            };
            if metadata.is_reregister {
                return RegisterOutcome::Rejected;
            }
            metadata.register_timestamp = now;
        }
        let Some(metadata) = self.instances.get(&msg.job_name) else {
            return RegisterOutcome::Rejected;
        };
        if metadata.instance.ft_capability != msg.ft_capability {
            return RegisterOutcome::Rejected;
        }
        if metadata.instance.has_node_mgr(&msg.pod_ip) {
            return RegisterOutcome::DuplicateAccepted;
        }
        let mut metadata = self
            .instances
            .remove(&msg.job_name)
            .expect("metadata present after the checks");
        if msg.is_master {
            let conflict = metadata
                .snapshot_dp_master_ip
                .as_deref()
                .is_some_and(|master| {
                    master != msg.pod_ip && metadata.instance.has_node_mgr(master)
                });
            if !conflict {
                metadata.snapshot_dp_master_ip = Some(msg.pod_ip.clone());
            }
        }
        metadata
            .instance
            .add_node_mgr(&msg.pod_ip, &msg.nm_port, msg.device_num);
        let endpoints =
            build_endpoints(metadata.instance.endpoints_num() as i64, msg, &mut metadata);
        metadata.instance.add_endpoints(&msg.pod_ip, endpoints);
        self.instances.insert(msg.job_name.clone(), metadata);
        self.persist_if_enabled();
        RegisterOutcome::Accepted
    }

    /// Re-register a pod after a Controller restart.
    pub fn reregister(
        &mut self,
        msg: &ReregisterMsg,
        manager: &InstanceManager,
        sink: &mut dyn StartCommandSink,
    ) -> RegisterOutcome {
        let status = self.eval_register_status(&msg.job_name, manager);
        if status == RegisterStatus::Assembled {
            return self.join_or_reject_reregister(msg, manager, sink);
        }
        let now = self.clock.now();
        if status == RegisterStatus::NotRegistered {
            let instance = Instance {
                job_name: msg.job_name.clone(),
                model_name: msg.model_name.clone(),
                engine_type: msg.engine_type.clone(),
                dispatch_capabilities: msg.dispatch_capabilities.clone(),
                ft_capability: msg.ft_capability.clone(),
                id: msg.instance_id,
                role: msg.role.clone(),
                status: motor_types::InsStatus::Initial,
                parallel_config: Some(msg.parallel_config.clone()),
                enable_multi_endpoints: msg.enable_multi_endpoints,
                node_managers: Vec::new(),
                endpoints: BTreeMap::new(),
                gathered_workload: motor_types::Workload::default(),
            };
            self.instances.insert(
                msg.job_name.clone(),
                AssembleMetadata::new(instance, now, true, msg.nnodes),
            );
        } else {
            let Some(metadata) = self.instances.get_mut(&msg.job_name) else {
                return RegisterOutcome::Rejected;
            };
            if !metadata.is_reregister {
                return RegisterOutcome::Rejected;
            }
            metadata.register_timestamp = now;
        }
        // Python recovers the counter on every non-assembled re-registration.
        self.ins_id_cnt = self.ins_id_cnt.max(msg.instance_id + 1);
        let Some(metadata) = self.instances.get(&msg.job_name) else {
            return RegisterOutcome::Rejected;
        };
        if metadata.instance.ft_capability != msg.ft_capability {
            return RegisterOutcome::Rejected;
        }
        if metadata.instance.has_node_mgr(&msg.pod_ip) {
            return RegisterOutcome::DuplicateAccepted;
        }
        let mut metadata = self
            .instances
            .remove(&msg.job_name)
            .expect("metadata present after the checks");
        // Re-registration carries the original node rank. PCP slaves are
        // headless; multi-pod DP uses nnodes=1 and keeps them routable.
        let mut endpoints = BTreeMap::new();
        for endpoint in &msg.endpoints {
            let mut endpoint = endpoint.clone();
            if metadata.nnodes > 1 && msg.node_rank != 0 {
                endpoint.headless = true;
            }
            endpoints.insert(endpoint.id, endpoint);
        }
        metadata
            .instance
            .add_node_mgr(&msg.pod_ip, &msg.nm_port, msg.device_num);
        metadata.instance.add_endpoints(&msg.pod_ip, endpoints);
        self.instances.insert(msg.job_name.clone(), metadata);
        self.persist_if_enabled();
        RegisterOutcome::Accepted
    }

    /// Python `Instance.is_endpoints_enough` plus the cross-node readiness
    /// rule from `_assemble_instance`.
    ///
    /// `nnodes == 1`: multi-endpoint instances need `dp_size` endpoints,
    /// single-endpoint instances need `ceil(world_size / device_num)` node
    /// managers. `nnodes > 1`: multi-endpoint needs `dp_size * nnodes`
    /// managers, single-endpoint keeps the endpoint-count rule (the reference
    /// compares against `>=` there).
    #[must_use]
    pub fn is_instance_ready(instance: &Instance, nnodes: i64) -> bool {
        let Some(parallel) = instance.parallel_config.as_ref() else {
            return false;
        };
        if nnodes > 1 {
            let expected = if instance.enable_multi_endpoints {
                usize::try_from(parallel.dp_size.max(0))
                    .unwrap_or(0)
                    .saturating_mul(usize::try_from(nnodes).unwrap_or(0))
            } else {
                expected_node_count(instance)
            };
            return expected > 0 && instance.node_managers.len() >= expected;
        }
        if instance.enable_multi_endpoints {
            return usize::try_from(parallel.dp_size.max(0))
                .is_ok_and(|dp_size| instance.endpoints_num() == dp_size);
        }
        let expected = expected_node_count(instance);
        expected > 0 && instance.node_managers.len() == expected
    }

    /// `_assemble_instance`: promote every fully registered instance into the
    /// [`InstanceManager`] and return the promoted job names.
    ///
    /// The metadata stays in [`Self::instances`] with
    /// [`RegisterStatus::Assembled`] until [`Self::complete_start`] removes it
    /// after the start command was acknowledged (Python's
    /// `_start_commmand_sender` contract).
    pub fn assemble_ready(&mut self, manager: &InstanceManager) -> Vec<String> {
        let job_names: Vec<String> = self.instances.keys().cloned().collect();
        let mut promoted = Vec::new();
        for job_name in job_names {
            let Some(metadata) = self.instances.get(&job_name) else {
                continue;
            };
            if metadata.register_status == RegisterStatus::Assembled {
                continue;
            }
            if !Self::is_instance_ready(&metadata.instance, metadata.nnodes) {
                continue;
            }
            let mut metadata = self
                .instances
                .remove(&job_name)
                .expect("metadata present after the readiness check");
            metadata.register_status = RegisterStatus::Assembled;
            let instance = metadata.instance.clone();
            manager.add_instance(instance);
            self.instances.insert(job_name.clone(), metadata);
            promoted.push(job_name);
        }
        promoted
    }

    /// Assembled instances whose start command still has to be delivered.
    #[must_use]
    pub fn pending_start_jobs(&self) -> Vec<PendingStart> {
        self.instances
            .iter()
            .filter(|(_, metadata)| metadata.register_status == RegisterStatus::Assembled)
            .map(|(job_name, metadata)| PendingStart {
                job_name: job_name.clone(),
                instance: metadata.instance.clone(),
                nnodes: metadata.nnodes,
                master_dp_ip: metadata.snapshot_dp_master_ip.clone().or_else(|| {
                    metadata
                        .instance
                        .get_node_managers()
                        .first()
                        .map(|node_manager| node_manager.pod_ip.clone())
                }),
                ranktable: metadata.ranktable.clone(),
                attempts: metadata.start_command_send_times,
            })
            .collect()
    }

    /// Every NodeManager acknowledged the start command: drop the metadata
    /// (`_start_commmand_sender` pops the job after a successful send).
    pub fn complete_start(&mut self, job_name: &str) {
        self.instances.remove(job_name);
        self.persist_if_enabled();
    }

    /// One failed start-command attempt.
    ///
    /// Returns `true` when the retry budget is exhausted and the metadata was
    /// dropped, mirroring `send_cmd_retry_times` in the Python sender.
    pub fn fail_start(&mut self, job_name: &str, max_retry_times: i64) -> bool {
        let aborted = match self.instances.get_mut(job_name) {
            Some(metadata) => {
                metadata.start_command_send_times += 1;
                metadata.start_command_send_times >= max_retry_times.max(1)
            }
            None => return false,
        };
        if aborted {
            self.instances.remove(job_name);
        }
        self.persist_if_enabled();
        aborted
    }

    /// Persist the current state as the Python `PersistentState` envelope.
    pub fn persist_data(&mut self) -> bool {
        let version = self.next_version();
        let timestamp = self.clock.now();
        let (_, state) = self.persistent_state(version, timestamp);
        self.store.persist(ASSEMBLER_PREFIX, &state)
    }

    /// Restore a state written by the Python reference (or by this crate).
    pub fn restore_data(&mut self) -> Result<(), String> {
        let Some(entries) = self.store.restore(ASSEMBLER_PREFIX) else {
            return Ok(());
        };
        let state = entries.get("state").ok_or_else(|| {
            let keys: Vec<&String> = entries.keys().collect();
            format!("expected 'state' key, found {keys:?}")
        })?;
        self.restore_persistent_state(state)
    }

    /// Restore from one `PersistentState` JSON object.
    ///
    /// Validates the CPython checksum before mutating anything; an invalid
    /// checksum is reported as an error and leaves the current state intact.
    /// The object must come from [`Json::parse`] (raw text) so the checksum
    /// sees Python's insertion order; `json_order`-losing conversions would
    /// change the digest.
    pub fn restore_persistent_state(&mut self, state: &Json) -> Result<(), String> {
        let data = state
            .get("data")
            .ok_or_else(|| "missing 'data'".to_string())?;
        let version = state
            .get("version")
            .and_then(Json::as_i64)
            .ok_or_else(|| "missing 'version'".to_string())?;
        let timestamp = state
            .get("timestamp")
            .and_then(json_f64)
            .ok_or_else(|| "missing 'timestamp'".to_string())?;
        let checksum = state
            .get("checksum")
            .and_then(Json::as_str)
            .ok_or_else(|| "missing 'checksum'".to_string())?;
        if checksum != calculate_checksum(data, version, timestamp) {
            return Err("data integrity check failed".to_string());
        }
        let ins_id_cnt = data.get("ins_id_cnt").and_then(Json::as_i64).unwrap_or(0);
        let instances = data
            .get("instances")
            .and_then(Json::as_object)
            .map(<[(String, Json)]>::to_vec)
            .unwrap_or_default();
        let mut restored = BTreeMap::new();
        for (job_name, metadata) in instances {
            let value = json_to_value(&metadata);
            let mut metadata: AssembleMetadata = serde_json::from_value(value)
                .map_err(|error| format!("invalid metadata for {job_name}: {error}"))?;
            // After a Controller restart every pod re-registers.
            metadata.is_reregister = true;
            restored.insert(job_name, metadata);
        }
        self.instances = restored;
        self.ins_id_cnt = ins_id_cnt;
        self.data_version = self.data_version.max(version);
        Ok(())
    }

    /// Restore from raw `PersistentState` text (the exact bytes read from ETCD).
    ///
    /// # Errors
    /// Returns the parse error, a missing `state` key or a checksum mismatch.
    pub fn restore_persistent_state_text(&mut self, text: &str) -> Result<(), String> {
        let state = Json::parse(text).map_err(|error| error.to_string())?;
        self.restore_persistent_state(&state)
    }

    /// Build the `{"state": {...}}` payload Python writes to ETCD.
    #[must_use]
    pub fn persistent_state(&self, version: i64, timestamp: f64) -> (PersistentState, Json) {
        let mut instances: Vec<(String, Json)> = Vec::new();
        for (job_name, metadata) in &self.instances {
            let text = serde_json::to_string(metadata).unwrap_or_else(|_| "null".to_string());
            let value = Json::parse(&text).unwrap_or(Json::Null);
            instances.push((job_name.clone(), value));
        }
        let data = Json::Object(vec![
            (
                "ins_id_cnt".to_string(),
                Json::Int(self.ins_id_cnt.to_string()),
            ),
            ("instances".to_string(), Json::Object(instances)),
        ]);
        let checksum = calculate_checksum(&data, version, timestamp);
        let state = Json::Object(vec![
            ("data".to_string(), data.clone()),
            ("version".to_string(), Json::Int(version.to_string())),
            ("timestamp".to_string(), Json::Float(timestamp)),
            ("checksum".to_string(), Json::Str(checksum.clone())),
        ]);
        (
            PersistentState {
                data: data.clone(),
                version,
                timestamp,
                checksum,
            },
            Json::Object(vec![("state".to_string(), state)]),
        )
    }

    fn next_version(&mut self) -> i64 {
        self.data_version += 1;
        self.data_version
    }

    fn persist_if_enabled(&mut self) {
        if self.persistence_enabled {
            let _ = self.persist_data();
        }
    }

    fn join_or_reject(
        &mut self,
        msg: &RegisterMsg,
        manager: &InstanceManager,
        sink: &mut dyn StartCommandSink,
    ) -> RegisterOutcome {
        if !self.config.enable_dp_scale_up {
            return RegisterOutcome::Rejected;
        }
        let Some(instance) = manager.get_instance_by_job_name(&msg.job_name) else {
            return RegisterOutcome::Rejected;
        };
        if instance.ft_capability != msg.ft_capability {
            return RegisterOutcome::Rejected;
        }
        if instance.has_node_mgr(&msg.pod_ip) {
            return RegisterOutcome::DuplicateAccepted;
        }
        let ports: Vec<String> = msg.business_port.clone();
        self.join_replacement(
            manager,
            &msg.job_name,
            &msg.pod_ip,
            &msg.nm_port,
            msg.device_num,
            msg.parallel_config.local_world_size,
            &ports,
            None,
            sink,
        )
    }

    fn join_or_reject_reregister(
        &mut self,
        msg: &ReregisterMsg,
        manager: &InstanceManager,
        sink: &mut dyn StartCommandSink,
    ) -> RegisterOutcome {
        if !self.config.enable_dp_scale_up {
            return RegisterOutcome::Rejected;
        }
        let Some(instance) = manager.get_instance_by_job_name(&msg.job_name) else {
            return RegisterOutcome::Rejected;
        };
        if instance.ft_capability != msg.ft_capability {
            return RegisterOutcome::Rejected;
        }
        if instance.has_node_mgr(&msg.pod_ip) {
            return RegisterOutcome::DuplicateAccepted;
        }
        let ports: Vec<String> = msg
            .endpoints
            .iter()
            .map(|endpoint| endpoint.business_port.clone())
            .collect();
        self.join_replacement(
            manager,
            &msg.job_name,
            &msg.pod_ip,
            &msg.nm_port,
            msg.device_num,
            msg.parallel_config.local_world_size,
            &ports,
            Some(&msg.endpoints),
            sink,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn join_replacement(
        &mut self,
        manager: &InstanceManager,
        job_name: &str,
        pod_ip: &str,
        nm_port: &str,
        device_num: i64,
        local_world_size: i64,
        business_ports: &[String],
        carried_endpoints: Option<&[Endpoint]>,
        sink: &mut dyn StartCommandSink,
    ) -> RegisterOutcome {
        let Some(instance) = manager.get_instance_by_job_name(job_name) else {
            return RegisterOutcome::Rejected;
        };
        let missing = missing_dp_ranks(&instance);
        let slot =
            pick_replacement_rank_slot(&missing, device_num, local_world_size, business_ports);
        if slot.is_empty() {
            return RegisterOutcome::Rejected;
        }
        let Some(endpoints) = build_replacement_endpoints(
            pod_ip,
            &slot,
            local_world_size,
            business_ports,
            carried_endpoints,
        ) else {
            return RegisterOutcome::Rejected;
        };
        if instance.has_node_mgr(pod_ip) {
            return RegisterOutcome::DuplicateAccepted;
        }
        if !manager.replace_instance({
            let mut updated = instance.clone();
            updated.add_endpoints(pod_ip, endpoints.clone());
            updated.add_node_mgr(pod_ip, nm_port, device_num);
            updated
        }) {
            return RegisterOutcome::Rejected;
        }
        let master = updated_master_dp_ip(&instance, pod_ip);
        if sink.send_start_command(&instance, pod_ip, &endpoints, &master) {
            if self.config.persist_after_replace {
                self.persist_if_enabled();
            }
            return RegisterOutcome::Accepted;
        }
        let _ = manager.replace_instance(instance);
        RegisterOutcome::Rejected
    }
}

fn updated_master_dp_ip(instance: &Instance, fallback: &str) -> String {
    instance
        .all_endpoints(true)
        .first()
        .map(|endpoint| endpoint.ip.clone())
        .unwrap_or_else(|| fallback.to_string())
}

/// `_get_expected_endpoint_count` for single-endpoint instances:
/// `ceil(world_size / device_num_of_the_first_node_manager)`.
fn expected_node_count(instance: &Instance) -> usize {
    let Some(parallel) = instance.parallel_config.as_ref() else {
        return 0;
    };
    let device_num_per_node = instance
        .get_node_managers()
        .first()
        .map(|node_manager| node_manager.device_num)
        .unwrap_or(0);
    if device_num_per_node <= 0 {
        return 0;
    }
    usize::try_from((parallel.world_size.max(0) + device_num_per_node - 1) / device_num_per_node)
        .unwrap_or(0)
}

/// `_missing_dp_ranks`: original DP ranks minus the endpoints of registered pods.
#[must_use]
pub fn missing_dp_ranks(instance: &Instance) -> Vec<i64> {
    let original: Vec<i64> = instance
        .parallel_config
        .as_ref()
        .map(|config| (0..config.dp_size.max(0)).collect())
        .unwrap_or_default();
    let registered: BTreeSet<&str> = instance
        .get_node_managers()
        .iter()
        .map(|info| info.pod_ip.as_str())
        .collect();
    let present: BTreeSet<i64> = instance
        .all_endpoints(true)
        .into_iter()
        .filter(|endpoint| registered.contains(endpoint.ip.as_str()))
        .map(|endpoint| endpoint.id)
        .collect();
    original
        .into_iter()
        .filter(|rank| !present.contains(rank))
        .collect()
}

/// `_pick_replacement_rank_slot`.
#[must_use]
pub fn pick_replacement_rank_slot(
    missing: &[i64],
    device_num: i64,
    local_world_size: i64,
    business_ports: &[String],
) -> Vec<i64> {
    if missing.is_empty() {
        return Vec::new();
    }
    let devices_per_rank = local_world_size.max(1);
    if device_num < devices_per_rank {
        return Vec::new();
    }
    let max_ranks_by_device = device_num / devices_per_rank;
    let max_ranks_by_ports = if business_ports.is_empty() {
        max_ranks_by_device
    } else {
        business_ports.len() as i64
    };
    let capacity = max_ranks_by_device.min(max_ranks_by_ports);
    if capacity <= 0 {
        return Vec::new();
    }
    let slot: Vec<i64> = missing
        .iter()
        .take(usize::try_from(capacity).unwrap_or(0))
        .copied()
        .collect();
    if device_num < slot.len() as i64 * devices_per_rank {
        return Vec::new();
    }
    if !business_ports.is_empty() && business_ports.len() < slot.len() {
        return Vec::new();
    }
    slot
}

/// `_build_replacement_endpoints`.
#[must_use]
pub fn build_replacement_endpoints(
    pod_ip: &str,
    rank_ids: &[i64],
    local_world_size: i64,
    business_ports: &[String],
    carried_endpoints: Option<&[Endpoint]>,
) -> Option<BTreeMap<i64, Endpoint>> {
    if let Some(carried) = carried_endpoints {
        if carried.len() < rank_ids.len() {
            return None;
        }
        let mut endpoints = BTreeMap::new();
        for (rank, endpoint) in rank_ids.iter().zip(carried.iter()) {
            let mut endpoint = endpoint.clone();
            endpoint.id = *rank;
            endpoint.ip = pod_ip.to_string();
            endpoints.insert(*rank, endpoint);
        }
        return Some(endpoints);
    }
    let devices_per_rank = local_world_size.max(1);
    if business_ports.len() < rank_ids.len() {
        return None;
    }
    let mut endpoints = BTreeMap::new();
    for (slot, rank) in rank_ids.iter().enumerate() {
        let mut device_infos = Vec::new();
        for offset in 0..devices_per_rank {
            let global_rank = rank * devices_per_rank + offset;
            device_infos.push(motor_types::DeviceInfo {
                device_ip: None,
                device_id: offset.to_string(),
                rank_id: global_rank.to_string(),
                super_device_id: None,
            });
        }
        endpoints.insert(
            *rank,
            Endpoint {
                id: *rank,
                ip: pod_ip.to_string(),
                business_port: business_ports[slot].clone(),
                bootstrap_port: None,
                kv_events_port: None,
                kv_replay_port: None,
                status: motor_types::EndpointStatus::default(),
                device_infos,
                hb_timestamp: 0.0,
                workload: motor_types::Workload::default(),
                headless: false,
                engine_rank: None,
            },
        );
    }
    Some(endpoints)
}

/// Build the endpoints a registering pod contributes.
///
/// `id_offset` is the number of endpoints the instance already holds, matching
/// `Instance.get_endpoints_num()` in the Python reference.
#[must_use]
pub fn build_endpoints(
    id_offset: i64,
    msg: &RegisterMsg,
    metadata: &mut AssembleMetadata,
) -> BTreeMap<i64, Endpoint> {
    let endpoints = if msg.enable_multi_endpoints {
        build_multi_endpoints(msg, id_offset)
    } else {
        build_single_endpoint(msg, id_offset)
    };
    if let Some(ranktable) = &msg.ranktable {
        match metadata.ranktable.as_mut() {
            None => metadata.ranktable = Some(ranktable.clone()),
            Some(stored) => {
                stored.server_list.extend(ranktable.server_list.clone());
                stored.server_count = stored.server_list.len().to_string();
            }
        }
    }
    endpoints
}

fn build_single_endpoint(msg: &RegisterMsg, id_offset: i64) -> BTreeMap<i64, Endpoint> {
    let devices_per_endpoint = msg.parallel_config.local_world_size;
    let device_infos = build_device_infos(msg, 0, devices_per_endpoint, id_offset);
    let mut endpoints = BTreeMap::new();
    endpoints.insert(
        id_offset,
        Endpoint {
            id: id_offset,
            ip: msg.pod_ip.clone(),
            business_port: msg.business_port.first().cloned().unwrap_or_default(),
            bootstrap_port: msg.bootstrap_port,
            kv_events_port: None,
            kv_replay_port: None,
            status: motor_types::EndpointStatus::default(),
            device_infos,
            hb_timestamp: 0.0,
            workload: motor_types::Workload::default(),
            headless: false,
            engine_rank: None,
        },
    );
    endpoints
}

fn build_multi_endpoints(msg: &RegisterMsg, id_offset: i64) -> BTreeMap<i64, Endpoint> {
    let devices_per_endpoint = msg.parallel_config.local_world_size.max(1);
    let total_needed = msg.business_port.len() as i64 * devices_per_endpoint;
    let available = msg.device_num;
    let actual_ports: &[String] = if total_needed > available {
        let max_endpoints = (available / devices_per_endpoint).max(0) as usize;
        &msg.business_port[..msg.business_port.len().min(max_endpoints)]
    } else {
        &msg.business_port
    };
    let mut endpoints = BTreeMap::new();
    for (index, port) in actual_ports.iter().enumerate() {
        let start_idx = devices_per_endpoint * index as i64;
        let endpoint_id = id_offset + index as i64;
        endpoints.insert(
            endpoint_id,
            Endpoint {
                id: endpoint_id,
                ip: msg.pod_ip.clone(),
                business_port: port.clone(),
                bootstrap_port: msg.bootstrap_port,
                kv_events_port: None,
                kv_replay_port: None,
                status: motor_types::EndpointStatus::default(),
                device_infos: build_device_infos(msg, start_idx, devices_per_endpoint, id_offset),
                hb_timestamp: 0.0,
                workload: motor_types::Workload::default(),
                headless: false,
                engine_rank: None,
            },
        );
    }
    endpoints
}

fn build_device_infos(
    msg: &RegisterMsg,
    start_idx: i64,
    devices_per_endpoint: i64,
    id_offset: i64,
) -> Vec<motor_types::DeviceInfo> {
    if let Some(ranktable) = &msg.ranktable {
        if let Some(server) = ranktable
            .server_list
            .iter()
            .find(|server| server.container_ip == msg.pod_ip || server.server_id == msg.pod_ip)
            .or_else(|| ranktable.server_list.first())
        {
            let start = usize::try_from(start_idx.max(0)).unwrap_or(0);
            let count = usize::try_from(devices_per_endpoint.max(0)).unwrap_or(0);
            return server
                .device
                .iter()
                .skip(start)
                .take(count)
                .cloned()
                .collect();
        }
    }
    let mut device_infos = Vec::new();
    for offset in 0..devices_per_endpoint {
        let device_idx = start_idx + offset;
        if device_idx < msg.device_num {
            let global_rank_id = id_offset * devices_per_endpoint + device_idx;
            device_infos.push(motor_types::DeviceInfo {
                device_ip: None,
                device_id: device_idx.to_string(),
                rank_id: global_rank_id.to_string(),
                super_device_id: None,
            });
        }
    }
    device_infos
}

fn json_f64(value: &Json) -> Option<f64> {
    match value {
        Json::Float(number) => Some(*number),
        Json::Int(text) => text.parse().ok(),
        _ => None,
    }
}

/// Convert the ordered [`Json`] tree into a serde value for typed decoding.
///
/// `serde_json::Map` sorts keys, which is harmless here: the checksum is
/// verified against the ordered tree before this conversion runs.
fn json_to_value(value: &Json) -> Value {
    match value {
        Json::Null => Value::Null,
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Int(text) => text
            .parse::<i64>()
            .map(|number| Value::Number(number.into()))
            .unwrap_or_else(|_| Value::String(text.clone())),
        Json::Float(number) => serde_json::Number::from_f64(*number)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Json::Str(text) => Value::String(text.clone()),
        Json::Array(items) => Value::Array(items.iter().map(json_to_value).collect()),
        Json::Object(entries) => {
            let mut map = Map::new();
            for (key, item) in entries {
                map.insert(key.clone(), json_to_value(item));
            }
            Value::Object(map)
        }
    }
}
