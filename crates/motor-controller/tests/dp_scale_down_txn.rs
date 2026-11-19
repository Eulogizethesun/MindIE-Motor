// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p10 acceptance: DP scale-down runtime state and four-phase transaction.
//!
//! Expected values come from `motor/controller/fault_tolerance/dp_scale_down.py`
//! and `.../strategy/dp_scale_down.py` at the `python-reference` tag.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use motor_config::controller::{DpScaleDownConfig, FaultToleranceConfig};
use motor_controller::fault_types::FaultInfo;
use motor_controller::policy::dp_scale_down::{
    apply_readiness, build_node_manager_groups, guard_lease_sec, scale_down_gate,
    scale_down_outcome, status_failure, validate_guard_lease, DpScaleDownStrategy,
    DpScaleDownTransaction, FtNodeManagerTransport, ScaleDownParams, ScaleOutcome,
    ServingTransport, TxClock, TxOutcome,
};
use motor_controller::policy::ft_runtime::{
    committed_dp_ranks, FaultNormalizer, FtEntryStatus, FtPhase, FtRuntime, FtRuntimePatch,
    FtRuntimeStore, PartialLossPolicy, ScaleDownContext, TopologyResolver,
};
use motor_types::resources::{
    DeviceInfo, Endpoint, FtCapabilitySnapshot, Instance, NodeManagerInfo, ParallelConfig,
};
use serde_json::json;

// ---------------------------------------------------------------------------
// fixtures
// ---------------------------------------------------------------------------

fn endpoint(id: i64, ip: &str, device_id: &str) -> Endpoint {
    Endpoint {
        id,
        ip: ip.to_string(),
        business_port: "8000".to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: Default::default(),
        device_infos: vec![DeviceInfo {
            device_ip: None,
            device_id: device_id.to_string(),
            rank_id: id.to_string(),
            super_device_id: None,
        }],
        hb_timestamp: 0.0,
        workload: Default::default(),
        headless: false,
        engine_rank: None,
    }
}

fn manager(ip: &str) -> NodeManagerInfo {
    NodeManagerInfo {
        pod_ip: ip.to_string(),
        port: "1026".to_string(),
        device_num: 1,
    }
}

fn capabilities() -> FtCapabilitySnapshot {
    FtCapabilitySnapshot {
        enabled: true,
        scale_down_supported: true,
        external_lb: true,
        auto_recovery: false,
        fused_mc2_enabled: false,
        eplb_enabled: true,
        num_redundant_experts: 2,
    }
}

/// Two Pods, one DP rank each (rank 0 on 10.0.0.1, rank 1 on 10.0.0.2).
fn two_rank_instance() -> Instance {
    let mut endpoints = BTreeMap::new();
    let mut first = BTreeMap::new();
    first.insert(0, endpoint(0, "10.0.0.1", "0"));
    endpoints.insert("10.0.0.1".to_string(), first);
    let mut second = BTreeMap::new();
    second.insert(1, endpoint(1, "10.0.0.2", "1"));
    endpoints.insert("10.0.0.2".to_string(), second);
    Instance {
        job_name: "job-7".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: capabilities(),
        id: 7,
        role: "decode".to_string(),
        status: Default::default(),
        parallel_config: Some(ParallelConfig {
            dp_size: 2,
            ..ParallelConfig::default()
        }),
        enable_multi_endpoints: false,
        node_managers: vec![manager("10.0.0.1"), manager("10.0.0.2")],
        endpoints,
        gathered_workload: Default::default(),
    }
}

/// Four Pods with two DP ranks each (ranks 0-1 / 2-3 / 4-5 / 6-7).
fn four_pod_instance() -> Instance {
    let mut endpoints = BTreeMap::new();
    let mut node_managers = Vec::new();
    for pod in 0..4 {
        let ip = format!("10.0.1.{pod}");
        let mut pod_endpoints = BTreeMap::new();
        for offset in 0..2 {
            let rank = pod * 2 + offset;
            pod_endpoints.insert(rank, endpoint(rank, &ip, &rank.to_string()));
        }
        endpoints.insert(ip.clone(), pod_endpoints);
        node_managers.push(manager(&ip));
    }
    Instance {
        job_name: "job-9".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: capabilities(),
        id: 9,
        role: "decode".to_string(),
        status: Default::default(),
        parallel_config: Some(ParallelConfig {
            dp_size: 8,
            ..ParallelConfig::default()
        }),
        enable_multi_endpoints: false,
        node_managers,
        endpoints,
        gathered_workload: Default::default(),
    }
}

fn scale_down_config() -> FaultToleranceConfig {
    FaultToleranceConfig {
        enable_dp_scale_down: true,
        ..FaultToleranceConfig::default()
    }
}

// ---------------------------------------------------------------------------
// transaction doubles
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ScriptedTransport {
    guard_calls: Vec<(String, f64)>,
    apply_calls: Vec<(Vec<i64>, String, ScaleDownParams)>,
    finalize_calls: Vec<(Vec<i64>, bool, Option<i64>)>,
    queries: VecDeque<(String, Option<String>)>,
    query_calls: usize,
    query_extra: Option<i64>,
    guard_error: Option<String>,
    apply_error: Option<String>,
    commit_error: Option<String>,
    enforce_guard_lease: bool,
}

impl ScriptedTransport {
    fn with_queries(states: &[(&str, Option<&str>)]) -> Self {
        Self {
            queries: states
                .iter()
                .map(|(status, ft_state)| ((*status).to_string(), ft_state.map(str::to_string)))
                .collect(),
            ..Self::default()
        }
    }
}

impl FtNodeManagerTransport for ScriptedTransport {
    fn guard(
        &mut self,
        node_manager: &NodeManagerInfo,
        _request_id: &str,
        lease_sec: f64,
        _timeout: f64,
    ) -> Result<(), String> {
        if self.enforce_guard_lease {
            validate_guard_lease(lease_sec)?;
        }
        self.guard_calls
            .push((node_manager.pod_ip.clone(), lease_sec));
        match &self.guard_error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    fn query(
        &mut self,
        _node_manager: &NodeManagerInfo,
        endpoint_ids: &[i64],
        _timeout: f64,
    ) -> Result<BTreeMap<i64, FtEntryStatus>, String> {
        self.query_calls += 1;
        let (status, ft_state) = self
            .queries
            .pop_front()
            .unwrap_or_else(|| ("healthy".to_string(), None));
        let mut result = BTreeMap::new();
        for id in endpoint_ids {
            let mut entry = FtEntryStatus::new(&status);
            entry.ft_state = ft_state.clone();
            result.insert(*id, entry);
        }
        if let Some(extra) = self.query_extra {
            result.insert(extra, FtEntryStatus::new("healthy"));
        }
        Ok(result)
    }

    fn apply(
        &mut self,
        _node_manager: &NodeManagerInfo,
        endpoint_ids: &[i64],
        instruction: &str,
        params: &ScaleDownParams,
        _request_id: &str,
        _timeout: f64,
    ) -> Result<(), String> {
        self.apply_calls.push((
            endpoint_ids.to_vec(),
            instruction.to_string(),
            params.clone(),
        ));
        match &self.apply_error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    fn finalize(
        &mut self,
        _node_manager: &NodeManagerInfo,
        retired_endpoint_ids: &[i64],
        _request_id: &str,
        commit: bool,
        dp_master_rank: Option<i64>,
        _timeout: f64,
    ) -> Result<(), String> {
        self.finalize_calls
            .push((retired_endpoint_ids.to_vec(), commit, dp_master_rank));
        if commit {
            if let Some(error) = &self.commit_error {
                return Err(error.clone());
            }
        }
        Ok(())
    }
}

struct ScriptedServing {
    withdraw_result: Result<bool, String>,
    publish_result: Result<bool, String>,
    recycle_result: Result<(), String>,
    withdrew: usize,
    published: usize,
    recycled: Vec<String>,
}

impl Default for ScriptedServing {
    fn default() -> Self {
        Self {
            withdraw_result: Ok(true),
            publish_result: Ok(true),
            recycle_result: Ok(()),
            withdrew: 0,
            published: 0,
            recycled: Vec::new(),
        }
    }
}

impl ServingTransport for ScriptedServing {
    fn withdraw(&mut self, _instance: &Instance) -> Result<bool, String> {
        self.withdrew += 1;
        self.withdraw_result.clone()
    }

    fn publish(&mut self, _instance: &Instance) -> Result<bool, String> {
        self.published += 1;
        self.publish_result.clone()
    }

    fn stop_recyclable_pods(
        &mut self,
        _instance: &Instance,
        pod_ips: &[String],
    ) -> Result<(), String> {
        self.recycled.extend(pod_ips.iter().cloned());
        self.recycle_result.clone()
    }
}

#[derive(Default)]
struct ManualClock {
    now: f64,
    waits: Vec<f64>,
}

impl TxClock for ManualClock {
    fn now(&self) -> f64 {
        self.now
    }

    fn wait(&mut self, seconds: f64) {
        self.waits.push(seconds);
        self.now += seconds;
    }
}

fn context(pending: &[i64]) -> ScaleDownContext {
    ScaleDownContext {
        pending_removed_ranks: pending.to_vec(),
        fallback_strategy: "InstanceReconfigurationStrategy".to_string(),
        ..ScaleDownContext::default()
    }
}

fn run_transaction(
    instance: &Instance,
    context: &ScaleDownContext,
    config: &FaultToleranceConfig,
    store: &mut FtRuntimeStore,
    transport: &mut ScriptedTransport,
    serving: &mut ScriptedServing,
) -> TxOutcome {
    let stop = AtomicBool::new(false);
    let mut clock = ManualClock::default();
    let mut transaction = DpScaleDownTransaction {
        store,
        stop_requested: &stop,
    };
    transaction.run(instance, context, config, transport, serving, &mut clock)
}

// ---------------------------------------------------------------------------
// topology / normalizer
// ---------------------------------------------------------------------------

#[test]
fn topology_resolver_original_ranks_and_errors() {
    let instance = two_rank_instance();
    assert_eq!(
        TopologyResolver::original_dp_ranks(&instance),
        Ok(vec![0, 1])
    );

    let mut wrong = instance.clone();
    wrong.parallel_config = Some(ParallelConfig {
        dp_size: 3,
        ..ParallelConfig::default()
    });
    assert_eq!(
        TopologyResolver::original_dp_ranks(&wrong),
        Err("routable endpoint ids do not match original DP ranks: [0, 1]".to_string())
    );

    let mut missing = instance.clone();
    missing.parallel_config = None;
    assert_eq!(
        TopologyResolver::original_dp_ranks(&missing),
        Err("instance DP size is unavailable".to_string())
    );
}

#[test]
fn topology_resolver_pod_ranks_expansion_and_recycle() {
    let instance = four_pod_instance();
    let pod_ranks = TopologyResolver::pod_dp_ranks(&instance).expect("pod ranks");
    assert_eq!(pod_ranks["10.0.1.0"], BTreeSet::from([0, 1]));
    assert_eq!(pod_ranks["10.0.1.3"], BTreeSet::from([6, 7]));

    let expanded = TopologyResolver::expand_problem_pod_ranks(&instance, &BTreeSet::from([1]))
        .expect("expand");
    assert_eq!(expanded, BTreeSet::from([0, 1]));
    assert_eq!(
        TopologyResolver::expand_problem_pod_ranks(&instance, &BTreeSet::new()).unwrap(),
        BTreeSet::new()
    );

    let original = BTreeSet::from([0, 1, 2, 3]);
    assert_eq!(
        TopologyResolver::elastic_pod_cut_target_dp(&original, &BTreeSet::from([0, 1])),
        Some(2)
    );
    assert_eq!(
        TopologyResolver::elastic_pod_cut_target_dp(&original, &original),
        None
    );
    assert_eq!(
        TopologyResolver::elastic_pod_cut_target_dp(&original, &BTreeSet::from([5])),
        None
    );
    assert_eq!(
        TopologyResolver::elastic_pod_cut_target_dp(&original, &BTreeSet::new()),
        None
    );

    let recyclable =
        TopologyResolver::recyclable_pods(&instance, &BTreeSet::from([0, 1, 4, 5])).unwrap();
    assert_eq!(recyclable, vec!["10.0.1.0", "10.0.1.2"]);
    assert!(TopologyResolver::can_stop_all_problem_pods(
        &instance,
        &BTreeSet::from([0, 1, 2, 3])
    ));
    assert!(!TopologyResolver::can_stop_all_problem_pods(
        &instance,
        &BTreeSet::from([0])
    ));
    assert!(!TopologyResolver::can_stop_all_problem_pods(
        &instance,
        &BTreeSet::new()
    ));
}

#[test]
fn fault_normalizer_software_and_hardware_ranks() {
    let dead = FaultNormalizer::software_dp_ranks(&[
        FaultInfo {
            engine_id: Some(2),
            engine_status: Some(1),
            ..FaultInfo::default()
        },
        FaultInfo {
            engine_id: Some(3),
            engine_status: Some(2),
            ..FaultInfo::default()
        },
        FaultInfo {
            engine_id: None,
            engine_status: Some(1),
            ..FaultInfo::default()
        },
    ]);
    assert_eq!(dead, BTreeSet::from([2]));

    let instance = four_pod_instance();
    let (ranks, mapped) = FaultNormalizer::hardware_dp_ranks(
        &instance,
        &[(
            "cfg/npu-3".to_string(),
            "10.0.1.1".to_string(),
            FaultInfo {
                npu_name: "npu-3".to_string(),
                ..FaultInfo::default()
            },
        )],
    );
    assert_eq!(ranks, BTreeSet::from([3]));
    assert_eq!(mapped, BTreeSet::from(["cfg/npu-3".to_string()]));

    let (node_wide, mapped) = FaultNormalizer::hardware_dp_ranks(
        &instance,
        &[(
            "cfg/node".to_string(),
            "10.0.1.2".to_string(),
            FaultInfo::default(),
        )],
    );
    assert_eq!(node_wide, BTreeSet::from([4, 5]));
    assert!(mapped.contains("cfg/node"));

    let owned = FaultNormalizer::hardware_fault_affects_instance(
        &instance,
        "10.0.1.0",
        &FaultInfo {
            npu_name: "npu-1".to_string(),
            ..FaultInfo::default()
        },
    );
    assert!(owned);
    let not_owned = FaultNormalizer::hardware_fault_affects_instance(
        &instance,
        "10.0.1.0",
        &FaultInfo {
            npu_name: "npu-5".to_string(),
            ..FaultInfo::default()
        },
    );
    assert!(!not_owned);
    assert!(FaultNormalizer::hardware_fault_affects_instance(
        &instance,
        "10.0.1.0",
        &FaultInfo::default()
    ));
}

// ---------------------------------------------------------------------------
// runtime store
// ---------------------------------------------------------------------------

#[test]
fn runtime_to_dict_derives_alive_ranks_and_can_serve() {
    let runtime = FtRuntime {
        instance_id: 5,
        phase: FtPhase::ScaledDownRunning,
        original_dp_ranks: vec![0, 1, 2],
        dead_committed: vec![1],
        pending_removed_ranks: vec![2],
        serving_published: true,
        ..FtRuntime::new(5)
    };
    let value = runtime.to_dict();
    assert_eq!(value["alive_dp_ranks"], json!([0]));
    assert_eq!(value["can_serve"], json!(true));
    assert_eq!(value["phase"], json!("SCALED_DOWN_RUNNING"));
    let withdrawn = FtRuntime {
        phase: FtPhase::ScalingDown,
        ..runtime.clone()
    };
    assert_eq!(withdrawn.to_dict()["can_serve"], json!(false));
    let unpublished = FtRuntime {
        serving_published: false,
        ..runtime
    };
    assert_eq!(unpublished.to_dict()["can_serve"], json!(false));
}

#[test]
fn runtime_store_transition_persists_only_durable_changes() {
    let mut store = FtRuntimeStore::new();
    let counter = Rc::new(Cell::new(0usize));
    let callback_counter = Rc::clone(&counter);
    store.set_persist_callback(Some(Box::new(move || {
        callback_counter.set(callback_counter.get() + 1);
        true
    })));
    store.transition(
        3,
        FtRuntimePatch {
            phase: Some(FtPhase::Deciding),
            ..FtRuntimePatch::default()
        },
    );
    assert_eq!(counter.get(), 1);
    // Non-durable field: no persist.
    let statuses = BTreeMap::from([(0, FtEntryStatus::new("healthy"))]);
    store.transition(
        3,
        FtRuntimePatch {
            engine_statuses: Some(statuses),
            ..FtRuntimePatch::default()
        },
    );
    assert_eq!(counter.get(), 1);
    // Same durable value again: no persist.
    store.transition(
        3,
        FtRuntimePatch {
            phase: Some(FtPhase::Deciding),
            ..FtRuntimePatch::default()
        },
    );
    assert_eq!(counter.get(), 1);
}

#[test]
fn runtime_store_restore_committed_and_interrupted_rows() {
    let mut source = FtRuntimeStore::new();
    source.put(FtRuntime {
        instance_id: 1,
        phase: FtPhase::ScaledDownRunning,
        original_dp_ranks: vec![0, 1, 2, 3],
        dead_committed: vec![2],
        dp_master_rank: Some(0),
        dp_master_ip: Some("10.0.0.1".to_string()),
        ..FtRuntime::new(1)
    });
    source.put(FtRuntime {
        instance_id: 2,
        phase: FtPhase::ScalingDown,
        original_dp_ranks: vec![0, 1],
        fallback_strategy: "EngineRelaunchStrategy".to_string(),
        ..FtRuntime::new(2)
    });
    source.put(FtRuntime {
        instance_id: 3,
        phase: FtPhase::PostScaleCleanup,
        original_dp_ranks: vec![0],
        dead_committed: vec![0],
        ..FtRuntime::new(3)
    });
    source.put(FtRuntime {
        instance_id: 4,
        phase: FtPhase::Normal,
        ..FtRuntime::new(4)
    });

    let data = source.persistent_data();
    assert!(
        !data.contains_key("4"),
        "NORMAL without dead ranks is not persisted"
    );
    let mut restored = FtRuntimeStore::new();
    let interrupted = restored.restore_persistent_data(&json!(data));

    let first = restored.snapshot(1).expect("row 1");
    assert_eq!(first.phase, FtPhase::ScaledDownRunning);
    assert_eq!(first.dead_committed, vec![2]);
    assert_eq!(first.dp_master_rank, Some(0));
    assert!(!first.serving_published);

    let second = restored.snapshot(2).expect("row 2");
    assert_eq!(second.phase, FtPhase::Reconfiguring);
    assert_eq!(
        second.last_error.as_deref(),
        Some("controller restarted during DP scale-down; original fallback required")
    );
    assert_eq!(
        interrupted.get(&2).map(String::as_str),
        Some("EngineRelaunchStrategy")
    );

    let third = restored.snapshot(3).expect("row 3");
    assert_eq!(third.phase, FtPhase::ScaledDownRunning);
    assert!(!interrupted.contains_key(&3));

    let bad = json!({
        "5": {"instance_id": 5, "phase": "SCALING_DOWN", "original_dp_ranks": [-1]},
        "6": {"instance_id": 6, "phase": "NOT_A_PHASE"},
    });
    let mut skipped = FtRuntimeStore::new();
    assert!(skipped.restore_persistent_data(&bad).is_empty());
    assert!(skipped.snapshot(5).is_none());
    assert!(skipped.snapshot(6).is_none());
}

#[test]
fn runtime_store_serving_publication_and_partial_loss_policy() {
    let mut store = FtRuntimeStore::new();
    store.transition(
        7,
        FtRuntimePatch {
            phase: Some(FtPhase::WarmingUp),
            serving_published: Some(false),
            last_error: Some(Some(
                "ServingOverlay publication pending; keep this".to_string(),
            )),
            ..FtRuntimePatch::default()
        },
    );
    store.mark_serving_published(&BTreeSet::from([7]));
    let runtime = store.snapshot(7).expect("row");
    assert!(runtime.serving_published);
    assert_eq!(runtime.last_error.as_deref(), Some("keep this"));

    let mut deciding = FtRuntimeStore::new();
    deciding.transition(
        8,
        FtRuntimePatch {
            phase: Some(FtPhase::Deciding),
            serving_published: Some(false),
            ..FtRuntimePatch::default()
        },
    );
    deciding.mark_serving_published(&BTreeSet::from([8]));
    assert!(!deciding.snapshot(8).expect("row").serving_published);

    let policy = PartialLossPolicy::for_instance(&deciding, 8);
    assert!(policy.protect_transaction);
    assert!(policy.suppress_legacy_shutdown);

    let mut scaled = FtRuntimeStore::new();
    scaled.put(FtRuntime {
        instance_id: 9,
        phase: FtPhase::ScaledDownRunning,
        dead_committed: vec![1, 2],
        ..FtRuntime::new(9)
    });
    let policy = PartialLossPolicy::for_instance(&scaled, 9);
    assert!(!policy.protect_transaction);
    assert_eq!(policy.ignored_dead_ranks, BTreeSet::from([1, 2]));
    assert!(policy.suppress_legacy_shutdown);
    assert_eq!(committed_dp_ranks(&scaled, 9), BTreeSet::from([1, 2]));

    scaled.prepare_after_engine_relaunch(9);
    assert_eq!(
        scaled.snapshot(9).expect("row").phase,
        FtPhase::ScaledDownRunning
    );

    let mut waiting = FtRuntimeStore::new();
    waiting.put(FtRuntime {
        instance_id: 10,
        phase: FtPhase::WaitingEngineFault,
        engine_statuses: BTreeMap::from([(0, FtEntryStatus::new("healthy"))]),
        ..FtRuntime::new(10)
    });
    let resumed = waiting.resume_after_fault_clear(10).expect("resumed");
    assert_eq!(resumed.phase, FtPhase::Normal);
    assert!(resumed.engine_statuses.is_empty());
    assert!(!resumed.serving_published);
    assert!(waiting.resume_after_fault_clear(10).is_none());

    waiting.mark_instance_reconfiguration_dispatched(10);
    let row = waiting.snapshot(10).expect("row");
    assert_eq!(row.phase, FtPhase::Reconfiguring);
    assert!(row.reconfiguration_dispatched);
    assert!(row.original_dp_ranks.is_empty());
}

// ---------------------------------------------------------------------------
// classifications / gate / lease
// ---------------------------------------------------------------------------

fn statuses(pairs: &[(i64, &str, Option<&str>)]) -> BTreeMap<i64, FtEntryStatus> {
    let mut map = BTreeMap::new();
    for (rank, status, ft_state) in pairs {
        let mut entry = FtEntryStatus::new(status);
        entry.ft_state = ft_state.map(str::to_string);
        map.insert(*rank, entry);
    }
    map
}

#[test]
fn apply_readiness_and_scale_down_outcome_classifiers() {
    assert_eq!(
        apply_readiness(&statuses(&[(0, "unhealthy", None)])).0,
        ScaleOutcome::Ready
    );
    assert_eq!(
        apply_readiness(&statuses(&[(0, "healthy", None)])).0,
        ScaleOutcome::Waiting
    );
    assert_eq!(
        apply_readiness(&statuses(&[
            (0, "unhealthy", None),
            (1, "unhealthy", Some("recovering"))
        ]))
        .0,
        ScaleOutcome::Waiting
    );
    let (outcome, failed) = apply_readiness(&statuses(&[(0, "dead", None)]));
    assert_eq!(outcome, ScaleOutcome::Failed);
    assert_eq!(failed.expect("failed entry").status, "dead");
    let (outcome, failed) = apply_readiness(&BTreeMap::new());
    assert_eq!(outcome, ScaleOutcome::Failed);
    assert_eq!(failed.expect("missing").status, "missing");

    assert_eq!(
        scale_down_outcome(&statuses(&[(0, "healthy", None)]), false).0,
        ScaleOutcome::Succeeded
    );
    assert_eq!(
        scale_down_outcome(&statuses(&[(0, "healthy", Some("recovering"))]), false).0,
        ScaleOutcome::Failed
    );
    assert_eq!(
        scale_down_outcome(&statuses(&[(0, "healthy", Some("recovering"))]), true).0,
        ScaleOutcome::Waiting
    );
    assert_eq!(
        scale_down_outcome(&statuses(&[(0, "unhealthy", None)]), true).0,
        ScaleOutcome::Waiting
    );
}

#[test]
fn status_failure_matches_the_python_text() {
    let mut entry = FtEntryStatus::new("unhealthy");
    entry.ft_state = Some("recovering".to_string());
    assert_eq!(
        status_failure("engine retry failed", Some(&entry)),
        "engine retry failed: status=unhealthy, ft_state=recovering"
    );
    entry.ft_error = Some("boom".to_string());
    assert_eq!(
        status_failure("engine retry failed", Some(&entry)),
        "engine retry failed: boom"
    );
    assert_eq!(status_failure("plain", None), "plain");
}

#[test]
fn scale_down_gate_reports_reasons_in_python_order() {
    let instance = two_rank_instance();
    let config = FaultToleranceConfig {
        enable_dp_scale_down: true,
        ..FaultToleranceConfig::default()
    };
    let gate = scale_down_gate(&config, &instance);
    assert!(gate.allowed);
    assert!(gate.reason_codes.is_empty());

    let disabled = FaultToleranceConfig {
        enable_dp_scale_down: false,
        ..FaultToleranceConfig::default()
    };
    assert_eq!(
        scale_down_gate(&disabled, &instance).reason_codes,
        vec!["FEATURE_DISABLED".to_string()]
    );

    let mut unsupported = instance.clone();
    unsupported.ft_capability = FtCapabilitySnapshot::default();
    assert_eq!(
        scale_down_gate(&config, &unsupported).reason_codes,
        vec![
            "ENGINE_FT_REQUIRED".to_string(),
            "EXTERNAL_LB_REQUIRED".to_string(),
            "ENGINE_SCALE_DOWN_UNSUPPORTED".to_string(),
            "EPLB_REQUIRED".to_string(),
            "EXPERT_REDUNDANCY_REQUIRED".to_string(),
        ]
    );
}

#[test]
fn guard_lease_formula_and_node_manager_range() {
    let config = scale_down_config();
    assert_eq!(guard_lease_sec(&config), 2.0 * 30.0 + 4.0 * 11.0 + 5.0);
    assert!(validate_guard_lease(300.0).is_ok());
    assert_eq!(
        validate_guard_lease(300.1),
        Err("guard lease_sec must be in range (0, 300]".to_string())
    );
    assert!(validate_guard_lease(0.0).is_err());

    let long = FaultToleranceConfig {
        enable_dp_scale_down: true,
        dp_scale_down_config: DpScaleDownConfig {
            request_timeout_sec: 60.0,
            poll_interval_sec: 60.0,
            execution_deadline_sec: 600.0,
        },
        ..FaultToleranceConfig::default()
    };
    assert_eq!(guard_lease_sec(&long), 1500.0);
    assert!(validate_guard_lease(guard_lease_sec(&long)).is_err());
}

// ---------------------------------------------------------------------------
// NodeManager groups
// ---------------------------------------------------------------------------

#[test]
fn node_manager_groups_cover_local_and_survivor_ranks() {
    let instance = two_rank_instance();
    let groups = build_node_manager_groups(&instance, &BTreeSet::from([1])).expect("groups");
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].local_endpoint_ids, vec![0]);
    assert_eq!(groups[0].survivor_endpoint_ids, vec![0]);
    assert_eq!(groups[1].local_endpoint_ids, vec![1]);
    assert!(groups[1].survivor_endpoint_ids.is_empty());

    let mut duplicate = instance.clone();
    duplicate.node_managers.push(manager("10.0.0.1"));
    assert_eq!(
        build_node_manager_groups(&duplicate, &BTreeSet::new()),
        Err("instance contains duplicate NodeManager addresses".to_string())
    );

    let mut no_managers = instance.clone();
    no_managers.node_managers.clear();
    assert_eq!(
        build_node_manager_groups(&no_managers, &BTreeSet::new()),
        Err("instance has no NodeManager topology".to_string())
    );

    let mut missing_manager = instance.clone();
    missing_manager.node_managers.pop();
    assert_eq!(
        build_node_manager_groups(&missing_manager, &BTreeSet::new()),
        Err("no NodeManager found for endpoint rank 1 at 10.0.0.2".to_string())
    );

    let mut empty_manager = instance.clone();
    empty_manager.node_managers.push(manager("10.0.0.9"));
    assert_eq!(
        build_node_manager_groups(&empty_manager, &BTreeSet::new()),
        Err("NodeManager topology has no local endpoints: ['10.0.0.9']".to_string())
    );
}

// ---------------------------------------------------------------------------
// transaction
// ---------------------------------------------------------------------------

#[test]
fn transaction_commits_after_guard_status_apply_finalize() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport::with_queries(&[("unhealthy", None), ("healthy", None)]);
    transport.enforce_guard_lease = true;
    let mut serving = ScriptedServing::default();

    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );

    let TxOutcome::Succeeded(success) = outcome else {
        panic!("expected success, got {outcome:?}");
    };
    assert_eq!(success.removed_dp_ranks, vec![1]);
    assert_eq!(success.surviving_dp_ranks, vec![0]);
    assert_eq!(success.new_master_rank, 0);
    assert!(success.serving_published);
    assert!(!success.scale_up_requested);
    assert_eq!(
        transport.guard_calls.len(),
        2,
        "guard reaches every NodeManager"
    );
    assert_eq!(
        transport.guard_calls[0].1,
        guard_lease_sec(&config),
        "guard uses the Python lease formula"
    );
    assert_eq!(transport.apply_calls.len(), 1);
    let (endpoints, instruction, params) = &transport.apply_calls[0];
    assert_eq!(endpoints, &vec![0]);
    assert_eq!(instruction, "scale_down");
    assert_eq!(params.removed_dp_ranks, vec![1]);
    assert_eq!(params.dp_master_rank, 0);
    assert_eq!(params.dp_master_ip, "10.0.0.1");
    assert_eq!(transport.query_calls, 2, "apply-readiness + outcome poll");
    assert_eq!(
        transport.finalize_calls,
        vec![(vec![], true, Some(0)), (vec![1], true, Some(0))]
    );
    assert_eq!(serving.withdrew, 1);
    assert_eq!(serving.published, 1);

    let runtime = store.snapshot(7).expect("runtime");
    assert_eq!(runtime.phase, FtPhase::ScaledDownRunning);
    assert_eq!(runtime.dead_committed, vec![1]);
    assert!(runtime.pending_removed_ranks.is_empty());
    assert!(runtime.serving_published);
    assert_eq!(runtime.last_error, None);
}

#[test]
fn transaction_waits_for_apply_ready_then_commits() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport::with_queries(&[
        ("healthy", None),
        ("unhealthy", None),
        ("healthy", None),
    ]);
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert!(matches!(outcome, TxOutcome::Succeeded(_)));
    assert_eq!(transport.query_calls, 3);
    assert_eq!(transport.guard_calls.len(), 2);
}

#[test]
fn transaction_gate_rejection_does_not_touch_node_managers() {
    let instance = two_rank_instance();
    let config = FaultToleranceConfig {
        enable_dp_scale_down: false,
        ..FaultToleranceConfig::default()
    };
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport::default();
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(
        outcome,
        TxOutcome::Failed("scale-down gate rejected: FEATURE_DISABLED".to_string())
    );
    assert!(transport.guard_calls.is_empty());
    assert_eq!(
        store.snapshot(7).expect("runtime").phase,
        FtPhase::Reconfiguring
    );
}

#[test]
fn transaction_duplicate_round_is_idempotent() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        instance_id: 7,
        phase: FtPhase::ScaledDownRunning,
        original_dp_ranks: vec![0, 1],
        dead_committed: vec![1],
        ..FtRuntime::new(7)
    });
    let mut transport = ScriptedTransport::default();
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(outcome, TxOutcome::DuplicateAlreadyCommitted);
    assert!(transport.guard_calls.is_empty());
    assert_eq!(store.snapshot(7).expect("runtime").dead_committed, vec![1]);

    let mut other = FtRuntimeStore::new();
    other.put(FtRuntime {
        instance_id: 7,
        phase: FtPhase::Normal,
        dead_committed: vec![1],
        ..FtRuntime::new(7)
    });
    let mut transport = ScriptedTransport::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut other,
        &mut transport,
        &mut serving,
    );
    assert_eq!(
        outcome,
        TxOutcome::Failed(
            "duplicate scale-down fault arrived outside scaled-down running state".to_string()
        )
    );
}

#[test]
fn transaction_rejects_invalid_candidates_before_guard() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport::default();
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[5]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(
        outcome,
        TxOutcome::Failed("fault context contains invalid DP ranks: [5]".to_string())
    );
    assert!(transport.guard_calls.is_empty());
}

#[test]
fn transaction_guard_failure_aborts_and_reconfigures() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport {
        guard_error: Some("guard refused".to_string()),
        ..ScriptedTransport::default()
    };
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(
        outcome,
        TxOutcome::Failed("failed to guard NodeManager FT transaction: guard refused".to_string())
    );
    assert!(transport
        .finalize_calls
        .iter()
        .all(|(_, commit, _)| !commit));
    assert_eq!(
        store.snapshot(7).expect("runtime").phase,
        FtPhase::Reconfiguring
    );
}

#[test]
fn transaction_rejects_lease_above_the_node_manager_limit() {
    let instance = two_rank_instance();
    let config = FaultToleranceConfig {
        enable_dp_scale_down: true,
        dp_scale_down_config: DpScaleDownConfig {
            request_timeout_sec: 60.0,
            poll_interval_sec: 60.0,
            execution_deadline_sec: 600.0,
        },
        ..FaultToleranceConfig::default()
    };
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport {
        enforce_guard_lease: true,
        ..ScriptedTransport::default()
    };
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(
        outcome,
        TxOutcome::Failed(
            "failed to guard NodeManager FT transaction: guard lease_sec must be in range (0, 300]"
                .to_string()
        )
    );
}

#[test]
fn transaction_status_set_mismatch_fails_before_apply() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport {
        query_extra: Some(99),
        ..ScriptedTransport::default()
    };
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(
        outcome,
        TxOutcome::Failed(
            "pre-scale-down status query failed: NodeManager FT status set mismatch: expected=[0], actual=[0, 99]"
                .to_string()
        )
    );
    assert!(transport.apply_calls.is_empty());
    assert!(transport
        .finalize_calls
        .iter()
        .all(|(_, commit, _)| !commit));
}

#[test]
fn transaction_apply_failure_aborts_after_guard() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport {
        queries: VecDeque::from([("unhealthy".to_string(), None)]),
        apply_error: Some("apply refused".to_string()),
        ..ScriptedTransport::default()
    };
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(outcome, TxOutcome::Failed("apply refused".to_string()));
    assert_eq!(transport.apply_calls.len(), 1);
    assert_eq!(transport.finalize_calls.len(), 2);
    assert!(transport
        .finalize_calls
        .iter()
        .all(|(_, commit, _)| !commit));
}

#[test]
fn transaction_commit_failure_reports_and_aborts() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport {
        commit_error: Some("commit refused".to_string()),
        ..ScriptedTransport::with_queries(&[("unhealthy", None), ("healthy", None)])
    };
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(
        outcome,
        TxOutcome::Failed(
            "failed to commit NodeManager FT transaction: commit refused".to_string()
        )
    );
    assert_eq!(transport.finalize_calls.len(), 4);
    assert!(transport.finalize_calls[..2]
        .iter()
        .all(|(_, commit, _)| *commit));
    assert!(transport.finalize_calls[2..]
        .iter()
        .all(|(_, commit, _)| !commit));
}

#[test]
fn transaction_deadline_exceeded_waits_for_the_python_budget() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport {
        queries: VecDeque::from(vec![("healthy".to_string(), None); 64]),
        ..ScriptedTransport::default()
    };
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &context(&[1]),
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    assert_eq!(
        outcome,
        TxOutcome::Failed(
            "surviving engine did not become apply-ready before deadline".to_string()
        )
    );
    assert_eq!(
        transport.query_calls, 30,
        "execution_deadline_sec / poll_interval_sec"
    );
    assert!(transport.apply_calls.is_empty());
}

#[test]
fn user_recovery_reports_the_batch_two_scale_up_hook() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport::with_queries(&[("unhealthy", None), ("healthy", None)]);
    let mut serving = ScriptedServing::default();
    let outcome = run_transaction(
        &instance,
        &{
            let mut context = context(&[1]);
            context.source = "user".to_string();
            context
        },
        &config,
        &mut store,
        &mut transport,
        &mut serving,
    );
    let TxOutcome::Succeeded(success) = outcome else {
        panic!("expected success, got {outcome:?}");
    };
    assert!(success.scale_up_requested);
    assert_eq!(success.recyclable_pods, vec!["10.0.0.2"]);
    assert_eq!(serving.recycled, vec!["10.0.0.2"]);
    let runtime = store.snapshot(7).expect("runtime");
    assert_eq!(runtime.phase, FtPhase::ScaledDownRunning);
    assert!(runtime.dead_committed.is_empty());
}

#[test]
fn strategy_wrapper_updates_the_lifecycle() {
    let instance = two_rank_instance();
    let config = scale_down_config();
    let mut store = FtRuntimeStore::new();
    let mut transport = ScriptedTransport::with_queries(&[("unhealthy", None), ("healthy", None)]);
    let mut serving = ScriptedServing::default();
    let stop = AtomicBool::new(false);
    let mut clock = ManualClock::default();
    let mut transaction = DpScaleDownTransaction {
        store: &mut store,
        stop_requested: &stop,
    };
    let mut strategy = DpScaleDownStrategy::new();
    let outcome = strategy.execute(
        &mut transaction,
        &instance,
        &context(&[1]),
        &config,
        &mut transport,
        &mut serving,
        &mut clock,
    );
    assert!(matches!(outcome, TxOutcome::Succeeded(_)));
    assert!(strategy.lifecycle().is_finished());
    assert!(!strategy.lifecycle().is_failed());
}
