// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Engine-section deploy configuration (`motor/config/endpoint.py`).
//!
//! `DeployConfig::load` selects the engine section for a role, applies the
//! deploy-level TLS injection and resolves model/parallel values through
//! [`ConfigResolver`]. Byte-level wire types live in `motor-types`; this module
//! owns the *configuration* shape and its defaults.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config_utils::{
    update_native_engine_tls_config, ENGINE_CONFIG, ENGINE_TYPE, INFER_TLS_CONFIG, MGMT_TLS_CONFIG,
    MOTOR_COORDINATOR_CONFIG, MOTOR_ENGINE_DECODE_CONFIG, MOTOR_ENGINE_ENCODE_CONFIG,
    MOTOR_ENGINE_PREFILL_CONFIG, MOTOR_ENGINE_UNION_CONFIG, RENDER_CONFIG,
};
use crate::error::{ConfigError, ConfigResult};
use crate::resolver::ConfigResolver;
use crate::tls_config::TlsConfig;

/// Engine-section parallel configuration (`endpoint.ParallelConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeployParallelConfig {
    pub dp_size: i64,
    pub tp_size: i64,
    pub pp_size: i64,
    pub pcp_size: i64,
    pub world_size: Option<i64>,
    pub local_world_size: Option<i64>,
    pub enable_ep: bool,
    pub dp_rpc_port: i64,
    pub cp_kv_cache_interleave_size: i64,
}

impl Default for DeployParallelConfig {
    fn default() -> Self {
        Self {
            dp_size: 1,
            tp_size: 1,
            pp_size: 1,
            pcp_size: 1,
            world_size: None,
            local_world_size: None,
            enable_ep: false,
            dp_rpc_port: 9000,
            cp_kv_cache_interleave_size: 1,
        }
    }
}

impl DeployParallelConfig {
    /// Python `ParallelConfig()` value: the constructor derives both world sizes.
    #[must_use]
    pub fn python_default() -> Self {
        let mut config = Self::default();
        config.resolve_world_sizes();
        config
    }

    /// Apply the Python `__post_init__` world-size derivation.
    pub fn resolve_world_sizes(&mut self) {
        if self.world_size.is_none() {
            self.world_size = Some(self.dp_size * self.pcp_size * self.tp_size * self.pp_size);
        }
        if self.local_world_size.is_none() {
            self.local_world_size = Some(self.pcp_size * self.tp_size * self.pp_size);
        }
    }

    /// Build from a resolver parallel map, accepting only known keys.
    ///
    /// # Errors
    /// Returns a parse error when a known key has the wrong type.
    pub fn from_resolver_map(map: &Map<String, Value>) -> ConfigResult<Self> {
        let mut object = Map::new();
        for key in [
            "dp_size",
            "tp_size",
            "pp_size",
            "pcp_size",
            "world_size",
            "local_world_size",
            "enable_ep",
            "dp_rpc_port",
            "cp_kv_cache_interleave_size",
        ] {
            if let Some(value) = map.get(key) {
                object.insert(key.to_string(), value.clone());
            }
        }
        let mut config: Self = serde_json::from_value(Value::Object(object))
            .map_err(|error| ConfigError::parse(error.to_string()))?;
        config.resolve_world_sizes();
        Ok(config)
    }
}

/// Engine model metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeployModelConfig {
    pub model_name: String,
    pub model_path: String,
    pub npu_mem_utils: f64,
    pub encode_parallel_config: DeployParallelConfig,
    pub prefill_parallel_config: DeployParallelConfig,
    pub decode_parallel_config: DeployParallelConfig,
}

/// Engine config stores dynamic engine-native key/value pairs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineConfig {
    pub configs: Map<String, Value>,
}

impl EngineConfig {
    /// Python `EngineConfig.from_dict` (keys normalized).
    #[must_use]
    pub fn from_json(value: Option<&Value>) -> Self {
        let configs = match value {
            Some(Value::Object(map)) => {
                match crate::resolver::normalize_keys(&Value::Object(map.clone())) {
                    Value::Object(map) => map,
                    _ => Map::new(),
                }
            }
            _ => Map::new(),
        };
        Self { configs }
    }

    /// Look up a normalized key.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.configs.get(key)
    }
}

/// Health-check configuration with Python's positive-value checks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HealthCheckConfig {
    pub health_collector_timeout: i64,
    pub health_collector_timeout_retry_attempts: i64,
    pub startup_timeout: i64,
    pub npu_usage_threshold: i64,
    pub enable_virtual_inference: bool,
    pub max_failure_count: i64,
    pub virtual_inference_timeout: f64,
}

impl Default for HealthCheckConfig {
    fn default() -> Self {
        Self {
            health_collector_timeout: 5,
            health_collector_timeout_retry_attempts: 3,
            startup_timeout: 1800,
            npu_usage_threshold: 3,
            enable_virtual_inference: false,
            max_failure_count: 6,
            virtual_inference_timeout: 5.0,
        }
    }
}

impl HealthCheckConfig {
    /// Collect the Python `__post_init__` errors.
    pub fn validate(&self, errors: &mut Vec<String>) {
        for (name, value) in [
            ("health_collector_timeout", self.health_collector_timeout),
            (
                "health_collector_timeout_retry_attempts",
                self.health_collector_timeout_retry_attempts,
            ),
            ("startup_timeout", self.startup_timeout),
        ] {
            if value < 1 {
                errors.push(format!("{name} must be >= 1, got {value}"));
            }
        }
        if self.virtual_inference_timeout <= 0.0 {
            errors.push(format!(
                "virtual_inference_timeout must be > 0, got {}",
                self.virtual_inference_timeout
            ));
        }
    }
}

/// Engine-section deploy configuration (`endpoint.DeployConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineDeployConfig {
    pub engine_type: String,
    pub model_config: DeployModelConfig,
    pub engine_config: EngineConfig,
    pub mgmt_tls_config: Option<TlsConfig>,
    pub infer_tls_config: Option<TlsConfig>,
    pub dispatch_profile: Option<String>,
    pub health_check_config: HealthCheckConfig,
    pub enable_multi_endpoints: bool,
    pub render_enabled: bool,
}

const DISPATCH_PROFILE_KEY: &str = "dispatch_profile";

fn engine_section_key(role: Option<&str>) -> &'static str {
    match role {
        Some("encode") => MOTOR_ENGINE_ENCODE_CONFIG,
        Some("prefill") => MOTOR_ENGINE_PREFILL_CONFIG,
        Some("decode") => MOTOR_ENGINE_DECODE_CONFIG,
        Some("union") => MOTOR_ENGINE_UNION_CONFIG,
        _ => "",
    }
}

fn has_engine_sections(raw: &Map<String, Value>) -> bool {
    [
        MOTOR_ENGINE_ENCODE_CONFIG,
        MOTOR_ENGINE_PREFILL_CONFIG,
        MOTOR_ENGINE_DECODE_CONFIG,
        MOTOR_ENGINE_UNION_CONFIG,
    ]
    .iter()
    .any(|key| raw.contains_key(*key))
}

fn render_enabled(raw: &Map<String, Value>) -> bool {
    raw.get(MOTOR_COORDINATOR_CONFIG)
        .and_then(Value::as_object)
        .and_then(|config| config.get(RENDER_CONFIG))
        .and_then(Value::as_object)
        .and_then(|render| render.get("enable"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn model_config_from_resolvers(
    union: bool,
    raw: &Map<String, Value>,
    data: &Map<String, Value>,
) -> ConfigResult<DeployModelConfig> {
    let resolver = ConfigResolver::new(&Value::Object(data.clone()), None);
    let encode_section = raw
        .get(MOTOR_ENGINE_ENCODE_CONFIG)
        .and_then(Value::as_object);
    let encode_resolver = encode_section
        .filter(|section| section.get(ENGINE_TYPE).is_some())
        .map(|section| ConfigResolver::new(&Value::Object(section.clone()), None));
    let (prefill_resolver, decode_resolver) = if union {
        (resolver.clone(), resolver.clone())
    } else {
        let prefill = raw
            .get(MOTOR_ENGINE_PREFILL_CONFIG)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let decode = raw
            .get(MOTOR_ENGINE_DECODE_CONFIG)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        (
            ConfigResolver::new(&Value::Object(prefill), None),
            ConfigResolver::new(&Value::Object(decode), None),
        )
    };
    let encode_parallel = match encode_resolver {
        Some(resolver) => DeployParallelConfig::from_resolver_map(&resolver.get_parallel_config())?,
        None => DeployParallelConfig::python_default(),
    };
    Ok(DeployModelConfig {
        model_name: resolver.get_model_name(""),
        model_path: resolver.get_model_path(""),
        npu_mem_utils: resolver.get_npu_mem_utils(0.9),
        encode_parallel_config: encode_parallel,
        prefill_parallel_config: DeployParallelConfig::from_resolver_map(
            &prefill_resolver.get_parallel_config(),
        )?,
        decode_parallel_config: DeployParallelConfig::from_resolver_map(
            &decode_resolver.get_parallel_config(),
        )?,
    })
}

impl EngineDeployConfig {
    /// Python `DeployConfig.load(file, role)` on an already-parsed value.
    ///
    /// # Errors
    /// Returns a parse/validation error for missing required sections.
    pub fn load(raw: &Value, role: Option<&str>) -> ConfigResult<Self> {
        let raw_map = raw.as_object().cloned().unwrap_or_default();
        let render_enabled = render_enabled(&raw_map);
        let (data, model_config) = if has_engine_sections(&raw_map) {
            let mut data = raw_map
                .get(engine_section_key(role))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            update_native_engine_tls_config(&mut data, raw);
            let union = raw_map.contains_key(MOTOR_ENGINE_UNION_CONFIG);
            let model_config = model_config_from_resolvers(union, &raw_map, &data)?;
            (data, model_config)
        } else {
            let data = raw_map.clone();
            let model_config_value = raw_map.get("model_config").cloned().unwrap_or(Value::Null);
            let model_config = model_config_legacy(&model_config_value)?;
            (data, model_config)
        };
        let resolver = ConfigResolver::new(&Value::Object(data.clone()), None);
        let engine_type = data
            .get(ENGINE_TYPE)
            .and_then(Value::as_str)
            .ok_or_else(|| ConfigError::parse("'engine_type'"))?
            .to_string();
        let mgmt_tls_config = data
            .get(MGMT_TLS_CONFIG)
            .filter(|value| !value.is_null())
            .map(TlsConfig::from_json)
            .transpose()
            .map_err(ConfigError::parse)?;
        let infer_tls_config = data
            .get(INFER_TLS_CONFIG)
            .filter(|value| !value.is_null())
            .map(TlsConfig::from_json)
            .transpose()
            .map_err(ConfigError::parse)?;
        let enable_multi_endpoints = data
            .get("enable_multi_endpoints")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| resolver.get_enable_multi_endpoints(true));
        let health_check_config = data
            .get("health_check_config")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let health_check_config: HealthCheckConfig = serde_json::from_value(health_check_config)
            .map_err(|error| ConfigError::parse(error.to_string()))?;
        let mut errors = Vec::new();
        health_check_config.validate(&mut errors);
        if let Some(error) = crate::config_utils::raise_if_config_errors(errors) {
            return Err(error);
        }
        Ok(Self {
            engine_type,
            model_config,
            engine_config: EngineConfig::from_json(data.get(ENGINE_CONFIG)),
            mgmt_tls_config,
            infer_tls_config,
            dispatch_profile: data
                .get(DISPATCH_PROFILE_KEY)
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            health_check_config,
            enable_multi_endpoints,
            render_enabled,
        })
    }
}

fn model_config_legacy(value: &Value) -> ConfigResult<DeployModelConfig> {
    let map = value
        .as_object()
        .ok_or_else(|| ConfigError::parse("model_config must be an object"))?;
    let required_str = |key: &str| -> ConfigResult<String> {
        map.get(key)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| ConfigError::parse(format!("'{key}'")))
    };
    let npu_mem_utils = map
        .get("npu_mem_utils")
        .and_then(Value::as_f64)
        .ok_or_else(|| ConfigError::parse("'npu_mem_utils'"))?;
    let parallel = |key: &str, optional: bool| -> ConfigResult<DeployParallelConfig> {
        match map.get(key) {
            Some(value) => {
                let parsed: DeployParallelConfig = serde_json::from_value(value.clone())
                    .map_err(|error| ConfigError::parse(error.to_string()))?;
                Ok(parsed)
            }
            None if optional => Ok(DeployParallelConfig::default()),
            None => Err(ConfigError::parse(format!("'{key}'"))),
        }
    };
    let mut encode = parallel("encode_parallel_config", true)?;
    encode.resolve_world_sizes();
    let mut prefill = parallel("prefill_parallel_config", false)?;
    prefill.resolve_world_sizes();
    let mut decode = parallel("decode_parallel_config", false)?;
    decode.resolve_world_sizes();
    Ok(DeployModelConfig {
        model_name: required_str("model_name")?,
        model_path: required_str("model_path")?,
        npu_mem_utils,
        encode_parallel_config: encode,
        prefill_parallel_config: prefill,
        decode_parallel_config: decode,
    })
}
