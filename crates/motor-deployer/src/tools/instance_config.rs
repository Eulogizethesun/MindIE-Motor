// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Per-instance Motor configuration (`examples/deployer/startup/instance_config.py`).
//!
//! Colocated CRD P/D pods render an instance-specific copy of the ConfigMap
//! JSON and an `instance-ports.json` marker. The Python contract validates the
//! whole document before writing either file; this port keeps that ordering so
//! a rejected instance never leaves a half-written marker.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::json::JsonValue;

const ROLE_SECTIONS: [(&str, &str); 2] = [
    ("prefill", "motor_engine_prefill_config"),
    ("decode", "motor_engine_decode_config"),
];

fn decimal(
    value: &JsonValue,
    name: &str,
    minimum: i64,
    maximum: Option<i64>,
) -> Result<i64, String> {
    let number = match value {
        JsonValue::Int(number) => *number,
        JsonValue::Str(text) => {
            if text.is_empty() || !text.chars().all(|character| character.is_ascii_digit()) {
                return Err(format!("{name} must be a decimal integer"));
            }
            text.parse::<i64>()
                .map_err(|_| format!("{name} must be a decimal integer"))?
        }
        _ => return Err(format!("{name} must be a decimal integer")),
    };
    if number < minimum || maximum.is_some_and(|limit| number > limit) {
        return Err(format!("{name} is outside the permitted range"));
    }
    Ok(number)
}

fn validate_role_index(role: &str, index: &str) -> Result<i64, String> {
    if !ROLE_SECTIONS.iter().any(|(name, _)| *name == role) {
        return Err("role must be prefill or decode".to_string());
    }
    decimal(&JsonValue::Str(index.to_string()), "index", 0, None)
}

fn stride(environ: &BTreeMap<String, String>, name: &str, default: i64) -> Result<i64, String> {
    let value = environ
        .get(name)
        .map_or_else(|| default.to_string(), Clone::clone);
    decimal(&JsonValue::Str(value), name, 1, Some(65535))
}

fn shifted_port(value: &JsonValue, offset: i64, name: &str) -> Result<JsonValue, String> {
    let original = decimal(value, name, 1, Some(65535))?;
    let result = original + offset;
    if result > 65535 {
        return Err(format!("{name} + instance offset exceeds 65535"));
    }
    Ok(match value {
        JsonValue::Str(_) => JsonValue::Str(result.to_string()),
        _ => JsonValue::Int(result),
    })
}

fn required_dict<'a>(parent: &'a JsonValue, key: &str) -> Result<&'a JsonValue, String> {
    parent
        .get(key)
        .filter(|value| value.is_object())
        .ok_or_else(|| format!("required configuration object is missing: {key}"))
}

fn offset_required_port(parent: &mut JsonValue, key: &str, offset: i64) -> Result<(), String> {
    let Some(value) = parent.get(key).cloned() else {
        return Err(format!("required explicit port is missing: {key}"));
    };
    let shifted = shifted_port(&value, offset, key)?;
    parent.set(key, shifted);
    Ok(())
}

fn offset_kv_ports(node: &mut JsonValue, offset: i64) -> Result<(), String> {
    match node {
        JsonValue::Object(items) => {
            for (key, value) in items.iter_mut() {
                if key == "kv_port" {
                    *value = shifted_port(value, offset, "kv_port")?;
                } else {
                    offset_kv_ports(value, offset)?;
                }
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                offset_kv_ports(item, offset)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn json_bytes(value: &JsonValue) -> String {
    format!("{}\n", value.to_pretty())
}

fn absolute(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(path)
        }
    })
}

fn atomic_update(path: &Path, payload: &[u8]) -> Result<(), String> {
    if fs_read(path).is_ok_and(|existing| existing == payload) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temporary = path.with_extension(format!(
        "{}.{}.tmp",
        path.extension()
            .and_then(|value| value.to_str())
            .unwrap_or("json"),
        std::process::id()
    ));
    std::fs::write(&temporary, payload).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o640));
    }
    std::fs::rename(&temporary, path).map_err(|error| error.to_string())?;
    Ok(())
}

fn fs_read(path: &Path) -> std::io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// Adapt one instance config and write the destination plus its marker.
///
/// # Errors
/// Returns the Python `ValueError`/`TypeError` message.
pub fn adapt_config(
    source: &str,
    dest: &str,
    role: &str,
    index: &str,
    environ: &BTreeMap<String, String>,
) -> Result<JsonValue, String> {
    let index = validate_role_index(role, index)?;
    let source_path = Path::new(source);
    let dest_path = Path::new(dest);
    let marker_path = dest_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("instance-ports.json");
    let source_abs = absolute(source_path);
    if source_abs == absolute(dest_path) || source_abs == absolute(&marker_path) {
        return Err("source must differ from destination and marker".to_string());
    }
    let text = std::fs::read_to_string(source_path).map_err(|error| error.to_string())?;
    let mut config = JsonValue::parse(&text).map_err(|error| error.to_string())?;
    if !config.is_object() {
        return Err("source configuration must be a JSON object".to_string());
    }
    let section_key = ROLE_SECTIONS
        .iter()
        .find(|(name, _)| *name == role)
        .map(|(_, section)| *section)
        .ok_or_else(|| "role must be prefill or decode".to_string())?;
    let section = config
        .get(section_key)
        .cloned()
        .filter(JsonValue::is_object)
        .ok_or_else(|| format!("required configuration object is missing: {section_key}"))?;
    let node_manager = required_dict(&section, "motor_nodemanger_config")?.clone();
    let allocator = required_dict(&node_manager, "port_allocator_config")?.clone();
    if allocator.get("enable").and_then(JsonValue::as_bool) != Some(false) {
        return Err(
            "per-instance explicit ports require port_allocator_config.enable=false".to_string(),
        );
    }
    let mut api = required_dict(&node_manager, "api_config")?.clone();
    let mut endpoints = required_dict(&node_manager, "endpoint_config")?.clone();
    let mut engine = required_dict(&section, "engine_config")?.clone();
    let offset = index * stride(environ, "MOTOR_INSTANCE_PORT_STRIDE", 100)?;
    let kv_offset = index * stride(environ, "MOTOR_INSTANCE_KV_PORT_STRIDE", 100)?;
    offset_required_port(&mut api, "node_manager_port", offset)?;
    offset_required_port(&mut endpoints, "base_port", offset)?;
    offset_required_port(&mut engine, "data_parallel_rpc_port", offset)?;
    if let Some(kv) = engine.get_mut("kv_transfer_config") {
        offset_kv_ports(kv, kv_offset)?;
    }
    let marker = JsonValue::Object(vec![
        ("role".to_string(), JsonValue::Str(role.to_string())),
        ("index".to_string(), JsonValue::Int(index)),
        (
            "effective_config".to_string(),
            JsonValue::Str(absolute(dest_path).to_string_lossy().into_owned()),
        ),
        (
            "ports".to_string(),
            JsonValue::Object(vec![
                (
                    "node_manager_port".to_string(),
                    api.get("node_manager_port")
                        .cloned()
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "base_port".to_string(),
                    endpoints
                        .get("base_port")
                        .cloned()
                        .unwrap_or(JsonValue::Null),
                ),
                (
                    "data_parallel_rpc_port".to_string(),
                    engine
                        .get("data_parallel_rpc_port")
                        .cloned()
                        .unwrap_or(JsonValue::Null),
                ),
            ]),
        ),
    ]);
    // Write the adapted sections back into the document (insertion order kept).
    if let Some(section_mut) = config.get_mut(section_key) {
        if let Some(node_manager_mut) = section_mut.get_mut("motor_nodemanger_config") {
            node_manager_mut.set("api_config", api);
            node_manager_mut.set("endpoint_config", endpoints);
        }
        section_mut.set("engine_config", engine);
    }
    atomic_update(dest_path, json_bytes(&config).as_bytes())?;
    atomic_update(&marker_path, json_bytes(&marker).as_bytes())?;
    Ok(marker)
}

/// Adapt `ASCEND_BASE_PORT` / `HIXL_LISTEN_PORT` for one instance.
///
/// # Errors
/// Returns the Python `ValueError` message.
pub fn adapt_env(
    role: &str,
    index: &str,
    environ: &BTreeMap<String, String>,
) -> Result<Vec<(String, String)>, String> {
    let index = validate_role_index(role, index)?;
    let settings = [
        (
            "ASCEND_BASE_PORT",
            "MOTOR_INSTANCE_ASCEND_PORT_STRIDE",
            4000_i64,
        ),
        (
            "HIXL_LISTEN_PORT",
            "MOTOR_INSTANCE_STORE_PORT_STRIDE",
            200_i64,
        ),
    ];
    let mut result = Vec::new();
    for (variable, stride_variable, default) in settings {
        let Some(value) = environ.get(variable) else {
            return Err(format!(
                "required environment variable is missing: {variable}"
            ));
        };
        let offset = index * stride(environ, stride_variable, default)?;
        let shifted = shifted_port(&JsonValue::Str(value.clone()), offset, variable)?;
        let text = match shifted {
            JsonValue::Str(text) => text,
            JsonValue::Int(number) => number.to_string(),
            _ => unreachable!("shifted_port returns int or str"),
        };
        result.push((variable.to_string(), text));
    }
    Ok(result)
}
