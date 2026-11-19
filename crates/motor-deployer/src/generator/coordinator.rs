// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/generator/coordinator.py`.
//!
//! The Coordinator is the only workload that always receives the KV-store
//! environment block; the Render sidecar and the weight mount are reconciled
//! last so the service renames above stay in the reference order.

use crate::deploy_utils::is_truthy;
use crate::generator::engine::{apply_a5_dns_config, set_engine_weight_mount};
use crate::generator::k8s_utils::{
    self, env_item, first_container, pod_spec, set_namespace, LABELS, METADATA, NAME,
};
use crate::generator::render::configure_render_sidecar;
use crate::json::JsonValue;
use crate::manifest::{ManifestError, ManifestState};
use crate::yaml::{self, YamlValue};

const MOTOR_COORDINATOR_CONFIG: &str = "motor_coordinator_config";
const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
const JOB_ID: &str = "job_id";
const ENV: &str = "env";
const IMAGE: &str = "image";
const SPEC: &str = "spec";
const REPLICAS: &str = "replicas";
const STANDBY_CONFIG: &str = "standby_config";
const ENABLE_MASTER_STANDBY: &str = "enable_master_standby";
const COORDINATOR_NODE_SELECTOR: &str = "coordinator_node_selector";
const ENV_ROLE: &str = "ROLE";
const ENV_JOB_NAME: &str = "JOB_NAME";
const ENV_CONTROLLER_SERVICE: &str = "CONTROLLER_SERVICE";
const ENV_COORDINATOR_SERVICE: &str = "COORDINATOR_SERVICE";
const ENV_COORDINATOR_INFER_SERVICE: &str = "COORDINATOR_INFER_SERVICE";
const ENV_COORDINATOR_OBS_SERVICE: &str = "COORDINATOR_OBS_SERVICE";
const ENV_KV_CONDUCTOR_SERVICE: &str = "KV_CONDUCTOR_SERVICE";
const ROLE_COORDINATOR: &str = "coordinator";
const INFER_SERVICE_NAME: &str = "mindie-motor-coordinator-infer";
const APP_TYPE: &str = "mindie-motor-coordinator";

/// Python `modify_coordinator_replicas`.
pub fn modify_coordinator_replicas(
    deployment: &mut YamlValue,
    user_config: &JsonValue,
) -> Result<(), ManifestError> {
    let enabled = user_config
        .get(MOTOR_COORDINATOR_CONFIG)
        .and_then(|config| config.get(STANDBY_CONFIG))
        .and_then(|standby| standby.get(ENABLE_MASTER_STANDBY))
        .map(is_truthy)
        .unwrap_or(false);
    if enabled {
        let spec = deployment
            .get_mut(SPEC)
            .ok_or_else(|| ManifestError::new("coordinator deployment spec is required"))?;
        spec.set(REPLICAS, YamlValue::Int(2));
    }
    Ok(())
}

fn append_env(container: &mut YamlValue, name: &str, value: &str) {
    k8s_utils::ensure_env(container).push(env_item(name, value));
}

/// Python `modify_coordinator_deployment`.
pub fn modify_coordinator_deployment(
    deployment: &mut YamlValue,
    user_config: &JsonValue,
    state: &ManifestState,
    unique_id: &str,
) -> Result<(), ManifestError> {
    let deploy = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))?;
    let job_id = deploy
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?;
    set_namespace(deployment, job_id)?;

    let image =
        k8s_utils::resolve_workload_image(user_config, user_config.get(MOTOR_COORDINATOR_CONFIG))?;
    let job_name = format!("{job_id}-{ROLE_COORDINATOR}-{unique_id}");
    {
        let container = first_container(deployment)?;
        container.set(IMAGE, YamlValue::Str(image));
        if container.get(ENV).is_none() {
            container.set(ENV, YamlValue::Seq(Vec::new()));
        }
        append_env(container, ENV_ROLE, ROLE_COORDINATOR);
        append_env(container, ENV_JOB_NAME, &job_name);
        for (name, value) in [
            (ENV_CONTROLLER_SERVICE, &state.controller_service),
            (ENV_COORDINATOR_SERVICE, &state.coordinator_service),
            (
                ENV_COORDINATOR_INFER_SERVICE,
                &state.coordinator_infer_service,
            ),
            (ENV_COORDINATOR_OBS_SERVICE, &state.coordinator_obs_service),
        ] {
            append_env(container, name, value);
        }
        if state.kv_conductor_enabled {
            append_env(
                container,
                ENV_KV_CONDUCTOR_SERVICE,
                &state.kv_conductor_service,
            );
        }
        for item in k8s_utils::build_kv_store_env_items(state) {
            k8s_utils::ensure_env(container).push(item);
        }
    }

    let metadata = deployment
        .get_mut(METADATA)
        .ok_or_else(|| ManifestError::new("coordinator deployment metadata is required"))?;
    metadata
        .map_entry(LABELS)
        .set("job-name", YamlValue::Str(job_name.clone()));

    modify_coordinator_replicas(deployment, user_config)?;
    {
        let pod = pod_spec(deployment)?;
        k8s_utils::apply_node_selector_override(pod, deploy, COORDINATOR_NODE_SELECTOR)?;
        apply_a5_dns_config(pod, deploy);
    }
    k8s_utils::modify_log_mount(deployment, user_config, APP_TYPE)?;
    k8s_utils::apply_additional_labels_annotations(
        deployment,
        user_config.get(MOTOR_COORDINATOR_CONFIG),
    );
    Ok(())
}

/// Python `modify_coordinator_yaml` over the parsed document list.
pub fn modify_coordinator_yaml(
    documents: &mut [YamlValue],
    user_config: &JsonValue,
    state: &ManifestState,
    unique_id: &str,
) -> Result<(), ManifestError> {
    let deploy = user_config
        .get(MOTOR_DEPLOY_CONFIG)
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))?;
    let job_id = deploy
        .get(JOB_ID)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))?
        .to_string();
    let resources = k8s_utils::extract_resources(documents);
    k8s_utils::set_rbac_namespace(documents, &resources.rbac, &job_id)?;
    if let Some(index) = resources.deployment {
        modify_coordinator_deployment(
            k8s_utils::document_at(documents, index, "coordinator")?,
            user_config,
            state,
            unique_id,
        )?;
    }

    let coordinator_service_name = k8s_utils::get_coordinator_service_name(deploy);
    for index in &resources.services {
        let service = k8s_utils::document_at(documents, *index, "coordinator")?;
        let name = service
            .get(METADATA)
            .and_then(|metadata| metadata.get(NAME))
            .and_then(YamlValue::as_str)
            .unwrap_or("")
            .to_string();
        if name == INFER_SERVICE_NAME {
            if let Some(metadata) = service.get_mut(METADATA) {
                metadata.set(NAME, YamlValue::Str(coordinator_service_name.clone()));
            }
            k8s_utils::apply_service_node_port(
                service,
                deploy,
                k8s_utils::COORDINATOR_INFER_NODE_PORT,
            )?;
        } else if k8s_utils::is_observability_service_name(&name) {
            k8s_utils::apply_service_node_port(
                service,
                deploy,
                k8s_utils::COORDINATOR_OBS_NODE_PORT,
            )?;
        }
    }
    k8s_utils::set_services_namespace(documents, &resources.services, &job_id)?;

    let deployment_index = resources
        .deployment
        .ok_or_else(|| ManifestError::new("coordinator template has no Deployment document"))?;
    {
        let deployment = k8s_utils::document_at(documents, deployment_index, "coordinator")?;
        k8s_utils::with_first_container(deployment, |pod, container| {
            set_engine_weight_mount(pod, container, deploy)
        })?;
        configure_render_sidecar(pod_spec(deployment)?, user_config)?;
    }
    Ok(())
}

/// Python `generate_yaml_coordinator`.
pub fn generate_yaml_coordinator(
    template_text: &str,
    user_config: &JsonValue,
    state: &ManifestState,
    unique_id: &str,
) -> Result<Vec<YamlValue>, ManifestError> {
    let mut documents = yaml::parse_all(template_text)?;
    modify_coordinator_yaml(&mut documents, user_config, state, unique_id)?;
    Ok(documents)
}
