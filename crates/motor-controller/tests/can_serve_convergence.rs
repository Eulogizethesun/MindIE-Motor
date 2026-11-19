// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p10 acceptance: `can_serve` convergence and the recovery planner.
//!
//! Expected behaviour comes from
//! `motor/controller/fault_tolerance/dp_scale_down.py` (`FtRuntime.can_serve`),
//! `.../serving_overlay.py` and `.../recovery_planner.py` at the
//! `python-reference` tag.

use std::collections::BTreeMap;

use motor_config::controller::{ControllerConfig, FaultToleranceConfig};
use motor_controller::event_pusher::InstanceRefreshSender;
use motor_controller::fault_types::FaultLevel;
use motor_controller::policy::ft_runtime::{FtPhase, FtRuntime, FtRuntimeStore, ScaleDownContext};
use motor_controller::policy::{
    build_recovery_plan, converge, evaluate, ConvergenceAction, RecoverySource, ServingOverlay,
    StrategyKind,
};
use motor_types::messages::EventType;
use motor_types::resources::{Endpoint, Instance};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn endpoint(id: i64, ip: &str) -> Endpoint {
    Endpoint {
        id,
        ip: ip.to_string(),
        business_port: "8000".to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: Default::default(),
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: Default::default(),
        headless: false,
        engine_rank: None,
    }
}

fn instance_with(pods: &[(&str, &[i64])]) -> Instance {
    let mut endpoints: BTreeMap<String, BTreeMap<i64, Endpoint>> = BTreeMap::new();
    for (pod_ip, ranks) in pods {
        let mut pod = BTreeMap::new();
        for rank in *ranks {
            pod.insert(*rank, endpoint(*rank, pod_ip));
        }
        endpoints.insert((*pod_ip).to_string(), pod);
    }
    Instance {
        job_name: "decode-0".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id: 7,
        role: "decode".to_string(),
        status: Default::default(),
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints,
        gathered_workload: Default::default(),
    }
}

fn two_rank_instance() -> Instance {
    instance_with(&[("192.0.2.1", &[0]), ("192.0.2.2", &[1])])
}

fn warming_instance() -> Instance {
    instance_with(&[("10.0.0.2", &[0, 1]), ("10.0.0.3", &[2, 3])])
}

fn endpoint_ids(instance: &Instance) -> Vec<i64> {
    let mut ids: Vec<i64> = instance
        .all_endpoints(true)
        .iter()
        .map(|endpoint| endpoint.id)
        .collect();
    ids.sort_unstable();
    ids
}

#[derive(Default)]
struct RecordingSender {
    events: Vec<(EventType, Vec<Instance>)>,
    fail: bool,
}

impl InstanceRefreshSender for RecordingSender {
    fn send(&mut self, event: EventType, instances: &[Instance]) -> Result<(), String> {
        if self.fail {
            return Err("coordinator unavailable".to_string());
        }
        self.events.push((event, instances.to_vec()));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// can_serve predicate and convergence
// ---------------------------------------------------------------------------

#[test]
fn instance_without_runtime_row_can_serve() {
    let store = FtRuntimeStore::new();
    let state = evaluate(7, store.snapshot(7));
    assert!(state.can_serve);
    assert_eq!(state.phase, None);
}

#[test]
fn normal_instance_reports_alive_ranks() {
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        original_dp_ranks: vec![0, 1, 2],
        dead_committed: vec![1],
        pending_removed_ranks: vec![2],
        ..FtRuntime::new(7)
    });
    let state = evaluate(7, store.snapshot(7));
    assert!(state.can_serve);
    assert_eq!(state.serving_dp_ranks, vec![0]);
}

#[test]
fn scaled_down_unpublished_converges_with_add_and_marks_published() {
    let instance = two_rank_instance();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::ScaledDownRunning,
        original_dp_ranks: vec![0, 1],
        dead_committed: vec![1],
        serving_published: false,
        ..FtRuntime::new(7)
    });
    let mut sender = RecordingSender::default();

    let result = converge(
        &ServingOverlay::new(),
        &mut store,
        &instance,
        &[],
        &mut sender,
    );

    assert_eq!(result.action, ConvergenceAction::PublishedAdd);
    assert!(result.converged());
    assert_eq!(result.state.serving_dp_ranks, vec![0]);
    let (event, instances) = &sender.events[0];
    assert_eq!(*event, EventType::Add);
    assert_eq!(endpoint_ids(&instances[0]), vec![0]);
    let runtime = store.snapshot(7).expect("runtime row");
    assert!(runtime.serving_published);
    assert_eq!(runtime.phase, FtPhase::ScaledDownRunning);
}

#[test]
fn warming_up_converges_with_full_roster_set_and_returns_normal() {
    let instance = warming_instance();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::WarmingUp,
        original_dp_ranks: vec![0, 1, 2, 3],
        serving_dp_ranks: vec![0, 1],
        serving_published: false,
        ..FtRuntime::new(7)
    });
    let mut sender = RecordingSender::default();

    let result = converge(
        &ServingOverlay::new(),
        &mut store,
        &instance,
        &[],
        &mut sender,
    );

    assert_eq!(result.action, ConvergenceAction::PublishedSet);
    assert!(result.converged());
    let (event, instances) = &sender.events[0];
    assert_eq!(*event, EventType::Set);
    assert_eq!(endpoint_ids(&instances[0]), vec![0, 1, 2, 3]);
    let runtime = store.snapshot(7).expect("runtime row");
    assert_eq!(runtime.phase, FtPhase::Normal);
    assert!(runtime.serving_published);
    assert!(runtime.serving_dp_ranks.is_empty());
    assert_eq!(runtime.dead_committed, Vec::<i64>::new());
}

#[test]
fn transient_phase_stays_withdrawn_without_publication() {
    let instance = two_rank_instance();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::Deciding,
        serving_published: false,
        ..FtRuntime::new(7)
    });
    let mut sender = RecordingSender::default();

    let result = converge(
        &ServingOverlay::new(),
        &mut store,
        &instance,
        &[],
        &mut sender,
    );

    assert_eq!(result.action, ConvergenceAction::None);
    assert!(!result.converged());
    assert!(sender.events.is_empty());
    assert_eq!(result.state.phase, Some(FtPhase::Deciding));
}

#[test]
fn publication_failure_keeps_can_serve_false() {
    let instance = two_rank_instance();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::Normal,
        serving_published: false,
        ..FtRuntime::new(7)
    });
    let mut sender = RecordingSender {
        fail: true,
        ..RecordingSender::default()
    };

    let result = converge(
        &ServingOverlay::new(),
        &mut store,
        &instance,
        &[],
        &mut sender,
    );

    assert_eq!(result.action, ConvergenceAction::None);
    assert!(!result.converged());
    assert_eq!(result.error.as_deref(), Some("coordinator unavailable"));
    let runtime = store.snapshot(7).expect("runtime row");
    assert!(!runtime.serving_published);
    assert_eq!(runtime.phase, FtPhase::Normal);
}

#[test]
fn already_published_instance_is_a_noop() {
    let instance = two_rank_instance();
    let mut store = FtRuntimeStore::new();
    store.put(FtRuntime {
        phase: FtPhase::ScaledDownRunning,
        dead_committed: vec![1],
        serving_published: true,
        ..FtRuntime::new(7)
    });
    let mut sender = RecordingSender::default();

    let result = converge(
        &ServingOverlay::new(),
        &mut store,
        &instance,
        &[],
        &mut sender,
    );

    assert_eq!(result.action, ConvergenceAction::None);
    assert!(result.converged());
    assert!(sender.events.is_empty());
}

// ---------------------------------------------------------------------------
// recovery planner
// ---------------------------------------------------------------------------

fn config(enable_dp_scale_down: bool) -> ControllerConfig {
    ControllerConfig {
        fault_tolerance_config: FaultToleranceConfig {
            enable_dp_scale_down,
            ..FaultToleranceConfig::default()
        },
        ..ControllerConfig::default()
    }
}

fn planner_config() -> ControllerConfig {
    config(true)
}

#[test]
fn planner_prefers_soft_engine_relaunch_when_all_dp_removed() {
    let context = ScaleDownContext {
        source: "software".to_string(),
        engine_fault_observed: true,
        all_dp_removed: true,
        ..ScaleDownContext::default()
    };

    let plan = build_recovery_plan(
        &planner_config(),
        &context,
        Some(StrategyKind::EngineRelaunch),
        FaultLevel::L4,
        0x00F1FEF3,
    )
    .expect("valid source");

    assert_eq!(plan.source, RecoverySource::Software);
    assert_eq!(plan.strategy, Some(StrategyKind::EngineRelaunch));
    assert_eq!(plan.fallback, StrategyKind::InstanceReconfiguration);
    assert_eq!(plan.evidence, context);
}

#[test]
fn planner_uses_dp_scale_down_after_complete_collection() {
    let context = ScaleDownContext {
        source: "software".to_string(),
        collection_complete: true,
        pending_removed_ranks: vec![3],
        engine_fault_observed: true,
        ..ScaleDownContext::default()
    };

    let plan = build_recovery_plan(
        &planner_config(),
        &context,
        Some(StrategyKind::DpScaleDown),
        FaultLevel::L4,
        0,
    )
    .expect("valid source");

    assert_eq!(plan.strategy, Some(StrategyKind::DpScaleDown));
    assert_eq!(
        plan.context.fallback_strategy,
        StrategyKind::InstanceReconfiguration.as_str()
    );
    assert_eq!(plan.evidence, context, "evidence must stay immutable");
}

#[test]
fn planner_falls_back_when_collection_timed_out() {
    let context = ScaleDownContext {
        source: "software".to_string(),
        all_dp_unhealthy: true,
        collection_timed_out: true,
        ..ScaleDownContext::default()
    };

    let plan = build_recovery_plan(&planner_config(), &context, None, FaultLevel::L4, 0)
        .expect("valid source");

    assert_eq!(plan.strategy, Some(StrategyKind::InstanceReconfiguration));
}

#[test]
fn planner_returns_noop_for_l2_without_evidence() {
    let context = ScaleDownContext::default();
    let plan = build_recovery_plan(&planner_config(), &context, None, FaultLevel::L2, 0)
        .expect("valid source");
    assert_eq!(plan.strategy, None);
}

#[test]
fn planner_keeps_generated_strategy_for_ineligible_instance_without_evidence() {
    let context = ScaleDownContext {
        engine_recovery_eligible: false,
        ..ScaleDownContext::default()
    };
    let plan = build_recovery_plan(
        &planner_config(),
        &context,
        Some(StrategyKind::NmSuicide),
        FaultLevel::L2,
        0,
    )
    .expect("valid source");
    assert_eq!(plan.strategy, Some(StrategyKind::NmSuicide));
}

#[test]
fn planner_hardware_wait_timeout_falls_back() {
    let context = ScaleDownContext {
        source: "hardware".to_string(),
        hardware_fault_observed: true,
        hardware_wait_timed_out: true,
        collection_complete: false,
        ..ScaleDownContext::default()
    };
    let plan = build_recovery_plan(&planner_config(), &context, None, FaultLevel::L4, 0)
        .expect("valid source");
    assert_eq!(plan.strategy, Some(StrategyKind::InstanceReconfiguration));
}

#[test]
fn planner_hardware_without_engine_snapshot_is_noop() {
    let context = ScaleDownContext {
        source: "hardware".to_string(),
        hardware_fault_observed: true,
        hardware_affected_ranks: vec![0],
        hardware_ft_observed: false,
        collection_complete: false,
        ..ScaleDownContext::default()
    };
    let plan = build_recovery_plan(&planner_config(), &context, None, FaultLevel::L4, 0)
        .expect("valid source");
    assert_eq!(plan.strategy, None);
}

#[test]
fn planner_incomplete_hardware_mapping_uses_fallback() {
    let context = ScaleDownContext {
        source: "hardware".to_string(),
        hardware_fault_observed: true,
        hardware_mapping_complete: false,
        hardware_affected_ranks: Vec::new(),
        collection_complete: false,
        ..ScaleDownContext::default()
    };
    let plan = build_recovery_plan(&planner_config(), &context, None, FaultLevel::L4, 0)
        .expect("valid source");
    assert_eq!(plan.strategy, Some(StrategyKind::InstanceReconfiguration));
}

#[test]
fn planner_already_removed_keys_without_evidence_is_noop() {
    let context = ScaleDownContext {
        already_removed_fault_keys: vec!["a".to_string()],
        ..ScaleDownContext::default()
    };
    let plan = build_recovery_plan(
        &planner_config(),
        &context,
        Some(StrategyKind::DpScaleDown),
        FaultLevel::L4,
        0,
    )
    .expect("valid source");
    assert_eq!(plan.strategy, None);
}

#[test]
fn planner_rejects_unknown_evidence_source() {
    let context = ScaleDownContext {
        source: "mystery".to_string(),
        ..ScaleDownContext::default()
    };
    let error = build_recovery_plan(&config(false), &context, None, FaultLevel::L4, 0)
        .expect_err("unknown source must fail");
    assert!(error.contains("mystery"), "unexpected error: {error}");
}
