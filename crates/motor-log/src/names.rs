// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Frozen process-name table and bucket logger name resolution (PLAN.md A14).
//!
//! The `processName` values below are literals that appear in `motor-*.log`
//! lines; dashboards and `kubectl logs | grep` habits key off them, so they
//! must not drift.

/// Python `multiprocessing.current_process().name` for the main process.
pub const MAIN_PROCESS: &str = "MainProcess";
/// Coordinator management server (`setproctitle`).
pub const MGMT_SERVER: &str = "MgmtServer";
/// Coordinator observability server (`setproctitle`).
pub const OBS_SERVER: &str = "ObsServer";
/// Coordinator inference worker group (`process_name=`).
pub const INFERENCE_WORKERS: &str = "InferenceWorkers";
/// `set_process_title` prefix for inference workers.
pub const INFERENCE_WORKER_PREFIX: &str = "InferenceWorker-";

/// The frozen table, in declaration order.
pub const FROZEN_PROCESS_NAMES: [&str; 4] =
    [MAIN_PROCESS, MGMT_SERVER, OBS_SERVER, INFERENCE_WORKERS];

/// Daemon process-key constants (`motor/coordinator/process/constants.py`).
pub const PROCESS_KEY_MGMT: &str = "MgmtProcess";
pub const PROCESS_KEY_OBS: &str = "ObsProcess";
pub const PROCESS_KEY_INFERENCE: &str = "InferenceWorkers";

/// Logger buckets whose first path segment is the whole name.
pub const TOPLEVEL_COMPONENTS: [&str; 2] = ["node_manager", "config"];
/// Logger buckets that keep exactly two segments.
pub const SECONDLEVEL_COMPONENTS: [&str; 3] = ["controller", "coordinator", "common"];
/// Third-party loggers that always exist for suppression purposes.
pub const NOISY_THIRD_PARTY_LOGGERS: [&str; 4] = ["httpx", "httpcore", "urllib3", "uvicorn.error"];

/// Map a daemon process key to its frozen `processName`.
pub fn process_name_for_key(key: &str) -> Option<&'static str> {
    match key {
        PROCESS_KEY_MGMT => Some(MGMT_SERVER),
        PROCESS_KEY_OBS => Some(OBS_SERVER),
        PROCESS_KEY_INFERENCE => Some(INFERENCE_WORKERS),
        _ => None,
    }
}

/// Map a coordinator role (`daemon|mgmt|obs|infer`) to its frozen name.
pub fn process_name_for_role(role: &str) -> Option<&'static str> {
    match role {
        "daemon" => Some(MAIN_PROCESS),
        "mgmt" => Some(MGMT_SERVER),
        "obs" => Some(OBS_SERVER),
        "infer" => Some(INFERENCE_WORKERS),
        _ => None,
    }
}

/// `set_process_title`: `"{prefix}::{name}"`, with `_{suffix}` appended to
/// `name` when a suffix is supplied.
pub fn process_title(name: &str, suffix: Option<&str>, prefix: &str) -> String {
    match suffix {
        Some(suffix) if !suffix.is_empty() => format!("{prefix}::{name}_{suffix}"),
        _ => format!("{prefix}::{name}"),
    }
}

/// Inference worker title using the frozen prefix.
pub fn inference_worker_title(name: &str, suffix: Option<&str>) -> String {
    process_title(name, suffix, INFERENCE_WORKER_PREFIX)
}

/// Python `_resolve_logger_name`: collapse a `motor.*` module name onto its
/// logging bucket; non-motor names pass through untouched.
pub fn resolve_logger_name(name: &str) -> String {
    if !name.starts_with("motor.") {
        return name.to_string();
    }
    let parts: Vec<&str> = name.split('.').collect();
    if parts.len() < 2 {
        return name.to_string();
    }
    let component = parts[1];
    if TOPLEVEL_COMPONENTS.contains(&component) {
        return component.to_string();
    }
    if SECONDLEVEL_COMPONENTS.contains(&component) && parts.len() >= 3 {
        return parts[2].to_string();
    }
    if parts.len() >= 3 {
        return format!("{}.{}", parts[1], parts[2]);
    }
    component.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_bucket_examples() {
        assert_eq!(
            resolve_logger_name("motor.node_manager.api_client.controller_api_client"),
            "node_manager"
        );
        assert_eq!(resolve_logger_name("motor.config.controller"), "config");
        assert_eq!(
            resolve_logger_name("motor.controller.fault_tolerance.k8s.resource_monitor"),
            "fault_tolerance"
        );
        assert_eq!(
            resolve_logger_name("motor.coordinator.api_server.management_server"),
            "api_server"
        );
        assert_eq!(resolve_logger_name("motor.common.etcd.etcd_client"), "etcd");
        assert_eq!(resolve_logger_name("uvicorn.error"), "uvicorn.error");
    }

    #[test]
    fn suffix_is_joined_with_underscore() {
        assert_eq!(
            inference_worker_title("worker", Some("2")),
            "InferenceWorker-::worker_2"
        );
        assert_eq!(
            inference_worker_title("worker", None),
            "InferenceWorker-::worker"
        );
    }
}
