// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/container_snapshot.py`.
//!
//! The snapshot template reuses `infer_service_template.yaml` and injects the
//! CRIU-related readiness probe, env and host-path mounts into the engine
//! roles (`prefill`/`decode`/`union`). Validation runs before any mutation so a
//! misconfigured snapshot section never produces a half-written manifest.

use crate::deploy_utils::{is_truthy, py_repr};
use crate::json::JsonValue;
use crate::manifest::ManifestError;
use crate::yaml::YamlValue;

pub const MOTOR_CONTAINER_SNAPSHOT_CONFIG: &str = "motor_container_snapshot_config";
const ENABLE_SNAPSHOT: &str = "enable_snapshot";
const SNAPSHOT_METADATA_PATH: &str = "snapshot_metadata_path";
const HOST_SNAPSHOT_IMAGE_PATH: &str = "host_snapshot_image_path";
const SNAPSHOT_MNT_PATH: &str = "mnt_mount_path";
const DEVICE_SNAPSHOT_WEIGHT_PATH: &str = "device_snapshot_weight_path";

const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
const DEPLOY_MODE_CONFIG_KEY: &str = "deploy_mode";
const DEPLOY_MODE_INFER_SERVICE_SET: &str = "infer_service_set";
const HARDWARE_TYPE: &str = "hardware_type";
const HARDWARE_TYPE_A3: &[&str] = &["800I_A3", "800T_A3"];

const SPEC: &str = "spec";
const TEMPLATE: &str = "template";
const ROLES: &str = "roles";
const METADATA: &str = "metadata";
const LABELS: &str = "labels";
const NAME: &str = "name";
const VALUE: &str = "value";
const ENV: &str = "env";
const CONTAINERS: &str = "containers";
const VOLUMES: &str = "volumes";
const VOLUME_MOUNTS: &str = "volumeMounts";
const HOST_PATH: &str = "hostPath";
const PATH: &str = "path";
const MOUNT_PATH: &str = "mountPath";
const STORAGE_TYPE: &str = "type";

const SNAPSHOT_ENGINE_ROLES: &[&str] = &["prefill", "decode", "union"];
const SNAPSHOT_LABEL: &str = "infer.huawei.com/container-snapshot";
const SNAPSHOT_FAULT_SCHEDULING: &str = "external-force";
const FAULT_SCHEDULING_LABEL: &str = "fault-scheduling";
const SNAPSHOT_EXCLUDED_VOLUME_NAMES: &[&str] = &["data", "coredump", "plog-path", "cache-path"];
const SNAPSHOT_HOST_TOOLS: &[(&str, &str)] = &[
    ("dcmi", "/usr/local/dcmi"),
    ("npu-smi", "/usr/local/bin/npu-smi"),
];
const SNAPSHOT_MNT: &str = "mnt";
const SNAPSHOT_WEIGHT: &str = "snapshot-weight";
const SNAPSHOT_HOST_DIR_ENV: &str = "host_snapshot_dir_path";
const LQDCMI_PCIDEV: &str = "lqdcmi-pcidev";
const LQDCMI_PCIDEV_PATH: &str = "/dev/lqdcmi_pcidev";

/// Normalized deployment fields of an enabled snapshot section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotConfig {
    pub host_snapshot_image_path: String,
    pub mnt_mount_path: String,
    pub device_snapshot_weight_path: String,
}

/// `posixpath.normpath` for the subset used by the snapshot config.
fn posix_normpath(path: &str) -> String {
    let absolute = path.starts_with('/');
    // POSIX keeps exactly two leading slashes (`//host`), but folds three+.
    let double_slash = path.starts_with("//") && !path.starts_with("///");
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last() {
                    if *last == ".." {
                        if !absolute {
                            parts.push("..");
                        }
                    } else {
                        parts.pop();
                    }
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        let prefix = if double_slash { "//" } else { "/" };
        if joined.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix}{joined}")
        }
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// Python `os.path.commonpath((first, second)) in (first, second)` for
/// normalized absolute paths.
fn paths_overlap(first: &str, second: &str) -> bool {
    if first == second || first == "/" || second == "/" {
        return true;
    }
    second.starts_with(&format!("{first}/")) || first.starts_with(&format!("{second}/"))
}

fn normalized_absolute_path(config: &JsonValue, key: &str) -> Result<String, ManifestError> {
    let value = match config.get(key) {
        Some(JsonValue::Str(text)) if !text.trim().is_empty() => text.trim(),
        _ => {
            return Err(ManifestError::new(format!(
                "'{MOTOR_CONTAINER_SNAPSHOT_CONFIG}.{key}' must be a non-empty absolute path when snapshot is enabled."
            )))
        }
    };
    let normalized = posix_normpath(value);
    if !normalized.starts_with('/') {
        return Err(ManifestError::new(format!(
            "'{MOTOR_CONTAINER_SNAPSHOT_CONFIG}.{key}' must be an absolute path, got {}.",
            py_repr(&JsonValue::Str(value.to_string()))
        )));
    }
    Ok(normalized)
}

/// Python `validate_container_snapshot_config`; `None` mirrors the reference
/// empty dict `{}` (snapshot disabled or metadata-path mode).
pub fn validate_container_snapshot_config(
    user_config: &JsonValue,
) -> Result<Option<SnapshotConfig>, ManifestError> {
    let Some(raw_config) = user_config.get(MOTOR_CONTAINER_SNAPSHOT_CONFIG) else {
        return Ok(None);
    };
    if !raw_config.is_object() {
        return Err(ManifestError::new(format!(
            "'{MOTOR_CONTAINER_SNAPSHOT_CONFIG}' must be an object."
        )));
    }
    let enabled = match raw_config.get(ENABLE_SNAPSHOT) {
        None => false,
        Some(JsonValue::Bool(flag)) => *flag,
        Some(_) => {
            return Err(ManifestError::new(format!(
                "'{MOTOR_CONTAINER_SNAPSHOT_CONFIG}.{ENABLE_SNAPSHOT}' must be a JSON boolean."
            )))
        }
    };
    if !enabled {
        return Ok(None);
    }
    if raw_config
        .get(SNAPSHOT_METADATA_PATH)
        .map(is_truthy)
        .unwrap_or(false)
    {
        return Ok(None);
    }

    let deploy_config = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .cloned()
        .unwrap_or_else(JsonValue::object);
    let deploy_mode = deploy_config
        .get(DEPLOY_MODE_CONFIG_KEY)
        .cloned()
        .unwrap_or_else(|| JsonValue::Str(DEPLOY_MODE_INFER_SERVICE_SET.to_string()));
    let is_infer_service_set = matches!(
        &deploy_mode,
        JsonValue::Str(text) if text == DEPLOY_MODE_INFER_SERVICE_SET
    );
    if !is_infer_service_set {
        return Err(ManifestError::new(
            "Container snapshot is supported only when motor_deploy_config.deploy_mode is 'infer_service_set'.",
        ));
    }

    let host_snapshot_image_path = normalized_absolute_path(raw_config, HOST_SNAPSHOT_IMAGE_PATH)?;
    let mnt_mount_path = normalized_absolute_path(raw_config, SNAPSHOT_MNT_PATH)?;
    let device_snapshot_weight_path =
        normalized_absolute_path(raw_config, DEVICE_SNAPSHOT_WEIGHT_PATH)?;
    if paths_overlap(&host_snapshot_image_path, &mnt_mount_path) {
        return Err(ManifestError::new(format!(
            "'{MOTOR_CONTAINER_SNAPSHOT_CONFIG}.{HOST_SNAPSHOT_IMAGE_PATH}' and \
             '{MOTOR_CONTAINER_SNAPSHOT_CONFIG}.{SNAPSHOT_MNT_PATH}' must not overlap."
        )));
    }
    Ok(Some(SnapshotConfig {
        host_snapshot_image_path,
        mnt_mount_path,
        device_snapshot_weight_path,
    }))
}

fn readiness_probe() -> YamlValue {
    YamlValue::Map(vec![
        (
            "exec".to_string(),
            YamlValue::Map(vec![(
                "command".to_string(),
                YamlValue::Seq(vec![
                    YamlValue::Str("bash".to_string()),
                    YamlValue::Str("-c".to_string()),
                    YamlValue::Str("$CONFIGMAP_PATH/probe.sh readiness".to_string()),
                ]),
            )]),
        ),
        ("periodSeconds".to_string(), YamlValue::Int(5)),
        ("timeoutSeconds".to_string(), YamlValue::Int(4)),
        ("failureThreshold".to_string(), YamlValue::Int(12)),
    ])
}

fn replace_named_item(
    items: &mut Vec<YamlValue>,
    name: &str,
    values: Vec<(String, YamlValue)>,
    required: bool,
) -> Result<(), ManifestError> {
    let mut replacement = vec![(NAME.to_string(), YamlValue::Str(name.to_string()))];
    replacement.extend(values);
    let replacement = YamlValue::Map(replacement);
    if let Some(index) = items
        .iter()
        .position(|item| item.get(NAME).and_then(YamlValue::as_str) == Some(name))
    {
        items[index] = replacement;
        return Ok(());
    }
    if required {
        return Err(ManifestError::new(format!(
            "Container snapshot base template is missing required item '{name}'."
        )));
    }
    items.push(replacement);
    Ok(())
}

fn remove_named_items(items: &mut Vec<YamlValue>, names: &[&str]) {
    items.retain(|item| {
        !item
            .get(NAME)
            .and_then(YamlValue::as_str)
            .map(|name| names.contains(&name))
            .unwrap_or(false)
    });
}

fn configure_snapshot_metadata(role: &mut YamlValue) {
    role.map_entry(METADATA)
        .map_entry(LABELS)
        .set(SNAPSHOT_LABEL, YamlValue::Str("true".to_string()));
    let pod_template = role.map_entry(SPEC).map_entry(TEMPLATE);
    pod_template.map_entry(METADATA).map_entry(LABELS).set(
        FAULT_SCHEDULING_LABEL,
        YamlValue::Str(SNAPSHOT_FAULT_SCHEDULING.to_string()),
    );
}

fn configure_snapshot_runtime(container: &mut YamlValue, snapshot_config: &SnapshotConfig) {
    container.set("readinessProbe", readiness_probe());
    let env = container
        .seq_entry_mut(ENV)
        .expect("container env is a list");
    let _ = replace_named_item(
        env,
        "CRIU_LOG_LEVEL",
        vec![(VALUE.to_string(), YamlValue::Str("3".to_string()))],
        false,
    );
    let _ = replace_named_item(
        env,
        SNAPSHOT_HOST_DIR_ENV,
        vec![(
            VALUE.to_string(),
            YamlValue::Str(snapshot_config.host_snapshot_image_path.clone()),
        )],
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn set_host_path_mount(
    container: &mut YamlValue,
    pod_spec: &mut YamlValue,
    name: &str,
    mount_path: &str,
    host_path: &str,
    host_path_type: Option<&str>,
    mount_propagation: Option<&str>,
    required: bool,
) -> Result<(), ManifestError> {
    let mut mount_values = vec![(
        MOUNT_PATH.to_string(),
        YamlValue::Str(mount_path.to_string()),
    )];
    if let Some(propagation) = mount_propagation {
        mount_values.push((
            "mountPropagation".to_string(),
            YamlValue::Str(propagation.to_string()),
        ));
    }
    {
        let mounts = container
            .seq_entry_mut(VOLUME_MOUNTS)
            .expect("container volumeMounts is a list");
        replace_named_item(mounts, name, mount_values, required)?;
    }

    let mut host_path_entries = vec![(PATH.to_string(), YamlValue::Str(host_path.to_string()))];
    if let Some(kind) = host_path_type {
        host_path_entries.push((STORAGE_TYPE.to_string(), YamlValue::Str(kind.to_string())));
    }
    let volume_values = vec![(HOST_PATH.to_string(), YamlValue::Map(host_path_entries))];
    {
        let volumes = pod_spec
            .seq_entry_mut(VOLUMES)
            .expect("pod spec volumes is a list");
        replace_named_item(volumes, name, volume_values, required)?;
    }
    Ok(())
}

fn configure_snapshot_storage(
    container: &mut YamlValue,
    pod_spec: &mut YamlValue,
    snapshot_config: &SnapshotConfig,
    is_a3: bool,
) -> Result<(), ManifestError> {
    {
        let mounts = container
            .seq_entry_mut(VOLUME_MOUNTS)
            .expect("container volumeMounts is a list");
        remove_named_items(mounts, SNAPSHOT_EXCLUDED_VOLUME_NAMES);
    }
    {
        let volumes = pod_spec
            .seq_entry_mut(VOLUMES)
            .expect("pod spec volumes is a list");
        remove_named_items(volumes, SNAPSHOT_EXCLUDED_VOLUME_NAMES);
    }
    set_host_path_mount(
        container,
        pod_spec,
        SNAPSHOT_MNT,
        &snapshot_config.mnt_mount_path,
        &snapshot_config.mnt_mount_path,
        None,
        None,
        true,
    )?;
    set_host_path_mount(
        container,
        pod_spec,
        SNAPSHOT_WEIGHT,
        "/snapshot/weight",
        &snapshot_config.device_snapshot_weight_path,
        Some("DirectoryOrCreate"),
        None,
        false,
    )?;
    set_host_path_mount(
        container,
        pod_spec,
        "ascend-driver",
        "/usr/local/Ascend/driver",
        "/usr/local/Ascend/driver",
        None,
        Some("HostToContainer"),
        true,
    )?;
    for (name, path) in SNAPSHOT_HOST_TOOLS {
        set_host_path_mount(container, pod_spec, name, path, path, None, None, false)?;
    }
    if is_a3 {
        set_host_path_mount(
            container,
            pod_spec,
            LQDCMI_PCIDEV,
            LQDCMI_PCIDEV_PATH,
            LQDCMI_PCIDEV_PATH,
            Some("CharDevice"),
            None,
            false,
        )?;
    }
    Ok(())
}

fn configure_snapshot_role(
    role: &mut YamlValue,
    snapshot_config: &SnapshotConfig,
    is_a3: bool,
) -> Result<(), ManifestError> {
    let role_name = role
        .get(NAME)
        .and_then(YamlValue::as_str)
        .unwrap_or("None")
        .to_string();
    let missing = || {
        ManifestError::new(format!(
            "Container snapshot role '{role_name}' has no container."
        ))
    };
    configure_snapshot_metadata(role);
    let pod_spec = role
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(SPEC))
        .ok_or_else(missing)?;
    let mut container = {
        let containers = pod_spec
            .get_mut(CONTAINERS)
            .and_then(YamlValue::as_seq_mut)
            .ok_or_else(missing)?;
        if containers.is_empty() {
            return Err(missing());
        }
        containers.remove(0)
    };
    configure_snapshot_runtime(&mut container, snapshot_config);
    configure_snapshot_storage(&mut container, pod_spec, snapshot_config, is_a3)?;
    let containers = pod_spec
        .get_mut(CONTAINERS)
        .and_then(YamlValue::as_seq_mut)
        .expect("containers list");
    containers.insert(0, container);
    Ok(())
}

/// Python `configure_container_snapshot`.
pub fn configure_container_snapshot(
    infer_doc: &mut YamlValue,
    user_config: &JsonValue,
) -> Result<(), ManifestError> {
    let Some(snapshot_config) = validate_container_snapshot_config(user_config)? else {
        return Ok(());
    };
    let is_a3 = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .and_then(|deploy| deploy.get(HARDWARE_TYPE))
        .and_then(JsonValue::as_str)
        .map(|hardware| HARDWARE_TYPE_A3.contains(&hardware))
        .unwrap_or(false);

    let roles = infer_doc
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(ROLES))
        .and_then(YamlValue::as_seq_mut);
    let Some(roles) = roles else {
        return Err(ManifestError::new(
            "Container snapshot template is missing engine role 'prefill'.",
        ));
    };
    for role_name in SNAPSHOT_ENGINE_ROLES {
        let index = roles
            .iter()
            .rposition(|role| role.get(NAME).and_then(YamlValue::as_str) == Some(*role_name))
            .ok_or_else(|| {
                ManifestError::new(format!(
                    "Container snapshot template is missing engine role '{role_name}'."
                ))
            })?;
        configure_snapshot_role(&mut roles[index], &snapshot_config, is_a3)?;
    }
    Ok(())
}
