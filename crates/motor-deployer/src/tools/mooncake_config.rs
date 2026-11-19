// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Mooncake store/conductor config (`examples/deployer/startup/roles/kv_store_backends/mooncake/mooncake_config.py`).
//!
//! The ConfigMap-side helper only rewrites the third-party store JSON; the
//! mooncake process itself stays a Python payload (A36). Output is byte-for-byte
//! `json.dump(indent=2, ensure_ascii=False)` with insertion order preserved.

use std::collections::BTreeMap;

use crate::json::JsonValue;

const KV_STORE_CONFIG_KEY: &str = "kv_cache_store_config";
const KV_CONDUCTOR_CONFIG_KEY: &str = "kv_conductor_config";
const MASTER_SERVER_ADDRESS: &str = "master_server_address";
const ENDPOINT_ADDRESS: &str = "endpoint";
const MODEL_NAME: &str = "modelname";
const MASTER_SERVER_PORT_KEY: &str = "port";
const DEFAULT_MASTER_SERVER_PORT: i64 = 50088;
const KVEVENT_INSTANCE: &str = "kvevent_instance";
const MOONCAKE_MASTER: &str = "mooncake_master";

fn read_json(path: &str) -> Result<JsonValue, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    let value = JsonValue::parse(&text).map_err(|error| format!("{path}: {error}"))?;
    if !value.is_object() {
        return Err(format!("Expected JSON object at root, got: {value:?}"));
    }
    Ok(value)
}

fn write_json(path: &str, value: &JsonValue) -> Result<(), String> {
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
    }
    std::fs::write(path, value.to_pretty()).map_err(|error| error.to_string())
}

fn master_service(env: &BTreeMap<String, String>) -> Result<String, String> {
    env.get("KVS_MASTER_SERVICE")
        .filter(|value| !value.is_empty())
        .cloned()
        .ok_or_else(|| {
            "Env KVS_MASTER_SERVICE is required but not set, cannot generate kv_cache_store_config"
                .to_string()
        })
}

fn master_port(kv_cfg: &JsonValue) -> String {
    match kv_cfg.get(MASTER_SERVER_PORT_KEY) {
        Some(JsonValue::Int(value)) => value.to_string(),
        Some(JsonValue::Str(value)) => value.clone(),
        _ => DEFAULT_MASTER_SERVER_PORT.to_string(),
    }
}

/// `resolve_model_name(engine_section, default)`.
#[must_use]
pub fn resolve_model_name(engine_section: &JsonValue, default: &str) -> String {
    let engine_config = engine_section.get("engine_config");
    let engine_type = engine_section
        .get("engine_type")
        .and_then(JsonValue::as_str)
        .unwrap_or("vllm");
    let name = if engine_type == "sglang" {
        engine_config.and_then(|config| config.get("served-model-name"))
    } else {
        if let Some(config) = engine_config {
            if let Some(served) = config.get("served_model_name") {
                return served
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map_or_else(
                        || {
                            config
                                .get("model")
                                .and_then(JsonValue::as_str)
                                .unwrap_or(default)
                                .to_string()
                        },
                        str::to_string,
                    );
            }
        }
        engine_config.and_then(|config| config.get("served_model_name"))
    };
    if let Some(name) = name.and_then(JsonValue::as_str) {
        if !name.is_empty() {
            return name.to_string();
        }
    }
    let model_config = engine_section.get("model_config");
    if engine_type == "vllm" {
        return model_config
            .and_then(|config| config.get("model_name"))
            .and_then(JsonValue::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                engine_config
                    .and_then(|config| config.get("model"))
                    .and_then(JsonValue::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| default.to_string());
    }
    model_config
        .and_then(|config| config.get("model_name"))
        .and_then(JsonValue::as_str)
        .map_or_else(|| default.to_string(), str::to_string)
}

/// Generate `kv_cache_store_config.json`; returns `false` for the reference's
/// benign "skipping" branches.
///
/// # Errors
/// Returns the reference's hard errors (unreadable JSON).
pub fn generate_kv_cache_store_config(
    output_path: &str,
    user_config_path: &str,
    env: &BTreeMap<String, String>,
) -> Result<bool, String> {
    if !std::path::Path::new(user_config_path).exists() {
        eprintln!("user_config.json does not exist: {user_config_path}");
        return Ok(false);
    }
    let user_cfg = read_json(user_config_path)?;
    let Some(kv_cfg) = user_cfg
        .get(KV_STORE_CONFIG_KEY)
        .filter(|value| value.is_object())
    else {
        eprintln!("KV cache pool config not provided, skipping kv_cache_store_config generation");
        return Ok(false);
    };
    let mut out_cfg = kv_cfg.clone();
    if out_cfg.get("metadata_server").is_none() {
        out_cfg.set(
            "metadata_server",
            JsonValue::Str("P2PHANDSHAKE".to_string()),
        );
    }
    if kv_cfg.get("store_mode").and_then(JsonValue::as_str) == Some("standalone") {
        out_cfg.set("global_segment_size", JsonValue::Int(0));
        let buffer = kv_cfg
            .get("local_buffer_size")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| JsonValue::Str("1GB".to_string()));
        out_cfg.set("local_buffer_size", buffer);
    }
    let Ok(master) = master_service(env) else {
        eprintln!(
            "Env KVS_MASTER_SERVICE is required but not set, cannot generate kv_cache_store_config"
        );
        return Ok(false);
    };
    let address = motor_rt::net::format_address(&master, master_port(kv_cfg));
    out_cfg.set(MASTER_SERVER_ADDRESS, JsonValue::Str(address));
    write_json(output_path, &out_cfg)?;
    Ok(true)
}

/// Generate `kv_conductor_config.json`.
///
/// # Errors
/// Returns the reference's hard errors (missing `kvevent_instance.mooncake_master`
/// or `motor_engine_prefill_config`).
pub fn generate_kv_conductor_config(
    output_path: &str,
    user_config_path: &str,
    env: &BTreeMap<String, String>,
) -> Result<bool, String> {
    if !std::path::Path::new(user_config_path).exists() {
        eprintln!("user_config.json does not exist: {user_config_path}");
        return Ok(false);
    }
    let user_cfg = read_json(user_config_path)?;
    let Some(conductor_cfg) = user_cfg
        .get(KV_CONDUCTOR_CONFIG_KEY)
        .filter(|value| value.is_object())
    else {
        eprintln!(
            "KV cache conductor config not provided, skipping kv_conductor_config generation"
        );
        return Ok(false);
    };
    let mut out_cfg = conductor_cfg.clone();
    if out_cfg.get(KVEVENT_INSTANCE).is_none() {
        write_json(output_path, &out_cfg)?;
        return Ok(true);
    }
    let Some(kv_store_cfg) = user_cfg
        .get(KV_STORE_CONFIG_KEY)
        .filter(|value| value.is_object())
    else {
        eprintln!("KV cache pool config not provided, skipping kv_cache_store_config generation");
        return Ok(false);
    };
    let master = match master_service(env) {
        Ok(master) => master,
        Err(message) => {
            eprintln!("{message}");
            return Ok(false);
        }
    };
    let address = motor_rt::net::format_address(&master, master_port(kv_store_cfg));
    let Some(instance) = out_cfg.get_mut(KVEVENT_INSTANCE) else {
        return Ok(false);
    };
    if !instance.is_object() {
        return Err("kvevent_instance must be an object".to_string());
    }
    let Some(master_config) = instance.get_mut(MOONCAKE_MASTER) else {
        return Err("kvevent_instance.mooncake_master is required".to_string());
    };
    if !master_config.is_object() {
        return Err("kvevent_instance.mooncake_master must be an object".to_string());
    }
    master_config.set(ENDPOINT_ADDRESS, JsonValue::Str(format!("tcp://{address}")));
    let engine = user_cfg
        .get("motor_engine_prefill_config")
        .ok_or_else(|| "motor_engine_prefill_config is required".to_string())?;
    let model = resolve_model_name(engine, "Unknown");
    master_config.set(MODEL_NAME, JsonValue::Str(model));
    write_json(output_path, &out_cfg)?;
    Ok(true)
}
