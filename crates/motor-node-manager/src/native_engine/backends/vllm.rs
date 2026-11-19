// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `vllm serve` launch specification
//! (`native_engine/backends/vllm/{backend,config}.py`).
//!
//! The argv order mirrors Python dict insertion order exactly: engine-config
//! keys first (document order), then Motor defaults, model/parallel mappings,
//! runtime endpoint fields and finally the Motor-computed KV / loader configs.

use motor_config::deploy::DeployParallelConfig;
use motor_types::dispatch::{classify_vllm_dispatch_profile, DispatchProfile};
use motor_types::PDRole;

use super::base;
use super::NativeEngineBackend;
use crate::native_engine::endpoint::{format_address, DeployConfig, EndpointConfig};
use crate::native_engine::models::{LaunchContext, LaunchSpec, NativeEngineError};
use crate::native_engine::ordered_json::OrderedJson;
use crate::supervisor::CommandSpec;

/// High-frequency endpoint paths excluded from the vLLM uvicorn access log.
pub const DEFAULT_ACCESS_LOG_EXCLUDED_ENDPOINTS: &str =
    "/health,/metrics,/snapshot/health,/v1/fault_tolerance/status";

const KV_TRANSFER_CONFIG: &str = "kv_transfer_config";
const KV_CONNECTOR: &str = "kv_connector";
const KV_CONNECTOR_EXTRA_CONFIG: &str = "kv_connector_extra_config";
const KV_ROLE: &str = "kv_role";
const KV_PRODUCER: &str = "kv_producer";
const KV_CONSUMER: &str = "kv_consumer";
const KV_BOTH: &str = "kv_both";
const ENGINE_ID: &str = "engine_id";
const CONNECTORS: &str = "connectors";
const MULTI_CONNECTOR: &str = "MultiConnector";
const UCM_CONNECTOR: &str = "UCMConnector";
const MOON_CAKE_STORE_V1: &str = "MooncakeConnectorStoreV1";
const ASCEND_STORE_CONNECTOR: &str = "AscendStoreConnector";
const MOON_CAKE_RPC_PORT: &str = "mooncake_rpc_port";
const LOOKUP_RPC_PORT: &str = "lookup_rpc_port";
const DP_SIZE: &str = "dp_size";
const TP_SIZE: &str = "tp_size";
const PP_SIZE: &str = "pp_size";

/// Stateless `vllm serve` backend.
#[derive(Debug, Clone, Copy, Default)]
pub struct VllmBackend {
    /// Whether the installed vLLM exposes the `enable_scale_out` CLI gate.
    ///
    /// Python probes `vllm.entrypoints.launchers.cli_args.BaseFrontendArgs`;
    /// Rust cannot import that module, so the service passes the probe result
    /// (the gate environment has no vLLM installed, so the frozen golden
    /// expects `false`).
    pub supports_enable_scale_out: bool,
}

impl NativeEngineBackend for VllmBackend {
    fn engine_type(&self) -> &'static str {
        "vllm"
    }

    fn prepare(&self, context: &LaunchContext) -> Result<LaunchSpec, NativeEngineError> {
        let (endpoint_config, deploy_config) = base::build_endpoint_config(context, "vllm")?;
        validate_endpoint_config(&endpoint_config, &deploy_config)?;
        let arguments = build_cli_args(
            &endpoint_config,
            &deploy_config,
            context,
            self.supports_enable_scale_out,
        )?;
        let mut argv = vec!["vllm".to_string(), "serve".to_string()];
        argv.extend(arguments);
        let probe = base::probe_spec(&endpoint_config, &deploy_config, context.headless);
        Ok(LaunchSpec {
            command: CommandSpec {
                argv,
                env: context.environment.clone(),
                cwd: None,
            },
            probe,
            deploy_config: Some(deploy_config),
        })
    }
}

fn validate_endpoint_config(
    endpoint_config: &EndpointConfig,
    deploy_config: &DeployConfig,
) -> Result<(), NativeEngineError> {
    if !matches!(endpoint_config.role, PDRole::Prefill | PDRole::Decode) {
        return Ok(());
    }
    let profile = classify_vllm_dispatch_profile(
        &deploy_config.engine_config.to_plain(),
        deploy_config.typed.dispatch_profile.as_deref(),
    )
    .map_err(|error| NativeEngineError::new(error.0))?;
    if !matches!(profile, DispatchProfile::Handoff | DispatchProfile::Trigger) {
        return Err(NativeEngineError::new(format!(
            "Native vLLM P/D launch only supports handoff or trigger connectors; \
             resolved dispatch profile is {}",
            profile.as_str()
        )));
    }
    Ok(())
}

fn build_cli_args(
    endpoint_config: &EndpointConfig,
    deploy_config: &DeployConfig,
    context: &LaunchContext,
    supports_enable_scale_out: bool,
) -> Result<Vec<String>, NativeEngineError> {
    let mut engine_config = if deploy_config.engine_config.as_object().is_some() {
        deploy_config.engine_config.clone()
    } else {
        OrderedJson::empty_object()
    };
    let role = endpoint_config.role;

    let kv_transfer_config = if matches!(role, PDRole::Prefill | PDRole::Decode) {
        let serialized =
            process_kv_transfer_config(&mut engine_config, endpoint_config, deploy_config)
                .map_err(|error| {
                    NativeEngineError::new(format!(
                        "Failed to process kv_transfer_config: {}",
                        error.0
                    ))
                })?;
        Some(serialized)
    } else {
        None
    };

    let d2d_source = process_d2d_config(&engine_config, endpoint_config, deploy_config)?;
    let parallel_config = deploy_config.get_parallel_config(role);

    let (data_parallel_address, data_parallel_rpc_port) = if parallel_config.dp_size > 1 {
        (
            context.master_dp_ip.clone(),
            Some(parallel_config.dp_rpc_port),
        )
    } else {
        (None, None)
    };

    let mut flattened = engine_config.clone();

    if deploy_config.typed.render_enabled
        && matches!(role, PDRole::Prefill | PDRole::Decode | PDRole::Union)
        && supports_enable_scale_out
    {
        flattened.setdefault("enable_scale_out", OrderedJson::Bool(true));
    }

    if !flattened.contains_key("disable-access-log-for-endpoints")
        && !flattened.contains_key("disable_access_log_for_endpoints")
    {
        flattened.setdefault(
            "disable_access_log_for_endpoints",
            OrderedJson::String(DEFAULT_ACCESS_LOG_EXCLUDED_ENDPOINTS.to_string()),
        );
    }

    let model_config = deploy_config.model_config();
    flattened.setdefault(
        "model",
        OrderedJson::String(model_config.model_path.clone()),
    );
    flattened.setdefault(
        "served_model_name",
        OrderedJson::String(model_config.model_name.clone()),
    );
    flattened.setdefault(
        "gpu_memory_utilization",
        ordered_float(model_config.npu_mem_utils),
    );
    flattened.setdefault(
        "data_parallel_size",
        OrderedJson::Number(serde_json::Number::from(parallel_config.dp_size)),
    );
    flattened.setdefault(
        "tensor_parallel_size",
        OrderedJson::Number(serde_json::Number::from(parallel_config.tp_size)),
    );
    flattened.setdefault(
        "pipeline_parallel_size",
        OrderedJson::Number(serde_json::Number::from(parallel_config.pp_size)),
    );
    flattened.setdefault(
        "enable_expert_parallel",
        OrderedJson::Bool(parallel_config.enable_ep),
    );
    flattened.setdefault(
        "data_parallel_rpc_port",
        OrderedJson::Number(serde_json::Number::from(parallel_config.dp_rpc_port)),
    );
    flattened.setdefault(
        "cp_kv_cache_interleave_size",
        OrderedJson::Number(serde_json::Number::from(
            parallel_config.cp_kv_cache_interleave_size,
        )),
    );

    if parallel_config.pcp_size > 1 {
        flattened.setdefault(
            "prefill_context_parallel_size",
            OrderedJson::Number(serde_json::Number::from(parallel_config.pcp_size)),
        );
    }

    flattened.insert("host", OrderedJson::String(endpoint_config.host.clone()));
    flattened.insert(
        "port",
        OrderedJson::Number(serde_json::Number::from(endpoint_config.port)),
    );

    if let Some(snapshot_metadata) = &endpoint_config.snapshot_metadata {
        flattened.insert(
            "snapshot_config",
            OrderedJson::object(vec![
                (
                    "snapshot_metadata".to_string(),
                    OrderedJson::String(snapshot_metadata.clone()),
                ),
                (
                    "enable_auto_checkpoint".to_string(),
                    OrderedJson::Bool(endpoint_config.enable_auto_checkpoint),
                ),
            ]),
        );
    }
    if let Some(address) = data_parallel_address {
        flattened.insert("data_parallel_address", OrderedJson::String(address));
        if let Some(port) = data_parallel_rpc_port {
            flattened.insert(
                "data_parallel_rpc_port",
                OrderedJson::Number(serde_json::Number::from(port)),
            );
        }
        flattened.insert(
            "data_parallel_rank",
            OrderedJson::Number(serde_json::Number::from(endpoint_config.dp_rank)),
        );
    }

    let engine_nnodes = engine_config_value(&engine_config, "nnodes");
    let engine_master_port = engine_config_value(&engine_config, "master_port")
        .or_else(|| engine_config_value(&engine_config, "master-port"));
    let nnodes = engine_nnodes
        .as_ref()
        .map(python_int)
        .transpose()?
        .unwrap_or(1);
    if nnodes > 1 && engine_master_port.is_some() {
        flattened.insert(
            "node_rank",
            OrderedJson::Number(serde_json::Number::from(endpoint_config.node_rank)),
        );
        if let Some(master_dp_ip) = endpoint_config
            .master_dp_ip
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            flattened.insert("master_addr", OrderedJson::String(master_dp_ip.to_string()));
        }
        if endpoint_config.node_rank != 0 {
            flattened.insert("headless", OrderedJson::Bool(true));
        } else {
            flattened.remove("headless");
        }
    }

    if let Some(serialized) = kv_transfer_config {
        flattened.insert("kv_transfer_config", OrderedJson::String(serialized));
    }

    if let Some(ml_extra) = engine_config
        .get("model_loader_extra_config")
        .filter(|value| value.as_object().is_some())
    {
        let mapped = map_loader_keys(ml_extra);
        let d2d_configured = loader_source(&mapped) == Some("auto")
            && loader_listen_port(&mapped).is_some_and(|value| !matches!(value, OrderedJson::Null));
        if d2d_configured {
            let mut mapped = mapped;
            match &d2d_source {
                Some(source) => {
                    mapped.insert("SOURCE", source.clone());
                }
                None => {
                    mapped.remove("SOURCE");
                }
            }
            mapped.setdefault(
                "MODEL",
                OrderedJson::String(model_config.model_name.clone()),
            );
            flattened.insert(
                "model_loader_extra_config",
                OrderedJson::String(mapped.dumps()),
            );
            flattened.insert("load_format", OrderedJson::String("netloader".to_string()));
        } else {
            flattened.insert(
                "model_loader_extra_config",
                OrderedJson::String(mapped.dumps()),
            );
        }
    }

    let mut arguments = Vec::new();
    if let Some(entries) = flattened.as_object() {
        for (key, value) in entries {
            let formatted_key = key.replace('_', "-");
            push_argument(&mut arguments, &formatted_key, value);
        }
    }
    Ok(arguments)
}

fn engine_config_value(engine_config: &OrderedJson, key: &str) -> Option<OrderedJson> {
    engine_config.get(key).cloned()
}

fn ordered_float(value: f64) -> OrderedJson {
    serde_json::Number::from_f64(value).map_or(OrderedJson::Null, OrderedJson::Number)
}

fn push_argument(arguments: &mut Vec<String>, key: &str, value: &OrderedJson) {
    match value {
        OrderedJson::Null => {}
        OrderedJson::Bool(true) => arguments.push(format!("--{key}")),
        OrderedJson::Bool(false) => {}
        OrderedJson::Array(values) => {
            if values.is_empty() {
                return;
            }
            arguments.push(format!("--{key}"));
            for item in values {
                arguments.push(item.py_str());
            }
        }
        OrderedJson::Object(_) => {
            arguments.push(format!("--{key}"));
            arguments.push(value.dumps());
        }
        other => {
            arguments.push(format!("--{key}"));
            arguments.push(other.py_str());
        }
    }
}

fn process_kv_transfer_config(
    engine_config: &mut OrderedJson,
    endpoint_config: &EndpointConfig,
    deploy_config: &DeployConfig,
) -> Result<String, NativeEngineError> {
    let Some(mut kv_config) = engine_config.get(KV_TRANSFER_CONFIG).cloned() else {
        return Err(NativeEngineError::new(format!(
            "{KV_TRANSFER_CONFIG} is None in engine_config"
        )));
    };
    if matches!(kv_config, OrderedJson::Null) {
        return Err(NativeEngineError::new(format!(
            "{KV_TRANSFER_CONFIG} is None in engine_config"
        )));
    }
    let connector = kv_config
        .get(KV_CONNECTOR)
        .and_then(OrderedJson::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| NativeEngineError::new("'kv_connector'"))?;
    if connector == MULTI_CONNECTOR {
        process_multi_connector(&mut kv_config, endpoint_config, deploy_config)?;
    } else if connector == UCM_CONNECTOR {
        return Err(NativeEngineError::new(
            "standalone UCMConnector is only supported in the union role or as \
             connectors[1] of a MultiConnector; wrap it in a MultiConnector for \
             prefill/decode roles",
        ));
    } else {
        process_mooncake_connector(&mut kv_config, endpoint_config, deploy_config, true)?;
    }
    Ok(kv_config.dumps())
}

fn set_kv_role(kv_config: &mut OrderedJson, role: PDRole) {
    if role == PDRole::Prefill {
        kv_config.insert(KV_ROLE, OrderedJson::String(KV_PRODUCER.to_string()));
    } else if role == PDRole::Decode {
        kv_config.insert(KV_ROLE, OrderedJson::String(KV_CONSUMER.to_string()));
    }
}

fn process_multi_connector(
    kv_config: &mut OrderedJson,
    endpoint_config: &EndpointConfig,
    deploy_config: &DeployConfig,
) -> Result<(), NativeEngineError> {
    set_kv_role(kv_config, endpoint_config.role);
    kv_config.insert(
        ENGINE_ID,
        OrderedJson::String(endpoint_config.instance_id.to_string()),
    );
    let extra_config = kv_config
        .get_mut(KV_CONNECTOR_EXTRA_CONFIG)
        .ok_or_else(|| {
            NativeEngineError::new("KV connector extra config missing from multi connector")
        })?;
    if extra_config.as_object().is_none() {
        return Err(NativeEngineError::new(
            "KV connector extra config missing from multi connector",
        ));
    }
    let connectors = extra_config
        .get_mut(CONNECTORS)
        .and_then(OrderedJson::as_array_mut)
        .ok_or_else(|| {
            NativeEngineError::new("KV connector extra config missing from multi connector")
        })?;
    if connectors.len() < 2 {
        return Err(NativeEngineError::new(
            "KV connector extra config at least have 2 connectors",
        ));
    }
    let first_is_ucm = connectors[0]
        .get(KV_CONNECTOR)
        .and_then(OrderedJson::as_str)
        == Some(UCM_CONNECTOR);
    if first_is_ucm {
        return Err(NativeEngineError::new(format!(
            "{UCM_CONNECTOR} must be connectors[1] (the store) of a MultiConnector; \
             put the transport connector first"
        )));
    }
    let (transport, rest) = connectors.split_at_mut(1);
    process_mooncake_connector(&mut transport[0], endpoint_config, deploy_config, false)?;
    process_store_connector(&mut rest[0], endpoint_config)
}

fn process_mooncake_connector(
    kv_config: &mut OrderedJson,
    endpoint_config: &EndpointConfig,
    deploy_config: &DeployConfig,
    add_engine_id: bool,
) -> Result<(), NativeEngineError> {
    set_kv_role(kv_config, endpoint_config.role);
    if add_engine_id {
        kv_config.insert(
            ENGINE_ID,
            OrderedJson::String(endpoint_config.instance_id.to_string()),
        );
    }
    if kv_config.get(KV_CONNECTOR_EXTRA_CONFIG).is_none() {
        kv_config.insert(KV_CONNECTOR_EXTRA_CONFIG, OrderedJson::empty_object());
    }
    let extra_config = kv_config
        .get_mut(KV_CONNECTOR_EXTRA_CONFIG)
        .ok_or_else(|| NativeEngineError::new("'kv_connector_extra_config'"))?;
    if extra_config.as_object().is_none() {
        return Err(NativeEngineError::new(
            "'kv_connector_extra_config' is not an object",
        ));
    }
    let prefill = deploy_config.get_parallel_config(PDRole::Prefill);
    let decode = deploy_config.get_parallel_config(PDRole::Decode);
    merge_parallel_sizes(extra_config, "prefill", prefill);
    merge_parallel_sizes(extra_config, "decode", decode);
    Ok(())
}

fn merge_parallel_sizes(
    extra_config: &mut OrderedJson,
    key: &str,
    parallel: &DeployParallelConfig,
) {
    let mut entry = extra_config
        .get(key)
        .filter(|value| value.as_object().is_some())
        .cloned()
        .unwrap_or_else(OrderedJson::empty_object);
    entry.insert(
        DP_SIZE,
        OrderedJson::Number(serde_json::Number::from(parallel.dp_size)),
    );
    entry.insert(
        TP_SIZE,
        OrderedJson::Number(serde_json::Number::from(parallel.tp_size)),
    );
    entry.insert(
        PP_SIZE,
        OrderedJson::Number(serde_json::Number::from(parallel.pp_size)),
    );
    extra_config.insert(key, entry);
}

fn process_store_connector(
    kv_config: &mut OrderedJson,
    endpoint_config: &EndpointConfig,
) -> Result<(), NativeEngineError> {
    let connector = kv_config
        .get(KV_CONNECTOR)
        .and_then(OrderedJson::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| NativeEngineError::new("'kv_connector'"))?;
    if connector == UCM_CONNECTOR {
        kv_config.insert(KV_ROLE, OrderedJson::String(KV_BOTH.to_string()));
        return Ok(());
    }
    set_kv_role(kv_config, endpoint_config.role);
    let extra_config = kv_config
        .get_mut(KV_CONNECTOR_EXTRA_CONFIG)
        .ok_or_else(|| NativeEngineError::new("'kv_connector_extra_config'"))?;
    let instance_id = OrderedJson::String(endpoint_config.instance_id.to_string());
    if connector == MOON_CAKE_STORE_V1 {
        extra_config.insert(MOON_CAKE_RPC_PORT, instance_id);
        return Ok(());
    }
    if connector == ASCEND_STORE_CONNECTOR {
        extra_config.insert(LOOKUP_RPC_PORT, instance_id);
        return Ok(());
    }
    Err(NativeEngineError::new(format!(
        "{connector} is not supported"
    )))
}

fn process_d2d_config(
    engine_config: &OrderedJson,
    endpoint_config: &EndpointConfig,
    deploy_config: &DeployConfig,
) -> Result<Option<OrderedJson>, NativeEngineError> {
    let Some(peer_ips_text) = endpoint_config.d2d_peer_ips.as_deref() else {
        return Ok(None);
    };
    let Some(ml_extra) = engine_config
        .get("model_loader_extra_config")
        .filter(|value| value.as_object().is_some())
    else {
        return Ok(None);
    };
    if loader_source(ml_extra) != Some("auto") {
        return Ok(None);
    }
    let Some(listen_port) = loader_listen_port(ml_extra) else {
        return Ok(None);
    };
    let peer_ips: Vec<&str> = peer_ips_text
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .collect();
    if peer_ips.is_empty() {
        return Ok(None);
    }
    let listen_port = python_int(listen_port)?;
    let parallel = deploy_config.get_parallel_config(endpoint_config.role);
    let local_world_size = parallel.local_world_size.unwrap_or(1);
    let offset = endpoint_config.dp_rank * local_world_size;
    let mut sources = Vec::new();
    for rank in 0..local_world_size {
        let port = listen_port + offset + rank;
        sources.push(OrderedJson::object(vec![
            (
                "device_id".to_string(),
                OrderedJson::Number(serde_json::Number::from(offset + rank)),
            ),
            (
                "sources".to_string(),
                OrderedJson::Array(
                    peer_ips
                        .iter()
                        .map(|ip| OrderedJson::String(format_address(ip, port)))
                        .collect(),
                ),
            ),
        ]));
    }
    Ok(Some(OrderedJson::Array(sources)))
}

fn map_loader_keys(value: &OrderedJson) -> OrderedJson {
    let Some(entries) = value.as_object() else {
        return value.clone();
    };
    let mapped: Vec<(String, OrderedJson)> = entries
        .iter()
        .map(|(key, value)| {
            let mapped_key = match key.as_str() {
                "source" => "SOURCE",
                "listen_port" => "LISTEN_PORT",
                "model" => "MODEL",
                "int8_cache" => "INT8_CACHE",
                "int8_cache_name" => "INT8_CACHE_NAME",
                "output_prefix" => "OUTPUT_PREFIX",
                other => other,
            };
            (mapped_key.to_string(), value.clone())
        })
        .collect();
    OrderedJson::object(mapped)
}

fn loader_source(value: &OrderedJson) -> Option<&str> {
    value
        .get("source")
        .filter(|entry| entry.is_truthy())
        .or_else(|| value.get("SOURCE").filter(|entry| entry.is_truthy()))
        .and_then(OrderedJson::as_str)
}

fn loader_listen_port(value: &OrderedJson) -> Option<&OrderedJson> {
    if value.contains_key("LISTEN_PORT") {
        value.get("LISTEN_PORT")
    } else {
        value.get("listen_port")
    }
}

/// Python `int(value)` for the JSON scalar types accepted by engine configs.
///
/// # Errors
/// Returns an error for `null`, non-numeric strings and out-of-range floats.
pub fn python_int(value: &OrderedJson) -> Result<i64, NativeEngineError> {
    match value {
        OrderedJson::Bool(flag) => Ok(i64::from(*flag)),
        OrderedJson::Number(number) => {
            if let Some(integer) = number.as_i64() {
                return Ok(integer);
            }
            number.as_f64().map(|float| float as i64).ok_or_else(|| {
                NativeEngineError::new(format!("invalid literal for int(): {}", number))
            })
        }
        OrderedJson::String(text) => text.trim().parse::<i64>().map_err(|_| {
            NativeEngineError::new(format!(
                "invalid literal for int() with base 10: '{}'",
                text
            ))
        }),
        other => Err(NativeEngineError::new(format!(
            "int() argument must be a string or a real number, not {}",
            other.py_str()
        ))),
    }
}
