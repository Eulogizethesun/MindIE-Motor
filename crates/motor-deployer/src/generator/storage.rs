// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/generator/storage.py`.
//!
//! Two independent capabilities driven by `motor_deploy_config`:
//!
//! * `storage` — a list of `pvc`/`nfs`/`hostpath` volume entries mounted into
//!   every engine pod; `pvc` entries with `storage_class_name` also get one
//!   `PersistentVolumeClaim` document each (`generate_yaml_storage_pvc`).
//! * `dshm_size` — raises the `/dev/shm` `emptyDir` `sizeLimit`.
//!
//! Validation is intentionally loud: every malformed entry is rejected with
//! the reference's message instead of emitting a manifest that only fails at
//! `kubectl apply` time.

use std::collections::BTreeMap;

use crate::deploy_utils::{is_truthy, json_to_yaml, py_repr};
use crate::json::JsonValue;
use crate::manifest::ManifestError;
use crate::yaml::{self, YamlValue};

const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
const STORAGE: &str = "storage";
const STORAGE_ENABLE: &str = "enable";
const STORAGE_TYPE: &str = "type";
const STORAGE_TYPE_PVC: &str = "pvc";
const STORAGE_TYPE_NFS: &str = "nfs";
const STORAGE_TYPE_HOSTPATH: &str = "hostpath";
const STORAGE_CLASS: &str = "storage_class_name";
const STORAGE_CLAIM_NAME: &str = "claim_name";
const STORAGE_SIZE: &str = "size";
const STORAGE_MOUNT_PATH: &str = "mount_path";
const STORAGE_ACCESS_MODE: &str = "access_mode";
const NFS_SERVER: &str = "server";
const PATH: &str = "path";
const STORAGE_HOST_PATH_TYPE: &str = "host_path_type";
const STORAGE_READ_ONLY: &str = "read_only";
const K8S_READ_ONLY: &str = "readOnly";
const DEFAULT_STORAGE_NAME: &str = "mindie-motor-store";
const DEFAULT_STORAGE_MOUNT_PATH: &str = "/mnt/store";
const DEFAULT_STORAGE_SIZE: &str = "200Gi";
const DEFAULT_STORAGE_ACCESS_MODE: &str = "ReadWriteMany";
const DSHM_SIZE: &str = "dshm_size";
const DSHM_VOLUME: &str = "dshm";

fn field<'a>(entry: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    entry.get(key)
}

fn has_key(entry: &JsonValue, key: &str) -> bool {
    entry.get(key).is_some()
}

fn entry_type(entry: &JsonValue) -> Option<&JsonValue> {
    field(entry, STORAGE_TYPE)
}

fn entry_volume_name(index: usize) -> String {
    format!("{DEFAULT_STORAGE_NAME}-{index}")
}

fn entry_mount_path(entry: &JsonValue, index: usize) -> String {
    match field(entry, STORAGE_MOUNT_PATH) {
        Some(JsonValue::Str(text)) => text.clone(),
        _ => format!("{DEFAULT_STORAGE_MOUNT_PATH}-{index}"),
    }
}

/// Python `_is_unitless_number`: a bare number or digit-only string is bytes
/// to Kubernetes, never a size. Booleans are type errors, not sizes.
fn is_unitless_number(value: &JsonValue) -> bool {
    match value {
        JsonValue::Bool(_) => false,
        JsonValue::Int(_) | JsonValue::Float(_) => true,
        JsonValue::Str(text) => {
            let trimmed = text.trim();
            let mut seen_dot = false;
            let mut digits = 0;
            for character in trimmed.chars() {
                match character {
                    '.' if !seen_dot => seen_dot = true,
                    '0'..='9' => digits += 1,
                    _ => return false,
                }
            }
            digits > 0
        }
        _ => false,
    }
}

fn validate_mount_path(entry: &JsonValue, index: usize) -> Result<(), ManifestError> {
    if !has_key(entry, STORAGE_MOUNT_PATH) {
        return Ok(());
    }
    let mount_path = field(entry, STORAGE_MOUNT_PATH).expect("key presence checked");
    let valid = matches!(mount_path, JsonValue::Str(text) if !text.trim().is_empty());
    if valid {
        return Ok(());
    }
    Err(ManifestError::new(format!(
        "'{STORAGE}[{index}].{STORAGE_MOUNT_PATH}' = {} must be a non-empty path string; omit the key to use the default '{DEFAULT_STORAGE_MOUNT_PATH}-<i>'.",
        py_repr(mount_path)
    )))
}

fn require_non_empty_string(
    entry: &JsonValue,
    index: usize,
    key: &str,
) -> Result<(), ManifestError> {
    let value = field(entry, key)
        .ok_or_else(|| ManifestError::new(format!("'{STORAGE}[{index}].{key}' is required")))?;
    match value {
        JsonValue::Str(text) if !text.trim().is_empty() => Ok(()),
        _ => Err(ManifestError::new(format!(
            "'{STORAGE}[{index}].{key}' = {} must be a non-empty string.",
            py_repr(value)
        ))),
    }
}

fn validate_optional_string(
    entry: &JsonValue,
    index: usize,
    key: &str,
) -> Result<(), ManifestError> {
    if has_key(entry, key) {
        return require_non_empty_string(entry, index, key);
    }
    Ok(())
}

fn validate_read_only(entry: &JsonValue, index: usize) -> Result<(), ManifestError> {
    if !has_key(entry, STORAGE_READ_ONLY) {
        return Ok(());
    }
    let read_only = field(entry, STORAGE_READ_ONLY).expect("key presence checked");
    if matches!(read_only, JsonValue::Bool(_)) {
        return Ok(());
    }
    Err(ManifestError::new(format!(
        "'{STORAGE}[{index}].{STORAGE_READ_ONLY}' = {} must be a JSON boolean (true/false without quotes); e.g. \"false\" (a string) would silently mount the volume read-only.",
        py_repr(read_only)
    )))
}

fn validate_pvc_size(entry: &JsonValue, index: usize) -> Result<(), ManifestError> {
    if !has_key(entry, STORAGE_SIZE) {
        return Ok(());
    }
    let size = field(entry, STORAGE_SIZE).expect("key presence checked");
    if is_unitless_number(size) {
        return Err(ManifestError::new(format!(
            "'{STORAGE}[{index}].{STORAGE_SIZE}' = {} has no unit (Kubernetes reads it as bytes); did you mean '{}Gi'? Use a quantity like '512Gi'.",
            py_repr(size),
            crate::deploy_utils::python_str(size)
        )));
    }
    require_non_empty_string(entry, index, STORAGE_SIZE)
}

fn validate_pvc_entry(entry: &JsonValue, index: usize) -> Result<(), ManifestError> {
    validate_optional_string(entry, index, STORAGE_CLAIM_NAME)?;
    if has_key(entry, STORAGE_CLAIM_NAME) {
        let provisioning_keys: Vec<&str> = [STORAGE_CLASS, STORAGE_SIZE, STORAGE_ACCESS_MODE]
            .into_iter()
            .filter(|key| has_key(entry, key))
            .collect();
        if !provisioning_keys.is_empty() {
            let rendered: Vec<JsonValue> = provisioning_keys
                .iter()
                .map(|key| JsonValue::Str((*key).to_string()))
                .collect();
            return Err(ManifestError::new(format!(
                "'{STORAGE}[{index}]' sets both '{STORAGE_CLAIM_NAME}' and {}: '{STORAGE_CLAIM_NAME}' mounts an existing PVC as-is, so provisioning keys have no effect. Drop them, or drop '{STORAGE_CLAIM_NAME}' to provision a new claim.",
                py_repr(&JsonValue::Array(rendered))
            )));
        }
        return Ok(());
    }
    if !has_key(entry, STORAGE_CLASS) {
        return Err(ManifestError::new(format!(
            "'{STORAGE}[{index}]' (pvc) needs '{STORAGE_CLASS}' or '{STORAGE_CLAIM_NAME}'. Set '{STORAGE_CLASS}' to a StorageClass that supports dynamic provisioning (ReadWriteMany when Prefill/Decode run on different nodes) to create a new claim, set '{STORAGE_CLAIM_NAME}' to mount a PVC that already exists in the deploy namespace, or use type 'nfs' with server/path to mount an NFS export directly without a provisioner."
        )));
    }
    require_non_empty_string(entry, index, STORAGE_CLASS)?;
    validate_pvc_size(entry, index)?;
    validate_optional_string(entry, index, STORAGE_ACCESS_MODE)
}

fn validate_nfs_entry(entry: &JsonValue, index: usize) -> Result<(), ManifestError> {
    if !has_key(entry, NFS_SERVER) || !has_key(entry, PATH) {
        return Err(ManifestError::new(format!(
            "'{STORAGE}[{index}]' with type 'nfs' requires both '{NFS_SERVER}' and '{PATH}' (the NFS export address and exported directory)."
        )));
    }
    require_non_empty_string(entry, index, NFS_SERVER)?;
    require_non_empty_string(entry, index, PATH)
}

fn validate_hostpath_entry(entry: &JsonValue, index: usize) -> Result<(), ManifestError> {
    if !has_key(entry, PATH) {
        return Err(ManifestError::new(format!(
            "'{STORAGE}[{index}]' with type 'hostpath' requires '{PATH}' (the directory on the node to mount)."
        )));
    }
    require_non_empty_string(entry, index, PATH)?;
    validate_optional_string(entry, index, STORAGE_HOST_PATH_TYPE)
}

fn validate_entry(entry: &JsonValue, index: usize) -> Result<(), ManifestError> {
    validate_mount_path(entry, index)?;
    validate_read_only(entry, index)?;
    let raw_type = entry_type(entry);
    let Some(raw_type) = raw_type else {
        return Err(ManifestError::new(format!(
            "'{STORAGE}[{index}].{STORAGE_TYPE}' is required; use '{STORAGE_TYPE_PVC}' (a PVC — dynamically provisioned via storage_class_name, or an existing claim via claim_name), '{STORAGE_TYPE_NFS}' (direct NFS mount) or '{STORAGE_TYPE_HOSTPATH}' (node-local directory)."
        )));
    };
    let type_name = match raw_type {
        JsonValue::Str(text) => text.as_str(),
        _ => {
            return Err(ManifestError::new(format!(
                "'{STORAGE}[{index}].{STORAGE_TYPE}' = '{}' is not supported; use '{STORAGE_TYPE_PVC}', '{STORAGE_TYPE_NFS}' or '{STORAGE_TYPE_HOSTPATH}'.",
                crate::deploy_utils::python_str(raw_type)
            )))
        }
    };
    match type_name {
        STORAGE_TYPE_PVC => validate_pvc_entry(entry, index)?,
        STORAGE_TYPE_NFS => validate_nfs_entry(entry, index)?,
        STORAGE_TYPE_HOSTPATH => validate_hostpath_entry(entry, index)?,
        other => {
            return Err(ManifestError::new(format!(
                "'{STORAGE}[{index}].{STORAGE_TYPE}' = '{other}' is not supported; use '{STORAGE_TYPE_PVC}', '{STORAGE_TYPE_NFS}' or '{STORAGE_TYPE_HOSTPATH}'."
            )))
        }
    }
    if type_name != STORAGE_TYPE_PVC {
        let claim = field(entry, STORAGE_CLAIM_NAME);
        if claim.map(is_truthy).unwrap_or(false) {
            return Err(ManifestError::new(format!(
                "'{STORAGE}[{index}].{STORAGE_CLAIM_NAME}' only applies to type '{STORAGE_TYPE_PVC}' — a '{type_name}' entry would silently ignore it and never mount the claim. Use type '{STORAGE_TYPE_PVC}' with '{STORAGE_CLAIM_NAME}' to mount the existing PVC."
            )));
        }
    }
    Ok(())
}

/// Return the validated, enabled storage specs from
/// `motor_deploy_config.storage` (a list; a single dict is tolerated as a
/// one-element list). Volume/PVC names are index-derived, so only mount-path
/// uniqueness needs checking.
pub fn get_storage_entries(user_config: &JsonValue) -> Result<Vec<&JsonValue>, ManifestError> {
    let raw = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .and_then(|deploy| deploy.get(STORAGE));
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let raw_entries: Vec<&JsonValue> = match raw {
        JsonValue::Object(_) => vec![raw],
        JsonValue::Array(items) => items.iter().collect(),
        other => {
            return Err(ManifestError::new(format!(
                "'{STORAGE}' = {} must be a list of volume specs (or a single dict); a value of any other type would silently mount nothing.",
                py_repr(other)
            )))
        }
    };
    let mut entries: Vec<&JsonValue> = Vec::new();
    for (raw_index, entry) in raw_entries.iter().enumerate() {
        if !entry.is_object() {
            return Err(ManifestError::new(format!(
                "'{STORAGE}[{raw_index}]' = {} must be an object with a '{STORAGE_TYPE}' key; skipping it would silently leave the volume unmounted.",
                py_repr(entry)
            )));
        }
        let enable = entry.get(STORAGE_ENABLE).unwrap_or(&JsonValue::Bool(true));
        let enabled = match enable {
            JsonValue::Bool(flag) => *flag,
            other => {
                return Err(ManifestError::new(format!(
                    "'{STORAGE}[{raw_index}].{STORAGE_ENABLE}' = {} must be a JSON boolean (true/false without quotes); e.g. \"false\" (a string) would silently enable the volume.",
                    py_repr(other)
                )))
            }
        };
        if enabled {
            entries.push(entry);
        }
    }
    let mut seen_mounts: BTreeMap<String, usize> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        validate_entry(entry, index)?;
        let mount = entry_mount_path(entry, index);
        if let Some(first) = seen_mounts.get(&mount) {
            return Err(ManifestError::new(format!(
                "'{STORAGE}[{index}]' resolves to duplicate mount_path '{mount}' (also '{STORAGE}[{first}]'); give each entry a distinct mount_path."
            )));
        }
        seen_mounts.insert(mount, index);
    }
    Ok(entries)
}

/// True when at least one enabled storage entry is configured.
pub fn is_storage_enabled(user_config: &JsonValue) -> Result<bool, ManifestError> {
    Ok(!get_storage_entries(user_config)?.is_empty())
}

/// Render one PVC document per enabled dynamically-provisioned `pvc` entry.
/// `nfs`/`hostpath` entries and `pvc` entries with `claim_name` need no
/// cluster-side object.
pub fn build_storage_pvc_docs(
    template_text: &str,
    user_config: &JsonValue,
    entries: Option<&[&JsonValue]>,
) -> Result<Vec<YamlValue>, ManifestError> {
    let owned: Vec<&JsonValue>;
    let entries: &[&JsonValue] = match entries {
        Some(list) => list,
        None => {
            owned = get_storage_entries(user_config)?;
            owned.as_slice()
        }
    };
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let namespace = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .and_then(|deploy| deploy.get("job_id"))
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?
        .to_string();
    let documents = yaml::parse_all(template_text)?;
    let template = documents
        .first()
        .cloned()
        .ok_or_else(|| ManifestError::new("storage_pvc template has no documents"))?;

    let mut docs = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let pvc_type = entry_type(entry).and_then(JsonValue::as_str);
        let has_claim = field(entry, STORAGE_CLAIM_NAME)
            .map(is_truthy)
            .unwrap_or(false);
        if pvc_type != Some(STORAGE_TYPE_PVC) || has_claim {
            continue;
        }
        let mut pvc = template.clone();
        let metadata = pvc
            .get_mut("metadata")
            .ok_or_else(|| ManifestError::new("storage_pvc template metadata is required"))?;
        metadata.set("namespace", YamlValue::Str(namespace.clone()));
        metadata.set("name", YamlValue::Str(entry_volume_name(index)));
        let spec = pvc
            .get_mut("spec")
            .ok_or_else(|| ManifestError::new("storage_pvc template spec is required"))?;
        let class = field(entry, STORAGE_CLASS)
            .and_then(JsonValue::as_str)
            .ok_or_else(|| ManifestError::new("storage_class_name must be a non-empty string"))?;
        spec.set("storageClassName", YamlValue::Str(class.to_string()));
        let access_mode = field(entry, STORAGE_ACCESS_MODE)
            .cloned()
            .unwrap_or_else(|| JsonValue::Str(DEFAULT_STORAGE_ACCESS_MODE.to_string()));
        spec.set(
            "accessModes",
            YamlValue::Seq(vec![json_to_yaml(&access_mode)]),
        );
        let size = field(entry, STORAGE_SIZE)
            .cloned()
            .unwrap_or_else(|| JsonValue::Str(DEFAULT_STORAGE_SIZE.to_string()));
        let requests = spec.map_entry("resources").map_entry("requests");
        requests.set("storage", json_to_yaml(&size));
        docs.push(pvc);
    }
    Ok(docs)
}

fn build_volume(entry: &JsonValue, index: usize) -> YamlValue {
    let name = entry_volume_name(index);
    match entry_type(entry).and_then(JsonValue::as_str) {
        Some(STORAGE_TYPE_NFS) => YamlValue::Map(vec![
            ("name".to_string(), YamlValue::Str(name)),
            (
                "nfs".to_string(),
                YamlValue::Map(vec![
                    (
                        NFS_SERVER.to_string(),
                        json_to_yaml(field(entry, NFS_SERVER).expect("validated")),
                    ),
                    (
                        PATH.to_string(),
                        json_to_yaml(field(entry, PATH).expect("validated")),
                    ),
                ]),
            ),
        ]),
        Some(STORAGE_TYPE_HOSTPATH) => {
            let mut host_path_source = vec![(
                PATH.to_string(),
                json_to_yaml(field(entry, PATH).expect("validated")),
            )];
            if let Some(host_type) = field(entry, STORAGE_HOST_PATH_TYPE) {
                if is_truthy(host_type) {
                    host_path_source.push((STORAGE_TYPE.to_string(), json_to_yaml(host_type)));
                }
            }
            YamlValue::Map(vec![
                ("name".to_string(), YamlValue::Str(name)),
                ("hostPath".to_string(), YamlValue::Map(host_path_source)),
            ])
        }
        _ => {
            let claim = match field(entry, STORAGE_CLAIM_NAME) {
                Some(value) if is_truthy(value) => json_to_yaml(value),
                _ => YamlValue::Str(name.clone()),
            };
            YamlValue::Map(vec![
                ("name".to_string(), YamlValue::Str(name)),
                (
                    "persistentVolumeClaim".to_string(),
                    YamlValue::Map(vec![("claimName".to_string(), claim)]),
                ),
            ])
        }
    }
}

fn sequence_entry<'a>(
    parent: &'a mut YamlValue,
    key: &str,
    label: &str,
) -> Result<&'a mut Vec<YamlValue>, ManifestError> {
    parent
        .seq_entry_mut(key)
        .ok_or_else(|| ManifestError::new(format!("{label}.{key} must be a list")))
}

/// Mount every enabled storage entry into a pod. Idempotent; no-op when empty.
/// `read_only` applies at the volume-mount level for every type.
pub fn apply_storage_volumes(
    pod_spec: &mut YamlValue,
    container: &mut YamlValue,
    user_config: &JsonValue,
    entries: Option<&[&JsonValue]>,
) -> Result<(), ManifestError> {
    let owned: Vec<&JsonValue>;
    let entries: &[&JsonValue] = match entries {
        Some(list) => list,
        None => {
            owned = get_storage_entries(user_config)?;
            owned.as_slice()
        }
    };
    if entries.is_empty() {
        return Ok(());
    }
    let volumes = sequence_entry(pod_spec, "volumes", "pod spec")?;
    let mounts = sequence_entry(container, "volumeMounts", "container")?;
    for (index, entry) in entries.iter().enumerate() {
        let name = entry_volume_name(index);
        let mount_path = entry_mount_path(entry, index);
        if !volumes
            .iter()
            .any(|volume| volume.get("name").and_then(YamlValue::as_str) == Some(name.as_str()))
        {
            volumes.push(build_volume(entry, index));
        }
        if !mounts
            .iter()
            .any(|mount| mount.get("name").and_then(YamlValue::as_str) == Some(name.as_str()))
        {
            let mut mount = vec![
                ("name".to_string(), YamlValue::Str(name)),
                ("mountPath".to_string(), YamlValue::Str(mount_path)),
            ];
            if field(entry, STORAGE_READ_ONLY)
                .map(is_truthy)
                .unwrap_or(false)
            {
                mount.push((K8S_READ_ONLY.to_string(), YamlValue::Bool(true)));
            }
            mounts.push(YamlValue::Map(mount));
        }
    }
    Ok(())
}

/// Raise the `/dev/shm` emptyDir `sizeLimit` from
/// `motor_deploy_config.dshm_size`, if set.
pub fn apply_dshm_size(
    pod_spec: &mut YamlValue,
    user_config: &JsonValue,
) -> Result<(), ManifestError> {
    let dshm_size = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .and_then(|deploy| deploy.get(DSHM_SIZE));
    let Some(dshm_size) = dshm_size else {
        return Ok(());
    };
    match dshm_size {
        JsonValue::Null => return Ok(()),
        JsonValue::Str(text) if text.is_empty() => return Ok(()),
        JsonValue::Bool(false) => return Ok(()),
        JsonValue::Bool(true) => {
            return Err(ManifestError::new(format!(
                "'{DSHM_SIZE}' = true is not a size; use a quantity like '128Gi', or false/omit to keep the template default."
            )))
        }
        other if is_unitless_number(other) => {
            return Err(ManifestError::new(format!(
                "'{DSHM_SIZE}' = '{}' has no unit (Kubernetes reads it as bytes); did you mean '{}Gi'? Use a quantity like '128Gi'.",
                crate::deploy_utils::python_str(other),
                crate::deploy_utils::python_str(other)
            )))
        }
        JsonValue::Str(_) => {}
        other => {
            return Err(ManifestError::new(format!(
                "'{DSHM_SIZE}' = {} must be a string quantity like '128Gi'.",
                py_repr(other)
            )))
        }
    }
    let JsonValue::Str(size_text) = dshm_size else {
        unreachable!("checked above");
    };
    let Some(volumes) = pod_spec.get_mut("volumes").and_then(YamlValue::as_seq_mut) else {
        return Ok(());
    };
    for volume in volumes.iter_mut() {
        let is_dshm = volume.get("name").and_then(YamlValue::as_str) == Some(DSHM_VOLUME);
        if is_dshm && volume.get("emptyDir").is_some() {
            let empty_dir = volume.map_entry("emptyDir");
            empty_dir.set("sizeLimit", YamlValue::Str(size_text.clone()));
            return Ok(());
        }
    }
    Ok(())
}
