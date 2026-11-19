// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p13: allocate arbitration replay (CAS CHANGED re-rank).
//!
//! `fixtures/p13/arbitration_replay.json` is generated from
//! `motor/coordinator/scheduler/allocate_arbitration.py` at tag
//! `python-reference`. Excluded pairs (already rejected by this CAS round) and
//! circuit-open instances must trigger a genuine re-selection.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use motor_coordinator_domain::scheduling::role_from_str;
use motor_scheduler::allocate_arbitration::{
    select_authoritative_allocate_candidate, ArbitrationContext, AuthoritativeRequest,
};
use motor_scheduler::policy::request::SeededTieBreaker;
use motor_types::{Instance, PDRole};
use serde_json::Value;

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p13/arbitration_replay.json");
    let text = std::fs::read_to_string(&path).expect("read arbitration fixture");
    serde_json::from_str(&text).expect("parse arbitration fixture")
}

fn instances(value: &Value) -> Vec<Instance> {
    value
        .as_array()
        .expect("instances")
        .iter()
        .map(|document| serde_json::from_value(document.clone()).expect("instance"))
        .collect()
}

fn role(value: &Value) -> PDRole {
    role_from_str(value.as_str().expect("role")).expect("known role")
}

fn pair(value: &Value) -> (i64, i64) {
    let array = value.as_array().expect("pair");
    (
        array[0].as_i64().expect("instance id"),
        array[1].as_i64().expect("endpoint id"),
    )
}

fn pairs(value: &Value) -> Vec<(i64, i64)> {
    value.as_array().expect("pairs").iter().map(pair).collect()
}

#[test]
fn arbitration_matches_the_python_reference_and_reselects_after_cas_changes() {
    let fixture = fixture();
    assert_eq!(
        fixture["python_commit"],
        "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
    );
    let cases = fixture["cases"].as_array().expect("cases");
    assert!(!cases.is_empty(), "arbitration fixture is empty");
    let mut reselections = 0_usize;

    for case in cases {
        let instances = instances(&case["instances"]);
        let blocked: BTreeSet<i64> = case["blocked"]
            .as_array()
            .expect("blocked")
            .iter()
            .map(|value| value.as_i64().expect("blocked id"))
            .collect();
        let excluded: BTreeSet<(i64, i64)> = pairs(&case["excluded"]).into_iter().collect();
        let affinity_candidates: Vec<(i64, i64, f64)> = case["affinity_candidates"]
            .as_array()
            .expect("affinity candidates")
            .iter()
            .map(|value| {
                let array = value.as_array().expect("affinity candidate");
                (
                    array[0].as_i64().expect("instance"),
                    array[1].as_i64().expect("endpoint"),
                    array[2].as_f64().expect("cost"),
                )
            })
            .collect();
        let candidates = pairs(&case["candidates"]);
        let candidate = pair(&case["candidate"]);
        let expected = pair(&case["expected"]);
        let expected_score = case["expected_score"].as_f64().expect("expected score");
        let role = role(&case["role"]);

        let available = |selected: Option<PDRole>| -> BTreeMap<i64, Instance> {
            instances
                .iter()
                .filter(|instance| {
                    selected.is_none_or(|required| role_from_str(&instance.role) == Some(required))
                })
                .map(|instance| (instance.id, instance.clone()))
                .collect()
        };
        let is_open = |instance_id: i64| blocked.contains(&instance_id);
        let context = ArbitrationContext {
            get_available_instances: &available,
            is_instance_circuit_open: &is_open,
            endpoint_instance_score_weight: 0.05,
            is_load_balance_scheduler: case["is_load_balance_scheduler"].as_bool().unwrap_or(false),
            kv_usage_provider: None,
        };
        let request = AuthoritativeRequest {
            candidate,
            candidates: &candidates,
            role,
            candidate_policy: case["candidate_policy"].as_str(),
            affinity_candidates: Some(&affinity_candidates),
            prefill_load_scale: case["prefill_load_scale"].as_f64(),
            load_weight: case["load_weight"].as_f64(),
            required_engine_type: None,
            excluded: Some(&excluded),
            required_dispatch_capability: None,
            req_id: None,
        };
        let mut tie_breaker = SeededTieBreaker::new(11);
        let outcome = select_authoritative_allocate_candidate(&context, &request, &mut tie_breaker)
            .unwrap_or_else(|| panic!("{} has no outcome", case["id"]));
        assert_eq!(
            (outcome.instance.id, outcome.endpoint.id),
            expected,
            "{}",
            case["id"]
        );
        assert_eq!(outcome.score, expected_score, "{} score", case["id"]);
        if expected != candidate {
            reselections += 1;
        }
    }
    assert!(
        reselections > 0,
        "fixture must contain at least one CAS-CHANGED re-selection"
    );
}
