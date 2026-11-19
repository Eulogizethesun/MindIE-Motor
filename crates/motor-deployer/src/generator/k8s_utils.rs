// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Pure port of `examples/deployer/lib/generator/k8s_utils.py` plus the
//! `lib/utils.py` helpers the manifest generators share.
//!
//! Only the deterministic, cluster-free half of the reference module lives
//! here: resource extraction, namespace rewriting, metadata merging, service
//! port selection and the KV-store environment items. `kubectl`-driven helpers
//! (`kv_store_reusable`, accelerator discovery, scale-in/out) stay with the
//! docker/deploy batch.

use crate::deploy_utils::{is_truthy, json_to_yaml, python_str};
use crate::json::JsonValue;
use crate::manifest::ManifestError;
use crate::yaml::YamlValue;

pub const KIND: &str = "kind";
pub const METADATA: &str = "metadata";
pub const SPEC: &str = "spec";
pub const TEMPLATE: &str = "template";
pub const CONTAINERS: &str = "containers";
pub const NAME: &str = "name";
pub const VALUE: &str = "value";
pub const ENV: &str = "env";
pub const IMAGE: &str = "image";
pub const IMAGE_NAME: &str = "image_name";
pub const NAMESPACE: &str = "namespace";
pub const LABELS: &str = "labels";
pub const ANNOTATIONS: &str = "annotations";
pub const ADDITIONAL_ANNOTATIONS: &str = "additional_annotations";
pub const ADDITIONAL_LABELS: &str = "additional_labels";
pub const SUBJECTS: &str = "subjects";
pub const NODE_SELECTOR: &str = "nodeSelector";
pub const PORTS: &str = "ports";
pub const NODE_PORT: &str = "nodePort";
pub const LOG_PATH: &str = "plog-path";
pub const LOGGING_CONFIG: &str = "logging_config";
pub const HOST_LOG_DIR: &str = "host_log_dir";
pub const SP_BLOCK: &str = "sp-block";
pub const ROLE_REF: &str = "roleRef";
pub const DEPLOYMENT: &str = "Deployment";
pub const SERVICE: &str = "Service";
pub const SERVICE_ACCOUNT: &str = "ServiceAccount";
pub const CLUSTER_ROLE: &str = "ClusterRole";
pub const CLUSTER_ROLE_BINDING: &str = "ClusterRoleBinding";

pub const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
pub const CONFIG_JOB_ID: &str = "job_id";
pub const MOTOR_CONTROLLER_CONFIG: &str = "motor_controller_config";
pub const MOTOR_COORDINATOR_CONFIG: &str = "motor_coordinator_config";
pub const MOTOR_NODEMANAGER_CONFIG: &str = "motor_nodemanger_config";
pub const COORDINATOR_SERVICE_NAME: &str = "coordinator_service_name";
pub const COORDINATOR_INFER_NODE_PORT: &str = "coordinator_infer_node_port";
pub const COORDINATOR_OBS_NODE_PORT: &str = "coordinator_obs_node_port";
pub const CONTROLLER_OBSERVABILITY_NODE_PORT: &str = "controller_observability_node_port";
pub const DEFAULT_HOST_LOG_DIR: &str = "/root/ascend/log";
pub const DEFAULT_COORDINATOR_INFER_SERVICE: &str = "mindie-motor-coordinator-infer";

pub const HARDWARE_TYPE: &str = "hardware_type";
pub const HARDWARE_TYPE_800I_A2: &str = "800I_A2";
pub const HARDWARE_TYPE_A2: &[&str] = &["800I_A2", "800T_A2"];
pub const HARDWARE_TYPE_A3: &[&str] = &["800I_A3", "800T_A3"];
pub const HARDWARE_TYPE_A5: &[&str] = &["Ascend950", "Ascend950-Pod16"];

pub const KV_STORE_BACKEND: &str = "kv_store_backend";
pub const MMC_STORE_BACKEND: &str = "memcache";
pub const YUANRONG_STORE_BACKEND: &str = "yuanrong";
pub const DEFAULT_MMC_LOCAL_CONFIG_PATH: &str =
    "/usr/local/Ascend/pyMotor/conf/mmc-local-inprocess.conf";
pub const ENV_KVS_MASTER_SERVICE: &str = "KVS_MASTER_SERVICE";
pub const ENV_KV_STORE_BACKEND: &str = "KV_STORE_BACKEND";
pub const ENV_MMC_LOCAL_CONFIG_PATH: &str = "MMC_LOCAL_CONFIG_PATH";
pub const ENV_MMC_LOCAL_SERVICE_MODE: &str = "MMC_LOCAL_SERVICE_MODE";
pub const ENV_ETCD_ADDRESS: &str = "ETCD_ADDRESS";

/// Document indices returned by [`extract_resources`].
///
/// The reference returns object references; the port threads indices so the
/// caller can mutate the document vector without aliasing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resources {
    pub deployment: Option<usize>,
    pub services: Vec<usize>,
    pub rbac: Vec<usize>,
}

/// Python `{name: value, value: value}` environment entry.
pub fn env_item(name: &str, value: impl Into<String>) -> YamlValue {
    YamlValue::Map(vec![
        (NAME.to_string(), YamlValue::Str(name.to_string())),
        (VALUE.to_string(), YamlValue::Str(value.into())),
    ])
}

/// Python `hardware_type = deploy_config.get(C.HARDWARE_TYPE)`.
pub fn hardware_type_of(deploy_config: &JsonValue) -> Option<&str> {
    deploy_config.get(HARDWARE_TYPE).and_then(JsonValue::as_str)
}

/// Python `hardware_type in C.HARDWARE_TYPE_<X>`.
pub fn hardware_in(hardware_type: Option<&str>, set: &[&str]) -> bool {
    hardware_type
        .map(|value| set.contains(&value))
        .unwrap_or(false)
}

/// Python `get_json_by_path`: walk `.`-separated keys, falling back on any
/// non-mapping step or missing key.
pub fn get_json_by_path<'a>(
    data: &'a JsonValue,
    path: &str,
    default: Option<&'a JsonValue>,
) -> Option<&'a JsonValue> {
    let mut current = data;
    for key in path.split('.') {
        if current.as_object().is_none() {
            return default;
        }
        match current.get(key) {
            Some(value) => current = value,
            None => return default,
        }
    }
    Some(current)
}

/// Python `lib.utils.resolve_workload_image`.
pub fn resolve_workload_image(
    user_config: &JsonValue,
    component: Option<&JsonValue>,
) -> Result<String, ManifestError> {
    if let Some(component) = component.filter(|value| value.is_object()) {
        let text = component
            .get(IMAGE_NAME)
            .filter(|value| is_truthy(value))
            .map(python_str)
            .unwrap_or_default();
        let text = text.trim();
        if !text.is_empty() {
            return Ok(text.to_string());
        }
    }
    user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .and_then(|deploy| deploy.get(IMAGE_NAME))
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.image_name is required"))
}

/// Python `lib.utils.is_observability_service_name`:
/// `"observability" in name` or the `(^|[-_])obs($|[-_])` token match.
pub fn is_observability_service_name(service_name: &str) -> bool {
    let lower = service_name.to_lowercase();
    if lower.contains("observability") {
        return true;
    }
    let bytes = lower.as_bytes();
    let mut search_from = 0;
    while let Some(offset) = lower[search_from..].find("obs") {
        let start = search_from + offset;
        let end = start + 3;
        let before = start == 0 || matches!(bytes[start - 1], b'-' | b'_');
        let after = end == bytes.len() || matches!(bytes[end], b'-' | b'_');
        if before && after {
            return true;
        }
        search_from = end;
    }
    false
}

/// Python `lib.utils.get_coordinator_service_name`.
pub fn get_coordinator_service_name(deploy_config: &JsonValue) -> String {
    let stripped = match deploy_config.get(COORDINATOR_SERVICE_NAME) {
        Some(JsonValue::Str(text)) => text.trim().to_string(),
        Some(_) => String::new(),
        None => String::new(),
    };
    if stripped.is_empty() {
        DEFAULT_COORDINATOR_INFER_SERVICE.to_string()
    } else {
        stripped
    }
}

/// Python `lib.utils.apply_node_selector_override`.
pub fn apply_node_selector_override(
    pod_spec: &mut YamlValue,
    deploy_config: &JsonValue,
    selector_key: &str,
) -> Result<(), ManifestError> {
    let Some(selector) = deploy_config.get(selector_key) else {
        return Ok(());
    };
    if !is_truthy(selector) {
        return Ok(());
    }
    let entries = selector.as_object().ok_or_else(|| {
        ManifestError::new(format!(
            "{MOTOR_DEPLOY_CONFIG}.{selector_key} must be a JSON object"
        ))
    })?;
    if pod_spec.get(NODE_SELECTOR).is_none() {
        pod_spec.set(NODE_SELECTOR, YamlValue::Map(Vec::new()));
    }
    let node_selector = pod_spec
        .get_mut(NODE_SELECTOR)
        .ok_or_else(|| ManifestError::new("pod spec nodeSelector must be a mapping"))?;
    for (key, value) in entries {
        node_selector.set(key, json_to_yaml(value));
    }
    Ok(())
}

fn merge_metadata_kv(metadata: &mut YamlValue, entries: Option<&JsonValue>, key: &str) {
    let Some(entries) = entries.and_then(|value| value.as_object()) else {
        return;
    };
    if entries.is_empty() || metadata.as_map().is_none() {
        return;
    }
    let replace = metadata
        .get(key)
        .map(|target| target.as_map().is_none())
        .unwrap_or(true);
    if replace {
        metadata.set(key, YamlValue::Map(Vec::new()));
    }
    if let Some(target) = metadata.get_mut(key) {
        for (name, value) in entries {
            if !name.trim().is_empty() {
                target.set(name, json_to_yaml(value));
            }
        }
    }
}

fn merge_role_metadata(metadata: Option<&mut YamlValue>, role_config: Option<&JsonValue>) {
    let Some(metadata) = metadata else {
        return;
    };
    let Some(role_config) = role_config.filter(|value| value.is_object()) else {
        return;
    };
    merge_metadata_kv(
        metadata,
        role_config.get(ADDITIONAL_ANNOTATIONS),
        ANNOTATIONS,
    );
    merge_metadata_kv(metadata, role_config.get(ADDITIONAL_LABELS), LABELS);
}

/// Python `k8s_utils.apply_additional_labels_annotations`.
pub fn apply_additional_labels_annotations(
    workload: &mut YamlValue,
    role_config: Option<&JsonValue>,
) {
    if workload.as_map().is_none() {
        return;
    }
    merge_role_metadata(workload.get_mut(METADATA), role_config);
    let template_metadata = workload
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(METADATA));
    merge_role_metadata(template_metadata, role_config);
}

/// Python `k8s_utils.extract_resources` over a loaded document list.
pub fn extract_resources(documents: &[YamlValue]) -> Resources {
    let mut resources = Resources::default();
    for (index, item) in documents.iter().enumerate() {
        match item.get(KIND).and_then(YamlValue::as_str) {
            Some(DEPLOYMENT) => resources.deployment = Some(index),
            Some(SERVICE) => resources.services.push(index),
            _ => resources.rbac.push(index),
        }
    }
    resources
}

fn document_mut<'a>(
    documents: &'a mut [YamlValue],
    index: usize,
    label: &str,
) -> Result<&'a mut YamlValue, ManifestError> {
    documents
        .get_mut(index)
        .ok_or_else(|| ManifestError::new(format!("{label} template is missing document {index}")))
}

/// Python `data[index]` with a generator-specific error message.
pub fn document_at<'a>(
    documents: &'a mut [YamlValue],
    index: usize,
    label: &str,
) -> Result<&'a mut YamlValue, ManifestError> {
    document_mut(documents, index, label)
}

/// Python `document[C.METADATA][C.NAMESPACE] = namespace`.
pub fn set_namespace(document: &mut YamlValue, namespace: &str) -> Result<(), ManifestError> {
    document
        .get_mut(METADATA)
        .ok_or_else(|| ManifestError::new("document metadata is required"))?
        .set(NAMESPACE, YamlValue::Str(namespace.to_string()));
    Ok(())
}

/// Python `document[C.SPEC][C.TEMPLATE][C.SPEC]`.
pub fn pod_spec(document: &mut YamlValue) -> Result<&mut YamlValue, ManifestError> {
    document
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(SPEC))
        .ok_or_else(|| ManifestError::new("workload spec.template.spec is required"))
}

/// Python `pod_spec[C.CONTAINERS][0]`.
pub fn first_container(document: &mut YamlValue) -> Result<&mut YamlValue, ManifestError> {
    document
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(SPEC))
        .and_then(|spec| spec.get_mut(CONTAINERS))
        .and_then(|containers| containers.as_seq_mut())
        .and_then(|containers| containers.first_mut())
        .ok_or_else(|| ManifestError::new("workload spec.template.spec.containers[0] is required"))
}

/// Python `container.setdefault(C.ENV, [])`.
pub fn ensure_env(container: &mut YamlValue) -> &mut YamlValue {
    if container.get(ENV).is_none() {
        container.set(ENV, YamlValue::Seq(Vec::new()));
    }
    container.get_mut(ENV).expect("env initialized")
}

/// Run `mutate(pod_spec, first_container)` in one borrow-safe step.
///
/// Python's `pod_spec = ...; container = pod_spec[C.CONTAINERS][0]` aliases two
/// parts of the same tree. The port temporarily detaches the first container,
/// hands both halves to the caller, then puts it back.
pub fn with_first_container<F>(document: &mut YamlValue, mutate: F) -> Result<(), ManifestError>
where
    F: FnOnce(&mut YamlValue, &mut YamlValue) -> Result<(), ManifestError>,
{
    let mut container = {
        let pod = pod_spec(document)?;
        let containers = pod
            .get_mut(CONTAINERS)
            .and_then(YamlValue::as_seq_mut)
            .ok_or_else(|| {
                ManifestError::new("workload spec.template.spec.containers is required")
            })?;
        if containers.is_empty() {
            return Err(ManifestError::new(
                "workload spec.template.spec.containers[0] is required",
            ));
        }
        containers.remove(0)
    };
    let result = {
        let pod = pod_spec(document)?;
        mutate(pod, &mut container)
    };
    let restore = |document: &mut YamlValue| -> Result<(), ManifestError> {
        let pod = pod_spec(document)?;
        let containers = pod
            .get_mut(CONTAINERS)
            .and_then(YamlValue::as_seq_mut)
            .ok_or_else(|| {
                ManifestError::new("workload spec.template.spec.containers is required")
            })?;
        containers.insert(0, container);
        Ok(())
    };
    restore(document)?;
    result
}

fn metadata_name(document: &YamlValue) -> Result<&str, ManifestError> {
    document
        .get(METADATA)
        .and_then(|metadata| metadata.get(NAME))
        .and_then(YamlValue::as_str)
        .ok_or_else(|| ManifestError::new("document metadata.name is required"))
}

fn set_metadata_name(document: &mut YamlValue, name: String) -> Result<(), ManifestError> {
    let metadata = document
        .get_mut(METADATA)
        .ok_or_else(|| ManifestError::new("document metadata is required"))?;
    metadata.set(NAME, YamlValue::Str(name));
    Ok(())
}

/// Python `k8s_utils.set_rbac_namespace`.
pub fn set_rbac_namespace(
    documents: &mut [YamlValue],
    rbac: &[usize],
    namespace: &str,
) -> Result<(), ManifestError> {
    for index in rbac {
        let document = document_mut(documents, *index, "controller")?;
        match document.get(KIND).and_then(YamlValue::as_str) {
            Some(SERVICE_ACCOUNT) => {
                document
                    .get_mut(METADATA)
                    .ok_or_else(|| ManifestError::new("document metadata is required"))?
                    .set(NAMESPACE, YamlValue::Str(namespace.to_string()));
            }
            Some(CLUSTER_ROLE) => {
                let name = metadata_name(document)?.to_string();
                set_metadata_name(document, format!("{name}-{namespace}"))?;
            }
            Some(CLUSTER_ROLE_BINDING) => {
                let name = metadata_name(document)?.to_string();
                set_metadata_name(document, format!("{name}-{namespace}"))?;
                if let Some(role_ref) = document.get_mut(ROLE_REF).filter(|value| !value.is_null())
                {
                    if let Some(role_name) = role_ref.get(NAME).and_then(YamlValue::as_str) {
                        let scoped = format!("{role_name}-{namespace}");
                        role_ref.set(NAME, YamlValue::Str(scoped));
                    }
                }
                if let Some(subjects) = document.get_mut(SUBJECTS).and_then(YamlValue::as_seq_mut) {
                    for subject in subjects {
                        if subject.get(KIND).and_then(YamlValue::as_str) == Some(SERVICE_ACCOUNT) {
                            subject.set(NAMESPACE, YamlValue::Str(namespace.to_string()));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Python `k8s_utils.set_services_namespace`.
pub fn set_services_namespace(
    documents: &mut [YamlValue],
    services: &[usize],
    namespace: &str,
) -> Result<(), ManifestError> {
    for index in services {
        let document = document_mut(documents, *index, "controller")?;
        document
            .get_mut(METADATA)
            .ok_or_else(|| ManifestError::new("document metadata is required"))?
            .set(NAMESPACE, YamlValue::Str(namespace.to_string()));
    }
    Ok(())
}

/// Python `lib.utils.modify_log_mount`.
pub fn modify_log_mount(
    deployment: &mut YamlValue,
    user_config: &JsonValue,
    app_type: &str,
) -> Result<(), ManifestError> {
    let config_key = match app_type {
        "mindie-motor-controller" => MOTOR_CONTROLLER_CONFIG,
        "mindie-motor-coordinator" => MOTOR_COORDINATOR_CONFIG,
        _ => MOTOR_NODEMANAGER_CONFIG,
    };
    let mut host_log_dir = JsonValue::Str(DEFAULT_HOST_LOG_DIR.to_string());
    if let Some(section) = get_json_by_path(user_config, config_key, None) {
        if is_truthy(section) {
            if let Some(value) = get_json_by_path(section, "logging_config.host_log_dir", None) {
                host_log_dir = value.clone();
            }
        }
    }
    let volumes = deployment
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(SPEC))
        .and_then(|spec| spec.get_mut("volumes"))
        .and_then(YamlValue::as_seq_mut)
        .ok_or_else(|| ManifestError::new("deployment spec.template.spec.volumes is required"))?;
    for volume in volumes {
        if volume.get(NAME).and_then(YamlValue::as_str) == Some(LOG_PATH) {
            if let Some(host_path) = volume.get_mut("hostPath") {
                host_path.set("path", json_to_yaml(&host_log_dir));
            }
        }
    }
    Ok(())
}

/// Python `lib.utils.get_deploy_node_port`.
pub fn get_deploy_node_port(
    deploy_config: &JsonValue,
    key: &str,
    default: Option<i64>,
) -> Result<Option<i64>, ManifestError> {
    let Some(value) = deploy_config.get(key) else {
        return Ok(default);
    };
    let invalid = || {
        ManifestError::new(format!(
            "{MOTOR_DEPLOY_CONFIG}.{key} must be an integer or '-'"
        ))
    };
    match value {
        JsonValue::Null => Ok(default),
        JsonValue::Str(text) => {
            let trimmed = text.trim();
            if trimmed == "-" {
                return Ok(None);
            }
            if trimmed.is_empty() {
                return Ok(default);
            }
            trimmed.parse::<i64>().map(Some).map_err(|_| invalid())
        }
        JsonValue::Int(number) => Ok(Some(*number)),
        JsonValue::Bool(flag) => Ok(Some(i64::from(*flag))),
        JsonValue::Float(number) => Ok(Some(*number as i64)),
        _ => Err(invalid()),
    }
}

/// Python `lib.utils.apply_service_node_port`.
pub fn apply_service_node_port(
    service: &mut YamlValue,
    deploy_config: &JsonValue,
    config_key: &str,
) -> Result<(), ManifestError> {
    let missing = || {
        ManifestError::new(format!(
            "Service ports not found when applying {config_key}"
        ))
    };
    let ports = service
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(PORTS))
        .and_then(YamlValue::as_seq_mut)
        .ok_or_else(missing)?;
    let first = ports.first_mut().ok_or_else(missing)?;
    let default = first.get(NODE_PORT).and_then(YamlValue::as_i64);
    match get_deploy_node_port(deploy_config, config_key, default)? {
        Some(node_port) => first.set(NODE_PORT, YamlValue::Int(node_port)),
        None => {
            first.remove(NODE_PORT);
        }
    }
    Ok(())
}

/// Python `k8s_utils.prune_metadata_annotations`.
pub fn prune_metadata_annotations(metadata: &mut YamlValue, key: &str) {
    let Some(annotations) = metadata
        .get_mut(ANNOTATIONS)
        .filter(|value| value.as_map().is_some())
    else {
        return;
    };
    annotations.remove(key);
    let empty = annotations.as_map().map(Vec::is_empty).unwrap_or(false);
    if empty {
        metadata.remove(ANNOTATIONS);
    }
}

/// Python `k8s_utils.apply_sp_block_annotation`.
pub fn apply_sp_block_annotation(metadata: &mut YamlValue, sp_block_num: i64, hardware_type: &str) {
    if HARDWARE_TYPE_A2.contains(&hardware_type) {
        prune_metadata_annotations(metadata, SP_BLOCK);
        return;
    }
    if metadata.get(ANNOTATIONS).is_none() {
        metadata.set(ANNOTATIONS, YamlValue::Map(Vec::new()));
    }
    let Some(annotations) = metadata
        .get_mut(ANNOTATIONS)
        .filter(|value| value.as_map().is_some())
    else {
        return;
    };
    if annotations.get(SP_BLOCK).is_some() {
        return;
    }
    annotations.set(SP_BLOCK, YamlValue::Str(sp_block_num.to_string()));
}

pub const SCHEDULING_QUEUE: &str = "scheduling_queue";
pub const VOLCANO_QUEUE_ANNOTATION: &str = "scheduling.volcano.sh/queue-name";

/// Python `lib.utils.get_scheduling_queue`: a stripped string, else `None`.
pub fn get_scheduling_queue(deploy_config: &JsonValue) -> Option<JsonValue> {
    match deploy_config.get(SCHEDULING_QUEUE) {
        Some(JsonValue::Str(text)) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| JsonValue::Str(trimmed.to_string()))
        }
        Some(value) if is_truthy(value) => Some(value.clone()),
        _ => None,
    }
}

/// Python `lib.utils.apply_volcano_queue_annotations`.
pub fn apply_volcano_queue_annotations(metadata: &mut YamlValue, deploy_config: &JsonValue) {
    let Some(queue_name) = get_scheduling_queue(deploy_config) else {
        return;
    };
    if metadata.as_map().is_none() {
        return;
    }
    metadata
        .map_entry(ANNOTATIONS)
        .set(VOLCANO_QUEUE_ANNOTATION, json_to_yaml(&queue_name));
}

/// Python `lib.utils.get_pd_heterogeneous_chip_name`.
pub fn get_pd_heterogeneous_chip_name<'a>(
    user_config: &'a JsonValue,
    node_type: &str,
) -> Option<&'a str> {
    let section_key = match node_type {
        "p" => "motor_engine_prefill_config",
        "d" => "motor_engine_decode_config",
        _ => return None,
    };
    let section = user_config
        .get(section_key)
        .filter(|value| is_truthy(value) && value.is_object())?;
    let value = section.get("npu_chip_name")?.as_str()?;
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Python `lib.utils.get_config_key`; `None` mirrors the reference `KeyError`.
pub fn get_config_key(role_or_type: &str) -> Option<&'static str> {
    Some(match role_or_type {
        "p" | "prefill" => "motor_engine_prefill_config",
        "d" | "decode" => "motor_engine_decode_config",
        "e" | "encode" => "motor_engine_encode_config",
        "u" | "union" => "motor_engine_union_config",
        "kv-store" => "kv_cache_store_config",
        "kv-conductor" => "kv_conductor_config",
        _ => return None,
    })
}

/// Python `k8s_utils.build_kv_store_env_items`.
pub fn build_kv_store_env_items(state: &crate::manifest::ManifestState) -> Vec<YamlValue> {
    let mut items = vec![
        env_item(ENV_KVS_MASTER_SERVICE, state.kv_store_service.clone()),
        env_item(ENV_KV_STORE_BACKEND, state.kv_store_backend.clone()),
    ];
    if state.kv_store_backend == MMC_STORE_BACKEND {
        items.push(env_item(
            ENV_MMC_LOCAL_CONFIG_PATH,
            DEFAULT_MMC_LOCAL_CONFIG_PATH,
        ));
        if !state.mmc_local_service_mode.is_empty() {
            items.push(env_item(
                ENV_MMC_LOCAL_SERVICE_MODE,
                state.mmc_local_service_mode.clone(),
            ));
        }
    } else if state.kv_store_backend == YUANRONG_STORE_BACKEND
        && !state.yuanrong_etcd_address.is_empty()
    {
        items.push(env_item(
            ENV_ETCD_ADDRESS,
            state.yuanrong_etcd_address.clone(),
        ));
    }
    items
}
