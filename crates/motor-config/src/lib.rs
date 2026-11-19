// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-config` — typed `user_config.json` models, component defaults,
//! validation order and the Coordinator role-SHM constants (phase p3 batch B).
//!
//! The crate mirrors `motor/config/` from the frozen Python reference:
//!
//! * [`controller`] — `ControllerConfig` and its sections;
//! * [`coordinator`] — `CoordinatorConfig` and its sections plus the
//!   deprecated-key migrations and AIGW metadata derivation;
//! * [`node_manager`] — `NodeManagerConfig` with the role-derived
//!   `basic_config`/device/endpoint computation;
//! * [`deploy`] — the engine-section `DeployConfig` and its `ConfigResolver`;
//! * [`role_shm`] — `coordinator_standby_role` layout constants.
//!
//! Dependency direction (PLAN A2/A30): `motor-config -> motor-types, motor-log`
//! only. The crate never depends on `motor-rt`; configuration code does not log
//! through a runtime collector — validation failures are returned to callers.

#![forbid(unsafe_code)]

pub mod config_utils;
pub mod controller;
pub mod coordinator;
pub mod deploy;
pub mod env;
pub mod error;
pub mod etcd_config;
pub mod ip;
pub mod logging_config;
pub mod node_manager;
pub mod patch_check;
pub mod port_allocator_config;
pub mod resolver;
pub mod role_shm;
pub mod standby_config;
pub mod tls_config;
pub mod validators;

pub use error::{ConfigError, ErrorCategory};
pub use role_shm::{
    ROLE_HEARTBEAT_INTERVAL_SEC, ROLE_HEARTBEAT_STALE_SEC, ROLE_SHM_ISOLATED, ROLE_SHM_MASTER,
    ROLE_SHM_NAME, ROLE_SHM_SIZE, ROLE_SHM_STANDBY,
};
