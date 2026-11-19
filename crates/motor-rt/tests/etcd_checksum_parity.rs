// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test etcd_checksum_parity`: CPython-repr checksum parity over 208 frozen
//! cases plus the 62 float-repr cases and the key/prefix helpers.

mod support;

use motor_rt::etcd::{
    calculate_checksum, key_with_namespace_and_job_name, prefix_range_end, Json, PersistentState,
};

fn parse_float_literal(value: &str) -> f64 {
    match value {
        "nan" => f64::NAN,
        "inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        other => other.parse::<f64>().expect("float literal"),
    }
}

#[test]
fn checksum_matches_the_frozen_python_reference_for_208_cases() {
    let document =
        Json::parse(&support::read_fixture("p4/etcd_checksum_cases.json")).expect("fixture json");
    let cases = match document.get("cases") {
        Some(Json::Array(cases)) => cases,
        _ => panic!("fixture has no cases array"),
    };
    assert!(cases.len() >= 200, "expected at least 200 cases");
    for case in cases {
        let id = case.get("id").and_then(Json::as_str).unwrap_or("?");
        let data = case.get("data").expect("data");
        let version = case.get("version").and_then(Json::as_i64).expect("version");
        let timestamp = match case.get("timestamp") {
            Some(Json::Float(value)) => *value,
            other => panic!("{id}: timestamp is not a float: {other:?}"),
        };
        let expected_items = case
            .get("expected_items_repr")
            .and_then(Json::as_str)
            .expect("expected_items_repr");
        let expected_timestamp = case
            .get("expected_timestamp_repr")
            .and_then(Json::as_str)
            .expect("expected_timestamp_repr");
        let expected_checksum = case
            .get("expected_checksum")
            .and_then(Json::as_str)
            .expect("expected_checksum");

        assert_eq!(data.python_items_repr(), expected_items, "{id}: items repr");
        assert_eq!(
            motor_rt::etcd::python_float_repr(timestamp),
            expected_timestamp,
            "{id}: timestamp repr"
        );
        assert_eq!(
            calculate_checksum(data, version, timestamp),
            expected_checksum,
            "{id}: checksum"
        );
    }
}

#[test]
fn persistent_state_round_trips_its_checksum() {
    let data = Json::parse(r#"{"a": 1, "b": true, "c": null, "d": "x"}"#).expect("json");
    let state = PersistentState::new(data.clone(), 7, 1_700_000_000.5);
    assert_eq!(state.calculate_checksum(), state.checksum);
    assert!(state.is_valid());

    let mut tampered = state.clone();
    tampered.version = 8;
    assert!(!tampered.is_valid());
}

#[test]
fn float_repr_matches_python_for_all_frozen_float_cases() {
    let document =
        Json::parse(&support::read_fixture("p4/etcd_checksum_cases.json")).expect("fixture json");
    let cases = match document.get("float_cases") {
        Some(Json::Array(cases)) => cases,
        _ => panic!("fixture has no float_cases array"),
    };
    assert!(!cases.is_empty());
    for case in cases {
        let literal = case.get("literal").and_then(Json::as_str).expect("literal");
        let expected = case
            .get("python_repr")
            .and_then(Json::as_str)
            .expect("python_repr");
        assert_eq!(
            motor_rt::etcd::python_float_repr(parse_float_literal(literal)),
            expected,
            "literal {literal}"
        );
    }
}

#[test]
fn keys_are_namespaced_like_python() {
    assert_eq!(
        key_with_namespace_and_job_name("ns", "job", "/key"),
        "ns/job/key"
    );
    assert_eq!(
        key_with_namespace_and_job_name("ns", "job", "ns/job/key"),
        "ns/job/key"
    );
    assert_eq!(
        key_with_namespace_and_job_name("ns", "job", "/ns/job/key"),
        "ns/job/ns/job/key"
    );
    assert_eq!(key_with_namespace_and_job_name("", "", "/key"), "//key");
    assert_eq!(
        key_with_namespace_and_job_name("ns", "job", "key"),
        "ns/jobkey"
    );
}

#[test]
fn prefix_range_end_increments_the_last_byte_in_place() {
    assert_eq!(prefix_range_end("/a"), b"/b".to_vec());
    assert_eq!(prefix_range_end("/ab"), b"/ac".to_vec());
    // Python encodes the prefix as UTF-8 and increments the last byte, even
    // when that produces an invalid UTF-8 sequence.
    assert_eq!(prefix_range_end("/a\u{00ff}"), vec![0x2f, 0x61, 0xc3, 0xc0]);
    assert_eq!(
        prefix_range_end("\u{00ff}\u{00ff}"),
        vec![0xc3, 0xbf, 0xc3, 0xc0]
    );
}
