// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Resolve a pinned instance + endpoint from an available-instance pool
//! (`domain/scheduling_pin.py`).
//!
//! Endpoint ordering follows the wire DTO's deterministic order (pod IP, then
//! endpoint ID). The Python reference iterates payload insertion order; p2's
//! `Instance.endpoints` is a `BTreeMap`, so ties are resolved in sorted order.

use std::collections::BTreeMap;

use motor_types::{Endpoint, Instance};

/// Endpoints of an instance in deterministic order.
///
/// Mirrors `Instance.get_all_endpoints(include_headless=False)`:
/// * `enable_multi_endpoints = false` keeps only `endpoint.id == 0`;
/// * headless endpoints are excluded unless `include_headless`.
#[must_use]
pub fn all_endpoints(instance: &Instance, include_headless: bool) -> Vec<&Endpoint> {
    let mut endpoints = Vec::new();
    for pod_endpoints in instance.endpoints.values() {
        for endpoint in pod_endpoints.values() {
            if !instance.enable_multi_endpoints && endpoint.id != 0 {
                continue;
            }
            if !include_headless && endpoint.headless {
                continue;
            }
            endpoints.push(endpoint);
        }
    }
    endpoints
}

/// Resolve a pinned instance ID against the available-instance pool.
#[must_use]
pub fn resolve_pinned_instance(
    instances: &BTreeMap<i64, Instance>,
    target_instance_id: i64,
) -> Option<&Instance> {
    instances.get(&target_instance_id)
}

/// Pick an endpoint on a pinned instance.
///
/// This reproduces `select_endpoint_for_instance`: load-balance families use
/// the minimum-workload endpoint, other scheduler types use a per-instance
/// round-robin counter. `is_blocked` is consulted after the load-balance pick
/// (as in Python) and filters the fallback list.
pub fn select_endpoint_for_instance(
    instance: &Instance,
    scheduler_type: &str,
    endpoint_rr_counters: &mut BTreeMap<i64, usize>,
    is_blocked: Option<&dyn Fn(i64) -> bool>,
) -> Option<Endpoint> {
    let normalized = if scheduler_type.is_empty() {
        "round_robin"
    } else {
        scheduler_type
    };

    if matches!(
        normalized,
        "load_balance" | "kv_cache_affinity" | "dynamic_bucket"
    ) {
        let mut selected = select_min_workload_endpoint(instance);
        if selected.is_some() && is_blocked.is_some_and(|blocked| blocked(instance.id)) {
            selected = None;
        }
        if selected.is_some() {
            return selected;
        }
        let mut endpoints = all_endpoints(instance, false);
        if endpoints.is_empty() {
            return None;
        }
        if let Some(blocked) = is_blocked {
            if blocked(instance.id) {
                endpoints.clear();
            }
        }
        return endpoints.first().map(|endpoint| (*endpoint).clone());
    }

    let endpoints = all_endpoints(instance, false);
    if endpoints.is_empty() {
        return None;
    }
    if is_blocked.is_some_and(|blocked| blocked(instance.id)) {
        return None;
    }
    let counter = endpoint_rr_counters.entry(instance.id).or_insert(0);
    let index = *counter % endpoints.len();
    let endpoint = endpoints[index].clone();
    *counter = (*counter + 1) % endpoints.len();
    Some(endpoint)
}

fn select_min_workload_endpoint(instance: &Instance) -> Option<Endpoint> {
    let mut selected: Option<&Endpoint> = None;
    let mut min_workload = f64::INFINITY;
    for endpoint in all_endpoints(instance, false) {
        let score = endpoint.workload.calculate_workload_score();
        if score < min_workload {
            min_workload = score;
            selected = Some(endpoint);
        }
    }
    selected.cloned()
}
