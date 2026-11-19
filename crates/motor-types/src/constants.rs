// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Frozen timeout / framing / metric constants (PLAN.md A6).

/// Seconds an instance may stay deleted before its record is cleared.
pub const CLEAR_INSTANCE_TIMEOUT: u64 = 300;

/// Default heartbeat timeout for ACTIVE instances, in seconds.
pub const DEFAULT_ACTIVE_HEARTBEAT_TIMEOUT: u64 = 10;

/// Per-endpoint heartbeat timeout, in seconds (`endpoint.HEARTBEAT_TIMEOUT`).
pub const HEARTBEAT_TIMEOUT: u64 = 5;

/// Zero-copy placeholder key (`zmq_protocol.ZERO_COPY_REF_KEY`).
pub const ZERO_COPY_REF_KEY: &str = "__ref__";

/// Bundled dict/list payloads above this byte size travel in a separate frame.
pub const DEFAULT_ZERO_COPY_THRESHOLD: usize = 1024;

/// Metric family exposed by the scheduler metrics snapshot on `/metrics`.
pub const MOTOR_ENDPOINT_STATE_METRIC: &str = "motor:endpoint_state";

/// Shared HELP text for [`MOTOR_ENDPOINT_STATE_METRIC`].
pub const MOTOR_ENDPOINT_STATE_HELP: &str =
    "Per-endpoint scheduling state (request_count / fresh_load / active_tokens / \
total_cnt / kv_usage / kv_hit_tokens / kv_input_tokens / kv_hit_rate / running / waiting)";
