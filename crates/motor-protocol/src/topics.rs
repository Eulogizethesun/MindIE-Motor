// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Frozen PUB/SUB topics (`motor/coordinator/scheduler/runtime/zmq_protocol.py`).

/// Instance list change notifications; multipart `[topic, version_bytes]`.
pub const INSTANCE_CHANGE_TOPIC: &[u8] = b"instances_changed";

/// Circuit breaker state change; multipart `[topic, msgpack_payload]`.
pub const CIRCUIT_BREAKER_TOPIC: &[u8] = b"circuit_breaker";

/// Out-of-band agent status events; multipart `[topic, msgpack_payload]`.
pub const AGENT_STATUS_TOPIC: &[u8] = b"agent_status";

/// All three frozen topics, in declaration order.
pub const TOPICS: [&[u8]; 3] = [
    INSTANCE_CHANGE_TOPIC,
    CIRCUIT_BREAKER_TOPIC,
    AGENT_STATUS_TOPIC,
];
