// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Fault-tolerance strategy table (p10).
//!
//! Mirrors `motor/controller/fault_tolerance/strategy/strategy.py`: the fault
//! level map picks one of the eight strategies from the fault level, fault
//! code, instance role, hardware type and the fault-tolerance switches. The
//! decision is pure; strategy execution lives in [`super::dp_scale_down`] and
//! later p10 batches.
//!
//! `EngineFastRecoveryStrategy` has no entry in the level map: the Python
//! reference exposes [`engine_fast_recovery_applicable`] to the recovery
//! planner instead, and that hook currently always returns `false`.

use std::sync::atomic::{AtomicBool, Ordering};

use motor_config::controller::FaultToleranceConfig;
use motor_types::resources::Instance;

use crate::fault_types::{
    instance_requires_a2_linkdown_l6, is_800i_a2, special_fault_code, FaultLevel,
    A2_PD_ISOLATION_FAULT_CODES,
};

/// Fault codes whose L2 fallback is the engine relaunch strategy.
const ENGINE_FAULT_CODES: [i64; 2] = [
    special_fault_code::ENGINE_DEAD,
    special_fault_code::ENGINE_UNHEALTHY,
];

/// Hardware L2 codes handled by token reinference (Python literal list).
const TOKEN_REINFERENCE_CODES: [i64; 2] = [0x00F1FEF5, 0x08520003];

/// The eight recovery strategies of the Python strategy center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StrategyKind {
    /// Stop selected Prefill instances so a faulty Decode instance recovers.
    ScaleP2D,
    /// Wait for the engine to finish token reinference.
    TokenReinference,
    /// Relaunch engines in place, then restart containers.
    EngineRelaunch,
    /// External transient-DP fast recovery (planner hook only).
    EngineFastRecovery,
    /// Remove dead DP ranks from the surviving engines.
    DpScaleDown,
    /// Whole-instance recovery through the original recovery service.
    InstanceReconfiguration,
    /// Stop every NodeManager of an isolated instance.
    NmSuicide,
}

impl StrategyKind {
    /// Python class name, used by the frozen strategy-matrix fixture.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ScaleP2D => "ScaleP2DStrategy",
            Self::TokenReinference => "TokenReinferenceStrategy",
            Self::EngineRelaunch => "EngineRelaunchStrategy",
            Self::EngineFastRecovery => "EngineFastRecoveryStrategy",
            Self::DpScaleDown => "DpScaleDownStrategy",
            Self::InstanceReconfiguration => "InstanceReconfigurationStrategy",
            Self::NmSuicide => "NmSuicideStrategy",
        }
    }

    /// Parse the Python class name (fixture rows and logs).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ScaleP2DStrategy" => Some(Self::ScaleP2D),
            "TokenReinferenceStrategy" => Some(Self::TokenReinference),
            "EngineRelaunchStrategy" => Some(Self::EngineRelaunch),
            "EngineFastRecoveryStrategy" => Some(Self::EngineFastRecovery),
            "DpScaleDownStrategy" => Some(Self::DpScaleDown),
            "InstanceReconfigurationStrategy" => Some(Self::InstanceReconfiguration),
            "NmSuicideStrategy" => Some(Self::NmSuicide),
            _ => None,
        }
    }
}

/// Inputs of one strategy-map lookup.
pub struct StrategySelection<'a> {
    pub fault_level: FaultLevel,
    pub fault_code: i64,
    /// `None` models `InstanceManager().get_instance()` returning nothing.
    pub instance: Option<&'a Instance>,
    pub hardware_type: &'a str,
    pub config: &'a FaultToleranceConfig,
}

/// Select the strategy for this fault (`generate_strategy_map()[level](...)`).
#[must_use]
pub fn select_strategy(input: &StrategySelection<'_>) -> Option<StrategyKind> {
    strategy_for_level(input.fault_level, input)
}

/// Select the strategy for an explicit level, ignoring `input.fault_level`.
#[must_use]
pub fn strategy_for_level(
    level: FaultLevel,
    input: &StrategySelection<'_>,
) -> Option<StrategyKind> {
    match level {
        FaultLevel::Healthy => healthy_strategy(),
        FaultLevel::L1 => level1_strategy(),
        FaultLevel::L2 => level2_strategy(input),
        // L3 faults call the L1 strategy logic (which is a no-op).
        FaultLevel::L3 => level1_strategy(),
        FaultLevel::L4 => level4_strategy(input),
        // L5 faults call the L4 strategy logic.
        FaultLevel::L5 => level4_strategy(input),
        FaultLevel::L6 => level6_strategy(input),
    }
}

/// L0: the instance is healthy, no strategy is needed.
#[must_use]
pub const fn healthy_strategy() -> Option<StrategyKind> {
    None
}

/// L1: informational / self-healing faults need no controller strategy.
#[must_use]
pub const fn level1_strategy() -> Option<StrategyKind> {
    None
}

/// L2: engine faults relaunch engines; whitelisted hardware codes reinference.
#[must_use]
pub fn level2_strategy(input: &StrategySelection<'_>) -> Option<StrategyKind> {
    // FaultManager owns fast-recovery applicability and DP scale-down priority.
    // The level map returns only the original engine-fault fallback.
    if ENGINE_FAULT_CODES.contains(&input.fault_code) {
        return input
            .config
            .enable_engine_relaunch
            .then_some(StrategyKind::EngineRelaunch);
    }
    if !input.config.enable_token_reinference {
        return None;
    }
    TOKEN_REINFERENCE_CODES
        .contains(&input.fault_code)
        .then_some(StrategyKind::TokenReinference)
}

/// L4: a Decode instance under L4+ hardware fault scales Prefill down.
#[must_use]
pub fn level4_strategy(input: &StrategySelection<'_>) -> Option<StrategyKind> {
    if !input.config.enable_scale_p2d {
        return None;
    }
    let instance = input.instance?;
    (instance.role == "decode").then_some(StrategyKind::ScaleP2D)
}

/// L6: A2 PD-isolation codes stop NodeManagers; other Decode faults scale P2D.
#[must_use]
pub fn level6_strategy(input: &StrategySelection<'_>) -> Option<StrategyKind> {
    let instance = input.instance?;
    let role = instance.role.as_str();
    let uses_nm_suicide =
        is_800i_a2(input.hardware_type) && A2_PD_ISOLATION_FAULT_CODES.contains(&input.fault_code);
    // A2 isolation codes leave Decode running; ScaleP2D only stops Prefill.
    if (role == "prefill" || role == "decode") && uses_nm_suicide {
        return Some(StrategyKind::NmSuicide);
    }
    if role == "decode" {
        return level4_strategy(input);
    }
    if role == "union" && uses_nm_suicide && instance_requires_a2_linkdown_l6(instance) {
        return Some(StrategyKind::NmSuicide);
    }
    None
}

/// External fast-recovery hook (`EngineFastRecoveryStrategy.is_applicable`).
///
/// The Python reference deliberately returns `False`: the implementation is
/// owned outside this repository. The recovery planner (p10 batch 2) consults
/// this hook before selecting [`StrategyKind::EngineFastRecovery`].
#[must_use]
pub const fn engine_fast_recovery_applicable() -> bool {
    false
}

/// Shared run state of one strategy (`StrategyBase`).
///
/// The Python base class also carries the bound controller config and fault
/// context; Rust strategies receive those as typed arguments instead, so only
/// the observable lifecycle flags remain here.
#[derive(Debug)]
pub struct StrategyLifecycle {
    name: &'static str,
    stop_requested: AtomicBool,
    finished: AtomicBool,
    failed: AtomicBool,
}

impl StrategyLifecycle {
    /// Create the lifecycle state for a strategy class name.
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            stop_requested: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        }
    }

    /// Python `self.name` (`self.__class__.__name__`).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Whether `stop()` was requested.
    #[must_use]
    pub fn stop_requested(&self) -> bool {
        self.stop_requested.load(Ordering::SeqCst)
    }

    /// Request interruption (`stop()` sets the Python `threading.Event`).
    pub fn request_stop(&self) {
        self.stop_requested.store(true, Ordering::SeqCst);
    }

    /// Mark the run as finished.
    pub fn mark_finished(&self) {
        self.finished.store(true, Ordering::SeqCst);
    }

    /// Mark the run as failed so the strategy center advances the fallback.
    pub fn mark_failed(&self) {
        self.failed.store(true, Ordering::SeqCst);
    }

    /// Whether the run finished (independently of success).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    /// Whether the run finished without restoring health.
    #[must_use]
    pub fn is_failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }
}

impl Default for StrategyLifecycle {
    fn default() -> Self {
        Self::new("StrategyBase")
    }
}
