// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Standalone instance registry CLI (`motor/coordinator/register.py`).
//!
//! This is a faithful, side-effect-free port of the frozen Python reference:
//! argument parsing (including the post-parse validation messages), endpoint
//! grouping and ordering, instance-id derivation (`zlib.crc32` with the
//! standalone namespace/mask), and the request bodies posted to
//! `POST /instances/refresh` plus the `GET /instances` list request.
//!
//! Health probing and liveness waits are I/O and therefore stay in the
//! `motor-register` binary; [`build_instances`] only assembles the payload.
//! Expected values for the golden test come from
//! `fixtures/p17/register_cli.json`, generated from the Python reference by
//! `scripts/gen_p17_register_cli.py` — never from this module.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

/// Default coordinator base URL (no port).
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1";
/// Default management port.
pub const DEFAULT_MGMT_PORT: i64 = 1026;
/// Management API-key header.
pub const MGMT_API_KEY_HEADER: &str = "X-Motor-Management-Key";
/// `/v1/models` probe timeout.
pub const HEALTH_TIMEOUT_SEC: i64 = 5;
/// Standalone instance-id namespace bit.
pub const STANDALONE_ID_NAMESPACE: u32 = 0x4000_0000;
/// Standalone instance-id digest mask.
pub const STANDALONE_ID_MASK: u32 = 0x3FFF_FFFF;
/// Accepted positional actions.
pub const ACTIONS: [&str; 4] = ["set", "add", "del", "list"];

/// Registry action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Set,
    Add,
    Del,
    List,
}

impl Action {
    /// Wire spelling (`event` field and positional value).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Add => "add",
            Self::Del => "del",
            Self::List => "list",
        }
    }

    /// Parse one of [`ACTIONS`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "set" => Some(Self::Set),
            "add" => Some(Self::Add),
            "del" => Some(Self::Del),
            "list" => Some(Self::List),
            _ => None,
        }
    }
}

impl std::fmt::Display for Action {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Parsed CLI arguments (the `argparse.Namespace` equivalent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterArgs {
    pub action: Action,
    pub prefill: Vec<String>,
    pub decode: Vec<String>,
    pub kv_events_port: Vec<i64>,
    pub kv_replay_port: Vec<i64>,
    pub ids: Vec<i64>,
    pub coordinator: String,
    pub mgmt_port: i64,
    pub mgmt_api_key_file: String,
    pub model_name: Option<String>,
    pub engine_type: String,
    pub timeout: i64,
    pub no_health_check: bool,
    pub dry_run: bool,
}

impl Default for RegisterArgs {
    fn default() -> Self {
        Self {
            action: Action::Set,
            prefill: Vec::new(),
            decode: Vec::new(),
            kv_events_port: Vec::new(),
            kv_replay_port: Vec::new(),
            ids: Vec::new(),
            coordinator: DEFAULT_BASE_URL.to_string(),
            mgmt_port: DEFAULT_MGMT_PORT,
            mgmt_api_key_file: String::new(),
            model_name: None,
            engine_type: "vllm".to_string(),
            timeout: 60,
            no_health_check: false,
            dry_run: false,
        }
    }
}

impl RegisterArgs {
    /// `{coordinator.rstrip('/')}:{mgmt_port}`.
    #[must_use]
    pub fn mgmt_url(&self) -> String {
        format!(
            "{}:{}",
            self.coordinator.trim_end_matches('/'),
            self.mgmt_port
        )
    }

    /// `POST /instances/refresh` URL.
    #[must_use]
    pub fn refresh_url(&self) -> String {
        format!("{}/instances/refresh", self.mgmt_url())
    }

    /// `GET /instances` URL.
    #[must_use]
    pub fn instances_url(&self) -> String {
        format!("{}/instances", self.mgmt_url())
    }
}

/// Parser outcome for `-h/--help`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// `-h/--help`: print [`help_text`] and exit 0.
    Help,
    /// Invalid usage: print the message and exit 2 (argparse behaviour).
    Invalid(String),
}

/// Default marker for argparse's suppressed help default.
pub const SUPPRESS: &str = "==SUPPRESS==";

/// Static description of one parser parameter (mirrors `parser._actions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParameterSpec {
    pub dest: &'static str,
    pub option_strings: &'static [&'static str],
    pub default: ParameterDefault,
    pub choices: Option<&'static [&'static str]>,
    pub metavar: Option<&'static str>,
    pub type_name: &'static str,
    pub kind: &'static str,
}

/// Parameter default value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterDefault {
    Str(&'static str),
    Int(i64),
    None,
    Bool(bool),
    EmptyList,
    Suppressed,
}

/// The 15 parser parameters: `-h/--help` plus the 14 declared arguments.
pub const PARAMETERS: &[ParameterSpec] = &[
    ParameterSpec {
        dest: "help",
        option_strings: &["-h", "--help"],
        default: ParameterDefault::Suppressed,
        choices: None,
        metavar: None,
        type_name: "str",
        kind: "help",
    },
    ParameterSpec {
        dest: "action",
        option_strings: &[],
        default: ParameterDefault::Str("set"),
        choices: Some(&ACTIONS),
        metavar: None,
        type_name: "str",
        kind: "positional",
    },
    ParameterSpec {
        dest: "prefill",
        option_strings: &["--prefill"],
        default: ParameterDefault::EmptyList,
        choices: None,
        metavar: Some("IP:PORT[,IP:PORT...]"),
        type_name: "str",
        kind: "append",
    },
    ParameterSpec {
        dest: "decode",
        option_strings: &["--decode"],
        default: ParameterDefault::EmptyList,
        choices: None,
        metavar: Some("IP:PORT[,IP:PORT...]"),
        type_name: "str",
        kind: "append",
    },
    ParameterSpec {
        dest: "kv_events_port",
        option_strings: &["--kv-events-port"],
        default: ParameterDefault::EmptyList,
        choices: None,
        metavar: Some("PORT"),
        type_name: "int",
        kind: "append",
    },
    ParameterSpec {
        dest: "kv_replay_port",
        option_strings: &["--kv-replay-port"],
        default: ParameterDefault::EmptyList,
        choices: None,
        metavar: Some("PORT"),
        type_name: "int",
        kind: "append",
    },
    ParameterSpec {
        dest: "ids",
        option_strings: &["--id"],
        default: ParameterDefault::EmptyList,
        choices: None,
        metavar: Some("ID"),
        type_name: "int",
        kind: "append",
    },
    ParameterSpec {
        dest: "coordinator",
        option_strings: &["--coordinator"],
        default: ParameterDefault::Str(DEFAULT_BASE_URL),
        choices: None,
        metavar: None,
        type_name: "str",
        kind: "store",
    },
    ParameterSpec {
        dest: "mgmt_port",
        option_strings: &["--mgmt-port"],
        default: ParameterDefault::Int(DEFAULT_MGMT_PORT),
        choices: None,
        metavar: None,
        type_name: "int",
        kind: "store",
    },
    ParameterSpec {
        dest: "mgmt_api_key_file",
        option_strings: &["--mgmt-api-key-file"],
        default: ParameterDefault::Str(""),
        choices: None,
        metavar: None,
        type_name: "str",
        kind: "store",
    },
    ParameterSpec {
        dest: "model_name",
        option_strings: &["--model-name"],
        default: ParameterDefault::None,
        choices: None,
        metavar: None,
        type_name: "str",
        kind: "store",
    },
    ParameterSpec {
        dest: "engine_type",
        option_strings: &["--engine-type"],
        default: ParameterDefault::Str("vllm"),
        choices: None,
        metavar: None,
        type_name: "str",
        kind: "store",
    },
    ParameterSpec {
        dest: "timeout",
        option_strings: &["--timeout"],
        default: ParameterDefault::Int(60),
        choices: None,
        metavar: None,
        type_name: "int",
        kind: "store",
    },
    ParameterSpec {
        dest: "no_health_check",
        option_strings: &["--no-health-check"],
        default: ParameterDefault::Bool(false),
        choices: None,
        metavar: None,
        type_name: "str",
        kind: "store_true",
    },
    ParameterSpec {
        dest: "dry_run",
        option_strings: &["--dry-run"],
        default: ParameterDefault::Bool(false),
        choices: None,
        metavar: None,
        type_name: "str",
        kind: "store_true",
    },
];

/// All parser parameters (the 15 `parser._actions` entries).
#[must_use]
pub fn parameter_specs() -> &'static [ParameterSpec] {
    PARAMETERS
}

/// `--help` text rendered from [`PARAMETERS`].
#[must_use]
pub fn help_text() -> String {
    let mut text = String::from(
        "usage: motor-register [set|add|del|list] [options]\n\
         \n\
         Register native vLLM P/D instances to a standalone Motor Coordinator.\n",
    );
    text.push_str("\npositional arguments:\n");
    text.push_str(
        "  action                  set=replace all (default), add=append, del=remove, list=query. \
         (default: set; choices: set, add, del, list)\n",
    );
    text.push_str("\noptions:\n");
    for spec in PARAMETERS {
        if spec.dest == "action" {
            continue;
        }
        let names = if spec.option_strings.is_empty() {
            spec.dest.to_string()
        } else {
            spec.option_strings.join(", ")
        };
        let mut detail = String::new();
        if let Some(metavar) = spec.metavar {
            detail.push_str(metavar);
        }
        match spec.default {
            ParameterDefault::Str(value) => detail.push_str(&format!(" (default: {value})")),
            ParameterDefault::Int(value) => detail.push_str(&format!(" (default: {value})")),
            ParameterDefault::None => detail.push_str(" (default: None)"),
            ParameterDefault::Bool(value) => detail.push_str(&format!(
                " (default: {})",
                if value { "True" } else { "False" }
            )),
            ParameterDefault::EmptyList => detail.push_str(" (default: [])"),
            ParameterDefault::Suppressed => {}
        }
        if let Some(choices) = spec.choices {
            detail.push_str(&format!(" (choices: {})", choices.join(", ")));
        }
        text.push_str(&format!("  {names:<23} {detail}\n"));
    }
    text
}

fn int_value(flag: &str, raw: &str) -> Result<i64, ParseError> {
    raw.parse::<i64>()
        .map_err(|_| ParseError::Invalid(format!("argument {flag}: invalid int value: '{raw}'")))
}

fn next_value(tokens: &[String], index: &mut usize, flag: &str) -> Result<String, ParseError> {
    *index += 1;
    tokens
        .get(*index)
        .cloned()
        .ok_or_else(|| ParseError::Invalid(format!("argument {flag}: expected one argument")))
}

/// Parse `argv` exactly like `register.parse_args`.
///
/// # Errors
///
/// [`ParseError::Help`] for `-h/--help`, [`ParseError::Invalid`] for every
/// `parser.error(...)` path (including argparse's own choice/type errors).
pub fn parse_args<I, S>(argv: I) -> Result<RegisterArgs, ParseError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let tokens: Vec<String> = argv
        .into_iter()
        .map(|arg| arg.as_ref().to_string())
        .collect();
    let mut args = RegisterArgs::default();
    let mut action: Option<String> = None;
    let mut positional_only = false;
    let mut index = 0;

    while index < tokens.len() {
        let token = tokens[index].clone();
        if positional_only {
            if action.is_none() {
                action = Some(token);
            } else {
                return Err(ParseError::Invalid(format!(
                    "unrecognized arguments: {token}"
                )));
            }
            index += 1;
            continue;
        }
        if token == "--" {
            positional_only = true;
            index += 1;
            continue;
        }
        if token.starts_with('-') && token != "-" {
            let (flag, inline) = match token.split_once('=') {
                Some((flag, value)) => (flag, Some(value.to_string())),
                None => (token.as_str(), None),
            };
            let value = |index: &mut usize| match inline.clone() {
                Some(value) => Ok(value),
                None => next_value(&tokens, index, flag),
            };
            match flag {
                "-h" | "--help" => return Err(ParseError::Help),
                "--prefill" => args.prefill.push(value(&mut index)?),
                "--decode" => args.decode.push(value(&mut index)?),
                "--kv-events-port" => {
                    let raw = value(&mut index)?;
                    args.kv_events_port.push(int_value(flag, &raw)?);
                }
                "--kv-replay-port" => {
                    let raw = value(&mut index)?;
                    args.kv_replay_port.push(int_value(flag, &raw)?);
                }
                "--id" => {
                    let raw = value(&mut index)?;
                    args.ids.push(int_value(flag, &raw)?);
                }
                "--coordinator" => args.coordinator = value(&mut index)?,
                "--mgmt-port" => {
                    let raw = value(&mut index)?;
                    args.mgmt_port = int_value(flag, &raw)?;
                }
                "--mgmt-api-key-file" => args.mgmt_api_key_file = value(&mut index)?,
                "--model-name" => args.model_name = Some(value(&mut index)?),
                "--engine-type" => args.engine_type = value(&mut index)?,
                "--timeout" => {
                    let raw = value(&mut index)?;
                    args.timeout = int_value(flag, &raw)?;
                }
                "--no-health-check" | "--dry-run" => {
                    if inline.is_some() {
                        return Err(ParseError::Invalid(format!(
                            "argument {flag}: ignored explicit argument '{}'",
                            inline.unwrap_or_default()
                        )));
                    }
                    if flag == "--no-health-check" {
                        args.no_health_check = true;
                    } else {
                        args.dry_run = true;
                    }
                }
                _ => {
                    return Err(ParseError::Invalid(format!(
                        "unrecognized arguments: {token}"
                    )))
                }
            }
            index += 1;
            continue;
        }
        if action.is_none() {
            action = Some(token);
        } else {
            return Err(ParseError::Invalid(format!(
                "unrecognized arguments: {token}"
            )));
        }
        index += 1;
    }

    let action_raw = action.unwrap_or_else(|| "set".to_string());
    args.action = Action::parse(&action_raw).ok_or_else(|| {
        ParseError::Invalid(format!(
            "argument action: invalid choice: '{action_raw}' (choose from {})",
            ACTIONS.join(", ")
        ))
    })?;

    validate(args)
}

fn validate(args: RegisterArgs) -> Result<RegisterArgs, ParseError> {
    let has_groups = !args.prefill.is_empty() || !args.decode.is_empty();
    if args.action == Action::List {
        if has_groups
            || !args.ids.is_empty()
            || !args.kv_events_port.is_empty()
            || !args.kv_replay_port.is_empty()
        {
            return Err(ParseError::Invalid(
                "list does not take --prefill / --decode / --id / --kv-events-port / --kv-replay-port"
                    .to_string(),
            ));
        }
        return Ok(args);
    }
    if args.action == Action::Del {
        if !args.kv_events_port.is_empty() || !args.kv_replay_port.is_empty() {
            return Err(ParseError::Invalid(
                "--kv-events-port and --kv-replay-port are only valid with set/add".to_string(),
            ));
        }
        if !has_groups && args.ids.is_empty() {
            return Err(ParseError::Invalid(
                "del requires --prefill/--decode and/or --id".to_string(),
            ));
        }
    } else if !has_groups {
        return Err(ParseError::Invalid(
            "at least one --prefill or --decode endpoint is required".to_string(),
        ));
    } else if !args.ids.is_empty() {
        return Err(ParseError::Invalid(
            "--id is only valid with del".to_string(),
        ));
    }
    if !args.kv_events_port.is_empty() && args.kv_events_port.len() != args.prefill.len() {
        return Err(ParseError::Invalid(
            "repeat --kv-events-port exactly once per --prefill instance group".to_string(),
        ));
    }
    if args
        .kv_events_port
        .iter()
        .any(|port| !(1..=65535).contains(port))
    {
        return Err(ParseError::Invalid(
            "--kv-events-port must be in range 1-65535".to_string(),
        ));
    }
    if !args.kv_replay_port.is_empty() && args.kv_replay_port.len() != args.prefill.len() {
        return Err(ParseError::Invalid(
            "repeat --kv-replay-port exactly once per --prefill instance group".to_string(),
        ));
    }
    if args
        .kv_replay_port
        .iter()
        .any(|port| !(1..=65535).contains(port))
    {
        return Err(ParseError::Invalid(
            "--kv-replay-port must be in range 1-65535".to_string(),
        ));
    }
    Ok(args)
}

/// CRC-32 (IEEE 802.3, `zlib.crc32`).
#[must_use]
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Split `IP:PORT` (the last colon, like `str.rpartition(":")`).
///
/// # Errors
///
/// The reference message for a malformed endpoint.
pub fn parse_endpoint(raw: &str) -> Result<(String, String), String> {
    let raw = raw.trim();
    let Some((ip, port)) = raw.rsplit_once(':') else {
        return Err(format!("invalid endpoint '{raw}', expected IP:PORT"));
    };
    if ip.is_empty() || port.is_empty() || !port.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(format!("invalid endpoint '{raw}', expected IP:PORT"));
    }
    Ok((ip.to_string(), port.to_string()))
}

/// Parse one comma-separated endpoint group, ordered by `(ip, port)`.
///
/// # Errors
///
/// The reference messages for malformed or empty groups.
pub fn parse_endpoint_group(group: &str) -> Result<Vec<(String, String)>, String> {
    let mut endpoints = Vec::new();
    for raw in group.split(',') {
        if raw.trim().is_empty() {
            continue;
        }
        endpoints.push(parse_endpoint(raw)?);
    }
    if endpoints.is_empty() {
        return Err(format!("empty endpoint group '{group}'"));
    }
    endpoints.sort_by_key(|(ip, port)| (ip.clone(), port_number(port)));
    Ok(endpoints)
}

fn port_number(port: &str) -> u128 {
    port.parse::<u128>().unwrap_or(u128::MAX)
}

/// First endpoint of a group (the instance job-name suffix).
///
/// # Errors
///
/// Propagates [`parse_endpoint_group`].
pub fn first_endpoint(group: &str) -> Result<(String, String), String> {
    parse_endpoint_group(group).map(|endpoints| endpoints[0].clone())
}

/// Derive the standalone instance id: `namespace | (crc32(identity) & mask)`.
///
/// # Errors
///
/// Propagates [`parse_endpoint_group`].
pub fn derive_instance_id(role: &str, group: &str) -> Result<u32, String> {
    let endpoints = parse_endpoint_group(group)?;
    let mut identity = role.to_string();
    for (ip, port) in endpoints {
        identity.push('|');
        identity.push_str(&format!("{ip}:{port}"));
    }
    Ok(STANDALONE_ID_NAMESPACE | (crc32(identity.as_bytes()) & STANDALONE_ID_MASK))
}

/// Engine endpoints of every prefill group followed by every decode group.
///
/// # Errors
///
/// Propagates [`parse_endpoint_group`].
pub fn iter_engine_endpoints(args: &RegisterArgs) -> Result<Vec<(String, String)>, String> {
    let mut endpoints = Vec::new();
    for groups in [&args.prefill, &args.decode] {
        for group in groups {
            endpoints.extend(parse_endpoint_group(group)?);
        }
    }
    Ok(endpoints)
}

/// Build the per-IP endpoint maps of one instance group.
///
/// # Errors
///
/// Port-range and endpoint-format errors from the reference.
pub fn build_endpoints(
    group: &str,
    kv_events_base_port: Option<i64>,
    kv_replay_base_port: Option<i64>,
) -> Result<Map<String, Value>, String> {
    let parsed_endpoints = parse_endpoint_group(group)?;
    let last_index = parsed_endpoints.len() - 1;
    if let Some(base) = kv_events_base_port {
        if base + last_index as i64 > 65535 {
            return Err(format!(
                "KV-events port range for group '{group}' exceeds 65535: {base}+{last_index}"
            ));
        }
    }
    if let Some(base) = kv_replay_base_port {
        if base + last_index as i64 > 65535 {
            return Err(format!(
                "KV-replay port range for group '{group}' exceeds 65535: {base}+{last_index}"
            ));
        }
    }
    let mut by_ip: Map<String, Value> = Map::new();
    for (endpoint_index, (ip, port)) in parsed_endpoints.into_iter().enumerate() {
        let mut endpoint = Map::new();
        endpoint.insert("id".to_string(), json!(endpoint_index));
        endpoint.insert("ip".to_string(), json!(ip));
        endpoint.insert("business_port".to_string(), json!(port));
        endpoint.insert("status".to_string(), json!("normal"));
        endpoint.insert("headless".to_string(), json!(false));
        if let Some(base) = kv_events_base_port {
            endpoint.insert(
                "kv_events_port".to_string(),
                json!(base + endpoint_index as i64),
            );
        }
        if let Some(base) = kv_replay_base_port {
            endpoint.insert(
                "kv_replay_port".to_string(),
                json!(base + endpoint_index as i64),
            );
        }
        let pod = by_ip.entry(ip).or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(pod) = pod {
            pod.insert(endpoint_index.to_string(), Value::Object(endpoint));
        }
    }
    Ok(by_ip)
}

/// Build the `instances` array for `set` / `add` / `del`.
///
/// Health probing happens in the binary before this call; the pure builder
/// never performs network I/O.
///
/// # Errors
///
/// The reference's validation messages (port pairs, duplicate ids, empty set).
pub fn build_instances(
    args: &RegisterArgs,
    model_name: Option<&str>,
) -> Result<Vec<Value>, String> {
    if !args.kv_events_port.is_empty() && args.kv_events_port.len() != args.prefill.len() {
        return Err(
            "repeat --kv-events-port exactly once per --prefill instance group".to_string(),
        );
    }
    if !args.kv_replay_port.is_empty() && args.kv_replay_port.len() != args.prefill.len() {
        return Err(
            "repeat --kv-replay-port exactly once per --prefill instance group".to_string(),
        );
    }
    let mut instances = Vec::new();
    for (role, groups) in [("prefill", &args.prefill), ("decode", &args.decode)] {
        for (group_index, group) in groups.iter().enumerate() {
            let kv_events_base_port = if role == "prefill" && !args.kv_events_port.is_empty() {
                Some(args.kv_events_port[group_index])
            } else {
                None
            };
            if let Some(base) = kv_events_base_port {
                if !(1..=65535).contains(&base) {
                    return Err("--kv-events-port must be in range 1-65535".to_string());
                }
            }
            let kv_replay_base_port = if role == "prefill" && !args.kv_replay_port.is_empty() {
                Some(args.kv_replay_port[group_index])
            } else {
                None
            };
            if let Some(base) = kv_replay_base_port {
                if !(1..=65535).contains(&base) {
                    return Err("--kv-replay-port must be in range 1-65535".to_string());
                }
            }
            let (ip, port) = first_endpoint(group)?;
            let by_ip = build_endpoints(group, kv_events_base_port, kv_replay_base_port)?;
            let name = model_name.unwrap_or("unknown");
            instances.push(json!({
                "job_name": format!("{name}-{role}-{ip}-{port}"),
                "model_name": name,
                "engine_type": args.engine_type,
                "id": derive_instance_id(role, group)?,
                "role": role,
                "status": "active",
                "enable_multi_endpoints": true,
                "endpoints": Value::Object(by_ip),
            }));
        }
    }
    for instance_id in &args.ids {
        instances.push(json!({
            "job_name": format!("id-{instance_id}"),
            "model_name": "unknown",
            "id": instance_id,
            "role": "prefill",
            "status": "active",
        }));
    }
    let instance_ids: Vec<i64> = instances
        .iter()
        .filter_map(|instance| instance.get("id").and_then(Value::as_i64))
        .collect();
    let mut duplicates: Vec<i64> = Vec::new();
    for (position, id) in instance_ids.iter().enumerate() {
        if instance_ids[position + 1..].contains(id) && !duplicates.contains(id) {
            duplicates.push(*id);
        }
    }
    if !duplicates.is_empty() {
        duplicates.sort_unstable();
        return Err(format!(
            "duplicate instance ID(s) derived in one request: {}",
            python_list(&duplicates)
        ));
    }
    if instances.is_empty() {
        return Err("no instance left to submit; aborting".to_string());
    }
    Ok(instances)
}

/// Build the `POST /instances/refresh` body, or `None` for `list`.
///
/// # Errors
///
/// Propagates [`build_instances`].
pub fn build_payload(
    args: &RegisterArgs,
    model_name: Option<&str>,
) -> Result<Option<Value>, String> {
    if args.action == Action::List {
        return Ok(None);
    }
    let instances = build_instances(args, model_name)?;
    Ok(Some(json!({
        "event": args.action.as_str(),
        "instances": instances,
    })))
}

/// Render a list of integers like Python's `repr(list)`.
fn python_list(values: &[i64]) -> String {
    let items: Vec<String> = values.iter().map(i64::to_string).collect();
    format!("[{}]", items.join(", "))
}

/// `str(value)` used by `_endpoint_signature`.
fn python_str(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => (if *flag { "True" } else { "False" }).to_string(),
        Some(Value::Null) | Some(_) => String::new(),
    }
}

/// Order-independent `(ip, business_port, headless)` identity of an instance.
#[must_use]
pub fn endpoint_signature(instance: &Value) -> Vec<(String, String, bool)> {
    let Some(endpoints) = instance.get("endpoints") else {
        return Vec::new();
    };
    let mut signature = Vec::new();
    match endpoints {
        Value::Array(items) => {
            for endpoint in items {
                if endpoint.is_object() {
                    signature.push(signature_of(endpoint));
                }
            }
        }
        Value::Object(pods) => {
            for pod in pods.values() {
                if let Value::Object(pod) = pod {
                    for endpoint in pod.values() {
                        if endpoint.is_object() {
                            signature.push(signature_of(endpoint));
                        }
                    }
                }
            }
        }
        _ => return Vec::new(),
    }
    signature.sort();
    signature
}

fn signature_of(endpoint: &Value) -> (String, String, bool) {
    (
        python_str(endpoint.get("ip")),
        python_str(endpoint.get("business_port")),
        endpoint
            .get("headless")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    )
}

/// Resolve endpoint-based deletion to registered ids and reject collisions.
///
/// # Errors
///
/// The reference messages for unknown / ambiguous / colliding registrations.
pub fn prepare_instances_for_refresh(
    action: Action,
    instances: &mut [Value],
    registered: &[Value],
) -> Result<(), String> {
    let mut registered_by_id: BTreeMap<i64, &Value> = BTreeMap::new();
    for existing in registered {
        let Some(instance_id) = existing.get("id").and_then(Value::as_i64) else {
            continue;
        };
        if registered_by_id.insert(instance_id, existing).is_some() {
            return Err(format!(
                "Coordinator returned duplicate registered instance ID {instance_id}"
            ));
        }
    }

    if action == Action::Del {
        for instance in instances.iter_mut() {
            let has_endpoints = matches!(
                instance.get("endpoints"),
                Some(Value::Object(map)) if !map.is_empty()
            ) || matches!(
                instance.get("endpoints"),
                Some(Value::Array(items)) if !items.is_empty()
            );
            if !has_endpoints {
                let instance_id = instance
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "instance is missing id".to_string())?;
                let existing = registered_by_id
                    .get(&instance_id)
                    .ok_or_else(|| format!("no registered instance with ID {instance_id}"))?;
                if let Value::Object(target) = instance {
                    for field in ["role", "job_name", "model_name", "engine_type"] {
                        if let Some(value) = existing.get(field) {
                            if !value.is_null() {
                                target.insert(field.to_string(), value.clone());
                            }
                        }
                    }
                }
                continue;
            }
            let identity = (instance.get("role").cloned(), endpoint_signature(instance));
            let matches: Vec<&Value> = registered
                .iter()
                .filter(|existing| {
                    (existing.get("role").cloned(), endpoint_signature(existing)) == identity
                })
                .collect();
            if matches.is_empty() {
                return Err(format!(
                    "no registered instance matches role={} endpoints={:?}",
                    python_str(instance.get("role")),
                    endpoint_signature(instance)
                ));
            }
            if matches.len() > 1 {
                return Err(
                    "multiple registered instances match the requested endpoint group".to_string(),
                );
            }
            let existing = matches[0];
            if let Value::Object(target) = instance {
                if let Some(id) = existing.get("id") {
                    target.insert("id".to_string(), id.clone());
                }
                if let Some(job_name) = existing.get("job_name") {
                    target.insert("job_name".to_string(), job_name.clone());
                }
                if let Some(model_name) = existing.get("model_name") {
                    target.insert("model_name".to_string(), model_name.clone());
                }
            }
        }
        return Ok(());
    }

    for instance in instances.iter_mut() {
        let Some(instance_id) = instance.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let Some(existing) = registered_by_id.get(&instance_id) else {
            continue;
        };
        let same_endpoint_identity = existing.get("role") == instance.get("role")
            && endpoint_signature(existing) == endpoint_signature(instance);
        let same_add_identity =
            same_endpoint_identity && existing.get("job_name") == instance.get("job_name");
        if !same_endpoint_identity || (action == Action::Add && !same_add_identity) {
            return Err(format!(
                "instance ID {instance_id} is already registered to a different instance"
            ));
        }
    }
    Ok(())
}

/// Validate one management API-key file's contents.
///
/// # Errors
///
/// The reference message when the file is empty or multi-line.
pub fn parse_mgmt_api_key(contents: &str) -> Result<String, String> {
    let key = contents.trim();
    if key.is_empty() || key.contains('\n') || key.contains('\r') {
        return Err("management API key file must contain exactly one non-empty line".to_string());
    }
    Ok(key.to_string())
}

/// Management headers for a resolved API key.
#[must_use]
pub fn mgmt_headers(api_key: Option<&str>) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    if let Some(key) = api_key {
        headers.insert(MGMT_API_KEY_HEADER.to_string(), key.to_string());
    }
    headers
}
