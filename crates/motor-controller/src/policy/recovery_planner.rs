// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Recovery planner for one fault-tolerance round (p10 batch 2).
//!
//! Mirrors `motor/controller/fault_tolerance/recovery_planner.py`: the
//! immutable [`RecoveryPlan`] chooses a recovery path from authoritative fault
//! evidence. Hardware and engine FT evidence both take part in the final
//! decision; the first evidence source only controls hardware correlation
//! timing.

use motor_config::controller::ControllerConfig;

use crate::fault_types::FaultLevel;

use super::ft_runtime::ScaleDownContext;
use super::strategy::{engine_fast_recovery_applicable, StrategyKind};

/// Where the round's first evidence came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoverySource {
    Hardware,
    Software,
}

impl RecoverySource {
    /// Wire spelling used by [`ScaleDownContext::source`].
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hardware => "hardware",
            Self::Software => "software",
        }
    }

    /// Parse the context spelling (`RecoverySource(value)` in Python).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "hardware" => Some(Self::Hardware),
            "software" => Some(Self::Software),
            _ => None,
        }
    }
}

/// Immutable decision for one recovery round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPlan {
    pub source: RecoverySource,
    /// Selected strategy, or `None` when this round is a no-op.
    pub strategy: Option<StrategyKind>,
    /// Context handed to the selected strategy (fallback name may be filled).
    pub context: ScaleDownContext,
    /// Whole-instance recovery used when the selected path fails.
    pub fallback: StrategyKind,
    /// Original evidence snapshot (never rewritten).
    pub evidence: ScaleDownContext,
}

/// Choose a recovery path from authoritative fault evidence.
///
/// `generated_strategy` is the strategy selected by the phase-1 strategy table
/// (`select_strategy`); the planner only decides whether to keep it, replace it
/// with `DpScaleDownStrategy`/fast recovery, or fall back.
///
/// Returns `Err` when [`ScaleDownContext::source`] is not `hardware`/`software`,
/// matching the Python `RecoverySource(context.source)` exception.
pub fn build_recovery_plan(
    config: &ControllerConfig,
    context: &ScaleDownContext,
    generated_strategy: Option<StrategyKind>,
    fault_level: FaultLevel,
    _fault_code: i64,
) -> Result<RecoveryPlan, String> {
    let source = RecoverySource::parse(&context.source).ok_or_else(|| {
        format!(
            "invalid recovery evidence source {:?}; expected hardware or software",
            context.source
        )
    })?;
    let fallback = StrategyKind::InstanceReconfiguration;
    let evidence = context.clone();

    let plan = |strategy: Option<StrategyKind>| RecoveryPlan {
        source,
        strategy,
        context: context.clone(),
        fallback,
        evidence: evidence.clone(),
    };

    if !context.already_removed_fault_keys.is_empty()
        && !context.hardware_fault_observed
        && !context.engine_fault_observed
    {
        return Ok(plan(None));
    }

    // Engine-side recovery only applies to an ACTIVE serving instance. Keep the
    // original Controller strategy for inactive instances and for hardware
    // evidence that cannot be mapped to a DP rank.
    if !context.engine_recovery_eligible {
        // Heartbeat isolation is only a symptom: keep the original strategy
        // (normally no-op for L1) so pod rescheduling can converge first.
        if !context.engine_fault_observed && !context.hardware_fault_observed {
            return Ok(plan(generated_strategy));
        }
        return Ok(plan(generated_strategy.or(Some(fallback))));
    }
    if context.hardware_fault_observed
        && (!context.hardware_mapping_complete || context.hardware_affected_ranks.is_empty())
    {
        return Ok(plan(generated_strategy.or(Some(fallback))));
    }

    if source == RecoverySource::Hardware && context.hardware_fault_observed {
        // A complete engine snapshot is authoritative even when its ranks
        // arrive after the short hardware-correlation window.
        if context.hardware_wait_timed_out && !context.collection_complete {
            return Ok(plan(Some(fallback)));
        }
        if !context.hardware_ft_observed && !context.collection_complete {
            return Ok(plan(None));
        }
    }

    if context.all_dp_unhealthy {
        // The reference engine fast-recovery hook is not applicable without a
        // real NPU execution layer (see `engine_fast_recovery_applicable`).
        if engine_fast_recovery_applicable() {
            return Ok(plan(Some(StrategyKind::EngineFastRecovery)));
        }
        let strategy = context.collection_timed_out.then_some(fallback);
        return Ok(plan(strategy));
    }

    // Losing every DP rank normally means reconfiguration. A pure software
    // ENGINE_DEAD report is different: the generated relaunch strategy can
    // restore those ranks in place on an ACTIVE instance.
    if context.all_dp_removed
        && source == RecoverySource::Software
        && context.engine_fault_observed
        && !context.hardware_fault_observed
        && generated_strategy == Some(StrategyKind::EngineRelaunch)
    {
        return Ok(plan(generated_strategy));
    }
    if context.all_dp_removed {
        return Ok(plan(Some(fallback)));
    }
    if context.collection_complete {
        if config.fault_tolerance_config.enable_dp_scale_down
            && !context.pending_removed_ranks.is_empty()
        {
            let mut planned_context = context.clone();
            planned_context.fallback_strategy =
                StrategyKind::InstanceReconfiguration.as_str().to_string();
            return Ok(RecoveryPlan {
                source,
                strategy: Some(StrategyKind::DpScaleDown),
                context: planned_context,
                fallback,
                evidence: evidence.clone(),
            });
        }
        return Ok(plan(Some(fallback)));
    }
    if context.engine_fault_observed {
        let strategy = context.collection_timed_out.then_some(fallback);
        return Ok(plan(strategy));
    }
    if context.hardware_fault_observed {
        return Ok(plan(None));
    }
    if fault_level <= FaultLevel::L2 {
        return Ok(plan(None));
    }
    Ok(plan(generated_strategy.or(Some(fallback))))
}
