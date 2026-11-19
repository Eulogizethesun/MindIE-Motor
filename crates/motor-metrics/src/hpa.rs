// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! HPA autoscaling metric contract (`hpa_contract.py`).
//!
//! K8s External Metrics names conventionally avoid `:`, so the contract
//! metrics are exposed twice on `/metrics`: once under the canonical
//! `motor:` / `vllm:` name and once under a colon-free alias (`:` → `_`).

/// Canonical names that form the HPA contract. Histogram-derived gauges
/// (`_mean` / `_p50` / `_p95` / `_p99`) are covered via their base name.
pub static HPA_CONTRACT_BASE_NAMES: &[&str] = &[
    "motor:prefill_utilization",
    "motor:decode_utilization",
    "motor:prefill_replicas_required",
    "motor:decode_replicas_required",
    "motor:request_rate",
    "motor:pd_ratio_current",
    "motor:pd_ratio_suggested",
    "vllm:request_prefill_time_seconds",
];

/// Suffixes appended by the aggregation engine's quantile/mean post-processing.
pub static DERIVED_SUFFIXES: &[&str] = &["_mean", "_p50", "_p95", "_p99"];

/// Return the colon-free HPA alias for `metric_name`, or `None`.
#[must_use]
pub fn get_hpa_alias(metric_name: &str) -> Option<String> {
    let mut base = metric_name;
    for suffix in DERIVED_SUFFIXES {
        if let Some(stripped) = base.strip_suffix(suffix) {
            base = stripped;
            break;
        }
    }
    if HPA_CONTRACT_BASE_NAMES.contains(&base) {
        return Some(metric_name.replace(':', "_"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_families_and_derived_gauges_get_aliases() {
        assert_eq!(
            get_hpa_alias("motor:prefill_utilization"),
            Some("motor_prefill_utilization".to_string())
        );
        assert_eq!(
            get_hpa_alias("vllm:request_prefill_time_seconds_p95"),
            Some("vllm_request_prefill_time_seconds_p95".to_string())
        );
        assert_eq!(get_hpa_alias("motor:kv_demand_tokens"), None);
        assert_eq!(get_hpa_alias("vllm:num_requests_running_p99"), None);
    }
}
