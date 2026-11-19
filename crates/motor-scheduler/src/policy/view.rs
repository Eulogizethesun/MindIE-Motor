// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shared instance / endpoint views (`Instance.get_all_endpoints` and the
//! conductor tenant key).
//!
//! The Python reference iterates the `endpoints` dict, so its endpoint order is
//! registration order. The Rust DTO stores endpoints in `BTreeMap`s keyed by pod
//! IP and endpoint id; [`endpoints_for_policy`] therefore yields the
//! deterministic `(pod_ip, endpoint_id)` order. Fixtures generated from the
//! reference use pods whose JSON insertion order equals that order, so both
//! implementations see the same sequence. Any caller that must preserve a
//! different registration order has to pass an explicit list.

use motor_coordinator_domain::scheduling::role_from_str;
use motor_types::{Endpoint, Instance, PDRole};

/// Every schedulable endpoint of `instance`.
///
/// Mirrors `Instance.get_all_endpoints()`:
/// * headless endpoints are excluded;
/// * when `enable_multi_endpoints` is false only endpoint id `0` is returned
///   (one endpoint per pod);
/// * the order is `(pod IP, endpoint id)`.
#[must_use]
pub fn endpoints_for_policy(instance: &Instance) -> Vec<Endpoint> {
    let mut endpoints: Vec<Endpoint> = instance
        .endpoints
        .values()
        .flat_map(|pod| pod.values())
        .filter(|endpoint| !endpoint.headless)
        .filter(|endpoint| instance.enable_multi_endpoints || endpoint.id == 0)
        .cloned()
        .collect();
    endpoints.sort_by(|left, right| left.ip.cmp(&right.ip).then_with(|| left.id.cmp(&right.id)));
    endpoints
}

/// Parsed role of an instance (`union` / historical `both` included).
#[must_use]
pub fn instance_role(instance: &Instance) -> Option<PDRole> {
    role_from_str(&instance.role)
}

/// The conductor tenant key (`conductor_instance_id`).
///
/// Only SGLang gets a distinct engine label; missing or unknown engine types
/// keep the historical `vllm` prefix. Union instances use `-union-`, every other
/// role uses `-prefill-`.
#[must_use]
pub fn conductor_instance_id(instance: &Instance) -> String {
    let engine = match instance.engine_type.as_deref() {
        Some(raw) if raw.trim().eq_ignore_ascii_case("sglang") => "sglang",
        _ => "vllm",
    };
    if instance_role(instance) == Some(PDRole::Union) {
        format!("{engine}-union-{}", instance.id)
    } else {
        format!("{engine}-prefill-{}", instance.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor_types::Workload;
    use std::collections::BTreeMap;

    fn endpoint(id: i64, ip: &str, headless: bool) -> Endpoint {
        Endpoint {
            id,
            ip: ip.to_string(),
            business_port: "8000".to_string(),
            bootstrap_port: None,
            kv_events_port: None,
            kv_replay_port: None,
            status: Default::default(),
            device_infos: Vec::new(),
            hb_timestamp: 0.0,
            workload: Workload::default(),
            headless,
            engine_rank: None,
        }
    }

    fn instance(role: &str, engine: Option<&str>, multi: bool) -> Instance {
        let mut endpoints = BTreeMap::new();
        endpoints.insert(
            "10.0.0.2".to_string(),
            BTreeMap::from([(0, endpoint(0, "10.0.0.2", false))]),
        );
        endpoints.insert(
            "10.0.0.1".to_string(),
            BTreeMap::from([
                (0, endpoint(0, "10.0.0.1", false)),
                (1, endpoint(1, "10.0.0.1", true)),
                (2, endpoint(2, "10.0.0.1", false)),
            ]),
        );
        Instance {
            job_name: "job".to_string(),
            model_name: "model".to_string(),
            engine_type: engine.map(str::to_string),
            dispatch_capabilities: Vec::new(),
            ft_capability: Default::default(),
            id: 7,
            role: role.to_string(),
            status: Default::default(),
            parallel_config: None,
            enable_multi_endpoints: multi,
            node_managers: Vec::new(),
            endpoints,
            gathered_workload: Workload::default(),
        }
    }

    #[test]
    fn endpoints_skip_headless_and_respect_multi_endpoint_switch() {
        let multi = instance("prefill", None, true);
        let ids: Vec<(String, i64)> = endpoints_for_policy(&multi)
            .into_iter()
            .map(|endpoint| (endpoint.ip, endpoint.id))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("10.0.0.1".to_string(), 0),
                ("10.0.0.1".to_string(), 2),
                ("10.0.0.2".to_string(), 0),
            ]
        );
        let single = instance("prefill", None, false);
        let ids: Vec<i64> = endpoints_for_policy(&single)
            .into_iter()
            .map(|endpoint| endpoint.id)
            .collect();
        assert_eq!(ids, vec![0, 0]);
    }

    #[test]
    fn conductor_key_uses_engine_and_union_suffix() {
        assert_eq!(
            conductor_instance_id(&instance("prefill", Some("vLLM"), true)),
            "vllm-prefill-7"
        );
        assert_eq!(
            conductor_instance_id(&instance("both", Some("sglang"), true)),
            "sglang-union-7"
        );
        assert_eq!(
            conductor_instance_id(&instance("decode", Some("unknown"), true)),
            "vllm-prefill-7"
        );
    }
}
