// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Wire protocol: ZMQ msgpack frames, PUB/SUB topics and HTTP error bodies
//! (PLAN.md p2 / A3).
//!
//! Expectations are frozen byte-for-byte against
//! `motor/coordinator/scheduler/runtime/zmq_protocol.py` and
//! `motor/coordinator/router/{upstream_error,stream_response}.py`.

#![forbid(unsafe_code)]

pub mod conductor_query;
pub mod http_error;
pub mod msg;
pub mod topics;

pub use conductor_query::{encode_query, ConductorQuery};
pub use http_error::{detail_body, detail_body_value, error_body};
pub use msg::{
    decode_msgvalue, deserialize_request, deserialize_response, encode_msgvalue, pack_send_frames,
    serialize_request, serialize_response, unpack_recv_payload, MsgValue, MsgpackError,
    SchedulerRequest, SchedulerResponse, DEFAULT_ZERO_COPY_THRESHOLD, ZERO_COPY_REF_KEY,
};
pub use topics::{AGENT_STATUS_TOPIC, CIRCUIT_BREAKER_TOPIC, INSTANCE_CHANGE_TOPIC};
