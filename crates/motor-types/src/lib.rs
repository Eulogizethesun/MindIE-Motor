// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Motor wire DTOs, enums and frozen constants (PLAN.md p2 / A3).
//!
//! This crate is the single source of truth for the symbols listed in PLAN.md
//! A3 that live outside the protocol crate: instance/endpoint resources,
//! request DTOs, metric types and frozen timeout constants. It has no internal
//! `motor-*` dependency (A2), so component crates may depend on it freely.

#![forbid(unsafe_code)]

pub mod alarm;
pub mod constants;
pub mod dispatch;
pub mod ids;
pub mod image;
pub mod messages;
pub mod metrics;
pub mod request;
pub mod resources;

pub use alarm::{AlarmEvent, AlarmSink};
pub use constants::{
    CLEAR_INSTANCE_TIMEOUT, DEFAULT_ACTIVE_HEARTBEAT_TIMEOUT, DEFAULT_ZERO_COPY_THRESHOLD,
    HEARTBEAT_TIMEOUT, MOTOR_ENDPOINT_STATE_HELP, MOTOR_ENDPOINT_STATE_METRIC, ZERO_COPY_REF_KEY,
};
pub use dispatch::{
    classify_vllm_dispatch_profile, dispatch_capabilities_for_profile, DispatchPlan,
    DispatchProfile, DispatchProfileError,
};
pub use ids::{
    EndpointStatus, InsConditionEvent, InsStatus, MetricType, ObserverEvent, PDRole, ReqState,
    RequestType,
};
pub use image::{header_dimensions, parse_jpeg_size, parse_png_size, ImageHeaderError};
pub use messages::{
    EventType, HeartbeatMsg, InsEventMsg, Ranktable, RegisterMsg, ReregisterMsg, ServerInfo,
    StartCmdMsg, TerminateInstanceMsg,
};
pub use metrics::Metric;
pub use request::{
    AgentHintInfo, DerenderedStreamChunk, ErrorResponse, RequestInfo, RequestResponse,
    SchedulingConstraint, TokenizedRequest, TokenizerSource,
};
pub use resources::{
    DeviceInfo, Endpoint, FtCapabilitySnapshot, Instance, NodeManagerInfo, ParallelConfig, Workload,
};
