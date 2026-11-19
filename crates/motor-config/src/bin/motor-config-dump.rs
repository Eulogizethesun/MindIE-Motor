// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-config-dump` — deterministic configuration dump used by the p3
//! parity gates.
//!
//! * `--corpus <dir>`: load every `*.json` in the directory through the
//!   Controller, Coordinator, NodeManager and engine-deploy models;
//! * `--emit-defaults`: emit the component default surface field-by-field;
//! * `--validate <file> --component <name>`: one config, reporting the
//!   rejection category on failure.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use motor_config::controller::ControllerConfig;
use motor_config::coordinator::CoordinatorConfig;
use motor_config::deploy::{DeployParallelConfig, EngineDeployConfig, HealthCheckConfig};
use motor_config::node_manager::NodeManagerConfig;
use motor_config::{
    etcd_config::EtcdConfig, logging_config::LoggingConfig,
    port_allocator_config::PortAllocatorConfig, standby_config::StandbyConfig,
    tls_config::TlsConfig,
};
use serde_json::{json, Map, Value};

fn usage() -> ! {
    eprintln!(
        "usage:\n  motor-config-dump --corpus <dir> [--role <role>]\n  motor-config-dump --emit-defaults\n  motor-config-dump --validate <file> --component <controller|coordinator|node_manager|deploy> [--role <role>]"
    );
    std::process::exit(64);
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn role_for(raw: &Value, override_role: Option<&str>) -> Option<String> {
    if let Some(role) = override_role {
        return Some(role.to_string());
    }
    let map = raw.as_object()?;
    for (key, role) in [
        ("motor_engine_prefill_config", "prefill"),
        ("motor_engine_decode_config", "decode"),
        ("motor_engine_union_config", "union"),
        ("motor_engine_encode_config", "encode"),
    ] {
        if map.contains_key(key) {
            return Some(role.to_string());
        }
    }
    None
}

struct RoleGuard {
    previous: Option<String>,
}

impl RoleGuard {
    fn set(role: Option<&str>) -> Self {
        let previous = std::env::var("ROLE").ok();
        if let Some(role) = role {
            std::env::set_var("ROLE", role);
        }
        Self { previous }
    }
}

impl Drop for RoleGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var("ROLE", value),
            None => std::env::remove_var("ROLE"),
        }
    }
}

fn corpus_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let entries = fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("json") && path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn dump_corpus(dir: &Path, override_role: Option<&str>) -> Result<Value, String> {
    let mut entries = Vec::new();
    for path in corpus_files(dir)? {
        let raw = read_json(&path)?;
        let role = role_for(&raw, override_role);
        let controller = ControllerConfig::from_json_value(&raw)
            .map_err(|error| format!("{} controller: {error}", path.display()))?;
        let coordinator = CoordinatorConfig::from_json_value(&raw)
            .map_err(|error| format!("{} coordinator: {error}", path.display()))?;
        let node_manager = {
            let _guard = RoleGuard::set(role.as_deref());
            NodeManagerConfig::from_json_value(&raw)
                .map_err(|error| format!("{} node_manager: {error}", path.display()))?
        };
        let deploy = match role.as_deref() {
            Some(role) => {
                let _guard = RoleGuard::set(Some(role));
                Some(
                    EngineDeployConfig::load(&raw, Some(role))
                        .map_err(|error| format!("{} deploy: {error}", path.display()))?,
                )
            }
            None => None,
        };
        let mut entry = Map::new();
        entry.insert(
            "path".to_string(),
            Value::String(
                path.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_string(),
            ),
        );
        entry.insert("role".to_string(), role.map_or(Value::Null, Value::String));
        entry.insert(
            "controller".to_string(),
            controller
                .to_json_value()
                .map_err(|error| error.to_string())?,
        );
        entry.insert(
            "coordinator".to_string(),
            coordinator
                .to_json_value()
                .map_err(|error| error.to_string())?,
        );
        entry.insert(
            "node_manager".to_string(),
            node_manager
                .to_json_value()
                .map_err(|error| error.to_string())?,
        );
        entry.insert(
            "deploy".to_string(),
            match deploy {
                Some(deploy) => serde_json::to_value(deploy).map_err(|error| error.to_string())?,
                None => Value::Null,
            },
        );
        entries.push(Value::Object(entry));
    }
    let mut root = Map::new();
    root.insert("files".to_string(), Value::from(entries.len()));
    root.insert("corpus".to_string(), Value::Array(entries));
    Ok(Value::Object(root))
}

fn emit_defaults() -> Result<Value, String> {
    let controller = ControllerConfig::default();
    let coordinator = CoordinatorConfig::default();
    let node_manager = NodeManagerConfig::default();
    let mut defaults = BTreeMap::new();
    defaults.insert(
        "controller".to_string(),
        controller
            .to_json_value()
            .map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "coordinator".to_string(),
        coordinator
            .to_json_value()
            .map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "node_manager".to_string(),
        node_manager
            .to_json_value()
            .map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "deploy_parallel_config".to_string(),
        serde_json::to_value(DeployParallelConfig::python_default())
            .map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "health_check_config".to_string(),
        serde_json::to_value(HealthCheckConfig::default()).map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "tls_config".to_string(),
        serde_json::to_value(TlsConfig::default()).map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "logging_config".to_string(),
        serde_json::to_value(LoggingConfig::default()).map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "etcd_config".to_string(),
        serde_json::to_value(EtcdConfig::default()).map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "standby_config".to_string(),
        serde_json::to_value(StandbyConfig::default()).map_err(|error| error.to_string())?,
    );
    defaults.insert(
        "port_allocator_config".to_string(),
        serde_json::to_value(PortAllocatorConfig::default()).map_err(|error| error.to_string())?,
    );
    Ok(Value::Object(defaults.into_iter().collect()))
}

fn validate_one(file: &Path, component: &str, role: Option<&str>) -> Result<(), (String, String)> {
    let raw = read_json(file).map_err(|error| ("type".to_string(), error))?;
    let role = role_for(&raw, role);
    let _guard = RoleGuard::set(role.as_deref());
    let result: Result<(), motor_config::ConfigError> = match component {
        "controller" => ControllerConfig::from_json_value(&raw).map(|_| ()),
        "coordinator" => CoordinatorConfig::from_json_value(&raw).map(|_| ()),
        "node_manager" => NodeManagerConfig::from_json_value(&raw).map(|_| ()),
        "deploy" => EngineDeployConfig::load(&raw, role.as_deref()).map(|_| ()),
        other => return Err(("other".to_string(), format!("unknown component: {other}"))),
    };
    result.map_err(|error| (error.category().as_str().to_string(), error.to_string()))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut corpus: Option<String> = None;
    let mut validate: Option<String> = None;
    let mut component: Option<String> = None;
    let mut role: Option<String> = None;
    let mut emit_defaults_flag = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--corpus" => {
                index += 1;
                corpus = args.get(index).cloned();
            }
            "--emit-defaults" => emit_defaults_flag = true,
            "--validate" => {
                index += 1;
                validate = args.get(index).cloned();
            }
            "--component" => {
                index += 1;
                component = args.get(index).cloned();
            }
            "--role" => {
                index += 1;
                role = args.get(index).cloned();
            }
            "--help" | "-h" => usage(),
            other => {
                eprintln!("motor-config-dump: unknown argument {other}");
                usage();
            }
        }
        index += 1;
    }
    let output = if let Some(dir) = corpus {
        dump_corpus(Path::new(&dir), role.as_deref())
    } else if emit_defaults_flag {
        emit_defaults()
    } else if let Some(file) = validate {
        let Some(component) = component else {
            usage();
        };
        match validate_one(Path::new(&file), &component, role.as_deref()) {
            Ok(()) => {
                println!("{}", json!({"ok": true, "component": component}));
                return ExitCode::SUCCESS;
            }
            Err((category, message)) => {
                eprintln!("error-category:{category}");
                eprintln!("{message}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        usage();
    };
    match output {
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("motor-config-dump: {message}");
            ExitCode::FAILURE
        }
    }
}
