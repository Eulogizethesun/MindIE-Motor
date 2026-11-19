// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Startup environment injection (`examples/deployer/startup/set_env_docker.py`).
//!
//! The ConfigMap shell files expose one `set_*_env()` function each. The
//! Python deployer rewrites those blocks in place before the Pod starts. The
//! port keeps the same block-replacement contract and the same shell escaping
//! so a rendered ConfigMap is byte-identical to the reference.

use std::collections::BTreeMap;
use std::path::Path;

use crate::json::JsonValue;

const MOTOR_COMMON_ENV: &str = "motor_common_env";
const ENGINE_TYPE: &str = "engine_type";
const NORTH_PLATFORM: &str = "north_platform";
const MODEL_NAME: &str = "model_name";
const SERVICE_ID: &str = "service_id";

fn read_json(path: &Path) -> Result<JsonValue, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    JsonValue::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn get_path<'a>(value: &'a JsonValue, path: &str) -> Option<&'a JsonValue> {
    let mut current = value;
    for key in path.split('.') {
        current = current.get(key)?;
    }
    Some(current)
}

fn resolve_model_name(engine_section: &JsonValue) -> String {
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
                                .unwrap_or("Unknown")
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
            .unwrap_or_else(|| "Unknown".to_string());
    }
    model_config
        .and_then(|config| config.get("model_name"))
        .and_then(JsonValue::as_str)
        .map_or_else(|| "Unknown".to_string(), str::to_string)
}

/// `shell_escape(value)` from the Python reference.
#[must_use]
pub fn shell_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

fn python_text(value: &JsonValue) -> String {
    match value {
        JsonValue::Str(text) => text.clone(),
        JsonValue::Bool(true) => "True".to_string(),
        JsonValue::Bool(false) => "False".to_string(),
        JsonValue::Int(number) => number.to_string(),
        JsonValue::Float(number) => number.to_string(),
        JsonValue::Null => "None".to_string(),
        other => other.to_compact(),
    }
}

fn render_export(key: &str, value: &JsonValue) -> String {
    match value {
        JsonValue::Str(text) => format!("    export {key}=\"{}\"\n", shell_escape(text)),
        other => format!("    export {key}={}\n", python_text(other)),
    }
}

fn update_shell_safely(
    script_path: &Path,
    env_config: &JsonValue,
    component_key: &str,
    function_name: &str,
) -> Result<(), String> {
    let mut all: Vec<(String, JsonValue)> = env_config
        .get(MOTOR_COMMON_ENV)
        .and_then(JsonValue::as_object)
        .cloned()
        .unwrap_or_default();
    if !component_key.is_empty() {
        if let Some(items) = env_config.get(component_key).and_then(JsonValue::as_object) {
            for (key, value) in items {
                if let Some(existing) = all.iter_mut().find(|(name, _)| name == key) {
                    existing.1 = value.clone();
                } else {
                    all.push((key.clone(), value.clone()));
                }
            }
        }
    }
    let mut block = vec![format!("function {function_name}() {{\n")];
    block.extend(all.iter().map(|(key, value)| render_export(key, value)));
    block.push("}\n".to_string());

    let text = std::fs::read_to_string(script_path)
        .map_err(|error| format!("{}: {error}", script_path.display()))?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut start = None;
    let mut end = None;
    for (index, line) in lines.iter().enumerate() {
        if line
            .trim_start()
            .starts_with(&format!("function {function_name}()"))
        {
            start = Some(index);
        } else if start.is_some() && line.trim() == "}" {
            end = Some(index);
            break;
        }
    }
    let mut output = String::new();
    match (start, end) {
        (Some(start), Some(end)) => {
            output.push_str(&lines[..start].concat());
            output.push_str(&block.concat());
            output.push_str(&lines[end + 1..].concat());
        }
        _ => {
            output.push_str(&block.concat());
            output.push_str(&text);
        }
    }
    std::fs::write(script_path, output).map_err(|error| error.to_string())
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((if m <= 2 { y + 1 } else { y }), m as u32, d as u32)
}

/// UTC+8 `%Y%m%d%H%M%S` (the reference's `timezone(timedelta(hours=8))`).
#[must_use]
pub fn service_timestamp(epoch_seconds: i64) -> String {
    let shifted = epoch_seconds + 8 * 3600;
    let days = shifted.div_euclid(86_400);
    let seconds = shifted.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}{:02}{:02}{:02}",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

/// Rewrite the ConfigMap shell environment blocks.
///
/// # Errors
/// Propagates unreadable ConfigMap files.
pub fn set_env_docker(configmap_path: &Path) -> Result<(), String> {
    let user_config = read_json(&configmap_path.join("user_config.json"))?;
    let mut env_config = read_json(&configmap_path.join("env.json"))?;
    if !env_config.is_object() {
        return Err("env.json must be a JSON object".to_string());
    }
    let deploy_mode = get_path(&user_config, "motor_deploy_config.deploy_mode")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let prefill = user_config.get("motor_engine_prefill_config");
    let union = user_config.get("motor_engine_union_config");
    let engine_section = prefill
        .filter(|value| value.as_object().is_some_and(|items| !items.is_empty()))
        .or(union)
        .cloned()
        .unwrap_or_else(JsonValue::object);
    let engine_type = engine_section
        .get(ENGINE_TYPE)
        .cloned()
        .unwrap_or_else(|| JsonValue::Str("Unknown".to_string()));
    let model_name = resolve_model_name(&engine_section);
    let north_platform = get_path(&user_config, "north_config.name")
        .cloned()
        .unwrap_or(JsonValue::Null);
    let job_id = get_path(&user_config, "motor_deploy_config.job_id")
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64);
    let service_id = format!("{job_id}_{}", service_timestamp(epoch));

    if env_config.get(MOTOR_COMMON_ENV).is_none() {
        env_config.set(MOTOR_COMMON_ENV, JsonValue::object());
    }
    if let Some(common) = env_config.get_mut(MOTOR_COMMON_ENV) {
        common.set(ENGINE_TYPE, engine_type);
        common.set(MODEL_NAME, JsonValue::Str(model_name));
        common.set(NORTH_PLATFORM, north_platform);
        common.set(SERVICE_ID, JsonValue::Str(service_id));
    }
    update_shell_safely(
        &configmap_path.join("common.sh"),
        &env_config,
        MOTOR_COMMON_ENV,
        "set_common_env",
    )?;
    let union_env_key = "motor_engine_union_env";
    if env_config.get(union_env_key).is_none() {
        let prefill_env = env_config
            .get("motor_engine_prefill_env")
            .cloned()
            .unwrap_or_else(JsonValue::object);
        env_config.set(union_env_key, prefill_env);
    }
    update_shell_safely(
        &configmap_path.join("mf_store.sh"),
        &env_config,
        "motor_mf_store_env",
        "set_mf_store_env",
    )?;
    let assignments: &[(&str, &str, &str)] = if deploy_mode == "single_container" {
        &[
            (
                "all_combine_in_single_container.sh",
                "motor_controller_env",
                "set_controller_env",
            ),
            (
                "all_combine_in_single_container.sh",
                "motor_coordinator_env",
                "set_coordinator_env",
            ),
            (
                "all_combine_in_single_container.sh",
                "motor_engine_encode_env",
                "set_encode_env",
            ),
            (
                "all_combine_in_single_container.sh",
                "motor_engine_prefill_env",
                "set_prefill_env",
            ),
            (
                "all_combine_in_single_container.sh",
                "motor_engine_decode_env",
                "set_decode_env",
            ),
            (
                "all_combine_in_single_container.sh",
                union_env_key,
                "set_union_env",
            ),
            (
                "all_combine_in_single_container.sh",
                "motor_kv_cache_store_env",
                "set_kv_store_env",
            ),
            (
                "all_combine_in_single_container.sh",
                "motor_kv_conductor_env",
                "set_kv_conductor_env",
            ),
        ]
    } else {
        &[
            (
                "controller.sh",
                "motor_controller_env",
                "set_controller_env",
            ),
            (
                "coordinator.sh",
                "motor_coordinator_env",
                "set_coordinator_env",
            ),
            ("engine.sh", "motor_engine_encode_env", "set_encode_env"),
            ("engine.sh", "motor_engine_prefill_env", "set_prefill_env"),
            ("engine.sh", "motor_engine_decode_env", "set_decode_env"),
            ("engine.sh", union_env_key, "set_union_env"),
            (
                "kv_cache_store.sh",
                "motor_kv_cache_store_env",
                "set_kv_store_env",
            ),
            (
                "kv_conductor.sh",
                "motor_kv_conductor_env",
                "set_kv_conductor_env",
            ),
            (
                "coordinator_controller.sh",
                "motor_controller_env",
                "set_controller_env",
            ),
            (
                "coordinator_controller.sh",
                "motor_coordinator_env",
                "set_coordinator_env",
            ),
        ]
    };
    for (file, component, function) in assignments {
        update_shell_safely(&configmap_path.join(file), &env_config, component, function)?;
    }
    Ok(())
}

/// Environment values shared by the p20 gate and tests.
#[must_use]
pub fn default_environment() -> BTreeMap<String, String> {
    BTreeMap::new()
}
