// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Virtual request identity, request bodies and vLLM metrics parsing
//! (`virtual_inference/requesters.py`).

use motor_types::{DispatchProfile, PDRole};
use serde_json::{json, Value};

use super::spec::VirtualInferenceSpec;

/// Marker carried by every virtual request id.
pub const VIRTUAL_REQUEST_ID_MARKER: &str = "_virtual";
/// vLLM scheduler capacity-pressure metric name.
pub const WAITING_BY_REASON_METRIC: &str = "vllm:num_requests_waiting_by_reason";

/// Generate a virtual request id from a microsecond timestamp.
#[must_use]
pub fn generate_request_id(timestamp_micros: u64) -> String {
    format!("{timestamp_micros}{VIRTUAL_REQUEST_ID_MARKER}")
}

/// Build the `POST /v1/completions` body for one virtual request.
///
/// Layerwise-decode triggers carry the PD-aware KV transfer flags.
#[must_use]
pub fn build_completion_request(spec: &VirtualInferenceSpec) -> Value {
    let mut request = json!({
        "model": spec.model_name,
        "prompt": "1",
        "max_tokens": 1,
    });
    if spec.role == PDRole::Decode && spec.dispatch_profile == DispatchProfile::Trigger {
        request["kv_transfer_params"] = json!({
            "do_remote_decode": false,
            "do_remote_prefill": true,
            "do_virtual": true,
        });
    }
    request
}

/// Return the sum of vLLM capacity-waiting requests, or `None` when
/// unavailable.
#[must_use]
pub fn parse_capacity_waiting_requests(metrics_text: &str) -> Option<f64> {
    let mut capacity_waiting = 0.0;
    let mut found = false;
    for raw_line in metrics_text.lines() {
        let line = raw_line.trim();
        let prefix = format!("{WAITING_BY_REASON_METRIC}{{");
        let Some(rest) = line.strip_prefix(&prefix) else {
            continue;
        };
        let Some(labels_end) = rest.find('}') else {
            continue;
        };
        if !has_capacity_reason(&rest[..labels_end]) {
            continue;
        }
        let sample = rest[labels_end + 1..].trim();
        let first = sample.split_whitespace().next()?;
        let Ok(value) = first.parse::<f64>() else {
            return None;
        };
        if !value.is_finite() || value < 0.0 {
            return None;
        }
        capacity_waiting += value;
        found = true;
    }
    found.then_some(capacity_waiting)
}

/// Match the Python regex `(?:^|,)\s*reason="capacity"\s*(?:,|$)` on labels.
fn has_capacity_reason(labels: &str) -> bool {
    labels
        .split(',')
        .any(|part| part.trim() == "reason=\"capacity\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor_config::tls_config::TlsConfig;

    fn spec(role: PDRole, dispatch: DispatchProfile) -> VirtualInferenceSpec {
        VirtualInferenceSpec {
            instance_id: 1,
            endpoint_id: 0,
            host: "127.0.0.1".to_string(),
            port: 8000,
            role,
            engine_type: "vllm".to_string(),
            model_name: "model".to_string(),
            dispatch_profile: dispatch,
            tls_config: None::<TlsConfig>,
            enabled: true,
            npu_usage_threshold: 50,
            max_failure_count: 3,
            request_timeout_seconds: 5.0,
        }
    }

    #[test]
    fn request_id_is_timestamp_prefixed_with_virtual_marker() {
        assert_eq!(
            generate_request_id(1_700_000_000_000_000),
            "1700000000000000_virtual"
        );
    }

    #[test]
    fn layerwise_decode_trigger_adds_kv_transfer_params() {
        let request = build_completion_request(&spec(PDRole::Decode, DispatchProfile::Trigger));
        assert_eq!(request["model"], "model");
        assert_eq!(request["prompt"], "1");
        assert_eq!(request["max_tokens"], 1);
        assert_eq!(
            request["kv_transfer_params"],
            json!({
                "do_remote_decode": false,
                "do_remote_prefill": true,
                "do_virtual": true,
            })
        );
    }

    #[test]
    fn non_trigger_or_non_decode_requests_omit_kv_transfer_params() {
        for (role, dispatch) in [
            (PDRole::Prefill, DispatchProfile::Trigger),
            (PDRole::Decode, DispatchProfile::Handoff),
        ] {
            let request = build_completion_request(&spec(role, dispatch));
            assert!(request.get("kv_transfer_params").is_none());
        }
    }

    #[test]
    fn capacity_waiting_sums_only_capacity_reason_samples() {
        let metrics = "\
# HELP vllm:num_requests_waiting_by_reason
vllm:num_requests_waiting_by_reason{reason=\"capacity\",model=\"m\"} 2
vllm:num_requests_waiting_by_reason{reason=\"capacity\",model=\"n\"} 3
vllm:num_requests_waiting_by_reason{reason=\"other\"} 7
other_metric{reason=\"capacity\"} 9
";
        assert_eq!(parse_capacity_waiting_requests(metrics), Some(5.0));
    }

    #[test]
    fn capacity_waiting_returns_none_without_matching_samples() {
        assert_eq!(parse_capacity_waiting_requests(""), None);
        assert_eq!(
            parse_capacity_waiting_requests(
                "vllm:num_requests_waiting_by_reason{reason=\"other\"} 1\n"
            ),
            None
        );
        assert_eq!(
            parse_capacity_waiting_requests(
                "vllm:num_requests_waiting_by_reason{reason=\"capacity\"}\n"
            ),
            None
        );
    }

    #[test]
    fn capacity_waiting_rejects_malformed_or_negative_samples() {
        for sample in ["abc", "-1", "NaN", "inf"] {
            let metrics =
                format!("vllm:num_requests_waiting_by_reason{{reason=\"capacity\"}} {sample}\n");
            assert_eq!(parse_capacity_waiting_requests(&metrics), None, "{sample}");
        }
    }

    #[test]
    fn capacity_reason_requires_label_boundaries() {
        assert!(!has_capacity_reason(
            "model=\"x\",reason=\"capacity_extra\""
        ));
        assert!(!has_capacity_reason("myreason=\"capacity\""));
        assert!(has_capacity_reason("model=\"x\",reason=\"capacity\""));
        assert!(has_capacity_reason("reason=\"capacity\",model=\"x\""));
    }
}
