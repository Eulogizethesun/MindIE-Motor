// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduler view → router-selection topology (PLAN §p18, `--role infer`).
//!
//! The Python inference worker reads the same three scheduler surfaces the
//! router selection reads (`get_available_instance_roles`,
//! `get_unblocked_instances`, `get_local_instances`). In Rust those are three
//! projections of one snapshot: the locally cached instance list plus the
//! circuit-breaker block set. Keeping the projection here means
//! [`motor_router::dispatch::select_router_class`] sees exactly what the
//! reference would see (p15 froze that selection).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use motor_coordinator_domain::scheduling::role_from_str;
use motor_router::dispatch::{InstanceView, Topology};
use motor_types::{Endpoint, Instance, PDRole};

/// Rotation cursor for ties in [`SchedulerView::pick_instance`].
///
/// The reference delegates the pick to the scheduler's load-balance policy,
/// which breaks equal scores with a random draw. The snapshot-only view has no
/// scheduler round-trip, so equal loads rotate instead: every process keeps one
/// cursor and consecutive requests move to the next instance of the least
/// loaded set.
static PICK_CURSOR: AtomicU64 = AtomicU64::new(0);

/// One allocated `(instance, endpoint)` pair plus the ledger commit that backs it.
///
/// `slot` is the workload-SHM generation the CAS committed against; releasing the
/// allocation subtracts `committed` from that slot. A `None` slot means the
/// selection had no live workload ledger (unit tests / no scheduler) and the
/// caller must not attempt a SHM release.
#[derive(Debug, Clone)]
pub struct Allocation {
    /// Selected instance.
    pub instance: Instance,
    /// Selected endpoint.
    pub endpoint: Endpoint,
    /// Token demand committed to the endpoint.
    pub committed: f64,
    /// `(instance_id, endpoint_id, generation)` of the committed slot.
    pub slot: Option<(i32, i32, u16)>,
}

/// One locally cached scheduler snapshot.
#[derive(Debug, Clone, Default)]
pub struct SchedulerView {
    instances: Vec<Instance>,
    blocked: BTreeSet<i64>,
}

impl SchedulerView {
    /// Snapshot without circuit-breaker state.
    #[must_use]
    pub fn new(instances: Vec<Instance>) -> Self {
        Self {
            instances,
            blocked: BTreeSet::new(),
        }
    }

    /// Snapshot with the circuit-breaker block set (`_cb_blocked_instances`).
    #[must_use]
    pub fn with_blocked(instances: Vec<Instance>, blocked: BTreeSet<i64>) -> Self {
        Self { instances, blocked }
    }

    /// Every cached instance.
    #[must_use]
    pub fn instances(&self) -> &[Instance] {
        &self.instances
    }

    /// Circuit-breaker blocked instance ids.
    #[must_use]
    pub fn blocked(&self) -> &BTreeSet<i64> {
        &self.blocked
    }

    /// `get_available_instance_roles`: roles with at least one cached instance.
    ///
    /// The reference derives this from the cache, not from the unblocked view,
    /// so a fully circuit-broken role still selects the UnifiedPDRouter; the
    /// unblocked check is what then degrades or rejects the request.
    #[must_use]
    pub fn roles(&self) -> BTreeSet<PDRole> {
        self.instances
            .iter()
            .filter_map(|instance| role_from_str(instance.role.trim()))
            .collect()
    }

    /// Cached instances of one role, sorted by instance id.
    #[must_use]
    pub fn role_instances(&self, role: PDRole) -> Vec<&Instance> {
        let mut selected: Vec<&Instance> = self
            .instances
            .iter()
            .filter(|instance| role_from_str(instance.role.trim()) == Some(role))
            .collect();
        selected.sort_by_key(|instance| instance.id);
        selected
    }

    /// `get_unblocked_instances` for one role (ascending id).
    #[must_use]
    pub fn unblocked_ids(&self, role: PDRole) -> Vec<i64> {
        self.role_instances(role)
            .into_iter()
            .filter(|instance| !self.blocked.contains(&instance.id))
            .map(|instance| instance.id)
            .collect()
    }

    /// Projection consumed by [`motor_router::dispatch::select_router_class`].
    #[must_use]
    pub fn topology(&self, hybrid_deploy: bool, fallback_enabled: bool) -> Topology {
        let mut topology = Topology::new()
            .with_roles(self.roles())
            .with_hybrid_deploy(hybrid_deploy)
            .with_fallback(fallback_enabled);
        let mut unblocked: BTreeMap<PDRole, Vec<i64>> = BTreeMap::new();
        let mut local: BTreeMap<PDRole, Vec<InstanceView>> = BTreeMap::new();
        for role in [
            PDRole::Encode,
            PDRole::Prefill,
            PDRole::Decode,
            PDRole::Union,
        ] {
            let instances = self.role_instances(role);
            unblocked.insert(role, self.unblocked_ids(role));
            local.insert(
                role,
                instances
                    .into_iter()
                    .map(|instance| {
                        InstanceView::new(
                            instance.id,
                            instance.engine_type.clone().unwrap_or_default(),
                            instance.dispatch_capabilities.clone(),
                        )
                    })
                    .collect(),
            );
        }
        topology.unblocked = Some(unblocked);
        topology.local_instances = Some(local);
        topology
    }

    /// `PDHybridRouter._resolve_candidate_roles` reduced to its chosen role.
    ///
    /// Order: union, prefill, then decode co-location (only when the
    /// deployment enables it and an eligible decode instance exists).
    #[must_use]
    pub fn resolve_hybrid_role(
        &self,
        topology: &Topology,
        decode_colocation_enabled: bool,
    ) -> Option<PDRole> {
        if !self.unblocked_ids(PDRole::Union).is_empty() {
            return Some(PDRole::Union);
        }
        if !self.unblocked_ids(PDRole::Prefill).is_empty() {
            return Some(PDRole::Prefill);
        }
        if decode_colocation_enabled
            && motor_router::dispatch::has_decode_colocation_candidate(topology)
        {
            return Some(PDRole::Decode);
        }
        None
    }

    /// Least loaded unblocked instance of a role, rotating across ties.
    ///
    /// The reference delegates this pick to the scheduler's load-balance policy
    /// (`select_and_allocate`), so dropping the round trip must not collapse the
    /// choice to the lowest instance id: picking the first instance forever
    /// sends every request to one engine even when the role has many healthy
    /// instances. Instances are compared by [`Instance::gathered_workload`];
    /// equal scores rotate through [`PICK_CURSOR`].
    #[must_use]
    pub fn pick_instance(&self, role: PDRole) -> Option<&Instance> {
        let candidates: Vec<&Instance> = self
            .role_instances(role)
            .into_iter()
            .filter(|instance| !self.blocked.contains(&instance.id))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let min_score = candidates
            .iter()
            .map(|instance| instance.gathered_workload.calculate_workload_score())
            .fold(f64::INFINITY, f64::min);
        let least: Vec<&Instance> = candidates
            .into_iter()
            .filter(|instance| instance.gathered_workload.calculate_workload_score() <= min_score)
            .collect();
        let cursor = PICK_CURSOR.fetch_add(1, Ordering::Relaxed) as usize;
        Some(least[cursor % least.len()])
    }
}

/// First endpoint of an instance in `(pod ip, endpoint id)` order.
#[must_use]
pub fn first_endpoint(instance: &Instance) -> Option<&Endpoint> {
    instance
        .endpoints
        .values()
        .find_map(|by_id| by_id.values().next())
}

/// xorshift64* state for [`pick_endpoint`].
static ENDPOINT_STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);

/// Next pseudo-random draw (xorshift64*), matching the scheduler's tie-break
/// generator family.
fn next_endpoint_draw() -> u64 {
    let mut state = ENDPOINT_STATE.load(Ordering::Relaxed);
    loop {
        let mut mixed = state;
        mixed ^= mixed >> 12;
        mixed ^= mixed << 25;
        mixed ^= mixed >> 27;
        match ENDPOINT_STATE.compare_exchange_weak(
            state,
            mixed,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return mixed.wrapping_mul(0x2545_F491_4F6C_DD1D),
            Err(current) => state = current,
        }
    }
}

/// Endpoint of the picked instance, spread across its endpoints.
///
/// A multi-pod instance (DP across pods) exposes one endpoint per pod. Always
/// taking the first one pins every request of that instance to a single pod and
/// leaves the remaining engines idle. The draw is random rather than a counter:
/// the instance pick advances once per request too, so a counter would move in
/// lockstep with it and still pin one pod per instance.
#[must_use]
pub fn pick_endpoint(instance: &Instance) -> Option<&Endpoint> {
    let endpoints: Vec<&Endpoint> = instance
        .endpoints
        .values()
        .flat_map(|by_id| by_id.values())
        .collect();
    if endpoints.is_empty() {
        return None;
    }
    let index = (next_endpoint_draw() >> 33) as usize % endpoints.len();
    Some(endpoints[index])
}

/// `host:port` for an endpoint's business listener.
#[must_use]
pub fn endpoint_address(endpoint: &Endpoint) -> String {
    format!("{}:{}", endpoint.ip, endpoint.business_port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor_types::Workload;

    fn instance(id: i64, role: &str, engine: &str, capabilities: &[&str]) -> Instance {
        Instance {
            job_name: format!("job-{id}"),
            model_name: "m".to_string(),
            engine_type: Some(engine.to_string()),
            dispatch_capabilities: capabilities.iter().map(|c| (*c).to_string()).collect(),
            ft_capability: Default::default(),
            id,
            role: role.to_string(),
            status: Default::default(),
            parallel_config: None,
            enable_multi_endpoints: true,
            node_managers: Vec::new(),
            endpoints: BTreeMap::new(),
            gathered_workload: Workload::default(),
        }
    }

    #[test]
    fn roles_and_unblocked_ids_follow_the_cache() {
        let view = SchedulerView::with_blocked(
            vec![
                instance(2, "decode", "vllm", &["concurrent_engine_sync"]),
                instance(1, "prefill", "vllm", &["concurrent_engine_sync"]),
                instance(3, "hybrid", "vllm", &[]),
            ],
            [2].into_iter().collect(),
        );
        let roles = view.roles();
        assert!(roles.contains(&PDRole::Prefill));
        assert!(roles.contains(&PDRole::Decode));
        assert!(roles.contains(&PDRole::Union));
        assert_eq!(view.unblocked_ids(PDRole::Decode), Vec::<i64>::new());
        assert_eq!(view.unblocked_ids(PDRole::Union), vec![3]);
    }

    #[test]
    fn topology_marks_pd_pair_compatible_for_shared_capability() {
        let view = SchedulerView::new(vec![
            instance(1, "prefill", "vllm", &["concurrent_engine_sync"]),
            instance(2, "decode", "vllm", &["concurrent_engine_sync"]),
        ]);
        let topology = view.topology(false, true);
        let selection = motor_router::dispatch::select_router_class(&topology)
            .expect("a compatible P/D pair selects the unified router");
        assert_eq!(
            selection.class,
            motor_router::dispatch::RouterClass::UnifiedPd
        );
    }

    #[test]
    fn hybrid_role_prefers_union_then_prefill() {
        let view = SchedulerView::new(vec![
            instance(1, "prefill", "vllm", &[]),
            instance(2, "union", "vllm", &[]),
        ]);
        let topology = view.topology(false, true);
        assert_eq!(
            view.resolve_hybrid_role(&topology, true),
            Some(PDRole::Union)
        );
        let only_prefill = SchedulerView::new(vec![instance(1, "prefill", "vllm", &[])]);
        let topology = only_prefill.topology(false, true);
        assert_eq!(
            only_prefill.resolve_hybrid_role(&topology, true),
            Some(PDRole::Prefill)
        );
    }

    #[test]
    fn pick_instance_rotates_across_equal_loads() {
        let view = SchedulerView::new(vec![
            instance(1, "union", "vllm", &[]),
            instance(2, "union", "vllm", &[]),
            instance(3, "union", "vllm", &[]),
        ]);
        let picks: Vec<i64> = (0..6)
            .map(|_| {
                view.pick_instance(PDRole::Union)
                    .expect("three unblocked instances")
                    .id
            })
            .collect();
        let unique: BTreeSet<i64> = picks.iter().copied().collect();
        assert_eq!(unique, [1, 2, 3].into_iter().collect());
    }

    #[test]
    fn pick_instance_prefers_the_least_loaded_instance() {
        let mut busy = instance(1, "union", "vllm", &[]);
        busy.gathered_workload.active_tokens = 100.0;
        let mut idle = instance(2, "union", "vllm", &[]);
        idle.gathered_workload.active_tokens = 1.0;
        let view = SchedulerView::new(vec![busy, idle]);
        for _ in 0..4 {
            assert_eq!(
                view.pick_instance(PDRole::Union).map(|item| item.id),
                Some(2)
            );
        }
    }

    #[test]
    fn pick_endpoint_spreads_across_a_multi_pod_instance() {
        let mut target = instance(1, "union", "vllm", &[]);
        for (index, ip) in ["10.0.0.1", "10.0.0.2"].into_iter().enumerate() {
            let endpoint = Endpoint {
                id: index as i64,
                ip: ip.to_string(),
                business_port: "10000".to_string(),
                bootstrap_port: None,
                kv_events_port: None,
                kv_replay_port: None,
                status: Default::default(),
                device_infos: Vec::new(),
                hb_timestamp: 0.0,
                workload: Workload::default(),
                headless: false,
                engine_rank: None,
            };
            target
                .endpoints
                .insert(ip.to_string(), BTreeMap::from([(index as i64, endpoint)]));
        }
        let picked: BTreeSet<String> = (0..64)
            .map(|_| pick_endpoint(&target).expect("two endpoints").ip.clone())
            .collect();
        assert_eq!(
            picked,
            ["10.0.0.1".to_string(), "10.0.0.2".to_string()]
                .into_iter()
                .collect()
        );
    }

    #[test]
    fn pick_instance_skips_blocked_instances() {
        let view = SchedulerView::with_blocked(
            vec![
                instance(1, "union", "vllm", &[]),
                instance(2, "union", "vllm", &[]),
            ],
            [1].into_iter().collect(),
        );
        for _ in 0..3 {
            assert_eq!(
                view.pick_instance(PDRole::Union).map(|item| item.id),
                Some(2)
            );
        }
    }
}
