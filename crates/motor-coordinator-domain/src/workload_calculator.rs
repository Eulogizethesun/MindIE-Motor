// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Demand workload scoring from role and request shape
//! (`domain/workload_calculator.py`).
//!
//! Two entry points, each with a frozen contract:
//!
//! * [`calculate_demand_workload`] — non-affinity allocation paths. P/U use the
//!   real prompt token count when available, otherwise the legacy byte-length
//!   heuristic `len / 4 * 0.0345 + 120.0745`; D uses `req_len`; E sums image
//!   patch counts (`ceil(h/32) * ceil(w/32)`, video = `req_len * 32`).
//! * [`calculate_committed_workload`] — the authoritative post-affinity ledger
//!   value, `max(0, isl - matched_tokens)`, with `matched` clamped into
//!   `[0, isl]`.
//!
//! Image probing is I/O (PIL / file reads in Python), so it is a
//! [`ImageDimensionProbe`] port; the concrete implementation lands with the
//! coordinator API surface (p17) and can reuse `motor-types::image`.

use motor_types::{PDRole, RequestInfo, Workload};
use serde_json::Value;

/// Image dimension source used by encode-role demand scoring.
///
/// Python raises when an image cannot be parsed; the port keeps that contract
/// with `Err`, so callers can decide whether the request fails or degrades.
pub trait ImageDimensionProbe {
    /// Return `(width, height)` for a data URI, file URI or local path.
    fn image_size(&self, image_url: &str) -> Result<(u32, u32), String>;
}

/// Demand-workload failure (encode role only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkloadError {
    /// Image dimensions could not be resolved; the message is the probe error.
    Image(String),
}

impl std::fmt::Display for WorkloadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Image(message) => write!(formatter, "image probe failed: {message}"),
        }
    }
}

impl std::error::Error for WorkloadError {}

/// Compute demand workload for the non-affinity allocation path.
pub fn calculate_demand_workload(
    role: PDRole,
    req_info: &RequestInfo,
    probe: &dyn ImageDimensionProbe,
) -> Result<Workload, WorkloadError> {
    let active_tokens = match role {
        PDRole::Encode => encode_score(req_info, probe)?,
        PDRole::Prefill | PDRole::Union => prefill_load_score(req_info),
        PDRole::Decode => req_info.req_len as f64,
    };
    Ok(Workload { active_tokens })
}

/// Authoritative compute load after the final affinity endpoint selection.
///
/// P/U commit `isl - matched_tokens` (KV reuse reduces remaining prefill
/// compute); non-affinity paths pass `matched_tokens = 0`, i.e. commit `isl`.
/// Other roles are defensive: the value is still `max(0, isl - matched)`.
#[must_use]
pub fn calculate_committed_workload(role: PDRole, isl: f64, matched_tokens: f64) -> Workload {
    let _ = role;
    let isl = if isl.is_nan() { 0.0 } else { isl.max(0.0) };
    let matched = if matched_tokens.is_nan() {
        0.0
    } else {
        matched_tokens.max(0.0)
    }
    .min(isl);
    Workload {
        active_tokens: isl - matched,
    }
}

fn prefill_load_score(req_info: &RequestInfo) -> f64 {
    match req_info.token_ids.as_deref() {
        Some(ids) if !ids.is_empty() => ids.len() as f64,
        _ => prefill_scores(req_info.req_len),
    }
}

fn prefill_scores(request_length: i64) -> f64 {
    let length_score = request_length as f64 / 4.0;
    length_score * 0.0345 + 120.0745
}

fn encode_score(
    req_info: &RequestInfo,
    probe: &dyn ImageDimensionProbe,
) -> Result<f64, WorkloadError> {
    let messages = match req_info.req_data.get("messages") {
        Some(Value::Array(messages)) if !messages.is_empty() => messages,
        _ => return Ok(0.0),
    };
    let mut mul_token = 0.0_f64;
    for message in messages {
        let Value::Object(message) = message else {
            continue;
        };
        let Some(Value::Array(content)) = message.get("content") else {
            continue;
        };
        for content_item in content {
            let Value::Object(content_item) = content_item else {
                continue;
            };
            let content_type = match content_item.get("type") {
                Some(Value::String(value)) if !value.is_empty() => value.as_str(),
                _ => continue,
            };
            match content_type {
                "image_url" => {
                    let url = match content_item.get("image_url") {
                        Some(Value::Object(image)) => {
                            image.get("url").and_then(Value::as_str).unwrap_or_default()
                        }
                        None => "",
                        Some(other) => {
                            return Err(WorkloadError::Image(format!(
                                "image_url is not an object: {other}"
                            )))
                        }
                    };
                    let (width, height) = probe.image_size(url).map_err(WorkloadError::Image)?;
                    mul_token += f64::from(height.div_ceil(32)) * f64::from(width.div_ceil(32));
                }
                "video_url" => {
                    mul_token += req_info.req_len as f64 * 32.0;
                }
                _ => {}
            }
        }
    }
    Ok(mul_token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FakeProbe {
        size: Result<(u32, u32), String>,
    }

    impl ImageDimensionProbe for FakeProbe {
        fn image_size(&self, _image_url: &str) -> Result<(u32, u32), String> {
            self.size.clone()
        }
    }

    fn request(req_len: i64, req_data: Value, token_ids: Option<Vec<i64>>) -> RequestInfo {
        RequestInfo {
            req_id: "r".to_string(),
            req_data,
            req_len,
            token_ids,
            api: "/v1/chat/completions".to_string(),
            entry_api: String::new(),
            recompute_engine_mode: None,
            client_expects_token_ids: false,
            client_expects_chat_shape: false,
            state: Default::default(),
            status: std::collections::BTreeMap::new(),
            trace_obj: Value::Null,
            prompt_tokens_details: Value::Null,
            prompt_token_ids: Vec::new(),
            cached_token_ids: Vec::new(),
            scheduling_constraint: None,
            agent_hint_info: Value::Null,
        }
    }

    fn probe_ok(width: u32, height: u32) -> FakeProbe {
        FakeProbe {
            size: Ok((width, height)),
        }
    }

    #[test]
    fn committed_workload_clamps_negative_and_excess_matched_tokens() {
        let original = calculate_committed_workload(PDRole::Prefill, 100.0, 30.0);
        assert_eq!(original.active_tokens, 70.0);
        let negative = calculate_committed_workload(PDRole::Union, -5.0, 30.0);
        assert_eq!(negative.active_tokens, 0.0);
        let excess = calculate_committed_workload(PDRole::Prefill, 50.0, 500.0);
        assert_eq!(excess.active_tokens, 0.0);
        let negative_matched = calculate_committed_workload(PDRole::Prefill, 50.0, -10.0);
        assert_eq!(negative_matched.active_tokens, 50.0);
        let non_pu = calculate_committed_workload(PDRole::Decode, 20.0, 5.0);
        assert_eq!(non_pu.active_tokens, 15.0);
    }

    #[test]
    fn prefill_uses_token_ids_then_legacy_heuristic() {
        let with_ids = request(400, json!({}), Some(vec![1, 2, 3]));
        assert_eq!(
            calculate_demand_workload(PDRole::Prefill, &with_ids, &probe_ok(1, 1))
                .expect("no image")
                .active_tokens,
            3.0
        );
        let without_ids = request(400, json!({}), None);
        let expected = (400.0 / 4.0) * 0.0345 + 120.0745;
        assert!(
            (calculate_demand_workload(PDRole::Prefill, &without_ids, &probe_ok(1, 1))
                .expect("no image")
                .active_tokens
                - expected)
                .abs()
                < 1e-9
        );
        // Union shares the prefill demand branch.
        assert_eq!(
            calculate_demand_workload(PDRole::Union, &without_ids, &probe_ok(1, 1))
                .expect("no image")
                .active_tokens,
            expected
        );
        // Empty token id list falls back to the heuristic.
        let empty_ids = request(400, json!({}), Some(Vec::new()));
        assert!(
            (calculate_demand_workload(PDRole::Prefill, &empty_ids, &probe_ok(1, 1))
                .expect("no image")
                .active_tokens
                - expected)
                .abs()
                < 1e-9
        );
    }

    #[test]
    fn decode_uses_request_length() {
        let request = request(37, json!({}), None);
        assert_eq!(
            calculate_demand_workload(PDRole::Decode, &request, &probe_ok(1, 1))
                .expect("no image")
                .active_tokens,
            37.0
        );
    }

    #[test]
    fn encode_counts_image_patches_and_video_length() {
        let request = request(
            11,
            json!({
                "messages": [
                    {"role": "user", "content": [
                        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA"}},
                        {"type": "video_url", "video_url": {"url": "v"}},
                        {"type": "text", "text": "hi"}
                    ]},
                    {"role": "user", "content": "plain"}
                ]
            }),
            None,
        );
        // ceil(64/32) * ceil(96/32) = 2 * 3 = 6 patches; video = 11 * 32 = 352.
        let workload = calculate_demand_workload(PDRole::Encode, &request, &probe_ok(96, 64))
            .expect("probe ok");
        assert_eq!(workload.active_tokens, 6.0 + 352.0);
    }

    #[test]
    fn encode_without_messages_is_zero_and_probe_errors_propagate() {
        let empty = request(10, json!({}), None);
        assert_eq!(
            calculate_demand_workload(PDRole::Encode, &empty, &probe_ok(1, 1))
                .expect("no image")
                .active_tokens,
            0.0
        );
        let broken = request(
            10,
            json!({"messages": [{"role": "user", "content": [
                {"type": "image_url", "image_url": {"url": "nope"}}
            ]}]}),
            None,
        );
        let failing = FakeProbe {
            size: Err("not an image".to_string()),
        };
        assert_eq!(
            calculate_demand_workload(PDRole::Encode, &broken, &failing),
            Err(WorkloadError::Image("not an image".to_string()))
        );
    }
}
