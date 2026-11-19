// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of `examples/deployer/lib/port_conflict.py` plus the Docker port
//! helpers it consumes from `examples/deployer/lib/docker_utils.py`.
//!
//! The reference asks before remapping engine listen ports that are already
//! bound on the host. Everything except the prompt itself is pure: port spans
//! are derived from `user_config.json`, conflicts are tested against an
//! injected `in_use` predicate, and the chosen value is written back onto the
//! CLI override object.
//!
//! [`offer_engine_port_remap`] mirrors the reference's injection points
//! (`port_in_use_fn` / `describe_fn` / `input_fn` / `isatty_fn`) so tests can
//! drive the prompt without a terminal or a real socket.

use std::collections::BTreeMap;

use crate::deploy_utils::is_truthy;
use crate::json::JsonValue;
use crate::manifest::ManifestError;

pub const ENGINE_ROLES: &[&str] = &["prefill", "decode", "union"];
pub const KIND_ORDER: &[&str] = &["node-manager", "data-parallel-rpc", "base", "kv"];

const DEFAULT_NODE_MANAGER_PORT: i64 = 1026;
const DEFAULT_BASE_PORT: i64 = 10000;
const DEFAULT_DP_RPC_PORT: i64 = 9000;
pub const DOCKER_CONTROLLER_API_PORT: i64 = 2026;
pub const DOCKER_CONTROLLER_OBS_PORT: i64 = 2027;

const ENGINE_SECTION: &[(&str, &str)] = &[
    ("prefill", "motor_engine_prefill_config"),
    ("decode", "motor_engine_decode_config"),
    ("union", "motor_engine_union_config"),
];
const ENGINE_POD_NPU_KEY: &[(&str, &str)] = &[
    ("prefill", "p_pod_npu_num"),
    ("decode", "d_pod_npu_num"),
    ("union", "hybrid_pod_npu_num"),
];

/// Port overrides accepted by the Docker `--node-manager-port` family.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnginePortOverrides {
    pub node_manager_port: Option<i64>,
    pub data_parallel_rpc_port: Option<i64>,
    pub kv_port: Option<i64>,
    pub base_port: Option<i64>,
}

impl EnginePortOverrides {
    /// Python `specified()` — flags in declaration order.
    pub fn specified(&self) -> Vec<&'static str> {
        let mut flags = Vec::new();
        if self.node_manager_port.is_some() {
            flags.push("--node-manager-port");
        }
        if self.data_parallel_rpc_port.is_some() {
            flags.push("--data-parallel-rpc-port");
        }
        if self.kv_port.is_some() {
            flags.push("--kv-port");
        }
        if self.base_port.is_some() {
            flags.push("--base-port");
        }
        flags
    }
}

/// Python `EnginePortOverrides` port kinds, in prompt order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortKind {
    NodeManager,
    DataParallelRpc,
    Base,
    Kv,
}

impl PortKind {
    pub fn key(self) -> &'static str {
        match self {
            PortKind::NodeManager => "node-manager",
            PortKind::DataParallelRpc => "data-parallel-rpc",
            PortKind::Base => "base",
            PortKind::Kv => "kv",
        }
    }

    pub fn prompt_name(self) -> &'static str {
        match self {
            PortKind::NodeManager => "node-manager",
            PortKind::DataParallelRpc => "data-parallel-rpc",
            PortKind::Base => "base-port",
            PortKind::Kv => "kv-port",
        }
    }

    fn from_key(key: &str) -> Option<PortKind> {
        match key {
            "node-manager" => Some(PortKind::NodeManager),
            "data-parallel-rpc" => Some(PortKind::DataParallelRpc),
            "base" => Some(PortKind::Base),
            "kv" => Some(PortKind::Kv),
            _ => None,
        }
    }
}

/// One contiguous listen window derived from the collected port labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub kind: PortKind,
    pub anchor: i64,
    pub span: i64,
    pub labels: BTreeMap<i64, String>,
}

/// Python `engine_role_of`: only the three engine roles have listen ports.
pub fn engine_role_of(role: Option<&str>) -> Option<&str> {
    role.filter(|value| ENGINE_ROLES.contains(value))
}

fn engine_section_key(role: Option<&str>) -> Option<&'static str> {
    let engine_role = engine_role_of(role).or(role)?;
    ENGINE_SECTION
        .iter()
        .find(|(name, _)| *name == engine_role)
        .map(|(_, key)| *key)
}

fn engine_section<'a>(user_config: &'a JsonValue, role: Option<&str>) -> Option<&'a JsonValue> {
    let key = engine_section_key(role)?;
    user_config.get(key).filter(|value| value.is_object())
}

/// Python `[str(key).replace("-", "_") for key in engine_config]` without
/// rebuilding the mapping: callers only look keys up.
fn normalized_keys(section: &JsonValue) -> Vec<(String, &JsonValue)> {
    section
        .get("engine_config")
        .and_then(JsonValue::as_object)
        .map(|items| {
            items
                .iter()
                .map(|(key, value)| (key.replace('-', "_"), value))
                .collect()
        })
        .unwrap_or_default()
}

fn engine_config_value<'a>(
    cfg: &'a [(String, &'a JsonValue)],
    keys: &[&str],
) -> Option<&'a JsonValue> {
    for key in keys {
        if let Some((_, value)) = cfg.iter().find(|(name, _)| name == key) {
            if !is_missing(value) {
                return Some(value);
            }
        }
    }
    None
}

fn is_missing(value: &JsonValue) -> bool {
    value.is_null() || matches!(value, JsonValue::Str(text) if text.is_empty())
}

fn python_int(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Int(number) => Some(*number),
        JsonValue::Float(number) => Some(*number as i64),
        JsonValue::Bool(flag) => Some(i64::from(*flag)),
        JsonValue::Str(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn positive_int(value: Option<&JsonValue>, field_name: &str) -> Result<i64, ManifestError> {
    let Some(value) = value else {
        return Err(ManifestError::new(format!("{field_name} is required.")));
    };
    if is_missing(value) {
        return Err(ManifestError::new(format!("{field_name} is required.")));
    }
    match python_int(value) {
        Some(number) if number > 0 => Ok(number),
        _ => Err(ManifestError::new(format!(
            "{field_name} must be a positive integer."
        ))),
    }
}

/// Python `_host_listen_port`.
pub fn host_listen_port(value: Option<&JsonValue>) -> Option<i64> {
    let value = value?;
    if matches!(value, JsonValue::Bool(_)) {
        return None;
    }
    let port = python_int(value)?;
    if !(1..=65535).contains(&port) {
        return None;
    }
    Some(port)
}

fn valid_port(port: i64) -> Option<i64> {
    (1..=65535).contains(&port).then_some(port)
}

fn require_pod_npu_num(user_config: &JsonValue, engine_role: &str) -> Result<i64, ManifestError> {
    let key = ENGINE_POD_NPU_KEY
        .iter()
        .find(|(role, _)| *role == engine_role)
        .map(|(_, key)| *key)
        .ok_or_else(|| ManifestError::new(format!("unknown engine role {engine_role}")))?;
    let deploy = user_config.get("motor_deploy_config");
    let field = format!("motor_deploy_config.{key}");
    let value = deploy
        .filter(|value| value.is_object())
        .and_then(|value| value.get(key));
    positive_int(value, &field)
}

fn enable_multi_endpoints(section: &JsonValue) -> bool {
    if let Some(value) = section.get("enable_multi_endpoints") {
        return is_truthy(value);
    }
    match section
        .get("engine_config")
        .and_then(|value| value.get("enable_multi_endpoints"))
    {
        Some(value) => is_truthy(value),
        None => true,
    }
}

fn instance_endpoint_num(user_config: &JsonValue, section: &JsonValue, engine_role: &str) -> i64 {
    let endpoint = section
        .get("motor_nodemanger_config")
        .and_then(|nm| nm.get("endpoint_config"));
    if let Some(endpoint) = endpoint.filter(|value| value.is_object()) {
        if let Some(value) = endpoint
            .get("endpoint_num")
            .filter(|value| !is_missing(value))
        {
            if let Some(number) = python_int(value) {
                if number > 0 {
                    return number;
                }
            }
        }
    }
    if !enable_multi_endpoints(section) {
        return 1;
    }
    let cfg = normalized_keys(section);
    let dp = engine_config_value(&cfg, &["data_parallel_size", "dp_size"])
        .and_then(python_int)
        .unwrap_or(1)
        .max(1);
    let tp = engine_config_value(&cfg, &["tensor_parallel_size", "tp_size"])
        .and_then(python_int)
        .unwrap_or(1)
        .max(1);
    let pp = engine_config_value(&cfg, &["pipeline_parallel_size", "pp_size"])
        .and_then(python_int)
        .unwrap_or(1)
        .max(1);
    let pcp = engine_config_value(&cfg, &["prefill_context_parallel_size"])
        .and_then(python_int)
        .unwrap_or(1)
        .max(1);
    let devices_per_dp = tp * pp * pcp;
    let Ok(device_num) = require_pod_npu_num(user_config, engine_role) else {
        return 1;
    };
    if devices_per_dp < 1 || device_num < devices_per_dp {
        return 1;
    }
    dp.min(device_num / devices_per_dp).max(1)
}

fn read_kv_port(engine_config: &JsonValue) -> Option<i64> {
    let kv = engine_config
        .get("kv_transfer_config")
        .filter(|value| value.is_object())?;
    let connector0 = kv
        .get("kv_connector_extra_config")
        .filter(|value| value.is_object())
        .and_then(|extra| extra.get("connectors"))
        .and_then(JsonValue::as_array)
        .and_then(|connectors| connectors.first())
        .filter(|value| value.is_object());
    let value = kv
        .get("kv_port")
        .or_else(|| connector0.and_then(|connector| connector.get("kv_port")));
    host_listen_port(value)
}

/// Python `collect_engine_listen_ports`.
pub fn collect_engine_listen_ports(
    user_config: &JsonValue,
    role: &str,
) -> Result<Vec<(String, i64)>, ManifestError> {
    let engine_role = engine_role_of(Some(role)).unwrap_or(role);
    let Some(section) = engine_section(user_config, Some(role)) else {
        return Ok(Vec::new());
    };
    let mut ports: Vec<(String, i64)> = Vec::new();
    let mut seen: Vec<i64> = Vec::new();
    let mut add = |label: &str, port: Option<i64>| {
        if let Some(port) = port {
            if !seen.contains(&port) {
                seen.push(port);
                ports.push((label.to_string(), port));
            }
        }
    };

    let nm = section
        .get("motor_nodemanger_config")
        .filter(|value| value.is_object());
    let api = nm
        .and_then(|nm| nm.get("api_config"))
        .filter(|value| value.is_object());
    let endpoint = nm
        .and_then(|nm| nm.get("endpoint_config"))
        .filter(|value| value.is_object());
    let engine_config = section
        .get("engine_config")
        .filter(|value| value.is_object());
    let empty = JsonValue::object();

    let nm_port = host_listen_port(api.and_then(|api| api.get("node_manager_port")))
        .unwrap_or(DEFAULT_NODE_MANAGER_PORT);
    add("node-manager", Some(nm_port));

    let dp_rpc = engine_config
        .and_then(|config| config.get("data_parallel_rpc_port"))
        .or_else(|| engine_config.and_then(|config| config.get("data-parallel-rpc-port")));
    let parsed_rpc = host_listen_port(dp_rpc).unwrap_or(DEFAULT_DP_RPC_PORT);
    add("data-parallel-rpc", Some(parsed_rpc));

    let mut base = host_listen_port(endpoint.and_then(|value| value.get("base_port")));
    let endpoint_has_base = endpoint.and_then(|value| value.get("base_port")).is_some();
    if base.is_none() && !endpoint_has_base {
        base = Some(DEFAULT_BASE_PORT);
    }
    if let Some(base) = base {
        for index in 0..instance_endpoint_num(user_config, section, engine_role) {
            add(
                &format!("engine-service[{index}]"),
                valid_port(base + index * 2),
            );
            add(
                &format!("engine-mgmt[{index}]"),
                valid_port(base + index * 2 + 1),
            );
        }
    }

    if let Some(kv_port) = read_kv_port(engine_config.unwrap_or(&empty)) {
        let n_cards = require_pod_npu_num(user_config, engine_role)
            .map(|value| value.max(1))
            .unwrap_or(1);
        for index in 0..n_cards {
            add(&format!("kv[{index}]"), valid_port(kv_port + index));
        }
    }
    Ok(ports)
}

fn ensure_dict<'a>(parent: &'a mut JsonValue, key: &str) -> &'a mut JsonValue {
    let replace = parent
        .get(key)
        .map(|value| !value.is_object())
        .unwrap_or(true);
    if replace {
        parent.set(key, JsonValue::object());
    }
    parent.get_mut(key).expect("object inserted")
}

fn set_preserving_type(mapping: &mut JsonValue, key: &str, port: i64) {
    let existing = mapping.get(key);
    let value = match existing {
        Some(JsonValue::Str(_)) => JsonValue::Str(port.to_string()),
        _ => JsonValue::Int(port),
    };
    mapping.set(key, value);
}

fn apply_kv_port(engine_config: &mut JsonValue, port: i64) -> Result<(), ManifestError> {
    if engine_config
        .get("kv_transfer_config")
        .map(|value| !value.is_object())
        .unwrap_or(true)
    {
        return Err(ManifestError::new(
            "--kv-port requires engine_config.kv_transfer_config in user_config.json.",
        ));
    }
    let has_connector0 = engine_config
        .get("kv_transfer_config")
        .and_then(|kv| kv.get("kv_connector_extra_config"))
        .and_then(|extra| extra.get("connectors"))
        .and_then(JsonValue::as_array)
        .and_then(|connectors| connectors.first())
        .map(|value| value.is_object())
        .unwrap_or(false);
    let existing_is_str = engine_config
        .get("kv_transfer_config")
        .and_then(|kv| {
            kv.get("kv_port").or_else(|| {
                kv.get("kv_connector_extra_config")
                    .and_then(|extra| extra.get("connectors"))
                    .and_then(JsonValue::as_array)
                    .and_then(|connectors| connectors.first())
                    .and_then(|connector| connector.get("kv_port"))
            })
        })
        .map(|value| matches!(value, JsonValue::Str(_)))
        .unwrap_or(false);
    let kv = engine_config
        .get_mut("kv_transfer_config")
        .expect("object checked above");
    let value = if existing_is_str {
        JsonValue::Str(port.to_string())
    } else {
        JsonValue::Int(port)
    };
    kv.set("kv_port", value);
    if has_connector0 {
        if let Some(connector) = kv
            .get_mut("kv_connector_extra_config")
            .and_then(|extra| extra.get_mut("connectors"))
            .and_then(JsonValue::as_array_mut)
            .and_then(|connectors| connectors.first_mut())
        {
            set_preserving_type(connector, "kv_port", port);
        }
    }
    Ok(())
}

fn tcp_port(value: i64, flag: &str, allow_zero: bool) -> Result<i64, ManifestError> {
    let minimum = if allow_zero { 0 } else { 1 };
    if value < minimum || value > 65535 {
        let low = if allow_zero { "0" } else { "1" };
        return Err(ManifestError::new(format!(
            "{flag} must be in range {low}-65535 (got {value})."
        )));
    }
    Ok(value)
}

/// Python `apply_engine_port_overrides` — mutates a config copy in place.
pub fn apply_engine_port_overrides(
    user_config: &mut JsonValue,
    role: &str,
    overrides: &EnginePortOverrides,
) -> Result<(), ManifestError> {
    if overrides.specified().is_empty() {
        return Ok(());
    }
    let section_key = engine_section_key(Some(role)).ok_or_else(|| {
        ManifestError::new(format!(
            "--role {role} has no engine section for port overrides."
        ))
    })?;
    if user_config
        .get(section_key)
        .map(|value| !value.is_object())
        .unwrap_or(true)
    {
        return Err(ManifestError::new(format!(
            "{section_key} is missing; cannot apply engine port overrides."
        )));
    }
    let section = user_config.get_mut(section_key).expect("checked above");

    if let Some(value) = overrides.node_manager_port {
        let port = tcp_port(value, "--node-manager-port", false)?;
        let nm = ensure_dict(section, "motor_nodemanger_config");
        ensure_dict(nm, "api_config").set("node_manager_port", JsonValue::Int(port));
    }
    if let Some(value) = overrides.base_port {
        let port = tcp_port(value, "--base-port", true)?;
        let nm = ensure_dict(section, "motor_nodemanger_config");
        ensure_dict(nm, "endpoint_config").set("base_port", JsonValue::Int(port));
    }
    if let Some(value) = overrides.data_parallel_rpc_port {
        let port = tcp_port(value, "--data-parallel-rpc-port", false)?;
        let engine_config = ensure_dict(section, "engine_config");
        engine_config.set("data_parallel_rpc_port", JsonValue::Int(port));
        if engine_config.get("data-parallel-rpc-port").is_some() {
            engine_config.set("data-parallel-rpc-port", JsonValue::Int(port));
        }
    }
    if let Some(value) = overrides.kv_port {
        let port = tcp_port(value, "--kv-port", false)?;
        let engine_config = ensure_dict(section, "engine_config");
        apply_kv_port(engine_config, port)?;
    }
    Ok(())
}

fn explicit_config_port(api: &JsonValue, key: &str) -> Result<Option<i64>, ManifestError> {
    let Some(value) = api.get(key) else {
        return Ok(None);
    };
    if is_missing(value) {
        return Ok(None);
    }
    python_int(value)
        .map(Some)
        .ok_or_else(|| ManifestError::new(format!("{key} must be an integer")))
}

/// Python `docker_controller_ports`.
pub fn docker_controller_ports(user_config: &JsonValue) -> Result<(i64, i64), ManifestError> {
    let section = user_config
        .get("motor_controller_config")
        .filter(|value| is_truthy(value) && value.is_object());
    let empty = JsonValue::object();
    let section = section.unwrap_or(&empty);
    let api = section
        .get("api_config")
        .filter(|value| value.is_object())
        .unwrap_or(&empty);
    let controller =
        explicit_config_port(api, "controller_api_port")?.unwrap_or(DOCKER_CONTROLLER_API_PORT);
    let observability =
        explicit_config_port(api, "observability_api_port")?.unwrap_or(DOCKER_CONTROLLER_OBS_PORT);
    Ok((controller, observability))
}

fn kind_of(label: &str) -> Option<PortKind> {
    if label == "node-manager" {
        return Some(PortKind::NodeManager);
    }
    if label == "data-parallel-rpc" {
        return Some(PortKind::DataParallelRpc);
    }
    if label.starts_with("engine-service[") || label.starts_with("engine-mgmt[") {
        return Some(PortKind::Base);
    }
    if label.starts_with("kv[") {
        return Some(PortKind::Kv);
    }
    None
}

fn index_of(label: &str) -> Option<i64> {
    let start = label.find('[')? + 1;
    let end = label.rfind(']')?;
    label.get(start..end)?.parse::<i64>().ok()
}

fn make_span(kind: PortKind, items: &[(String, i64)]) -> Option<Span> {
    let labels: BTreeMap<i64, String> = items
        .iter()
        .map(|(label, port)| (*port, label.clone()))
        .collect();
    if matches!(kind, PortKind::NodeManager | PortKind::DataParallelRpc) {
        return items.first().map(|(_, port)| Span {
            kind,
            anchor: *port,
            span: 1,
            labels,
        });
    }
    let count = items
        .iter()
        .filter_map(|(label, _)| index_of(label))
        .max()?
        + 1;
    let port_of = |name: &str| {
        items
            .iter()
            .find(|(label, _)| label == name)
            .map(|(_, port)| *port)
    };
    match kind {
        PortKind::Base => {
            let anchor = port_of("engine-service[0]")
                .or_else(|| port_of("engine-mgmt[0]").map(|port| port - 1))
                .unwrap_or_else(|| items.iter().map(|(_, port)| *port).min().unwrap_or(0));
            Some(Span {
                kind,
                anchor,
                span: count * 2,
                labels,
            })
        }
        PortKind::Kv => {
            let anchor = port_of("kv[0]")
                .unwrap_or_else(|| items.iter().map(|(_, port)| *port).min().unwrap_or(0));
            Some(Span {
                kind,
                anchor,
                span: count,
                labels,
            })
        }
        PortKind::NodeManager | PortKind::DataParallelRpc => None,
    }
}

/// Python `_spans`.
pub fn spans(ports: &[(String, i64)]) -> Vec<Span> {
    let mut grouped: Vec<(PortKind, Vec<(String, i64)>)> = Vec::new();
    for (label, port) in ports {
        let Some(kind) = kind_of(label) else {
            continue;
        };
        match grouped.iter_mut().find(|(existing, _)| *existing == kind) {
            Some((_, items)) => items.push((label.clone(), *port)),
            None => grouped.push((kind, vec![(label.clone(), *port)])),
        }
    }
    let mut result = Vec::new();
    for key in KIND_ORDER {
        let Some(kind) = PortKind::from_key(key) else {
            continue;
        };
        if let Some((_, items)) = grouped.iter().find(|(existing, _)| *existing == kind) {
            if let Some(span) = make_span(kind, items) {
                result.push(span);
            }
        }
    }
    result
}

/// Python `_busy_port`.
pub fn busy_port<F>(span: &Span, in_use: &F) -> Option<i64>
where
    F: Fn(i64) -> bool,
{
    (span.anchor..span.anchor + span.span).find(|port| in_use(*port))
}

/// Python `_blocked`.
pub fn blocked_ports(
    spans: &[Span],
    kind: PortKind,
    reserved: &BTreeMap<i64, String>,
) -> BTreeMap<i64, String> {
    let mut blocked = reserved.clone();
    for span in spans {
        if span.kind == kind {
            continue;
        }
        for port in span.anchor..span.anchor + span.span {
            blocked
                .entry(port)
                .or_insert_with(|| span.kind.prompt_name().to_string());
        }
    }
    blocked
}

/// Python `_reject_reason`.
pub fn reject_reason<F, G>(
    port: i64,
    span: i64,
    blocked: &BTreeMap<i64, String>,
    in_use: &F,
    describe: &G,
) -> Option<String>
where
    F: Fn(i64) -> bool,
    G: Fn(i64) -> String,
{
    if port < 1 || port + span - 1 > 65535 {
        return Some(format!(
            "{port} is out of range; the {span}-port block must fit in 1-65535."
        ));
    }
    for offset in 0..span {
        let candidate = port + offset;
        if let Some(owner) = blocked.get(&candidate) {
            return Some(format!("{candidate} overlaps {owner}."));
        }
        if in_use(candidate) {
            let holder = describe(candidate).trim().to_string();
            let suffix = if holder.is_empty() {
                String::new()
            } else {
                format!(" by: {holder}")
            };
            return Some(format!("{candidate} is already in use{suffix}."));
        }
    }
    None
}

/// Python `_auto_port`: first free port after the anchor, then the privileged
/// range below it.
pub fn auto_port<F>(span: &Span, blocked: &BTreeMap<i64, String>, in_use: &F) -> Option<i64>
where
    F: Fn(i64) -> bool,
{
    let last = 65535 - span.span + 1;
    if last < 1 {
        return None;
    }
    let start = span.anchor + 1;
    let mut windows: Vec<(i64, i64)> = Vec::new();
    let low_start = start.max(1);
    if start <= last {
        windows.push((low_start, last + 1));
    }
    let low_end = low_start.min(last + 1);
    if low_end > 1024 {
        windows.push((1024, low_end));
    }
    let silent = |_: i64| String::new();
    for (from, to) in windows {
        for port in from..to {
            if reject_reason(port, span.span, blocked, in_use, &silent).is_none() {
                return Some(port);
            }
        }
    }
    None
}

fn current_ports(
    user_config: &JsonValue,
    role: &str,
    overrides: &EnginePortOverrides,
) -> Result<Vec<(String, i64)>, ManifestError> {
    if overrides.specified().is_empty() {
        return collect_engine_listen_ports(user_config, role);
    }
    let mut config = user_config.clone();
    apply_engine_port_overrides(&mut config, role, overrides)?;
    collect_engine_listen_ports(&config, role)
}

fn store_port(
    overrides: &mut EnginePortOverrides,
    args: Option<&mut EnginePortOverrides>,
    kind: PortKind,
    port: i64,
) {
    fn assign(target: &mut EnginePortOverrides, kind: PortKind, port: i64) {
        match kind {
            PortKind::NodeManager => target.node_manager_port = Some(port),
            PortKind::DataParallelRpc => target.data_parallel_rpc_port = Some(port),
            PortKind::Base => target.base_port = Some(port),
            PortKind::Kv => target.kv_port = Some(port),
        }
    }
    assign(overrides, kind, port);
    if let Some(args) = args {
        assign(args, kind, port);
    }
}

#[allow(clippy::too_many_arguments)]
fn prompt_span<F, G, H>(
    span: &Span,
    busy: i64,
    spans: &[Span],
    reserved: &BTreeMap<i64, String>,
    in_use: &F,
    describe: &G,
    ask: &mut H,
) -> Option<i64>
where
    F: Fn(i64) -> bool,
    G: Fn(i64) -> String,
    H: FnMut(&str) -> Option<String>,
{
    let prompt_name = span.kind.prompt_name();
    let label = span
        .labels
        .get(&busy)
        .map(String::as_str)
        .unwrap_or(prompt_name);
    let holder = describe(busy);
    let suffix = if holder.trim().is_empty() {
        String::new()
    } else {
        format!(" by: {}", holder.trim())
    };
    eprintln!("[Port] CONFLICT: {label} port {busy} is already in use{suffix}.");
    if span.span > 1 {
        eprintln!(
            "[Port] {prompt_name} moves the whole range {}-{}.",
            span.anchor,
            span.anchor + span.span - 1
        );
    }
    eprintln!("[Port] Enter y=auto-assign, <port>=use that port, N=abort.");
    let blocked = blocked_ports(spans, span.kind, reserved);
    loop {
        let answer = ask(&format!(
            "[Port] {} ({prompt_name}) -> y / <port> / N: ",
            span.anchor
        ))?;
        let answer = answer.trim().to_string();
        let lowered = answer.to_lowercase();
        if lowered.is_empty() || lowered == "n" || lowered == "no" {
            eprintln!(
                "[Port] aborting; {prompt_name} port {} is still in use.",
                span.anchor
            );
            return None;
        }
        if lowered == "y" || lowered == "yes" {
            match auto_port(span, &blocked, in_use) {
                Some(port) => return Some(port),
                None => {
                    eprintln!(
                        "[Port] no free port for {prompt_name}. Enter a port number, or N to abort."
                    );
                    continue;
                }
            }
        }
        if let Ok(port) = answer.parse::<i64>() {
            match reject_reason(port, span.span, &blocked, in_use, describe) {
                Some(reason) => {
                    eprintln!("[Port] {reason}");
                    continue;
                }
                None => return Some(port),
            }
        }
        eprintln!("[Port] invalid input {answer:?}. Enter y, a port number, or N.");
    }
}

/// Python `offer_engine_port_remap`.
///
/// Returns `false` when the user aborts or stdin is not a terminal; the
/// conflict is then left in place for the caller to fail on.
#[allow(clippy::too_many_arguments)]
pub fn offer_engine_port_remap<F, G, H, I>(
    user_config: &JsonValue,
    role: &str,
    overrides: &mut EnginePortOverrides,
    mut args: Option<&mut EnginePortOverrides>,
    port_in_use_fn: F,
    describe_fn: G,
    mut input_fn: H,
    isatty_fn: I,
) -> Result<bool, ManifestError>
where
    F: Fn(i64) -> bool,
    G: Fn(i64) -> String,
    H: FnMut(&str) -> Option<String>,
    I: Fn() -> bool,
{
    if engine_role_of(Some(role)).is_none() {
        return Ok(true);
    }
    let (controller, observability) = docker_controller_ports(user_config)?;
    let mut reserved = BTreeMap::new();
    reserved.insert(controller, "controller".to_string());
    reserved.insert(observability, "controller-obs".to_string());
    loop {
        let spans = spans(&current_ports(user_config, role, overrides)?);
        let mut conflict = None;
        for span in &spans {
            if let Some(busy) = busy_port(span, &port_in_use_fn) {
                conflict = Some((span, busy));
                break;
            }
        }
        let Some((span, busy)) = conflict else {
            return Ok(true);
        };
        if !isatty_fn() {
            eprintln!(
                "[Port] stdin is not a TTY; {} port {busy} stays in use. Re-run in a terminal and answer y to auto-assign.",
                span.kind.prompt_name()
            );
            return Ok(false);
        }
        let chosen = prompt_span(
            span,
            busy,
            &spans,
            &reserved,
            &port_in_use_fn,
            &describe_fn,
            &mut input_fn,
        );
        let Some(port) = chosen else {
            return Ok(false);
        };
        store_port(overrides, args.as_deref_mut(), span.kind, port);
        eprintln!(
            "[Port] {} {} -> {port}",
            span.kind.prompt_name(),
            span.anchor
        );
    }
}
