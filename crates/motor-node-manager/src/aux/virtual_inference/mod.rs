// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! vLLM virtual-inference probing
//! (`motor/node_manager/core/services/native_engine/virtual_inference/`).
//!
//! The decision surface is pure: endpoint identity, capability gating, request
//! construction, AI Cube sampling and the failure/interval state machine.
//! HTTP and `npu-smi` execution sit behind ports owned by the service layer.

pub mod ai_cube;
pub mod capabilities;
pub mod requesters;
pub mod spec;
pub mod worker;

pub use ai_cube::{
    is_ai_cube_usage_watch_supported, max_usage, parse_usage_from_line, AI_CUBE_USAGE_HELP_MARKER,
};
pub use capabilities::{
    is_error_ascend_global_log_level, should_enable_vllm_virtual_inference,
    ASCEND_GLOBAL_LOG_LEVEL_ENV, ASCEND_GLOBAL_LOG_LEVEL_ERROR,
};
pub use requesters::{
    build_completion_request, generate_request_id, parse_capacity_waiting_requests,
    VIRTUAL_REQUEST_ID_MARKER,
};
pub use spec::{SpecError, TargetIdentity, VirtualInferenceSpec};
pub use worker::{
    AiCubeSample, CycleDecision, SkipReason, StartOutcome, VirtualInferenceState, WarmupOutcome,
    AI_CUBE_HIGH_LOAD_THRESHOLD, AI_CUBE_MAX_CHECK_COUNT, AI_CUBE_SAMPLE_WINDOW_SEC,
    VIRTUAL_HIGH_LOAD_INTERVAL_SEC, VIRTUAL_LOOP_INTERVAL_SEC, VIRTUAL_WARMUP_TIMEOUT_SEC,
};
