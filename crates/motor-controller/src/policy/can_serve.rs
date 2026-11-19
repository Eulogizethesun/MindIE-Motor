// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `can_serve` convergence (p10 batch 2).
//!
//! `can_serve` is the Controller-side answer to "may the Coordinator route to
//! this instance": the FT phase must admit serving (`NORMAL`,
//! `SCALED_DOWN_RUNNING`, `WARMING_UP`) and the current projection must have
//! been published. This module turns that predicate into a convergent step:
//!
//! * `NORMAL` / `SCALED_DOWN_RUNNING` with `serving_published == false`
//!   publishes the additive projection (`ADD`) and marks it published;
//! * `WARMING_UP` performs the single full-roster cut-over (`SET`) through
//!   [`ServingOverlay::publish_restored`], returning the phase to `NORMAL`;
//! * transient phases (`DECIDING` … `RECONFIGURING`) stay withdrawn.

use motor_types::resources::Instance;

use crate::event_pusher::InstanceRefreshSender;

use super::ft_runtime::{FtPhase, FtRuntime, FtRuntimeStore};
use super::serving_overlay::ServingOverlay;

/// Serving verdict for one instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanServeState {
    pub instance_id: i64,
    /// `None` when the instance has no FT runtime row (no scale-down history).
    pub phase: Option<FtPhase>,
    pub serving_published: bool,
    pub can_serve: bool,
    /// Ranks still routable after committed and pending removals.
    pub serving_dp_ranks: Vec<i64>,
}

/// Evaluate the `can_serve` predicate from one runtime row.
#[must_use]
pub fn evaluate(instance_id: i64, runtime: Option<&FtRuntime>) -> CanServeState {
    let Some(runtime) = runtime else {
        return CanServeState {
            instance_id,
            phase: None,
            serving_published: true,
            can_serve: true,
            serving_dp_ranks: Vec::new(),
        };
    };
    let unavailable: std::collections::BTreeSet<i64> = runtime
        .dead_committed
        .iter()
        .copied()
        .chain(runtime.pending_removed_ranks.iter().copied())
        .collect();
    let serving_dp_ranks: Vec<i64> = runtime
        .original_dp_ranks
        .iter()
        .copied()
        .filter(|rank| !unavailable.contains(rank))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    CanServeState {
        instance_id,
        phase: Some(runtime.phase),
        serving_published: runtime.serving_published,
        can_serve: runtime.phase.can_serve_phase() && runtime.serving_published,
        serving_dp_ranks,
    }
}

/// Publication performed by one convergence step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvergenceAction {
    /// Nothing to publish.
    None,
    /// Published the additive scaled-down / restored view (`ADD`).
    PublishedAdd,
    /// Published the full warmup roster (`SET`) and returned to `NORMAL`.
    PublishedSet,
}

/// Result of one convergence step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvergenceOutcome {
    pub action: ConvergenceAction,
    pub state: CanServeState,
    pub error: Option<String>,
}

impl ConvergenceOutcome {
    /// True when convergence reached a published, routable state.
    #[must_use]
    pub fn converged(&self) -> bool {
        self.state.can_serve && self.error.is_none()
    }
}

fn outcome(
    store: &FtRuntimeStore,
    instance_id: i64,
    action: ConvergenceAction,
    error: Option<String>,
) -> ConvergenceOutcome {
    ConvergenceOutcome {
        action,
        state: evaluate(instance_id, store.snapshot(instance_id)),
        error,
    }
}

/// Drive one instance towards a published serving view.
///
/// Returns the action that was needed; publication failures leave
/// `serving_published == false` (and therefore `can_serve == false`) so the
/// caller retries on the next tick. `active_instances` is the current ACTIVE
/// roster used to build the full `SET` for a warmup cut-over.
pub fn converge(
    overlay: &ServingOverlay,
    store: &mut FtRuntimeStore,
    instance: &Instance,
    active_instances: &[Instance],
    sender: &mut dyn InstanceRefreshSender,
) -> ConvergenceOutcome {
    let Some(runtime) = store.snapshot(instance.id).cloned() else {
        return outcome(store, instance.id, ConvergenceAction::None, None);
    };

    if runtime.phase == FtPhase::WarmingUp {
        if overlay.publish_restored(store, instance, active_instances, sender) {
            return outcome(store, instance.id, ConvergenceAction::PublishedSet, None);
        }
        return outcome(
            store,
            instance.id,
            ConvergenceAction::None,
            Some("ServingOverlay restored publication pending".to_string()),
        );
    }

    if runtime.phase.withdraws_serving() {
        return outcome(store, instance.id, ConvergenceAction::None, None);
    }

    if runtime.phase.can_serve_phase() && !runtime.serving_published {
        return match overlay.publish(store, instance, sender) {
            Ok(true) => {
                ServingOverlay::mark_published(store, std::slice::from_ref(instance));
                outcome(store, instance.id, ConvergenceAction::PublishedAdd, None)
            }
            Ok(false) => outcome(
                store,
                instance.id,
                ConvergenceAction::None,
                Some("ServingOverlay publication pending".to_string()),
            ),
            Err(error) => outcome(store, instance.id, ConvergenceAction::None, Some(error)),
        };
    }

    outcome(store, instance.id, ConvergenceAction::None, None)
}
