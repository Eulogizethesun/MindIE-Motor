// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/generator/infer_service.py`.
//!
//! `generate_yaml_infer_service_set` mutates the single `InferServiceSet`
//! template in place: RBAC namespaces, per-role replicas/services, engine pod
//! settings (env, NPU resources, storage, node selectors, A5/A3 specifics),
//! KV store / KV conductor roles, optional HPA scaling policy and the
//! container-snapshot deltas.
//!
//! Three reference inputs are injected so the port stays cluster-free:
//! `generate_unique_id()` (parameter), the accelerator-type label
//! ([`ManifestState::accelerator_type`]) and `kv_store_reusable()`
//! ([`init_infer_service_domain_name`] callback).

use crate::container_ipc::{apply_k8s_host_ipc, apply_k8s_host_ipc_container};
use crate::container_snapshot::configure_container_snapshot;
use crate::deploy_utils::{is_truthy, json_to_yaml, py_repr, python_int, python_str};
use crate::generator::engine::{
    apply_a5_dns_config, apply_a5_engine_pod_config, apply_a5_workload, apply_engine_ft_labels,
    apply_engine_node_selector_overrides, apply_node_selector_by_hardware,
    apply_pd_heterogeneous_node_selector, build_engine_env_items, is_hybrid_deploy,
    obtain_engine_e_instance_total, obtain_engine_instance_total, set_container_npu,
    set_weight_mount,
};
use crate::generator::k8s_utils::{self, env_item};
use crate::generator::kv_cache_store::{
    gen_kv_store_env, normalize_kv_cache_store_config, KV_CACHE_STORE_PORT, KV_STORE_BACKEND,
    MMC_CONFIG_STORE_PORT_KEY, MMC_METRICS_PORT_KEY, MMC_STORE_BACKEND, YUANRONG_STORE_BACKEND,
};
use crate::generator::render::configure_render_sidecar;
use crate::generator::storage::{apply_dshm_size, apply_storage_volumes};
use crate::json::JsonValue;
use crate::manifest::{ManifestError, ManifestState};
use crate::yaml::{self, YamlValue};

const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
const MOTOR_CONTROLLER_CONFIG: &str = "motor_controller_config";
const MOTOR_COORDINATOR_CONFIG: &str = "motor_coordinator_config";
const KV_CONDUCTOR_CONFIG: &str = "kv_conductor_config";
const KV_CACHE_STORE_CONFIG: &str = "kv_cache_store_config";

const JOB_ID: &str = "job_id";
const IMAGE: &str = "image";
const IMAGE_NAME: &str = "image_name";
const KIND: &str = "kind";
const METADATA: &str = "metadata";
const NAME: &str = "name";
const LABELS: &str = "labels";
const SPEC: &str = "spec";
const TEMPLATE: &str = "template";
const ROLES: &str = "roles";
const SERVICES: &str = "services";
const REPLICAS: &str = "replicas";
const CONTAINERS: &str = "containers";
const PORTS: &str = "ports";
const PORT: &str = "port";
const TARGET_PORT: &str = "targetPort";
const SELECTOR: &str = "selector";
const MATCHLABELS: &str = "matchLabels";
const APP: &str = "app";
const STANDBY_CONFIG: &str = "standby_config";
const ENABLE_MASTER_STANDBY: &str = "enable_master_standby";
const WEIGHT_MOUNT_PATH: &str = "weight_mount_path";
const DEFAULT_WEIGHT_MOUNT_PATH: &str = "/mnt/weight";
const HARDWARE_TYPE: &str = "hardware_type";
const HARDWARE_TYPE_800I_A2: &str = "800I_A2";

const CONTROLLER: &str = "controller";
const COORDINATOR: &str = "coordinator";
const ROLE_ENCODE: &str = "encode";
const ROLE_PREFILL: &str = "prefill";
const ROLE_DECODE: &str = "decode";
const ROLE_UNION: &str = "union";
const ROLE_KV_STORE: &str = "kv-store";
const ROLE_KV_CONDUCTOR: &str = "kv-conductor";

const E_INSTANCES_NUM: &str = "e_instances_num";
const P_INSTANCES_NUM: &str = "p_instances_num";
const D_INSTANCES_NUM: &str = "d_instances_num";
const HYBRID_INSTANCES_NUM: &str = "hybrid_instances_num";
const SINGLE_HYBRID_INSTANCE_POD_NUM: &str = "single_hybrid_instance_pod_num";
const HYBRID_POD_NPU_NUM: &str = "hybrid_pod_npu_num";

const CONTROLLER_NODE_SELECTOR: &str = "controller_node_selector";
const COORDINATOR_NODE_SELECTOR: &str = "coordinator_node_selector";
const KV_POOL_NODE_SELECTOR: &str = "kv_pool_node_selector";
const KV_CONDUCTOR_NODE_SELECTOR: &str = "kv_conductor_node_selector";
const KV_CONDUCTOR_PORT: &str = "http_server_port";
const ENV_KVS_MASTER_SERVICE: &str = "KVS_MASTER_SERVICE";
const ENV_KV_CONDUCTOR_SERVICE: &str = "KV_CONDUCTOR_SERVICE";
const DEFAULT_KV_STORE_BACKEND: &str = "memcache";
const DEFAULT_MMC_CONFIG_STORE_PORT: i64 = 50089;
const DEFAULT_MMC_METRICS_PORT: i64 = 50090;

const SCALING_POLICY: &str = "scaling_policy";
const SCALING_POLICY_FIELD: &str = "scalingPolicy";
const SCALING_MIN_REPLICAS: &str = "min_replicas";
const SCALING_MAX_REPLICAS: &str = "max_replicas";
const SCALING_METRIC: &str = "metric";
const SCALING_TARGET: &str = "target";
const SCALING_TARGET_TYPE: &str = "target_type";
const DEFAULT_SCALING_MIN_REPLICAS: i64 = 1;
const DEFAULT_SCALING_TARGET: f64 = 0.8;
const DEFAULT_SCALING_TARGET_TYPE: &str = "Value";
const TARGET_JOB_ID: &str = "target_job_id";

const INFER_SERVICE_SET_KIND: &str = "InferServiceSet";
const INFER_NAME_DEFAULT: &str = "mindie-server";

fn default_scaling_metric(role_name: &str) -> Option<&'static str> {
    match role_name {
        ROLE_PREFILL => Some("motor_prefill_utilization"),
        ROLE_DECODE => Some("motor_decode_utilization"),
        _ => None,
    }
}

fn deploy_config_of(user_config: &JsonValue) -> Result<JsonValue, ManifestError> {
    user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .cloned()
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))
}

fn deploy_int(deploy: &JsonValue, key: &str, default: i64) -> Result<i64, ManifestError> {
    match deploy.get(key) {
        None => Ok(default),
        Some(value) => python_int(value).ok_or_else(|| {
            ManifestError::new(format!("motor_deploy_config.{key} must be an integer"))
        }),
    }
}

fn yaml_python_int(value: &YamlValue) -> Option<i64> {
    match value {
        YamlValue::Int(number) => Some(*number),
        YamlValue::Bool(flag) => Some(i64::from(*flag)),
        YamlValue::Float(number) if number.is_finite() => Some(*number as i64),
        YamlValue::Str(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Python `set_container_env`: append env items whose name is not present yet.
fn set_container_env(container: &mut YamlValue, items: Vec<YamlValue>) {
    let env = k8s_utils::ensure_env(container);
    let YamlValue::Seq(entries) = env else {
        return;
    };
    let mut existing: Vec<String> = entries
        .iter()
        .filter_map(|entry| {
            entry
                .get(NAME)
                .and_then(YamlValue::as_str)
                .map(str::to_string)
        })
        .collect();
    for item in items {
        let Some(name) = item
            .get(NAME)
            .and_then(YamlValue::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        if !existing.contains(&name) {
            entries.push(item);
            existing.push(name);
        }
    }
}

fn roles_of(document: &YamlValue) -> Option<&Vec<YamlValue>> {
    document.get(SPEC)?.get(TEMPLATE)?.get(ROLES)?.as_seq()
}

fn find_role<'a>(document: &'a YamlValue, role_name: &str) -> Option<&'a YamlValue> {
    roles_of(document)?
        .iter()
        .find(|role| role.get(NAME).and_then(YamlValue::as_str) == Some(role_name))
}

fn infer_role_index(document: &YamlValue, role_name: &str) -> Option<usize> {
    roles_of(document)?
        .iter()
        .position(|role| role.get(NAME).and_then(YamlValue::as_str) == Some(role_name))
}

fn infer_role_mut(document: &mut YamlValue, index: usize) -> Result<&mut YamlValue, ManifestError> {
    document
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(ROLES))
        .and_then(YamlValue::as_seq_mut)
        .and_then(|roles| roles.get_mut(index))
        .ok_or_else(|| ManifestError::new(format!("infer service role #{index} is required")))
}

fn infer_name_of(document: &YamlValue) -> String {
    document
        .get(METADATA)
        .and_then(|metadata| metadata.get(NAME))
        .and_then(YamlValue::as_str)
        .unwrap_or(INFER_NAME_DEFAULT)
        .to_string()
}

fn find_infer_service_set(documents: &[YamlValue]) -> Result<usize, ManifestError> {
    documents
        .iter()
        .position(|document| {
            document.get(KIND).and_then(YamlValue::as_str) == Some(INFER_SERVICE_SET_KIND)
        })
        .ok_or_else(|| {
            ManifestError::new("InferServiceSet document not found in infer_service_template.yaml")
        })
}

fn service_container_port(service: &YamlValue) -> Option<i64> {
    let ports = service
        .get(SPEC)
        .and_then(|spec| spec.get(PORTS))
        .and_then(YamlValue::as_seq)?;
    let first = ports.first()?;
    first.as_map()?;
    first.get(PORT).and_then(yaml_python_int)
}

/// Python `_set_role_primary_service_port`.
fn set_role_primary_service_port(
    role: &mut YamlValue,
    service_port: &JsonValue,
) -> Result<(), ManifestError> {
    let role_name = role
        .get(NAME)
        .and_then(YamlValue::as_str)
        .unwrap_or("")
        .to_string();
    let services = role
        .get_mut(SERVICES)
        .and_then(YamlValue::as_seq_mut)
        .ok_or_else(|| {
            ManifestError::new(format!(
                "Service definition not found for role '{role_name}' in infer_service_template.yaml"
            ))
        })?;
    let first_service = services.first_mut().ok_or_else(|| {
        ManifestError::new(format!(
            "Service definition not found for role '{role_name}' in infer_service_template.yaml"
        ))
    })?;
    let ports = first_service
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(PORTS))
        .and_then(YamlValue::as_seq_mut)
        .ok_or_else(|| {
            ManifestError::new(format!(
                "Missing required service ports for role '{role_name}' in infer_service_template.yaml"
            ))
        })?;
    let first_port = ports.first_mut().ok_or_else(|| {
        ManifestError::new(format!(
            "Missing required service ports for role '{role_name}' in infer_service_template.yaml"
        ))
    })?;
    first_port.set(PORT, json_to_yaml(service_port));
    first_port.set(TARGET_PORT, json_to_yaml(service_port));
    Ok(())
}

fn apply_control_role_service_ports(
    infer_doc: &mut YamlValue,
    role_name: &str,
    deploy: &JsonValue,
) -> Result<(), ManifestError> {
    let Some(index) = infer_role_index(infer_doc, role_name) else {
        return Ok(());
    };
    let role = infer_role_mut(infer_doc, index)?;
    let Some(services) = role.get_mut(SERVICES).and_then(YamlValue::as_seq_mut) else {
        return Ok(());
    };
    for (service_index, service) in services.iter_mut().enumerate() {
        if service.as_map().is_none() {
            continue;
        }
        let name = service
            .get(NAME)
            .and_then(YamlValue::as_str)
            .unwrap_or("")
            .to_lowercase();
        let container_port = service_container_port(service);
        if role_name == CONTROLLER {
            if k8s_utils::is_observability_service_name(&name) || container_port == Some(1027) {
                k8s_utils::apply_service_node_port(
                    service,
                    deploy,
                    k8s_utils::CONTROLLER_OBSERVABILITY_NODE_PORT,
                )?;
            }
        } else if service_index == 0 || name.contains("infer") || container_port == Some(1025) {
            service.set(
                NAME,
                YamlValue::Str(k8s_utils::get_coordinator_service_name(deploy)),
            );
            k8s_utils::apply_service_node_port(
                service,
                deploy,
                k8s_utils::COORDINATOR_INFER_NODE_PORT,
            )?;
        } else if k8s_utils::is_observability_service_name(&name) || container_port == Some(1027) {
            k8s_utils::apply_service_node_port(
                service,
                deploy,
                k8s_utils::COORDINATOR_OBS_NODE_PORT,
            )?;
        }
    }
    Ok(())
}

/// Python `_configure_control_role`; the container mutation runs between the
/// shared setup and the trailing labels merge.
fn configure_control_role<F>(
    infer_doc: &mut YamlValue,
    user_config: &JsonValue,
    state: &ManifestState,
    role_name: &str,
    config_key: &str,
    unique_id: &str,
    mutate: F,
) -> Result<bool, ManifestError>
where
    F: FnOnce(&mut YamlValue, &mut YamlValue) -> Result<(), ManifestError>,
{
    let deploy = deploy_config_of(user_config)?;
    let Some(index) = infer_role_index(infer_doc, role_name) else {
        return Ok(false);
    };
    let cfg = user_config.get(config_key).cloned();
    let standby = cfg
        .as_ref()
        .and_then(|cfg| cfg.get(STANDBY_CONFIG))
        .and_then(|standby| standby.get(ENABLE_MASTER_STANDBY))
        .map(is_truthy)
        .unwrap_or(false);
    let replicas = if standby { 2 } else { 1 };
    {
        let role = infer_role_mut(infer_doc, index)?;
        role.set(REPLICAS, YamlValue::Int(1));
        let workload_spec = role.map_entry(SPEC);
        workload_spec.set(REPLICAS, YamlValue::Int(replicas));
        let pod = workload_spec.map_entry(TEMPLATE).map_entry(SPEC);
        let selector_key = match role_name {
            CONTROLLER => CONTROLLER_NODE_SELECTOR,
            COORDINATOR => COORDINATOR_NODE_SELECTOR,
            _ => "",
        };
        if !selector_key.is_empty() {
            k8s_utils::apply_node_selector_override(pod, &deploy, selector_key)?;
        }
        let has_container = pod
            .get(CONTAINERS)
            .and_then(YamlValue::as_seq)
            .map(|containers| !containers.is_empty())
            .unwrap_or(false);
        if !has_container {
            return Ok(false);
        }
    }

    let job_id = deploy
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?
        .to_string();
    let job_name = format!("{job_id}-{role_name}-{unique_id}");
    let cfg_ref = cfg.as_ref();
    {
        let role = infer_role_mut(infer_doc, index)?;
        k8s_utils::with_first_container(role, |pod, container| {
            let image = k8s_utils::resolve_workload_image(user_config, cfg_ref)?;
            container.set(IMAGE, YamlValue::Str(image));
            let items = build_engine_env_items(role_name, &deploy, &job_name, false, state);
            set_container_env(container, items);
            apply_a5_dns_config(pod, &deploy);
            mutate(pod, container)
        })?;
    }
    {
        let role = infer_role_mut(infer_doc, index)?;
        k8s_utils::apply_additional_labels_annotations(role, cfg_ref);
    }
    Ok(true)
}

fn configure_controller_role(
    infer_doc: &mut YamlValue,
    user_config: &JsonValue,
    state: &ManifestState,
    unique_id: &str,
) -> Result<(), ManifestError> {
    let deploy = deploy_config_of(user_config)?;
    apply_control_role_service_ports(infer_doc, CONTROLLER, &deploy)?;
    configure_control_role(
        infer_doc,
        user_config,
        state,
        CONTROLLER,
        MOTOR_CONTROLLER_CONFIG,
        unique_id,
        |_, _| Ok(()),
    )?;
    Ok(())
}

fn configure_coordinator_role(
    infer_doc: &mut YamlValue,
    user_config: &JsonValue,
    state: &ManifestState,
    unique_id: &str,
) -> Result<(), ManifestError> {
    let deploy = deploy_config_of(user_config)?;
    apply_control_role_service_ports(infer_doc, COORDINATOR, &deploy)?;
    configure_control_role(
        infer_doc,
        user_config,
        state,
        COORDINATOR,
        MOTOR_COORDINATOR_CONFIG,
        unique_id,
        |pod, container| {
            let weight_path = deploy
                .get(WEIGHT_MOUNT_PATH)
                .cloned()
                .unwrap_or_else(|| JsonValue::Str(DEFAULT_WEIGHT_MOUNT_PATH.to_string()));
            set_weight_mount(pod, container, &weight_path, true)?;
            let mut items = k8s_utils::build_kv_store_env_items(state);
            if state.kv_conductor_enabled {
                items.push(env_item(
                    ENV_KV_CONDUCTOR_SERVICE,
                    state.kv_conductor_service.clone(),
                ));
            }
            set_container_env(container, items);
            configure_render_sidecar(pod, user_config)
        },
    )?;
    Ok(())
}

fn engine_role_keys(role_name: &str) -> Option<(&'static str, String, &'static str, &'static str)> {
    match role_name {
        ROLE_UNION => Some((
            HYBRID_INSTANCES_NUM,
            SINGLE_HYBRID_INSTANCE_POD_NUM.to_string(),
            HYBRID_POD_NPU_NUM,
            ROLE_UNION,
        )),
        ROLE_PREFILL => Some((
            P_INSTANCES_NUM,
            "single_p_instance_pod_num".to_string(),
            "p_pod_npu_num",
            ROLE_PREFILL,
        )),
        ROLE_DECODE => Some((
            D_INSTANCES_NUM,
            "single_d_instance_pod_num".to_string(),
            "d_pod_npu_num",
            ROLE_DECODE,
        )),
        ROLE_ENCODE => Some((
            E_INSTANCES_NUM,
            "single_e_instance_pod_num".to_string(),
            "e_pod_npu_num",
            ROLE_ENCODE,
        )),
        _ => None,
    }
}

fn hardware_option(deploy: &JsonValue) -> Option<&str> {
    match deploy.get(HARDWARE_TYPE) {
        None => Some(HARDWARE_TYPE_800I_A2),
        Some(value) => value.as_str(),
    }
}

/// Python `_configure_engine_role`.
fn configure_engine_role(
    infer_doc: &mut YamlValue,
    user_config: &JsonValue,
    state: &ManifestState,
    infer_name: &str,
    role_name: &str,
) -> Result<(), ManifestError> {
    let Some(index) = infer_role_index(infer_doc, role_name) else {
        return Ok(());
    };
    let deploy = deploy_config_of(user_config)?;
    let Some((instances_key, pods_key, npu_key, env_role)) = engine_role_keys(role_name) else {
        return Ok(());
    };
    let total_instances = deploy_int(&deploy, instances_key, 1)?;
    let single_instance = deploy_int(&deploy, &pods_key, 1)?;
    let config_key = k8s_utils::get_config_key(role_name);
    let role_config = config_key.and_then(|key| user_config.get(key));
    let job_id = deploy
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?
        .to_string();
    {
        let role = infer_role_mut(infer_doc, index)?;
        role.set(REPLICAS, YamlValue::Int(total_instances));
        let workload_spec = role.map_entry(SPEC);
        workload_spec.set(REPLICAS, YamlValue::Int(single_instance));
        workload_spec
            .map_entry(SELECTOR)
            .map_entry(MATCHLABELS)
            .set(APP, YamlValue::Str(infer_name.to_string()));
        let template = workload_spec.map_entry(TEMPLATE);
        template
            .map_entry(METADATA)
            .map_entry(LABELS)
            .set(APP, YamlValue::Str(infer_name.to_string()));
        apply_engine_ft_labels(template, user_config, Some(role_name));
        k8s_utils::apply_volcano_queue_annotations(template.map_entry(METADATA), &deploy);
        let pod = template.map_entry(SPEC);
        let has_container = pod
            .get(CONTAINERS)
            .and_then(YamlValue::as_seq)
            .map(|containers| !containers.is_empty())
            .unwrap_or(false);
        if !has_container {
            return Ok(());
        }
    }

    {
        let role = infer_role_mut(infer_doc, index)?;
        k8s_utils::with_first_container(role, |pod, container| {
            let image = k8s_utils::resolve_workload_image(user_config, role_config)?;
            container.set(IMAGE, YamlValue::Str(image));
            container.set(NAME, YamlValue::Str(infer_name.to_string()));
            let job_name_base = format!("{job_id}-{infer_name}");
            let items = build_engine_env_items(env_role, &deploy, &job_name_base, true, state);
            set_container_env(container, items);
            let npu_num = deploy_int(&deploy, npu_key, 1)?;
            set_container_npu(container, npu_num, Some(&deploy))?;
            let weight_path = deploy
                .get(WEIGHT_MOUNT_PATH)
                .cloned()
                .unwrap_or_else(|| JsonValue::Str(DEFAULT_WEIGHT_MOUNT_PATH.to_string()));
            set_weight_mount(pod, container, &weight_path, false)?;
            apply_storage_volumes(pod, container, user_config, None)?;
            apply_dshm_size(pod, user_config)?;
            apply_k8s_host_ipc(pod, state.host_ipc_enabled);
            apply_k8s_host_ipc_container(container, state.host_ipc_enabled);
            apply_a5_engine_pod_config(pod, container, &deploy, state);
            let hardware_type = hardware_option(&deploy).unwrap_or("");
            apply_node_selector_by_hardware(pod, hardware_type, state)?;
            if let Some(node_type) = match role_name {
                ROLE_PREFILL => Some("p"),
                ROLE_DECODE => Some("d"),
                _ => None,
            } {
                apply_pd_heterogeneous_node_selector(pod, user_config, node_type);
            }
            let prefix = match role_name {
                ROLE_PREFILL => "p",
                ROLE_DECODE => "d",
                ROLE_ENCODE => "e",
                _ => "",
            };
            apply_engine_node_selector_overrides(pod, &deploy, prefix)
        })?;
    }

    {
        let hardware_type = hardware_option(&deploy).unwrap_or("");
        let is_a3 = k8s_utils::HARDWARE_TYPE_A3.contains(&hardware_type);
        let is_a5 = k8s_utils::HARDWARE_TYPE_A5.contains(&hardware_type);
        if is_a3 || is_a5 {
            let sp_block_num =
                deploy_int(&deploy, &pods_key, 1)? * deploy_int(&deploy, npu_key, 1)?;
            let role = infer_role_mut(infer_doc, index)?;
            let template = role.map_entry(SPEC).map_entry(TEMPLATE);
            k8s_utils::apply_sp_block_annotation(
                template.map_entry(METADATA),
                sp_block_num,
                hardware_type,
            );
            if is_a5 {
                apply_a5_workload(template, &deploy);
            }
        }
    }
    {
        let role = infer_role_mut(infer_doc, index)?;
        k8s_utils::apply_additional_labels_annotations(role, role_config);
    }
    {
        let role = infer_role_mut(infer_doc, index)?;
        apply_scaling_policy(role, user_config, role_name, infer_name)?;
    }
    Ok(())
}

/// Python `_zero_engine_role_replicas`.
fn zero_engine_role_replicas(
    infer_doc: &mut YamlValue,
    user_config: Option<&JsonValue>,
    role_name: &str,
) -> Result<(), ManifestError> {
    let Some(index) = infer_role_index(infer_doc, role_name) else {
        return Ok(());
    };
    infer_role_mut(infer_doc, index)?.set(REPLICAS, YamlValue::Int(0));
    if let Some(user_config) = user_config {
        if let Some(config_key) = k8s_utils::get_config_key(role_name) {
            let role = infer_role_mut(infer_doc, index)?;
            k8s_utils::apply_additional_labels_annotations(role, user_config.get(config_key));
        }
    }
    Ok(())
}

fn python_float(value: &JsonValue) -> Option<f64> {
    match value {
        JsonValue::Int(number) => Some(*number as f64),
        JsonValue::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        JsonValue::Float(number) => Some(*number),
        JsonValue::Str(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn json_float_or(value: Option<&JsonValue>, default: f64) -> Result<f64, ManifestError> {
    let Some(value) = value else {
        return Ok(default);
    };
    python_float(value).ok_or_else(|| match value {
        JsonValue::Str(text) => ManifestError::new(format!(
            "could not convert string to float: {}",
            py_repr(&JsonValue::Str(text.clone()))
        )),
        _ => ManifestError::new("float() argument must be a string or a real number"),
    })
}

fn json_int_or(value: Option<&JsonValue>, default: i64) -> Result<i64, ManifestError> {
    match value {
        None => Ok(default),
        Some(value) => python_int(value)
            .ok_or_else(|| ManifestError::new("int() argument must be a string or a number")),
    }
}

/// Python `_build_scaling_policy`.
fn build_scaling_policy(
    role_name: &str,
    policy_cfg: &JsonValue,
    default_max_replicas: i64,
    namespace: &JsonValue,
    instance_name: &str,
) -> Result<YamlValue, ManifestError> {
    if !policy_cfg.is_object() {
        return Err(ManifestError::new(format!(
            "scaling_policy for role '{role_name}' must be a dict"
        )));
    }
    let metric = match policy_cfg.get(SCALING_METRIC) {
        Some(value) if is_truthy(value) => value.clone(),
        _ => match default_scaling_metric(role_name) {
            Some(metric) => JsonValue::Str(metric.to_string()),
            None => {
                return Err(ManifestError::new(format!(
                    "scaling_policy for role '{role_name}' requires '{SCALING_METRIC}' (no default metric for this role)"
                )))
            }
        },
    };
    let min_replicas = json_int_or(
        policy_cfg.get(SCALING_MIN_REPLICAS),
        DEFAULT_SCALING_MIN_REPLICAS,
    )?;
    let max_replicas = json_int_or(policy_cfg.get(SCALING_MAX_REPLICAS), default_max_replicas)?;
    if min_replicas < 1 || max_replicas < min_replicas {
        return Err(ManifestError::new(format!(
            "scaling_policy for role '{role_name}' requires 1 <= min_replicas <= max_replicas, \
             got min_replicas={min_replicas}, max_replicas={max_replicas}"
        )));
    }
    let target = json_float_or(policy_cfg.get(SCALING_TARGET), DEFAULT_SCALING_TARGET)?;
    if target <= 0.0 {
        return Err(ManifestError::new(format!(
            "scaling_policy for role '{role_name}' requires target > 0, got {}",
            python_str(&JsonValue::Float(target))
        )));
    }
    let target_type = policy_cfg
        .get(SCALING_TARGET_TYPE)
        .cloned()
        .unwrap_or_else(|| JsonValue::Str(DEFAULT_SCALING_TARGET_TYPE.to_string()));
    let is_value = matches!(&target_type, JsonValue::Str(text) if text == "Value");
    let is_average = matches!(&target_type, JsonValue::Str(text) if text == "AverageValue");
    if !is_value && !is_average {
        return Err(ManifestError::new(format!(
            "scaling_policy for role '{role_name}' requires target_type in ('Value', 'AverageValue'), \
             got {}",
            py_repr(&target_type)
        )));
    }
    let target_text = python_str(&JsonValue::Float(target));
    let target_block = if is_value {
        YamlValue::Map(vec![
            ("type".to_string(), YamlValue::Str("Value".to_string())),
            ("value".to_string(), YamlValue::Str(target_text)),
        ])
    } else {
        YamlValue::Map(vec![
            (
                "type".to_string(),
                YamlValue::Str("AverageValue".to_string()),
            ),
            ("averageValue".to_string(), YamlValue::Str(target_text)),
        ])
    };

    let mut metric_entries = vec![(NAME.to_string(), json_to_yaml(&metric))];
    if is_truthy(namespace) || !instance_name.is_empty() {
        metric_entries.push((
            SELECTOR.to_string(),
            YamlValue::Map(vec![(
                MATCHLABELS.to_string(),
                YamlValue::Map(vec![
                    ("kubernetes_namespace".to_string(), json_to_yaml(namespace)),
                    (
                        "infer_huawei_com_inferservice_name".to_string(),
                        YamlValue::Str(instance_name.to_string()),
                    ),
                ]),
            )]),
        ));
    }
    let external = YamlValue::Map(vec![
        ("metric".to_string(), YamlValue::Map(metric_entries)),
        ("target".to_string(), target_block),
    ]);
    let spec = YamlValue::Map(vec![
        ("minReplicas".to_string(), YamlValue::Int(min_replicas)),
        ("maxReplicas".to_string(), YamlValue::Int(max_replicas)),
        (
            "metrics".to_string(),
            YamlValue::Seq(vec![YamlValue::Map(vec![
                ("type".to_string(), YamlValue::Str("External".to_string())),
                ("external".to_string(), external),
            ])]),
        ),
    ]);
    Ok(YamlValue::Map(vec![
        ("type".to_string(), YamlValue::Str("HPA".to_string())),
        (SPEC.to_string(), spec),
    ]))
}

/// Python `_apply_scaling_policy`.
fn apply_scaling_policy(
    role: &mut YamlValue,
    user_config: &JsonValue,
    role_name: &str,
    infer_name: &str,
) -> Result<(), ManifestError> {
    let Some(scaling_policy) = user_config.get(SCALING_POLICY) else {
        return Ok(());
    };
    if !is_truthy(scaling_policy) {
        return Ok(());
    }
    if !scaling_policy.is_object() {
        return Err(ManifestError::new(format!(
            "'{SCALING_POLICY}' in user config must be a dict"
        )));
    }
    let Some(policy_cfg) = scaling_policy.get(role_name) else {
        return Ok(());
    };
    if policy_cfg.is_null() {
        return Ok(());
    }
    let deploy = user_config.get(MOTOR_DEPLOY_CONFIG);
    let namespace = deploy
        .and_then(|deploy| deploy.get(JOB_ID))
        .cloned()
        .unwrap_or_else(|| JsonValue::Str(String::new()));
    let instance_name = if infer_name.is_empty() {
        String::new()
    } else {
        format!("{infer_name}-0")
    };
    let default_max_replicas = role.get(REPLICAS).and_then(YamlValue::as_i64).unwrap_or(1);
    let policy = build_scaling_policy(
        role_name,
        policy_cfg,
        default_max_replicas,
        &namespace,
        &instance_name,
    )?;
    role.set(SCALING_POLICY_FIELD, policy);
    Ok(())
}

/// Python `_set_scaling_policy_scope`: re-sync the deployment scope labels of
/// every opted-in HPA metric.
fn set_scaling_policy_scope(infer_doc: &mut YamlValue, namespace: &str) {
    let infer_name = infer_name_of(infer_doc);
    let instance_name = format!("{infer_name}-0");
    let Some(roles) = infer_doc
        .get_mut(SPEC)
        .and_then(|spec| spec.get_mut(TEMPLATE))
        .and_then(|template| template.get_mut(ROLES))
        .and_then(YamlValue::as_seq_mut)
    else {
        return;
    };
    for role in roles.iter_mut() {
        let Some(policy) = role
            .get_mut(SCALING_POLICY_FIELD)
            .filter(|policy| policy.as_map().is_some())
        else {
            continue;
        };
        if policy.get("type").and_then(YamlValue::as_str) != Some("HPA") {
            continue;
        }
        let Some(metrics) = policy
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut("metrics"))
            .and_then(YamlValue::as_seq_mut)
        else {
            continue;
        };
        for metric in metrics.iter_mut() {
            if metric.get("type").and_then(YamlValue::as_str) != Some("External") {
                continue;
            }
            let Some(labels) = metric
                .get_mut("external")
                .and_then(|external| external.get_mut("metric"))
                .and_then(|metric_conf| metric_conf.get_mut(SELECTOR))
                .and_then(|selector| selector.get_mut(MATCHLABELS))
            else {
                continue;
            };
            if labels.get("kubernetes_namespace").is_some() {
                labels.set(
                    "kubernetes_namespace",
                    YamlValue::Str(namespace.to_string()),
                );
            }
            if labels.get("infer_huawei_com_inferservice_name").is_some() {
                labels.set(
                    "infer_huawei_com_inferservice_name",
                    YamlValue::Str(instance_name.clone()),
                );
            }
        }
    }
}

/// Python `_configure_kv_store_role`.
fn configure_kv_store_role(
    infer_doc: &mut YamlValue,
    user_config: &mut JsonValue,
    state: &mut ManifestState,
) -> Result<(), ManifestError> {
    let Some(index) = infer_role_index(infer_doc, ROLE_KV_STORE) else {
        return Ok(());
    };
    let deploy = deploy_config_of(user_config)?;
    {
        let role = infer_role_mut(infer_doc, index)?;
        let workload_spec = role.map_entry(SPEC);
        let pod = workload_spec.map_entry(TEMPLATE).map_entry(SPEC);
        k8s_utils::apply_node_selector_override(pod, &deploy, KV_POOL_NODE_SELECTOR)?;
        let has_container = pod
            .get(CONTAINERS)
            .and_then(YamlValue::as_seq)
            .map(|containers| !containers.is_empty())
            .unwrap_or(false);
        if has_container {
            let image = deploy
                .get(IMAGE_NAME)
                .cloned()
                .ok_or_else(|| ManifestError::new("motor_deploy_config.image_name is required"))?;
            let container = pod
                .get_mut(CONTAINERS)
                .and_then(YamlValue::as_seq_mut)
                .and_then(|containers| containers.first_mut())
                .expect("checked containers");
            container.set(IMAGE, json_to_yaml(&image));
        }
    }
    if !state.kv_store_enabled {
        let role = infer_role_mut(infer_doc, index)?;
        role.set(REPLICAS, YamlValue::Int(0));
        role.map_entry(SPEC).set(REPLICAS, YamlValue::Int(1));
        return Ok(());
    }

    let kv_config = normalize_kv_cache_store_config(user_config, state)?;
    let backend = kv_config
        .get(KV_STORE_BACKEND)
        .map(python_str)
        .unwrap_or_else(|| DEFAULT_KV_STORE_BACKEND.to_string());
    // Yuanrong uses per-P/D Workers and has no central kv_store role.
    if backend == YUANRONG_STORE_BACKEND || !state.kv_store_deploy_pod {
        let role = infer_role_mut(infer_doc, index)?;
        role.set(REPLICAS, YamlValue::Int(0));
        role.map_entry(SPEC).set(REPLICAS, YamlValue::Int(1));
        return Ok(());
    }

    let service_port = kv_config
        .get(KV_CACHE_STORE_PORT)
        .cloned()
        .ok_or_else(|| ManifestError::new("kv_cache_store_config.port is required"))?;
    let config_store_port = kv_config
        .get(MMC_CONFIG_STORE_PORT_KEY)
        .cloned()
        .unwrap_or(JsonValue::Int(DEFAULT_MMC_CONFIG_STORE_PORT));
    let metrics_port = kv_config
        .get(MMC_METRICS_PORT_KEY)
        .cloned()
        .unwrap_or(JsonValue::Int(DEFAULT_MMC_METRICS_PORT));
    {
        let role = infer_role_mut(infer_doc, index)?;
        role.set(REPLICAS, YamlValue::Int(1));
        role.map_entry(SPEC).set(REPLICAS, YamlValue::Int(1));
        set_role_primary_service_port(role, &service_port)?;
        if backend == MMC_STORE_BACKEND {
            if let Some(ports) = role
                .get_mut(SERVICES)
                .and_then(YamlValue::as_seq_mut)
                .and_then(|services| services.first_mut())
                .and_then(|service| service.get_mut(SPEC))
                .and_then(|spec| spec.get_mut(PORTS))
                .and_then(YamlValue::as_seq_mut)
            {
                if ports.len() > 1 {
                    ports[1].set(PORT, json_to_yaml(&config_store_port));
                    ports[1].set(TARGET_PORT, json_to_yaml(&config_store_port));
                }
                if ports.len() > 2 {
                    ports[2].set(PORT, json_to_yaml(&metrics_port));
                    ports[2].set(TARGET_PORT, json_to_yaml(&metrics_port));
                }
            }
        }
    }
    let has_container = {
        let role = infer_role_mut(infer_doc, index)?;
        role.get(SPEC)
            .and_then(|spec| spec.get(TEMPLATE))
            .and_then(|template| template.get(SPEC))
            .and_then(|pod| pod.get(CONTAINERS))
            .and_then(YamlValue::as_seq)
            .map(|containers| !containers.is_empty())
            .unwrap_or(false)
    };
    if !has_container {
        return Ok(());
    }
    let items = gen_kv_store_env(kv_config, state)?;
    {
        let role = infer_role_mut(infer_doc, index)?;
        let container = role
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(TEMPLATE))
            .and_then(|template| template.get_mut(SPEC))
            .and_then(|pod| pod.get_mut(CONTAINERS))
            .and_then(YamlValue::as_seq_mut)
            .and_then(|containers| containers.first_mut())
            .expect("checked containers");
        set_container_env(container, items);
    }
    let role = infer_role_mut(infer_doc, index)?;
    k8s_utils::apply_additional_labels_annotations(role, Some(&*kv_config));
    Ok(())
}

/// Python `_configure_kv_conductor_role`.
fn configure_kv_conductor_role(
    infer_doc: &mut YamlValue,
    user_config: &JsonValue,
    state: &ManifestState,
) -> Result<(), ManifestError> {
    let Some(index) = infer_role_index(infer_doc, ROLE_KV_CONDUCTOR) else {
        return Ok(());
    };
    let deploy = deploy_config_of(user_config)?;
    {
        let role = infer_role_mut(infer_doc, index)?;
        let workload_spec = role.map_entry(SPEC);
        let pod = workload_spec.map_entry(TEMPLATE).map_entry(SPEC);
        k8s_utils::apply_node_selector_override(pod, &deploy, KV_CONDUCTOR_NODE_SELECTOR)?;
        let has_container = pod
            .get(CONTAINERS)
            .and_then(YamlValue::as_seq)
            .map(|containers| !containers.is_empty())
            .unwrap_or(false);
        if has_container {
            let image = k8s_utils::resolve_workload_image(
                user_config,
                user_config.get(KV_CONDUCTOR_CONFIG),
            )?;
            let container = pod
                .get_mut(CONTAINERS)
                .and_then(YamlValue::as_seq_mut)
                .and_then(|containers| containers.first_mut())
                .expect("checked containers");
            container.set(IMAGE, YamlValue::Str(image));
        }
    }
    if !state.kv_conductor_enabled {
        let role = infer_role_mut(infer_doc, index)?;
        role.set(REPLICAS, YamlValue::Int(0));
        role.map_entry(SPEC).set(REPLICAS, YamlValue::Int(1));
        return Ok(());
    }

    let kv_config = user_config
        .get(KV_CONDUCTOR_CONFIG)
        .filter(|config| config.is_object())
        .ok_or_else(|| {
            ManifestError::new(format!(
                "Missing or invalid '{KV_CONDUCTOR_CONFIG}' in user config"
            ))
        })?;
    let service_port = kv_config.get(KV_CONDUCTOR_PORT).cloned().ok_or_else(|| {
        ManifestError::new(format!(
            "'{KV_CONDUCTOR_CONFIG}.{KV_CONDUCTOR_PORT}' is required"
        ))
    })?;
    {
        let role = infer_role_mut(infer_doc, index)?;
        role.set(REPLICAS, YamlValue::Int(1));
        role.map_entry(SPEC).set(REPLICAS, YamlValue::Int(1));
        set_role_primary_service_port(role, &service_port)?;
    }
    let has_container = {
        let role = infer_role_mut(infer_doc, index)?;
        role.get(SPEC)
            .and_then(|spec| spec.get(TEMPLATE))
            .and_then(|template| template.get(SPEC))
            .and_then(|pod| pod.get(CONTAINERS))
            .and_then(YamlValue::as_seq)
            .map(|containers| !containers.is_empty())
            .unwrap_or(false)
    };
    if !has_container {
        return Ok(());
    }
    {
        let role = infer_role_mut(infer_doc, index)?;
        let container = role
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(TEMPLATE))
            .and_then(|template| template.get_mut(SPEC))
            .and_then(|pod| pod.get_mut(CONTAINERS))
            .and_then(YamlValue::as_seq_mut)
            .and_then(|containers| containers.first_mut())
            .expect("checked containers");
        set_container_env(
            container,
            vec![env_item(
                ENV_KVS_MASTER_SERVICE,
                state.kv_store_service.clone(),
            )],
        );
    }
    let role = infer_role_mut(infer_doc, index)?;
    k8s_utils::apply_additional_labels_annotations(role, Some(kv_config));
    Ok(())
}

/// Python `generate_yaml_infer_service_set` over the template text.
pub fn generate_yaml_infer_service_set(
    template_text: &str,
    user_config: &mut JsonValue,
    state: &mut ManifestState,
    unique_id: &str,
) -> Result<Vec<YamlValue>, ManifestError> {
    let mut documents = yaml::parse_all(template_text)?;
    let deploy = deploy_config_of(user_config)?;
    let namespace = deploy
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?
        .to_string();
    let infer_index = find_infer_service_set(&documents)?;
    let infer_name = infer_name_of(&documents[infer_index]);
    let resources = k8s_utils::extract_resources(&documents);
    k8s_utils::set_rbac_namespace(&mut documents, &resources.rbac, &namespace)?;
    k8s_utils::set_namespace(&mut documents[infer_index], &namespace)?;
    set_scaling_policy_scope(&mut documents[infer_index], &namespace);
    // Must run before the engine config so the module-global mirror is set
    // when the engine env items are built; the second call is idempotent.
    if state.kv_store_enabled {
        let _ = normalize_kv_cache_store_config(user_config, state)?;
    }

    let infer_doc = &mut documents[infer_index];
    configure_controller_role(infer_doc, user_config, state, unique_id)?;
    configure_coordinator_role(infer_doc, user_config, state, unique_id)?;
    if deploy.get(E_INSTANCES_NUM).is_some() {
        configure_engine_role(infer_doc, user_config, state, &infer_name, ROLE_ENCODE)?;
    } else {
        zero_engine_role_replicas(infer_doc, Some(user_config), ROLE_ENCODE)?;
    }
    if is_hybrid_deploy(&deploy) {
        configure_engine_role(infer_doc, user_config, state, &infer_name, ROLE_UNION)?;
        zero_engine_role_replicas(infer_doc, Some(user_config), ROLE_PREFILL)?;
        zero_engine_role_replicas(infer_doc, Some(user_config), ROLE_DECODE)?;
    } else {
        configure_engine_role(infer_doc, user_config, state, &infer_name, ROLE_PREFILL)?;
        configure_engine_role(infer_doc, user_config, state, &infer_name, ROLE_DECODE)?;
        zero_engine_role_replicas(infer_doc, Some(user_config), ROLE_UNION)?;
    }
    configure_kv_store_role(infer_doc, user_config, state)?;
    configure_kv_conductor_role(infer_doc, user_config, state)?;
    configure_container_snapshot(infer_doc, user_config)?;
    Ok(documents)
}

fn service_fqdn_for_role(
    infer_doc: &YamlValue,
    role_name: &str,
    infer_name: &str,
    namespace: &str,
) -> Option<String> {
    let role = find_role(infer_doc, role_name)?;
    let service = role.get(SERVICES)?.as_seq()?.first()?;
    let service_name = service.get(NAME).and_then(YamlValue::as_str).unwrap_or("");
    let role_name_val = role
        .get(NAME)
        .and_then(YamlValue::as_str)
        .unwrap_or(role_name);
    Some(format!(
        "{service_name}-{infer_name}-0-{role_name_val}.{namespace}.svc.cluster.local"
    ))
}

fn coordinator_fqdns(
    infer_doc: &YamlValue,
    infer_name: &str,
    namespace: &str,
    deploy: &JsonValue,
) -> Vec<(i64, String)> {
    let Some(role) = find_role(infer_doc, COORDINATOR) else {
        return Vec::new();
    };
    let Some(services) = role.get(SERVICES).and_then(YamlValue::as_seq) else {
        return Vec::new();
    };
    let role_name_val = role
        .get(NAME)
        .and_then(YamlValue::as_str)
        .unwrap_or(COORDINATOR)
        .to_string();
    let mut fqdns = Vec::new();
    for service in services {
        let mut service_name = service
            .get(NAME)
            .and_then(YamlValue::as_str)
            .unwrap_or("")
            .to_string();
        let Some(ports) = service
            .get(SPEC)
            .and_then(|spec| spec.get(PORTS))
            .and_then(YamlValue::as_seq)
        else {
            continue;
        };
        for port_entry in ports {
            let port = port_entry.get(PORT).and_then(yaml_python_int);
            let Some(port) = port else { continue };
            if !(1025..=1027).contains(&port) {
                continue;
            }
            if port == 1025 {
                service_name = k8s_utils::get_coordinator_service_name(deploy);
            }
            fqdns.push((
                port,
                format!(
                    "{service_name}-{infer_name}-0-{role_name_val}.{namespace}.svc.cluster.local"
                ),
            ));
            break;
        }
    }
    fqdns
}

fn infer_service_kv_store_service_name(infer_doc: &YamlValue) -> Result<String, ManifestError> {
    let role = find_role(infer_doc, ROLE_KV_STORE).ok_or_else(|| {
        ManifestError::new("Role 'kv-store' not found in infer_service_template.yaml")
    })?;
    let services = role
        .get(SERVICES)
        .and_then(YamlValue::as_seq)
        .filter(|services| !services.is_empty())
        .ok_or_else(|| {
            ManifestError::new(
                "Missing services for role 'kv-store' in infer_service_template.yaml",
            )
        })?;
    let service_name = services[0]
        .get(NAME)
        .and_then(YamlValue::as_str)
        .unwrap_or("");
    let infer_name = infer_name_of(infer_doc);
    let role_name_val = role
        .get(NAME)
        .and_then(YamlValue::as_str)
        .unwrap_or(ROLE_KV_STORE);
    Ok(format!("{service_name}-{infer_name}-0-{role_name_val}"))
}

/// Python `init_infer_service_domain_name`: fill the CRD service FQDNs before
/// generation. `kv_store_reusable` replaces the cluster `kubectl` probe.
pub fn init_infer_service_domain_name<F>(
    template_text: &str,
    deploy_config: &JsonValue,
    user_config: Option<&JsonValue>,
    state: &mut ManifestState,
    kv_store_reusable: F,
) -> Result<(), ManifestError>
where
    F: Fn(&str, &str) -> bool,
{
    let documents = yaml::parse_all(template_text)?;
    let infer_index = find_infer_service_set(&documents)?;
    let infer_doc = &documents[infer_index];
    let infer_name = infer_name_of(infer_doc);
    let namespace = deploy_config
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?
        .to_string();

    let controller_service = service_fqdn_for_role(infer_doc, CONTROLLER, &infer_name, &namespace);
    let coord_fqdns = coordinator_fqdns(infer_doc, &infer_name, &namespace, deploy_config);
    let Some(controller_service) = controller_service else {
        return Err(ManifestError::new(
            "Controller or coordinator role not found in infer_service_template.yaml",
        ));
    };
    if coord_fqdns.is_empty() {
        return Err(ManifestError::new(
            "Controller or coordinator role not found in infer_service_template.yaml",
        ));
    }
    state.controller_service = controller_service;
    state.coordinator_service = coord_fqdns
        .iter()
        .find(|(port, _)| *port == 1026)
        .map(|(_, fqdn)| fqdn.clone())
        .unwrap_or_default();
    state.coordinator_infer_service = coord_fqdns
        .iter()
        .find(|(port, _)| *port == 1025)
        .map(|(_, fqdn)| fqdn.clone())
        .unwrap_or_default();
    state.coordinator_obs_service = coord_fqdns
        .iter()
        .find(|(port, _)| *port == 1027)
        .map(|(_, fqdn)| fqdn.clone())
        .unwrap_or_default();

    if let Some(role) = find_role(infer_doc, ROLE_KV_STORE) {
        let has_services = role
            .get(SERVICES)
            .and_then(YamlValue::as_seq)
            .map(|services| !services.is_empty())
            .unwrap_or(false);
        if has_services {
            let service_name = infer_service_kv_store_service_name(infer_doc)?;
            let kv_config = user_config
                .and_then(|config| config.get(KV_CACHE_STORE_CONFIG))
                .filter(|config| config.is_object())
                .cloned()
                .unwrap_or_else(JsonValue::object);
            let target = kv_config
                .get(TARGET_JOB_ID)
                .filter(|value| is_truthy(value));
            let target = match target {
                Some(value) if !matches!(value, JsonValue::Str(text) if text == &namespace) => {
                    Some(python_str(value))
                }
                _ => None,
            };
            let mut reused = false;
            if let Some(target) = target.as_deref() {
                if kv_store_reusable(target, &service_name) {
                    state.kv_store_service = format!("{service_name}.{target}.svc.cluster.local");
                    state.kv_store_deploy_pod = false;
                    reused = true;
                }
            }
            if !reused {
                state.kv_store_service = format!("{service_name}.{namespace}.svc.cluster.local");
                state.kv_store_deploy_pod = true;
            }
        }
    }

    if let Some(fqdn) = service_fqdn_for_role(infer_doc, ROLE_KV_CONDUCTOR, &infer_name, &namespace)
    {
        state.kv_conductor_service = fqdn;
    }
    Ok(())
}

/// Python `update_infer_service_replicas_only`: rescale an already generated
/// manifest without touching the rest of the template.
pub fn update_infer_service_replicas_only(
    template_text: &str,
    deploy_config: &JsonValue,
    user_config: Option<&JsonValue>,
) -> Result<Vec<YamlValue>, ManifestError> {
    let mut documents = yaml::parse_all(template_text)?;
    let infer_index = find_infer_service_set(&documents)?;
    let namespace = deploy_config
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?
        .to_string();
    set_scaling_policy_scope(&mut documents[infer_index], &namespace);

    let infer_doc = &mut documents[infer_index];
    let e_total = obtain_engine_e_instance_total(deploy_config)?;
    if let Some(index) = infer_role_index(infer_doc, ROLE_ENCODE) {
        infer_role_mut(infer_doc, index)?.set(REPLICAS, YamlValue::Int(e_total));
    }
    if is_hybrid_deploy(deploy_config) {
        let index = infer_role_index(infer_doc, ROLE_UNION).ok_or_else(|| {
            ManifestError::new(
                "union role not found in infer_service.yaml. \
                 Regenerate infer_service.yaml with PD hybrid CRD deploy first.",
            )
        })?;
        let hybrid_total = deploy_config
            .get(HYBRID_INSTANCES_NUM)
            .and_then(python_int)
            .ok_or_else(|| {
                ManifestError::new(format!("{HYBRID_INSTANCES_NUM} must be an integer"))
            })?;
        infer_role_mut(infer_doc, index)?.set(REPLICAS, YamlValue::Int(hybrid_total));
    } else {
        let (p_total, d_total) = obtain_engine_instance_total(deploy_config)?;
        if let Some(index) = infer_role_index(infer_doc, ROLE_PREFILL) {
            infer_role_mut(infer_doc, index)?.set(REPLICAS, YamlValue::Int(p_total));
        }
        if let Some(index) = infer_role_index(infer_doc, ROLE_DECODE) {
            infer_role_mut(infer_doc, index)?.set(REPLICAS, YamlValue::Int(d_total));
        }
        zero_engine_role_replicas(infer_doc, user_config, ROLE_UNION)?;
    }
    Ok(documents)
}
