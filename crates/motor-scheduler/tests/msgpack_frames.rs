// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 1: frozen wire bytes for every scheduler request type.
//!
//! The expected frames come from the frozen Python reference
//! (`ZMQMessageSerializer`, tag `python-reference`) and are compared byte for
//! byte. This is deliberately **not** a round-trip test: each request type must
//! produce at least two frames (main + zero-copy auxiliary) and the frames must
//! equal the reference bytes exactly.

use std::path::PathBuf;

use motor_protocol::{decode_msgvalue, MsgValue, SchedulerRequest, SchedulerResponse};
use motor_scheduler::runtime::zmq_protocol::{SchedulerRequestType, SchedulerSerializer};
use serde_json::Value;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p12/frames.json")
}

fn from_hex(text: &str) -> Vec<u8> {
    assert!(
        text.len().is_multiple_of(2),
        "hex length must be even: {text}"
    );
    (0..text.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&text[index..index + 2], 16)
                .unwrap_or_else(|_| panic!("invalid hex byte in {text}"))
        })
        .collect()
}

fn frames_from_json(value: &Value) -> Vec<Vec<u8>> {
    value
        .as_array()
        .expect("frames_hex is an array")
        .iter()
        .map(|frame| from_hex(frame.as_str().expect("frame is a string")))
        .collect()
}

fn data_from_json(value: &Value) -> Option<MsgValue> {
    value
        .as_str()
        .map(|hex| decode_msgvalue(&from_hex(hex)).expect("data_msgpack_hex decodes"))
}

#[test]
fn request_frames_match_the_frozen_reference() {
    let text = std::fs::read_to_string(fixture_path()).expect("read fixtures/p12/frames.json");
    let fixture: Value = serde_json::from_str(&text).expect("parse fixture");
    let reference = &fixture["reference"];
    assert!(
        reference["git_commit"]
            .as_str()
            .is_some_and(|commit| !commit.is_empty()),
        "fixture must name the frozen Python commit"
    );
    let threshold = reference["zero_copy_threshold"]
        .as_u64()
        .expect("zero_copy_threshold") as usize;
    let serializer = SchedulerSerializer::new(threshold);

    let requests = fixture["requests"].as_array().expect("requests array");
    assert_eq!(
        requests.len(),
        SchedulerRequestType::ALL.len(),
        "every request type needs a frozen sample"
    );

    let mut seen = Vec::new();
    for case in requests {
        let request_type = case["request_type"].as_str().expect("request_type");
        let request_id = case["request_id"].as_str().expect("request_id");
        let data = data_from_json(&case["data_msgpack_hex"]).expect("request data");
        let expected = frames_from_json(&case["frames_hex"]);
        assert!(
            expected.len() >= 2,
            "request type {request_type} must exercise zero-copy ({} frames)",
            expected.len()
        );

        let request = SchedulerRequest {
            request_type: request_type.to_string(),
            request_id: request_id.to_string(),
            data,
        };
        let actual = serializer.serialize_request(&request);
        assert_eq!(
            actual.len(),
            expected.len(),
            "frame count for {request_type}"
        );
        for (index, (actual_frame, expected_frame)) in
            actual.iter().zip(expected.iter()).enumerate()
        {
            assert_eq!(
                actual_frame, expected_frame,
                "frame {index} bytes for {request_type}"
            );
        }
        seen.push(request_type.to_string());
    }
    seen.sort();
    let mut expected_types: Vec<String> = SchedulerRequestType::ALL
        .iter()
        .map(|kind| kind.as_str().to_string())
        .collect();
    expected_types.sort();
    assert_eq!(seen, expected_types);
}

#[test]
fn response_frames_match_the_frozen_reference() {
    let text = std::fs::read_to_string(fixture_path()).expect("read fixtures/p12/frames.json");
    let fixture: Value = serde_json::from_str(&text).expect("parse fixture");
    let threshold = fixture["reference"]["zero_copy_threshold"]
        .as_u64()
        .expect("zero_copy_threshold") as usize;
    let serializer = SchedulerSerializer::new(threshold);

    let responses = fixture["responses"].as_array().expect("responses array");
    assert!(responses.len() >= 3, "null/error/zero-copy responses");
    for case in responses {
        let response_type = case["response_type"].as_str().expect("response_type");
        let request_id = case["request_id"].as_str().expect("request_id");
        let data = data_from_json(&case["data_msgpack_hex"]);
        let error = case["error"].as_str().map(str::to_string);
        let expected = frames_from_json(&case["frames_hex"]);
        let response = SchedulerResponse {
            response_type: response_type.to_string(),
            request_id: request_id.to_string(),
            data,
            error,
        };
        let actual = serializer.serialize_response(&response);
        assert_eq!(
            actual.len(),
            expected.len(),
            "frame count for response {response_type}"
        );
        for (index, (actual_frame, expected_frame)) in
            actual.iter().zip(expected.iter()).enumerate()
        {
            assert_eq!(
                actual_frame, expected_frame,
                "frame {index} bytes for response {response_type}"
            );
        }
    }
}
