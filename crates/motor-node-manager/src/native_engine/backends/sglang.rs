// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `sglang.launch_server` launch specification
//! (`native_engine/backends/sglang/{backend,config}.py`).

use motor_types::PDRole;

use super::base;
use super::vllm::python_int;
use super::NativeEngineBackend;
use crate::native_engine::endpoint::{format_address, DeployConfig, EndpointConfig};
use crate::native_engine::models::{LaunchContext, LaunchSpec, NativeEngineError};
use crate::native_engine::ordered_json::OrderedJson;
use crate::supervisor::CommandSpec;

/// Forces SGLang's generative `/health` endpoint on.
pub const SGLANG_HEALTH_ENDPOINT_GENERATION_ENV: &str = "SGLANG_ENABLE_HEALTH_ENDPOINT_GENERATION";
/// ZBAL pipeline-parallel rendezvous URL.
pub const SGLANG_ZBAL_BOOTSTRAP_URL_ENV: &str = "SGLANG_ZBAL_BOOTSTRAP_URL";
/// Default ZBAL bootstrap port.
pub const SGLANG_ZBAL_BOOTSTRAP_PORT: u16 = 24691;

/// Stateless SGLang backend.
#[derive(Debug, Clone, Copy, Default)]
pub struct SglangBackend;

impl NativeEngineBackend for SglangBackend {
    fn engine_type(&self) -> &'static str {
        "sglang"
    }

    fn prepare(&self, context: &LaunchContext) -> Result<LaunchSpec, NativeEngineError> {
        if context.role == PDRole::Encode {
            return Err(NativeEngineError::new(
                "SGLang encode role is not supported",
            ));
        }
        let (endpoint_config, deploy_config) = base::build_endpoint_config(context, "sglang")?;
        let arguments = build_cli_args(&endpoint_config, &deploy_config)?;
        let mut argv = vec![
            "python3".to_string(),
            "-m".to_string(),
            "sglang.launch_server".to_string(),
        ];
        argv.extend(arguments);

        let mut environment = context.environment.clone();
        environment.insert(
            SGLANG_HEALTH_ENDPOINT_GENERATION_ENV.to_string(),
            "true".to_string(),
        );
        if let Some(master_dp_ip) = context.master_dp_ip.as_deref().filter(|ip| !ip.is_empty()) {
            environment.insert(
                SGLANG_ZBAL_BOOTSTRAP_URL_ENV.to_string(),
                format!("tcp://{master_dp_ip}:{SGLANG_ZBAL_BOOTSTRAP_PORT}"),
            );
        }

        let probe = base::probe_spec(&endpoint_config, &deploy_config, context.headless);
        Ok(LaunchSpec {
            command: CommandSpec {
                argv,
                env: environment,
                cwd: None,
            },
            probe,
            deploy_config: Some(deploy_config),
        })
    }
}

fn build_cli_args(
    endpoint_config: &EndpointConfig,
    deploy_config: &DeployConfig,
) -> Result<Vec<String>, NativeEngineError> {
    let role = endpoint_config.role;
    let mut flattened = if deploy_config.engine_config.as_object().is_some() {
        deploy_config.engine_config.clone()
    } else {
        OrderedJson::empty_object()
    };

    // Coordinator metrics aggregation and Kubernetes drain depend on this endpoint.
    flattened.insert("enable-metrics", OrderedJson::Bool(true));
    flattened.insert("host", OrderedJson::String(endpoint_config.host.clone()));
    flattened.insert(
        "port",
        OrderedJson::Number(serde_json::Number::from(endpoint_config.port)),
    );

    let raw_nnodes = flattened
        .get("nnodes")
        .cloned()
        .unwrap_or_else(|| OrderedJson::Number(serde_json::Number::from(1)));
    let nnodes = python_int(&raw_nnodes).map_err(|_| {
        NativeEngineError::new(format!(
            "nnodes must be an integer, got {}",
            raw_nnodes.py_str()
        ))
    })?;
    if nnodes < 1 {
        return Err(NativeEngineError::new(format!(
            "nnodes must be greater than 0, got {nnodes}"
        )));
    }
    if flattened.contains_key("nnodes") {
        flattened.insert(
            "nnodes",
            OrderedJson::Number(serde_json::Number::from(nnodes)),
        );
    }

    if nnodes > 1 {
        let Some(master_dp_ip) = endpoint_config.master_dp_ip.as_deref() else {
            return Err(NativeEngineError::new(
                "master_dp_ip is required when nnodes > 1",
            ));
        };
        if master_dp_ip.is_empty() {
            return Err(NativeEngineError::new(
                "master_dp_ip is required when nnodes > 1",
            ));
        }
        let parallel = deploy_config.get_parallel_config(role);
        flattened.insert(
            "dist-init-addr",
            OrderedJson::String(format_address(master_dp_ip, parallel.dp_rpc_port)),
        );
        flattened.insert(
            "node-rank",
            OrderedJson::Number(serde_json::Number::from(endpoint_config.node_rank)),
        );
    }

    let disaggregation_mode = match role {
        PDRole::Prefill => OrderedJson::String("prefill".to_string()),
        PDRole::Decode => OrderedJson::String("decode".to_string()),
        // Python writes the literal string "null" for hybrid/union roles.
        PDRole::Union | PDRole::Encode => OrderedJson::String("null".to_string()),
    };
    flattened.insert("disaggregation-mode", disaggregation_mode);

    let mut arguments = Vec::new();
    if let Some(entries) = flattened.as_object() {
        for (key, value) in entries {
            if key == "engine_type" || key == "kv_transfer_config" {
                continue;
            }
            let formatted_key = key.replace('_', "-");
            push_argument(&mut arguments, &formatted_key, value);
        }
    }
    Ok(arguments)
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
