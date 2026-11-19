// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! NodeManager main chain (PLAN.md p6).
//!
//! This crate ports the NodeManager orchestration surface that does not need
//! NPU hardware: the management API contract, the daemon lifecycle state
//! machine (services, suicide arbitration, engine restart serialization, FT
//! transaction guard), the endpoint-state facts used by heartbeats, engine
//! register state and the native-engine process supervisor. OS, HTTP and
//! process operations sit behind ports so the state machines are testable
//! without a device.

#![forbid(unsafe_code)]

pub mod api_ready;
pub mod api_server;
#[cfg(feature = "aux")]
pub mod aux;
pub mod controller_client;
pub mod daemon;
pub mod endpoint_state;
pub mod error;
pub mod native_engine;
pub mod register;
pub mod runtime;
pub mod services;
pub mod supervisor;

pub use api_ready::ApiReadyGate;
pub use api_server::{handle_request, ApiRequest, ApiResponse, NodeManagerPorts};
pub use controller_client::{ControllerClient, ControllerTransport, HttpControllerTransport};
pub use daemon::{Daemon, RestartError, SuicideArbiter, SuicideConfig};
pub use endpoint_state::HeartbeatState;
pub use error::NodeManagerError;
pub use native_engine::{
    get_backend, relaunch_banner, LaunchContext, LaunchSpec, NativeEngineBackend,
    NativeEngineError, NativeEngineService, NativeEngineServiceConfig, OrderedJson, PullRequest,
};
pub use register::{RegisterState, RestartParams};
pub use runtime::RuntimeState;
pub use services::{
    default_registry, DaemonService, PreparableService, ServiceRegistry, SERVICE_ENGINE,
    SERVICE_KV_STORE,
};
pub use supervisor::{
    CommandSpec, HttpReadinessProbe, KillWorkersReport, ProbeSpec, ProcessSpawner,
    ProcessSupervisor, ReadinessProbe, RuntimeProcess, SpawnedProcess, StdProcess,
    StdProcessSpawner, WaitOutcome,
};
