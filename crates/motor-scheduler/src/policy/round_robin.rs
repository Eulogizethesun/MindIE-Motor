// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Round-robin policy (`scheduler/policy/round_robin.py`).
//!
//! Prefill and decode instances are round-robined independently (one counter per
//! role), and every instance keeps its own endpoint counter. The exported static
//! helpers are shared with the scheduler client in Python; they stay public here
//! for the same reuse.

use std::collections::BTreeMap;

use motor_coordinator_domain::instance_provider::InstanceProvider;
use motor_types::{Endpoint, Instance, PDRole};

use crate::policy::base::{SchedulingPolicy, Selection};
use crate::policy::request::PolicyRequest;
use crate::policy::view::endpoints_for_policy;

/// Round-robin scheduling policy.
pub struct RoundRobinPolicy {
    provider: Box<dyn InstanceProvider>,
    instance_counters: BTreeMap<String, usize>,
    endpoint_counters: BTreeMap<i64, usize>,
}

impl RoundRobinPolicy {
    /// Build a policy backed by `provider`.
    #[must_use]
    pub fn new(provider: Box<dyn InstanceProvider>) -> Self {
        Self {
            provider,
            instance_counters: BTreeMap::new(),
            endpoint_counters: BTreeMap::new(),
        }
    }

    /// Select one instance from `instances` and return the next counter value.
    ///
    /// The returned counter is not wrapped; callers wrap it by the list length
    /// after the selection, exactly like the Python implementation.
    #[must_use]
    pub fn select_instance_from_list<T>(instances: &[T], counter: usize) -> (Option<&T>, usize) {
        if instances.is_empty() {
            return (None, counter);
        }
        let index = counter % instances.len();
        (instances.get(index), counter + 1)
    }

    /// Select one endpoint of `instance` and update `counters` in place.
    ///
    /// `is_blocked` mirrors the Python filter: when it reports the instance as
    /// blocked, every endpoint is skipped (the predicate is queried with the
    /// instance id inside the endpoint loop).
    pub fn select_endpoint_from_instance(
        instance: &Instance,
        counters: &mut BTreeMap<i64, usize>,
        is_blocked: Option<&dyn Fn(i64) -> bool>,
    ) -> Option<Endpoint> {
        let mut endpoints = endpoints_for_policy(instance);
        if is_blocked.is_some_and(|blocked| blocked(instance.id)) {
            endpoints.clear();
        }
        if endpoints.is_empty() {
            return None;
        }
        let counter = counters.entry(instance.id).or_insert(0);
        let index = *counter % endpoints.len();
        let endpoint = endpoints.get(index).cloned();
        *counter = (*counter + 1) % endpoints.len();
        endpoint
    }
}

impl SchedulingPolicy for RoundRobinPolicy {
    fn select_instance(&mut self, role: Option<PDRole>) -> Option<Instance> {
        let instances: Vec<Instance> = self
            .provider
            .get_available_instances(role)
            .into_values()
            .collect();
        if instances.is_empty() {
            return None;
        }
        let key = role.map_or_else(|| "none".to_string(), |role| role.as_str().to_string());
        let counter = self.instance_counters.entry(key).or_insert(0);
        let (selected, next_counter) = Self::select_instance_from_list(&instances, *counter);
        *counter = next_counter % instances.len();
        selected.cloned()
    }

    fn select_endpoint(&mut self, instance: &Instance) -> Option<Endpoint> {
        Self::select_endpoint_from_instance(instance, &mut self.endpoint_counters, None)
    }

    fn select_from_list(
        &mut self,
        instances: &[Instance],
        role: Option<PDRole>,
        request: Option<&mut PolicyRequest>,
    ) -> Option<Selection> {
        let _ = request;
        if instances.is_empty() {
            return None;
        }
        let key = role.map_or_else(|| "none".to_string(), |role| role.as_str().to_string());
        let counter = self.instance_counters.entry(key).or_insert(0);
        let (selected, next_counter) = Self::select_instance_from_list(instances, *counter);
        *counter = next_counter % instances.len();
        let instance = selected?.clone();
        let endpoint =
            Self::select_endpoint_from_instance(&instance, &mut self.endpoint_counters, None)?;
        Some((instance, endpoint))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor_types::Workload;
    use std::collections::BTreeMap as Map;

    struct EmptyProvider;

    impl InstanceProvider for EmptyProvider {
        fn get_available_instances(&self, _role: Option<PDRole>) -> Map<i64, Instance> {
            Map::new()
        }

        fn get_required_instances_status(
            &self,
        ) -> motor_coordinator_domain::scheduling::InstanceReadiness {
            motor_coordinator_domain::scheduling::InstanceReadiness::None
        }
    }

    fn instance(id: i64, endpoint_ids: &[i64]) -> Instance {
        let endpoints: Map<i64, Endpoint> = endpoint_ids
            .iter()
            .map(|endpoint_id| {
                (
                    *endpoint_id,
                    Endpoint {
                        id: *endpoint_id,
                        ip: "10.0.0.1".to_string(),
                        business_port: "8000".to_string(),
                        bootstrap_port: None,
                        kv_events_port: None,
                        kv_replay_port: None,
                        status: Default::default(),
                        device_infos: Vec::new(),
                        hb_timestamp: 0.0,
                        workload: Workload::default(),
                        headless: false,
                        engine_rank: None,
                    },
                )
            })
            .collect();
        Instance {
            job_name: "job".to_string(),
            model_name: "model".to_string(),
            engine_type: None,
            dispatch_capabilities: Vec::new(),
            ft_capability: Default::default(),
            id,
            role: "prefill".to_string(),
            status: Default::default(),
            parallel_config: None,
            enable_multi_endpoints: true,
            node_managers: Vec::new(),
            endpoints: Map::from([("10.0.0.1".to_string(), endpoints)]),
            gathered_workload: Workload::default(),
        }
    }

    #[test]
    fn instance_and_endpoint_counters_are_per_key() {
        let mut policy = RoundRobinPolicy::new(Box::new(EmptyProvider));
        let instances = vec![instance(1, &[0, 1]), instance(2, &[0])];
        let first = policy
            .select_from_list(&instances, Some(PDRole::Prefill), None)
            .expect("first");
        assert_eq!((first.0.id, first.1.id), (1, 0));
        let second = policy
            .select_from_list(&instances, Some(PDRole::Prefill), None)
            .expect("second");
        assert_eq!((second.0.id, second.1.id), (2, 0));
        let third = policy
            .select_from_list(&instances, Some(PDRole::Prefill), None)
            .expect("third");
        assert_eq!((third.0.id, third.1.id), (1, 1));
        // Decode has an independent instance counter.
        let decode = policy
            .select_from_list(&instances, Some(PDRole::Decode), None)
            .expect("decode");
        assert_eq!((decode.0.id, decode.1.id), (1, 0));
    }

    #[test]
    fn blocked_instance_skips_every_endpoint() {
        let instance = instance(9, &[0, 1]);
        let mut counters = BTreeMap::new();
        let blocked = |_id: i64| true;
        assert!(RoundRobinPolicy::select_endpoint_from_instance(
            &instance,
            &mut counters,
            Some(&blocked)
        )
        .is_none());
    }
}
