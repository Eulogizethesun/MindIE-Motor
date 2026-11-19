// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `bin/motor-node-manager` — NodeManager main chain entry.
//!
//! Mirrors `motor/node_manager/main.py`: load the NodeManager configuration,
//! start the management API, then run the daemon loop until SIGTERM/SIGINT or
//! `/node-manager/stop`. The native engine service (p6 batch 2) attaches to
//! the same daemon and management API.

#![forbid(unsafe_code)]

use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use motor_config::node_manager::NodeManagerConfig;
use motor_rt::app::{AppCore, StdinLines};
use motor_rt::app::{Application, Module};
use motor_rt::http::ConnectionMode;
use motor_types::StartCmdMsg;
use serde_json::{Map, Value};

use motor_node_manager::api_ready::ApiReadyGate;
use motor_node_manager::api_server::{serve_http, NodeManagerPorts};
use motor_node_manager::controller_client::{
    is_controller_restarted_error, ControllerClient, HttpControllerTransport,
};
use motor_node_manager::daemon::{Daemon, RestartError, SuicideArbiter, SuicideConfig};
use motor_node_manager::endpoint_state::HeartbeatState;
use motor_node_manager::register::RegisterState;

#[cfg(feature = "aux")]
use std::collections::BTreeMap;

#[cfg(feature = "aux")]
use motor_node_manager::aux::engine_ft::{
    ApplyPorts, DaemonGuard, EngineFtConfig, EngineFtManager, HttpEngineFtProbe,
};
#[cfg(feature = "aux")]
use motor_node_manager::aux::kv_launcher::{
    build_spec as build_kv_shim_spec, kind_for as kv_shim_kind_for, STARTUP_GRACE_SEC,
};
#[cfg(feature = "aux")]
use motor_node_manager::aux::kv_shim::KvShimSupervisor;
#[cfg(feature = "aux")]
use motor_node_manager::aux::yuanrong::{StdWorkerProbe, YuanrongParams, YuanrongService};
#[cfg(feature = "aux")]
use motor_node_manager::supervisor::{CommandSpec, StdProcessSpawner};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);

struct RuntimePorts {
    config: NodeManagerConfig,
    register: RegisterState,
    heartbeat: HeartbeatState,
    daemon: Daemon,
    app: AppCore,
    #[cfg(feature = "aux")]
    ft: EngineFtManager,
    #[cfg(feature = "aux")]
    ft_probe: HttpEngineFtProbe,
    #[cfg(feature = "aux")]
    fault_sink: ControllerClient<HttpControllerTransport>,
    #[cfg(feature = "aux")]
    kv_shim: Option<KvShimSupervisor<StdProcessSpawner>>,
    #[cfg(feature = "aux")]
    kv_shim_spec: Option<CommandSpec>,
    #[cfg(feature = "aux")]
    yuanrong: Option<YuanrongService<StdProcessSpawner, StdWorkerProbe>>,
}

impl NodeManagerPorts for RuntimePorts {
    fn parse_start_cmd(&mut self, message: &StartCmdMsg) -> bool {
        let accepted = self.register.parse_start_cmd(message, &self.config, false);
        if accepted {
            self.daemon.set_instance_id(message.instance_id);
            self.daemon.clear_reported_dead_pids();
        }
        accepted
    }

    fn pull_engine(&mut self, message: &StartCmdMsg) -> Result<(), String> {
        // p6 batch 1: the native engine service is not wired yet. The endpoint
        // facts the heartbeat/heartbeat gate consume are still updated, so the
        // management API contract and readiness semantics are live.
        #[cfg(feature = "aux")]
        self.ft.start(&message.endpoints, Some(message.instance_id));
        self.heartbeat.update_endpoint(message);
        Ok(())
    }

    fn pull_kv_store(&mut self) -> Result<(), String> {
        // p7: the KV payload is a third-party process started by the Rust
        // launcher; no Motor Python module is imported.
        #[cfg(feature = "aux")]
        {
            if let Some(yuanrong) = self.yuanrong.as_mut() {
                return yuanrong.pull(std::time::Instant::now());
            }
            if let (Some(supervisor), Some(spec)) =
                (self.kv_shim.as_mut(), self.kv_shim_spec.as_ref())
            {
                supervisor.start(spec).map(|_| ())?;
            }
        }
        Ok(())
    }

    fn stop_daemon(&mut self) {
        self.daemon.stop_all();
    }

    fn request_self_terminate(&mut self) {
        let app = self.app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            app.request_stop();
        });
    }

    fn restart_engine(&mut self, instance_id: Option<i64>) -> Result<(), RestartError> {
        let freeze_seconds = self.config.fault_tolerance_config.engine_restart_freeze_sec;
        let params = self.register.get_restart_params();
        let params = self.daemon.begin_engine_restart(
            instance_id,
            params,
            freeze_seconds,
            Instant::now(),
        )?;
        // p6 batch 1: no engine service to relaunch. Undo the guard and report
        // the missing engine as an unexpected failure (HTTP 500), matching the
        // Python `RuntimeError("native engine service is unavailable")`.
        let _ = params;
        self.daemon.abort_engine_restart();
        Err(RestartError::Other(
            "native engine service is unavailable".to_string(),
        ))
    }

    fn abort_engine_restart(&mut self) {
        self.daemon.abort_engine_restart();
    }

    fn snapshot_restore_in_progress(&self) -> bool {
        false
    }

    fn pause_endpoints(&mut self) -> Vec<String> {
        self.heartbeat.pause_all_endpoints();
        Vec::new()
    }

    fn resume_endpoints(&mut self) {
        self.heartbeat.resume_all_endpoints();
    }

    fn endpoints_normal(&self) -> bool {
        self.heartbeat.check_all_endpoints_normal()
    }

    fn endpoints_recovering(&self) -> bool {
        self.heartbeat.check_all_endpoints_recovering()
    }

    fn started_after_restore(&self) -> bool {
        self.heartbeat.is_started_after_restore()
    }

    fn ft_proxy_enabled(&self) -> bool {
        self.config
            .fault_tolerance_config
            .enable_dp_scale_down_proxy
    }

    fn ft_status(&mut self, endpoint_ids: &[i64]) -> Result<Value, String> {
        #[cfg(feature = "aux")]
        {
            let snapshot = self.ft.query(
                endpoint_ids,
                &mut self.ft_probe,
                &mut self.fault_sink,
                std::time::Instant::now(),
            )?;
            serde_json::to_value(snapshot).map_err(|error| error.to_string())
        }
        #[cfg(not(feature = "aux"))]
        {
            let _ = endpoint_ids;
            Err("engine FT manager is unavailable".to_string())
        }
    }

    fn ft_apply(
        &mut self,
        endpoint_ids: &[i64],
        instruction: &str,
        params: &Map<String, Value>,
        request_id: &str,
    ) -> Result<(), String> {
        #[cfg(feature = "aux")]
        {
            let ports = ApplyPorts {
                dp_store_port: self.config.basic_config.parallel_config.dp_master_port,
                coord_store_port: if self.config.fault_tolerance_config.enable_dp_scale_up {
                    Some(self.config.basic_config.coord_store_port)
                } else {
                    None
                },
            };
            self.ft.apply(
                endpoint_ids,
                instruction,
                params,
                request_id,
                ports,
                &mut self.ft_probe,
            )
        }
        #[cfg(not(feature = "aux"))]
        {
            let _ = (endpoint_ids, instruction, params, request_id);
            Err("engine FT manager is unavailable".to_string())
        }
    }

    fn ft_guard(&mut self, request_id: Option<&str>, lease_sec: Option<f64>) -> Result<(), String> {
        #[cfg(feature = "aux")]
        {
            let mut guard = DaemonGuard {
                daemon: &mut self.daemon,
            };
            self.ft.guard(
                request_id.unwrap_or(""),
                lease_sec.unwrap_or(0.0),
                &mut guard,
            )
        }
        #[cfg(not(feature = "aux"))]
        {
            let _ = (request_id, lease_sec);
            Err("engine FT manager is unavailable".to_string())
        }
    }

    fn ft_finalize(
        &mut self,
        request_id: Option<&str>,
        retired_endpoint_ids: &[i64],
        commit: bool,
        dp_master_rank: Option<i64>,
    ) -> Result<(), String> {
        #[cfg(feature = "aux")]
        {
            let Some(request_id) = request_id.filter(|value| !value.is_empty()) else {
                return Err("finalize request_id must be a non-empty string".to_string());
            };
            self.daemon
                .finalize_engine_ft_transaction(
                    request_id,
                    retired_endpoint_ids,
                    commit,
                    dp_master_rank,
                    &mut self.heartbeat,
                    &mut self.ft,
                )
                .map_err(|error| error.to_string())
        }
        #[cfg(not(feature = "aux"))]
        {
            let _ = (request_id, retired_endpoint_ids, commit, dp_master_rank);
            Err("engine FT manager is unavailable".to_string())
        }
    }

    fn ft_kill_workers(&mut self, endpoint_ids: &[i64]) -> Result<Value, String> {
        // No engine service owns workers yet (engine spawn lands with the
        // native-engine wiring); report the requested ranks and an empty kill
        // set, like the Python fallback when no workers are found.
        Ok(serde_json::json!({
            "endpoint_ids": endpoint_ids,
            "killed_pids": [],
        }))
    }
}

struct ApiServerModule {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Module for ApiServerModule {
    fn stop(&mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        Ok(())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("motor-node-manager {VERSION}");
        return;
    }
    let _ = motor_sys::set_process_name("NodeManager");
    match run() {
        Ok(code) => std::process::exit(code),
        Err(message) => {
            eprintln!("motor-node-manager: {message}");
            std::process::exit(1);
        }
    }
}

fn run() -> Result<i32, String> {
    let config = load_config()?;
    let controller_config = load_controller_config().unwrap_or_default();
    // The controller client is owned by the worker loops, not by the shared
    // management-API state: a slow/unreachable Controller must never block a
    // readiness probe or a start command on the ports mutex.
    let worker_controller = ControllerClient::new(HttpControllerTransport::from_configs(
        &controller_config,
        &config,
        ConnectionMode::Long,
        HEARTBEAT_TIMEOUT,
    ));
    let suicide = SuicideConfig {
        threshold: 5,
        interval_seconds: config.basic_config.heartbeat_interval_seconds as f64,
        restart_managed: config
            .fault_tolerance_config
            .effective_container_restart_managed(),
    };
    let mut application = Application::new(Duration::from_secs_f64(
        config.basic_config.daemon_loop_interval,
    ));
    let ready = Arc::new(ApiReadyGate::new());
    let host = config
        .api_config
        .pod_ip
        .clone()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let port = config.api_config.node_manager_port;
    let listener = TcpListener::bind(format!("{host}:{port}"))
        .map_err(|error| format!("cannot bind {host}:{port}: {error}"))?;
    #[cfg(feature = "aux")]
    let fault_sink = ControllerClient::new(HttpControllerTransport::from_configs(
        &controller_config,
        &config,
        ConnectionMode::Long,
        HEARTBEAT_TIMEOUT,
    ));
    let ports = Arc::new(Mutex::new(RuntimePorts {
        config: config.clone(),
        register: RegisterState::new(),
        heartbeat: HeartbeatState::new(),
        daemon: Daemon::new(Vec::new(), SuicideArbiter::new(suicide)),
        app: application.core(),
        #[cfg(feature = "aux")]
        ft: EngineFtManager::new(EngineFtConfig::from_node_manager_config(&config)),
        #[cfg(feature = "aux")]
        ft_probe: HttpEngineFtProbe,
        #[cfg(feature = "aux")]
        fault_sink,
        #[cfg(feature = "aux")]
        kv_shim: kv_shim_supervisor(&config),
        #[cfg(feature = "aux")]
        kv_shim_spec: kv_shim_command(&config),
        #[cfg(feature = "aux")]
        yuanrong: yuanrong_service(&config),
    }));
    let stop = Arc::new(AtomicBool::new(false));
    let server_ports = Arc::clone(&ports);
    let server_stop = Arc::clone(&stop);
    let server_ready = Arc::clone(&ready);
    let handle = std::thread::Builder::new()
        .name("nm_api_server".to_string())
        .spawn(move || {
            if let Err(error) = serve_http(listener, server_ports, server_stop, server_ready) {
                tracing::error!("NodeManager API server stopped: {error}");
            }
        })
        .map_err(|error| format!("cannot spawn API server: {error}"))?;
    application.add_module(
        "NodeManagerAPI",
        ApiServerModule {
            stop: Arc::clone(&stop),
            handle: Some(handle),
        },
    );
    let worker_ports = Arc::clone(&ports);
    let worker_stop = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("node_manager_workers".to_string())
        .spawn(move || worker_loops(worker_ports, worker_controller, worker_stop))
        .map_err(|error| format!("cannot spawn worker loops: {error}"))?;
    let code = application.run(&mut StdinLines::new(), || {});
    stop.store(true, Ordering::Relaxed);
    tracing::info!("NodeManager exit_code: {code}");
    Ok(code)
}

fn worker_loops(
    ports: Arc<Mutex<RuntimePorts>>,
    mut controller: ControllerClient<HttpControllerTransport>,
    stop: Arc<AtomicBool>,
) {
    let mut register_delay = Duration::from_secs(2);
    while !stop.load(Ordering::Relaxed) {
        let message = {
            let Ok(guard) = ports.lock() else {
                return;
            };
            if guard.register.is_working {
                break;
            }
            guard.register.build_register_msg(&guard.config)
        };
        if let Some(message) = message {
            if controller.register(&message) {
                break;
            }
        }
        std::thread::sleep(register_delay);
        register_delay = (register_delay * 2).min(Duration::from_secs(32));
    }
    let heartbeat_interval = {
        let Ok(guard) = ports.lock() else {
            return;
        };
        Duration::from_secs(guard.config.basic_config.heartbeat_interval_seconds.max(1) as u64)
    };
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(heartbeat_interval);
        let built = {
            let Ok(guard) = ports.lock() else {
                return;
            };
            if guard.heartbeat.instance_id() <= 0 || guard.heartbeat.job_name().is_empty() {
                continue;
            }
            let pod_ip = guard.config.api_config.pod_ip.clone().unwrap_or_default();
            Some((
                guard.heartbeat.heartbeat_message(&pod_ip),
                guard.register.build_reregister_msg(&guard.config),
            ))
        };
        let Some((heartbeat, re_register)) = built else {
            continue;
        };
        match controller.report_heartbeat(&heartbeat) {
            Ok(()) => {}
            Err(error) if is_controller_restarted_error(&error) => {
                if let Some(re_register) = re_register {
                    let _ = controller.reregister(&re_register);
                }
            }
            Err(error) => tracing::warn!("heartbeat report failed: {error}"),
        }
    }
}

#[cfg(feature = "aux")]
fn kv_shim_supervisor(config: &NodeManagerConfig) -> Option<KvShimSupervisor<StdProcessSpawner>> {
    let kv = &config.kv_cache_store_config;
    if !kv.enable {
        return None;
    }
    let grace = Duration::from_secs_f64(STARTUP_GRACE_SEC);
    match kv.backend.as_str() {
        "memcache" if kv.local_service_mode == "standalone" => Some(KvShimSupervisor::new(
            "LocalService",
            StdProcessSpawner,
            false,
            grace,
        )),
        "mooncake" if kv.store_mode == "standalone" => Some(KvShimSupervisor::new(
            "mooncake_store_service",
            StdProcessSpawner,
            true,
            grace,
        )),
        _ => None,
    }
}

#[cfg(feature = "aux")]
fn kv_shim_command(config: &NodeManagerConfig) -> Option<CommandSpec> {
    let kv = &config.kv_cache_store_config;
    let kind = kv_shim_kind_for(kv, &config.basic_config.hardware_type).ok()?;
    let env: BTreeMap<String, String> = std::env::vars().collect();
    // Validate the spec eagerly so a broken config fails the start, not the
    // first restart tick.
    let _ = build_kv_shim_spec(kind, kv, &config.basic_config.hardware_type, &env).ok()?;
    let shim = std::env::current_exe()
        .ok()?
        .parent()?
        .join("motor-kv-shim");
    let mut argv = vec![
        shim.to_string_lossy().into_owned(),
        "--kind".to_string(),
        kind.as_str().to_string(),
    ];
    if let Some(path) =
        motor_config::env::user_config_path().or_else(motor_config::env::config_path)
    {
        argv.push("--config".to_string());
        argv.push(path);
    }
    Some(CommandSpec {
        argv,
        env,
        cwd: None,
    })
}

#[cfg(feature = "aux")]
fn yuanrong_service(
    config: &NodeManagerConfig,
) -> Option<YuanrongService<StdProcessSpawner, StdWorkerProbe>> {
    let kv = &config.kv_cache_store_config;
    if !kv.enable || kv.backend != "yuanrong" {
        return None;
    }
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let params = YuanrongParams::from_config(kv, &env).ok()?;
    for (key, value) in &params.client_env {
        std::env::set_var(key, value);
    }
    for key in &params.removed_env {
        std::env::remove_var(key);
    }
    let _ = std::fs::create_dir_all(&params.client_log_dir);
    Some(YuanrongService::new(
        params,
        StdProcessSpawner,
        StdWorkerProbe,
        motor_config::env::var("MOTOR_RESTART_LOCAL_SERVICE")
            .map(|value| value != "0")
            .unwrap_or(true),
    ))
}

fn load_config() -> Result<NodeManagerConfig, String> {
    let path = motor_config::env::user_config_path().or_else(motor_config::env::config_path);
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

fn load_controller_config() -> Option<motor_config::controller::ControllerConfig> {
    let path = motor_config::env::user_config_path().or_else(motor_config::env::config_path)?;
    let text = std::fs::read_to_string(path).ok()?;
    let raw: Value = serde_json::from_str(&text).ok()?;
    motor_config::controller::ControllerConfig::from_json_value(&raw).ok()
}
