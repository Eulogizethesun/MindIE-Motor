// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test topics`: the three frozen PUB/SUB topics.

use motor_protocol::{AGENT_STATUS_TOPIC, CIRCUIT_BREAKER_TOPIC, INSTANCE_CHANGE_TOPIC};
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
fn topics_match_python_reference() {
    let golden = golden();
    let topics = golden["topics"].as_object().expect("topics map");
    assert_eq!(
        base64(topics["INSTANCE_CHANGE_TOPIC"].as_str().unwrap()),
        INSTANCE_CHANGE_TOPIC
    );
    assert_eq!(
        base64(topics["CIRCUIT_BREAKER_TOPIC"].as_str().unwrap()),
        CIRCUIT_BREAKER_TOPIC
    );
    assert_eq!(
        base64(topics["AGENT_STATUS_TOPIC"].as_str().unwrap()),
        AGENT_STATUS_TOPIC
    );
}

#[test]
fn agent_status_topic_is_present() {
    assert_eq!(AGENT_STATUS_TOPIC, b"agent_status");
    assert!(AGENT_STATUS_TOPIC.starts_with(b"agent"));
}
