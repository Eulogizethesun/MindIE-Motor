// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-coordinator-domain` — pure coordinator domain logic (PLAN.md p11).
//!
//! The crate owns the state that has no I/O of its own:
//!
//! * [`instance_manager`] — available / unavailable / paused instance pools,
//!   refresh-event validation (ADD/SET/DEL/PAUSE/RESUME), SET diffing and the
//!   endpoint workload ledger;
//! * [`instance_status`] — the authoritative instance-status response view;
//! * [`scheduling`] — topology readiness inference and decode co-location
//!   eligibility;
//! * [`scheduling_pin`] — pinned-instance / endpoint selection helpers;
//! * [`circuit_breaker`] — per-instance circuit breaker state machine;
//! * [`probe`] — liveness / readiness decisions over a daemon-liveness **port**;
//! * [`cache_declaration`] — bounded `cache_control` declaration table.
//!
//! Every OS touch point inherited from the Python implementation is a trait
//! port here: role-SHM reads (`DaemonLivenessProvider`), the conductor KV
//! registration (`KvInstanceRegistrar`), image probing for encode workloads
//! (`ImageDimensionProbe`) and tokenization (`TokenizerPort`). Their concrete
//! implementations land in p17 (`motor-coordinator-api`). Keeping them out of
//! this crate is what makes the A20/A30 purity gate
//! (`tokio`/`reqwest`/`hyper`/`zmq`/`openssl`/`rusqlite` absent from the
//! dependency tree) hold.

#![forbid(unsafe_code)]

pub mod agent_hint;
pub mod agent_hint_wire;
pub mod agent_session_status;
pub mod block_offset_translator;
pub mod cache_declaration;
pub mod circuit_breaker;
pub mod context_budget;
pub mod instance_manager;
pub mod instance_provider;
pub mod instance_status;
pub mod precision_sample;
pub mod probe;
pub mod request_manager;
pub mod scheduling;
pub mod scheduling_pin;
pub mod standalone_id;
pub mod tokenizer_manager;
pub mod workload_calculator;
