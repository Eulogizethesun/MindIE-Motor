// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Inference plane (PLAN §p18, `motor-coordinator --role infer`).
//!
//! * [`topology`] — the cached scheduler snapshot projected onto the p15
//!   router-selection topology;
//! * [`validation`] — the OpenAI request validation branches of
//!   `inference_server._validate_openai_request`;
//! * [`engine`] — the native-engine HTTP leg (non-2xx is data, not an error);
//! * [`scheduler_port`] — the live scheduler instance source: a DEALER pull
//!   loop that keeps the [`SchedulingPort`] view fresh (Unix only, because the
//!   scheduler client's blocking transports are);
//! * [`service`] — the inference route table, availability gate, router-class
//!   selection and the non-streaming Trigger/Hybrid dispatch paths.
//!
//! Streaming, the metaserver callback and unified-PD handoff dispatch are the
//! remaining pieces; the inference role never serves a half-wired API silently.
//! `POST /v1/responses`, `POST /v1/messages`, `POST /v1/messages/count_tokens`
//! and the config-gated `POST|GET /agent-status` routes are served by
//! [`service`] (p21 route delivery); `/v1/metaserver` is not registered on the
//! inference app, matching the frozen Python app layout.

pub mod engine;
pub mod metaserver;
#[cfg(unix)]
pub mod scheduler_port;
pub mod service;
pub mod topology;
pub mod validation;

pub use engine::{
    EngineResponse, EngineStream, EngineTransport, EngineTransportError, HttpEngineTransport,
};
pub use metaserver::{MetaserverService, TriggerRegistry, TriggerRequest};
#[cfg(unix)]
pub use scheduler_port::{SchedulerLinkConfig, SchedulerSnapshot, SchedulerWorker};
pub use service::{InferenceService, InferenceSettings, SchedulingPort, StaticScheduler};
pub use topology::SchedulerView;
