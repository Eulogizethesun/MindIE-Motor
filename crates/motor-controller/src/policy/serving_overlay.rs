// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Immutable Coordinator serving overlay (p10 batch 2).
//!
//! Mirrors `motor/controller/fault_tolerance/serving_overlay.py`: the
//! authoritative Controller topology is projected into the routable Coordinator
//! view without mutating it. Every projection returns a detached [`Instance`];
//! the caller keeps the authoritative object.
//!
//! Traffic is withdrawn while an FT round is in flight, the scaled-down view
//! drops committed dead ranks, and `WARMING_UP` stays on the survivor ranks
//! recorded at warmup entry until [`ServingOverlay::publish_restored`] performs
//! the single full-roster `SET` cut-over.

use std::collections::{BTreeMap, BTreeSet};

use motor_types::messages::EventType;
use motor_types::resources::Instance;

use crate::event_pusher::InstanceRefreshSender;

use super::ft_runtime::{FtPhase, FtRuntimePatch, FtRuntimeStore};

/// Projection of the authoritative topology into the Coordinator serving view.
#[derive(Debug, Default, Clone)]
pub struct ServingOverlay {
    /// Instances withdrawn by user recovery while their FT phase is still NORMAL.
    ///
    /// Without this, the full `SET` the Controller pushes when the emptied
    /// Coordinator turns not-ready re-adds the instance a second later.
    held: BTreeSet<i64>,
}

impl ServingOverlay {
    /// Create an overlay with no held instances.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Keep `instance_id` out of the serving view until [`Self::release`].
    pub fn hold(&mut self, instance_id: i64) {
        self.held.insert(instance_id);
    }

    /// Allow `instance_id` back into the serving view.
    pub fn release(&mut self, instance_id: i64) {
        self.held.remove(&instance_id);
    }

    /// Whether `instance_id` is currently held.
    #[must_use]
    pub fn is_held(&self, instance_id: i64) -> bool {
        self.held.contains(&instance_id)
    }

    /// Drop `dead_ranks` from every Pod; empty Pods disappear.
    ///
    /// Returns `None` when no endpoint survives.
    fn without_dead_ranks(mut snapshot: Instance, dead_ranks: &BTreeSet<i64>) -> Option<Instance> {
        let mut emptied_pods = Vec::new();
        for (pod_ip, endpoints) in &mut snapshot.endpoints {
            endpoints.retain(|rank, _| !dead_ranks.contains(rank));
            if endpoints.is_empty() {
                emptied_pods.push(pod_ip.clone());
            }
        }
        for pod_ip in emptied_pods {
            snapshot.endpoints.remove(&pod_ip);
        }
        (!snapshot.endpoints.is_empty()).then_some(snapshot)
    }

    /// Return a detached serving copy, or `None` while traffic must stay withdrawn.
    #[must_use]
    pub fn project(&self, store: &FtRuntimeStore, instance: &Instance) -> Option<Instance> {
        let snapshot = instance.clone();
        let Some(runtime) = store.snapshot(snapshot.id) else {
            return (!self.held.contains(&snapshot.id)).then_some(snapshot);
        };
        if matches!(runtime.phase, FtPhase::Disabled | FtPhase::Normal) {
            return (!self.held.contains(&snapshot.id)).then_some(snapshot);
        }
        if runtime.phase.withdraws_serving() {
            return None;
        }
        let dead_ranks: BTreeSet<i64> = runtime.dead_committed.iter().copied().collect();
        if runtime.phase == FtPhase::ScaledDownRunning {
            return Self::without_dead_ranks(snapshot, &dead_ranks);
        }
        if runtime.phase == FtPhase::WarmingUp {
            // Periodic SET, heartbeat-loss SET and not-ready SET all project
            // here. Only `publish_restored` performs the full cut-over.
            let serving_ranks: BTreeSet<i64> = runtime.serving_dp_ranks.iter().copied().collect();
            if !serving_ranks.is_empty() {
                let hidden: BTreeSet<i64> = snapshot
                    .all_endpoints(true)
                    .iter()
                    .map(|endpoint| endpoint.id)
                    .filter(|rank| !serving_ranks.contains(rank))
                    .collect();
                return Self::without_dead_ranks(snapshot, &hidden);
            }
        }
        Some(snapshot)
    }

    /// Project every instance, dropping the withdrawn ones.
    #[must_use]
    pub fn project_many(&self, store: &FtRuntimeStore, instances: &[Instance]) -> Vec<Instance> {
        instances
            .iter()
            .filter_map(|instance| self.project(store, instance))
            .collect()
    }

    /// `(instance id, sorted endpoint ids)` fingerprint used by the pusher.
    #[must_use]
    pub fn fingerprint(instances: &[Instance]) -> Vec<(i64, Vec<i64>)> {
        let mut rows: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        for instance in instances {
            let ranks = rows.entry(instance.id).or_default();
            ranks.extend(
                instance
                    .all_endpoints(true)
                    .iter()
                    .map(|endpoint| endpoint.id),
            );
        }
        rows.into_iter()
            .map(|(instance_id, ranks)| (instance_id, ranks.into_iter().collect()))
            .collect()
    }

    /// Record successful Coordinator convergence for scaled-down instances.
    pub fn mark_published(store: &mut FtRuntimeStore, instances: &[Instance]) {
        let ids: BTreeSet<i64> = instances.iter().map(|instance| instance.id).collect();
        store.mark_serving_published(&ids);
    }

    /// Remove the complete authoritative instance before engine scale-down starts.
    pub fn withdraw(
        &self,
        store: &FtRuntimeStore,
        instance: &Instance,
        sender: &mut dyn InstanceRefreshSender,
    ) -> Result<bool, String> {
        let mut snapshot = instance.clone();
        if let Some(runtime) = store.snapshot(snapshot.id) {
            let dead_ranks: BTreeSet<i64> = runtime.dead_committed.iter().copied().collect();
            let Some(filtered) = Self::without_dead_ranks(snapshot, &dead_ranks) else {
                return Ok(false);
            };
            snapshot = filtered;
        }
        sender.send(EventType::Del, std::slice::from_ref(&snapshot))?;
        Ok(true)
    }

    /// Publish the current routable projection after the scale-down commits.
    pub fn publish(
        &self,
        store: &FtRuntimeStore,
        instance: &Instance,
        sender: &mut dyn InstanceRefreshSender,
    ) -> Result<bool, String> {
        let Some(projected) = self.project(store, instance) else {
            return Ok(false);
        };
        sender.send(EventType::Add, std::slice::from_ref(&projected))?;
        Ok(true)
    }

    /// Full serving roster for a `SET` refresh, with `restored` overriding its id.
    ///
    /// `SET` is a diff against the complete roster: every live instance must be
    /// enumerated. Other instances still go through [`Self::project`], so a
    /// second scale-up stays on its survivor ranks.
    #[must_use]
    pub fn restored_roster(
        &self,
        store: &FtRuntimeStore,
        restored: &Instance,
        active_instances: &[Instance],
    ) -> Vec<Instance> {
        let mut roster: BTreeMap<i64, Instance> = BTreeMap::new();
        roster.insert(restored.id, restored.clone());
        for candidate in active_instances {
            if candidate.id == restored.id {
                continue;
            }
            if let Some(projected) = self.project(store, candidate) {
                roster.insert(projected.id, projected);
            }
        }
        roster.into_values().collect()
    }

    /// Second Coordinator sync: publish the full topology after DP scale-up warmup.
    ///
    /// Callers hold the cluster scale-up lock so only one restore round runs.
    /// Only `WARMING_UP` may pass; a successful `SET` returns the phase to
    /// `NORMAL` and clears the warmup bookkeeping.
    pub fn publish_restored(
        &self,
        store: &mut FtRuntimeStore,
        instance: &Instance,
        active_instances: &[Instance],
        sender: &mut dyn InstanceRefreshSender,
    ) -> bool {
        let snapshot = instance.clone();
        let Some(runtime) = store.snapshot(snapshot.id) else {
            return false;
        };
        if runtime.phase != FtPhase::WarmingUp {
            return false;
        }
        let roster = self.restored_roster(store, &snapshot, active_instances);
        if sender.send(EventType::Set, &roster).is_err() {
            store.transition(
                snapshot.id,
                FtRuntimePatch {
                    last_error: Some(Some(
                        "ServingOverlay restored publication pending".to_string(),
                    )),
                    ..FtRuntimePatch::default()
                },
            );
            return false;
        }
        store.transition(
            snapshot.id,
            FtRuntimePatch {
                phase: Some(FtPhase::Normal),
                dead_committed: Some(Vec::new()),
                pending_removed_ranks: Some(Vec::new()),
                serving_dp_ranks: Some(Vec::new()),
                serving_published: Some(true),
                last_error: Some(None),
                ..FtRuntimePatch::default()
            },
        );
        true
    }
}
