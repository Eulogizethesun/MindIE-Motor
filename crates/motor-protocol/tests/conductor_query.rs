// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test conductor_query`: `/query` msgpack bytes frozen against Python.

use motor_protocol::{encode_query, ConductorQuery};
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
fn query_without_tenant_matches_bytes() {
    let golden = golden();
    let expected = base64(golden["conductor_query"].as_str().expect("conductor_query"));
    let actual = encode_query(&ConductorQuery::new("m", 16, vec![1, 2, 3]));
    assert_eq!(actual, expected);
}

#[test]
fn query_with_tenant_matches_bytes() {
    let golden = golden();
    let expected = base64(
        golden["conductor_query_tenant"]
            .as_str()
            .expect("conductor_query_tenant"),
    );
    let actual = encode_query(&ConductorQuery::new("m", 16, vec![1, 2, 3]).with_tenant("t1"));
    assert_eq!(actual, expected);
}
