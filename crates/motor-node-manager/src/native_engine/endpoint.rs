// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Role-specific endpoint configuration and deploy-config loading
//! (`motor/config/endpoint.py`: `EndpointConfig`, `DeployConfig`).
//!
//! The backend builds the endpoint config from one [`LaunchContext`], validates
//! it, loads the engine section for the role, applies the single-container port
//! overrides and the Motor-managed overrides, then flattens it into CLI args.

use std::fs;
use std::net::IpAddr;
use std::path::Path;
use std::str::FromStr;

use motor_config::deploy::{
    DeployModelConfig, DeployParallelConfig, EngineDeployConfig, HealthCheckConfig,
};
use motor_config::tls_config::TlsConfig;
use motor_types::PDRole;

use super::models::{LaunchContext, NativeEngineError};
use super::ordered_json::OrderedJson;

/// Maximum accepted `user_config.json` size (`FileValidator` `MAX_SIZE`).
pub const MAX_CONFIG_FILE_SIZE: u64 = 1024 * 1024;

const SUPPORTED_ENGINES: [&str; 2] = ["vllm", "sglang"];
const MULTI_CONNECTOR: &str = "MultiConnector";
const UCM_CONNECTOR: &str = "UCMConnector";
const KV_TRANSFER_CONFIG: &str = "kv_transfer_config";
const KV_CONNECTOR: &str = "kv_connector";
const KV_CONNECTOR_EXTRA_CONFIG: &str = "kv_connector_extra_config";
const CONNECTORS: &str = "connectors";
const LOOKUP_RPC_PORT: &str = "lookup_rpc_port";
const KV_PORT: &str = "kv_port";

const SECTION_KEYS: [&str; 4] = [
    "motor_engine_encode_config",
    "motor_engine_prefill_config",
    "motor_engine_decode_config",
    "motor_engine_union_config",
];

/// Loaded engine-section configuration for one role.
#[derive(Debug, Clone, PartialEq)]
pub struct DeployConfig {
    /// Typed configuration (model/parallel/health/TLS/dispatch).
    pub typed: EngineDeployConfig,
    /// `engine_config` with document key order and Python normalization applied.
    pub engine_config: OrderedJson,
}

impl DeployConfig {
    /// Parallel configuration for a role (`DeployConfig.get_parallel_config`).
    ///
    /// `union` and `prefill` share the prefill section, `decode` uses the decode
    /// section and `encode` uses the encode section.
    #[must_use]
    pub fn get_parallel_config(&self, role: PDRole) -> &DeployParallelConfig {
        match role {
            PDRole::Encode => &self.typed.model_config.encode_parallel_config,
            PDRole::Prefill | PDRole::Union => &self.typed.model_config.prefill_parallel_config,
            PDRole::Decode => &self.typed.model_config.decode_parallel_config,
        }
    }

    /// Model metadata.
    #[must_use]
    pub fn model_config(&self) -> &DeployModelConfig {
        &self.typed.model_config
    }

    /// Health-check configuration.
    #[must_use]
    pub fn health_check_config(&self) -> &HealthCheckConfig {
        &self.typed.health_check_config
    }

    /// Inference TLS configuration associated with the readiness probe.
    #[must_use]
    pub fn infer_tls_config(&self) -> Option<&TlsConfig> {
        self.typed.infer_tls_config.as_ref()
    }
}

/// One role-specific endpoint (`EndpointConfig`).
#[derive(Debug, Clone, PartialEq)]
pub struct EndpointConfig {
    /// Engine type (`vllm` / `sglang`).
    pub engine_type: String,
    /// Business host.
    pub host: String,
    /// P/D role.
    pub role: PDRole,
    /// Single-container KV port.
    pub kv_port: Option<i64>,
    /// Single-container lookup RPC port.
    pub lookup_rpc_port: Option<i64>,
    /// DP master address.
    pub master_dp_ip: Option<String>,
    /// Single-container DP RPC port.
    pub dp_rpc_port: Option<i64>,
    /// Business port.
    pub port: i64,
    /// Instance id.
    pub instance_id: i64,
    /// Data-parallel rank.
    pub dp_rank: i64,
    /// Cross-node rank.
    pub node_rank: i64,
    /// `user_config.json` path.
    pub config_path: String,
    /// Comma-separated D2D peer IPs.
    pub d2d_peer_ips: Option<String>,
    /// Snapshot metadata path.
    pub snapshot_metadata: Option<String>,
    /// Auto checkpoint flag (snapshot mode).
    pub enable_auto_checkpoint: bool,
}

impl EndpointConfig {
    /// Rebuild one role-specific endpoint configuration from a launch context.
    #[must_use]
    pub fn from_context(context: &LaunchContext, engine_type: &str) -> Self {
        Self {
            engine_type: engine_type.to_string(),
            host: context.host.clone(),
            role: context.role,
            kv_port: context.kv_port,
            lookup_rpc_port: context.lookup_rpc_port,
            master_dp_ip: context.master_dp_ip.clone(),
            dp_rpc_port: context.dp_rpc_port,
            port: context.business_port,
            instance_id: context.instance_id,
            dp_rank: context.dp_rank,
            node_rank: context.node_rank,
            config_path: context.config_path.clone(),
            d2d_peer_ips: if context.d2d_peer_ips.is_empty() {
                None
            } else {
                Some(context.d2d_peer_ips.join(","))
            },
            snapshot_metadata: context.snapshot_metadata.clone(),
            enable_auto_checkpoint: context.snapshot_metadata.is_some(),
        }
    }

    /// Python `EndpointConfig.validate`.
    ///
    /// # Errors
    /// Returns the first validation failure, matching Python's fail-loud order.
    pub fn validate(&self) -> Result<(), NativeEngineError> {
        if self.instance_id < 0 {
            return Err(NativeEngineError::new(format!(
                "instance_id {} illegal.",
                self.instance_id
            )));
        }
        validate_ip(&self.host)?;
        if self.port < 1024 || self.port > 65535 {
            return Err(NativeEngineError::new(format!(
                "{} port must be between 1024 and 65535",
                self.port
            )));
        }
        if self.dp_rank < 0 || self.dp_rank > 65535 {
            return Err(NativeEngineError::new(format!(
                "{} is not supported.",
                self.dp_rank
            )));
        }
        validate_file(&self.config_path, "config file")?;
        if let Some(metadata) = &self.snapshot_metadata {
            validate_file(metadata, "snapshot metadata file")?;
        }
        Ok(())
    }

    /// Python `EndpointConfig.load_deploy_config`.
    ///
    /// # Errors
    /// Returns parse/validation failures and the single-container KV override
    /// contract violations.
    pub fn load_deploy_config(&mut self) -> Result<DeployConfig, NativeEngineError> {
        let text = fs::read_to_string(&self.config_path).map_err(|error| {
            NativeEngineError::new(format!("failed to read {}: {error}", self.config_path))
        })?;
        let plain: serde_json::Value = serde_json::from_str(&text)
            .map_err(|error| NativeEngineError::new(error.to_string()))?;
        let ordered: OrderedJson = serde_json::from_str(&text)
            .map_err(|error| NativeEngineError::new(error.to_string()))?;
        let typed = EngineDeployConfig::load(&plain, Some(self.role.as_str()))
            .map_err(|error| NativeEngineError::new(error.to_string()))?;

        let data = select_section(&ordered, self.role);
        let mut engine_config = data
            .get("engine_config")
            .cloned()
            .unwrap_or_else(OrderedJson::empty_object)
            .normalized();

        self.apply_port_overrides(&mut engine_config)?;

        let mut typed = typed;
        if let Some(port) = self.dp_rpc_port {
            match self.role {
                PDRole::Encode => typed.model_config.encode_parallel_config.dp_rpc_port = port,
                PDRole::Prefill | PDRole::Union => {
                    typed.model_config.prefill_parallel_config.dp_rpc_port = port;
                }
                PDRole::Decode => typed.model_config.decode_parallel_config.dp_rpc_port = port,
            }
        }
        self.engine_type = typed.engine_type.clone();
        if !SUPPORTED_ENGINES.contains(&typed.engine_type.as_str()) {
            return Err(NativeEngineError::new(format!(
                "engine type {} is not supported.",
                typed.engine_type
            )));
        }
        Ok(DeployConfig {
            typed,
            engine_config,
        })
    }

    fn apply_port_overrides(
        &self,
        engine_config: &mut OrderedJson,
    ) -> Result<(), NativeEngineError> {
        let Some(kv_config) = engine_config.get(KV_TRANSFER_CONFIG).cloned() else {
            return Ok(());
        };
        if !kv_config.is_truthy() {
            return Ok(());
        }
        let mut kv_config = kv_config;
        let connector = kv_config
            .get(KV_CONNECTOR)
            .and_then(OrderedJson::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| NativeEngineError::new("'kv_connector'"))?;
        if connector == MULTI_CONNECTOR {
            let connectors = kv_config
                .get(KV_CONNECTOR_EXTRA_CONFIG)
                .and_then(|extra| extra.as_object().and_then(|_| extra.get(CONNECTORS)))
                .and_then(OrderedJson::as_array)
                .map(<[OrderedJson]>::to_vec);
            let Some(mut connectors) = connectors else {
                return Err(NativeEngineError::new(format!(
                    "{KV_TRANSFER_CONFIG}.{KV_CONNECTOR_EXTRA_CONFIG}.{CONNECTORS} must be a list \
                     of at least 2 connectors (transport first, store second) when \
                     {KV_CONNECTOR} is {MULTI_CONNECTOR}"
                )));
            };
            if connectors.len() < 2 {
                return Err(NativeEngineError::new(format!(
                    "{KV_TRANSFER_CONFIG}.{KV_CONNECTOR_EXTRA_CONFIG}.{CONNECTORS} must be a list \
                     of at least 2 connectors (transport first, store second) when \
                     {KV_CONNECTOR} is {MULTI_CONNECTOR}"
                )));
            }
            if connectors[0].as_object().is_none() || connectors[1].as_object().is_none() {
                return Err(NativeEngineError::new(format!(
                    "{KV_TRANSFER_CONFIG}.{KV_CONNECTOR_EXTRA_CONFIG}.{CONNECTORS} entries must be \
                     objects (connector configs)"
                )));
            }
            if let Some(port) = self.kv_port {
                connectors[0].insert(KV_PORT, OrderedJson::String(port.to_string()));
            }
            let store = &mut connectors[1];
            let is_ucm =
                store.get(KV_CONNECTOR).and_then(OrderedJson::as_str) == Some(UCM_CONNECTOR);
            if !is_ucm {
                if let Some(port) = self.lookup_rpc_port {
                    let extra = store
                        .get_mut(KV_CONNECTOR_EXTRA_CONFIG)
                        .ok_or_else(|| NativeEngineError::new("'kv_connector_extra_config'"))?;
                    if extra.as_object().is_none() {
                        return Err(NativeEngineError::new(
                            "'kv_connector_extra_config' is not an object",
                        ));
                    }
                    extra.insert(LOOKUP_RPC_PORT, OrderedJson::String(port.to_string()));
                }
            }
            let extra = kv_config
                .get_mut(KV_CONNECTOR_EXTRA_CONFIG)
                .ok_or_else(|| NativeEngineError::new("'kv_connector_extra_config'"))?;
            extra.insert(CONNECTORS, OrderedJson::Array(connectors));
        } else if let Some(port) = self.kv_port {
            kv_config.insert(KV_PORT, OrderedJson::String(port.to_string()));
        }
        engine_config.insert(KV_TRANSFER_CONFIG, kv_config);
        Ok(())
    }
}

fn select_section(ordered: &OrderedJson, role: PDRole) -> OrderedJson {
    if !SECTION_KEYS.iter().any(|key| ordered.contains_key(key)) {
        return ordered.clone();
    }
    let key = match role {
        PDRole::Encode => "motor_engine_encode_config",
        PDRole::Prefill => "motor_engine_prefill_config",
        PDRole::Decode => "motor_engine_decode_config",
        PDRole::Union => "motor_engine_union_config",
    };
    ordered
        .get(key)
        .cloned()
        .unwrap_or_else(OrderedJson::empty_object)
}

fn validate_ip(host: &str) -> Result<(), NativeEngineError> {
    let address = IpAddr::from_str(host)
        .map_err(|error| NativeEngineError::new(format!("{host} parse to ip failed: {error}")))?;
    if address.is_multicast() {
        return Err(NativeEngineError::new(format!("{host} is multicast ip")));
    }
    Ok(())
}

fn validate_file(path: &str, label: &str) -> Result<(), NativeEngineError> {
    let path_ref = Path::new(path);
    let metadata = fs::symlink_metadata(path_ref)
        .map_err(|_| NativeEngineError::new(format!("{label} {path} does not exist")))?;
    if metadata.file_type().is_symlink() {
        return Err(NativeEngineError::new(format!(
            "{path} is not a valid file path."
        )));
    }
    if !metadata.is_file() {
        return Err(NativeEngineError::new(format!(
            "{path} is not a valid file path."
        )));
    }
    if !path_ref.is_absolute() {
        return Err(NativeEngineError::new(format!(
            "{path} is not a valid file path."
        )));
    }
    let size = metadata.len();
    if size == 0 || size > MAX_CONFIG_FILE_SIZE {
        return Err(NativeEngineError::new(format!(
            "{path} is not a valid file path."
        )));
    }
    Ok(())
}

/// RFC 3986 `host:port` (IPv6 literals bracketed), Python `format_address`.
#[must_use]
pub fn format_address(host: &str, port: impl std::fmt::Display) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}
