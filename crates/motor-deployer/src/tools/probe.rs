// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Pod probe (`examples/deployer/probe/probe.py`), PLAN §p20 细节.
//!
//! The exit code **is** the Kubernetes verdict, so the reference semantics are
//! ported literally: argv/config validation, the engine→`node_manager` role
//! alias, the kv-store `/livez`→`/health` fallback, and the fixed timeouts.
//!
//! `--check-exit-matrix <fixture>` replays every row through the same `run`
//! function the Pod calls; each row drives a real loopback HTTP stub so the
//! 200/404/503 branches are exercised instead of mocked.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use motor_rt::http::{ConnectionMode, SafeHttpsClient};
use motor_rt::tls::TlsMaterial;
use serde_json::Value as Json;

use crate::json::JsonValue;
use crate::tools::stub::{Route, StubServer};

/// Valid `argv[1]` roles (Python `ROLE_CONFIG_PATHS`).
pub const ROLES: [&str; 6] = [
    "controller",
    "coordinator",
    "union",
    "prefill",
    "decode",
    "kv_store",
];

/// Valid probe types (Python `PROBE_URLS`).
pub const PROBE_TYPES: [&str; 3] = ["startup", "readiness", "liveness"];

const MGMT_TLS_CONFIG: &str = "mgmt_tls_config";
const ENGINE_ROLES: [&str; 3] = ["union", "prefill", "decode"];
const KV_STORE_ROLE: &str = "kv_store";
const TIMEOUT: Duration = Duration::from_secs(600);
const KV_STORE_HTTP_TIMEOUT: Duration = Duration::from_secs(3);
const KV_STORE_LIVEZ_PATH: &str = "/livez";
const KV_STORE_HEALTH_FALLBACK_PATH: &str = "/health";

/// Run a probe from a raw argv slice (the Pod entry point).
#[must_use]
pub fn run_argv(args: &[String], env: &BTreeMap<String, String>) -> i32 {
    if args.len() != 2 {
        eprintln!("probe: usage: probe.py <role> <probe_type>");
        return 1;
    }
    run(&args[0], &args[1], env)
}

/// Run one probe and return the process exit code (0 = healthy).
#[must_use]
pub fn run(role: &str, probe_type: &str, env: &BTreeMap<String, String>) -> i32 {
    if !ROLES.contains(&role) {
        eprintln!("probe: invalid role: {role}");
        return 1;
    }
    if !PROBE_TYPES.contains(&probe_type) {
        eprintln!("probe: invalid probe type: {probe_type}");
        return 1;
    }
    let Some(pod_ip) = env.get("POD_IP").filter(|value| !value.is_empty()) else {
        eprintln!("probe: POD_IP environment variable not set");
        return 1;
    };
    let Some(config_path) = env.get("CONFIG_PATH").filter(|value| !value.is_empty()) else {
        eprintln!("probe: CONFIG_PATH environment variable not set");
        return 1;
    };
    let Ok(user_config) = read_user_config(config_path) else {
        eprintln!("probe: failed to load user config from {config_path}");
        return 1;
    };
    let Ok(config) = role_config(&user_config, role) else {
        eprintln!("probe: failed to resolve role config for {role}");
        return 1;
    };

    let effective_role = if ENGINE_ROLES.contains(&role) {
        "node_manager"
    } else {
        role
    };

    let port = if effective_role == KV_STORE_ROLE {
        let backend = env
            .get("KV_STORE_BACKEND")
            .map(String::as_str)
            .unwrap_or("");
        if !backend.is_empty() && backend != "memcache" {
            eprintln!("probe: kv_store backend={backend} has no /livez, skip HTTP probe");
            return 0;
        }
        config_port(&config, "metrics_port", 50090)
    } else {
        let key = match effective_role {
            "controller" => "api_config.controller_api_port",
            "coordinator" => "api_config.coordinator_api_mgmt_port",
            "node_manager" => "api_config.node_manager_port",
            _ => {
                eprintln!("probe: unknown role: {effective_role}");
                return 1;
            }
        };
        let (api, field) = match key.split_once('.') {
            Some(parts) => parts,
            None => return 1,
        };
        config
            .get(api)
            .and_then(|value| value.get(field))
            .and_then(JsonValue::as_i64)
            .filter(|value| (1024..=65535).contains(value))
            .unwrap_or_else(|| default_port(effective_role))
    };
    if port < 0 {
        eprintln!("probe: failed to resolve port");
        return 1;
    }

    let path = probe_url(effective_role, probe_type);
    let timeout = if effective_role == KV_STORE_ROLE {
        KV_STORE_HTTP_TIMEOUT
    } else {
        TIMEOUT
    };
    let address = motor_rt::net::format_address(pod_ip, port);
    let tls = match tls_material(&config) {
        Ok(tls) => tls,
        Err(message) => {
            eprintln!("probe: {message}");
            return 1;
        }
    };
    let success = if effective_role == KV_STORE_ROLE {
        probe_kv_store(&address, tls, timeout)
    } else {
        http_status(&address, path, tls, timeout) == Some(200)
    };
    if success {
        eprintln!("probe: service is healthy ({role}/{probe_type})");
        0
    } else {
        eprintln!("probe: service is not healthy ({role}/{probe_type})");
        1
    }
}

fn default_port(role: &str) -> i64 {
    match role {
        "controller" | "coordinator" | "node_manager" => 1026,
        "kv_store" => 50090,
        _ => -1,
    }
}

fn config_port(config: &JsonValue, key: &str, default: i64) -> i64 {
    config
        .get(key)
        .and_then(JsonValue::as_i64)
        .filter(|value| (1024..=65535).contains(value))
        .unwrap_or(default)
}

fn probe_url(role: &str, probe_type: &str) -> &'static str {
    if role == KV_STORE_ROLE {
        return KV_STORE_LIVEZ_PATH;
    }
    if role == "node_manager" {
        return match probe_type {
            "readiness" => "/readiness",
            _ => "/node-manager/status",
        };
    }
    match probe_type {
        "startup" => "/startup",
        "readiness" => "/readiness",
        _ => "/liveness",
    }
}

fn probe_kv_store(address: &str, tls: Option<TlsMaterial>, timeout: Duration) -> bool {
    match http_status(address, KV_STORE_LIVEZ_PATH, tls.clone(), timeout) {
        Some(200) => true,
        Some(404) => {
            eprintln!("probe: kv_store /livez returned 404, probing /health");
            http_status(address, KV_STORE_HEALTH_FALLBACK_PATH, tls, timeout) == Some(200)
        }
        _ => false,
    }
}

fn http_status(
    address: &str,
    path: &str,
    tls: Option<TlsMaterial>,
    timeout: Duration,
) -> Option<u16> {
    let client = SafeHttpsClient::new(address, "http", tls, ConnectionMode::Short, timeout).ok()?;
    client.get_status(path).ok()
}

fn tls_material(config: &JsonValue) -> Result<Option<TlsMaterial>, String> {
    let Some(mgmt) = config.get(MGMT_TLS_CONFIG) else {
        return Ok(None);
    };
    if !mgmt
        .get("enable_tls")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
    {
        return Ok(None);
    }
    if mgmt
        .get("passwd_file")
        .and_then(JsonValue::as_str)
        .is_some_and(|value| !value.is_empty())
    {
        return Err("encrypted TLS client keys (passwd_file) are not supported".to_string());
    }
    let read = |key: &str| -> Result<Vec<u8>, String> {
        let path = mgmt
            .get(key)
            .and_then(JsonValue::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("mgmt_tls_config.{key} is required when enable_tls is true"))?;
        fs::read(path).map_err(|error| format!("cannot read {key} {path}: {error}"))
    };
    Ok(Some(TlsMaterial {
        ca_pem: read("ca_file")?,
        cert_pem: read("cert_file")?,
        key_pem: read("key_file")?,
        crl_pem: None,
    }))
}

fn read_user_config(config_path: &str) -> Result<JsonValue, String> {
    let path = Path::new(config_path);
    let file = if path.is_dir() {
        path.join("user_config.json")
    } else {
        path.to_path_buf()
    };
    let text = fs::read_to_string(&file).map_err(|error| error.to_string())?;
    let value = JsonValue::parse(&text).map_err(|error| error.to_string())?;
    if !value.is_object() {
        return Err("user config is not a JSON object".to_string());
    }
    Ok(value)
}

fn role_config(user_config: &JsonValue, role: &str) -> Result<JsonValue, String> {
    let key = match role {
        "controller" => "motor_controller_config",
        "coordinator" => "motor_coordinator_config",
        "kv_store" => "kv_cache_store_config",
        "union" => "motor_engine_union_config.motor_nodemanger_config",
        "prefill" => "motor_engine_prefill_config.motor_nodemanger_config",
        "decode" => "motor_engine_decode_config.motor_nodemanger_config",
        _ => return Err(format!("invalid role: {role}")),
    };
    let mut config = match get_path(user_config, key) {
        Some(value) if value.is_object() => value.clone(),
        _ => user_config.clone(),
    };
    let mgmt = get_path(
        user_config,
        "motor_deploy_config.tls_config.mgmt_tls_config",
    );
    if let Some(mgmt) = mgmt {
        if mgmt.is_object() && config.get(MGMT_TLS_CONFIG).is_none() {
            config.set(MGMT_TLS_CONFIG, mgmt.clone());
        }
    }
    Ok(config)
}

fn get_path<'a>(value: &'a JsonValue, path: &str) -> Option<&'a JsonValue> {
    let mut current = value;
    for key in path.split('.') {
        current = current.get(key)?;
    }
    Some(current)
}

/// Replay every fixture row and print the p20 matrix markers.
///
/// # Panics
/// Panics only when the fixture is structurally unusable (not a JSON object,
/// missing `cases`), which is a fixture defect and must fail loudly.
#[must_use]
pub fn check_exit_matrix(fixture: &str) -> i32 {
    let text = match fs::read_to_string(fixture) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("motor-probe: cannot read {fixture}: {error}");
            return 2;
        }
    };
    let Ok(document) = serde_json::from_str::<Json>(&text) else {
        eprintln!("motor-probe: {fixture} is not valid JSON");
        return 2;
    };
    let Some(cases) = document.get("cases").and_then(Json::as_array) else {
        eprintln!("motor-probe: {fixture} has no cases[]");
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
                    eprintln!("motor-probe: cannot start stub for {id}: {error}");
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
            let mode = case
                .get("config_mode")
                .and_then(Json::as_str)
                .unwrap_or("file");
            let payload = match mode {
                "invalid_json" => "{not json".to_string(),
                "non_object" => "[1, 2]".to_string(),
                _ => format!(
                    "{}\n",
                    serde_json::to_string_pretty(&config).unwrap_or_else(|_| "{}".to_string())
                ),
            };
            if mode != "absent" {
                if let Err(error) = fs::write(config_dir.join("user_config.json"), payload) {
                    eprintln!("motor-probe: cannot write config for {id}: {error}");
                    return 2;
                }
            }
        } else if case
            .get("config_mode")
            .and_then(Json::as_str)
            .is_none_or(|mode| mode == "file")
        {
            let _ = fs::write(config_dir.join("user_config.json"), "{}\n");
        }
        let env = matrix_env(case, &config_dir, stub_port);
        let actual = match case.get("argv").and_then(Json::as_array) {
            Some(argv) => {
                let argv = argv
                    .iter()
                    .filter_map(Json::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>();
                run_argv(&argv, &env)
            }
            None => {
                let role = case.get("role").and_then(Json::as_str).unwrap_or("");
                let probe_type = case.get("probe_type").and_then(Json::as_str).unwrap_or("");
                run(role, probe_type, &env)
            }
        };
        if i64::from(actual) == expect {
            println!("P20_MATRIX_PROBE {id} expect={expect} actual={actual} ok");
        } else {
            println!("P20_MATRIX_PROBE {id} expect={expect} actual={actual} mismatch");
            failures += 1;
        }
        drop(stub);
        let _ = fs::remove_dir_all(&config_dir);
    }
    if failures == 0 {
        println!("P20_PROBE_MATRIX=ok");
        0
    } else {
        println!("P20_PROBE_MATRIX=failed cases={failures}");
        1
    }
}

fn matrix_env(case: &Json, config_dir: &Path, stub_port: u16) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(items) = case.get("env").and_then(Json::as_object) {
        for (key, value) in items {
            let text = match value.as_str() {
                Some(text) => text.to_string(),
                None => value.to_string(),
            };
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

fn temp_dir(index: usize) -> PathBuf {
    let path = std::env::temp_dir().join(format!("p20-probe-{}-{index}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temp dir");
    path
}
