// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Fault evidence chain (p9 batch 2, `k8s` feature).
//!
//! This module owns the pure part of the Python `FaultManager` main flow:
//! collecting per-instance evidence, refreshing instance/node fault levels,
//! the PreSeparateNPU L6<->L2 re-evaluation, the recovery-ready baseline and the
//! one-shot hardware/FT correlation window.
//!
//! Strategy planning (ScaleP2D / DP scale-down / reconfiguration) belongs to
//! p10 and is deliberately represented by small ports:
//!
//! * [`FaultPorts`] — instance lookup and `separate`/`recover` side effects.
//! * [`DeadlineScheduler`] — one-shot wake-up when a correlation window expires.
//!
//! Python reference: `motor/controller/fault_tolerance/fault_manager.py`.

use std::collections::{BTreeMap, BTreeSet};

use motor_types::ids::InsStatus;
use motor_types::resources::Instance;

use super::types::{
    fault_affects_instance, hardware_fault_identity, instance_requires_a2_linkdown_l6,
    instance_software_fault_key, is_a2_linkdown_pre_separate, pre_separate_fault_affects_instance,
    FaultCategory, FaultInfo, FaultLevel, InstanceMetadata, NodeMetadata, NodeStatus,
    NodeStatusValue, OriginFaultLevel,
};

/// Default software fault collection timeout (`ControllerConfig` default).
pub const DEFAULT_FAULT_COLLECTION_TIMEOUT_SEC: f64 = 60.0;
/// Default hardware/FT correlation window (`ControllerConfig` default).
pub const DEFAULT_HARDWARE_FT_CORRELATION_WINDOW_SEC: f64 = 5.0;

/// Instance lookup plus the isolation side effects of a fault refresh.
pub trait FaultPorts {
    /// Look up an instance by id.
    fn instance(&self, instance_id: i64) -> Option<&Instance>;
    /// Whether the instance is currently separated.
    fn is_separated(&self, instance_id: i64) -> bool;
    /// Isolate the instance (`InstanceManager.separate_instance`).
    fn separate(&mut self, instance_id: i64);
    /// Recover the instance (`InstanceManager.recover_instance`).
    fn recover(&mut self, instance_id: i64);
}

/// One-shot wake-up used by the hardware/FT and collection windows.
pub trait DeadlineScheduler {
    fn schedule_deadline(&mut self, seconds: f64);
}

/// A software fault report as received from a NodeManager.
#[derive(Debug, Clone, Copy)]
pub struct SoftwareFaultReportRequest<'a> {
    pub fault: &'a FaultInfo,
    pub pod_ip: &'a str,
    pub instance_id: Option<i64>,
    pub node_manager_port: &'a str,
}

/// Result of a software fault report (`SoftwareFaultReportResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoftwareFaultReport {
    pub accepted: bool,
    pub reason: String,
}

impl SoftwareFaultReport {
    fn rejected(reason: impl Into<String>) -> Self {
        Self {
            accepted: false,
            reason: reason.into(),
        }
    }

    fn accepted() -> Self {
        Self {
            accepted: true,
            reason: String::new(),
        }
    }
}

/// One hardware fault as seen from the owning instance.
#[derive(Debug, Clone, PartialEq)]
pub struct HardwareFaultView {
    pub fault_key: String,
    pub pod_ip: String,
    pub node_name: String,
    pub fault: FaultInfo,
}

/// One filtered view of the fault evidence currently owned by an instance.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InstanceFaultSnapshot {
    pub instance: Option<Instance>,
    pub nodes: Vec<NodeMetadata>,
    pub hardware_faults: Vec<HardwareFaultView>,
    pub software_faults: Vec<FaultInfo>,
}

/// Isolation action taken by [`FaultManager::refresh_instance_fault_level`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationAction {
    /// No side effect.
    None,
    /// The instance was separated (`fault_level > L2`).
    Separated,
    /// A previously separated instance was recovered.
    Recovered,
    /// All evidence cleared and the instance was reset to HEALTHY.
    ResetHealthy,
}

/// Result of one fault-level refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshOutcome {
    pub level: FaultLevel,
    pub code: i64,
    pub action: IsolationAction,
    /// True when the instance was not ready and recovery stayed disarmed.
    pub disarmed: bool,
}

/// Why a hardware fault event did or did not open the correlation window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareWindowOutcome {
    /// No instance metadata for the id.
    UnknownInstance,
    /// The instance is not recovery-ready; the keys joined the baseline.
    RecordedBaseline,
    /// No new actionable fault (all known/handled).
    NoNewFault,
    /// A window was already open; repeated events do not extend it.
    AlreadyOpen,
    /// A one-shot deadline was scheduled.
    Opened,
}

/// The Controller-side fault evidence manager (pure state, no threads).
#[derive(Debug, Clone, PartialEq)]
pub struct FaultManager {
    pub nodes: BTreeMap<String, NodeMetadata>,
    pub instances: BTreeMap<i64, InstanceMetadata>,
    pub hardware_type: String,
    pub enable_dp_scale_down: bool,
    pub hardware_ft_correlation_window_sec: f64,
    pub fault_collection_timeout_sec: f64,
}

impl Default for FaultManager {
    fn default() -> Self {
        Self {
            nodes: BTreeMap::new(),
            instances: BTreeMap::new(),
            hardware_type: String::new(),
            enable_dp_scale_down: false,
            hardware_ft_correlation_window_sec: DEFAULT_HARDWARE_FT_CORRELATION_WINDOW_SEC,
            fault_collection_timeout_sec: DEFAULT_FAULT_COLLECTION_TIMEOUT_SEC,
        }
    }
}

impl FaultManager {
    /// Register (or reuse) the metadata row for one instance.
    pub fn ensure_instance(&mut self, instance_id: i64) -> &mut InstanceMetadata {
        self.instances
            .entry(instance_id)
            .or_insert_with(|| InstanceMetadata::new(instance_id))
    }

    /// Apply one Node watch readiness result; returns whether it changed.
    ///
    /// Mirrors the monitor → `FaultManager` node-change hand-off: the evidence
    /// row is created on demand and the status is stored before the instance
    /// fault levels are refreshed.
    pub fn apply_node_status(&mut self, node_name: &str, status: NodeStatus) -> bool {
        let node = self
            .nodes
            .entry(node_name.to_string())
            .or_insert_with(|| NodeMetadata::new(node_name));
        let value = NodeStatusValue::from(status);
        if node.node_status == value {
            return false;
        }
        node.node_status = value;
        true
    }

    /// Replace the hardware evidence of one node (ConfigMap watch result).
    ///
    /// Returns `true` when the stored fault set changed. An empty `faults`
    /// list models a deleted / fault-free ConfigMap and re-arms ScaleP2D when
    /// no L3+ evidence remains.
    pub fn apply_configmap_faults(&mut self, node_name: &str, faults: &[FaultInfo]) -> bool {
        let node = self
            .nodes
            .entry(node_name.to_string())
            .or_insert_with(|| NodeMetadata::new(node_name));
        let mut next = BTreeMap::new();
        for fault in faults {
            next.insert(hardware_fault_identity(node_name, fault), fault.clone());
        }
        let changed = next != node.hardware_fault_infos;
        node.hardware_fault_infos = next;
        node.reset_scale_p2d_if_faults_cleared();
        changed
    }

    /// Instances currently associated with a node (sorted).
    #[must_use]
    pub fn instances_for_node(&self, node_name: &str) -> Vec<i64> {
        self.nodes
            .get(node_name)
            .map(|node| node.instance_ids.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Drop one instance row; node fault history is preserved.
    pub fn remove_instance(&mut self, instance_id: i64) -> Option<InstanceMetadata> {
        self.instances.remove(&instance_id)
    }

    /// Highest fault level per node for an instance (`get_node_fault_levels`).
    #[must_use]
    pub fn get_node_fault_levels(&self, instance_id: i64) -> BTreeMap<String, FaultLevel> {
        let Some(metadata) = self.instances.get(&instance_id) else {
            return BTreeMap::new();
        };
        let mut result = BTreeMap::new();
        for (node_name, node) in &self.nodes {
            if !node.instance_ids.contains(&instance_id) {
                continue;
            }
            let hardware = node
                .hardware_fault_infos
                .values()
                .map(|fault| fault.fault_level)
                .max()
                .unwrap_or(FaultLevel::Healthy);
            let mut software = node
                .software_fault_infos
                .values()
                .filter(|fault| {
                    fault.instance_id.is_none() || fault.instance_id == Some(instance_id)
                })
                .map(|fault| fault.fault_level)
                .max()
                .unwrap_or(FaultLevel::Healthy);
            if let Some(level) = metadata
                .software_fault_infos
                .values()
                .map(|fault| fault.fault_level)
                .max()
            {
                software = software.max(level);
            }
            result.insert(node_name.clone(), hardware.max(software));
        }
        result
    }

    /// Pending node -> generation tokens for ScaleP2D (`get_pending_scale_p2d_nodes`).
    ///
    /// `None` means no actionable hardware snapshot exists; an empty map means
    /// every observed faulty node was already handled for this job.
    #[must_use]
    pub fn get_pending_scale_p2d_nodes(
        &self,
        instance_id: i64,
        job_name: Option<&str>,
    ) -> Option<BTreeMap<String, String>> {
        let faulty: Vec<&NodeMetadata> = self
            .nodes
            .values()
            .filter(|node| {
                node.instance_ids.contains(&instance_id)
                    && node
                        .hardware_fault_infos
                        .values()
                        .any(|fault| fault.fault_level >= FaultLevel::L3)
            })
            .collect();
        if faulty.is_empty() {
            return None;
        }
        let mut pending = BTreeMap::new();
        for node in faulty {
            let job = job_name
                .map(ToString::to_string)
                .or_else(|| node.instance_job_names.get(&instance_id).cloned())
                .unwrap_or_default();
            if !node.scale_p2d_handled_jobs.contains(&job) {
                pending.insert(
                    node.node_name.clone(),
                    node.scale_p2d_fault_generation.clone(),
                );
            }
        }
        Some(pending)
    }

    /// Acknowledge preemption without clearing the underlying evidence.
    pub fn mark_scale_p2d_nodes_handled(
        &mut self,
        job_name: &str,
        node_generations: &BTreeMap<String, String>,
    ) {
        for (node_name, generation) in node_generations {
            if let Some(node) = self.nodes.get_mut(node_name) {
                if &node.scale_p2d_fault_generation == generation {
                    node.scale_p2d_handled_jobs.insert(job_name.to_string());
                }
            }
        }
    }

    /// Open the one-shot hardware/FT correlation window (`_record_hardware_fault_event`).
    pub fn record_hardware_fault_event(
        &mut self,
        instance_id: i64,
        fault_keys: &BTreeSet<String>,
        now: f64,
        scheduler: &mut impl DeadlineScheduler,
    ) -> HardwareWindowOutcome {
        let Some(metadata) = self.instances.get(&instance_id) else {
            return HardwareWindowOutcome::UnknownInstance;
        };
        if !metadata.recovery_ready {
            let entry = self.instances.get_mut(&instance_id).expect("checked above");
            entry
                .ignored_pre_ready_hardware_faults
                .extend(fault_keys.iter().cloned());
            return HardwareWindowOutcome::RecordedBaseline;
        }
        let entry = self.instances.get_mut(&instance_id).expect("checked above");
        let new_faults: BTreeSet<String> = fault_keys
            .difference(&entry.ignored_pre_ready_hardware_faults)
            .filter(|key| !entry.handled_hardware_faults.contains(*key))
            .cloned()
            .collect();
        if new_faults.is_empty() {
            return HardwareWindowOutcome::NoNewFault;
        }
        if entry.hardware_fault_observed_at.is_some() {
            return HardwareWindowOutcome::AlreadyOpen;
        }
        entry.hardware_fault_observed_at = Some(now);
        scheduler.schedule_deadline(self.hardware_ft_correlation_window_sec);
        HardwareWindowOutcome::Opened
    }

    /// Arm recovery after snapshotting hardware faults present at readiness.
    ///
    /// Returns the number of baseline identities captured. Callers normally
    /// follow this with [`Self::refresh_instance_fault_level`].
    pub fn mark_instance_recovery_ready(&mut self, instance_id: i64) -> usize {
        if !self.instances.contains_key(&instance_id) {
            return 0;
        }
        let baseline: BTreeSet<String> = if self.enable_dp_scale_down {
            self.nodes
                .values()
                .filter(|node| node.instance_ids.contains(&instance_id))
                .flat_map(|node| {
                    node.hardware_fault_infos
                        .values()
                        .filter(|fault| fault.fault_level >= FaultLevel::L4)
                        .map(|fault| hardware_fault_identity(&node.node_name, fault))
                        .collect::<Vec<_>>()
                })
                .collect()
        } else {
            BTreeSet::new()
        };

        // Legacy node-level software faults for this instance are stale at READY.
        for node in self.nodes.values_mut() {
            if !node.instance_ids.contains(&instance_id) {
                continue;
            }
            node.software_fault_infos.retain(|_, fault| {
                !(fault.instance_id.is_none() || fault.instance_id == Some(instance_id))
            });
        }
        let entry = self.instances.get_mut(&instance_id).expect("checked above");
        entry.software_fault_infos.clear();
        entry
            .ignored_pre_ready_hardware_faults
            .extend(baseline.iter().cloned());
        entry.fault_collection_started_at = None;
        entry.hardware_fault_observed_at = None;
        entry.software_dead_observed_at.clear();
        entry.software_unhealthy_observed_at.clear();
        entry.recovery_ready = true;
        baseline.len()
    }

    /// Collect instance-scoped fault evidence with one ownership filter.
    #[must_use]
    pub fn collect_instance_faults(
        &self,
        instance_id: i64,
        ports: &impl FaultPorts,
    ) -> Option<InstanceFaultSnapshot> {
        let metadata = self.instances.get(&instance_id)?;
        let instance = ports.instance(instance_id).cloned();
        let nodes: Vec<NodeMetadata> = self
            .nodes
            .values()
            .filter(|node| {
                node.instance_ids.contains(&instance_id)
                    && (!node.hardware_fault_infos.is_empty()
                        || !node.software_fault_infos.is_empty())
            })
            .cloned()
            .collect();

        let mut hardware_faults = Vec::new();
        for node in &nodes {
            let pod_ip = node
                .instance_pod_ips
                .get(&instance_id)
                .cloned()
                .unwrap_or_default();
            for fault in node.hardware_fault_infos.values() {
                let affects = match &instance {
                    Some(instance) => fault_affects_instance(
                        fault,
                        node.instance_ids.len(),
                        instance,
                        &self.hardware_type,
                    ),
                    None => true,
                };
                if affects {
                    hardware_faults.push(HardwareFaultView {
                        fault_key: hardware_fault_identity(&node.node_name, fault),
                        pod_ip: pod_ip.clone(),
                        node_name: node.node_name.clone(),
                        fault: fault.clone(),
                    });
                }
            }
        }

        let mut software_faults: Vec<FaultInfo> =
            metadata.software_fault_infos.values().cloned().collect();
        for node in &nodes {
            for fault in node.software_fault_infos.values() {
                if fault.instance_id.is_none() || fault.instance_id == Some(instance_id) {
                    software_faults.push(fault.clone());
                }
            }
        }

        Some(InstanceFaultSnapshot {
            instance,
            nodes,
            hardware_faults,
            software_faults,
        })
    }

    /// Clear instance-level and legacy node-level software faults.
    pub fn clear_software_faults(&mut self, instance_id: i64) -> usize {
        let mut cleared = 0;
        if let Some(metadata) = self.instances.get_mut(&instance_id) {
            metadata.fault_collection_started_at = None;
            metadata.hardware_fault_observed_at = None;
            metadata.software_dead_observed_at.clear();
            metadata.software_unhealthy_observed_at.clear();
            cleared += metadata.software_fault_infos.len();
            metadata.software_fault_infos.clear();
        }
        for node in self.nodes.values_mut() {
            if !node.instance_ids.contains(&instance_id) || node.software_fault_infos.is_empty() {
                continue;
            }
            let before = node.software_fault_infos.len();
            node.software_fault_infos.retain(|_, fault| {
                !(fault.instance_id.is_none() || fault.instance_id == Some(instance_id))
            });
            cleared += before - node.software_fault_infos.len();
        }
        cleared
    }

    /// Re-evaluate the instance fault level from all of its nodes' evidence.
    ///
    /// Mirrors `_refresh_instance_fault_level` without the DP scale-down
    /// deferral (that decision belongs to the p10 strategy layer).
    pub fn refresh_instance_fault_level(
        &mut self,
        instance_id: i64,
        ports: &mut impl FaultPorts,
    ) -> RefreshOutcome {
        let Some(metadata) = self.instances.get(&instance_id) else {
            return RefreshOutcome {
                level: FaultLevel::Healthy,
                code: 0,
                action: IsolationAction::None,
                disarmed: false,
            };
        };
        let recovery_ready = metadata.recovery_ready;
        let has_pre_ready_engine_dead = metadata
            .software_fault_infos
            .values()
            .any(|fault| fault.engine_status == Some(1));
        if !recovery_ready && !has_pre_ready_engine_dead {
            return RefreshOutcome {
                level: metadata.fault_level,
                code: metadata.fault_code,
                action: IsolationAction::None,
                disarmed: true,
            };
        }

        let Some(mut snapshot) = self.collect_instance_faults(instance_id, ports) else {
            return RefreshOutcome {
                level: FaultLevel::Healthy,
                code: 0,
                action: IsolationAction::None,
                disarmed: false,
            };
        };
        let active_hardware: BTreeSet<String> = snapshot
            .hardware_faults
            .iter()
            .map(|view| view.fault_key.clone())
            .collect();

        let entry = self.instances.get_mut(&instance_id).expect("checked above");
        entry
            .handled_hardware_faults
            .retain(|key| active_hardware.contains(key));
        entry
            .ignored_pre_ready_hardware_faults
            .retain(|key| active_hardware.contains(key));
        let handled = entry.handled_hardware_faults.clone();
        let ignored = entry.ignored_pre_ready_hardware_faults.clone();

        // Step 1: re-evaluate PreSeparateNPU evidence on every node.
        let node_names: Vec<String> = snapshot
            .nodes
            .iter()
            .map(|node| node.node_name.clone())
            .collect();
        for node_name in &node_names {
            let (node_requires_a2, has_active) = self.pre_separate_context(node_name, ports);
            if let Some(node) = self.nodes.get_mut(node_name) {
                for fault in node.hardware_fault_infos.values_mut() {
                    if fault.origin_fault_level != Some(OriginFaultLevel::PreSeparateNpu) {
                        continue;
                    }
                    let keep_l6 =
                        node_requires_a2 && is_a2_linkdown_pre_separate(fault, &self.hardware_type);
                    fault.fault_level = if keep_l6 || !has_active {
                        FaultLevel::L6
                    } else {
                        FaultLevel::L2
                    };
                }
            }
        }
        // Step 2: synchronise stale L6 before computing the instance level.
        for node_name in &node_names {
            let (node_requires_a2, has_active) = self.pre_separate_context(node_name, ports);
            if !has_active {
                continue;
            }
            if let Some(node) = self.nodes.get_mut(node_name) {
                for fault in node.hardware_fault_infos.values_mut() {
                    let keep_l6 =
                        node_requires_a2 && is_a2_linkdown_pre_separate(fault, &self.hardware_type);
                    if fault.origin_fault_level == Some(OriginFaultLevel::PreSeparateNpu)
                        && fault.fault_level == FaultLevel::L6
                        && !keep_l6
                    {
                        fault.fault_level = FaultLevel::L2;
                    }
                }
            }
        }

        // Python's snapshot holds references, so the re-evaluated levels are
        // visible to the target computation. Refresh the owned clone here.
        snapshot = self
            .collect_instance_faults(instance_id, ports)
            .unwrap_or_default();

        let mut all_hardware: Vec<FaultInfo> = Vec::new();
        if recovery_ready {
            for view in &snapshot.hardware_faults {
                if handled.contains(&view.fault_key) || ignored.contains(&view.fault_key) {
                    continue;
                }
                let node_instance_count = self
                    .nodes
                    .get(&view.node_name)
                    .map_or(0, |node| node.instance_ids.len());
                let affects = match &snapshot.instance {
                    Some(instance) => pre_separate_fault_affects_instance(
                        &view.fault,
                        node_instance_count,
                        instance,
                        &self.hardware_type,
                    ),
                    None => true,
                };
                if affects {
                    all_hardware.push(view.fault.clone());
                }
            }
        }
        let all_software = snapshot.software_faults.clone();
        let highest_hardware = all_hardware
            .into_iter()
            .max_by_key(|fault| fault.fault_level);
        let highest_software = all_software
            .into_iter()
            .max_by_key(|fault| fault.fault_level);

        let target = match (highest_hardware, highest_software) {
            (Some(hardware), Some(software)) => {
                if hardware.fault_level >= software.fault_level {
                    Some(hardware)
                } else {
                    Some(software)
                }
            }
            (Some(hardware), None) => Some(hardware),
            (None, Some(software)) => Some(software),
            (None, None) => None,
        };

        let entry = self.instances.get_mut(&instance_id).expect("checked above");
        let Some(target) = target else {
            entry.fault_collection_started_at = None;
            entry.hardware_fault_observed_at = None;
            entry.software_dead_observed_at.clear();
            entry.software_unhealthy_observed_at.clear();
            let was_faulty = entry.fault_level != FaultLevel::Healthy;
            entry.fault_level = FaultLevel::Healthy;
            entry.fault_code = 0;
            let action = if was_faulty {
                ports.recover(instance_id);
                IsolationAction::ResetHealthy
            } else {
                IsolationAction::None
            };
            return RefreshOutcome {
                level: FaultLevel::Healthy,
                code: 0,
                action,
                disarmed: false,
            };
        };

        entry.fault_level = target.fault_level;
        entry.fault_code = target.fault_code;
        let level = entry.fault_level;
        let code = entry.fault_code;

        let action = if level > FaultLevel::L2 {
            ports.separate(instance_id);
            IsolationAction::Separated
        } else if ports.is_separated(instance_id) {
            ports.recover(instance_id);
            IsolationAction::Recovered
        } else {
            IsolationAction::None
        };
        RefreshOutcome {
            level,
            code,
            action,
            disarmed: false,
        }
    }

    /// Report a software fault at instance granularity (`report_software_fault`).
    pub fn report_software_fault(
        &mut self,
        request: &SoftwareFaultReportRequest<'_>,
        ports: &mut impl FaultPorts,
        now: f64,
        scheduler: &mut impl DeadlineScheduler,
    ) -> SoftwareFaultReport {
        let fault_info = request.fault;
        if fault_info.fault_category != FaultCategory::Software {
            return SoftwareFaultReport::rejected("fault_category is not SOFTWARE");
        }
        let resolved = match self.resolve_software_fault_target(
            fault_info,
            request.pod_ip,
            request.instance_id,
            request.node_manager_port,
            ports,
        ) {
            Ok(value) => value,
            Err(report) => return report,
        };
        let (resolved_instance_id, fault_key) = resolved;

        let mut collection_started = false;
        let Some(entry) = self.instances.get_mut(&resolved_instance_id) else {
            return SoftwareFaultReport::rejected("instance not registered for fault tolerance");
        };
        let mut fault = fault_info.clone();
        fault.instance_id = Some(resolved_instance_id);
        entry.software_fault_infos.insert(fault_key, fault.clone());
        let runtime_collection_eligible = entry.recovery_ready;
        if matches!(fault.engine_status, Some(1 | 2)) && runtime_collection_eligible {
            if entry.fault_collection_started_at.is_none() {
                entry.fault_collection_started_at = Some(now);
                collection_started = true;
            }
            if let Some(engine_id) = fault.engine_id {
                if fault.engine_status == Some(1) {
                    entry
                        .software_dead_observed_at
                        .entry(engine_id)
                        .or_insert(now);
                    entry.software_unhealthy_observed_at.remove(&engine_id);
                } else {
                    entry
                        .software_unhealthy_observed_at
                        .entry(engine_id)
                        .or_insert(now);
                    entry.software_dead_observed_at.remove(&engine_id);
                }
            }
        }

        self.refresh_instance_fault_level(resolved_instance_id, ports);

        if collection_started {
            scheduler.schedule_deadline(self.fault_collection_timeout_sec);
        }
        SoftwareFaultReport::accepted()
    }

    fn resolve_software_fault_target(
        &self,
        fault_info: &FaultInfo,
        pod_ip: &str,
        instance_id: Option<i64>,
        node_manager_port: &str,
        ports: &impl FaultPorts,
    ) -> Result<(i64, String), SoftwareFaultReport> {
        let mut resolved_instance_id = instance_id;
        if resolved_instance_id.is_none() {
            if pod_ip.is_empty() {
                return Err(SoftwareFaultReport::rejected(
                    "missing instance_id and pod_ip",
                ));
            }
            let matches: BTreeSet<i64> = self
                .nodes
                .values()
                .flat_map(|node| {
                    node.instance_pod_ips
                        .iter()
                        .filter(|(_, ip)| *ip == pod_ip)
                        .map(|(id, _)| *id)
                })
                .collect();
            if matches.is_empty() {
                return Err(SoftwareFaultReport::rejected("no instance matches pod_ip"));
            }
            if matches.len() > 1 {
                return Err(SoftwareFaultReport::rejected(
                    "pod_ip matches multiple instances; instance_id required",
                ));
            }
            resolved_instance_id = matches.into_iter().next();
        }
        let Some(id) = resolved_instance_id else {
            return Err(SoftwareFaultReport::rejected("instance not found"));
        };
        if !self.instances.contains_key(&id) {
            return Err(SoftwareFaultReport::rejected(
                "instance not registered for fault tolerance",
            ));
        }
        let Some(instance) = ports.instance(id) else {
            return Err(SoftwareFaultReport::rejected("instance not found"));
        };

        if !pod_ip.is_empty() && !node_manager_port.is_empty() {
            let known = instance
                .get_node_managers()
                .iter()
                .any(|nm| nm.pod_ip == pod_ip && nm.port == node_manager_port);
            if !known {
                return Err(SoftwareFaultReport::rejected(
                    "reporter pod_ip/node_manager_port not registered on instance",
                ));
            }
        } else if !pod_ip.is_empty() && !instance.has_node_mgr(pod_ip) {
            return Err(SoftwareFaultReport::rejected(
                "reporter pod_ip not registered on instance",
            ));
        }

        let engine_id = fault_info.engine_id.unwrap_or(0);
        if fault_info.engine_id.is_some() {
            let endpoints = instance.all_endpoints(true);
            let endpoint_ids: BTreeSet<i64> =
                endpoints.iter().map(|endpoint| endpoint.id).collect();
            if !endpoint_ids.is_empty() && !endpoint_ids.contains(&engine_id) {
                return Err(SoftwareFaultReport::rejected(
                    "engine_id not registered on instance",
                ));
            }
        }
        Ok((
            id,
            instance_software_fault_key(pod_ip, node_manager_port, engine_id),
        ))
    }

    fn pre_separate_context(&self, node_name: &str, ports: &impl FaultPorts) -> (bool, bool) {
        let Some(node) = self.nodes.get(node_name) else {
            return (false, false);
        };
        // A2 linkdown stays L6 when the node carries a P/D (or multi-pod union)
        // instance; the per-fault check combines this with the fault identity.
        let node_requires_a2 = node.instance_ids.iter().any(|instance_id| {
            ports
                .instance(*instance_id)
                .is_some_and(instance_requires_a2_linkdown_l6)
        });
        let has_active = node.instance_ids.iter().any(|instance_id| {
            ports.instance(*instance_id).is_some_and(|instance| {
                matches!(instance.status, InsStatus::Initial | InsStatus::Active)
            })
        });
        (node_requires_a2, has_active)
    }

    /// Whether a fault keeps L6 because it is an A2 linkdown on a P/D node.
    #[must_use]
    pub fn keep_a2_linkdown_at_l6(
        &self,
        fault: &FaultInfo,
        node_name: &str,
        ports: &impl FaultPorts,
    ) -> bool {
        is_a2_linkdown_pre_separate(fault, &self.hardware_type)
            && self.pre_separate_context(node_name, ports).0
    }
}
