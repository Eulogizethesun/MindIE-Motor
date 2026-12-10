// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Controller core crate (PLAN.md p8).
//!
//! Batch 1 ports the instance state machine, the observer fan-out, the
//! Coordinator event pusher and the management API routes whose domain exists
//! in this batch. Batch 2 adds ETCD persistence, master/standby,
//! observability/recovery, `InstanceAssembler` and `bin/motor-controller`.
//!
//! Dependency purity: this crate depends only on shared `motor-*` libraries
//! (no component crate), matching `capabilities/deps-allowlist.toml`.

#![forbid(unsafe_code)]

pub mod api;
pub mod assembler;
pub mod event_pusher;
#[cfg(feature = "k8s")]
pub mod fault;
/// Pure fault-evidence type model (p9), available without the `k8s` feature.
pub mod fault_types;
pub mod instance_manager;
pub mod instance_state;
pub mod observability;
pub mod observer;
/// Controller policy layer (p10): strategy table, DP scale-down transaction,
/// ServingOverlay and `can_serve` convergence.
pub mod policy;
pub mod recovery;
pub mod runtime;
pub mod server;
pub mod standby;
pub mod start_command;
pub mod state_machine;

pub use api::{
    handle_observability_request, handle_request, handle_request_with, success_response,
    ApiRequest, ApiResponse, ControllerPorts, DeployMode, FaultReport, FtError,
    ModuleHealthProvider, ObservabilityApi, RecoveryAccepted, ServiceResponse, StandaloneHealth,
    StandbyRole,
};
pub use assembler::{
    build_endpoints, build_replacement_endpoints, missing_dp_ranks, pick_replacement_rank_slot,
    AssembleMetadata, AssemblerConfig, AssemblerStore, EtcdAssemblerStore, InstanceAssembler,
    MemoryAssemblerStore, PendingStart, RegisterOutcome, RegisterStatus, StartCommandSink,
};
pub use event_pusher::{
    CoordinatorHeartbeat, Event, EventPusher, EventPusherConfig, HeartbeatTick,
    IdentityServingView, InstanceRefreshSender, ProcessOutcome, ServingView, UpdateOutcome,
    HA_SET_RETRY_DELAY_SECS, HB_LOSS_SET_THRESHOLD,
};
pub use instance_manager::{
    AlwaysHealthyProbe, Clock, HeartbeatError, InstanceManager, InstanceManagerConfig,
    ManagementTick, NodeManagerProbe, NoopShutdownSink, ShutdownSink, SystemClock,
};
pub use instance_state::{
    heartbeat_timeout, is_all_endpoints_alive, is_all_endpoints_heartbeat_fresh,
    is_all_endpoints_paused, is_all_endpoints_ready, is_any_endpoint_paused,
    is_have_one_endpoint_abnormal, refresh_heartbeat_timestamps, update_heartbeat,
};
pub use observability::{
    inventory_response, AlarmRecord, AlarmStore, InventoryInstance, Observability,
    COORDINATOR_EXCEPTION_ALARM_ID, INSTANCE_EXCEPTION_ALARM_ID, PRECISION_ISSUE_ALARM_ID,
};
pub use observer::Observer;
pub use recovery::{
    complete_precision_pd_group_recovery, is_precision_raise_alarm,
    terminate_instance_for_recovery, terminate_pd_group, PrecisionRecoveryOutcome, RecoveryPorts,
};
pub use runtime::{
    ControllerRuntime, LocalRecoveryPorts, RuntimeFlags, RuntimePorts, UnavailableStartCommand,
};
pub use server::serve_http;
pub use standby::{
    ControllerStatus, DemotionAction, LifecycleHealth, ModuleAction, ModuleHealth, StandbyState,
};
pub use state_machine::{is_legal, matrix, transition, ALL_EVENTS, ALL_STATES, LEGAL_TRANSITIONS};
