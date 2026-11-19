// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Native engine service, backends and launch models (PLAN.md p6 batch 2).
//!
//! `vllm` / `sglang` argv is built from the frozen Python reference and compared
//! token-by-token by `tests/argv_golden.rs`; environment derivation (startup
//! acceleration, POD_IP, IPv6, visible devices, D2D peers) is part of the same
//! golden. `p7` adds virtual inference / engine FT on top of this service.

pub mod backends;
pub mod endpoint;
pub mod models;
pub mod ordered_json;
pub mod service;
pub mod startup_acceleration;

pub use backends::{get_backend, NativeEngineBackend};
pub use endpoint::{DeployConfig, EndpointConfig};
pub use models::{LaunchContext, LaunchSpec, NativeEngineError};
pub use ordered_json::OrderedJson;
pub use service::{
    relaunch_banner, NativeEngineService, NativeEngineServiceConfig, PlannedLaunch, PullRequest,
    SNAPSHOT_METADATA_PATH, VLLM_ASCEND_MOE_DISTRIBUTE_V3_ENV,
};
pub use startup_acceleration::{
    build_vllm_graph_reuse_engine_overrides, build_vllm_startup_environment,
    inspect_graph_reuse_cache_root, inspect_startup_plan_profiles, resolve_vllm_cache_root,
    VLLM_CACHE_ROOT_ENV,
};
