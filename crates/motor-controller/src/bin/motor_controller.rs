// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `bin/motor-controller` — Controller main chain entry (p8).
//!
//! Mirrors `motor/controller/main.py`: load the Controller configuration,
//! start the management API (and the observability API when enabled), then
//! serve until the process is stopped. The A8 dispatcher selects this binary
//! when `MOTOR_RUNTIME_CONTROLLER=rust`.

#![forbid(unsafe_code)]

use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use motor_config::controller::ControllerConfig;
use motor_controller::api::ApiRequest;
use motor_controller::runtime::{ControllerRuntime, RuntimeFlags};
use motor_controller::server::{serve_http, HttpResponse as RawHttp};
use serde_json::Value;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("motor-controller {VERSION}");
        return;
    }
    let _ = motor_sys::set_process_name("Controller");
    match run(&args) {
        Ok(()) => std::process::exit(0),
        Err(message) => {
            eprintln!("motor-controller: {message}");
            std::process::exit(1);
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let config_path = config_argument(args);
    let config = load_config(config_path.as_deref())?;
    let host = if config.api_config.controller_api_host.is_empty() {
        "127.0.0.1".to_string()
    } else {
        config.api_config.controller_api_host.clone()
    };
    let port = config.api_config.controller_api_port;
    let listener = TcpListener::bind(format!("{host}:{port}"))
        .map_err(|error| format!("cannot bind {host}:{port}: {error}"))?;

    let flags = RuntimeFlags {
        observability_enabled: config.observability_config.observability_enable,
        fault_tolerance_enabled: config.fault_tolerance_config.enable_fault_tolerance,
        dp_scale_down_enabled: config.fault_tolerance_config.enable_dp_scale_down,
        dp_scale_up_enabled: config.fault_tolerance_config.enable_dp_scale_up,
    };
    let runtime = Arc::new(Mutex::new(ControllerRuntime::new(flags)));

    // The observability API listens on its own port, matching the Python
    // Controller (`api_config.observability_api_port`). TLS on that listener
    // lands with the service layer (p17).
    if flags.observability_enabled {
        let observability_port = config.api_config.observability_api_port;
        if let Ok(listener) = TcpListener::bind(format!("{host}:{observability_port}")) {
            let observability_runtime = Arc::clone(&runtime);
            let observability_stop = Arc::new(AtomicBool::new(false));
            std::thread::Builder::new()
                .name("obs_api_server".to_string())
                .spawn(move || {
                    let mut handler = |request: &ApiRequest| -> RawHttp {
                        let Ok(mut runtime) = observability_runtime.lock() else {
                            return RawHttp::json(
                                500,
                                &serde_json::json!({"detail": "state lock poisoned"}),
                            );
                        };
                        let response = runtime.handle_observability(request);
                        RawHttp::from_service(&response)
                    };
                    let _ = serve_http(listener, observability_stop, &mut handler);
                })
                .map_err(|error| format!("cannot spawn observability API: {error}"))?;
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    let mut handler = |request: &ApiRequest| -> RawHttp {
        let Ok(mut runtime) = runtime.lock() else {
            return RawHttp::json(500, &serde_json::json!({"detail": "state lock poisoned"}));
        };
        let response = runtime.handle(request);
        RawHttp::from_api(&response)
    };
    serve_http(listener, stop, &mut handler)
        .map_err(|error| format!("controller API server stopped: {error}"))
}

fn config_argument(args: &[String]) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--config" || arg == "-c" {
            return iter.next().cloned();
        }
        if let Some(value) = arg.strip_prefix("--config=") {
            return Some(value.to_string());
        }
    }
    None
}

fn load_config(path: Option<&str>) -> Result<ControllerConfig, String> {
    let path = match path {
        Some(path) => Some(path.to_string()),
        None => motor_config::env::user_config_path().or_else(motor_config::env::config_path),
    };
    let raw = match path {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("cannot read config {path}: {error}"))?;
            serde_json::from_str::<Value>(&text)
                .map_err(|error| format!("invalid config {path}: {error}"))?
        }
        None => Value::Null,
    };
    ControllerConfig::from_json_value(&raw).map_err(|error| error.to_string())
}
