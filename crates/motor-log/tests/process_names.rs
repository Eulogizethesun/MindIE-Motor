// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test process_names`: the frozen `processName` table (A14) and the
//! logger bucket resolution rules.

use motor_log::{
    inference_worker_title, process_name_for_key, process_name_for_role, process_title,
    resolve_logger_name, FROZEN_PROCESS_NAMES, INFERENCE_WORKERS, INFERENCE_WORKER_PREFIX,
    MAIN_PROCESS, MGMT_SERVER, NOISY_THIRD_PARTY_LOGGERS, OBS_SERVER, PROCESS_KEY_INFERENCE,
    PROCESS_KEY_MGMT, PROCESS_KEY_OBS,
};

#[test]
fn frozen_process_name_table_is_exact() {
    assert_eq!(FROZEN_PROCESS_NAMES.len(), 4);
    assert_eq!(
        FROZEN_PROCESS_NAMES,
        ["MainProcess", "MgmtServer", "ObsServer", "InferenceWorkers"]
    );
    assert_eq!(MAIN_PROCESS, "MainProcess");
    assert_eq!(MGMT_SERVER, "MgmtServer");
    assert_eq!(OBS_SERVER, "ObsServer");
    assert_eq!(INFERENCE_WORKERS, "InferenceWorkers");
    assert_eq!(INFERENCE_WORKER_PREFIX, "InferenceWorker-");
}

#[test]
fn process_keys_map_to_frozen_names() {
    assert_eq!(PROCESS_KEY_MGMT, "MgmtProcess");
    assert_eq!(PROCESS_KEY_OBS, "ObsProcess");
    assert_eq!(PROCESS_KEY_INFERENCE, "InferenceWorkers");
    assert_eq!(process_name_for_key("MgmtProcess"), Some("MgmtServer"));
    assert_eq!(process_name_for_key("ObsProcess"), Some("ObsServer"));
    assert_eq!(
        process_name_for_key("InferenceWorkers"),
        Some("InferenceWorkers")
    );
    assert_eq!(process_name_for_key("Unknown"), None);
}

#[test]
fn coordinator_roles_map_to_frozen_names() {
    assert_eq!(process_name_for_role("daemon"), Some("MainProcess"));
    assert_eq!(process_name_for_role("mgmt"), Some("MgmtServer"));
    assert_eq!(process_name_for_role("obs"), Some("ObsServer"));
    assert_eq!(process_name_for_role("infer"), Some("InferenceWorkers"));
    assert_eq!(process_name_for_role("bogus"), None);
}

#[test]
fn process_titles_use_double_colon_and_underscore_suffix() {
    assert_eq!(
        process_title("worker", Some("3"), "InferenceWorker-"),
        "InferenceWorker-::worker_3"
    );
    assert_eq!(
        inference_worker_title("worker", Some("3")),
        "InferenceWorker-::worker_3"
    );
    assert_eq!(
        inference_worker_title("worker", None),
        "InferenceWorker-::worker"
    );
    // Empty suffix is treated as absent, as in the Python helper.
    assert_eq!(
        process_title("worker", Some(""), "InferenceWorker-"),
        "InferenceWorker-::worker"
    );
}

#[test]
fn logger_bucket_resolution_is_frozen() {
    assert_eq!(
        resolve_logger_name("motor.node_manager.api_client.controller_api_client"),
        "node_manager"
    );
    assert_eq!(resolve_logger_name("motor.config.controller"), "config");
    assert_eq!(resolve_logger_name("motor.config.coordinator"), "config");
    assert_eq!(
        resolve_logger_name("motor.controller.fault_tolerance.k8s.resource_monitor"),
        "fault_tolerance"
    );
    assert_eq!(
        resolve_logger_name("motor.coordinator.api_server.management_server"),
        "api_server"
    );
    assert_eq!(resolve_logger_name("motor.common.etcd.etcd_client"), "etcd");
    assert_eq!(resolve_logger_name("motor.router"), "router");
    assert_eq!(resolve_logger_name("uvicorn.error"), "uvicorn.error");
}

#[test]
fn noisy_third_party_loggers_are_frozen() {
    assert_eq!(
        NOISY_THIRD_PARTY_LOGGERS,
        ["httpx", "httpcore", "urllib3", "uvicorn.error"]
    );
}
