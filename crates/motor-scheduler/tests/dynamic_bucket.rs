// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p13: dynamic sequence buckets and the process-level circuit breaker.
//!
//! `fixtures/p13/dynamic_bucket.json` freezes the selector validation messages,
//! sigmoid values, bucket decisions, split resolution and deterministic bucket
//! assignment. The circuit-breaker section pins the reference defaults
//! (3 consecutive failures, 30 s base timeout) that the bucket path must honour.

use std::path::PathBuf;

use motor_config::coordinator::CircuitConfig;
use motor_coordinator_domain::circuit_breaker::CircuitBreakerManager;
use motor_scheduler::policy::dynamic_bucket::{
    DynamicBucketError, DynamicBucketPolicy, DynamicBucketSelector,
};
use motor_types::Instance;
use serde_json::Value;

fn fixture() -> Value {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p13/dynamic_bucket.json");
    let text = std::fs::read_to_string(&path).expect("read dynamic bucket fixture");
    serde_json::from_str(&text).expect("parse dynamic bucket fixture")
}

#[test]
fn selector_validation_messages_match_the_reference() {
    let fixture = fixture();
    for case in fixture["validation"].as_array().expect("validation") {
        let args = &case["args"];
        let result = DynamicBucketSelector::new(
            args["short_bucket_median"].as_i64().expect("short median"),
            args["long_bucket_median"].as_i64().expect("long median"),
            args["bucket_border"].as_i64().expect("border"),
            args["length_scale"].as_f64().expect("length scale"),
            args["load_scale"].as_f64().expect("load scale"),
            args["short_bucket_count"].as_i64().expect("short count"),
            args["long_bucket_count"].as_i64().expect("long count"),
        );
        if case["ok"].as_bool().expect("ok") {
            assert!(result.is_ok(), "case {case}");
            continue;
        }
        let error = result.expect_err("must fail");
        assert_eq!(error.to_string(), case["error"].as_str().expect("error"));
        assert!(matches!(
            error,
            DynamicBucketError::NonPositiveLoadScale
                | DynamicBucketError::InvalidLengths
                | DynamicBucketError::NegativeCounts
        ));
    }
}

#[test]
fn sigmoid_and_bucket_decisions_match_the_reference() {
    let fixture = fixture();
    for case in fixture["sigmoid"].as_array().expect("sigmoid") {
        let actual =
            DynamicBucketSelector::sigmoid_affinity(case["input"].as_f64().expect("input"));
        let expected = case["expected"].as_f64().expect("expected");
        assert!(
            (actual - expected).abs() <= 1e-12 * expected.abs().max(1.0),
            "sigmoid {case}: {actual} != {expected}"
        );
    }
    for case in fixture["select_bucket"].as_array().expect("select_bucket") {
        let mut selector =
            DynamicBucketSelector::new(1024, 4096, 2048, 1.0, 4.0, 0, 0).expect("selector");
        selector.short_bucket_load = case["short_load"].as_f64().expect("short load");
        selector.long_bucket_load = case["long_load"].as_f64().expect("long load");
        assert_eq!(
            selector.select_bucket(case["length"].as_i64().expect("length")),
            case["expected"].as_u64().expect("expected") as u8,
            "case {case}"
        );
    }
}

#[test]
fn bucket_split_and_assignment_match_the_reference() {
    let fixture = fixture();
    for case in fixture["split"].as_array().expect("split") {
        assert_eq!(
            DynamicBucketPolicy::resolve_short_bucket_count(
                case["total_count"].as_u64().expect("total") as usize,
                case["short_count"].as_i64().expect("short"),
                case["long_count"].as_i64().expect("long"),
            ),
            case["expected"].as_u64().expect("expected") as usize,
            "case {case}"
        );
    }
    for case in fixture["build"].as_array().expect("build") {
        let instances: Vec<Instance> = case["instances"]
            .as_array()
            .expect("instances")
            .iter()
            .map(|document| serde_json::from_value(document.clone()).expect("instance"))
            .collect();
        let buckets = DynamicBucketPolicy::build_bucket_endpoints(
            &instances,
            case["short_count"].as_i64().expect("short count"),
            case["long_count"].as_i64().expect("long count"),
        );
        let actual: Vec<(i64, i64, u8)> = buckets
            .iter()
            .map(|bucket| (bucket.instance.id, bucket.endpoint.id, bucket.bucket))
            .collect();
        let expected: Vec<(i64, i64, u8)> = case["expected"]
            .as_array()
            .expect("expected")
            .iter()
            .map(|item| {
                (
                    item[0].as_i64().expect("instance"),
                    item[1].as_i64().expect("endpoint"),
                    item[2].as_u64().expect("bucket") as u8,
                )
            })
            .collect();
        assert_eq!(actual, expected, "case {case}");
    }
}

#[test]
fn three_failures_trip_the_process_breaker_for_thirty_seconds() {
    let fixture = fixture();
    let breaker_fixture = &fixture["circuit_breaker"];
    let config = CircuitConfig::default();
    assert_eq!(
        config.failure_threshold,
        breaker_fixture["failure_threshold"]
            .as_i64()
            .expect("threshold")
    );
    assert_eq!(
        config.base_timeout_s,
        breaker_fixture["base_timeout_s"]
            .as_f64()
            .expect("base timeout")
    );

    let mut breaker = CircuitBreakerManager::new(config);
    assert_eq!(breaker.process_failure(1), (false, 0.0));
    assert_eq!(breaker.process_failure(1), (false, 0.0));
    assert!(!breaker.is_open(1));
    let (tripped, timeout) = breaker.process_failure(1);
    assert!(tripped);
    assert_eq!(timeout, 30.0);
    assert!(breaker.is_open(1));
    // Another instance is unaffected (the breaker is per instance).
    assert_eq!(breaker.process_failure(2), (false, 0.0));
    assert!(!breaker.is_open(2));
    assert!(breaker.auto_recover(1));
    assert!(!breaker.is_open(1));

    // An open instance is excluded from the bucket selection.
    let instances: Vec<Instance> = serde_json::from_value(serde_json::json!([
        {
            "job_name": "j1", "model_name": "m", "id": 1, "role": "decode",
            "endpoints": {"10.0.0.1": {"0": {"id": 0, "ip": "10.0.0.1", "business_port": "8000",
                "workload": {"active_tokens": 5.0}}}}
        },
        {
            "job_name": "j2", "model_name": "m", "id": 2, "role": "decode",
            "endpoints": {"10.0.0.2": {"0": {"id": 0, "ip": "10.0.0.2", "business_port": "8000",
                "workload": {"active_tokens": 6.0}}}}
        }
    ]))
    .expect("instances");
    let mut breaker = CircuitBreakerManager::new(CircuitConfig::default());
    breaker.process_failure(1);
    breaker.process_failure(1);
    let (tripped, _) = breaker.process_failure(1);
    assert!(tripped);
    let is_blocked = |instance_id: i64| breaker.is_open(instance_id);
    let mut selector = DynamicBucketSelector::default_selector().expect("selector");
    let selected = DynamicBucketPolicy::select_endpoint_from_list_filtered(
        &instances,
        128,
        &mut selector,
        Some(&is_blocked),
    )
    .expect("a non-blocked instance must win");
    assert_eq!(selected.0.id, 2);
}
