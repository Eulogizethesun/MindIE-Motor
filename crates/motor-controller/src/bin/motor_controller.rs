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

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use motor_config::controller::ControllerConfig;
use motor_config::coordinator::CoordinatorConfig;
use motor_controller::api::ApiRequest;
use motor_controller::assembler::PendingStart;
use motor_controller::event_pusher::EventPusher;
use motor_controller::observer::Observer;
use motor_controller::runtime::{ControllerRuntime, RuntimeFlags};
use motor_controller::server::{serve_http, HttpResponse as RawHttp};
use motor_controller::start_command::{HttpCoordinatorRefresh, StartCommandClient};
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
    let coordinator_config = load_coordinator_config(config_path.as_deref())
        .unwrap_or_else(|_| CoordinatorConfig::default());
    let host = if config.api_config.controller_api_host.is_empty() {
        "127.0.0.1".to_string()
    } else {
        config.api_config.controller_api_host.clone()
    };
    let port = config.api_config.controller_api_port;
    let listener = TcpListener::bind(format!("{host}:{port}"))
        .map_err(|error| format!("cannot bind {host}:{port}: {error}"))?;
    println!("motor-controller: serving http://{host}:{port}");

    let flags = RuntimeFlags {
        observability_enabled: config.observability_config.observability_enable,
        fault_tolerance_enabled: config.fault_tolerance_config.enable_fault_tolerance,
        dp_scale_down_enabled: config.fault_tolerance_config.enable_dp_scale_down,
        dp_scale_up_enabled: config.fault_tolerance_config.enable_dp_scale_up,
    };
    let runtime = Arc::new(Mutex::new(ControllerRuntime::new(flags)));
    // The pusher observes the same registry the API mutates: an assembled
    // instance becomes ACTIVE on its first heartbeat and the pusher then
    // queues the Coordinator `ADD`.
    let pusher = Arc::new(EventPusher::from_controller_config(&config, unix_now()));
    {
        let guard = runtime
            .lock()
            .map_err(|_| "controller runtime lock poisoned".to_string())?;
        let observer: Arc<dyn Observer> = pusher.clone();
        guard.manager.attach(observer);
    }
    let stop = Arc::new(AtomicBool::new(false));
    println!(
        "motor-controller: coordinator refresh target {}:{}",
        coordinator_config.api_config.coordinator_api_dns,
        coordinator_config.api_config.coordinator_api_mgmt_port
    );
    spawn_start_command_sender(&config, Arc::clone(&runtime), Arc::clone(&stop));
    spawn_event_consumer(
        &config,
        &coordinator_config,
        Arc::clone(&pusher),
        Arc::clone(&stop),
    );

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

    let mut handler = |request: &ApiRequest| -> RawHttp {
        let Ok(mut runtime) = runtime.lock() else {
            return RawHttp::json(500, &serde_json::json!({"detail": "state lock poisoned"}));
        };
        let response = runtime.handle(request);
        if request.path == "/controller/register" {
            println!(
                "motor-controller: register request -> status {} body {}",
                response.status, response.body
            );
            for (job_name, metadata) in &runtime.assembler.instances {
                println!(
                    "motor-controller: assembling job {job_name} status={:?} node_managers={} endpoints={} nnodes={}",
                    metadata.register_status,
                    metadata.instance.get_node_managers().len(),
                    metadata.instance.endpoints_num(),
                    metadata.nnodes
                );
            }
        }
        RawHttp::from_api(&response)
    };
    serve_http(listener, stop, &mut handler)
        .map_err(|error| format!("controller API server stopped: {error}"))
}

/// Spawn the start-command sender (`_start_commmand_sender`).
///
/// Periodically promotes fully registered instances and delivers the start
/// command to every NodeManager; the metadata is dropped only after the whole
/// set acknowledged (partial cross-node starts retry).
fn spawn_start_command_sender(
    config: &ControllerConfig,
    runtime: Arc<Mutex<ControllerRuntime>>,
    stop: Arc<AtomicBool>,
) {
    let client = StartCommandClient::new(config.mgmt_tls_config.clone());
    let retry_times = config.instance_config.send_cmd_retry_times.max(1);
    let retry_interval = Duration::from_secs(
        u64::try_from(config.instance_config.instance_assembler_cmd_send_interval)
            .unwrap_or(1)
            .max(1),
    );
    let spawned = std::thread::Builder::new()
        .name("controller_start_sender".to_string())
        .spawn(move || {
            start_command_loop(runtime, stop, client, retry_times, retry_interval);
        });
    if let Err(error) = spawned {
        eprintln!("motor-controller: cannot spawn the start-command sender: {error}");
    }
}

fn start_command_loop(
    runtime: Arc<Mutex<ControllerRuntime>>,
    stop: Arc<AtomicBool>,
    client: StartCommandClient,
    retry_times: i64,
    retry_interval: Duration,
) {
    let mut last_attempt: BTreeMap<String, Instant> = BTreeMap::new();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let promoted = {
            let Ok(mut guard) = runtime.lock() else {
                return;
            };
            guard.assemble_ready()
        };
        for job_name in promoted {
            println!(
                "motor-controller: instance {job_name} assembled and promoted to instance manager"
            );
        }
        let pending = {
            let Ok(guard) = runtime.lock() else {
                return;
            };
            guard.pending_start_jobs()
        };
        for pending_start in pending {
            if pending_start.attempts > 0
                && last_attempt
                    .get(&pending_start.job_name)
                    .is_some_and(|previous| previous.elapsed() < retry_interval)
            {
                continue;
            }
            let (all_ok, sent, total) = send_one(&client, &pending_start);
            last_attempt.insert(pending_start.job_name.clone(), Instant::now());
            let Ok(mut guard) = runtime.lock() else {
                return;
            };
            if all_ok {
                guard.complete_start(&pending_start.job_name);
                println!(
                    "motor-controller: start command sent for instance {} ({} node manager(s))",
                    pending_start.job_name, sent
                );
            } else if guard.fail_start(&pending_start.job_name, retry_times) {
                eprintln!(
                    "motor-controller: start command retries exhausted for instance {} \
                     ({sent}/{total} node manager(s) acknowledged)",
                    pending_start.job_name
                );
            } else {
                eprintln!(
                    "motor-controller: start command failed for instance {} ({sent}/{total}); \
                     retrying in {}s",
                    pending_start.job_name,
                    retry_interval.as_secs()
                );
            }
        }
    }
}

/// Deliver one instance's start command to every registered NodeManager.
fn send_one(client: &StartCommandClient, pending: &PendingStart) -> (bool, usize, usize) {
    let node_managers = pending.instance.get_node_managers().to_vec();
    let total = node_managers.len();
    let mut sent = 0usize;
    let mut all_ok = true;
    for (rank, node_manager) in node_managers.iter().enumerate() {
        let endpoints = pending.instance.endpoints.get(&node_manager.pod_ip);
        let Some(endpoints) = endpoints.filter(|endpoints| !endpoints.is_empty()) else {
            all_ok = false;
            continue;
        };
        let node_rank = if pending.nnodes > 1 {
            i64::try_from(rank).unwrap_or(0) % pending.nnodes.max(1)
        } else {
            i64::try_from(rank).unwrap_or(0)
        };
        if client.send(pending, node_manager, endpoints, node_rank) {
            sent += 1;
        } else {
            all_ok = false;
            eprintln!(
                "motor-controller: start command to {}:{} failed for instance {}",
                node_manager.pod_ip, node_manager.port, pending.job_name
            );
        }
    }
    if sent == 0 {
        all_ok = false;
    }
    // Cross-node PP/PCP requires every registered node manager to receive the
    // start; a partial send would leave a stage that never retries.
    if pending.nnodes > 1 && sent < total {
        all_ok = false;
    }
    (all_ok, sent, total)
}

/// Spawn the Coordinator event consumer (drains the pusher queue).
fn spawn_event_consumer(
    config: &ControllerConfig,
    coordinator_config: &CoordinatorConfig,
    pusher: Arc<EventPusher>,
    stop: Arc<AtomicBool>,
) {
    let sender = HttpCoordinatorRefresh::new(coordinator_config, config.mgmt_tls_config.clone());
    let spawned = std::thread::Builder::new()
        .name("controller_event_consumer".to_string())
        .spawn(move || {
            let mut sender = sender;
            while !stop.load(Ordering::Relaxed) {
                let outcomes = pusher.drain(&mut sender);
                if outcomes.is_empty() {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("motor-controller: cannot spawn the event consumer: {error}");
    }
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0)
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

/// Coordinator API view used by the instance-refresh pusher.
fn load_coordinator_config(path: Option<&str>) -> Result<CoordinatorConfig, String> {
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
    CoordinatorConfig::from_json_value(&raw).map_err(|error| error.to_string())
}
