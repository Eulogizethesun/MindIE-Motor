// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test workload_calc`: demand / committed workload contract for p11.
//!
//! Expectations are ported from the frozen Python implementation
//! `domain/workload_calculator.py` (tag `python-reference`).

use std::collections::BTreeMap;

use motor_coordinator_domain::workload_calculator::{
    calculate_committed_workload, calculate_demand_workload, ImageDimensionProbe, WorkloadError,
};
use motor_types::{PDRole, RequestInfo};
use serde_json::{json, Value};

struct Dimensions {
    size: Result<(u32, u32), String>,
}

impl ImageDimensionProbe for Dimensions {
    fn image_size(&self, _image_url: &str) -> Result<(u32, u32), String> {
        self.size.clone()
    }
}

fn request(req_len: i64, req_data: Value, token_ids: Option<Vec<i64>>) -> RequestInfo {
    RequestInfo {
        req_id: "req".to_string(),
        req_data,
        req_len,
        token_ids,
        api: "/v1/chat/completions".to_string(),
        entry_api: String::new(),
        recompute_engine_mode: None,
        client_expects_token_ids: false,
        client_expects_chat_shape: false,
        state: Default::default(),
        status: BTreeMap::new(),
        trace_obj: Value::Null,
        prompt_tokens_details: Value::Null,
        prompt_token_ids: Vec::new(),
        cached_token_ids: Vec::new(),
        scheduling_constraint: None,
        agent_hint_info: Value::Null,
    }
}

fn dimensions(width: u32, height: u32) -> Dimensions {
    Dimensions {
        size: Ok((width, height)),
    }
}

#[test]
fn committed_workload_is_max_zero_isl_minus_matched() {
    assert_eq!(
        calculate_committed_workload(PDRole::Prefill, 100.0, 30.0).active_tokens,
        70.0
    );
    assert_eq!(
        calculate_committed_workload(PDRole::Union, 100.0, 0.0).active_tokens,
        100.0
    );
    assert_eq!(
        calculate_committed_workload(PDRole::Prefill, 10.0, 50.0).active_tokens,
        0.0
    );
    assert_eq!(
        calculate_committed_workload(PDRole::Prefill, -3.0, 5.0).active_tokens,
        0.0
    );
    assert_eq!(
        calculate_committed_workload(PDRole::Decode, 20.0, 5.0).active_tokens,
        15.0
    );
}

#[test]
fn prefill_and_union_use_token_ids_then_the_legacy_heuristic() {
    let with_ids = request(400, json!({}), Some(vec![7, 8, 9]));
    assert_eq!(
        calculate_demand_workload(PDRole::Prefill, &with_ids, &dimensions(1, 1))
            .expect("no image")
            .active_tokens,
        3.0
    );
    let legacy = request(400, json!({}), None);
    let expected = 400.0 / 4.0 * 0.0345 + 120.0745;
    for role in [PDRole::Prefill, PDRole::Union] {
        let value = calculate_demand_workload(role, &legacy, &dimensions(1, 1))
            .expect("no image")
            .active_tokens;
        assert!((value - expected).abs() < 1e-9, "{role:?}");
    }
}

#[test]
fn decode_uses_request_length() {
    let req = request(37, json!({}), None);
    assert_eq!(
        calculate_demand_workload(PDRole::Decode, &req, &dimensions(1, 1))
            .expect("no image")
            .active_tokens,
        37.0
    );
}

#[test]
fn encode_counts_ceiling_image_patches_and_video_tokens() {
    let req = request(
        10,
        json!({
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA"}},
                    {"type": "video_url", "video_url": {"url": "v"}}
                ]
            }]
        }),
        None,
    );
    // ceil(96/32)=3, ceil(64/32)=2 -> 6 patches; video 10 * 32 = 320.
    assert_eq!(
        calculate_demand_workload(PDRole::Encode, &req, &dimensions(96, 64))
            .expect("probe")
            .active_tokens,
        6.0 + 320.0
    );
}

#[test]
fn encode_probe_failure_is_reported() {
    let req = request(
        10,
        json!({"messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "broken"}}
        ]}]}),
        None,
    );
    let failing = Dimensions {
        size: Err("not an image".to_string()),
    };
    assert_eq!(
        calculate_demand_workload(PDRole::Encode, &req, &failing),
        Err(WorkloadError::Image("not an image".to_string()))
    );
}
