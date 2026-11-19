// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Coordinator service surface (PLAN.md p17).
//!
//! Ports the HTTP-facing layer of `motor/coordinator/` (frozen reference
//! `bed3374c`):
//!
//! * [`api_surface`] — the exact route tables of the management,
//!   observability, inference and metaserver apps; the named test compares the
//!   Rust tables with p1's frozen `fixtures/http/routes-expected.json` (25
//!   routes) as the only expectation source (PLAN §p17);
//! * [`middleware`] — token-bucket rate limiting (priority reserve and the
//!   trusted strict-priority bypass), request-body size limits, skip paths and
//!   the `X-RateLimit-*` response headers;
//! * [`role_shm`] — the concrete `RoleShmDaemonLivenessProvider` reader for the
//!   daemon-owned role SHM (constants come from `motor-config`, p3);
//! * [`http`] — a small blocking HTTP/1.1 request parser / response writer used
//!   by the role binary;
//! * [`services`] — management and observability route handlers with their
//!   status codes and response bodies;
//! * [`register_cli`] — the pure port of `motor/coordinator/register.py`
//!   (argument parsing, instance-id derivation and request bodies);
//! * [`process`] — the p18 process model: role topology, role-SHM writer,
//!   per-worker `SO_REUSEPORT`, restart limiting and three-stage termination;
//! * [`infer`] — the p18 inference-role service: request validation, router
//!   selection, the non-streaming engine dispatch and the scheduler ZMQ
//!   instance source that feeds the selection topology.
//!
//! Dependency purity: only the shared `motor-*` crates declared in
//! `capabilities/deps-allowlist.toml`.

#![forbid(unsafe_code)]

pub mod api_surface;
pub mod http;
pub mod infer;
pub mod middleware;
pub mod process;
pub mod register_cli;
pub mod role_shm;
pub mod services;

pub use api_surface::{routes_for, AppKind, Route};
pub use infer::{InferenceService, InferenceSettings, SchedulerView};
pub use middleware::{MiddlewareDecision, RateLimitMiddleware, SimpleRateLimiter, TokenBucket};
pub use process::Role;
pub use role_shm::RoleShmReader;
