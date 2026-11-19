// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p7 `vllm_event_map_golden` — kv-conductor's vLLM KV-event decoding must
//! match msgspec typed-decode semantics on the frozen fixture
//! (`scripts/gen_p7_vllm_event_golden.py`).

use std::path::PathBuf;

use kv_conductor::events::decode_vllm_event_batch;
use serde_json::Value;

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p7/vllm_event_map_golden.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    serde_json::from_str(&text).expect("invalid vllm event golden")
}

fn decode_hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "odd-length hex payload");
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("hex"))
        .collect()
}

#[test]
fn decoding_matches_msgspec_typed_decode() {
    let document = fixture();
    let cases = document["cases"].as_array().expect("cases");
    assert!(
        cases.len() >= 10,
        "fixture must cover map/array/strict cases"
    );
    let mut decoded = 0;
    let mut rejected = 0;
    for case in cases {
        let id = case["id"].as_str().expect("id");
        let payload = decode_hex(case["payload_hex"].as_str().expect("payload"));
        let expect = case["expect"].as_str().expect("expect");
        let result = decode_vllm_event_batch(&payload);
        match expect {
            "error" => {
                assert!(result.is_none(), "{id}: expected a decode error");
                rejected += 1;
            }
            "decoded" => {
                let batch = result.unwrap_or_else(|| panic!("{id}: expected a decoded batch"));
                let value = serde_json::to_value(&batch).expect("serialize batch");
                assert_eq!(value["dp_rank"], case["dp_rank"], "{id}: dp_rank");
                assert_eq!(value["events"], case["events"], "{id}: events");
                if let Some(divergence) = case.get("reference_divergence").and_then(Value::as_str) {
                    assert_eq!(
                        divergence, "forward_compat_ignored",
                        "{id}: only the documented forward-compat divergence is allowed"
                    );
                }
                decoded += 1;
            }
            other => panic!("{id}: unknown expect {other:?}"),
        }
    }
    assert!(decoded >= 10, "decoded cases: {decoded}");
    assert!(rejected >= 5, "rejected cases: {rejected}");
}

#[test]
fn unknown_fields_and_nil_optionals_are_tolerated() {
    let document = fixture();
    let cases = document["cases"].as_array().expect("cases");
    for id in ["map-extra-unknown-key", "map-block-stored-nil-optionals"] {
        let case = cases
            .iter()
            .find(|case| case["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("missing case {id}"));
        let payload = decode_hex(case["payload_hex"].as_str().expect("payload"));
        assert!(
            decode_vllm_event_batch(&payload).is_some(),
            "{id} must decode"
        );
    }
}
