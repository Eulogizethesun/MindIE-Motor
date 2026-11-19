// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Router protocol layer (PLAN.md p14).
//!
//! Batch 1 ports the transport-independent half of
//! `motor/coordinator/router/`:
//!
//! * [`adapters::pd_protocol`] — the vLLM (handoff) and SGLang (bootstrap)
//!   native-engine request builders, the token-only generate path and the
//!   prefill-response validation;
//! * [`adapters::stream`] — SSE frame parsing, token-id cache accumulation and
//!   client-facing field stripping, byte-compatible with the reference encoder;
//! * [`adapters::completion_to_chat`] — Completion → Chat response adaptation;
//! * [`upstream_error`] — the per-branch error matrix (engine body passthrough,
//!   transport 502/504, `HTTPException` detail envelope) and retry /
//!   circuit-breaker classification;
//! * [`stream_response`] — the commit barrier that decides whether a failure is
//!   still an HTTP error or has to become an SSE error chunk;
//! * [`obfuscation`] — the default-closed native SDK gate.
//!
//! Batch 2 adds `render/*` and `token_only`'s Render-dependent helpers:
//!
//! * [`render`] — Render API specs, the vLLM sidecar client (status matrix and
//!   5 s circuit breaker), Render-first tokenization, streaming Derender state,
//!   non-streaming response normalisation and the [`render::client::RenderPort`]
//!   trait;
//! * [`token_only`] — per-prompt engine request ids, token-only selection and
//!   attempt replay, Trigger-mode wrappers and ordered Generate-response
//!   finishing.
//!
//! Phase p15 adds the dispatch layer:
//!
//! * [`dispatch`] — router-class selection from topology, circuit-breaker and
//!   decode-co-location state;
//! * [`strategies`] — pure halves of the hybrid / unified-PD strategies:
//!   candidate roles, trigger-cluster detection and coordination-mode choice;
//! * [`dispatch_session`] — the P/D attempt state machine;
//! * [`rescheduler`] — replay-progress tracking, Chat→Completions eligibility
//!   and the shared token-replay plan;
//! * [`metaserver`] — Trigger callback validation (400/404/409/idempotent).
//!
//! Dependency purity: only the five shared `motor-*` libraries declared in
//! `capabilities/deps-allowlist.toml`.

#![forbid(unsafe_code)]

pub mod adapters;
pub mod dispatch;
pub mod dispatch_session;
pub mod json;
pub mod metaserver;
pub mod obfuscation;
pub mod render;
pub mod rescheduler;
pub mod strategies;
pub mod stream_response;
pub mod token_only;
pub mod upstream_error;

#[cfg(feature = "obfuscation-sdk")]
pub mod obfuscation_sdk;
