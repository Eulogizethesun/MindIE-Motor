// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! ZMQ-free allocate arbitration (`scheduler/allocate_arbitration.py`).
//!
//! Single source of truth for "given a worker-proposed candidate (or candidate
//! set) and a fresh workload view, which `(instance, endpoint)` wins". The Infer
//! Worker calls it on the CAS CHANGED slow path with the same scorer, no ZMQ.
//! Scoring formulas are imported from [`crate::policy::load_balance`]; none are
//! duplicated here.

use std::collections::BTreeSet;

use motor_types::{Endpoint, Instance, PDRole};

use crate::policy::load_balance::{
    KvUsageProvider, LoadBalancePolicy, DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT,
};
use crate::policy::request::TieBreaker;
use crate::policy::view::instance_role;
use crate::runtime::zmq_protocol::{
    is_known_candidate_policy, CANDIDATE_POLICY_DYNAMIC_BUCKET, CANDIDATE_POLICY_KV_CACHE_AFFINITY,
    CANDIDATE_POLICY_LOAD_BALANCE,
};

/// Host-supplied dependencies the ZMQ-free arbitration needs.
pub struct ArbitrationContext<'a> {
    /// Fresh available instances for a role (`None` = all roles).
    pub get_available_instances:
        &'a dyn Fn(Option<PDRole>) -> std::collections::BTreeMap<i64, Instance>,
    /// Circuit-breaker mirror; `true` means blocked.
    pub is_instance_circuit_open: &'a dyn Fn(i64) -> bool,
    /// Instance pressure weight used by the composite score.
    pub endpoint_instance_score_weight: f64,
    /// Fallback when `candidate_policy` is absent/unknown.
    pub is_load_balance_scheduler: bool,
    /// KV usage provider; only consulted for the decode role.
    pub kv_usage_provider: Option<KvUsageProvider<'a>>,
}

impl<'a> ArbitrationContext<'a> {
    /// Context with the default score weight.
    #[must_use]
    pub fn new(
        get_available_instances: &'a dyn Fn(
            Option<PDRole>,
        ) -> std::collections::BTreeMap<i64, Instance>,
        is_instance_circuit_open: &'a dyn Fn(i64) -> bool,
    ) -> Self {
        Self {
            get_available_instances,
            is_instance_circuit_open,
            endpoint_instance_score_weight: DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT,
            is_load_balance_scheduler: false,
            kv_usage_provider: None,
        }
    }
}

/// Arbitration result: the winning pair plus its fresh score.
#[derive(Debug, Clone, PartialEq)]
pub struct ArbitrationOutcome {
    /// Winning instance.
    pub instance: Instance,
    /// Winning endpoint.
    pub endpoint: Endpoint,
    /// Fresh score (`combined` for affinity, endpoint score otherwise).
    pub score: f64,
}

/// Parameters of one authoritative re-rank.
pub struct AuthoritativeRequest<'a> {
    /// Worker-proposed candidate.
    pub candidate: (i64, i64),
    /// Worker-proposed candidate set (already filtered by the caller).
    pub candidates: &'a [(i64, i64)],
    /// Role being allocated.
    pub role: PDRole,
    /// Policy that produced the candidate set.
    pub candidate_policy: Option<&'a str>,
    /// Affinity candidates with their `prefill_cost`.
    pub affinity_candidates: Option<&'a [(i64, i64, f64)]>,
    /// Weight of the affinity prefill cost (default `1.0`).
    pub prefill_load_scale: Option<f64>,
    /// Weight of the fresh load (default `1.0`).
    pub load_weight: Option<f64>,
    /// Required engine type (case-insensitive).
    pub required_engine_type: Option<&'a str>,
    /// Pairs this CAS round already rejected.
    pub excluded: Option<&'a BTreeSet<(i64, i64)>>,
    /// Required dispatch capability.
    pub required_dispatch_capability: Option<&'a str>,
    /// Request id (log correlation only).
    pub req_id: Option<&'a str>,
}

/// Whether the instance's engine type matches the requirement.
#[must_use]
pub fn matches_engine_type(instance: &Instance, required: Option<&str>) -> bool {
    let Some(required) = required.filter(|value| !value.is_empty()) else {
        return true;
    };
    instance
        .engine_type
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        == *required
}

/// Whether the instance advertises the required dispatch capability.
#[must_use]
pub fn matches_dispatch_capability(instance: &Instance, required: Option<&str>) -> bool {
    let Some(required) = required.filter(|value| !value.is_empty()) else {
        return true;
    };
    instance
        .dispatch_capabilities
        .iter()
        .any(|capability| capability == required)
}

fn role_of(instance: &Instance) -> PDRole {
    instance_role(instance).unwrap_or(PDRole::Union)
}

/// Find an available `(instance, endpoint)` pair across the E/P/D/U pools.
#[must_use]
pub fn find_available_instance_endpoint(
    context: &ArbitrationContext<'_>,
    instance_id: i64,
    endpoint_id: i64,
) -> Option<(Instance, Endpoint)> {
    for role in [
        PDRole::Encode,
        PDRole::Prefill,
        PDRole::Decode,
        PDRole::Union,
    ] {
        let Some(instance) = (context.get_available_instances)(Some(role))
            .get(&instance_id)
            .cloned()
        else {
            continue;
        };
        let found = instance
            .endpoints
            .values()
            .flat_map(|pod_endpoints| pod_endpoints.values())
            .find(|endpoint| endpoint.id == endpoint_id)
            .cloned();
        if let Some(endpoint) = found {
            return Some((instance, endpoint));
        }
    }
    None
}

/// Validate one proposed candidate and compute its current score.
#[must_use]
pub fn select_valid_candidate(
    context: &ArbitrationContext<'_>,
    candidate: (i64, i64),
    role: PDRole,
    required_engine_type: Option<&str>,
    required_dispatch_capability: Option<&str>,
) -> Option<ArbitrationOutcome> {
    let (instance_id, endpoint_id) = candidate;
    if (context.is_instance_circuit_open)(instance_id) {
        return None;
    }
    let (instance, endpoint) = find_available_instance_endpoint(context, instance_id, endpoint_id)?;
    if !matches_engine_type(&instance, required_engine_type)
        || !matches_dispatch_capability(&instance, required_dispatch_capability)
    {
        return None;
    }
    if role_of(&instance) != role {
        return None;
    }
    let score = LoadBalancePolicy::calculate_endpoint_score(
        &instance,
        &endpoint,
        context.endpoint_instance_score_weight,
        None,
        None,
    );
    Some(ArbitrationOutcome {
        instance,
        endpoint,
        score,
    })
}

/// Select the globally lowest-score endpoint for `role` from the fresh pool.
#[must_use]
pub fn select_global_load_balance_candidate(
    context: &ArbitrationContext<'_>,
    role: PDRole,
    required_engine_type: Option<&str>,
    excluded: Option<&BTreeSet<(i64, i64)>>,
    required_dispatch_capability: Option<&str>,
    tie_breaker: &mut dyn TieBreaker,
) -> Option<ArbitrationOutcome> {
    let instances: Vec<Instance> = (context.get_available_instances)(Some(role))
        .into_values()
        .filter(|instance| {
            matches_engine_type(instance, required_engine_type)
                && matches_dispatch_capability(instance, required_dispatch_capability)
        })
        .collect();
    let exclude_highest_kv_usage = role == PDRole::Decode && context.kv_usage_provider.is_some();
    let kv_usage_provider = if role == PDRole::Decode {
        context.kv_usage_provider
    } else {
        None
    };
    LoadBalancePolicy::select_endpoint_candidates_from_list(
        &instances,
        1,
        context.endpoint_instance_score_weight,
        Some(context.is_instance_circuit_open),
        excluded,
        exclude_highest_kv_usage,
        kv_usage_provider,
        tie_breaker,
    )
    .into_iter()
    .next()
    .map(|candidate| ArbitrationOutcome {
        instance: candidate.instance,
        endpoint: candidate.endpoint,
        score: candidate.score,
    })
}

/// Global unified affinity selection over every reported endpoint.
#[must_use]
#[allow(clippy::too_many_arguments)] // mirrors the frozen Python signature (replay parity)
pub fn select_affinity_global(
    context: &ArbitrationContext<'_>,
    affinity_candidates: &[(i64, i64, f64)],
    role: PDRole,
    prefill_load_scale: Option<f64>,
    load_weight: Option<f64>,
    required_engine_type: Option<&str>,
    excluded: Option<&BTreeSet<(i64, i64)>>,
    required_dispatch_capability: Option<&str>,
) -> Option<ArbitrationOutcome> {
    let prefill_load_scale = prefill_load_scale.unwrap_or(1.0);
    let load_weight = load_weight.unwrap_or(1.0);
    let mut best: Option<(Instance, Endpoint, f64, f64)> = None;
    for (instance_id, endpoint_id, prefill_cost) in affinity_candidates {
        if excluded.is_some_and(|excluded| excluded.contains(&(*instance_id, *endpoint_id))) {
            continue;
        }
        if (context.is_instance_circuit_open)(*instance_id) {
            continue;
        }
        let Some((instance, endpoint)) =
            find_available_instance_endpoint(context, *instance_id, *endpoint_id)
        else {
            continue;
        };
        if !matches_engine_type(&instance, required_engine_type)
            || !matches_dispatch_capability(&instance, required_dispatch_capability)
        {
            continue;
        }
        if role_of(&instance) != role {
            continue;
        }
        let load = LoadBalancePolicy::calculate_endpoint_score(
            &instance,
            &endpoint,
            context.endpoint_instance_score_weight,
            None,
            None,
        );
        let combined = prefill_load_scale * *prefill_cost + load_weight * load;
        match best.as_ref() {
            None => best = Some((instance, endpoint, combined, *prefill_cost)),
            Some((_, _, best_combined, best_prefill))
                if combined < *best_combined
                    || (combined == *best_combined && *prefill_cost < *best_prefill) =>
            {
                best = Some((instance, endpoint, combined, *prefill_cost));
            }
            Some(_) => {}
        }
    }
    best.map(|(instance, endpoint, combined, _)| ArbitrationOutcome {
        instance,
        endpoint,
        score: combined,
    })
}

/// Among affinity-ranked candidates, pick the lowest fresh endpoint score.
#[must_use]
pub fn select_lowest_load_among_candidates(
    context: &ArbitrationContext<'_>,
    candidates: &[(i64, i64)],
    role: PDRole,
    required_engine_type: Option<&str>,
    required_dispatch_capability: Option<&str>,
) -> Option<ArbitrationOutcome> {
    let mut best: Option<ArbitrationOutcome> = None;
    for candidate in candidates {
        if (context.is_instance_circuit_open)(candidate.0) {
            continue;
        }
        let Some((instance, endpoint)) =
            find_available_instance_endpoint(context, candidate.0, candidate.1)
        else {
            continue;
        };
        if !matches_engine_type(&instance, required_engine_type)
            || !matches_dispatch_capability(&instance, required_dispatch_capability)
        {
            continue;
        }
        if role_of(&instance) != role {
            continue;
        }
        let score = LoadBalancePolicy::calculate_endpoint_score(
            &instance,
            &endpoint,
            context.endpoint_instance_score_weight,
            None,
            None,
        );
        if best.as_ref().is_none_or(|current| score < current.score) {
            best = Some(ArbitrationOutcome {
                instance,
                endpoint,
                score,
            });
        }
    }
    best
}

/// Pick the lowest active-token endpoint within the worker-selected bucket.
#[must_use]
pub fn select_lightest_dynamic_bucket_candidate(
    context: &ArbitrationContext<'_>,
    candidates: &[(i64, i64)],
    role: PDRole,
    required_engine_type: Option<&str>,
    excluded: Option<&BTreeSet<(i64, i64)>>,
    required_dispatch_capability: Option<&str>,
) -> Option<ArbitrationOutcome> {
    let mut best: Option<((f64, i64, i64), ArbitrationOutcome)> = None;
    for (instance_id, endpoint_id) in candidates {
        if excluded.is_some_and(|excluded| excluded.contains(&(*instance_id, *endpoint_id))) {
            continue;
        }
        if (context.is_instance_circuit_open)(*instance_id) {
            continue;
        }
        let Some((instance, endpoint)) =
            find_available_instance_endpoint(context, *instance_id, *endpoint_id)
        else {
            continue;
        };
        if !matches_engine_type(&instance, required_engine_type)
            || !matches_dispatch_capability(&instance, required_dispatch_capability)
        {
            continue;
        }
        if role_of(&instance) != role {
            continue;
        }
        let score = endpoint.workload.active_tokens;
        let key = (score, instance.id, endpoint.id);
        if best.as_ref().is_none_or(|(current, _)| key < *current) {
            best = Some((
                key,
                ArbitrationOutcome {
                    instance,
                    endpoint,
                    score,
                },
            ));
        }
    }
    best.map(|(_, outcome)| outcome)
}

/// Whether candidates were selected by load-balance semantics.
#[must_use]
pub fn should_scan_global_load_balance(
    context: &ArbitrationContext<'_>,
    candidate_policy: Option<&str>,
) -> bool {
    if candidate_policy == Some(CANDIDATE_POLICY_LOAD_BALANCE) {
        return true;
    }
    if candidate_policy.is_some_and(is_known_candidate_policy) {
        return false;
    }
    context.is_load_balance_scheduler
}

/// Select the allocation target from a fresh workload view (CAS CHANGED path).
#[must_use]
pub fn select_authoritative_allocate_candidate(
    context: &ArbitrationContext<'_>,
    request: &AuthoritativeRequest<'_>,
    tie_breaker: &mut dyn TieBreaker,
) -> Option<ArbitrationOutcome> {
    if should_scan_global_load_balance(context, request.candidate_policy) {
        if let Some(selected) = select_global_load_balance_candidate(
            context,
            request.role,
            request.required_engine_type,
            request.excluded,
            request.required_dispatch_capability,
            tie_breaker,
        ) {
            return Some(selected);
        }
    }
    if request.candidate_policy == Some(CANDIDATE_POLICY_KV_CACHE_AFFINITY) {
        if let Some(affinity_candidates) = request
            .affinity_candidates
            .filter(|value| !value.is_empty())
        {
            if let Some(selected) = select_affinity_global(
                context,
                affinity_candidates,
                request.role,
                request.prefill_load_scale,
                request.load_weight,
                request.required_engine_type,
                request.excluded,
                request.required_dispatch_capability,
            ) {
                return Some(selected);
            }
        } else if request.candidates.len() > 1 {
            if let Some(selected) = select_lowest_load_among_candidates(
                context,
                request.candidates,
                request.role,
                request.required_engine_type,
                request.required_dispatch_capability,
            ) {
                return Some(selected);
            }
        }
    }
    if request.candidate_policy == Some(CANDIDATE_POLICY_DYNAMIC_BUCKET) {
        if let Some(selected) = select_lightest_dynamic_bucket_candidate(
            context,
            request.candidates,
            request.role,
            request.required_engine_type,
            request.excluded,
            request.required_dispatch_capability,
        ) {
            return Some(selected);
        }
    }
    select_valid_candidate(
        context,
        request.candidate,
        request.role,
        request.required_engine_type,
        request.required_dispatch_capability,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::request::SeededTieBreaker;
    use crate::policy::test_support::sample_instance;
    use std::collections::BTreeMap;

    struct View {
        instances: BTreeMap<i64, Instance>,
        blocked: BTreeSet<i64>,
    }

    impl View {
        fn available(&self, _role: Option<PDRole>) -> BTreeMap<i64, Instance> {
            self.instances.clone()
        }

        fn blocked(&self, instance_id: i64) -> bool {
            self.blocked.contains(&instance_id)
        }
    }

    #[test]
    fn fast_path_validates_role_engine_and_capability() {
        let mut instance = sample_instance(1, &[0.0], 0.0);
        instance.role = "prefill".to_string();
        instance.engine_type = Some("sglang".to_string());
        instance.dispatch_capabilities = vec!["pd".to_string()];
        let view = View {
            instances: BTreeMap::from([(1, instance)]),
            blocked: BTreeSet::new(),
        };
        let available = |role| view.available(role);
        let blocked = |instance_id| view.blocked(instance_id);
        let context = ArbitrationContext::new(&available, &blocked);
        assert!(
            select_valid_candidate(&context, (1, 0), PDRole::Prefill, Some("vllm"), None).is_none()
        );
        assert!(select_valid_candidate(
            &context,
            (1, 0),
            PDRole::Prefill,
            Some("sglang"),
            Some("x")
        )
        .is_none());
        let outcome = select_valid_candidate(
            &context,
            (1, 0),
            PDRole::Prefill,
            Some("sglang"),
            Some("pd"),
        )
        .expect("valid");
        assert_eq!((outcome.instance.id, outcome.endpoint.id), (1, 0));
    }

    #[test]
    fn load_balance_scan_skips_circuit_open_and_excluded_pairs() {
        let mut first = sample_instance(1, &[0.0], 0.0);
        first.role = "decode".to_string();
        let mut second = sample_instance(2, &[5.0], 0.0);
        second.role = "decode".to_string();
        let view = View {
            instances: BTreeMap::from([(1, first), (2, second)]),
            blocked: BTreeSet::from([1]),
        };
        let available = |role| view.available(role);
        let blocked = |instance_id| view.blocked(instance_id);
        let context = ArbitrationContext::new(&available, &blocked);
        let excluded = BTreeSet::from([(1, 0)]);
        let mut tie_breaker = SeededTieBreaker::new(1);
        let outcome = select_global_load_balance_candidate(
            &context,
            PDRole::Decode,
            None,
            Some(&excluded),
            None,
            &mut tie_breaker,
        )
        .expect("selected");
        assert_eq!(outcome.instance.id, 2);
    }

    #[test]
    fn affinity_global_prefers_combined_cost_then_prefill_cost() {
        let mut first = sample_instance(1, &[2.0], 0.0);
        first.role = "prefill".to_string();
        let mut second = sample_instance(2, &[0.0], 0.0);
        second.role = "prefill".to_string();
        let view = View {
            instances: BTreeMap::from([(1, first), (2, second)]),
            blocked: BTreeSet::new(),
        };
        let available = |role| view.available(role);
        let blocked = |instance_id| view.blocked(instance_id);
        let context = ArbitrationContext::new(&available, &blocked);
        // (1): 1*1 + 1*2 = 3; (2): 1*5 + 1*0 = 5 -> instance 1 wins.
        let outcome = select_affinity_global(
            &context,
            &[(1, 0, 1.0), (2, 0, 5.0)],
            PDRole::Prefill,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("affinity");
        assert_eq!(outcome.instance.id, 1);
        assert_eq!(outcome.score, 3.0);
    }

    #[test]
    fn authoritative_arbitration_falls_back_to_the_proposed_candidate() {
        let mut instance = sample_instance(1, &[1.0], 0.0);
        instance.role = "prefill".to_string();
        let view = View {
            instances: BTreeMap::from([(1, instance)]),
            blocked: BTreeSet::new(),
        };
        let available = |role| view.available(role);
        let blocked = |instance_id| view.blocked(instance_id);
        let context = ArbitrationContext::new(&available, &blocked);
        let request = AuthoritativeRequest {
            candidate: (1, 0),
            candidates: &[(1, 0)],
            role: PDRole::Prefill,
            candidate_policy: Some("round_robin"),
            affinity_candidates: None,
            prefill_load_scale: None,
            load_weight: None,
            required_engine_type: None,
            excluded: None,
            required_dispatch_capability: None,
            req_id: None,
        };
        let mut tie_breaker = SeededTieBreaker::new(1);
        let outcome = select_authoritative_allocate_candidate(&context, &request, &mut tie_breaker)
            .expect("valid");
        assert_eq!((outcome.instance.id, outcome.endpoint.id), (1, 0));
    }
}
