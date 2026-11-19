// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Environment accessors mirrored from `motor/common/utils/env.py`.
//!
//! Values are read on every call (like the Python properties) so tests can
//! pin a controlled environment without caching surprises.

use std::env;

/// Read an optional environment variable (empty string stays `Some("")`).
#[must_use]
pub fn var(name: &str) -> Option<String> {
    env::var(name).ok()
}

/// `Env.pod_ip` — unset stays `None`.
#[must_use]
pub fn pod_ip() -> Option<String> {
    var("POD_IP")
}

/// `Env.job_name` — unset stays `None`.
#[must_use]
pub fn job_name() -> Option<String> {
    var("JOB_NAME")
}

/// `Env.role` — unset stays `None`.
#[must_use]
pub fn role() -> Option<String> {
    var("ROLE")
}

/// `Env.index` — unset stays `None`.
#[must_use]
pub fn index() -> Option<String> {
    var("INDEX")
}

/// `Env.user_config_path`.
#[must_use]
pub fn user_config_path() -> Option<String> {
    var("USER_CONFIG_PATH")
}

/// `Env.config_path`.
#[must_use]
pub fn config_path() -> Option<String> {
    var("CONFIG_PATH")
}

/// Default coordinator service DNS name.
pub const DEFAULT_COORDINATOR_SERVICE: &str =
    "mindie-motor-coordinator-service.mindie-motor.svc.cluster.local";

/// `Env.coordinator_service` (defaulted).
#[must_use]
pub fn coordinator_service() -> String {
    var("COORDINATOR_SERVICE").unwrap_or_else(|| DEFAULT_COORDINATOR_SERVICE.to_string())
}

/// `Env.coordinator_infer_service` (nested fallback).
#[must_use]
pub fn coordinator_infer_service() -> String {
    var("COORDINATOR_INFER_SERVICE").unwrap_or_else(coordinator_service)
}

/// `Env.coordinator_obs_service` (nested fallback).
#[must_use]
pub fn coordinator_obs_service() -> String {
    var("COORDINATOR_OBS_SERVICE").unwrap_or_else(coordinator_service)
}

/// `Env.controller_service` (defaulted).
#[must_use]
pub fn controller_service() -> String {
    var("CONTROLLER_SERVICE").unwrap_or_else(|| {
        "mindie-motor-controller-service.mindie-motor.svc.cluster.local".to_string()
    })
}

/// `Env.conductor_service` — defaults to the empty string.
#[must_use]
pub fn conductor_service() -> String {
    var("KV_CONDUCTOR_SERVICE").unwrap_or_default()
}

/// `Env.kvs_master_service` — defaults to the empty string.
#[must_use]
pub fn kvs_master_service() -> String {
    var("KVS_MASTER_SERVICE").unwrap_or_default()
}

/// `Env.mmc_local_config_path` — defaults to the empty string.
#[must_use]
pub fn mmc_local_config_path() -> String {
    var("MMC_LOCAL_CONFIG_PATH").unwrap_or_default()
}

/// `Env.mmc_local_service_mode` — defaults to the empty string.
#[must_use]
pub fn mmc_local_service_mode() -> String {
    var("MMC_LOCAL_SERVICE_MODE").unwrap_or_default()
}

/// `Env.kv_store_backend` — defaults to the empty string.
#[must_use]
pub fn kv_store_backend() -> String {
    var("KV_STORE_BACKEND").unwrap_or_default()
}
