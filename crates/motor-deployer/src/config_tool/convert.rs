// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Conversion pipeline of `vllm_to_motor.py`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::json::JsonValue;

use super::shell;
use super::{
    default_deploy_config, default_env_common, default_hybrid_deploy_config,
    default_profiler_config, format_engine_role_config, format_role_env, format_user_config,
    reorder_dict, AUTO_DECODE_SCRIPT, AUTO_HYBRID_SCRIPT, AUTO_PREFILL_SCRIPT, DEFAULT_DP_RPC_PORT,
    DEFAULT_MASTER_PORT, ENV_CONFIG_KEY_ORDER, HYBRID_ENV_CONFIG_KEY_ORDER,
    MANUAL_FILL_DEPLOY_POD_FIELD, MANUAL_FILL_PARALLEL_FIELD, MANUAL_FILL_WEIGHT_MOUNT_PATH,
    UNDERSCORE_KEYS,
};

pub type Variables = BTreeMap<String, String>;

fn str_value(text: &str) -> JsonValue {
    JsonValue::Str(text.to_string())
}

/// Python `str()` for the small set of JSON scalar shapes the tool sees.
fn python_str(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "None".to_string(),
        JsonValue::Bool(true) => "True".to_string(),
        JsonValue::Bool(false) => "False".to_string(),
        JsonValue::Int(number) => number.to_string(),
        JsonValue::Float(number) => format!("{}", number),
        JsonValue::Str(text) => text.clone(),
        other => other.to_pretty(),
    }
}

fn python_int(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Bool(_) | JsonValue::Null => None,
        JsonValue::Int(number) => Some(*number),
        JsonValue::Float(number) if number.is_finite() => Some(*number as i64),
        JsonValue::Str(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn as_optional_int(value: &JsonValue) -> Option<i64> {
    python_int(value)
}

fn as_positive_int(value: &JsonValue, field: &str) -> Result<i64, String> {
    let parsed = match value {
        JsonValue::Bool(_) | JsonValue::Null => {
            return Err(format!("脚本中缺少有效的 {}。", field))
        }
        _ => python_int(value),
    };
    let parsed = match parsed {
        Some(number) => number,
        None => {
            return Err(format!(
                "脚本中 {} 无法解析为整数: {:?}",
                field,
                value.to_pretty()
            ))
        }
    };
    if parsed <= 0 {
        return Err(format!(
            "脚本中 {} 必须为正整数，当前为 {}。",
            field, parsed
        ));
    }
    Ok(parsed)
}

fn get_kv_config(cli_args: &JsonValue) -> Result<Option<JsonValue>, String> {
    for key in ["kv-transfer-config", "kv_transfer_config"] {
        let Some(raw) = cli_args.get(key) else {
            continue;
        };
        match raw {
            JsonValue::Str(text) => {
                return JsonValue::parse(text)
                    .map(Some)
                    .map_err(|error| error.to_string())
            }
            JsonValue::Object(_) => return Ok(Some(raw.clone())),
            _ => continue,
        }
    }
    Ok(None)
}

const PARALLEL_CLI_FLAGS: &[(&str, &[&str])] = &[
    ("dp", &["data-parallel-size", "data_parallel_size"]),
    ("tp", &["tensor-parallel-size", "tensor_parallel_size"]),
    ("pp", &["pipeline-parallel-size", "pipeline_parallel_size"]),
];

fn cli_parallel_value(cli_args: &JsonValue, axis: &str) -> Option<i64> {
    let flags = PARALLEL_CLI_FLAGS
        .iter()
        .find(|(name, _)| *name == axis)
        .map(|(_, flags)| *flags)
        .unwrap_or(&[]);
    for key in flags {
        if let Some(value) = cli_args.get(key) {
            if let Some(number) = as_optional_int(value) {
                if number > 0 {
                    return Some(number);
                }
            }
        }
    }
    None
}

fn find_kv_role_extras(node: &JsonValue) -> (JsonValue, JsonValue) {
    if let Some(items) = node.as_object() {
        let prefill = node.get("prefill");
        let decode = node.get("decode");
        if prefill.map(|item| item.is_object()).unwrap_or(false)
            || decode.map(|item| item.is_object()).unwrap_or(false)
        {
            let prefill = prefill
                .filter(|item| item.is_object())
                .cloned()
                .unwrap_or_else(JsonValue::object);
            let decode = decode
                .filter(|item| item.is_object())
                .cloned()
                .unwrap_or_else(JsonValue::object);
            return (prefill, decode);
        }
        for (_, value) in items {
            let found = find_kv_role_extras(value);
            if !(found
                .0
                .as_object()
                .map(|items| items.is_empty())
                .unwrap_or(false)
                && found
                    .1
                    .as_object()
                    .map(|items| items.is_empty())
                    .unwrap_or(false))
            {
                return found;
            }
        }
    } else if let Some(items) = node.as_array() {
        for item in items {
            let found = find_kv_role_extras(item);
            if !(found
                .0
                .as_object()
                .map(|items| items.is_empty())
                .unwrap_or(false)
                && found
                    .1
                    .as_object()
                    .map(|items| items.is_empty())
                    .unwrap_or(false))
            {
                return found;
            }
        }
    }
    (JsonValue::object(), JsonValue::object())
}

fn resolve_role_parallel(
    cli_args: &JsonValue,
    kv_role_extra: &JsonValue,
) -> BTreeMap<String, Option<i64>> {
    let mut resolved = BTreeMap::new();
    for (axis, kv_key) in [("dp", "dp_size"), ("tp", "tp_size"), ("pp", "pp_size")] {
        let mut value = cli_parallel_value(cli_args, axis);
        if value.is_none() {
            value = kv_role_extra.get(kv_key).and_then(as_optional_int);
        }
        resolved.insert(axis.to_string(), value);
    }
    resolved
}

pub fn extract_hybrid_parallel_from_cli_args(cli_args: &JsonValue) -> Result<(i64, i64), String> {
    let dp_raw = cli_args
        .get("data-parallel-size")
        .or_else(|| cli_args.get("data_parallel_size"));
    let tp_raw = cli_args
        .get("tensor-parallel-size")
        .or_else(|| cli_args.get("tensor_parallel_size"));
    let dp = match dp_raw {
        None => 1,
        Some(value) => as_positive_int(value, "--data-parallel-size")?,
    };
    let tp = match tp_raw {
        None => 1,
        Some(value) => as_positive_int(value, "--tensor-parallel-size")?,
    };
    Ok((dp, tp))
}

fn cli_pipeline_parallel(cli_args: &JsonValue) -> i64 {
    cli_parallel_value(cli_args, "pp").unwrap_or(1)
}

fn hardware_preset(hardware_type: &str) -> (JsonValue, i64) {
    let normalized =
        normalize_hardware_type(hardware_type).expect("hardware type validated earlier");
    let mut preset = JsonValue::object();
    match normalized.as_str() {
        "800I_A2" => {
            preset.set("hardware_type", str_value("800I_A2"));
            preset.set("cards_per_node", JsonValue::Int(8));
            preset.set(
                "image_name",
                str_value("<请手动填写镜像名称，例如：mindie-motor-vllm:dev-26.1.0.B081-800I-A3-py311-Ubuntu24.04-lts-aarch64>"),
            );
            preset.set("weight_mount_path", str_value("/data01/models/"));
            preset.set("job_id", str_value("mindie-motor"));
        }
        "800I_A3" => {
            preset.set("hardware_type", str_value("800I_A3"));
            preset.set("cards_per_node", JsonValue::Int(16));
            preset.set(
                "image_name",
                str_value("<请手动填写镜像名称，例如：mindie-motor-vllm:dev-26.1.0.B081-800I-A3-py311-Ubuntu24.04-lts-aarch64>"),
            );
            preset.set("weight_mount_path", str_value("/mnt/weight/"));
            preset.set("job_id", str_value("mindie-motor"));
        }
        _ => {
            preset.set("hardware_type", str_value("Ascend950"));
            preset.set("cards_per_node", JsonValue::Int(8));
            preset.set("image_name", str_value("<请手动填写镜像名称>"));
            preset.set("weight_mount_path", str_value("/mnt/weight/"));
            preset.set("job_id", str_value("mindie-motor"));
        }
    }
    let cards = preset
        .remove("cards_per_node")
        .and_then(|value| value.as_i64())
        .unwrap_or(8);
    (preset, cards)
}

pub fn cards_per_node(hardware_type: &str) -> i64 {
    hardware_preset(hardware_type).1
}

pub fn normalize_hardware_type(value: &str) -> Result<String, String> {
    let text = value.trim().to_uppercase().replace('-', "_");
    let normalized = match text.as_str() {
        "A2" | "800I_A2" | "910B" => "800I_A2",
        "A3" | "800I_A3" => "800I_A3",
        "A5" | "ASCEND950" | "850_ATLAS_8P_8" => "A5",
        _ => {
            return Err(format!(
                "unsupported hardware type: {:?}, use A2, A3 or A5",
                value
            ));
        }
    };
    Ok(normalized.to_string())
}

pub fn apply_engine_parallel(
    engine_config: &mut JsonValue,
    role: &str,
    parallel: &BTreeMap<String, i64>,
) {
    match role {
        "prefill" => {
            engine_config.set("data_parallel_size", JsonValue::Int(parallel["prefill_dp"]));
            engine_config.set(
                "tensor_parallel_size",
                JsonValue::Int(parallel["prefill_tp"]),
            );
        }
        "decode" => {
            engine_config.set("data_parallel_size", JsonValue::Int(parallel["decode_dp"]));
            engine_config.set(
                "tensor_parallel_size",
                JsonValue::Int(parallel["decode_tp"]),
            );
        }
        _ => panic!("unsupported engine role: {}", role),
    }
    engine_config.set(
        "data_parallel_rpc_port",
        JsonValue::Int(DEFAULT_DP_RPC_PORT),
    );
    let pp = parallel.get(&format!("{}_pp", role)).copied().unwrap_or(1);
    engine_config.set("pipeline_parallel_size", JsonValue::Int(pp));
}

fn infer_role_from_cli_args(cli_args: &JsonValue) -> String {
    match get_kv_config(cli_args) {
        Ok(Some(kv)) => match kv.get("kv_role").and_then(|item| item.as_str()) {
            Some(role) if role.to_lowercase() == "kv_producer" => "prefill".to_string(),
            Some(role) if role.to_lowercase() == "kv_consumer" => "decode".to_string(),
            _ => "prefill".to_string(),
        },
        _ => "prefill".to_string(),
    }
}

/// Pack a dp×tp×pp world onto nodes: `(pods, npu_per_pod, nnodes_per_dp_group)`.
pub fn infer_pod_layout(
    dp: i64,
    tp: i64,
    cards: i64,
    role: &str,
    pp: i64,
) -> Result<(i64, i64, i64), String> {
    if tp > cards {
        return Err(format!("{}: tp={} 超过单节点上限 {} 卡。", role, tp, cards));
    }
    let per_dp = tp * pp;
    if per_dp > cards && per_dp % cards != 0 {
        return Err(format!(
            "{}: tp*pp={} 无法按每节点 {} 卡整除切分 Pod。",
            role, per_dp, cards
        ));
    }
    let nnodes = if per_dp > cards { per_dp / cards } else { 1 };
    let world = dp * per_dp;
    if world <= cards {
        return Ok((1, world, nnodes));
    }
    if world % cards != 0 {
        return Err(format!(
            "{}: world_size={} 无法按每节点 {} 卡整除切分 Pod。",
            role, world, cards
        ));
    }
    Ok((world / cards, cards, nnodes))
}

pub fn infer_motor_deploy_config(
    parallel: &BTreeMap<String, i64>,
    hardware_type: &str,
    overrides: Option<&JsonValue>,
) -> Result<(JsonValue, BTreeMap<String, i64>), String> {
    let (preset, cards) = hardware_preset(hardware_type);
    let prefill_pp = parallel.get("prefill_pp").copied().unwrap_or(1);
    let decode_pp = parallel.get("decode_pp").copied().unwrap_or(1);
    let (p_pods, p_npu, p_nnodes) = infer_pod_layout(
        parallel["prefill_dp"],
        parallel["prefill_tp"],
        cards,
        "prefill",
        prefill_pp,
    )?;
    let (d_pods, d_npu, d_nnodes) = infer_pod_layout(
        parallel["decode_dp"],
        parallel["decode_tp"],
        cards,
        "decode",
        decode_pp,
    )?;

    let mut deploy = JsonValue::object();
    deploy.set("p_instances_num", JsonValue::Int(1));
    deploy.set("d_instances_num", JsonValue::Int(1));
    deploy.set("single_p_instance_pod_num", JsonValue::Int(p_pods));
    deploy.set("single_d_instance_pod_num", JsonValue::Int(d_pods));
    deploy.set("p_pod_npu_num", JsonValue::Int(p_npu));
    deploy.set("d_pod_npu_num", JsonValue::Int(d_npu));
    merge_into(&mut deploy, &preset);
    if let Some(overrides) = overrides {
        merge_into(&mut deploy, overrides);
    }
    let mut nnodes = BTreeMap::new();
    nnodes.insert("prefill".to_string(), p_nnodes);
    nnodes.insert("decode".to_string(), d_nnodes);
    Ok((deploy, nnodes))
}

pub fn infer_hybrid_motor_deploy_config(
    dp: i64,
    tp: i64,
    hardware_type: &str,
    pp: i64,
    overrides: Option<&JsonValue>,
) -> Result<(JsonValue, i64), String> {
    let (preset, cards) = hardware_preset(hardware_type);
    let (pods, npu, nnodes) = infer_pod_layout(dp, tp, cards, "hybrid", pp)?;
    let mut deploy = JsonValue::object();
    deploy.set("deploy_mode", str_value("infer_service_set"));
    deploy.set("hybrid_instances_num", JsonValue::Int(1));
    deploy.set("single_hybrid_instance_pod_num", JsonValue::Int(pods));
    deploy.set("hybrid_pod_npu_num", JsonValue::Int(npu));
    merge_into(&mut deploy, &preset);
    if let Some(overrides) = overrides {
        merge_into(&mut deploy, overrides);
    }
    Ok((deploy, nnodes))
}

fn merge_into(target: &mut JsonValue, source: &JsonValue) {
    if let Some(items) = source.as_object() {
        for (key, value) in items {
            target.set(key, value.clone());
        }
    }
}

pub fn apply_cross_node_engine_config(
    engine_config: &mut JsonValue,
    dp: i64,
    nnodes: i64,
    role: &str,
) -> Result<(), String> {
    if nnodes > 1 && dp > 1 {
        return Err(format!(
            "{}: dp>1 with nnodes>1 is unsupported (dp={}, nnodes={}); Controller assigns a single \
             master_dp_ip for the whole instance. Use dp=1 for cross-node PP, or wait for per-DP-group \
             rendezvous support.",
            role, dp, nnodes
        ));
    }
    if nnodes > 1 {
        if engine_config.get("nnodes").is_none() {
            engine_config.set("nnodes", JsonValue::Int(nnodes));
        }
        if engine_config.get("master-port").is_none() {
            engine_config.set("master-port", JsonValue::Int(DEFAULT_MASTER_PORT));
        }
    }
    Ok(())
}

fn strip_parallel_from_tree(node: &JsonValue) -> JsonValue {
    if let Some(items) = node.as_array() {
        return JsonValue::Array(items.iter().map(strip_parallel_from_tree).collect());
    }
    let Some(items) = node.as_object() else {
        return node.clone();
    };
    let mut stripped = JsonValue::object();
    for (key, value) in items {
        if key == "prefill" || key == "decode" {
            let Some(role) = value.as_object() else {
                continue;
            };
            let mut extra = JsonValue::object();
            for (field, field_value) in role {
                if !matches!(field.as_str(), "dp_size" | "tp_size" | "pp_size") {
                    extra.set(field, field_value.clone());
                }
            }
            if !extra
                .as_object()
                .map(|items| items.is_empty())
                .unwrap_or(true)
            {
                stripped.set(key, extra);
            }
            continue;
        }
        stripped.set(key, strip_parallel_from_tree(value));
    }
    stripped
}

fn strip_parallel_from_kv_extra_config(extra: &JsonValue) -> JsonValue {
    let stripped = strip_parallel_from_tree(extra);
    if stripped.is_object() {
        stripped
    } else {
        JsonValue::object()
    }
}

fn convert_kv_transfer_config(raw: &JsonValue) -> Result<JsonValue, String> {
    let kv_config = match raw {
        JsonValue::Str(text) => JsonValue::parse(text).map_err(|error| error.to_string())?,
        JsonValue::Object(_) => raw.clone(),
        _ => return Err("kv_transfer_config must be a JSON object".to_string()),
    };
    let mut motor_kv = JsonValue::object();
    motor_kv.set(
        "kv_connector",
        kv_config
            .get("kv_connector")
            .cloned()
            .unwrap_or(JsonValue::Null),
    );
    motor_kv.set(
        "kv_role",
        kv_config.get("kv_role").cloned().unwrap_or(JsonValue::Null),
    );
    let engine_id = kv_config
        .get("engine_id")
        .cloned()
        .unwrap_or_else(|| str_value("0"));
    motor_kv.set("engine_id", str_value(&python_str(&engine_id)));
    if let Some(port) = kv_config.get("kv_port") {
        if !port.is_null() && !matches!(port, JsonValue::Str(text) if text.is_empty()) {
            motor_kv.set("kv_port", str_value(&python_str(port)));
        }
    }
    if let Some(items) = kv_config.as_object() {
        for (key, value) in items {
            if matches!(
                key.as_str(),
                "kv_connector" | "kv_role" | "kv_port" | "engine_id"
            ) {
                continue;
            }
            if key == "kv_connector_extra_config" {
                let extra = strip_parallel_from_kv_extra_config(value);
                if !extra
                    .as_object()
                    .map(|items| items.is_empty())
                    .unwrap_or(true)
                {
                    motor_kv.set(key, extra);
                }
                continue;
            }
            motor_kv.set(key, value.clone());
        }
    }
    if let Some(items) = motor_kv.as_object() {
        let filtered = items
            .iter()
            .filter(|(_, value)| !value.is_null())
            .cloned()
            .collect::<Vec<_>>();
        return Ok(JsonValue::Object(filtered));
    }
    Ok(motor_kv)
}

fn motor_config_key(cli_key: &str) -> String {
    let underscored = cli_key.replace('-', "_");
    if UNDERSCORE_KEYS.iter().any(|item| *item == underscored) {
        underscored
    } else {
        cli_key.to_string()
    }
}

fn normalize_json_config_fields(engine_config: &mut JsonValue) {
    let keys = engine_config.keys();
    for key in keys {
        let Some(value) = engine_config.get(&key).cloned() else {
            continue;
        };
        if !matches!(value, JsonValue::Str(_)) {
            continue;
        }
        if !(key.ends_with("-config") || key.ends_with("_config")) {
            continue;
        }
        if let JsonValue::Str(text) = &value {
            if let Some(parsed) = shell::try_parse_json_text(text) {
                engine_config.set(&key, parsed);
            }
        }
    }
}

#[derive(Default)]
pub struct EngineConfigOptions<'a> {
    pub weight_mount_path: Option<&'a str>,
    pub overrides: Option<JsonValue>,
    pub add_profiler_config: bool,
    pub strip_kv_extra_config: bool,
    pub role: Option<&'a str>,
    pub parallel: Option<BTreeMap<String, i64>>,
    pub infer_parallel: bool,
    pub include_parallel_cli: bool,
    pub skip_kv_transfer: bool,
}

impl<'a> EngineConfigOptions<'a> {
    pub fn new() -> Self {
        EngineConfigOptions {
            weight_mount_path: None,
            overrides: None,
            add_profiler_config: true,
            strip_kv_extra_config: true,
            role: None,
            parallel: None,
            infer_parallel: true,
            include_parallel_cli: false,
            skip_kv_transfer: false,
        }
    }
}

pub fn cli_args_to_engine_config(
    cli_args: &JsonValue,
    options: &EngineConfigOptions<'_>,
) -> Result<JsonValue, String> {
    let mut engine_config = JsonValue::object();
    if let Some(items) = cli_args.as_object() {
        for (cli_key, value) in items {
            if shell::is_skip_key(cli_key, options.include_parallel_cli) {
                continue;
            }
            let config_key = motor_config_key(cli_key);
            if config_key == "kv_transfer_config" {
                if options.skip_kv_transfer {
                    continue;
                }
                if options.strip_kv_extra_config {
                    let mut converted = convert_kv_transfer_config(value)?;
                    match options.role {
                        Some("prefill") => converted.set("kv_role", str_value("kv_producer")),
                        Some("decode") => converted.set("kv_role", str_value("kv_consumer")),
                        _ => {}
                    }
                    engine_config.set(&config_key, converted);
                }
                continue;
            }
            engine_config.set(&config_key, value.clone());
        }
    }

    normalize_json_config_fields(&mut engine_config);

    if let Some(weight_mount_path) = options.weight_mount_path {
        engine_config.set("model", str_value(weight_mount_path));
    } else if let Some(model) = engine_config.get("model").cloned() {
        engine_config.set("model", str_value(&python_str(&model)));
    }

    let engine_role = options
        .role
        .map(|role| role.to_string())
        .unwrap_or_else(|| infer_role_from_cli_args(cli_args));

    let mut parallel = options.parallel.clone();
    if parallel.is_none() && options.infer_parallel {
        let kv_config = get_kv_config(cli_args)?.unwrap_or_else(JsonValue::object);
        let (prefill_extra, decode_extra) = find_kv_role_extras(&kv_config);
        let role_extra = if engine_role == "prefill" {
            prefill_extra
        } else {
            decode_extra
        };
        let resolved = resolve_role_parallel(cli_args, &role_extra);
        if let (Some(dp), Some(tp)) = (resolved["dp"], resolved["tp"]) {
            let mut map = BTreeMap::new();
            map.insert(format!("{}_dp", engine_role), dp);
            map.insert(format!("{}_tp", engine_role), tp);
            map.insert(format!("{}_pp", engine_role), resolved["pp"].unwrap_or(1));
            parallel = Some(map);
        }
    }

    if let Some(parallel) = parallel.as_ref() {
        apply_engine_parallel(&mut engine_config, &engine_role, parallel);
    }

    if options.add_profiler_config && engine_config.get("profiler-config").is_none() {
        engine_config.set("profiler-config", default_profiler_config());
    }
    if let Some(overrides) = options.overrides.as_ref() {
        merge_into(&mut engine_config, overrides);
    }
    Ok(engine_config)
}

pub fn parse_vllm_serve_command(text: &str, variables: &Variables) -> Result<JsonValue, String> {
    let tokens = shell::script_to_cli_tokens(text, variables)?;
    if tokens.is_empty() {
        return Err("empty vLLM command".to_string());
    }
    Ok(shell::cli_to_config(&tokens))
}

pub fn build_engine_role_config(engine_config: &JsonValue, minimal: bool) -> JsonValue {
    let mut role_config = JsonValue::object();
    role_config.set("engine_type", str_value("vllm"));
    role_config.set("engine_config", engine_config.clone());
    if !minimal {
        role_config.set("motor_nodemanger_config", JsonValue::object());
    }
    role_config
}

fn coerce_deploy_value(value: &str) -> JsonValue {
    if !value.is_empty() && value.chars().all(|character| character.is_ascii_digit()) {
        if let Ok(number) = value.parse::<i64>() {
            return JsonValue::Int(number);
        }
    }
    if value.contains('.') {
        if let Ok(number) = value.parse::<f64>() {
            return JsonValue::Float(number);
        }
    }
    if value.eq_ignore_ascii_case("true") {
        return JsonValue::Bool(true);
    }
    if value.eq_ignore_ascii_case("false") {
        return JsonValue::Bool(false);
    }
    str_value(value)
}

fn merge_deploy_overrides(deploy: &mut JsonValue, overrides: Option<&JsonValue>) {
    if let Some(items) = overrides.and_then(|value| value.as_object()) {
        for (key, value) in items {
            let coerced = match value {
                JsonValue::Str(text) => coerce_deploy_value(text),
                other => other.clone(),
            };
            deploy.set(key, coerced);
        }
    }
}

fn resolve_weight_mount_path(deploy: &JsonValue, engine_configs: &[&JsonValue]) -> String {
    let current = deploy.get("weight_mount_path").cloned();
    if let Some(value) = current.as_ref() {
        let text = python_str(value);
        if !text.is_empty() && text != "/mnt/weight/" && text != "/data01/models/" {
            return text;
        }
    }
    for config in engine_configs {
        if let Some(model) = config.get("model") {
            let text = python_str(model);
            if !text.is_empty() {
                return text;
            }
        }
    }
    current
        .map(|value| python_str(&value))
        .unwrap_or_else(|| "/mnt/weight/".to_string())
}

pub fn build_user_config(
    prefill_engine_config: &JsonValue,
    decode_engine_config: &JsonValue,
    deploy_config: Option<&JsonValue>,
    minimal_template: bool,
) -> JsonValue {
    let mut deploy = default_deploy_config();
    merge_deploy_overrides(&mut deploy, deploy_config);
    let weight = resolve_weight_mount_path(&deploy, &[prefill_engine_config, decode_engine_config]);
    deploy.set("weight_mount_path", str_value(&weight));

    let mut config = JsonValue::object();
    config.set("version", str_value("v2.0"));
    config.set("motor_deploy_config", deploy);
    config.set("motor_controller_config", JsonValue::object());
    config.set("motor_coordinator_config", JsonValue::object());
    config.set(
        "motor_engine_prefill_config",
        build_engine_role_config(prefill_engine_config, minimal_template),
    );
    config.set(
        "motor_engine_decode_config",
        build_engine_role_config(decode_engine_config, minimal_template),
    );
    format_user_config(&config)
}

pub fn build_hybrid_user_config(
    engine_config: &JsonValue,
    deploy_config: Option<&JsonValue>,
    minimal_template: bool,
) -> JsonValue {
    let mut deploy = default_hybrid_deploy_config();
    merge_deploy_overrides(&mut deploy, deploy_config);
    let weight = resolve_weight_mount_path(&deploy, &[engine_config]);
    deploy.set("weight_mount_path", str_value(&weight));

    let mut coordinator = JsonValue::object();
    let mut scheduler = JsonValue::object();
    scheduler.set("deploy_mode", str_value("single_node"));
    coordinator.set("scheduler_config", scheduler);

    let mut config = JsonValue::object();
    config.set("version", str_value("v2.0"));
    config.set("motor_deploy_config", deploy);
    config.set("motor_controller_config", JsonValue::object());
    config.set("motor_coordinator_config", coordinator);
    config.set(
        "motor_engine_union_config",
        build_engine_role_config(engine_config, minimal_template),
    );
    format_user_config(&config)
}

pub fn build_env_config(prefill_env: &JsonValue, decode_env: &JsonValue) -> JsonValue {
    let mut config = JsonValue::object();
    config.set("version", str_value("2.0.0"));
    config.set("motor_common_env", default_env_common());
    config.set("motor_controller_env", JsonValue::object());
    config.set("motor_coordinator_env", JsonValue::object());
    config.set(
        "motor_engine_prefill_env",
        format_role_env(prefill_env, "prefill"),
    );
    config.set(
        "motor_engine_decode_env",
        format_role_env(decode_env, "decode"),
    );
    config.set("motor_kv_cache_store_env", JsonValue::object());
    reorder_dict(&config, ENV_CONFIG_KEY_ORDER)
}

pub fn build_hybrid_env_config(script_env: &JsonValue) -> JsonValue {
    let mut config = JsonValue::object();
    config.set("version", str_value("2.0.0"));
    config.set("motor_common_env", default_env_common());
    config.set("motor_controller_env", JsonValue::object());
    config.set("motor_coordinator_env", JsonValue::object());
    config.set(
        "motor_engine_union_env",
        format_role_env(script_env, "hybrid"),
    );
    config.set("motor_kv_cache_store_env", JsonValue::object());
    reorder_dict(&config, HYBRID_ENV_CONFIG_KEY_ORDER)
}

pub fn apply_manual_fill_placeholders(user_config: &mut JsonValue, hybrid: bool) {
    if let Some(deploy) = user_config.get_mut("motor_deploy_config") {
        deploy.set(
            "weight_mount_path",
            str_value(MANUAL_FILL_WEIGHT_MOUNT_PATH),
        );
    }
    if hybrid {
        if let Some(engine_config) = user_config
            .get_mut("motor_engine_union_config")
            .and_then(|role| role.get_mut("engine_config"))
        {
            if engine_config.get("model").is_some() {
                engine_config.set("model", str_value(MANUAL_FILL_WEIGHT_MOUNT_PATH));
            }
        }
        return;
    }
    for role_key in ["motor_engine_prefill_config", "motor_engine_decode_config"] {
        if let Some(engine_config) = user_config
            .get_mut(role_key)
            .and_then(|role| role.get_mut("engine_config"))
        {
            if engine_config.get("model").is_some() {
                engine_config.set("model", str_value(MANUAL_FILL_WEIGHT_MOUNT_PATH));
            }
        }
    }
}

pub fn resolve_hybrid_script(directory: &Path) -> Result<PathBuf, String> {
    let script_path = directory.join(AUTO_HYBRID_SCRIPT);
    if !script_path.is_file() {
        return Err(format!(
            "在目录 {} 未找到: {}。\nPD 混部场景请使用 --deploy-scenario hybrid;PD 分离场景请使用 --deploy-scenario separate。",
            directory.display(),
            AUTO_HYBRID_SCRIPT
        ));
    }
    Ok(script_path)
}

pub fn resolve_pd_scripts(directory: &Path) -> Result<(PathBuf, PathBuf), String> {
    let prefill_path = directory.join(AUTO_PREFILL_SCRIPT);
    let decode_path = directory.join(AUTO_DECODE_SCRIPT);
    let missing = [
        (AUTO_PREFILL_SCRIPT, prefill_path.is_file()),
        (AUTO_DECODE_SCRIPT, decode_path.is_file()),
    ]
    .iter()
    .filter(|(_, present)| !present)
    .map(|(name, _)| *name)
    .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!(
            "在目录 {} 未找到: {}。\n请放置 {} 与 {}。",
            directory.display(),
            missing.join(", "),
            AUTO_PREFILL_SCRIPT,
            AUTO_DECODE_SCRIPT
        ));
    }
    Ok((prefill_path, decode_path))
}

pub fn convert_vllm_hybrid_script_to_user_config(
    script: &str,
    variables: &Variables,
    weight_mount_path: Option<&str>,
    hardware_type: Option<&str>,
    deploy_config: Option<&JsonValue>,
    engine_overrides: Option<&JsonValue>,
) -> Result<(JsonValue, JsonValue), String> {
    let cli = parse_vllm_serve_command(script, variables)?;
    let (dp, tp) = extract_hybrid_parallel_from_cli_args(&cli)?;
    let pp = cli_pipeline_parallel(&cli);

    let env_config = build_hybrid_env_config(&shell::parse_script_exports(script));

    let mut options = EngineConfigOptions::new();
    options.weight_mount_path = weight_mount_path;
    options.overrides = engine_overrides.cloned();
    options.include_parallel_cli = true;
    options.skip_kv_transfer = true;
    options.add_profiler_config = false;
    options.infer_parallel = false;
    let mut engine_config = cli_args_to_engine_config(&cli, &options)?;
    engine_config.set("data_parallel_size", JsonValue::Int(dp));
    engine_config.set("tensor_parallel_size", JsonValue::Int(tp));
    if engine_config.get("pipeline_parallel_size").is_none() {
        engine_config.set("pipeline_parallel_size", JsonValue::Int(pp));
    }
    if engine_config.get("data_parallel_rpc_port").is_none() {
        engine_config.set(
            "data_parallel_rpc_port",
            JsonValue::Int(DEFAULT_DP_RPC_PORT),
        );
    }

    let mut merged_deploy = deploy_config.cloned().unwrap_or_else(JsonValue::object);
    if let Some(weight) = weight_mount_path {
        merged_deploy.set("weight_mount_path", str_value(weight));
    }
    let has_overrides = merged_deploy
        .as_object()
        .map(|items| !items.is_empty())
        .unwrap_or(false);
    let merged_deploy = if let Some(hardware) = hardware_type {
        let (deploy, nnodes) = infer_hybrid_motor_deploy_config(
            dp,
            tp,
            hardware,
            pp,
            if has_overrides {
                Some(&merged_deploy)
            } else {
                None
            },
        )?;
        apply_cross_node_engine_config(&mut engine_config, dp, nnodes, "hybrid")?;
        deploy
    } else if has_overrides {
        let mut deploy = default_hybrid_deploy_config();
        deploy.set("hybrid_pod_npu_num", JsonValue::Int(dp * tp));
        merge_into(&mut deploy, &merged_deploy);
        deploy
    } else {
        merged_deploy
    };

    let deploy_option = if merged_deploy
        .as_object()
        .map(|items| items.is_empty())
        .unwrap_or(true)
    {
        None
    } else {
        Some(&merged_deploy)
    };
    let mut user_config = build_hybrid_user_config(&engine_config, deploy_option, true);
    if weight_mount_path.is_none() {
        apply_manual_fill_placeholders(&mut user_config, true);
    }
    Ok((user_config, env_config))
}

/// Inputs of the PD-separate conversion (the reference function's arguments).
pub struct SeparateConversion<'a> {
    pub prefill_script: &'a str,
    pub decode_script: &'a str,
    pub variables: &'a Variables,
    pub weight_mount_path: Option<&'a str>,
    pub hardware_type: Option<&'a str>,
    pub deploy_config: Option<&'a JsonValue>,
    pub prefill_overrides: Option<&'a JsonValue>,
    pub decode_overrides: Option<&'a JsonValue>,
}

pub fn convert_vllm_scripts_to_user_config(
    input: SeparateConversion<'_>,
) -> Result<(JsonValue, JsonValue), String> {
    let prefill_script = input.prefill_script;
    let decode_script = input.decode_script;
    let variables = input.variables;
    let weight_mount_path = input.weight_mount_path;
    let hardware_type = input.hardware_type;
    let deploy_config = input.deploy_config;
    let prefill_overrides = input.prefill_overrides;
    let decode_overrides = input.decode_overrides;
    let prefill_cli = parse_vllm_serve_command(prefill_script, variables)?;
    let decode_cli = parse_vllm_serve_command(decode_script, variables)?;

    let kv_config = match get_kv_config(&prefill_cli)? {
        Some(value) => Some(value),
        None => get_kv_config(&decode_cli)?,
    }
    .unwrap_or_else(JsonValue::object);
    let (prefill_extra, decode_extra) = find_kv_role_extras(&kv_config);
    let prefill_par = resolve_role_parallel(&prefill_cli, &prefill_extra);
    let decode_par = resolve_role_parallel(&decode_cli, &decode_extra);

    let mut parallel = None;
    if let (Some(p_dp), Some(p_tp), Some(d_dp), Some(d_tp)) = (
        prefill_par["dp"],
        prefill_par["tp"],
        decode_par["dp"],
        decode_par["tp"],
    ) {
        let mut map = BTreeMap::new();
        map.insert("prefill_dp".to_string(), p_dp);
        map.insert("prefill_tp".to_string(), p_tp);
        map.insert("prefill_pp".to_string(), prefill_par["pp"].unwrap_or(1));
        map.insert("decode_dp".to_string(), d_dp);
        map.insert("decode_tp".to_string(), d_tp);
        map.insert("decode_pp".to_string(), decode_par["pp"].unwrap_or(1));
        parallel = Some(map);
    }

    let env_config = build_env_config(
        &shell::parse_script_exports(prefill_script),
        &shell::parse_script_exports(decode_script),
    );

    let mut prefill_options = EngineConfigOptions::new();
    prefill_options.weight_mount_path = weight_mount_path;
    prefill_options.overrides = prefill_overrides.cloned();
    prefill_options.role = Some("prefill");
    prefill_options.parallel = parallel.clone();
    prefill_options.infer_parallel = false;
    let mut prefill_engine = cli_args_to_engine_config(&prefill_cli, &prefill_options)?;

    let mut decode_options = EngineConfigOptions::new();
    decode_options.weight_mount_path = weight_mount_path;
    decode_options.overrides = decode_overrides.cloned();
    decode_options.role = Some("decode");
    decode_options.parallel = parallel.clone();
    decode_options.infer_parallel = false;
    let mut decode_engine = cli_args_to_engine_config(&decode_cli, &decode_options)?;

    let mut merged_deploy = deploy_config.cloned().unwrap_or_else(JsonValue::object);
    if let Some(weight) = weight_mount_path {
        merged_deploy.set("weight_mount_path", str_value(weight));
    }
    let has_overrides = merged_deploy
        .as_object()
        .map(|items| !items.is_empty())
        .unwrap_or(false);

    let merged_deploy = match (parallel.as_ref(), hardware_type) {
        (Some(parallel), Some(hardware)) => {
            let (deploy, nnodes) = infer_motor_deploy_config(
                parallel,
                hardware,
                if has_overrides {
                    Some(&merged_deploy)
                } else {
                    None
                },
            )?;
            apply_cross_node_engine_config(
                &mut prefill_engine,
                parallel["prefill_dp"],
                nnodes["prefill"],
                "prefill",
            )?;
            apply_cross_node_engine_config(
                &mut decode_engine,
                parallel["decode_dp"],
                nnodes["decode"],
                "decode",
            )?;
            deploy
        }
        _ if has_overrides => {
            let mut deploy = default_deploy_config();
            merge_into(&mut deploy, &merged_deploy);
            deploy
        }
        (_, Some(hardware)) => {
            let (preset, _cards) = hardware_preset(hardware);
            let mut deploy = default_deploy_config();
            merge_into(&mut deploy, &preset);
            deploy
        }
        _ => merged_deploy,
    };

    let deploy_option = if merged_deploy
        .as_object()
        .map(|items| items.is_empty())
        .unwrap_or(true)
    {
        None
    } else {
        Some(&merged_deploy)
    };
    let mut user_config = build_user_config(&prefill_engine, &decode_engine, deploy_option, true);
    if parallel.is_none() {
        shell::apply_parallel_manual_fill_placeholders(&mut user_config);
        user_config = format_user_config(&user_config);
    }
    if weight_mount_path.is_none() {
        apply_manual_fill_placeholders(&mut user_config, false);
    }
    Ok((user_config, env_config))
}

/// Exposed for the CLI: `MANUAL_FILL_PARALLEL_FIELD`/`MANUAL_FILL_DEPLOY_POD_FIELD`
/// stay referenced so the Chinese placeholder text is frozen in one place.
pub fn manual_placeholders() -> (&'static str, &'static str) {
    (MANUAL_FILL_PARALLEL_FIELD, MANUAL_FILL_DEPLOY_POD_FIELD)
}

/// Keep `format_engine_role_config` linked for later generator batches.
pub fn engine_role_for(role_config: &JsonValue, role: &str) -> JsonValue {
    format_engine_role_config(role_config, role)
}
