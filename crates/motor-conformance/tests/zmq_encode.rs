// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test zmq_encode`: scheduler structs must produce msgspec-identical bytes.
//!
//! Two invariants are asserted explicitly:
//! 1. `None` fields are encoded as `nil` and never omitted.
//! 2. Map key order follows the struct declaration order.

use motor_protocol::{
    decode_msgvalue, deserialize_request, deserialize_response, serialize_request,
    serialize_response, MsgValue, SchedulerRequest, SchedulerResponse, ZERO_COPY_REF_KEY,
};
use serde_json::Value;
use std::path::Path;

fn golden() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p2/golden.json");
    let raw = std::fs::read_to_string(path).expect("read p2 golden.json");
    serde_json::from_str(&raw).expect("parse p2 golden.json")
}

fn base64(text: &str) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        if byte == b'=' || byte.is_ascii_whitespace() {
            continue;
        }
        let value = TABLE
            .iter()
            .position(|candidate| *candidate == byte)
            .unwrap_or_else(|| panic!("invalid base64 byte {byte}")) as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    out
}

fn small_data() -> MsgValue {
    MsgValue::Map(vec![
        ("a".to_string(), MsgValue::UInt(1)),
        ("b".to_string(), MsgValue::Nil),
        (
            "c".to_string(),
            MsgValue::Array(vec![MsgValue::UInt(1), MsgValue::UInt(2)]),
        ),
        (
            "d".to_string(),
            MsgValue::Map(vec![("x".to_string(), MsgValue::Str("y".to_string()))]),
        ),
    ])
}

#[test]
fn request_small_matches_msgspec_bytes() {
    let golden = golden();
    let expected = base64(golden["request_small"].as_str().expect("request_small"));
    let request = SchedulerRequest {
        request_type: "get_available_instances".to_string(),
        request_id: "r1".to_string(),
        data: small_data(),
    };
    let frames = serialize_request(&request);
    assert_eq!(frames.len(), 1, "no zero-copy frame for small data");
    assert_eq!(frames[0], expected);
    assert_eq!(deserialize_request(&frames).expect("roundtrip"), request);
}

#[test]
fn response_null_includes_nil_fields() {
    let golden = golden();
    let expected = base64(golden["response_null"].as_str().expect("response_null"));
    let response = SchedulerResponse {
        response_type: "success".to_string(),
        request_id: "r1".to_string(),
        data: None,
        error: None,
    };
    let frames = serialize_response(&response);
    assert_eq!(frames.len(), 1);
    assert_eq!(
        frames[0], expected,
        "None fields must encode as nil, not be skipped"
    );

    let decoded = decode_msgvalue(&frames[0]).expect("decode response frame");
    let entries = decoded.as_map().expect("response is a map");
    let keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["response_type", "request_id", "data", "error"]);
    assert_eq!(entries[2].1, MsgValue::Nil);
    assert_eq!(entries[3].1, MsgValue::Nil);
}

#[test]
fn response_error_matches_msgspec_bytes() {
    let golden = golden();
    let expected = base64(golden["response_error"].as_str().expect("response_error"));
    let response = SchedulerResponse {
        response_type: "error".to_string(),
        request_id: "r2".to_string(),
        data: None,
        error: Some("boom".to_string()),
    };
    let frames = serialize_response(&response);
    assert_eq!(frames[0], expected);
    assert_eq!(deserialize_response(&frames).expect("roundtrip"), response);
}

#[test]
fn response_data_matches_msgspec_bytes() {
    let golden = golden();
    let expected = base64(golden["response_data"].as_str().expect("response_data"));
    let response = SchedulerResponse {
        response_type: "success".to_string(),
        request_id: "r3".to_string(),
        data: Some(MsgValue::Map(vec![(
            "k".to_string(),
            MsgValue::Array(vec![
                MsgValue::UInt(1),
                MsgValue::UInt(2),
                MsgValue::UInt(3),
            ]),
        )])),
        error: None,
    };
    let frames = serialize_response(&response);
    assert_eq!(frames[0], expected);
    assert_eq!(deserialize_response(&frames).expect("roundtrip"), response);
}

#[test]
fn large_list_moves_to_aux_frame_and_roundtrips() {
    let big: Vec<MsgValue> = (0..600).map(MsgValue::UInt).collect();
    let request = SchedulerRequest {
        request_type: "x".to_string(),
        request_id: "r4".to_string(),
        data: MsgValue::Map(vec![
            ("big".to_string(), MsgValue::Array(big)),
            (
                "small".to_string(),
                MsgValue::Array(vec![MsgValue::UInt(1), MsgValue::UInt(2)]),
            ),
        ]),
    };
    let frames = serialize_request(&request);
    assert_eq!(
        frames.len(),
        2,
        "payload > 1024 bytes must use the aux frame"
    );
    let main = decode_msgvalue(&frames[0]).expect("decode main frame");
    let data = main.as_map().expect("request map")[2]
        .1
        .as_map()
        .expect("data map");
    let big_entry = data
        .iter()
        .find(|(key, _)| key == "big")
        .map(|(_, value)| value)
        .expect("big entry");
    let reference = big_entry.as_map().expect("ref map");
    assert_eq!(reference[0].0, ZERO_COPY_REF_KEY);
    assert_eq!(reference[0].1, MsgValue::UInt(0));
    assert_eq!(deserialize_request(&frames).expect("roundtrip"), request);
}

#[test]
fn golden_request_zero_copy_case_is_single_frame() {
    // The Python reference only moves dict/list values; a long string stays inline.
    let golden = golden();
    let expected = base64(
        golden["request_zero_copy"]
            .as_str()
            .expect("request_zero_copy"),
    );
    let request = SchedulerRequest {
        request_type: "x".to_string(),
        request_id: "r4".to_string(),
        data: MsgValue::Map(vec![
            ("blob".to_string(), MsgValue::Str("x".repeat(1100))),
            (
                "small".to_string(),
                MsgValue::Array(vec![MsgValue::UInt(1), MsgValue::UInt(2)]),
            ),
        ]),
    };
    let frames = serialize_request(&request);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0], expected);
}
