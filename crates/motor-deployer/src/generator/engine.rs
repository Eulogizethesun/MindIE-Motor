// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/generator/engine.py`.
//!
//! `generate_yaml_engine` renders one Deployment per engine instance
//! (`e*` encode, `p*` prefill, `d*` decode, or `u*` hybrid union) from
//! `engine_template.yaml`. The reference reads the template and writes files;
//! the port takes the template text, returns `(file_name, documents)` pairs and
//! takes `generate_unique_id()` as a parameter so golden tests can freeze it.
//!
//! Two reference inputs come from the cluster rather than the config:
//! `get_accelerator_type_from_cluster` (A2/A3 node selectors) and the `env.json`
//! A5/host-IPC flags. Both are injected through [`ManifestState`].

use crate::container_ipc::{apply_k8s_host_ipc, apply_k8s_host_ipc_container};
use crate::deploy_utils::{is_true_or_one, is_truthy, json_to_yaml, python_int};
use crate::generator::k8s_utils::{self, env_item, LABELS, METADATA, NAME};
use crate::generator::storage::{apply_dshm_size, apply_storage_volumes};
use crate::json::JsonValue;
use crate::manifest::{ManifestError, ManifestState};
use crate::yaml::{self, YamlValue};

const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
const MOTOR_CONTROLLER_CONFIG: &str = "motor_controller_config";
const MOTOR_ENGINE_PREFILL_CONFIG: &str = "motor_engine_prefill_config";
const MOTOR_ENGINE_UNION_CONFIG: &str = "motor_engine_union_config";
const MOTOR_ENGINE_ENCODE_CONFIG: &str = "motor_engine_encode_config";
const MOTOR_ENGINE_DECODE_CONFIG: &str = "motor_engine_decode_config";
const ENGINE_CONFIG: &str = "engine_config";

const SPEC: &str = "spec";
const TEMPLATE: &str = "template";
const ENV: &str = "env";
const IMAGE: &str = "image";
const NAMESPACE: &str = "namespace";
const APP: &str = "app";
const JOB_NAME: &str = "job-name";
const SELECTOR: &str = "selector";
const MATCHLABELS: &str = "matchLabels";
const REPLICAS: &str = "replicas";
const NODE_SELECTOR: &str = "nodeSelector";
const RESOURCES: &str = "resources";
const REQUESTS: &str = "requests";
const LIMITS: &str = "limits";
const VOLUMES: &str = "volumes";
const VOLUME_MOUNTS: &str = "volumeMounts";
const HOST_PATH: &str = "hostPath";
const PATH: &str = "path";
const MOUNT_PATH: &str = "mountPath";
const SECURITY_CONTEXT: &str = "securityContext";
const PRIVILEGED: &str = "privileged";
const ALLOW_PRIVILEGE_ESCALATION: &str = "allowPrivilegeEscalation";
const HOST_NETWORK: &str = "hostNetwork";
const DNS_POLICY: &str = "dnsPolicy";
const DNS_POLICY_CLUSTER_FIRST_WITH_HOST_NET: &str = "ClusterFirstWithHostNet";
const DNS_CONFIG: &str = "dnsConfig";
const DNS_OPTIONS: &str = "options";
const A5_DNS_NDOTS_OPTION: &str = "ndots";
const A5_DNS_NDOTS_VALUE: &str = "2";

const HARDWARE_TYPE: &str = "hardware_type";
const HARDWARE_TYPE_800I_A2: &str = "800I_A2";
const JOB_ID: &str = "job_id";
const HYBRID_INSTANCES_NUM: &str = "hybrid_instances_num";
const SINGLE_HYBRID_INSTANCE_POD_NUM: &str = "single_hybrid_instance_pod_num";
const HYBRID_POD_NPU_NUM: &str = "hybrid_pod_npu_num";
const SINGER_E_INSTANCES_NUM: &str = "single_e_instance_pod_num";
const SINGER_P_INSTANCES_NUM: &str = "single_p_instance_pod_num";
const SINGER_D_INSTANCES_NUM: &str = "single_d_instance_pod_num";
const E_POD_NPU_NUM: &str = "e_pod_npu_num";
const P_POD_NPU_NUM: &str = "p_pod_npu_num";
const D_POD_NPU_NUM: &str = "d_pod_npu_num";
const E_INSTANCES_NUM: &str = "e_instances_num";
const P_INSTANCES_NUM: &str = "p_instances_num";
const D_INSTANCES_NUM: &str = "d_instances_num";
const ASCEND_910_NPU_NUM: &str = "huawei.com/Ascend910";
const ASCEND_950_NPU_NUM: &str = "huawei.com/npu";
const ACCELERATOR: &str = "accelerator";
const ACCELERATOR_TYPE: &str = "accelerator-type";
const ACCELERATOR_910: &str = "huawei-Ascend910";
const ACCELERATOR_A5: &str = "huawei-npu";
const NPU_CHIP_NAME_LABEL: &str = "huawei.com/npu.chip.name";
const RING_CONTROLLER_ATLAS_LABEL: &str = "ring-controller.atlas";
const FAULT_SCHEDULING_LABEL: &str = "fault-scheduling";
const FAULT_SCHEDULING_EXTERNAL_FORCE_POD_FAILED: &str = "external-force-pod-failed";
const POD_RESCHEDULING_LABEL: &str = "pod-rescheduling";
const POD_RESCHEDULING_ON: &str = "on";
const HUAWEI_SCHEDULE_POLICY_ANNOTATION: &str = "huawei.com/schedule_policy";
const A5_SCHEDULE_POLICY: &str = "chip8-node8";
const FAULT_TOLERANCE_CONFIG: &str = "fault_tolerance_config";
const ENABLE_FAULT_TOLERANCE: &str = "enable_fault_tolerance";
const ENABLE_FAULT_TOLERANCE_KEBAB: &str = "enable-fault-tolerance";
const ENABLE_DP_SCALE_DOWN: &str = "enable_dp_scale_down";
const ENGINE_TYPE: &str = "engine_type";
const ENGINE_TYPE_MINDIE_LLM: &str = "mindie-llm";
const ENGINE_TYPE_MINDIE_SERVER: &str = "mindie-server";
const ENGINE_TYPE_SGLANG: &str = "sglang";
const ENV_ROLE: &str = "ROLE";
const ENV_JOB_NAME: &str = "JOB_NAME";
const ENV_CONTROLLER_SERVICE: &str = "CONTROLLER_SERVICE";
const ENV_COORDINATOR_SERVICE: &str = "COORDINATOR_SERVICE";
const ENV_COORDINATOR_INFER_SERVICE: &str = "COORDINATOR_INFER_SERVICE";
const ENV_COORDINATOR_OBS_SERVICE: &str = "COORDINATOR_OBS_SERVICE";
const ENV_ASCEND_MF_STORE_URL: &str = "ASCEND_MF_STORE_URL";
const ENV_ASCEND_MF_TRANSFER_PROTOCOL: &str = "ASCEND_MF_TRANSFER_PROTOCOL";
const ENV_SGLANG_HOST_IP: &str = "SGLANG_HOST_IP";
const DEFAULT_MF_STORE_PORT: i64 = 50089;
const INSTANCE_NUM_ZERO: i64 = 0;
const INSTANCE_NUM_MAX: i64 = 16;
const ROLE_ENCODE: &str = "encode";
const ROLE_PREFILL: &str = "prefill";
const ROLE_DECODE: &str = "decode";
const ROLE_UNION: &str = "union";
const NODE_TYPE_E: &str = "e";
const NODE_TYPE_P: &str = "p";
const NODE_TYPE_D: &str = "d";
const NODE_TYPE_U: &str = "u";
const ENCODE_NODE_SELECTOR: &str = "encode_node_selector";
const PREFILL_NODE_SELECTOR: &str = "prefill_node_selector";
const DECODE_NODE_SELECTOR: &str = "decode_node_selector";
const WEIGHT_MOUNT: &str = "weight-mount";
const WEIGHT_MOUNT_PATH: &str = "weight_mount_path";
const DEFAULT_WEIGHT_MOUNT_PATH: &str = "/mnt/weight";

/// A5 base hostPaths (the engine template already carries driver /
/// `hccn.conf`).
const A5_HOST_PATH_VOLUMES: &[(&str, &str, Option<&str>)] = &[
    ("hixlep", "/etc/hixlep", None),
    ("route-conf", "/lib/route.conf", None),
    ("urma-admin", "/usr/bin/urma_admin", Some("File")),
    ("hccl-rootinfo", "/etc/hccl_rootinfo.json", Some("File")),
];

/// Extra mounts for the opt-in A5 host-nic path (UBOE / UBG).
const A5_HOST_PATH_VOLUMES_HOST_NIC: &[(&str, &str, Option<&str>)] = &[
    ("host-sbin", "/usr/local/sbin", None),
    ("dcmi", "/usr/local/dcmi", None),
    ("ascend-firmware", "/usr/local/Ascend/firmware", None),
    ("dev-ummu", "/dev/ummu", Some("Directory")),
    ("dev-uburma", "/dev/uburma", Some("Directory")),
];

fn deploy_section(user_config: &JsonValue) -> Result<&JsonValue, ManifestError> {
    user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))
}

fn deploy_job_id(deploy_config: &JsonValue) -> Result<&str, ManifestError> {
    deploy_config
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))
}

fn required_int(value: Option<&JsonValue>, message: &str) -> Result<i64, ManifestError> {
    value
        .and_then(python_int)
        .ok_or_else(|| ManifestError::new(message))
}

/// Python `is_hybrid_deploy`: key presence, not truthiness.
pub fn is_hybrid_deploy(deploy_config: &JsonValue) -> bool {
    deploy_config.get(HYBRID_INSTANCES_NUM).is_some()
}

/// Python `obtain_engine_instance_total`.
pub fn obtain_engine_instance_total(
    deploy_config: &JsonValue,
) -> Result<(i64, i64), ManifestError> {
    if let Some(value) = deploy_config.get(HYBRID_INSTANCES_NUM) {
        let hybrid = required_int(
            Some(value),
            &format!("{HYBRID_INSTANCES_NUM} must be an integer"),
        )?;
        return Ok((hybrid, 0));
    }
    if deploy_config.get(P_INSTANCES_NUM).is_none() {
        return Err(ManifestError::new(format!(
            "{P_INSTANCES_NUM} is required in motor_deploy_config"
        )));
    }
    if deploy_config.get(D_INSTANCES_NUM).is_none() {
        return Err(ManifestError::new(format!(
            "{D_INSTANCES_NUM} is required in motor_deploy_config"
        )));
    }
    let message = format!("{P_INSTANCES_NUM} and {D_INSTANCES_NUM} must be integers");
    let p_instances = required_int(deploy_config.get(P_INSTANCES_NUM), &message)?;
    let d_instances = required_int(deploy_config.get(D_INSTANCES_NUM), &message)?;
    Ok((p_instances, d_instances))
}

/// Python `obtain_engine_e_instance_total`.
pub fn obtain_engine_e_instance_total(deploy_config: &JsonValue) -> Result<i64, ManifestError> {
    let Some(value) = deploy_config.get(E_INSTANCES_NUM) else {
        return Ok(0);
    };
    required_int(Some(value), &format!("{E_INSTANCES_NUM} must be integers"))
}

fn node_type_to_role(node_type: &str) -> Option<&'static str> {
    match node_type {
        NODE_TYPE_E => Some(ROLE_ENCODE),
        NODE_TYPE_P => Some(ROLE_PREFILL),
        NODE_TYPE_D => Some(ROLE_DECODE),
        NODE_TYPE_U => Some(ROLE_UNION),
        _ => None,
    }
}

fn config_key(node_type: &str) -> Option<&'static str> {
    k8s_utils::get_config_key(node_type)
}

fn engine_section(user_config: &JsonValue) -> &JsonValue {
    match user_config.get(MOTOR_ENGINE_PREFILL_CONFIG) {
        Some(value) if is_truthy(value) => value,
        _ => user_config
            .get(MOTOR_ENGINE_UNION_CONFIG)
            .unwrap_or(&NULL_VALUE),
    }
}

static NULL_VALUE: JsonValue = JsonValue::Null;

/// Python `update_engine_base_name`.
pub fn update_engine_base_name(user_config: &JsonValue, state: &mut ManifestState) {
    let section = engine_section(user_config);
    let engine_type = section
        .get(ENGINE_TYPE)
        .and_then(JsonValue::as_str)
        .unwrap_or(ENGINE_TYPE_MINDIE_LLM);
    state.engine_base_name = match engine_type {
        "vllm" => "vllm",
        ENGINE_TYPE_MINDIE_LLM => ENGINE_TYPE_MINDIE_SERVER,
        ENGINE_TYPE_SGLANG => ENGINE_TYPE_SGLANG,
        _ => ENGINE_TYPE_MINDIE_SERVER,
    }
    .to_string();
}

/// Python `_is_controller_dp_scale_down_enabled`.
pub fn is_controller_dp_scale_down_enabled(user_config: &JsonValue) -> bool {
    let controller = user_config
        .get(MOTOR_CONTROLLER_CONFIG)
        .filter(|value| is_truthy(value))
        .cloned()
        .unwrap_or_else(JsonValue::object);
    let ft_config = controller
        .get(FAULT_TOLERANCE_CONFIG)
        .filter(|value| is_truthy(value))
        .cloned()
        .unwrap_or_else(JsonValue::object);
    if !ft_config.is_object() {
        return false;
    }
    let enabled = ft_config
        .get(ENABLE_FAULT_TOLERANCE)
        .map(is_true_or_one)
        .unwrap_or(true);
    let scale_down = ft_config
        .get(ENABLE_DP_SCALE_DOWN)
        .map(is_true_or_one)
        .unwrap_or(false);
    enabled && scale_down
}

/// Python `_is_engine_ft_enabled`.
pub fn is_engine_ft_enabled(user_config: &JsonValue, role: Option<&str>) -> bool {
    let engine_key = match role {
        Some(ROLE_ENCODE) => MOTOR_ENGINE_ENCODE_CONFIG,
        Some(ROLE_PREFILL) => MOTOR_ENGINE_PREFILL_CONFIG,
        Some(ROLE_DECODE) => MOTOR_ENGINE_DECODE_CONFIG,
        Some(ROLE_UNION) => MOTOR_ENGINE_UNION_CONFIG,
        _ => return false,
    };
    let Some(engine) = user_config.get(engine_key).filter(|value| is_truthy(value)) else {
        return false;
    };
    let Some(native) = engine.get(ENGINE_CONFIG).filter(|value| value.is_object()) else {
        return false;
    };
    [ENABLE_FAULT_TOLERANCE, ENABLE_FAULT_TOLERANCE_KEBAB]
        .iter()
        .any(|key| native.get(key).map(is_true_or_one).unwrap_or(false))
}

/// Python `apply_engine_ft_labels`.
pub fn apply_engine_ft_labels(
    template: &mut YamlValue,
    user_config: &JsonValue,
    role: Option<&str>,
) {
    if !(is_controller_dp_scale_down_enabled(user_config)
        && is_engine_ft_enabled(user_config, role))
    {
        return;
    }
    let labels = template.map_entry(METADATA).map_entry(LABELS);
    labels.set(
        FAULT_SCHEDULING_LABEL,
        YamlValue::Str(FAULT_SCHEDULING_EXTERNAL_FORCE_POD_FAILED.to_string()),
    );
    labels.set(
        POD_RESCHEDULING_LABEL,
        YamlValue::Str(POD_RESCHEDULING_ON.to_string()),
    );
}

fn field_ref(field_path: &str) -> YamlValue {
    YamlValue::Map(vec![(
        "fieldRef".to_string(),
        YamlValue::Map(vec![(
            "fieldPath".to_string(),
            YamlValue::Str(field_path.to_string()),
        )]),
    )])
}

/// Python `build_engine_env_items`.
pub fn build_engine_env_items(
    role: &str,
    deploy_config: &JsonValue,
    job_name: &str,
    include_kv_store: bool,
    state: &ManifestState,
) -> Vec<YamlValue> {
    let mut env_items = vec![
        env_item(ENV_ROLE, role),
        env_item(ENV_JOB_NAME, job_name),
        env_item(ENV_CONTROLLER_SERVICE, state.controller_service.clone()),
        env_item(ENV_COORDINATOR_SERVICE, state.coordinator_service.clone()),
        env_item(
            ENV_COORDINATOR_INFER_SERVICE,
            state.coordinator_infer_service.clone(),
        ),
        env_item(
            ENV_COORDINATOR_OBS_SERVICE,
            state.coordinator_obs_service.clone(),
        ),
    ];
    if include_kv_store && state.kv_store_enabled {
        env_items.extend(k8s_utils::build_kv_store_env_items(state));
    }
    if state.mf_store_enabled {
        let url = format!("tcp://{}:{DEFAULT_MF_STORE_PORT}", state.mf_store_service);
        let hardware_type = deploy_config
            .get(HARDWARE_TYPE)
            .and_then(JsonValue::as_str)
            .unwrap_or(HARDWARE_TYPE_800I_A2);
        let protocol = if k8s_utils::HARDWARE_TYPE_A2.contains(&hardware_type) {
            "device_rdma"
        } else {
            "sdma"
        };
        env_items.push(env_item(ENV_ASCEND_MF_STORE_URL, url));
        env_items.push(env_item(ENV_ASCEND_MF_TRANSFER_PROTOCOL, protocol));
    }
    if state.engine_type == ENGINE_TYPE_SGLANG {
        let mut item = env_item(ENV_SGLANG_HOST_IP, "");
        item.set("valueFrom", field_ref("status.podIP"));
        item.remove("value");
        env_items.push(item);
    }
    env_items
}

fn set_engine_metadata(
    deployment: &mut YamlValue,
    deploy_config: &JsonValue,
    index: usize,
    node_type: &str,
    job_name: &str,
    state: &ManifestState,
) -> Result<(), ManifestError> {
    let namespace = deploy_job_id(deploy_config)?.to_string();
    let unique_name = format!("{}-{node_type}{index}", state.engine_base_name);
    {
        let template_metadata = deployment
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(SELECTOR))
            .and_then(|selector| selector.get_mut(MATCHLABELS))
            .ok_or_else(|| {
                ManifestError::new("engine deployment spec.selector.matchLabels is required")
            })?;
        template_metadata.set(APP, YamlValue::Str(unique_name.clone()));
    }
    let pod_metadata = deployment
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(METADATA))
        .ok_or_else(|| {
            ManifestError::new("engine deployment spec.template.metadata is required")
        })?;
    pod_metadata
        .map_entry(LABELS)
        .set(APP, YamlValue::Str(unique_name.clone()));
    k8s_utils::apply_volcano_queue_annotations(pod_metadata, deploy_config);
    let metadata = deployment
        .get_mut(METADATA)
        .ok_or_else(|| ManifestError::new("engine deployment metadata is required"))?;
    metadata.set(NAMESPACE, YamlValue::Str(namespace));
    metadata.set(NAME, YamlValue::Str(unique_name.clone()));
    let labels = metadata.map_entry(LABELS);
    labels.set(APP, YamlValue::Str(unique_name));
    labels.set(JOB_NAME, YamlValue::Str(job_name.to_string()));
    Ok(())
}

fn set_engine_env(
    container: &mut YamlValue,
    deploy_config: &JsonValue,
    node_type: &str,
    job_name: &str,
    state: &ManifestState,
) {
    let role = if node_type == NODE_TYPE_U {
        ROLE_UNION
    } else {
        match node_type {
            NODE_TYPE_E => ROLE_ENCODE,
            NODE_TYPE_P => ROLE_PREFILL,
            NODE_TYPE_D => ROLE_DECODE,
            _ => ROLE_UNION,
        }
    };
    let env = k8s_utils::ensure_env(container);
    let items = build_engine_env_items(role, deploy_config, job_name, true, state);
    if let YamlValue::Seq(entries) = env {
        entries.extend(items);
    }
}

fn instance_pod_num_key(node_type: &str) -> &'static str {
    match node_type {
        NODE_TYPE_U => SINGLE_HYBRID_INSTANCE_POD_NUM,
        NODE_TYPE_E => SINGER_E_INSTANCES_NUM,
        NODE_TYPE_P => SINGER_P_INSTANCES_NUM,
        _ => SINGER_D_INSTANCES_NUM,
    }
}

/// Python `set_engine_replicas`.
pub fn set_engine_replicas(
    deployment: &mut YamlValue,
    deploy_config: &JsonValue,
    node_type: &str,
) -> Result<(), ManifestError> {
    let key = instance_pod_num_key(node_type);
    let Some(value) = deploy_config.get(key) else {
        return Ok(());
    };
    let replicas = required_int(Some(value), &format!("{key} must be an integer"))?;
    let spec = deployment
        .get_mut(SPEC)
        .ok_or_else(|| ManifestError::new("engine deployment spec is required"))?;
    spec.set(REPLICAS, YamlValue::Int(replicas));
    Ok(())
}

/// Python `set_container_npu`.
pub fn set_container_npu(
    container: &mut YamlValue,
    npu_num: i64,
    deploy_config: Option<&JsonValue>,
) -> Result<(), ManifestError> {
    if container.get(RESOURCES).is_none() {
        return Ok(());
    }
    let resources = container
        .get_mut(RESOURCES)
        .filter(|value| value.as_map().is_some())
        .ok_or_else(|| ManifestError::new("container resources must be a mapping"))?;
    let hardware_type = deploy_config.and_then(k8s_utils::hardware_type_of);
    let use_a5 = k8s_utils::hardware_in(hardware_type, k8s_utils::HARDWARE_TYPE_A5);
    if use_a5 {
        if let Some(requests) = resources.get_mut(REQUESTS) {
            requests.remove(ASCEND_910_NPU_NUM);
        }
        if let Some(limits) = resources.get_mut(LIMITS) {
            limits.remove(ASCEND_910_NPU_NUM);
        }
        resources
            .map_entry(REQUESTS)
            .set(ASCEND_950_NPU_NUM, YamlValue::Int(npu_num));
        resources
            .map_entry(LIMITS)
            .set(ASCEND_950_NPU_NUM, YamlValue::Int(npu_num));
    } else {
        resources
            .map_entry(REQUESTS)
            .set(ASCEND_910_NPU_NUM, YamlValue::Int(npu_num));
        resources
            .map_entry(LIMITS)
            .set(ASCEND_910_NPU_NUM, YamlValue::Int(npu_num));
    }
    Ok(())
}

fn npu_key(node_type: &str) -> &'static str {
    match node_type {
        NODE_TYPE_U => HYBRID_POD_NPU_NUM,
        NODE_TYPE_E => E_POD_NPU_NUM,
        NODE_TYPE_P => P_POD_NPU_NUM,
        _ => D_POD_NPU_NUM,
    }
}

/// Python `set_engine_npu`.
pub fn set_engine_npu(
    container: &mut YamlValue,
    deploy_config: &JsonValue,
    node_type: &str,
) -> Result<(), ManifestError> {
    let key = npu_key(node_type);
    let Some(value) = deploy_config.get(key) else {
        return Ok(());
    };
    let npu_num = required_int(Some(value), &format!("{key} must be an integer"))?;
    set_container_npu(container, npu_num, Some(deploy_config))
}

/// Python `apply_a5_dns_config`.
pub fn apply_a5_dns_config(pod_spec: &mut YamlValue, deploy_config: &JsonValue) {
    let hardware_type = k8s_utils::hardware_type_of(deploy_config);
    if !k8s_utils::hardware_in(hardware_type, k8s_utils::HARDWARE_TYPE_A5)
        && !k8s_utils::hardware_in(hardware_type, k8s_utils::HARDWARE_TYPE_A3)
    {
        return;
    }
    let option = YamlValue::Map(vec![
        (
            NAME.to_string(),
            YamlValue::Str(A5_DNS_NDOTS_OPTION.to_string()),
        ),
        (
            "value".to_string(),
            YamlValue::Str(A5_DNS_NDOTS_VALUE.to_string()),
        ),
    ]);
    pod_spec.set(
        DNS_CONFIG,
        YamlValue::Map(vec![(
            DNS_OPTIONS.to_string(),
            YamlValue::Seq(vec![option]),
        )]),
    );
}

fn pop_ring_controller_atlas(labels: Option<&mut YamlValue>) {
    if let Some(labels) = labels.filter(|value| value.as_map().is_some()) {
        labels.remove(RING_CONTROLLER_ATLAS_LABEL);
    }
}

fn apply_a5_schedule_policy_annotation(metadata: &mut YamlValue) {
    metadata.map_entry(k8s_utils::ANNOTATIONS).set(
        HUAWEI_SCHEDULE_POLICY_ANNOTATION,
        YamlValue::Str(A5_SCHEDULE_POLICY.to_string()),
    );
}

/// Python `_append_a5_host_path_volumes`.
fn append_a5_host_path_volumes(
    pod_spec: &mut YamlValue,
    container: &mut YamlValue,
    state: &ManifestState,
) {
    let mut existing_volume_names: Vec<String> = pod_spec
        .get(VOLUMES)
        .and_then(YamlValue::as_seq)
        .map(|volumes| {
            volumes
                .iter()
                .filter_map(|volume| volume.get(NAME).and_then(YamlValue::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut existing_mount_names: Vec<String> = container
        .get(VOLUME_MOUNTS)
        .and_then(YamlValue::as_seq)
        .map(|mounts| {
            mounts
                .iter()
                .filter_map(|mount| mount.get(NAME).and_then(YamlValue::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut volume_defs: Vec<(&str, &str, Option<&str>)> = A5_HOST_PATH_VOLUMES.to_vec();
    if state.a5_host_nic_overlay {
        volume_defs.retain(|(name, _, _)| *name != "hixlep");
        volume_defs.extend_from_slice(A5_HOST_PATH_VOLUMES_HOST_NIC);
    }
    for (name, path, host_path_type) in volume_defs {
        if !existing_volume_names
            .iter()
            .any(|existing| existing == name)
        {
            let mut source = vec![(PATH.to_string(), YamlValue::Str(path.to_string()))];
            if let Some(host_path_type) = host_path_type {
                source.push((
                    "type".to_string(),
                    YamlValue::Str(host_path_type.to_string()),
                ));
            }
            let Some(volumes) = pod_spec.seq_entry_mut(VOLUMES) else {
                continue;
            };
            volumes.push(YamlValue::Map(vec![
                (NAME.to_string(), YamlValue::Str(name.to_string())),
                (HOST_PATH.to_string(), YamlValue::Map(source)),
            ]));
            existing_volume_names.push(name.to_string());
        }
        if !existing_mount_names.iter().any(|existing| existing == name) {
            let Some(mounts) = container.seq_entry_mut(VOLUME_MOUNTS) else {
                continue;
            };
            mounts.push(YamlValue::Map(vec![
                (NAME.to_string(), YamlValue::Str(name.to_string())),
                (MOUNT_PATH.to_string(), YamlValue::Str(path.to_string())),
            ]));
            existing_mount_names.push(name.to_string());
        }
    }
}

fn ensure_a5_ubg_host_nic_env(container: &mut YamlValue) {
    let env = k8s_utils::ensure_env(container);
    let item = YamlValue::Map(vec![
        (NAME.to_string(), YamlValue::Str("HCCL_IF_IP".to_string())),
        (
            "valueFrom".to_string(),
            YamlValue::Map(vec![(
                "fieldRef".to_string(),
                YamlValue::Map(vec![(
                    "fieldPath".to_string(),
                    YamlValue::Str("status.hostIP".to_string()),
                )]),
            )]),
        ),
    ]);
    let YamlValue::Seq(entries) = env else {
        return;
    };
    if let Some(index) = entries
        .iter()
        .position(|entry| entry.get(NAME).and_then(YamlValue::as_str) == Some("HCCL_IF_IP"))
    {
        entries[index] = item;
    } else {
        entries.push(item);
    }
}

/// Python `apply_a5_engine_pod_config`.
pub fn apply_a5_engine_pod_config(
    pod_spec: &mut YamlValue,
    container: &mut YamlValue,
    deploy_config: &JsonValue,
    state: &ManifestState,
) {
    let hardware_type = k8s_utils::hardware_type_of(deploy_config);
    if !k8s_utils::hardware_in(hardware_type, k8s_utils::HARDWARE_TYPE_A5)
        && !k8s_utils::hardware_in(hardware_type, k8s_utils::HARDWARE_TYPE_A3)
    {
        return;
    }
    if k8s_utils::hardware_in(hardware_type, k8s_utils::HARDWARE_TYPE_A5) {
        append_a5_host_path_volumes(pod_spec, container, state);
        if state.a5_host_nic_overlay {
            let security = container.map_entry(SECURITY_CONTEXT);
            security.set(PRIVILEGED, YamlValue::Bool(true));
            security.set(ALLOW_PRIVILEGE_ESCALATION, YamlValue::Bool(true));
            if state.a5_ubg_host_network {
                pod_spec.set(HOST_NETWORK, YamlValue::Bool(true));
                pod_spec.set(
                    DNS_POLICY,
                    YamlValue::Str(DNS_POLICY_CLUSTER_FIRST_WITH_HOST_NET.to_string()),
                );
                ensure_a5_ubg_host_nic_env(container);
            }
        }
    }
    apply_a5_dns_config(pod_spec, deploy_config);
}

/// Python `apply_a5_workload`.
pub fn apply_a5_workload(workload: &mut YamlValue, deploy_config: &JsonValue) {
    let hardware_type = k8s_utils::hardware_type_of(deploy_config);
    if !k8s_utils::hardware_in(hardware_type, k8s_utils::HARDWARE_TYPE_A5) {
        return;
    }
    let template_section = workload.get(SPEC).and_then(|spec| spec.get(TEMPLATE));
    if template_section.is_some() {
        pop_ring_controller_atlas(
            workload
                .get_mut(METADATA)
                .and_then(|metadata| metadata.get_mut(LABELS)),
        );
        let template_metadata = workload
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(TEMPLATE))
            .and_then(|template| template.get_mut(METADATA));
        if let Some(template_metadata) = template_metadata {
            pop_ring_controller_atlas(template_metadata.get_mut(LABELS));
            apply_a5_schedule_policy_annotation(template_metadata);
        }
    } else {
        let template_meta = workload.map_entry(METADATA);
        pop_ring_controller_atlas(template_meta.get_mut(LABELS));
        apply_a5_schedule_policy_annotation(template_meta);
    }
}

fn accelerator_type_for<'a>(
    hardware_type: &str,
    state: &'a ManifestState,
) -> Result<&'a str, ManifestError> {
    state.accelerator_type.as_deref().ok_or_else(|| {
        ManifestError::new(format!(
            "accelerator-type is required for hardware_type={hardware_type}; \
             the cluster lookup (get_accelerator_type_from_cluster) must be injected"
        ))
    })
}

/// Python `apply_node_selector_by_hardware`.
pub fn apply_node_selector_by_hardware(
    pod_spec: &mut YamlValue,
    hardware_type: &str,
    state: &ManifestState,
) -> Result<(), ManifestError> {
    let node_selector = pod_spec.map_entry(NODE_SELECTOR);
    if k8s_utils::HARDWARE_TYPE_A2.contains(&hardware_type)
        || k8s_utils::HARDWARE_TYPE_A3.contains(&hardware_type)
    {
        node_selector.set(ACCELERATOR, YamlValue::Str(ACCELERATOR_910.to_string()));
        node_selector.set(
            ACCELERATOR_TYPE,
            YamlValue::Str(accelerator_type_for(hardware_type, state)?.to_string()),
        );
        return Ok(());
    }
    node_selector.remove(ACCELERATOR_TYPE);
    if k8s_utils::HARDWARE_TYPE_A5.contains(&hardware_type) {
        node_selector.set(ACCELERATOR, YamlValue::Str(ACCELERATOR_A5.to_string()));
    }
    Ok(())
}

/// Python `apply_pd_heterogeneous_node_selector`.
pub fn apply_pd_heterogeneous_node_selector(
    pod_spec: &mut YamlValue,
    user_config: &JsonValue,
    node_type: &str,
) {
    let Some(chip_name) = k8s_utils::get_pd_heterogeneous_chip_name(user_config, node_type) else {
        return;
    };
    pod_spec
        .map_entry(NODE_SELECTOR)
        .set(NPU_CHIP_NAME_LABEL, YamlValue::Str(chip_name.to_string()));
}

/// Python `apply_engine_node_selector_overrides`.
pub fn apply_engine_node_selector_overrides(
    pod_spec: &mut YamlValue,
    deploy_config: &JsonValue,
    node_type: &str,
) -> Result<(), ManifestError> {
    let selector_key = match node_type {
        NODE_TYPE_E => ENCODE_NODE_SELECTOR,
        NODE_TYPE_P => PREFILL_NODE_SELECTOR,
        NODE_TYPE_D => DECODE_NODE_SELECTOR,
        _ => return Ok(()),
    };
    k8s_utils::apply_node_selector_override(pod_spec, deploy_config, selector_key)
}

fn template_field_mut(deployment: &mut YamlValue) -> Option<&mut YamlValue> {
    deployment
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
}

/// Python `k8s_utils.modify_sp_block_num`.
pub fn modify_sp_block_num(
    deployment: &mut YamlValue,
    pd_flag: &str,
    config: &JsonValue,
) -> Result<(), ManifestError> {
    let hardware_type = config
        .get(HARDWARE_TYPE)
        .and_then(JsonValue::as_str)
        .unwrap_or(HARDWARE_TYPE_800I_A2);
    let template_metadata = template_field_mut(deployment)
        .and_then(|template| template.get_mut(METADATA))
        .ok_or_else(|| {
            ManifestError::new("engine deployment spec.template.metadata is required")
        })?;
    if k8s_utils::HARDWARE_TYPE_A2.contains(&hardware_type) {
        k8s_utils::prune_metadata_annotations(template_metadata, k8s_utils::SP_BLOCK);
        return Ok(());
    }
    let (instances_key, npu_key) = match pd_flag {
        NODE_TYPE_E => (SINGER_E_INSTANCES_NUM, E_POD_NPU_NUM),
        NODE_TYPE_D => (SINGER_D_INSTANCES_NUM, D_POD_NPU_NUM),
        NODE_TYPE_P => (SINGER_P_INSTANCES_NUM, P_POD_NPU_NUM),
        NODE_TYPE_U => (SINGLE_HYBRID_INSTANCE_POD_NUM, HYBRID_POD_NPU_NUM),
        _ => return Ok(()),
    };
    let instances = required_int(
        config.get(instances_key),
        &format!("{instances_key} is required"),
    )?;
    let npu = required_int(config.get(npu_key), &format!("{npu_key} is required"))?;
    k8s_utils::apply_sp_block_annotation(template_metadata, instances * npu, hardware_type);
    Ok(())
}

/// Python `set_engine_node_selector`.
pub fn set_engine_node_selector(
    deployment: &mut YamlValue,
    user_config: &JsonValue,
    node_type: &str,
    state: &ManifestState,
) -> Result<(), ManifestError> {
    let deploy_config = deploy_section(user_config)?;
    modify_sp_block_num(deployment, node_type, deploy_config)?;
    let hardware_type = deploy_config
        .get(HARDWARE_TYPE)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.hardware_type is required"))?
        .to_string();
    let pod_spec = k8s_utils::pod_spec(deployment)?;
    if pod_spec.get(NODE_SELECTOR).is_none() {
        pod_spec.set(NODE_SELECTOR, YamlValue::Map(Vec::new()));
    }
    apply_node_selector_by_hardware(pod_spec, &hardware_type, state)?;
    apply_pd_heterogeneous_node_selector(pod_spec, user_config, node_type);
    apply_engine_node_selector_overrides(pod_spec, deploy_config, node_type)
}

fn named<'a>(items: &'a mut [YamlValue], name: &str) -> Option<&'a mut YamlValue> {
    items
        .iter_mut()
        .find(|item| item.get(NAME).and_then(YamlValue::as_str) == Some(name))
}

/// Python `set_weight_mount`.
pub fn set_weight_mount(
    pod_spec: &mut YamlValue,
    container: &mut YamlValue,
    weight_mount_path: &JsonValue,
    read_only: bool,
) -> Result<(), ManifestError> {
    let path_value = json_to_yaml(weight_mount_path);
    let volumes = pod_spec
        .seq_entry_mut(VOLUMES)
        .ok_or_else(|| ManifestError::new("pod spec volumes must be a list"))?;
    if let Some(volume) = named(volumes, WEIGHT_MOUNT) {
        volume.map_entry(HOST_PATH).set(PATH, path_value.clone());
    } else {
        volumes.push(YamlValue::Map(vec![
            (NAME.to_string(), YamlValue::Str(WEIGHT_MOUNT.to_string())),
            (
                HOST_PATH.to_string(),
                YamlValue::Map(vec![(PATH.to_string(), path_value.clone())]),
            ),
        ]));
    }

    let mounts = container
        .seq_entry_mut(VOLUME_MOUNTS)
        .ok_or_else(|| ManifestError::new("container volumeMounts must be a list"))?;
    if let Some(mount) = named(mounts, WEIGHT_MOUNT) {
        mount.set(MOUNT_PATH, path_value.clone());
        if read_only {
            mount.set("readOnly", YamlValue::Bool(true));
        }
    } else {
        let mut entries = vec![
            (NAME.to_string(), YamlValue::Str(WEIGHT_MOUNT.to_string())),
            (MOUNT_PATH.to_string(), path_value),
        ];
        if read_only {
            entries.push(("readOnly".to_string(), YamlValue::Bool(true)));
        }
        mounts.push(YamlValue::Map(entries));
    }
    Ok(())
}

/// Python `set_engine_weight_mount`.
pub fn set_engine_weight_mount(
    pod_spec: &mut YamlValue,
    container: &mut YamlValue,
    deploy_config: &JsonValue,
) -> Result<(), ManifestError> {
    let path = deploy_config
        .get(WEIGHT_MOUNT_PATH)
        .cloned()
        .unwrap_or_else(|| JsonValue::Str(DEFAULT_WEIGHT_MOUNT_PATH.to_string()));
    set_weight_mount(pod_spec, container, &path, false)
}

/// Python `modify_engine_yaml`.
pub fn modify_engine_yaml(
    deployment: &mut YamlValue,
    user_config: &JsonValue,
    index: usize,
    node_type: &str,
    state: &ManifestState,
    unique_id: &str,
) -> Result<(), ManifestError> {
    let deploy_config = deploy_section(user_config)?;
    let job_id = deploy_job_id(deploy_config)?.to_string();
    let role = node_type_to_role(node_type);
    let section = config_key(node_type).and_then(|key| user_config.get(key));
    let image = k8s_utils::resolve_workload_image(user_config, section)?;
    let job_name = format!("{job_id}-{node_type}{index}-{unique_id}");

    set_engine_metadata(
        deployment,
        deploy_config,
        index,
        node_type,
        &job_name,
        state,
    )?;
    if let Some(template) = template_field_mut(deployment) {
        apply_engine_ft_labels(template, user_config, role);
    }

    k8s_utils::with_first_container(deployment, |pod, container| {
        if state.engine_type == ENGINE_TYPE_SGLANG {
            container.set(
                SECURITY_CONTEXT,
                YamlValue::Map(vec![(PRIVILEGED.to_string(), YamlValue::Bool(true))]),
            );
        }
        container.set(IMAGE, YamlValue::Str(image.clone()));
        container.set(NAME, YamlValue::Str(state.engine_base_name.clone()));
        if container.get(ENV).is_none() {
            container.set(ENV, YamlValue::Seq(Vec::new()));
        }
        set_engine_env(container, deploy_config, node_type, &job_name, state);
        set_engine_npu(container, deploy_config, node_type)?;
        set_engine_weight_mount(pod, container, deploy_config)?;
        apply_storage_volumes(pod, container, user_config, None)?;
        apply_dshm_size(pod, user_config)?;
        apply_k8s_host_ipc(pod, state.host_ipc_enabled);
        apply_k8s_host_ipc_container(container, state.host_ipc_enabled);
        apply_a5_engine_pod_config(pod, container, deploy_config, state);
        Ok(())
    })?;

    set_engine_replicas(deployment, deploy_config, node_type)?;
    set_engine_node_selector(deployment, user_config, node_type, state)?;
    apply_a5_workload(deployment, deploy_config);
    let app_name = deployment
        .get(METADATA)
        .and_then(|metadata| metadata.get(NAME))
        .and_then(YamlValue::as_str)
        .unwrap_or_default()
        .to_string();
    k8s_utils::modify_log_mount(deployment, user_config, &app_name)?;
    k8s_utils::apply_additional_labels_annotations(
        deployment,
        section.filter(|value| value.is_object()),
    );
    Ok(())
}

/// Python `validate_instance_nums`.
pub fn validate_instance_nums(user_config: &JsonValue) -> Result<(), ManifestError> {
    let deploy_config = deploy_section(user_config)?;
    if is_hybrid_deploy(deploy_config) {
        let (hybrid_total, _) = obtain_engine_instance_total(deploy_config)?;
        if hybrid_total <= INSTANCE_NUM_ZERO {
            return Err(ManifestError::new(format!(
                "{HYBRID_INSTANCES_NUM} must be greater than {INSTANCE_NUM_ZERO}"
            )));
        }
        if hybrid_total > INSTANCE_NUM_MAX {
            return Err(ManifestError::new(format!(
                "{HYBRID_INSTANCES_NUM} must not exceed {INSTANCE_NUM_MAX}"
            )));
        }
        return Ok(());
    }
    let (p_total, d_total) = obtain_engine_instance_total(deploy_config)?;
    if p_total <= INSTANCE_NUM_ZERO {
        return Err(ManifestError::new(format!(
            "{P_INSTANCES_NUM} must be greater than {INSTANCE_NUM_ZERO}"
        )));
    }
    if p_total > INSTANCE_NUM_MAX {
        return Err(ManifestError::new(format!(
            "{P_INSTANCES_NUM} must not exceed {INSTANCE_NUM_MAX}"
        )));
    }
    if d_total < INSTANCE_NUM_ZERO {
        return Err(ManifestError::new(format!(
            "{D_INSTANCES_NUM} must be greater than or equal to {INSTANCE_NUM_ZERO}"
        )));
    }
    if d_total > INSTANCE_NUM_MAX {
        return Err(ManifestError::new(format!(
            "{D_INSTANCES_NUM} must not exceed {INSTANCE_NUM_MAX}"
        )));
    }
    Ok(())
}

/// Python `generate_yaml_engine`: renders `(file_name, documents)` per
/// instance. `output_prefix` is the reference's `output_file` base name.
pub fn generate_yaml_engine(
    template_text: &str,
    output_prefix: &str,
    user_config: &JsonValue,
    state: &ManifestState,
    unique_id: &str,
) -> Result<Vec<(String, Vec<YamlValue>)>, ManifestError> {
    let deploy_config = deploy_section(user_config)?;
    let mut generated = Vec::new();

    let e_total = obtain_engine_e_instance_total(deploy_config)?;
    for e_index in 0..e_total {
        let mut documents = yaml::parse_all(template_text)?;
        let deployment = k8s_utils::document_at(&mut documents, 0, "engine")?;
        modify_engine_yaml(
            deployment,
            user_config,
            e_index as usize,
            NODE_TYPE_E,
            state,
            unique_id,
        )?;
        let name = format!("{output_prefix}_{NODE_TYPE_E}{e_index}.yaml");
        generated.push((name, documents));
    }

    let (p_total, d_total) = obtain_engine_instance_total(deploy_config)?;
    if is_hybrid_deploy(deploy_config) {
        for u_index in 0..p_total {
            let mut documents = yaml::parse_all(template_text)?;
            let deployment = k8s_utils::document_at(&mut documents, 0, "engine")?;
            modify_engine_yaml(
                deployment,
                user_config,
                u_index as usize,
                NODE_TYPE_U,
                state,
                unique_id,
            )?;
            let name = format!("{output_prefix}_{NODE_TYPE_U}{u_index}.yaml");
            generated.push((name, documents));
        }
        return Ok(generated);
    }

    for p_index in 0..p_total {
        let mut documents = yaml::parse_all(template_text)?;
        let deployment = k8s_utils::document_at(&mut documents, 0, "engine")?;
        modify_engine_yaml(
            deployment,
            user_config,
            p_index as usize,
            NODE_TYPE_P,
            state,
            unique_id,
        )?;
        let name = format!("{output_prefix}_{NODE_TYPE_P}{p_index}.yaml");
        generated.push((name, documents));
    }
    for d_index in 0..d_total {
        let mut documents = yaml::parse_all(template_text)?;
        let deployment = k8s_utils::document_at(&mut documents, 0, "engine")?;
        modify_engine_yaml(
            deployment,
            user_config,
            d_index as usize,
            NODE_TYPE_D,
            state,
            unique_id,
        )?;
        let name = format!("{output_prefix}_{NODE_TYPE_D}{d_index}.yaml");
        generated.push((name, documents));
    }
    Ok(generated)
}
