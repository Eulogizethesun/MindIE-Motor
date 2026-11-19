// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of the config half of `examples/deployer/lib/generator/kv_cache_store.py`.
//!
//! `normalize_kv_cache_store_config` fills the deploy-time defaults and records
//! the values the engine/coordinator generators read back from the module
//! globals (`g_kv_cache_store_port`, `g_kv_store_backend`, ...). The YAML
//! generator (`generate_yaml_kv_store`) lands with the remaining templates.

use crate::deploy_utils::{is_truthy, py_repr, python_int, python_str};
use crate::generator::k8s_utils::{self, env_item};
use crate::json::JsonValue;
use crate::manifest::{ManifestError, ManifestState};
use crate::yaml::YamlValue;

pub const KV_CACHE_STORE_CONFIG: &str = "kv_cache_store_config";
pub const KV_STORE_BACKEND: &str = "backend";
pub const KV_CACHE_STORE_PORT: &str = "port";
pub const KV_STORE_EVICTION_HIGH_WATERMARK_RATIO: &str = "eviction_high_watermark_ratio";
pub const KV_STORE_EVICTION_RATIO: &str = "eviction_ratio";
pub const DEFAULT_KV_LEASE_TTL: &str = "default_kv_lease_ttl";
pub const DEFAULT_KV_CACHE_STORE_PORT: i64 = 50088;
pub const DEFAULT_KV_STORE_BACKEND: &str = "memcache";
pub const MMC_STORE_BACKEND: &str = "memcache";
pub const YUANRONG_STORE_BACKEND: &str = "yuanrong";
pub const MMC_CONFIG_STORE_PORT_KEY: &str = "config_store_port";
pub const MMC_METRICS_PORT_KEY: &str = "metrics_port";
pub const DEFAULT_MMC_CONFIG_STORE_PORT: i64 = 50089;
pub const DEFAULT_MMC_METRICS_PORT: i64 = 50090;
pub const MMC_LOCAL_SERVICE_CONFIG_KEY: &str = "local_service_mode";
pub const YUANRONG_ETCD_ADDRESS_KEY: &str = "etcd_address";
pub const ENV_KV_CACHE_STORE_PORT: &str = "KV_CACHE_STORE_PORT";
pub const ENV_KV_STORE_EVICTION_HIGH_WATERMARK_RATIO: &str =
    "KV_STORE_EVICTION_HIGH_WATERMARK_RATIO";
pub const ENV_KV_STORE_EVICTION_RATIO: &str = "KV_STORE_EVICTION_RATIO";
pub const ENV_DEFAULT_KV_LEASE_TTL: &str = "DEFAULT_KV_LEASE_TTL";
pub const ENV_MMC_CONFIG_STORE_URL: &str = "MMC_CONFIG_STORE_URL";
pub const ENV_MMC_METRICS_URL: &str = "MMC_METRICS_URL";

const LAUNCHER_KEYS: &[&str] = &["start_args", "worker_args"];
const RESERVED_ARGS: &[&str] = &[
    "w",
    "worker_address",
    "etcd_address",
    "shared_memory_size_mb",
];

fn config_error(field: &str, suffix: &str) -> ManifestError {
    ManifestError::new(format!("kv_cache_store_config.{field} must be {suffix}"))
}

/// Python `_parse_positive_int`.
fn parse_positive_int(
    value: &JsonValue,
    field_name: &str,
    maximum: Option<i64>,
) -> Result<i64, ManifestError> {
    let suffix = match maximum {
        Some(maximum) => format!("between 1 and {maximum}"),
        None => "a positive integer".to_string(),
    };
    let invalid = || config_error(field_name, &suffix);
    match value {
        JsonValue::Bool(_) => return Err(invalid()),
        JsonValue::Float(number) if !number.is_finite() || number.fract() != 0.0 => {
            return Err(invalid())
        }
        _ => {}
    }
    let parsed = python_int(value).ok_or_else(invalid)?;
    if parsed <= 0 || maximum.map(|maximum| parsed > maximum).unwrap_or(false) {
        return Err(invalid());
    }
    Ok(parsed)
}

fn validate_arg_section(value: &JsonValue, field_name: &str) -> Result<(), ManifestError> {
    let Some(items) = value.as_array() else {
        return Err(ManifestError::new(format!("{field_name} must be an array")));
    };
    for (index, item) in items.iter().enumerate() {
        let Some(entries) = item.as_object().filter(|entries| entries.len() == 1) else {
            return Err(ManifestError::new(format!(
                "{field_name}[{index}] must be an object containing exactly one argument"
            )));
        };
        let (arg_name, arg_value) = &entries[0];
        if arg_name.is_empty()
            || arg_name.starts_with('-')
            || arg_name.chars().any(char::is_whitespace)
        {
            return Err(ManifestError::new(format!(
                "{field_name}[{index}] has invalid argument name {}",
                py_repr(&JsonValue::Str(arg_name.clone()))
            )));
        }
        if RESERVED_ARGS.contains(&arg_name.as_str()) {
            return Err(ManifestError::new(format!(
                "{field_name}[{index}] contains Motor-managed argument {}",
                py_repr(&JsonValue::Str(arg_name.clone()))
            )));
        }
        let scalar_or_null = matches!(
            arg_value,
            JsonValue::Null
                | JsonValue::Bool(_)
                | JsonValue::Int(_)
                | JsonValue::Float(_)
                | JsonValue::Str(_)
        );
        if !scalar_or_null {
            return Err(ManifestError::new(format!(
                "{field_name}[{index}] value must be a scalar or null"
            )));
        }
    }
    Ok(())
}

/// Python `validate_yuanrong_config`: validates and normalizes in place.
pub fn validate_yuanrong_config(kv_config: &mut JsonValue) -> Result<(), ManifestError> {
    let worker_port = kv_config
        .get("worker_port")
        .ok_or_else(|| {
            ManifestError::new(
                "kv_cache_store_config.worker_port is required for the yuanrong backend",
            )
        })?
        .clone();
    let worker_port = parse_positive_int(&worker_port, "worker_port", Some(65535))?;
    kv_config.set("worker_port", JsonValue::Int(worker_port));

    let shared_memory = kv_config
        .get("shared_memory_size_mb")
        .ok_or_else(|| {
            ManifestError::new(
                "kv_cache_store_config.shared_memory_size_mb is required for the yuanrong backend",
            )
        })?
        .clone();
    let shared_memory = parse_positive_int(&shared_memory, "shared_memory_size_mb", None)?;
    kv_config.set("shared_memory_size_mb", JsonValue::Int(shared_memory));

    if kv_config.get("worker_args").is_some() {
        return Err(ManifestError::new(
            "kv_cache_store_config.worker_args is unsupported; use worker_launcher.worker_args",
        ));
    }

    let launcher = kv_config
        .get("worker_launcher")
        .cloned()
        .unwrap_or_else(JsonValue::object);
    if !launcher.is_object() {
        return Err(ManifestError::new(
            "kv_cache_store_config.worker_launcher must be an object",
        ));
    }
    let mut unknown: Vec<String> = launcher
        .keys()
        .into_iter()
        .filter(|key| !LAUNCHER_KEYS.contains(&key.as_str()))
        .collect();
    unknown.sort();
    if !unknown.is_empty() {
        let rendered: Vec<JsonValue> = unknown.into_iter().map(JsonValue::Str).collect();
        return Err(ManifestError::new(format!(
            "kv_cache_store_config.worker_launcher contains unsupported fields: {}",
            py_repr(&JsonValue::Array(rendered))
        )));
    }

    for section in LAUNCHER_KEYS {
        let value = launcher
            .get(section)
            .cloned()
            .unwrap_or_else(|| JsonValue::Array(Vec::new()));
        validate_arg_section(
            &value,
            &format!("kv_cache_store_config.worker_launcher.{section}"),
        )?;
    }
    Ok(())
}

/// Python `normalize_kv_cache_store_config`.
///
/// Inserts the reference defaults into `user_config.kv_cache_store_config` and
/// records the module-global mirror on [`ManifestState`].
pub fn normalize_kv_cache_store_config<'a>(
    user_config: &'a mut JsonValue,
    state: &mut ManifestState,
) -> Result<&'a mut JsonValue, ManifestError> {
    let Some(kv_config) = user_config
        .get_mut(KV_CACHE_STORE_CONFIG)
        .filter(|value| value.is_object())
    else {
        return Err(ManifestError::new(format!(
            "Missing or invalid '{KV_CACHE_STORE_CONFIG}' in user config"
        )));
    };

    if kv_config.get(KV_CACHE_STORE_PORT).is_none() {
        kv_config.set(
            KV_CACHE_STORE_PORT,
            JsonValue::Int(DEFAULT_KV_CACHE_STORE_PORT),
        );
    }
    if kv_config.get(KV_STORE_BACKEND).is_none() {
        kv_config.set(
            KV_STORE_BACKEND,
            JsonValue::Str(DEFAULT_KV_STORE_BACKEND.to_string()),
        );
    }

    state.kv_cache_store_port = kv_config
        .get(KV_CACHE_STORE_PORT)
        .cloned()
        .unwrap_or(JsonValue::Int(DEFAULT_KV_CACHE_STORE_PORT));
    state.kv_store_backend = kv_config
        .get(KV_STORE_BACKEND)
        .map(python_str)
        .unwrap_or_else(|| DEFAULT_KV_STORE_BACKEND.to_string());
    state.mmc_config_store_port = kv_config
        .get(MMC_CONFIG_STORE_PORT_KEY)
        .cloned()
        .unwrap_or(JsonValue::Int(DEFAULT_MMC_CONFIG_STORE_PORT));
    state.mmc_metrics_port = kv_config
        .get(MMC_METRICS_PORT_KEY)
        .cloned()
        .unwrap_or(JsonValue::Int(DEFAULT_MMC_METRICS_PORT));
    state.mmc_local_service_mode = kv_config
        .get(MMC_LOCAL_SERVICE_CONFIG_KEY)
        .map(python_str)
        .unwrap_or_default();
    state.yuanrong_etcd_address = kv_config
        .get(YUANRONG_ETCD_ADDRESS_KEY)
        .map(python_str)
        .unwrap_or_default();

    if state.kv_store_backend == YUANRONG_STORE_BACKEND {
        validate_yuanrong_config(kv_config)?;
    }
    Ok(kv_config)
}

/// Python `gen_kv_store_env`.
pub fn gen_kv_store_env(
    kv_store_config: &JsonValue,
    state: &ManifestState,
) -> Result<Vec<YamlValue>, ManifestError> {
    let service_port = kv_store_config.get(KV_CACHE_STORE_PORT).cloned();
    let backend = kv_store_config
        .get(KV_STORE_BACKEND)
        .map(python_str)
        .unwrap_or_else(|| DEFAULT_KV_STORE_BACKEND.to_string());
    let mut items = vec![
        env_item(
            k8s_utils::ENV_KVS_MASTER_SERVICE,
            state.kv_store_service.clone(),
        ),
        env_item(k8s_utils::ENV_KV_STORE_BACKEND, backend.clone()),
        env_item(
            ENV_KV_CACHE_STORE_PORT,
            service_port
                .as_ref()
                .map(python_str)
                .unwrap_or_else(|| "None".to_string()),
        ),
    ];

    if backend == "mooncake" {
        let mut missing: Vec<JsonValue> = Vec::new();
        for key in [
            KV_STORE_EVICTION_HIGH_WATERMARK_RATIO,
            KV_STORE_EVICTION_RATIO,
        ] {
            if kv_store_config.get(key).is_none() {
                missing.push(JsonValue::Str(key.to_string()));
            }
        }
        if !missing.is_empty() {
            return Err(ManifestError::new(format!(
                "Missing required kv cache pool config: {}. Please configure them in '{KV_CACHE_STORE_CONFIG}'.",
                py_repr(&JsonValue::Array(missing))
            )));
        }
        let ratio = kv_store_config
            .get(KV_STORE_EVICTION_HIGH_WATERMARK_RATIO)
            .map(python_str)
            .unwrap_or_default();
        let eviction = kv_store_config
            .get(KV_STORE_EVICTION_RATIO)
            .map(python_str)
            .unwrap_or_default();
        let lease_ttl = kv_store_config
            .get(DEFAULT_KV_LEASE_TTL)
            .cloned()
            .unwrap_or(JsonValue::Int(11000));
        items.push(env_item(ENV_KV_STORE_EVICTION_HIGH_WATERMARK_RATIO, ratio));
        items.push(env_item(ENV_KV_STORE_EVICTION_RATIO, eviction));
        items.push(env_item(ENV_DEFAULT_KV_LEASE_TTL, python_str(&lease_ttl)));
    } else if backend == MMC_STORE_BACKEND {
        let config_store_port = kv_store_config
            .get(MMC_CONFIG_STORE_PORT_KEY)
            .cloned()
            .unwrap_or(JsonValue::Int(DEFAULT_MMC_CONFIG_STORE_PORT));
        let metrics_port = kv_store_config
            .get(MMC_METRICS_PORT_KEY)
            .cloned()
            .unwrap_or(JsonValue::Int(DEFAULT_MMC_METRICS_PORT));
        items.push(env_item(
            ENV_MMC_CONFIG_STORE_URL,
            format!("tcp://0.0.0.0:{}", python_str(&config_store_port)),
        ));
        items.push(env_item(
            ENV_MMC_METRICS_URL,
            format!("http://0.0.0.0:{}", python_str(&metrics_port)),
        ));
    } else if backend == YUANRONG_STORE_BACKEND {
        if let Some(etcd) = kv_store_config
            .get(YUANRONG_ETCD_ADDRESS_KEY)
            .filter(|value| is_truthy(value))
        {
            items.push(env_item(k8s_utils::ENV_ETCD_ADDRESS, python_str(etcd)));
        }
    }
    Ok(items)
}
