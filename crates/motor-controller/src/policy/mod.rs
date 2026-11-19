// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Controller policy layer (p10).
//!
//! * [`strategy`] — the eight-strategy fault-level table and strategy lifecycle.
//! * [`ft_runtime`] — DP scale-down runtime state, durable restore, topology
//!   and evidence normalization.
//! * [`dp_scale_down`] — the `guard -> status -> apply -> finalize`
//!   transaction over NodeManager fault-tolerance endpoints.
//! * [`serving_overlay`] — Coordinator projection of the authoritative topology.
//! * [`can_serve`] — `can_serve` convergence and publication retry.
//! * [`recovery_planner`] — per-round recovery path selection.
//! * [`pod_lifecycle`] — retired-Pod stop through the NodeManager contract.

pub mod can_serve;
pub mod dp_scale_down;
pub mod ft_runtime;
pub mod pod_lifecycle;
pub mod recovery_planner;
pub mod serving_overlay;
pub mod strategy;

pub use can_serve::{converge, evaluate, CanServeState, ConvergenceAction, ConvergenceOutcome};
pub use dp_scale_down::{
    apply_readiness, build_node_manager_groups, guard_lease_sec, scale_down_gate,
    scale_down_outcome, status_failure, validate_guard_lease, DpScaleDownStrategy,
    DpScaleDownTransaction, FtNodeManagerTransport, NodeManagerFtGroup, ScaleDownParams,
    ScaleOutcome, ServingTransport, TxClock, TxOutcome, TxSuccess, MAX_GUARD_LEASE_SEC,
};
pub use ft_runtime::{
    committed_dp_ranks, FaultNormalizer, FtEntryStatus, FtPhase, FtRuntime, FtRuntimePatch,
    FtRuntimeStore, GateSnapshot, PartialLossPolicy, ScaleDownContext, TopologyResolver,
};
pub use pod_lifecycle::{NodeManagerStopPort, PodLifecycle, PodLifecycleOutcome};
pub use recovery_planner::{build_recovery_plan, RecoveryPlan, RecoverySource};
pub use serving_overlay::ServingOverlay;
pub use strategy::{
    engine_fast_recovery_applicable, select_strategy, strategy_for_level, StrategyKind,
    StrategyLifecycle, StrategySelection,
};
