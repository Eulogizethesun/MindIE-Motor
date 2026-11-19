// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/container_ipc.py`.
//!
//! `motor_common_env.MOTOR_ENABLE_IPC_HOST` opts the generated pods into the
//! host IPC namespace; the `/dev/shm` volume and mounts are then dropped
//! because the runtime (not Kubernetes) supplies that mount.

use crate::deploy_utils::python_str;
use crate::json::JsonValue;
use crate::manifest::ManifestError;
use crate::yaml::YamlValue;

const MOTOR_COMMON_ENV: &str = "motor_common_env";
const ENABLE_IPC_HOST: &str = "MOTOR_ENABLE_IPC_HOST";
const VOLUMES: &str = "volumes";
const VOLUME_MOUNTS: &str = "volumeMounts";
const CONTAINERS: &str = "containers";
const INIT_CONTAINERS: &str = "initContainers";
const NAME: &str = "name";
const MOUNT_PATH: &str = "mountPath";
const DSHM_VOLUME: &str = "dshm";
const HOST_IPC: &str = "hostIPC";
const SHM_PATH: &str = "/dev/shm";

/// Python `host_ipc_enabled`: `0`/`1` (or `false`/`true`) only.
pub fn host_ipc_enabled(env_config: &JsonValue) -> Result<bool, ManifestError> {
    let value = env_config
        .get(MOTOR_COMMON_ENV)
        .and_then(|section| section.get(ENABLE_IPC_HOST));
    let normalized = match value {
        Some(value) => python_str(value).trim().to_lowercase(),
        None => "0".to_string(),
    };
    match normalized.as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        _ => Err(ManifestError::new(
            "motor_common_env.MOTOR_ENABLE_IPC_HOST must be 0 or 1 (false or true)",
        )),
    }
}

/// Python `apply_k8s_host_ipc` for a container list entry.
pub fn apply_k8s_host_ipc_container(container: &mut YamlValue, enabled: bool) {
    if !enabled {
        return;
    }
    let Some(mounts) = container
        .get_mut(VOLUME_MOUNTS)
        .and_then(YamlValue::as_seq_mut)
    else {
        return;
    };
    mounts.retain(|mount| {
        mount.get(NAME).and_then(YamlValue::as_str) != Some(DSHM_VOLUME)
            && mount.get(MOUNT_PATH).and_then(YamlValue::as_str) != Some(SHM_PATH)
    });
}

/// Python `apply_k8s_host_ipc`.
pub fn apply_k8s_host_ipc(pod_spec: &mut YamlValue, enabled: bool) {
    if !enabled {
        return;
    }
    pod_spec.set(HOST_IPC, YamlValue::Bool(true));
    if let Some(volumes) = pod_spec.get_mut(VOLUMES).and_then(YamlValue::as_seq_mut) {
        volumes.retain(|volume| volume.get(NAME).and_then(YamlValue::as_str) != Some(DSHM_VOLUME));
    }
    for key in [CONTAINERS, INIT_CONTAINERS] {
        let Some(containers) = pod_spec.get_mut(key).and_then(YamlValue::as_seq_mut) else {
            continue;
        };
        for container in containers.iter_mut() {
            apply_k8s_host_ipc_container(container, true);
        }
    }
}
