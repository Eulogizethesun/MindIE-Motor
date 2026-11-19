// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Virtual-inference capability gates (`virtual_inference/capabilities.py`).

/// Environment variable controlling Ascend log verbosity.
pub const ASCEND_GLOBAL_LOG_LEVEL_ENV: &str = "ASCEND_GLOBAL_LOG_LEVEL";
/// Error-only log level that keeps Motor virtual inference enabled.
pub const ASCEND_GLOBAL_LOG_LEVEL_ERROR: &str = "3";

/// Return `true` when `ASCEND_GLOBAL_LOG_LEVEL` allows vLLM virtual
/// inference (unset, empty or `"3"`).
#[must_use]
pub fn is_error_ascend_global_log_level(raw_value: Option<&str>) -> bool {
    match raw_value {
        None => true,
        Some(value) => {
            let text = value.trim();
            text.is_empty() || text == ASCEND_GLOBAL_LOG_LEVEL_ERROR
        }
    }
}

/// Return `true` when Motor should run virtual inference for the selected
/// vLLM DP master.
#[must_use]
pub fn should_enable_vllm_virtual_inference(
    enable_virtual_inference: bool,
    dp_rank: i64,
    headless: bool,
    npu_usage_threshold: i64,
    active_dp_master_rank: i64,
) -> bool {
    if !enable_virtual_inference {
        return false;
    }
    if dp_rank != active_dp_master_rank {
        return false;
    }
    if headless {
        return false;
    }
    (1..=100).contains(&npu_usage_threshold)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascend_log_level_accepts_unset_empty_and_error() {
        assert!(is_error_ascend_global_log_level(None));
        assert!(is_error_ascend_global_log_level(Some("")));
        assert!(is_error_ascend_global_log_level(Some("   ")));
        assert!(is_error_ascend_global_log_level(Some("3")));
        assert!(is_error_ascend_global_log_level(Some(" 3 ")));
        assert!(!is_error_ascend_global_log_level(Some("0")));
        assert!(!is_error_ascend_global_log_level(Some("3,4")));
    }

    #[test]
    fn virtual_inference_requires_enabled_master_and_sane_threshold() {
        assert!(should_enable_vllm_virtual_inference(true, 0, false, 50, 0));
        assert!(!should_enable_vllm_virtual_inference(
            false, 0, false, 50, 0
        ));
        assert!(!should_enable_vllm_virtual_inference(true, 1, false, 50, 0));
        assert!(!should_enable_vllm_virtual_inference(true, 0, true, 50, 0));
        assert!(!should_enable_vllm_virtual_inference(true, 0, false, 0, 0));
        assert!(!should_enable_vllm_virtual_inference(
            true, 0, false, 101, 0
        ));
        assert!(should_enable_vllm_virtual_inference(true, 2, false, 100, 2));
    }
}
