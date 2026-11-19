// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Kubernetes manifest generators ported from `examples/deployer/lib/generator`.
//!
//! The reference pipeline loads a YAML template, mutates the parsed documents,
//! then dumps them back with PyYAML's block layout. The Rust port keeps the
//! same order of operations so the emitted manifests stay byte-identical.
//!
//! Batch 1 part 2 currently ships the two deterministic generators
//! (`mf_store` and `kv_conductor`); `controller`/`coordinator`/`engine`/
//! `storage`/`render`/`infer_service`/`single_container` follow in later
//! batches of p19.

use std::fmt;

use crate::generator::k8s_utils;
use crate::json::JsonValue;
use crate::yaml::{self, YamlError, YamlValue};

/// Process-wide values the generators share (Python `lib.generator.k8s_utils`
/// module globals). `init_service_domain_name` fills the service FQDNs and
/// `<name>_enabled` flags before generation; the defaults below mirror the
/// module-level values at import time.
#[derive(Clone, Debug)]
pub struct ManifestState {
    pub kv_store_service: String,
    pub controller_service: String,
    pub coordinator_service: String,
    pub coordinator_infer_service: String,
    pub coordinator_obs_service: String,
    pub kv_conductor_service: String,
    pub kv_conductor_enabled: bool,
    pub kv_store_enabled: bool,
    pub kv_store_deploy_pod: bool,
    pub kv_store_backend: String,
    pub kv_cache_store_port: JsonValue,
    pub mmc_config_store_port: JsonValue,
    pub mmc_metrics_port: JsonValue,
    pub mmc_local_service_mode: String,
    pub yuanrong_etcd_address: String,
    pub mf_store_service: String,
    pub mf_store_enabled: bool,
    pub engine_type: String,
    pub engine_base_name: String,
    /// `k8s_utils.g_a5_host_nic_overlay`, set from `env.json` before generation.
    pub a5_host_nic_overlay: bool,
    /// `k8s_utils.g_a5_ubg_host_network`, only with the overlay enabled.
    pub a5_ubg_host_network: bool,
    /// `k8s_utils.g_host_ipc_enabled`, set from `env.json` before generation.
    pub host_ipc_enabled: bool,
    /// Result of the cluster `accelerator-type` lookup for A2/A3 node selectors.
    /// The reference calls `kubectl`; the port takes the value as an input so the
    /// generators stay cluster-free.
    pub accelerator_type: Option<String>,
}

impl Default for ManifestState {
    fn default() -> Self {
        ManifestState::new()
    }
}

impl ManifestState {
    /// Python defaults before `init_service_domain_name` runs.
    pub fn new() -> Self {
        ManifestState {
            kv_store_service: "mindie-motor-kvs-master".to_string(),
            controller_service: "mindie-motor-controller-service".to_string(),
            coordinator_service: "mindie-motor-coordinator-mgmt".to_string(),
            coordinator_infer_service: "mindie-motor-coordinator-infer".to_string(),
            coordinator_obs_service: "mindie-motor-coordinator-obs".to_string(),
            kv_conductor_service: "kv-conductor".to_string(),
            kv_conductor_enabled: false,
            kv_store_enabled: false,
            kv_store_deploy_pod: true,
            kv_store_backend: "memcache".to_string(),
            kv_cache_store_port: JsonValue::Int(50088),
            mmc_config_store_port: JsonValue::Int(50089),
            mmc_metrics_port: JsonValue::Int(50090),
            mmc_local_service_mode: String::new(),
            yuanrong_etcd_address: String::new(),
            mf_store_service: "mf_store".to_string(),
            mf_store_enabled: false,
            engine_type: "vllm".to_string(),
            engine_base_name: "mindie-server".to_string(),
            a5_host_nic_overlay: false,
            a5_ubg_host_network: false,
            host_ipc_enabled: false,
            accelerator_type: None,
        }
    }

    /// Python `k8s_utils.update_kv_store_enabled_flag`.
    pub fn update_kv_store_enabled_flag(&mut self, user_config: &JsonValue) {
        let section = engine_section(user_config);
        let kv_connector = section
            .and_then(|section| section.get("engine_config"))
            .and_then(|engine| engine.get("kv_transfer_config"))
            .and_then(|transfer| transfer.get("kv_connector"))
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        let kv_store_config = user_config.get("kv_cache_store_config");
        let config_truthy = kv_store_config
            .map(|value| value.is_object() && !value.keys().is_empty())
            .unwrap_or(false);
        self.kv_store_enabled = kv_connector == "MultiConnector" || config_truthy;
    }

    /// Python `k8s_utils.update_kv_conductor_enabled_flag`.
    pub fn update_kv_conductor_enabled_flag(&mut self, user_config: &JsonValue) {
        self.kv_conductor_enabled = false;
        let Some(config) = user_config.get("kv_conductor_config") else {
            return;
        };
        let port = config.get("http_server_port");
        let enabled = match port {
            None => 0,
            Some(JsonValue::Null) => 0,
            Some(value) => value.as_i64().unwrap_or_else(|| {
                value
                    .as_f64()
                    .map(|number| number as i64)
                    .unwrap_or_else(|| {
                        if crate::deploy_utils::is_truthy(value) {
                            1
                        } else {
                            0
                        }
                    })
            }),
        };
        self.kv_conductor_enabled = enabled != 0;
    }

    /// Python `k8s_utils.update_engine_type_flag`.
    pub fn update_engine_type_flag(&mut self, user_config: &JsonValue) {
        self.mf_store_enabled = false;
        let engine_type = engine_section(user_config)
            .and_then(|section| section.get("engine_type"))
            .and_then(JsonValue::as_str)
            .unwrap_or("");
        self.engine_type = engine_type.to_string();
        self.mf_store_enabled = engine_type == "sglang";
    }
}

/// Python `user_config.get(prefill) or user_config.get(union, {})`.
fn engine_section(user_config: &JsonValue) -> Option<&JsonValue> {
    match user_config.get("motor_engine_prefill_config") {
        Some(value) if crate::deploy_utils::is_truthy(value) => Some(value),
        _ => user_config.get("motor_engine_union_config"),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ManifestError {
    pub message: String,
}

impl ManifestError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        ManifestError {
            message: message.into(),
        }
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ManifestError {}

impl From<YamlError> for ManifestError {
    fn from(error: YamlError) -> Self {
        ManifestError::new(error.to_string())
    }
}

fn deploy_config(user_config: &JsonValue) -> Result<&JsonValue, ManifestError> {
    user_config
        .get("motor_deploy_config")
        .ok_or_else(|| ManifestError::new("motor_deploy_config is required in user config"))
}

fn require_object<'a>(
    value: &'a JsonValue,
    label: &str,
) -> Result<&'a Vec<(String, JsonValue)>, ManifestError> {
    value
        .as_object()
        .ok_or_else(|| ManifestError::new(format!("{label} must be a JSON object")))
}

fn job_id(deploy: &JsonValue) -> Result<&str, ManifestError> {
    deploy
        .get("job_id")
        .and_then(|value| value.as_str())
        .ok_or_else(|| ManifestError::new("motor_deploy_config.job_id is required"))
}

fn deploy_image(deploy: &JsonValue) -> Result<&str, ManifestError> {
    deploy
        .get("image_name")
        .and_then(|value| value.as_str())
        .ok_or_else(|| ManifestError::new("motor_deploy_config.image_name is required"))
}

pub fn json_to_yaml(value: &JsonValue) -> YamlValue {
    crate::deploy_utils::json_to_yaml(value)
}

fn document_mut<'a>(
    documents: &'a mut [YamlValue],
    index: usize,
    label: &str,
) -> Result<&'a mut YamlValue, ManifestError> {
    k8s_utils::document_at(documents, index, label)
}

fn set_namespace(document: &mut YamlValue, namespace: &str) -> Result<(), ManifestError> {
    k8s_utils::set_namespace(document, namespace)
}

fn pod_spec(document: &mut YamlValue) -> Result<&mut YamlValue, ManifestError> {
    k8s_utils::pod_spec(document)
}

fn first_container(document: &mut YamlValue) -> Result<&mut YamlValue, ManifestError> {
    k8s_utils::first_container(document)
}

fn ensure_env(container: &mut YamlValue) -> &mut YamlValue {
    k8s_utils::ensure_env(container)
}

/// Port of `lib/generator/mf_store.py::generate_yaml_mf_store`.
pub fn generate_mf_store(
    template_text: &str,
    input_label: &str,
    user_config: &JsonValue,
) -> Result<Vec<YamlValue>, ManifestError> {
    let mut documents = yaml::parse_all(template_text)?;
    let deploy = deploy_config(user_config)?;
    let namespace = job_id(deploy)?.to_string();
    let image = deploy_image(deploy)?.to_string();

    {
        let deployment = document_mut(&mut documents, 0, "mf_store")?;
        set_namespace(deployment, &namespace)?;
    }
    {
        let spec = pod_spec(document_mut(&mut documents, 0, "mf_store")?)?;
        k8s_utils::apply_node_selector_override(spec, deploy, "mf_store_node_selector")?;
    }
    {
        let container = first_container(document_mut(&mut documents, 0, "mf_store")?)?;
        container.set("image", YamlValue::Str(image));
        ensure_env(container).push(YamlValue::Map(vec![
            (
                "name".to_string(),
                YamlValue::Str("ASCEND_MF_STORE_PORT".to_string()),
            ),
            ("value".to_string(), YamlValue::Str("50089".to_string())),
        ]));
    }
    k8s_utils::apply_additional_labels_annotations(
        document_mut(&mut documents, 0, "mf_store")?,
        user_config.get("mf_store_config"),
    );

    {
        let service = document_mut(&mut documents, 1, "mf_store")?;
        set_namespace(service, &namespace)?;
        let ports = service
            .get_mut("spec")
            .and_then(|spec| spec.get_mut("ports"))
            .and_then(|ports| ports.as_seq_mut())
            .ok_or_else(|| {
                ManifestError::new(format!("Missing required service ports in {input_label}."))
            })?;
        let first = ports.first_mut().ok_or_else(|| {
            ManifestError::new(format!("Missing required service ports in {input_label}."))
        })?;
        first.set("port", YamlValue::Int(50089));
        first.set("targetPort", YamlValue::Int(50089));
    }
    Ok(documents)
}

/// Port of `lib/generator/kv_conductor.py::generate_yaml_kv_conductor`.
pub fn generate_kv_conductor(
    template_text: &str,
    user_config: &JsonValue,
    state: &ManifestState,
) -> Result<Vec<YamlValue>, ManifestError> {
    let mut documents = yaml::parse_all(template_text)?;
    let deploy = deploy_config(user_config)?;
    let namespace = job_id(deploy)?.to_string();
    let kv_config = user_config.get("kv_conductor_config").ok_or_else(|| {
        ManifestError::new("Missing or invalid 'kv_conductor_config' in user config")
    })?;
    let _ = require_object(kv_config, "kv_conductor_config")?;
    let image = k8s_utils::resolve_workload_image(user_config, Some(kv_config))?;

    let deployment_index = documents
        .iter()
        .position(|item| item.get("kind").and_then(YamlValue::as_str) == Some("Deployment"))
        .ok_or_else(|| ManifestError::new("kv_conductor template has no Deployment document"))?;
    let service_indexes: Vec<usize> = documents
        .iter()
        .enumerate()
        .filter(|(_, item)| item.get("kind").and_then(YamlValue::as_str) == Some("Service"))
        .map(|(index, _)| index)
        .collect();

    {
        let deployment = document_mut(&mut documents, deployment_index, "kv_conductor")?;
        set_namespace(deployment, &namespace)?;
    }
    {
        let container = first_container(document_mut(
            &mut documents,
            deployment_index,
            "kv_conductor",
        )?)?;
        container.set("image", YamlValue::Str(image));
        ensure_env(container);
    }
    {
        let spec = pod_spec(document_mut(
            &mut documents,
            deployment_index,
            "kv_conductor",
        )?)?;
        k8s_utils::apply_node_selector_override(spec, deploy, "kv_conductor_node_selector")?;
    }
    k8s_utils::apply_additional_labels_annotations(
        document_mut(&mut documents, deployment_index, "kv_conductor")?,
        Some(kv_config),
    );

    for index in &service_indexes {
        set_namespace(
            document_mut(&mut documents, *index, "kv_conductor")?,
            &namespace,
        )?;
    }

    let service_port = kv_config.get("http_server_port").cloned();
    let service_index = *service_indexes
        .first()
        .ok_or_else(|| ManifestError::new("kv_conductor template has no Service document"))?;
    {
        let service = document_mut(&mut documents, service_index, "kv_conductor")?;
        let ports = service
            .get_mut("spec")
            .and_then(|spec| spec.get_mut("ports"))
            .and_then(|ports| ports.as_seq_mut())
            .ok_or_else(|| {
                ManifestError::new(
                    "Missing required service ports in 'kv_conductor_template.yaml'. Please configure spec.ports for KV conductor service.",
                )
            })?;
        let first = ports.first_mut().ok_or_else(|| {
            ManifestError::new(
                "Missing required service ports in 'kv_conductor_template.yaml'. Please configure spec.ports for KV conductor service.",
            )
        })?;
        let port_value = service_port
            .as_ref()
            .map(json_to_yaml)
            .unwrap_or(YamlValue::Null);
        first.set("port", port_value.clone());
        first.set("targetPort", port_value);
    }

    let conductor_service = kv_config
        .get("conductor_service")
        .and_then(|value| value.as_str())
        .unwrap_or("kv-conductor")
        .to_string();
    let container = first_container(document_mut(
        &mut documents,
        deployment_index,
        "kv_conductor",
    )?)?;
    let env = ensure_env(container);
    env.push(YamlValue::Map(vec![
        (
            "name".to_string(),
            YamlValue::Str("KV_CONDUCTOR_SERVICE".to_string()),
        ),
        ("value".to_string(), YamlValue::Str(conductor_service)),
    ]));
    env.push(YamlValue::Map(vec![
        (
            "name".to_string(),
            YamlValue::Str("KVS_MASTER_SERVICE".to_string()),
        ),
        (
            "value".to_string(),
            YamlValue::Str(state.kv_store_service.clone()),
        ),
    ]));

    Ok(documents)
}
