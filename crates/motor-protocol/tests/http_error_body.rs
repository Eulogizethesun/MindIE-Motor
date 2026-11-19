// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test http_error_body`: the two error envelopes are byte-identical.

use motor_protocol::{detail_body, error_body};
use serde_json::Value;

fn golden() -> Value {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p2/golden.json");
    let raw = std::fs::read_to_string(path).expect("read p2 golden.json");
    serde_json::from_str(&raw).expect("parse p2_golden.json")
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

#[test]
fn detail_body_matches_fastapi_shape() {
    let golden = golden();
    let expected = base64(
        golden["http_detail_body"]
            .as_str()
            .expect("http_detail_body"),
    );
    assert_eq!(detail_body("not found"), expected);
    assert_eq!(
        detail_body("not found"),
        br#"{"detail":"not found"}"#.to_vec()
    );
}

#[test]
fn error_body_keeps_message_type_code_order() {
    let golden = golden();
    let expected = base64(golden["http_error_body"].as_str().expect("http_error_body"));
    let actual = error_body("boom", "upstream_http_error", 500);
    assert_eq!(actual, expected);
    assert_eq!(
        actual,
        br#"{"error":{"message":"boom","type":"upstream_http_error","code":500}}"#.to_vec()
    );
}

#[test]
fn escaping_matches_python_json() {
    assert_eq!(detail_body("a\"b\n"), br#"{"detail":"a\"b\n"}"#.to_vec());
}
