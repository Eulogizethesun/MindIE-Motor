// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduling policies and the allocate arbitration (PLAN.md p13).
//!
//! Ported from the frozen Python reference (`bed3374c`):
//!
//! * [`base`] — the policy interface (`BaseSchedulingPolicy`);
//! * [`view`] — `Instance.get_all_endpoints` / role / conductor-id helpers shared
//!   by every policy;
//! * [`round_robin`] — per-role instance counters and per-instance endpoint
//!   counters;
//! * [`load_balance`] — global endpoint scoring with an instance-pressure
//!   penalty and the KV-usage penalty used by the decode role;
//! * [`dynamic_bucket`] — long/short sequence buckets with sigmoid affinity and
//!   the `DynamicBucketSelector` load model;
//! * [`kv_cache_affinity`] — unified and load-gated prefix-affinity ranking;
//! * [`tokenizer`] — the pure `TokenizerManager` decision surface plus the
//!   fail-closed `trust_remote_code` policy;
//! * [`factory`] — `SchedulerType -> policy` registry;
//! * [`allocate_arbitration`](crate::allocate_arbitration) — the CAS-CHANGED
//!   re-rank path.
//!
//! Everything here is pure logic: the conductor query, tokenizer loading and KV
//! usage reads are ports supplied by the caller (p17 wires the concrete
//! implementations). This keeps the crate on the default feature set and makes
//! every decision replayable from frozen fixtures.

pub mod base;
pub mod dynamic_bucket;
pub mod factory;
pub mod kv_cache_affinity;
pub mod load_balance;
pub mod request;
pub mod round_robin;
#[cfg(test)]
pub(crate) mod test_support;
pub mod tokenizer;
pub mod view;

pub use base::{PolicyError, SchedulingPolicy, Selection};
pub use factory::PolicyFactory;
pub use request::PolicyRequest;
