// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Load-balance policy (`scheduler/policy/load_balance.py`).
//!
//! Endpoint workload is the primary signal; a smaller instance-pressure term is
//! averaged per endpoint so larger DP instances are not penalised merely for
//! having more endpoints:
//!
//! `score = endpoint_score + weight * (instance_score / endpoint_count)`
//!
//! Equal scores are broken uniformly at random (see
//! [`TieBreaker`](crate::policy::request::TieBreaker)); replay fixtures are
//! generated with unique scores so the draw never decides a recorded case.

use std::collections::BTreeSet;

use motor_coordinator_domain::instance_provider::InstanceProvider;
use motor_types::{Endpoint, Instance, PDRole};

use crate::policy::base::{SchedulingPolicy, Selection};
use crate::policy::request::{PolicyRequest, TieBreaker};
use crate::policy::view::endpoints_for_policy;

/// Default instance-pressure weight (`DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT`).
pub const DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT: f64 = 0.05;

/// KV-usage provider port: endpoint usage ratio, or `None` when unavailable.
pub type KvUsageProvider<'a> = &'a dyn Fn(&Instance, &Endpoint) -> Option<f64>;

/// Endpoint candidate plus its load-balance score.
#[derive(Debug, Clone, PartialEq)]
pub struct EndpointCandidate {
    /// Owning instance.
    pub instance: Instance,
    /// Selected endpoint.
    pub endpoint: Endpoint,
    /// Composite score (lower is better).
    pub score: f64,
}

/// Load-balance policy.
pub struct LoadBalancePolicy {
    provider: Box<dyn InstanceProvider>,
    endpoint_instance_score_weight: f64,
}

impl LoadBalancePolicy {
    /// Build a policy with the default instance-pressure weight.
    #[must_use]
    pub fn new(provider: Box<dyn InstanceProvider>) -> Self {
        Self {
            provider,
            endpoint_instance_score_weight: DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT,
        }
    }

    /// Set the instance pressure weight (negative values clamp to zero).
    pub fn set_endpoint_instance_score_weight(&mut self, weight: f64) {
        self.endpoint_instance_score_weight = if weight.is_nan() {
            self.endpoint_instance_score_weight
        } else {
            weight.max(0.0)
        };
    }

    /// Composite endpoint score.
    ///
    /// `endpoint_score` / `instance_score` override the values derived from the
    /// workload ledgers; callers whose caches are stale (the scheduler server
    /// metrics path reads live SHM counters) pass the live values explicitly.
    #[must_use]
    pub fn calculate_endpoint_score(
        instance: &Instance,
        endpoint: &Endpoint,
        instance_score_weight: f64,
        endpoint_score: Option<f64>,
        instance_score: Option<f64>,
    ) -> f64 {
        let endpoint_score =
            endpoint_score.unwrap_or_else(|| endpoint.workload.calculate_workload_score());
        if instance_score_weight <= 0.0 {
            return endpoint_score;
        }
        let endpoint_count = endpoints_for_policy(instance).len().max(1);
        let instance_score =
            instance_score.unwrap_or_else(|| instance.gathered_workload.calculate_workload_score());
        endpoint_score + instance_score_weight * (instance_score / endpoint_count as f64)
    }

    /// Add the KV-cache pressure penalty to an endpoint score.
    ///
    /// `penalty = usage * instance_score / endpoint_count`; a missing usage value
    /// leaves the score unchanged.
    #[must_use]
    pub fn apply_kv_usage_penalty(
        score: f64,
        instance: &Instance,
        usage: Option<f64>,
        instance_score: Option<f64>,
    ) -> f64 {
        let Some(usage) = usage else {
            return score;
        };
        let instance_score =
            instance_score.unwrap_or_else(|| instance.gathered_workload.calculate_workload_score());
        let endpoint_count = endpoints_for_policy(instance).len().max(1);
        score + usage * (instance_score / endpoint_count as f64)
    }

    /// Select the `top_k` lowest-scored endpoints across all instances.
    ///
    /// `is_blocked` filters circuit-broken instances, `excluded_pairs` drops the
    /// `(instance_id, endpoint_id)` pairs this CAS round already rejected, and
    /// `exclude_highest_kv_usage` adds the decode-role KV pressure penalty.
    #[must_use]
    #[allow(clippy::too_many_arguments)] // mirrors the frozen Python signature (replay parity)
    pub fn select_endpoint_candidates_from_list(
        instances: &[Instance],
        top_k: usize,
        instance_score_weight: f64,
        is_blocked: Option<&dyn Fn(i64) -> bool>,
        excluded_pairs: Option<&BTreeSet<(i64, i64)>>,
        exclude_highest_kv_usage: bool,
        kv_usage_provider: Option<KvUsageProvider<'_>>,
        tie_breaker: &mut dyn TieBreaker,
    ) -> Vec<EndpointCandidate> {
        if top_k == 0 {
            return Vec::new();
        }
        let mut scored: Vec<(f64, f64, EndpointCandidate)> = Vec::new();
        for instance in instances {
            if is_blocked.is_some_and(|blocked| blocked(instance.id)) {
                continue;
            }
            for endpoint in endpoints_for_policy(instance) {
                if excluded_pairs
                    .is_some_and(|excluded| excluded.contains(&(instance.id, endpoint.id)))
                {
                    continue;
                }
                let mut score = Self::calculate_endpoint_score(
                    instance,
                    &endpoint,
                    instance_score_weight,
                    None,
                    None,
                );
                if exclude_highest_kv_usage {
                    if let Some(provider) = kv_usage_provider {
                        score = Self::apply_kv_usage_penalty(
                            score,
                            instance,
                            provider(instance, &endpoint),
                            None,
                        );
                    }
                }
                scored.push((
                    score,
                    tie_breaker.next(),
                    EndpointCandidate {
                        instance: instance.clone(),
                        endpoint,
                        score,
                    },
                ));
            }
        }
        scored.sort_by(|left, right| {
            left.0
                .total_cmp(&right.0)
                .then_with(|| left.1.total_cmp(&right.1))
        });
        scored
            .into_iter()
            .take(top_k)
            .map(|(_, _, candidate)| candidate)
            .collect()
    }

    /// Select one endpoint globally across all instances.
    #[must_use]
    pub fn select_endpoint_from_list(
        instances: &[Instance],
        instance_score_weight: f64,
        tie_breaker: &mut dyn TieBreaker,
    ) -> Option<Selection> {
        let candidates = Self::select_endpoint_candidates_from_list(
            instances,
            1,
            instance_score_weight,
            None,
            None,
            false,
            None,
            tie_breaker,
        );
        candidates
            .into_iter()
            .next()
            .map(|candidate| (candidate.instance, candidate.endpoint))
    }

    /// Select the instance with the globally lowest workload score.
    ///
    /// `start_index` only rotates the traversal order (tie-break for multiple API
    /// servers); the strict `<` comparison keeps the first winner.
    #[must_use]
    pub fn select_instance_from_list(
        instances: &[Instance],
        start_index: usize,
    ) -> Option<Instance> {
        let mut min_workload = f64::INFINITY;
        let mut selected = None;
        let count = instances.len();
        if count == 0 {
            return None;
        }
        for offset in 0..count {
            let index = (start_index + offset) % count;
            let instance = instances.get(index)?;
            let workload_score = instance.gathered_workload.calculate_workload_score();
            if workload_score < min_workload {
                min_workload = workload_score;
                selected = Some(instance.clone());
            }
        }
        selected
    }

    /// Select the endpoint with the lowest workload score from one instance.
    #[must_use]
    pub fn select_endpoint_from_instance(instance: &Instance) -> Option<Endpoint> {
        let mut min_workload = f64::INFINITY;
        let mut selected = None;
        for endpoint in endpoints_for_policy(instance) {
            let workload_score = endpoint.workload.calculate_workload_score();
            if workload_score < min_workload {
                min_workload = workload_score;
                selected = Some(endpoint);
            }
        }
        selected
    }
}

impl SchedulingPolicy for LoadBalancePolicy {
    fn select_instance(&mut self, role: Option<PDRole>) -> Option<Instance> {
        let instances: Vec<Instance> = self
            .provider
            .get_available_instances(role)
            .into_values()
            .collect();
        Self::select_instance_from_list(&instances, 0)
    }

    fn select_endpoint(&mut self, instance: &Instance) -> Option<Endpoint> {
        Self::select_endpoint_from_instance(instance)
    }

    fn select_instance_and_endpoint(&mut self, role: Option<PDRole>) -> Option<Selection> {
        let instances: Vec<Instance> = self
            .provider
            .get_available_instances(role)
            .into_values()
            .collect();
        let mut tie_breaker = crate::policy::request::default_tie_breaker();
        Self::select_endpoint_from_list(
            &instances,
            self.endpoint_instance_score_weight,
            &mut tie_breaker,
        )
    }

    fn select_from_list(
        &mut self,
        instances: &[Instance],
        role: Option<PDRole>,
        request: Option<&mut PolicyRequest>,
    ) -> Option<Selection> {
        let _ = (role, request);
        let mut tie_breaker = crate::policy::request::default_tie_breaker();
        Self::select_endpoint_from_list(
            instances,
            self.endpoint_instance_score_weight,
            &mut tie_breaker,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::request::SeededTieBreaker;
    use crate::policy::test_support::sample_instance;

    #[test]
    fn composite_score_averages_instance_pressure_per_endpoint() {
        let instance = sample_instance(1, &[0.0, 0.0], 100.0);
        let endpoint = &endpoints_for_policy(&instance)[0];
        let score = LoadBalancePolicy::calculate_endpoint_score(
            &instance,
            endpoint,
            0.05,
            Some(10.0),
            Some(100.0),
        );
        assert!((score - (10.0 + 0.05 * 50.0)).abs() < 1e-12);
        let no_weight =
            LoadBalancePolicy::calculate_endpoint_score(&instance, endpoint, 0.0, Some(10.0), None);
        assert!((no_weight - 10.0).abs() < 1e-12);
    }

    #[test]
    fn global_selection_prefers_lowest_composite_score() {
        let instances = vec![
            sample_instance(1, &[5.0], 100.0),
            sample_instance(2, &[1.0], 10.0),
            sample_instance(3, &[3.0], 30.0),
        ];
        let mut tie_breaker = SeededTieBreaker::new(1);
        let selected =
            LoadBalancePolicy::select_endpoint_from_list(&instances, 0.5, &mut tie_breaker)
                .expect("selected");
        assert_eq!(selected.0.id, 2);
    }

    #[test]
    fn excluded_pairs_and_blocked_instances_are_skipped() {
        let instances = vec![
            sample_instance(1, &[1.0], 1.0),
            sample_instance(2, &[2.0], 2.0),
        ];
        let excluded = BTreeSet::from([(1, 0)]);
        let blocked = |id: i64| id == 2;
        let mut tie_breaker = SeededTieBreaker::new(1);
        let candidates = LoadBalancePolicy::select_endpoint_candidates_from_list(
            &instances,
            3,
            0.05,
            Some(&blocked),
            Some(&excluded),
            false,
            None,
            &mut tie_breaker,
        );
        assert!(candidates.is_empty());
    }

    #[test]
    fn kv_usage_penalty_is_proportional_to_instance_pressure() {
        let instance = sample_instance(1, &[0.0, 0.0], 40.0);
        let penalized =
            LoadBalancePolicy::apply_kv_usage_penalty(10.0, &instance, Some(0.5), Some(40.0));
        assert!((penalized - (10.0 + 0.5 * 20.0)).abs() < 1e-12);
        assert_eq!(
            LoadBalancePolicy::apply_kv_usage_penalty(10.0, &instance, None, Some(40.0)),
            10.0
        );
    }
}
