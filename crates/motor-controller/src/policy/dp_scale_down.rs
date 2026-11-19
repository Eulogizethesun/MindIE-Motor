// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! DP scale-down transaction (p10 batch 1).
//!
//! Mirrors the pure orchestration of
//! `motor/controller/fault_tolerance/strategy/dp_scale_down.py`: the
//! `guard -> status -> apply -> finalize` transaction over the surviving
//! NodeManagers, the apply-readiness / scale-down outcome classifiers, the
//! admission gate, the guard lease formula and the NodeManager FT group
//! topology.
//!
//! All IO is expressed through [`FtNodeManagerTransport`], [`ServingTransport`]
//! and [`TxClock`], so the transaction is replayable in tests. User-recovery
//! recycling and the second Coordinator sync (DP scale-up warmup) are p10
//! batch 2 (`ServingOverlay` / `can_serve_convergence`); batch 1 stops after
//! publishing the scaled-down view and reports `scale_up_requested` and the
//! recyclable Pods instead of silently pretending the scale-up ran.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use motor_config::controller::FaultToleranceConfig;
use motor_types::resources::{Instance, NodeManagerInfo};
use serde::{Deserialize, Serialize};

use super::ft_runtime::{
    FtEntryStatus, FtPhase, FtRuntime, FtRuntimePatch, FtRuntimeStore, ScaleDownContext,
    TopologyResolver,
};
use super::strategy::StrategyLifecycle;

/// NodeManager rejects a guard lease outside `(0, 300]`.
pub const MAX_GUARD_LEASE_SEC: f64 = 300.0;

/// One NodeManager's slice of the instance topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeManagerFtGroup {
    pub node_manager: NodeManagerInfo,
    /// Local endpoints (headless included) owned by this NodeManager.
    pub local_endpoint_ids: Vec<i64>,
    /// Local routable endpoints that survive the scale-down round.
    pub survivor_endpoint_ids: Vec<i64>,
}

/// `params` posted with the `scale_down` (or `retry`) instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScaleDownParams {
    pub removed_dp_ranks: Vec<i64>,
    pub dp_master_ip: String,
    pub dp_master_rank: i64,
}

/// Classification of the engine FT status map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleOutcome {
    Failed,
    Waiting,
    Ready,
    Succeeded,
}

impl ScaleOutcome {
    /// Python classifier spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Waiting => "waiting",
            Self::Ready => "ready",
            Self::Succeeded => "succeeded",
        }
    }
}

/// Build the per-NodeManager FT groups from the instance topology.
pub fn build_node_manager_groups(
    instance: &Instance,
    dead_ranks: &BTreeSet<i64>,
) -> Result<Vec<NodeManagerFtGroup>, String> {
    let managers = instance.get_node_managers();
    if managers.is_empty() {
        return Err("instance has no NodeManager topology".to_string());
    }
    let mut manager_by_ip: BTreeMap<&str, &NodeManagerInfo> = BTreeMap::new();
    for manager in managers {
        if manager_by_ip
            .insert(manager.pod_ip.as_str(), manager)
            .is_some()
        {
            return Err("instance contains duplicate NodeManager addresses".to_string());
        }
    }
    let mut local_ids: BTreeMap<&str, BTreeSet<i64>> = manager_by_ip
        .keys()
        .map(|pod_ip| (*pod_ip, BTreeSet::new()))
        .collect();
    for endpoint in instance.all_endpoints(true) {
        let Some(ids) = local_ids.get_mut(endpoint.ip.as_str()) else {
            return Err(format!(
                "no NodeManager found for endpoint rank {} at {}",
                endpoint.id, endpoint.ip
            ));
        };
        ids.insert(endpoint.id);
    }
    let mut survivor_ids: BTreeMap<&str, BTreeSet<i64>> = manager_by_ip
        .keys()
        .map(|pod_ip| (*pod_ip, BTreeSet::new()))
        .collect();
    for endpoint in instance.all_endpoints(false) {
        if dead_ranks.contains(&endpoint.id) {
            continue;
        }
        if let Some(ids) = survivor_ids.get_mut(endpoint.ip.as_str()) {
            ids.insert(endpoint.id);
        }
    }
    let empty_managers: Vec<String> = local_ids
        .iter()
        .filter(|(_, ids)| ids.is_empty())
        .map(|(pod_ip, _)| (*pod_ip).to_string())
        .collect();
    if !empty_managers.is_empty() {
        return Err(format!(
            "NodeManager topology has no local endpoints: {}",
            python_list(&empty_managers)
        ));
    }
    let mut groups = Vec::with_capacity(managers.len());
    for manager in managers {
        let pod_ip = manager.pod_ip.as_str();
        groups.push(NodeManagerFtGroup {
            node_manager: manager.clone(),
            local_endpoint_ids: local_ids[pod_ip].iter().copied().collect(),
            survivor_endpoint_ids: survivor_ids[pod_ip].iter().copied().collect(),
        });
    }
    Ok(groups)
}

fn python_list(values: &[String]) -> String {
    let inner = values
        .iter()
        .map(|value| format!("'{value}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{inner}]")
}

/// Classify whether survivors can accept an external scale-down.
#[must_use]
pub fn apply_readiness(
    statuses: &BTreeMap<i64, FtEntryStatus>,
) -> (ScaleOutcome, Option<FtEntryStatus>) {
    classify_statuses(
        statuses,
        &[("unhealthy", None)],
        &[("healthy", None), ("unhealthy", Some("recovering"))],
        ScaleOutcome::Ready,
    )
}

/// Classify the asynchronous scale-down result from survivors.
///
/// With scale-up enabled, `("healthy", "recovering")` means EngineCore
/// finished but the frontend is still migrating its coordination store after
/// the DP master was removed. Ordinary scale-down treats that state as a
/// failure, matching the Python classifier.
#[must_use]
pub fn scale_down_outcome(
    statuses: &BTreeMap<i64, FtEntryStatus>,
    wait_for_store_migration: bool,
) -> (ScaleOutcome, Option<FtEntryStatus>) {
    let mut waiting = vec![("unhealthy", None), ("unhealthy", Some("recovering"))];
    if wait_for_store_migration {
        waiting.push(("healthy", Some("recovering")));
    }
    classify_statuses(
        statuses,
        &[("healthy", None)],
        &waiting,
        ScaleOutcome::Succeeded,
    )
}

fn classify_statuses(
    statuses: &BTreeMap<i64, FtEntryStatus>,
    success_states: &[(&str, Option<&str>)],
    waiting_states: &[(&str, Option<&str>)],
    success_outcome: ScaleOutcome,
) -> (ScaleOutcome, Option<FtEntryStatus>) {
    if statuses.is_empty() {
        return (ScaleOutcome::Failed, Some(FtEntryStatus::new("missing")));
    }
    let mut waiting = false;
    for status in statuses.values() {
        let state = status.state();
        if success_states.contains(&state) {
            continue;
        }
        if waiting_states.contains(&state) {
            waiting = true;
            continue;
        }
        return (ScaleOutcome::Failed, Some(status.clone()));
    }
    if waiting {
        (ScaleOutcome::Waiting, None)
    } else {
        (success_outcome, None)
    }
}

/// `_status_failure`: append the failing entry (or its `ft_error`).
#[must_use]
pub fn status_failure(message: &str, status: Option<&FtEntryStatus>) -> String {
    let Some(status) = status else {
        return message.to_string();
    };
    if let Some(error) = &status.ft_error {
        if !error.is_empty() {
            return format!("{message}: {error}");
        }
    }
    format!(
        "{message}: status={}, ft_state={}",
        status.status,
        status.ft_state.as_deref().unwrap_or("None")
    )
}

/// Admission gate for one scale-down attempt (`DpScaleDownStrategy._gate`).
#[must_use]
pub fn scale_down_gate(
    config: &FaultToleranceConfig,
    instance: &Instance,
) -> super::ft_runtime::GateSnapshot {
    let mut reasons = Vec::new();
    if !config.enable_dp_scale_down {
        reasons.push("FEATURE_DISABLED".to_string());
    }
    let capability = &instance.ft_capability;
    if !capability.enabled {
        reasons.push("ENGINE_FT_REQUIRED".to_string());
    }
    if !capability.external_lb {
        reasons.push("EXTERNAL_LB_REQUIRED".to_string());
    }
    if capability.auto_recovery {
        reasons.push("AUTO_RECOVERY_CONFLICT".to_string());
    }
    if !capability.scale_down_supported {
        reasons.push("ENGINE_SCALE_DOWN_UNSUPPORTED".to_string());
    }
    if !capability.eplb_enabled {
        reasons.push("EPLB_REQUIRED".to_string());
    }
    if capability.num_redundant_experts <= 0 {
        reasons.push("EXPERT_REDUNDANCY_REQUIRED".to_string());
    }
    super::ft_runtime::GateSnapshot {
        allowed: reasons.is_empty(),
        reason_codes: reasons,
    }
}

/// Guard lease for a scale-down transaction (`DpScaleDownStrategy._guard_lease_sec`).
#[must_use]
pub fn guard_lease_sec(config: &FaultToleranceConfig) -> f64 {
    let scale_down = &config.dp_scale_down_config;
    2.0 * scale_down.execution_deadline_sec
        + 4.0 * scale_down.request_timeout_sec
        + scale_down.poll_interval_sec.max(5.0)
}

/// NodeManager guard precondition (`(0, 300]`).
pub fn validate_guard_lease(lease_sec: f64) -> Result<(), String> {
    if lease_sec > 0.0 && lease_sec <= MAX_GUARD_LEASE_SEC {
        Ok(())
    } else {
        Err("guard lease_sec must be in range (0, 300]".to_string())
    }
}

/// NodeManager fault-tolerance transport used by the four phases.
pub trait FtNodeManagerTransport {
    /// `POST /node-manager/fault-tolerance/guard`.
    fn guard(
        &mut self,
        node_manager: &NodeManagerInfo,
        request_id: &str,
        lease_sec: f64,
        timeout: f64,
    ) -> Result<(), String>;

    /// `POST /node-manager/fault-tolerance/status`.
    fn query(
        &mut self,
        node_manager: &NodeManagerInfo,
        endpoint_ids: &[i64],
        timeout: f64,
    ) -> Result<BTreeMap<i64, FtEntryStatus>, String>;

    /// `POST /node-manager/fault-tolerance/apply`.
    fn apply(
        &mut self,
        node_manager: &NodeManagerInfo,
        endpoint_ids: &[i64],
        instruction: &str,
        params: &ScaleDownParams,
        request_id: &str,
        timeout: f64,
    ) -> Result<(), String>;

    /// `POST /node-manager/fault-tolerance/finalize`.
    fn finalize(
        &mut self,
        node_manager: &NodeManagerInfo,
        retired_endpoint_ids: &[i64],
        request_id: &str,
        commit: bool,
        dp_master_rank: Option<i64>,
        timeout: f64,
    ) -> Result<(), String>;
}

/// Coordinator serving view operations used by the transaction.
pub trait ServingTransport {
    /// Remove the complete authoritative instance before engine scale-down.
    fn withdraw(&mut self, instance: &Instance) -> Result<bool, String>;

    /// Publish the scaled-down projection after the commit.
    fn publish(&mut self, instance: &Instance) -> Result<bool, String>;

    /// Stop fully retired Pods (p10 batch 2 wires the real Pod lifecycle).
    fn stop_recyclable_pods(
        &mut self,
        instance: &Instance,
        pod_ips: &[String],
    ) -> Result<(), String> {
        let _ = (instance, pod_ips);
        Err("recyclable Pod lifecycle is not wired in this batch".to_string())
    }
}

/// Clock used by the transaction poll loops.
pub trait TxClock {
    fn now(&self) -> f64;
    /// Sleep (or advance a manual clock) for `seconds`.
    fn wait(&mut self, seconds: f64);
}

/// Outcome of one [`DpScaleDownTransaction::run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxOutcome {
    /// Ranks were committed and the scaled-down view was published.
    Succeeded(TxSuccess),
    /// The same fault arrived after the round already committed.
    DuplicateAlreadyCommitted,
    /// The round failed; the runtime is left in RECONFIGURING.
    Failed(String),
}

/// Details of a successful round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxSuccess {
    pub request_id: String,
    pub removed_dp_ranks: Vec<i64>,
    pub surviving_dp_ranks: Vec<i64>,
    pub new_master_rank: i64,
    pub serving_published: bool,
    /// True when the user-recovery path must continue with the p10 batch 2
    /// scale-up warmup (`ServingOverlay` / `can_serve_convergence`).
    pub scale_up_requested: bool,
    /// Pods fully retired by this round (user recovery only).
    pub recyclable_pods: Vec<String>,
}

/// The apply-ready plan: runtime snapshot, all groups, survivor groups, the
/// surviving rank ids and the (possibly extended) dead rank set.
type ApplyReadyPlan = (
    FtRuntime,
    Vec<NodeManagerFtGroup>,
    Vec<NodeManagerFtGroup>,
    Vec<i64>,
    BTreeSet<i64>,
);

/// The four-phase scale-down transaction.
pub struct DpScaleDownTransaction<'a> {
    pub store: &'a mut FtRuntimeStore,
    pub stop_requested: &'a AtomicBool,
}

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

impl DpScaleDownTransaction<'_> {
    /// Run one cumulative DP rank removal round.
    pub fn run(
        &mut self,
        instance: &Instance,
        context: &ScaleDownContext,
        config: &FaultToleranceConfig,
        transport: &mut dyn FtNodeManagerTransport,
        serving: &mut dyn ServingTransport,
        clock: &mut dyn TxClock,
    ) -> TxOutcome {
        let instance_id = instance.id;
        let scale_down_config = &config.dp_scale_down_config;
        let previous = self.store.get_or_create(instance_id);
        let context_ranks: BTreeSet<i64> = context.pending_removed_ranks.iter().copied().collect();
        let previous_dead: BTreeSet<i64> = previous.dead_committed.iter().copied().collect();
        if !context_ranks.is_empty() && context_ranks.is_subset(&previous_dead) {
            if previous.phase == FtPhase::ScaledDownRunning {
                return TxOutcome::DuplicateAlreadyCommitted;
            }
            return TxOutcome::Failed(
                "duplicate scale-down fault arrived outside scaled-down running state".to_string(),
            );
        }
        let request_id = format!(
            "scale-down-{:016x}",
            NEXT_REQUEST_ID.fetch_add(1, Ordering::SeqCst)
        );
        self.store.transition(
            instance_id,
            FtRuntimePatch {
                phase: Some(FtPhase::Deciding),
                request_id: Some(request_id.clone()),
                fallback_strategy: Some(context.fallback_strategy.clone()),
                last_error: Some(None),
                ..FtRuntimePatch::default()
            },
        );

        let gate = scale_down_gate(config, instance);
        let mut runtime = self.store.transition(
            instance_id,
            FtRuntimePatch {
                gate: Some(gate.clone()),
                ..FtRuntimePatch::default()
            },
        );
        if !gate.allowed {
            return self.fail(
                runtime,
                format!("scale-down gate rejected: {}", gate.reason_codes.join(",")),
            );
        }

        let original_dp_ranks = match TopologyResolver::original_dp_ranks(instance) {
            Ok(ranks) => ranks,
            Err(error) => return self.fail(runtime, error),
        };
        runtime = self.store.transition(
            instance_id,
            FtRuntimePatch {
                original_dp_ranks: Some(original_dp_ranks.clone()),
                ..FtRuntimePatch::default()
            },
        );

        let original: BTreeSet<i64> = original_dp_ranks.iter().copied().collect();
        let invalid: Vec<i64> = context_ranks.difference(&original).copied().collect();
        if !invalid.is_empty() {
            return self.fail(
                runtime,
                format!("fault context contains invalid DP ranks: {invalid:?}"),
            );
        }

        let mut dead_ranks: BTreeSet<i64> = previous_dead.union(&context_ranks).copied().collect();
        let pending: Vec<i64> = dead_ranks.difference(&previous_dead).copied().collect();
        let survivors: Vec<i64> = original
            .iter()
            .copied()
            .filter(|rank| !dead_ranks.contains(rank))
            .collect();
        let mut groups = match build_node_manager_groups(instance, &dead_ranks) {
            Ok(groups) => groups,
            Err(error) => return self.fail(runtime, error),
        };
        runtime = self.store.transition(
            instance_id,
            FtRuntimePatch {
                pending_removed_ranks: Some(pending.clone()),
                ..FtRuntimePatch::default()
            },
        );
        if survivors.is_empty() {
            return self.fail(runtime, "no surviving rank".to_string());
        }
        if pending.is_empty() {
            return self.fail(runtime, "no new removable rank".to_string());
        }

        // Phase 1: guard every NodeManager in the transaction.
        if let Err(error) = self.fanout_guard(&groups, &request_id, config, transport) {
            let outcome = self.fail(
                runtime,
                format!("failed to guard NodeManager FT transaction: {error}"),
            );
            self.abort(&groups, &dead_ranks, &request_id, config, transport);
            return outcome;
        }

        // Phase 2: wait until every surviving engine accepts the instruction.
        let plan = self.wait_until_apply_ready(
            instance, runtime, dead_ranks, groups, config, transport, clock,
        );
        let (runtime_now, ready_groups, ready_survivor_groups, ready_survivors, ready_dead) =
            match plan {
                Ok(plan) => plan,
                Err(outcome) => return outcome,
            };
        runtime = runtime_now;
        dead_ranks = ready_dead;
        groups = ready_groups;
        let survivor_groups = ready_survivor_groups;
        let survivors = ready_survivors;

        let withdrawn = match serving.withdraw(instance) {
            Ok(withdrawn) => withdrawn,
            Err(error) => {
                let outcome = self.fail(
                    runtime,
                    format!("failed to confirm serving withdrawal before scale-down: {error}"),
                );
                self.abort(&groups, &dead_ranks, &request_id, config, transport);
                return outcome;
            }
        };
        if !withdrawn {
            let outcome = self.fail(
                runtime,
                "failed to confirm serving withdrawal before scale-down".to_string(),
            );
            self.abort(&groups, &dead_ranks, &request_id, config, transport);
            return outcome;
        }

        // Phase 3: apply the cumulative removal to the surviving engines.
        let new_master = survivors.iter().copied().min().and_then(|id| {
            instance
                .all_endpoints(false)
                .into_iter()
                .find(|endpoint| endpoint.id == id)
        });
        let Some(new_master) = new_master else {
            let outcome = self.fail(runtime, "no surviving rank".to_string());
            self.abort(&groups, &dead_ranks, &request_id, config, transport);
            return outcome;
        };
        let mut scale_down_fields = FtRuntimePatch {
            phase: Some(FtPhase::ScalingDown),
            serving_published: Some(false),
            ..FtRuntimePatch::default()
        };
        let removed_for_engine = if config.enable_dp_scale_up {
            scale_down_fields.dp_master_rank = Some(Some(new_master.id));
            scale_down_fields.dp_master_ip = Some(Some(new_master.ip.clone()));
            dead_ranks
                .difference(&previous_dead)
                .copied()
                .collect::<Vec<_>>()
        } else {
            dead_ranks.iter().copied().collect::<Vec<_>>()
        };
        runtime = self.store.transition(instance_id, scale_down_fields);
        let params = ScaleDownParams {
            removed_dp_ranks: removed_for_engine,
            dp_master_ip: new_master.ip.clone(),
            dp_master_rank: new_master.id,
        };
        if let Err(error) = self.fanout_apply(
            &survivor_groups,
            "scale_down",
            &params,
            &request_id,
            config,
            transport,
        ) {
            let outcome = self.fail(runtime, error);
            self.abort(&groups, &dead_ranks, &request_id, config, transport);
            return outcome;
        }

        // Phase 4: poll the outcome and commit (or abort) the transaction.
        let deadline = clock.now() + scale_down_config.execution_deadline_sec;
        while !self.stop_requested.load(Ordering::SeqCst) && clock.now() < deadline {
            let statuses = match self.fanout_query(&survivor_groups, config, transport) {
                Ok(statuses) => statuses,
                Err(error) => {
                    let outcome =
                        self.fail(runtime, format!("scale-down status query failed: {error}"));
                    self.abort(&groups, &dead_ranks, &request_id, config, transport);
                    return outcome;
                }
            };
            runtime = self.store.transition(
                instance_id,
                FtRuntimePatch {
                    engine_statuses: Some(statuses.clone()),
                    ..FtRuntimePatch::default()
                },
            );
            let (outcome, failed_status) = scale_down_outcome(&statuses, config.enable_dp_scale_up);
            if outcome == ScaleOutcome::Failed {
                let error = status_failure(
                    "surviving engine reported scale-down failure",
                    failed_status.as_ref(),
                );
                let outcome = self.fail(runtime, error);
                self.abort(&groups, &dead_ranks, &request_id, config, transport);
                return outcome;
            }
            if outcome == ScaleOutcome::Succeeded {
                if let Err(error) = self.fanout_finalize(
                    &groups,
                    &dead_ranks,
                    &request_id,
                    true,
                    Some(new_master.id),
                    config,
                    transport,
                ) {
                    let outcome = self.fail(
                        runtime,
                        format!("failed to commit NodeManager FT transaction: {error}"),
                    );
                    self.abort(&groups, &dead_ranks, &request_id, config, transport);
                    return outcome;
                }
                let dead_sorted: Vec<i64> = dead_ranks.iter().copied().collect();
                runtime = self.store.transition(
                    instance_id,
                    FtRuntimePatch {
                        dead_committed: Some(dead_sorted.clone()),
                        pending_removed_ranks: Some(Vec::new()),
                        phase: Some(FtPhase::PostScaleCleanup),
                        ..FtRuntimePatch::default()
                    },
                );
                let do_recycle_and_up = context.source == "user";
                let recyclable =
                    TopologyResolver::recyclable_pods(instance, &dead_ranks).unwrap_or_default();
                if do_recycle_and_up && !recyclable.is_empty() {
                    if let Err(error) = serving.stop_recyclable_pods(instance, &recyclable) {
                        let outcome = self.fail(runtime, format!("Pod recycle failed: {error}"));
                        return outcome;
                    }
                    self.store.transition(
                        instance_id,
                        FtRuntimePatch {
                            dead_committed: Some(Vec::new()),
                            pending_removed_ranks: Some(Vec::new()),
                            ..FtRuntimePatch::default()
                        },
                    );
                }
                self.store.transition(
                    instance_id,
                    FtRuntimePatch {
                        phase: Some(FtPhase::ScaledDownRunning),
                        ..FtRuntimePatch::default()
                    },
                );
                let (published, publication_error) = match serving.publish(instance) {
                    Ok(true) => (true, None),
                    Ok(false) => (
                        false,
                        Some("ServingOverlay publication pending".to_string()),
                    ),
                    Err(error) => (
                        false,
                        Some(format!("ServingOverlay publication pending: {error}")),
                    ),
                };
                self.store.transition(
                    instance_id,
                    FtRuntimePatch {
                        serving_published: Some(published),
                        last_error: Some(publication_error),
                        ..FtRuntimePatch::default()
                    },
                );
                let survivors: Vec<i64> = original
                    .iter()
                    .copied()
                    .filter(|rank| !dead_ranks.contains(rank))
                    .collect();
                return TxOutcome::Succeeded(TxSuccess {
                    request_id,
                    removed_dp_ranks: dead_sorted,
                    surviving_dp_ranks: survivors,
                    new_master_rank: new_master.id,
                    serving_published: published,
                    scale_up_requested: do_recycle_and_up && !recyclable.is_empty(),
                    recyclable_pods: recyclable,
                });
            }
            clock.wait(scale_down_config.poll_interval_sec);
        }
        let outcome = self.fail(
            runtime,
            "DP scale-down recovery deadline exceeded".to_string(),
        );
        self.abort(&groups, &dead_ranks, &request_id, config, transport);
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    fn wait_until_apply_ready(
        &mut self,
        instance: &Instance,
        mut runtime: FtRuntime,
        mut dead_ranks: BTreeSet<i64>,
        mut groups: Vec<NodeManagerFtGroup>,
        config: &FaultToleranceConfig,
        transport: &mut dyn FtNodeManagerTransport,
        clock: &mut dyn TxClock,
    ) -> Result<ApplyReadyPlan, TxOutcome> {
        let scale_down = &config.dp_scale_down_config;
        let deadline = clock.now() + scale_down.execution_deadline_sec;
        let mut survivor_groups: Vec<NodeManagerFtGroup> = groups
            .iter()
            .filter(|group| !group.survivor_endpoint_ids.is_empty())
            .cloned()
            .collect();
        while !self.stop_requested.load(Ordering::SeqCst) && clock.now() < deadline {
            let statuses = match self.fanout_query(&survivor_groups, config, transport) {
                Ok(statuses) => statuses,
                Err(error) => {
                    return Err(self.fail(
                        runtime,
                        format!("pre-scale-down status query failed: {error}"),
                    ));
                }
            };
            runtime = self.store.transition(
                runtime.instance_id,
                FtRuntimePatch {
                    engine_statuses: Some(statuses.clone()),
                    ..FtRuntimePatch::default()
                },
            );
            let newly_dead: BTreeSet<i64> = statuses
                .iter()
                .filter(|(rank, status)| status.status == "dead" && !dead_ranks.contains(rank))
                .map(|(rank, _)| *rank)
                .collect();
            if !newly_dead.is_empty() {
                dead_ranks.extend(newly_dead.iter().copied());
                let committed: BTreeSet<i64> = runtime.dead_committed.iter().copied().collect();
                let pending: Vec<i64> = dead_ranks.difference(&committed).copied().collect();
                runtime = self.store.transition(
                    runtime.instance_id,
                    FtRuntimePatch {
                        pending_removed_ranks: Some(pending),
                        ..FtRuntimePatch::default()
                    },
                );
            }
            let survivors: Vec<i64> = instance
                .all_endpoints(false)
                .into_iter()
                .map(|endpoint| endpoint.id)
                .filter(|rank| !dead_ranks.contains(rank))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if survivors.is_empty() {
                return Err(self.fail(runtime, "no surviving rank".to_string()));
            }
            if !newly_dead.is_empty() {
                groups = match build_node_manager_groups(instance, &dead_ranks) {
                    Ok(groups) => groups,
                    Err(error) => return Err(self.fail(runtime, error)),
                };
                survivor_groups = groups
                    .iter()
                    .filter(|group| !group.survivor_endpoint_ids.is_empty())
                    .cloned()
                    .collect();
            }
            let survivor_statuses: BTreeMap<i64, FtEntryStatus> = statuses
                .into_iter()
                .filter(|(rank, _)| !dead_ranks.contains(rank))
                .collect();
            let (readiness, failed_status) = apply_readiness(&survivor_statuses);
            if readiness == ScaleOutcome::Failed {
                return Err(self.fail(
                    runtime,
                    status_failure(
                        "surviving engine is not eligible for scale-down",
                        failed_status.as_ref(),
                    ),
                ));
            }
            if readiness == ScaleOutcome::Ready {
                return Ok((runtime, groups, survivor_groups, survivors, dead_ranks));
            }
            runtime = self.store.transition(
                runtime.instance_id,
                FtRuntimePatch {
                    phase: Some(FtPhase::WaitingEngineFault),
                    ..FtRuntimePatch::default()
                },
            );
            clock.wait(scale_down.poll_interval_sec);
        }
        Err(self.fail(
            runtime,
            "surviving engine did not become apply-ready before deadline".to_string(),
        ))
    }

    fn fail(&mut self, runtime: FtRuntime, error: String) -> TxOutcome {
        self.store.transition(
            runtime.instance_id,
            FtRuntimePatch {
                phase: Some(FtPhase::Reconfiguring),
                reconfiguration_dispatched: Some(false),
                last_error: Some(Some(error.clone())),
                dp_master_rank: Some(None),
                dp_master_ip: Some(None),
                ..FtRuntimePatch::default()
            },
        );
        TxOutcome::Failed(error)
    }

    fn fanout_guard(
        &self,
        groups: &[NodeManagerFtGroup],
        request_id: &str,
        config: &FaultToleranceConfig,
        transport: &mut dyn FtNodeManagerTransport,
    ) -> Result<(), String> {
        let lease_sec = guard_lease_sec(config);
        let timeout = config.dp_scale_down_config.request_timeout_sec;
        for group in groups {
            transport.guard(&group.node_manager, request_id, lease_sec, timeout)?;
        }
        Ok(())
    }

    fn fanout_query(
        &self,
        groups: &[NodeManagerFtGroup],
        config: &FaultToleranceConfig,
        transport: &mut dyn FtNodeManagerTransport,
    ) -> Result<BTreeMap<i64, FtEntryStatus>, String> {
        let timeout = config.dp_scale_down_config.request_timeout_sec;
        let mut result = BTreeMap::new();
        let mut expected = BTreeSet::new();
        for group in groups {
            expected.extend(group.survivor_endpoint_ids.iter().copied());
            result.extend(transport.query(
                &group.node_manager,
                &group.survivor_endpoint_ids,
                timeout,
            )?);
        }
        let actual: BTreeSet<i64> = result.keys().copied().collect();
        if actual != expected {
            return Err(format!(
                "NodeManager FT status set mismatch: expected={}, actual={}",
                python_rank_list(&expected),
                python_rank_list(&actual)
            ));
        }
        Ok(result)
    }

    fn fanout_apply(
        &self,
        groups: &[NodeManagerFtGroup],
        instruction: &str,
        params: &ScaleDownParams,
        request_id: &str,
        config: &FaultToleranceConfig,
        transport: &mut dyn FtNodeManagerTransport,
    ) -> Result<(), String> {
        let timeout = config.dp_scale_down_config.request_timeout_sec;
        for group in groups {
            transport.apply(
                &group.node_manager,
                &group.survivor_endpoint_ids,
                instruction,
                params,
                request_id,
                timeout,
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn fanout_finalize(
        &self,
        groups: &[NodeManagerFtGroup],
        dead_ranks: &BTreeSet<i64>,
        request_id: &str,
        commit: bool,
        dp_master_rank: Option<i64>,
        config: &FaultToleranceConfig,
        transport: &mut dyn FtNodeManagerTransport,
    ) -> Result<(), String> {
        let timeout = config.dp_scale_down_config.request_timeout_sec;
        let mut first_error: Option<String> = None;
        for group in groups {
            let retired: Vec<i64> = group
                .local_endpoint_ids
                .iter()
                .copied()
                .filter(|id| dead_ranks.contains(id))
                .collect();
            if let Err(error) = transport.finalize(
                &group.node_manager,
                &retired,
                request_id,
                commit,
                dp_master_rank,
                timeout,
            ) {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        match first_error {
            Some(error) if commit => Err(error),
            _ => Ok(()),
        }
    }

    /// Best-effort abort; failures are swallowed (Python logs them).
    fn abort(
        &self,
        groups: &[NodeManagerFtGroup],
        dead_ranks: &BTreeSet<i64>,
        request_id: &str,
        config: &FaultToleranceConfig,
        transport: &mut dyn FtNodeManagerTransport,
    ) {
        let _ = self.fanout_finalize(
            groups, dead_ranks, request_id, false, None, config, transport,
        );
    }
}

fn python_rank_list(values: &BTreeSet<i64>) -> String {
    format!(
        "[{}]",
        values
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Strategy wrapper carrying the observable lifecycle of one round.
#[derive(Debug)]
pub struct DpScaleDownStrategy {
    lifecycle: StrategyLifecycle,
}

impl DpScaleDownStrategy {
    /// Create the strategy state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            lifecycle: StrategyLifecycle::new("DpScaleDownStrategy"),
        }
    }

    /// Observable lifecycle (`is_finished` / `is_failed` / stop request).
    #[must_use]
    pub const fn lifecycle(&self) -> &StrategyLifecycle {
        &self.lifecycle
    }

    /// Run one round and update the lifecycle flags.
    #[allow(clippy::too_many_arguments)]
    pub fn execute(
        &mut self,
        transaction: &mut DpScaleDownTransaction<'_>,
        instance: &Instance,
        context: &ScaleDownContext,
        config: &FaultToleranceConfig,
        transport: &mut dyn FtNodeManagerTransport,
        serving: &mut dyn ServingTransport,
        clock: &mut dyn TxClock,
    ) -> TxOutcome {
        let outcome = transaction.run(instance, context, config, transport, serving, clock);
        if matches!(outcome, TxOutcome::Failed(_)) {
            self.lifecycle.mark_failed();
        }
        self.lifecycle.mark_finished();
        outcome
    }

    /// Request interruption of the running transaction.
    pub fn stop(&self) {
        self.lifecycle.request_stop();
    }
}

impl Default for DpScaleDownStrategy {
    fn default() -> Self {
        Self::new()
    }
}
