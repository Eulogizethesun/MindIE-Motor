// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `bin/motor-kv-shim` — launch one KV third-party payload (PLAN A36).
//!
//! Every Motor-side decision (kind, store config file, frozen `python3 -c`
//! literal, env offsets, process title) lives in the Rust launcher; the payload
//! process never imports a Motor module. `--print-argv` is a pure query: it
//! resolves the interpreter and prints the spec without spawning anything.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::process::Command;

use motor_config::node_manager::NodeManagerConfig;
use motor_node_manager::aux::kv_launcher::{build_spec, kind_for, KvShimKind, KvShimSpec, KINDS};
use serde_json::Value;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("motor-kv-shim {VERSION}");
        return;
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return;
    }
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(message) => {
            eprintln!("motor-kv-shim: {message}");
            std::process::exit(1);
        }
    }
}

fn print_help() {
    println!("motor-kv-shim — KV third-party payload launcher");
    println!(
        "usage: motor-kv-shim --kind <{}> [--config <user_config>] [--print-argv]",
        KINDS.join("|")
    );
}

fn run(args: &[String]) -> Result<i32, String> {
    let mut kind: Option<KvShimKind> = None;
    let mut config_override: Option<String> = None;
    let mut print_argv = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--kind" => {
                let Some(value) = args.get(index + 1) else {
                    return Err("--kind needs a value".to_string());
                };
                kind = Some(
                    value
                        .parse::<KvShimKind>()
                        .map_err(|error| error.to_string())?,
                );
                index += 2;
            }
            "--config" => {
                let Some(value) = args.get(index + 1) else {
                    return Err("--config needs a path".to_string());
                };
                config_override = Some(value.clone());
                index += 2;
            }
            "--print-argv" => {
                print_argv = true;
                index += 1;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let Some(kind) = kind else {
        return Err(format!("--kind is required (one of {})", KINDS.join(", ")));
    };
    let config = load_config(config_override.as_deref())?;
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let hardware_type = config.basic_config.hardware_type.clone();
    let resolved = kind_for(&config.kv_cache_store_config, &hardware_type)
        .map_err(|error| error.to_string())?;
    if resolved != kind {
        return Err(format!(
            "kind {kind} does not match the configured payload ({resolved})"
        ));
    }
    let spec = build_spec(kind, &config.kv_cache_store_config, &hardware_type, &env)
        .map_err(|error| error.to_string())?;
    if print_argv {
        println!("{}", spec_json(&spec));
        return Ok(0);
    }
    spec.write_config()
        .map_err(|error| format!("cannot write store config: {error}"))?;
    spawn(&spec)
}

fn load_config(path: Option<&str>) -> Result<NodeManagerConfig, String> {
    let path = path
        .map(ToOwned::to_owned)
        .or_else(motor_config::env::user_config_path)
        .or_else(motor_config::env::config_path);
    let raw = match path {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("cannot read config {path}: {error}"))?;
            serde_json::from_str::<Value>(&text)
                .map_err(|error| format!("invalid config {path}: {error}"))?
        }
        None => Value::Null,
    };
    NodeManagerConfig::from_json_value(&raw).map_err(|error| error.to_string())
}

fn spec_json(spec: &KvShimSpec) -> String {
    let mut object = serde_json::Map::new();
    object.insert(
        "kind".to_string(),
        Value::String(spec.kind.as_str().to_string()),
    );
    object.insert(
        "argv".to_string(),
        Value::Array(spec.argv.iter().cloned().map(Value::String).collect()),
    );
    object.insert(
        "env".to_string(),
        Value::Object(
            spec.env
                .iter()
                .map(|(key, value)| (key.clone(), Value::String(value.clone())))
                .collect(),
        ),
    );
    object.insert(
        "argv0".to_string(),
        spec.argv0.clone().map(Value::String).unwrap_or(Value::Null),
    );
    object.insert(
        "config_path".to_string(),
        spec.config_path
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    object.insert(
        "config_contents".to_string(),
        spec.config_contents
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    object.insert(
        "startup_grace_sec".to_string(),
        Value::from(spec.startup_grace_sec),
    );
    Value::Object(object).to_string()
}

fn spawn(spec: &KvShimSpec) -> Result<i32, String> {
    let Some((program, arguments)) = spec.argv.split_first() else {
        return Err("empty payload command".to_string());
    };
    let mut command = Command::new(program);
    command.args(arguments);
    command.env_clear();
    command.envs(&spec.env);
    #[cfg(unix)]
    if let Some(argv0) = &spec.argv0 {
        use std::os::unix::process::CommandExt as _;
        command.arg0(argv0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", spec.kind))?;
    let status = child
        .wait()
        .map_err(|error| format!("cannot wait for {}: {error}", spec.kind))?;
    Ok(status.code().unwrap_or(1))
}
