// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p13: affinity scoring golden (`p13-affinity-scoring`).
//!
//! `fixtures/p13/affinity_scoring.json` freezes the reference results of
//! `_weighted_matched_tokens`, `_tier_hit_tokens`, `_matched_raw_for_endpoint`
//! and the strict hit-rate gate. The gate requires: strictly greater hit rate,
//! equal falls back, and `hit_rate_threshold=1` always declines.

use std::collections::BTreeMap;
use std::path::PathBuf;

use motor_scheduler::policy::kv_cache_affinity::{
    hit_rate_below_threshold_tokens, matched_raw_for_endpoint, tier_hit_tokens,
    weighted_matched_tokens, ConductorInstance, ConductorMatch,
};
use motor_scheduler::policy::request::TierHit;
use serde_json::Value;

fn fixture() -> Value {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p13/affinity_scoring.json");
    let text = std::fs::read_to_string(&path).expect("read affinity fixture");
    serde_json::from_str(&text).expect("parse affinity fixture")
}

fn dp_map(value: &Value) -> ConductorInstance {
    value
        .as_object()
        .expect("dp map")
        .iter()
        .map(|(key, raw)| (key.clone(), ConductorMatch::from_json(raw)))
        .collect()
}

#[test]
fn weighted_matched_tokens_match_the_reference() {
    let fixture = fixture();
    let cases = fixture["weighted_tokens"].as_array().expect("weighted");
    assert!(!cases.is_empty());
    for case in cases {
        let expected = case["expected"].as_i64().expect("expected");
        let actual = weighted_matched_tokens(
            &ConductorMatch::from_json(&case["match"]),
            case["block_size"].as_i64().expect("block size"),
            case["w_npu"].as_f64().expect("w_npu"),
            case["w_cpu"].as_f64().expect("w_cpu"),
            case["w_disk"].as_f64().expect("w_disk"),
        );
        assert_eq!(actual, expected, "case {case}");
    }
}

#[test]
fn tier_hit_tokens_match_the_reference() {
    let fixture = fixture();
    for case in fixture["tier_hits"].as_array().expect("tier hits") {
        let actual = tier_hit_tokens(
            &ConductorMatch::from_json(&case["match"]),
            case["block_size"].as_i64().expect("block size"),
        );
        let expected = if case["expected"].is_null() {
            None
        } else {
            Some(TierHit {
                hbm: case["expected"][0].as_i64().expect("hbm"),
                cpu: case["expected"][1].as_i64().expect("cpu"),
                disk: case["expected"][2].as_i64().expect("disk"),
            })
        };
        assert_eq!(actual, expected, "case {case}");
    }
}

#[test]
fn folded_engine_dps_match_the_reference() {
    let fixture = fixture();
    for case in fixture["folded"].as_array().expect("folded") {
        let (raw, rank) = matched_raw_for_endpoint(
            &dp_map(&case["dp"]),
            case["endpoint_id"].as_i64().expect("endpoint id"),
            case["fold"].as_bool().expect("fold"),
        );
        assert_eq!(
            raw,
            ConductorMatch::from_json(&case["expected_raw"]),
            "raw {case}"
        );
        assert_eq!(rank, case["expected_rank"].as_i64(), "rank {case}");
    }
}

#[test]
fn hit_rate_gate_is_strictly_greater_and_threshold_one_always_declines() {
    let fixture = fixture();
    for case in fixture["hit_rates"].as_array().expect("hit rates") {
        let matched: Vec<i64> = case["matched"]
            .as_array()
            .expect("matched")
            .iter()
            .map(|value| value.as_i64().expect("matched token"))
            .collect();
        let threshold = case["threshold"].as_f64().expect("threshold");
        assert_eq!(
            hit_rate_below_threshold_tokens(
                &matched,
                case["isl"].as_i64().expect("isl"),
                threshold
            ),
            case["below"].as_bool().expect("below"),
            "case {case}"
        );
    }
    // Explicit semantics: equality falls back and threshold 1 never passes.
    assert!(hit_rate_below_threshold_tokens(&[5], 10, 0.5));
    assert!(!hit_rate_below_threshold_tokens(&[6], 10, 0.5));
    assert!(hit_rate_below_threshold_tokens(&[10], 10, 1.0));
}

#[test]
fn conductor_match_parses_both_wire_shapes() {
    let matched = ConductorMatch::from_json(&serde_json::json!({"npu_end": 1}));
    assert_eq!(
        tier_hit_tokens(&matched, 16),
        Some(TierHit {
            hbm: 16,
            cpu: 0,
            disk: 0
        })
    );
    let _: BTreeMap<String, ConductorMatch> = dp_map(&serde_json::json!({"0": 1}));
}
