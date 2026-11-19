// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/generator/single_container.py`.
//!
//! The single-container template is a Deployment plus a Service; both are
//! rewritten with the job identity, the KV-store environment and the storage /
//! Render sidecar overlays. Extra `PersistentVolumeClaim` documents are
//! embedded when storage entries provision claims.

use crate::container_ipc::{apply_k8s_host_ipc, apply_k8s_host_ipc_container};
use crate::deploy_utils::python_int;
use crate::generator::engine::{
    apply_a5_engine_pod_config, apply_a5_workload, apply_node_selector_by_hardware,
    set_container_npu, set_engine_weight_mount,
};
use crate::generator::k8s_utils::{self, env_item};
use crate::generator::kv_cache_store::{gen_kv_store_env, normalize_kv_cache_store_config};
use crate::generator::render::configure_render_sidecar;
use crate::generator::storage::{
    apply_dshm_size, apply_storage_volumes, build_storage_pvc_docs, get_storage_entries,
};
use crate::json::JsonValue;
use crate::manifest::{ManifestError, ManifestState};
use crate::yaml::{self, YamlValue};

const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
const MOTOR_COORDINATOR_CONFIG: &str = "motor_coordinator_config";
const JOB_ID: &str = "job_id";
const IMAGE_NAME: &str = "image_name";
const HARDWARE_TYPE: &str = "hardware_type";
const P_POD_NPU_NUM: &str = "p_pod_npu_num";
const D_POD_NPU_NUM: &str = "d_pod_npu_num";
const ROLE_SINGLE_CONTAINER: &str = "SINGLE_CONTAINER";
const ENV: &str = "env";
const ENV_ROLE: &str = "ROLE";
const ENV_JOB_NAME: &str = "JOB_NAME";
const METADATA: &str = "metadata";
const NAME: &str = "name";
const LABELS: &str = "labels";
const APP: &str = "app";
const NAMESPACE: &str = "namespace";
const SPEC: &str = "spec";
const TEMPLATE: &str = "template";
const SELECTOR: &str = "selector";
const MATCHLABELS: &str = "matchLabels";
const NODE_SELECTOR: &str = "nodeSelector";
const IMAGE: &str = "image";

fn required_int(value: Option<&JsonValue>, key: &str) -> Result<i64, ManifestError> {
    value
        .and_then(python_int)
        .ok_or_else(|| ManifestError::new(format!("motor_deploy_config.{key} is required")))
}

/// Python `generate_yaml_single_container`.
pub fn generate_yaml_single_container(
    template_text: &str,
    pvc_template_text: Option<&str>,
    user_config: &mut JsonValue,
    state: &mut ManifestState,
    unique_id: &str,
) -> Result<Vec<YamlValue>, ManifestError> {
    let mut documents = yaml::parse_all(template_text)?;
    let deploy_config = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .cloned()
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))?;
    let job_id = deploy_config
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?
        .to_string();
    let app_name = format!("{job_id}-single-container");

    {
        let deployment = k8s_utils::document_at(&mut documents, 0, "single_container")?;
        let metadata = deployment
            .get_mut(METADATA)
            .ok_or_else(|| ManifestError::new("single_container metadata is required"))?;
        metadata.set(NAME, YamlValue::Str(app_name.clone()));
        metadata
            .map_entry(LABELS)
            .set(APP, YamlValue::Str(app_name.clone()));
        metadata.set(NAMESPACE, YamlValue::Str(job_id.clone()));
        let selector_app = deployment
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(SELECTOR))
            .and_then(|selector| selector.get_mut(MATCHLABELS))
            .ok_or_else(|| {
                ManifestError::new("single_container spec.selector.matchLabels is required")
            })?;
        selector_app.set(APP, YamlValue::Str(app_name.clone()));
        let template_metadata = deployment
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(TEMPLATE))
            .and_then(|template| template.get_mut(METADATA))
            .ok_or_else(|| {
                ManifestError::new("single_container spec.template.metadata is required")
            })?;
        k8s_utils::apply_volcano_queue_annotations(template_metadata, &deploy_config);
        template_metadata
            .map_entry(LABELS)
            .set(APP, YamlValue::Str(app_name.clone()));
    }

    {
        let service = k8s_utils::document_at(&mut documents, 1, "single_container")?;
        let service_name = k8s_utils::get_coordinator_service_name(&deploy_config);
        service
            .get_mut(METADATA)
            .ok_or_else(|| ManifestError::new("single_container service metadata is required"))?
            .set(NAME, YamlValue::Str(service_name));
        k8s_utils::apply_service_node_port(
            service,
            &deploy_config,
            k8s_utils::COORDINATOR_INFER_NODE_PORT,
        )?;
        let metadata = service
            .get_mut(METADATA)
            .ok_or_else(|| ManifestError::new("single_container service metadata is required"))?;
        metadata
            .map_entry(LABELS)
            .set(APP, YamlValue::Str(app_name.clone()));
        metadata.set(NAMESPACE, YamlValue::Str(job_id.clone()));
        service
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(SELECTOR))
            .ok_or_else(|| {
                ManifestError::new("single_container service spec.selector is required")
            })?
            .set(APP, YamlValue::Str(app_name.clone()));
    }

    let deployment = k8s_utils::document_at(&mut documents, 0, "single_container")?;
    k8s_utils::with_first_container(deployment, |pod, container| {
        container.set(
            IMAGE,
            YamlValue::Str(
                deploy_config
                    .get(IMAGE_NAME)
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        ManifestError::new("motor_deploy_config.image_name is required")
                    })?
                    .to_string(),
            ),
        );
        if container.get(ENV).is_none() {
            container.set(ENV, YamlValue::Seq(Vec::new()));
        }
        let job_name = format!("{job_id}-{ROLE_SINGLE_CONTAINER}-{unique_id}");
        let env = k8s_utils::ensure_env(container);
        if let YamlValue::Seq(entries) = env {
            entries.push(env_item(ENV_ROLE, ROLE_SINGLE_CONTAINER));
            entries.push(env_item(ENV_JOB_NAME, job_name));
        }
        if state.kv_store_enabled {
            let kv_store_config = normalize_kv_cache_store_config(user_config, state)?;
            let kv_items = gen_kv_store_env(kv_store_config, state)?;
            let env = k8s_utils::ensure_env(container);
            if let YamlValue::Seq(entries) = env {
                entries.extend(kv_items);
            }
        }
        let p_pods = required_int(deploy_config.get(P_POD_NPU_NUM), P_POD_NPU_NUM)?;
        let d_pods = required_int(deploy_config.get(D_POD_NPU_NUM), D_POD_NPU_NUM)?;
        let npu_num = p_pods.max(d_pods);
        set_container_npu(container, npu_num, Some(&deploy_config))?;

        if pod.get(NODE_SELECTOR).is_none() {
            pod.set(NODE_SELECTOR, YamlValue::Map(Vec::new()));
        }
        let hardware_type = deploy_config
            .get(HARDWARE_TYPE)
            .and_then(JsonValue::as_str)
            .ok_or_else(|| ManifestError::new("motor_deploy_config.hardware_type is required"))?
            .to_string();
        if k8s_utils::HARDWARE_TYPE_A2.contains(&hardware_type.as_str()) {
            apply_node_selector_by_hardware(pod, &hardware_type, state)?;
        } else if k8s_utils::HARDWARE_TYPE_A3.contains(&hardware_type.as_str())
            || k8s_utils::HARDWARE_TYPE_A5.contains(&hardware_type.as_str())
        {
            apply_node_selector_by_hardware(pod, &hardware_type, state)?;
            if k8s_utils::HARDWARE_TYPE_A5.contains(&hardware_type.as_str()) {
                apply_a5_engine_pod_config(pod, container, &deploy_config, state);
            }
        }

        set_engine_weight_mount(pod, container, &deploy_config)?;
        let entries = get_storage_entries(user_config)?;
        apply_storage_volumes(pod, container, user_config, Some(&entries))?;
        apply_dshm_size(pod, user_config)?;
        apply_k8s_host_ipc(pod, state.host_ipc_enabled);
        apply_k8s_host_ipc_container(container, state.host_ipc_enabled);
        configure_render_sidecar(pod, user_config)?;
        Ok(())
    })?;

    let deployment = k8s_utils::document_at(&mut documents, 0, "single_container")?;
    let hardware_type = deploy_config
        .get(HARDWARE_TYPE)
        .and_then(JsonValue::as_str)
        .unwrap_or_default();
    if k8s_utils::HARDWARE_TYPE_A5.contains(&hardware_type) {
        apply_a5_workload(deployment, &deploy_config);
    }
    if k8s_utils::HARDWARE_TYPE_A2.contains(&hardware_type) {
        let metadata = deployment
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(TEMPLATE))
            .and_then(|template| template.get_mut(METADATA))
            .ok_or_else(|| {
                ManifestError::new("single_container spec.template.metadata is required")
            })?;
        k8s_utils::prune_metadata_annotations(metadata, k8s_utils::SP_BLOCK);
    } else if k8s_utils::HARDWARE_TYPE_A3.contains(&hardware_type)
        || k8s_utils::HARDWARE_TYPE_A5.contains(&hardware_type)
    {
        let p_pods = required_int(deploy_config.get(P_POD_NPU_NUM), P_POD_NPU_NUM)?;
        let d_pods = required_int(deploy_config.get(D_POD_NPU_NUM), D_POD_NPU_NUM)?;
        let npu_num = p_pods.max(d_pods);
        let metadata = deployment
            .get_mut(SPEC)
            .and_then(|spec| spec.get_mut(TEMPLATE))
            .and_then(|template| template.get_mut(METADATA))
            .ok_or_else(|| {
                ManifestError::new("single_container spec.template.metadata is required")
            })?;
        k8s_utils::apply_sp_block_annotation(metadata, npu_num, hardware_type);
    }
    k8s_utils::apply_additional_labels_annotations(
        deployment,
        user_config.get(MOTOR_COORDINATOR_CONFIG),
    );

    let storage_entries = get_storage_entries(user_config)?;
    if !storage_entries.is_empty() {
        let pvc_template = pvc_template_text.ok_or_else(|| {
            ManifestError::new(
                "storage_pvc_template.yaml is required when storage entries are configured",
            )
        })?;
        let pvc_docs = build_storage_pvc_docs(pvc_template, user_config, Some(&storage_entries))?;
        documents.extend(pvc_docs);
    }
    Ok(documents)
}
