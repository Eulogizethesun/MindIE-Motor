// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduler runtime modules (batch 1: ZMQ / SHM binding; batch 2: session
//! affinity, agent-hint KVC lifecycle/metrics, dp stats, kv usage and
//! scheduler metrics).

#[cfg(feature = "runtime")]
pub use crate::bindings;
pub mod agent_hint_lifecycle;
pub mod agent_hint_metrics;
pub mod connection_manager;
pub mod dp_stats;
pub mod instance_version_seq;
pub mod kv_usage;
pub mod scheduler_client;
pub mod scheduler_metrics;
pub mod scheduler_server;
pub mod session_affinity;
pub mod session_affinity_shared;
pub mod wire;
pub mod workload_shm;
pub mod zmq_protocol;
