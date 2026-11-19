// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! PreStop graceful shutdown (`examples/deployer/prestop/prestop.py`), PLAN §p20.
//!
//! Reference semantics: every runtime failure ends the hook with exit 0 (the
//! Pod must terminate), while argparse usage errors exit 2. The port keeps the
//! instance-marker validation, the NodeManager pause call, and the engine
//! `num_*_waiting`/`num_*_running` drain poll.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use motor_rt::http::{ConnectionMode, SafeHttpsClient};
use motor_rt::tls::TlsMaterial;
use serde_json::{json, Value as Json};

use crate::json::JsonValue;
use crate::tools::stub::{Route, StubServer};

const DEFAULT_NM_PORT: i64 = 1026;
const DEFAULT_MAX_WAIT_SECONDS: i64 = 15;
const DEFAULT_POLL_INTERVAL: i64 = 3;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

const NM_PORT_PATHS: [&str; 3] = [
    "motor_nodemanger_config.api_config.node_manager_port",
    "motor_engine_prefill_config.motor_nodemanger_config.api_config.node_manager_port",
    "motor_engine_decode_config.motor_nodemanger_config.api_config.node_manager_port",
];

/// Parsed PreStop arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrestopArgs {
    /// `--max-wait` seconds.
    pub max_wait: i64,
    /// `--poll-interval` seconds.
    pub poll_interval: i64,
}

impl Default for PrestopArgs {
    fn default() -> Self {
        Self {
            max_wait: DEFAULT_MAX_WAIT_SECONDS,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }
}

/// Parse `--max-wait` / `--poll-interval`; usage errors return `Err(2)`.
///
/// # Errors
/// Returns `2` for unknown flags, missing values or non-integers, matching
/// Python `argparse`.
pub fn parse_arguments(args: &[String]) -> Result<PrestopArgs, i32> {
    let mut parsed = PrestopArgs::default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--max-wait" | "--poll-interval" => {
                let flag = &args[index];
                let Some(value) = args.get(index + 1) else {
                    eprintln!("prestop: {flag} expects one argument");
                    return Err(2);
                };
                let Ok(number) = value.parse::<i64>() else {
                    eprintln!("prestop: {flag}: invalid int value: {value}");
                    return Err(2);
                };
                if flag == "--max-wait" {
                    parsed.max_wait = number;
                } else {
                    parsed.poll_interval = number;
                }
                index += 2;
            }
            "-h" | "--help" => {
                println!("usage: motor-prestop [--max-wait SECONDS] [--poll-interval SECONDS]");
                return Err(0);
            }
            other => {
                eprintln!("prestop: unrecognized arguments: {other}");
                return Err(2);
            }
        }
    }
    Ok(parsed)
}

/// Run PreStop and return the process exit code.
#[must_use]
pub fn run_argv(args: &[String], env: &BTreeMap<String, String>) -> i32 {
    let parsed = match parse_arguments(args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    run(parsed, env)
}

/// Run PreStop with parsed arguments.
#[must_use]
pub fn run(args: PrestopArgs, env: &BTreeMap<String, String>) -> i32 {
    let Some(config) = load_config(env) else {
        eprintln!("prestop: failed to load config, exiting");
        return 0;
    };
    let nm_port = get_nm_port(&config, env);
    let pod_ip = env
        .get("POD_IP")
        .filter(|value| !value.is_empty())
        .map_or("127.0.0.1", String::as_str);
    let nm_address = motor_rt::net::format_address(pod_ip, nm_port);
    let Ok(client) = SafeHttpsClient::new(
        &nm_address,
        "http",
        None,
        ConnectionMode::Short,
        HTTP_TIMEOUT,
    ) else {
        eprintln!("prestop: cannot build NodeManager client, exiting anyway");
        return 0;
    };
    let Ok(response) = client.post("/node-manager/pause", &json!({})) else {
        eprintln!("prestop: terminate request failed, exiting anyway");
        return 0;
    };
    let Some(targets) = response
        .get("engine_metrics_targets")
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|items| !items.is_empty())
    else {
        eprintln!("prestop: no engine_metrics_targets in pause response, exiting");
        return 0;
    };
    let engine_type = get_engine_type(&config, env);
    let tls = infer_tls(&config);
    wait_for_engine_drain(&targets, tls, &engine_type, &args);
    0
}

fn wait_for_engine_drain(
    targets: &[String],
    tls: Option<TlsMaterial>,
    engine_type: &str,
    args: &PrestopArgs,
) {
    let started = Instant::now();
    let max_wait = Duration::from_secs(u64::try_from(args.max_wait.max(0)).unwrap_or(0));
    let poll = Duration::from_secs(u64::try_from(args.poll_interval.max(0)).unwrap_or(0));
    while started.elapsed() < max_wait {
        let mut total_waiting = 0_i64;
        let mut total_running = 0_i64;
        let mut available = true;
        for target in targets {
            match engine_metrics(target, tls.clone(), engine_type) {
                Some((waiting, running)) => {
                    total_waiting += waiting;
                    total_running += running;
                }
                None => {
                    available = false;
                    break;
                }
            }
        }
        if available && total_waiting + total_running == 0 {
            eprintln!("prestop: all requests drained");
            return;
        }
        std::thread::sleep(poll);
    }
    eprintln!("prestop: timeout after {}s, stopping anyway", args.max_wait);
}

fn engine_metrics(target: &str, tls: Option<TlsMaterial>, engine_type: &str) -> Option<(i64, i64)> {
    let names = match engine_type {
        "vllm" => ("vllm:num_requests_waiting", "vllm:num_requests_running"),
        "sglang" => ("sglang:num_waiting_reqs", "sglang:num_running_reqs"),
        _ => return None,
    };
    let (address, path) = split_url(target)?;
    let client =
        SafeHttpsClient::new(&address, "http", tls, ConnectionMode::Short, HTTP_TIMEOUT).ok()?;
    let response = client
        .request_bytes("GET", &path, Vec::new(), "text/plain", "text/plain", &[])
        .ok()?;
    let text = response.text();
    let mut waiting = 0_i64;
    let mut running = 0_i64;
    let mut found_waiting = false;
    let mut found_running = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some(value) = metric_tail_value(line) else {
            continue;
        };
        let name = line
            .split('{')
            .next()
            .unwrap_or("")
            .split_whitespace()
            .next()
            .unwrap_or("");
        if name == names.0 {
            waiting += value;
            found_waiting = true;
        } else if name == names.1 {
            running += value;
            found_running = true;
        }
    }
    if !found_waiting || !found_running {
        return None;
    }
    Some((waiting, running))
}

fn metric_tail_value(line: &str) -> Option<i64> {
    let tail = line.split_whitespace().last()?;
    if !tail
        .chars()
        .all(|character| character.is_ascii_digit() || character == '.')
    {
        return None;
    }
    let value = tail.parse::<f64>().ok()?;
    Some(value as i64)
}

fn split_url(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let (address, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if address.is_empty() {
        return None;
    }
    Some((address.to_string(), path.to_string()))
}

fn inference_tls_config(config: &JsonValue) -> Option<&JsonValue> {
    let tls = get_path(config, "motor_deploy_config.tls_config.infer_tls_config")?;
    tls.is_object().then_some(tls)
}

fn infer_tls(config: &JsonValue) -> Option<TlsMaterial> {
    let tls = inference_tls_config(config)?;
    if !tls
        .get("enable_tls")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let read = |key: &str| {
        tls.get(key)
            .and_then(JsonValue::as_str)
            .filter(|value| !value.is_empty())
            .and_then(|path| fs::read(path).ok())
    };
    Some(TlsMaterial {
        ca_pem: read("ca_file")?,
        cert_pem: read("cert_file")?,
        key_pem: read("key_file")?,
        crl_pem: read("crl_file"),
    })
}

fn get_path<'a>(value: &'a JsonValue, path: &str) -> Option<&'a JsonValue> {
    let mut current = value;
    for key in path.split('.') {
        current = current.get(key)?;
    }
    Some(current)
}

fn load_config(env: &BTreeMap<String, String>) -> Option<JsonValue> {
    if let Some(config) = load_instance_config(env) {
        return config;
    }
    for base in [env.get("CONFIGMAP_PATH"), env.get("CONFIG_PATH")]
        .into_iter()
        .flatten()
        .filter(|value| !value.is_empty())
    {
        let path = Path::new(base);
        let file = if path.is_dir() {
            path.join("user_config.json")
        } else {
            path.to_path_buf()
        };
        if !file.exists() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let Ok(value) = JsonValue::parse(&text) else {
            continue;
        };
        if value.is_object() {
            return Some(value);
        }
    }
    eprintln!("prestop: user_config.json not found in any search path");
    None
}

/// `Some(None)` means "instance mode was detected but refused"; the caller
/// then treats the config as absent (Python `has_instance_config=True`).
#[allow(clippy::option_option)]
fn load_instance_config(env: &BTreeMap<String, String>) -> Option<Option<JsonValue>> {
    let config_dir = env.get("CONFIG_PATH").filter(|value| !value.is_empty())?;
    let marker_path = Path::new(config_dir).join("instance-ports.json");
    if fs::symlink_metadata(&marker_path).is_err() {
        return None;
    }
    let refuse = |message: &str| {
        eprintln!("prestop: refusing PreStop with an invalid instance config: {message}");
        Some(None)
    };
    let role = env.get("ROLE").map_or("", String::as_str);
    let index_text = env.get("INSTANCE_INDEX").map_or("0", String::as_str);
    if !matches!(role, "prefill" | "decode")
        || index_text.is_empty()
        || !index_text
            .chars()
            .all(|character| character.is_ascii_digit())
    {
        return refuse("invalid instance role or index");
    }
    let Ok(index) = index_text.parse::<i64>() else {
        return refuse("invalid instance index");
    };
    let Ok(text) = fs::read_to_string(&marker_path) else {
        return refuse("instance marker is unreadable");
    };
    let Ok(marker) = JsonValue::parse(&text) else {
        return refuse("instance marker is not JSON");
    };
    if !marker.is_object() {
        return refuse("instance marker must be an object");
    }
    if marker.get("role").and_then(JsonValue::as_str) != Some(role)
        || marker.get("index").and_then(JsonValue::as_i64) != Some(index)
    {
        return refuse("instance marker role/index does not match this Pod");
    }
    let expected = match fs::canonicalize(Path::new(config_dir).join("user_config.json")) {
        Ok(path) => path,
        Err(_) => return refuse("instance runtime config is missing"),
    };
    let effective = marker
        .get("effective_config")
        .and_then(JsonValue::as_str)
        .unwrap_or("");
    let effective_path = PathBuf::from(effective);
    if !effective_path.is_absolute()
        || fs::canonicalize(&effective_path).ok().as_deref() != Some(expected.as_path())
    {
        return refuse("instance marker config path does not match CONFIG_PATH");
    }
    let Ok(text) = fs::read_to_string(&expected) else {
        return refuse("instance runtime config is unreadable");
    };
    let Ok(config) = JsonValue::parse(&text) else {
        return refuse("instance runtime config is not JSON");
    };
    if !config.is_object() {
        return refuse("instance runtime config must be an object");
    }
    let key =
        format!("motor_engine_{role}_config.motor_nodemanger_config.api_config.node_manager_port");
    let port = get_path(&config, &key).and_then(JsonValue::as_i64);
    let Some(port) = port.filter(|value| (1024..=65535).contains(value)) else {
        return refuse("instance runtime config has no valid NodeManager port");
    };
    let marker_port = marker
        .get("ports")
        .and_then(|ports| ports.get("node_manager_port"))
        .and_then(JsonValue::as_i64);
    if marker_port != Some(port) {
        return refuse("instance marker port does not match the runtime config");
    }
    Some(Some(config))
}

fn get_nm_port(config: &JsonValue, env: &BTreeMap<String, String>) -> i64 {
    let role = env.get("ROLE").map_or("", String::as_str);
    if matches!(role, "prefill" | "decode") {
        if let Some(port) = get_path(
            config,
            &format!(
                "motor_engine_{role}_config.motor_nodemanger_config.api_config.node_manager_port"
            ),
        )
        .and_then(JsonValue::as_i64)
        .filter(|value| (1024..=65535).contains(value))
        {
            return port;
        }
    }
    for path in NM_PORT_PATHS {
        if let Some(port) = get_path(config, path)
            .and_then(JsonValue::as_i64)
            .filter(|value| (1024..=65535).contains(value))
        {
            return port;
        }
    }
    DEFAULT_NM_PORT
}

fn get_engine_type(config: &JsonValue, env: &BTreeMap<String, String>) -> String {
    let role = env
        .get("ROLE")
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    let mut sections: Vec<&str> = match role.as_str() {
        "prefill" => vec!["motor_engine_prefill_config"],
        "decode" => vec!["motor_engine_decode_config"],
        "union" | "both" => vec!["motor_engine_union_config"],
        _ => Vec::new(),
    };
    sections.extend([
        "motor_engine_union_config",
        "motor_engine_prefill_config",
        "motor_engine_decode_config",
    ]);
    for section_name in sections {
        if let Some(section) = config.get(section_name) {
            if let Some(engine) = section.get("engine_type").and_then(JsonValue::as_str) {
                let engine = engine.trim().to_lowercase();
                if !engine.is_empty() {
                    return engine;
                }
            }
        }
    }
    "vllm".to_string()
}

/// Replay every fixture row and print the p20 matrix markers.
#[must_use]
pub fn check_exit_matrix(fixture: &str) -> i32 {
    let text = match fs::read_to_string(fixture) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("motor-prestop: cannot read {fixture}: {error}");
            return 2;
        }
    };
    let Ok(document) = serde_json::from_str::<Json>(&text) else {
        eprintln!("motor-prestop: {fixture} is not valid JSON");
        return 2;
    };
    let Some(cases) = document.get("cases").and_then(Json::as_array) else {
        eprintln!("motor-prestop: {fixture} has no cases[]");
        return 2;
    };
    let sentinel = document
        .get("stub_sentinel")
        .and_then(Json::as_i64)
        .unwrap_or(-9999);
    let mut failures = 0_usize;
    for (index, case) in cases.iter().enumerate() {
        let id = case
            .get("id")
            .and_then(Json::as_str)
            .unwrap_or("<unnamed>")
            .to_string();
        let expect = case
            .get("expect_exit")
            .and_then(Json::as_i64)
            .unwrap_or_default();
        let routes = case
            .get("http")
            .and_then(Json::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| Route {
                        method: item
                            .get("method")
                            .and_then(Json::as_str)
                            .unwrap_or("GET")
                            .to_ascii_uppercase(),
                        path: item
                            .get("path")
                            .and_then(Json::as_str)
                            .unwrap_or("/")
                            .to_string(),
                        status: item
                            .get("status")
                            .and_then(Json::as_u64)
                            .and_then(|value| u16::try_from(value).ok())
                            .unwrap_or(200),
                        body: item
                            .get("body")
                            .and_then(Json::as_str)
                            .unwrap_or("")
                            .to_string(),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let stub = if routes.is_empty() {
            None
        } else {
            match StubServer::start(routes) {
                Ok(stub) => Some(stub),
                Err(error) => {
                    eprintln!("motor-prestop: cannot start stub for {id}: {error}");
                    return 2;
                }
            }
        };
        let stub_port = stub.as_ref().map_or(0, StubServer::port);
        let config_dir = temp_dir(index);
        if let Some(config) = case.get("config") {
            let mut config = config.clone();
            if stub_port != 0 {
                replace_sentinel(&mut config, sentinel, i64::from(stub_port));
            }
            let payload = format!(
                "{}\n",
                serde_json::to_string_pretty(&config).unwrap_or_else(|_| "{}".to_string())
            );
            if let Err(error) = fs::write(config_dir.join("user_config.json"), payload) {
                eprintln!("motor-prestop: cannot write config for {id}: {error}");
                return 2;
            }
        }
        if let Some(marker) = case.get("instance_marker") {
            let mut marker = marker.clone();
            if stub_port != 0 {
                replace_sentinel(&mut marker, sentinel, i64::from(stub_port));
            }
            let config_file = fs::canonicalize(config_dir.join("user_config.json"))
                .unwrap_or_else(|_| config_dir.join("user_config.json"));
            replace_string(&mut marker, "@config_path", &config_file.to_string_lossy());
            let payload = format!(
                "{}\n",
                serde_json::to_string_pretty(&marker).unwrap_or_else(|_| "{}".to_string())
            );
            if let Err(error) = fs::write(config_dir.join("instance-ports.json"), payload) {
                eprintln!("motor-prestop: cannot write instance marker for {id}: {error}");
                return 2;
            }
        }
        let env = matrix_env(case, &config_dir, stub_port);
        let argv = case
            .get("argv")
            .and_then(Json::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Json::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| vec!["--max-wait".to_string(), "1".to_string()]);
        let actual = run_argv(&argv, &env);
        if i64::from(actual) == expect {
            println!("P20_MATRIX_PRESTOP {id} expect={expect} actual={actual} ok");
        } else {
            println!("P20_MATRIX_PRESTOP {id} expect={expect} actual={actual} mismatch");
            failures += 1;
        }
        drop(stub);
        let _ = fs::remove_dir_all(&config_dir);
    }
    if failures == 0 {
        println!("P20_PRESTOP_MATRIX=ok");
        0
    } else {
        println!("P20_PRESTOP_MATRIX=failed cases={failures}");
        1
    }
}

fn matrix_env(case: &Json, config_dir: &Path, stub_port: u16) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(items) = case.get("env").and_then(Json::as_object) {
        for (key, value) in items {
            let text = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_string);
            let text = match text.as_str() {
                "@config_dir" => config_dir.to_string_lossy().into_owned(),
                "__STUB_PORT__" => stub_port.to_string(),
                _ => text,
            };
            env.insert(key.clone(), text);
        }
    }
    env
}

fn replace_sentinel(value: &mut Json, sentinel: i64, port: i64) {
    match value {
        Json::Number(number) if number.as_i64() == Some(sentinel) => {
            *number = serde_json::Number::from(port);
        }
        Json::Array(items) => {
            for item in items {
                replace_sentinel(item, sentinel, port);
            }
        }
        Json::Object(items) => {
            for item in items.values_mut() {
                replace_sentinel(item, sentinel, port);
            }
        }
        _ => {}
    }
}

fn replace_string(value: &mut Json, needle: &str, replacement: &str) {
    match value {
        Json::String(text) => *text = text.replace(needle, replacement),
        Json::Array(items) => {
            for item in items {
                replace_string(item, needle, replacement);
            }
        }
        Json::Object(items) => {
            for item in items.values_mut() {
                replace_string(item, needle, replacement);
            }
        }
        _ => {}
    }
}

fn temp_dir(index: usize) -> PathBuf {
    let path = std::env::temp_dir().join(format!("p20-prestop-{}-{index}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temp dir");
    path
}
