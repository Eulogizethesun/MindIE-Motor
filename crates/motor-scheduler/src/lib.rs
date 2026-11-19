// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduler runtime crate (PLAN.md p12).
//!
//! Batch 1 ports the parts of `motor/coordinator/scheduler/runtime/` that every
//! later scheduler batch sits on:
//!
//! * [`runtime::zmq_protocol`] — request/response wire model, the zero-copy
//!   frame serializer (threshold-configurable, matching `ZMQMessageSerializer`)
//!   and the PUB/SUB topics;
//! * [`runtime::bindings`] — blocking libzmq transports. Every socket is owned
//!   by its own OS thread and reached through channels, because the `zmq` crate
//!   is a blocking API and must never run on a reactor thread;
//! * [`runtime::connection_manager`] — connect retry budget, background
//!   reconnect and idempotent disconnect (`SchedulerConnectionManager`);
//! * [`runtime::workload_shm`] — reader/owner over the p5 `mindie-workload-shm`
//!   rlib (single layout, no second set of offsets);
//! * [`runtime::instance_version_seq`] — membership slot assignment,
//!   generation bumping and the `instance_version` publish/refresh predicate.
//!
//! Batch 2 adds `session_affinity` (+ the shared-memory table),
//! `agent_hint_lifecycle`, `agent_hint_metrics`, `dp_stats`, `kv_usage` and
//! `scheduler_metrics`; the scheduler client/server adapters build on the same
//! default-feature modules and the batch-1 transports.
//!
//! p13 adds [`policy`] (four scheduling policies + factory + scoring) and
//! [`allocate_arbitration`] (the CAS-CHANGED re-rank path). Both are pure
//! default-feature modules: conductor queries, tokenization and KV usage reads
//! are ports.
//!
//! Dependency purity: only shared `motor-*` libraries and the frozen SHM rlib,
//! matching `capabilities/deps-allowlist.toml`.

#![forbid(unsafe_code)]

pub mod allocate_arbitration;
/// Blocking libzmq transports (ROUTER/DEALER/PUB/SUB), gated by `runtime`.
///
/// Declared at the crate root so `scripts/check_feature_gating.sh` can see the
/// `#[cfg(feature = "runtime")]` gate (A39); `runtime::bindings` re-exports it.
#[cfg(feature = "runtime")]
pub mod bindings;
pub mod policy;
pub mod runtime;
