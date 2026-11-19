// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Startup-path tool surface (PLAN §p20 细节).
//!
//! The Python reference implementations are the behavioural contract:
//!
//! | Python reference | Rust entry |
//! |---|---|
//! | `examples/deployer/probe/probe.py` | `bin/motor-probe` |
//! | `examples/deployer/prestop/prestop.py` | `bin/motor-prestop` |
//! | `examples/deployer/startup/instance_config.py` | `motor-tools instance-config` |
//! | `examples/deployer/startup/hccl_tools.py` | `motor-tools hccl-tools` |
//! | `examples/deployer/startup/roles/kv_store_backends/mooncake/mooncake_config.py` | `motor-tools mooncake-config` |
//! | `examples/deployer/startup/set_env_docker.py` | `motor-tools set-env` |
//! | `examples/deployer/log_collect/log_monitor.py` | `motor-tools log-collect` |
//! | `examples/deployer/patch/patch_apply*.py` | `motor-tools patch-apply` |
//!
//! `memcache_meta_service.py` is the one third-party payload that stays on the
//! startup path (A17 exemption); its exact argv lives in
//! `fixtures/a17-exempt-path-set.txt` and the asset inventory.

pub mod env_render;
pub mod hccl_tools;
pub mod instance_config;
pub mod log_collect;
pub mod mooncake_config;
pub mod patch;
pub mod pod_hooks;
pub mod prestop;
pub mod probe;
pub mod startup_assets;
pub mod stub;

/// Asset inventory owner for the startup path helpers.
pub const SURFACE: &str = "p20 tools: probe / prestop / startup env / boot / roles / log / patch";
