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

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use motor_config::node_manager::NodeManagerConfig;
use motor_rt::app::{AppCore, StdinLines};
use motor_rt::app::{Application, Module};
use motor_rt::http::ConnectionMode;
use motor_types::{Endpoint, EndpointStatus, PDRole, StartCmdMsg};
use serde_json::{Map, Value};

use motor_node_manager::api_ready::ApiReadyGate;
use motor_node_manager::api_server::{serve_http, NodeManagerPorts};
use motor_node_manager::controller_client::{
    is_controller_restarted_error, ControllerClient, HttpControllerTransport,
};
use motor_node_manager::daemon::{Daemon, RestartError, SuicideArbiter, SuicideConfig};
use motor_node_manager::endpoint_state::HeartbeatState;
use motor_node_manager::native_engine::{
    NativeEngineError, NativeEngineService, NativeEngineServiceConfig, PullRequest,
};
use motor_node_manager::register::RegisterState;
use motor_node_manager::supervisor::{HttpReadinessProbe, StdProcessSpawner};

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
use motor_node_manager::supervisor::CommandSpec;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);
/// Grace period between the supervised `TERM` and the `KILL` of an engine.
const ENGINE_STOP_GRACE: Duration = Duration::from_secs(5);
/// Engine supervision tick (death detection + readiness observation).
const ENGINE_SUPERVISION_INTERVAL: Duration = Duration::from_secs(1);

/// Owned launch parameters of the native engine service.
///
/// Kept beside the service (not inside it) so a relaunch can borrow them while
/// mutating the supervisor state.
struct EngineParams {
    role: PDRole,
    instance_id: i64,
    endpoints: Vec<Endpoint>,
    master_dp_ip: String,
    d2d_peer_ips: Option<Vec<String>>,
    node_rank: i64,
    base_env: BTreeMap<String, String>,
    extra_env: Option<BTreeMap<String, String>>,
}

/// The native engine service plus the parameters it was launched with.
struct EngineRuntime {
    params: EngineParams,
    service: NativeEngineService<StdProcessSpawner, HttpReadinessProbe>,
}

impl EngineRuntime {
    fn pull(&mut self, now: Instant) -> Result<(), NativeEngineError> {
        let request = PullRequest {
            role: self.params.role,
            endpoints: &self.params.endpoints,
            instance_id: self.params.instance_id,
            master_dp_ip: &self.params.master_dp_ip,
            d2d_peer_ips: self.params.d2d_peer_ips.as_deref(),
            node_rank: self.params.node_rank,
            base_env: &self.params.base_env,
            extra_env: self.params.extra_env.as_ref(),
        };
        self.service.pull(&request, now)
    }

    fn restart(&mut self, now: Instant, timestamp: &str) -> Result<(), NativeEngineError> {
        let request = PullRequest {
            role: self.params.role,
            endpoints: &self.params.endpoints,
            instance_id: self.params.instance_id,
            master_dp_ip: &self.params.master_dp_ip,
            d2d_peer_ips: self.params.d2d_peer_ips.as_deref(),
            node_rank: self.params.node_rank,
            base_env: &self.params.base_env,
            extra_env: self.params.extra_env.as_ref(),
        };
        self.service.restart(&request, now, timestamp)
    }

    fn start_command(&self, config: &NodeManagerConfig) -> StartCmdMsg {
        StartCmdMsg {
            job_name: config.basic_config.job_name.clone().unwrap_or_default(),
            role: self.params.role.as_str().to_string(),
            instance_id: self.params.instance_id,
            endpoints: self.params.endpoints.clone(),
            master_dp_ip: self.params.master_dp_ip.clone(),
            ranktable: None,
            d2d_peer_ips: self.params.d2d_peer_ips.clone(),
            node_rank: self.params.node_rank,
            extra_env: self.params.extra_env.clone().unwrap_or_default(),
        }
    }
}

struct RuntimePorts {
    config: NodeManagerConfig,
    register: RegisterState,
    heartbeat: HeartbeatState,
    daemon: Daemon,
    app: AppCore,
    engine: Option<EngineRuntime>,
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
        #[cfg(feature = "aux")]
        self.ft.start(&message.endpoints, Some(message.instance_id));
        self.heartbeat.update_endpoint(message);
        if let Some(engine) = self.engine.as_mut() {
            let role = parse_role(&message.role)?;
            engine.params.role = role;
            engine.params.instance_id = message.instance_id;
            engine.params.endpoints.clone_from(&message.endpoints);
            engine.params.master_dp_ip.clone_from(&message.master_dp_ip);
            engine.params.d2d_peer_ips.clone_from(&message.d2d_peer_ips);
            engine.params.node_rank = message.node_rank;
            engine.params.base_env = std::env::vars().collect();
            engine.params.extra_env = if message.extra_env.is_empty() {
                None
            } else {
                Some(message.extra_env.clone())
            };
            engine
                .pull(Instant::now())
                .map_err(|error| error.to_string())?;
        }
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
        if let Some(engine) = self.engine.as_mut() {
            engine.service.stop();
        }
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
        let _ = params;
        let Some(engine) = self.engine.as_mut() else {
            self.daemon.abort_engine_restart();
            return Err(RestartError::Other(
                "native engine service is unavailable".to_string(),
            ));
        };
        let timestamp = unix_timestamp();
        match engine.restart(Instant::now(), &timestamp) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.daemon.abort_engine_restart();
                Err(RestartError::Other(error.to_string()))
            }
        }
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
    // Static single-container mode starts the engine from the configuration on
    // boot (no Controller `start_cmd`); every other deployment keeps the engine
    // service idle until the Controller sends the start command.
    let engine = build_engine(&config)?;
    let ports = Arc::new(Mutex::new(RuntimePorts {
        config: config.clone(),
        register: RegisterState::new(),
        heartbeat: HeartbeatState::new(),
        daemon: Daemon::new(Vec::new(), SuicideArbiter::new(suicide)),
        app: application.core(),
        engine,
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
    start_static_engine(&ports)?;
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
    let engine_ports = Arc::clone(&ports);
    let engine_stop = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("nm_engine_supervision".to_string())
        .spawn(move || engine_supervision_loop(engine_ports, engine_stop))
        .map_err(|error| format!("cannot spawn engine supervision: {error}"))?;
    let code = application.run(&mut StdinLines::new(), || {});
    stop.store(true, Ordering::Relaxed);
    if let Ok(mut guard) = ports.lock() {
        if let Some(engine) = guard.engine.as_mut() {
            engine.service.stop();
        }
    }
    tracing::info!("NodeManager exit_code: {code}");
    Ok(code)
}

fn worker_loops(
    ports: Arc<Mutex<RuntimePorts>>,
    mut controller: ControllerClient<HttpControllerTransport>,
    stop: Arc<AtomicBool>,
) {
    let mut register_delay = Duration::from_secs(2);
    let mut reported_missing_job = false;
    println!("motor-node-manager: controller registration loop started");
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
                println!(
                    "motor-node-manager: registered job {} with the controller",
                    message.job_name
                );
                break;
            }
            eprintln!(
                "motor-node-manager: controller registration failed for job {}",
                message.job_name
            );
        } else if !reported_missing_job {
            reported_missing_job = true;
            eprintln!(
                "motor-node-manager: cannot build the register message (basic_config.job_name is unset)"
            );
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

/// Parse the frozen role string from a start command.
fn parse_role(raw: &str) -> Result<PDRole, String> {
    match raw.trim() {
        "encode" => Ok(PDRole::Encode),
        "prefill" => Ok(PDRole::Prefill),
        "decode" => Ok(PDRole::Decode),
        "union" | "both" => Ok(PDRole::Union),
        other => Err(format!("invalid role {other:?}")),
    }
}

/// Unix seconds used by the engine relaunch banner.
fn unix_timestamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs().to_string())
        .unwrap_or_default()
}

/// Endpoints the static single-container mode launches for this node.
fn static_endpoints(config: &NodeManagerConfig) -> Result<Vec<Endpoint>, String> {
    let host = config
        .api_config
        .pod_ip
        .clone()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let count = if config.endpoint_config.endpoint_num > 0 {
        config.endpoint_config.endpoint_num
    } else {
        1
    };
    let mut endpoints = Vec::with_capacity(usize::try_from(count).unwrap_or(1));
    for index in 0..count {
        let port = config.endpoint_config.base_port + index;
        let port =
            u16::try_from(port).map_err(|_| format!("engine port {port} is out of range"))?;
        let bootstrap_port = config
            .endpoint_config
            .bootstrap_port
            .and_then(|value| u16::try_from(value).ok());
        endpoints.push(Endpoint {
            id: index,
            ip: host.clone(),
            business_port: port.to_string(),
            bootstrap_port,
            kv_events_port: None,
            kv_replay_port: None,
            status: EndpointStatus::Wait2start,
            device_infos: Vec::new(),
            hb_timestamp: 0.0,
            workload: motor_types::Workload::default(),
            headless: false,
            engine_rank: None,
        });
    }
    Ok(endpoints)
}

/// Build the native engine service for this node manager.
///
/// The service exists for every deployment shape. It only starts at boot in
/// static single-container mode; in `multi_deployment` / CRD mode the
/// Controller `start_cmd` is the launch trigger and supplies the endpoints, so
/// the runtime is created empty and stays idle until then.
fn build_engine(config: &NodeManagerConfig) -> Result<Option<EngineRuntime>, String> {
    if config.basic_config.engine_type.is_none() {
        return Ok(None);
    }
    let service_config =
        NativeEngineServiceConfig::from_node_manager(config).map_err(|error| error.to_string())?;
    let service =
        NativeEngineService::with_spawner(service_config, StdProcessSpawner, ENGINE_STOP_GRACE)
            .map_err(|error| error.to_string())?;
    let endpoints = if config.single_container_config.single_container_flag {
        static_endpoints(config)?
    } else {
        Vec::new()
    };
    let master_dp_ip = config
        .api_config
        .pod_ip
        .clone()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    Ok(Some(EngineRuntime {
        params: EngineParams {
            role: config.basic_config.role,
            // Static boot has no Controller instance id yet; the controller
            // assigns one when it adopts the registered node manager.
            instance_id: 0,
            endpoints,
            master_dp_ip,
            d2d_peer_ips: None,
            node_rank: 0,
            base_env: std::env::vars().collect(),
            extra_env: None,
        },
        service,
    }))
}

/// Launch the statically configured engine and publish its endpoint set.
fn start_static_engine(ports: &Arc<Mutex<RuntimePorts>>) -> Result<(), String> {
    let mut guard = ports
        .lock()
        .map_err(|_| "node manager ports poisoned".to_string())?;
    let RuntimePorts {
        engine,
        heartbeat,
        config,
        ..
    } = &mut *guard;
    if !config.single_container_config.single_container_flag {
        // Controller-driven deployments start the engine from `start_cmd`.
        return Ok(());
    }
    let Some(engine) = engine.as_mut() else {
        return Ok(());
    };
    let now = Instant::now();
    engine.pull(now).map_err(|error| error.to_string())?;
    let message = engine.start_command(config);
    heartbeat.update_endpoint(&message);
    println!(
        "motor-node-manager: native engine started for {} endpoint(s) on {}:{}",
        message.endpoints.len(),
        message.master_dp_ip,
        message
            .endpoints
            .first()
            .map(|endpoint| endpoint.business_port.as_str())
            .unwrap_or("-")
    );
    Ok(())
}

/// Observe engine liveness/readiness and relaunch dead engines.
fn engine_supervision_loop(ports: Arc<Mutex<RuntimePorts>>, stop: Arc<AtomicBool>) {
    loop {
        std::thread::sleep(ENGINE_SUPERVISION_INTERVAL);
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok(mut guard) = ports.lock() else {
            return;
        };
        let RuntimePorts {
            engine,
            heartbeat,
            config,
            ..
        } = &mut *guard;
        let Some(engine) = engine.as_mut() else {
            continue;
        };
        let now = Instant::now();
        let dead = engine.service.health_check();
        if !dead.is_empty() {
            for (pid, endpoint_id) in &dead {
                tracing::warn!("native engine pid {pid} for endpoint {endpoint_id} exited");
            }
            if config.fault_tolerance_config.enable_engine_relaunch {
                let timestamp = unix_timestamp();
                if let Err(error) = engine.restart(now, &timestamp) {
                    tracing::error!("native engine relaunch failed: {error}");
                }
            }
        }
        let generation = heartbeat.generation();
        let instance_id = engine.params.instance_id;
        let endpoints = engine.params.endpoints.clone();
        for endpoint in &endpoints {
            match engine.service.runtime_state(endpoint, instance_id, now) {
                Ok(state) => {
                    heartbeat.apply_runtime_state(endpoint.id, state, generation);
                }
                Err(error) => {
                    tracing::warn!("endpoint {} observation failed: {error}", endpoint.id);
                }
            }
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

#[cfg(test)]
mod engine_build_tests {
    use super::*;

    fn engine_config(single_container: bool) -> NodeManagerConfig {
        let mut config = NodeManagerConfig::default();
        config.basic_config.engine_type = Some("vllm".to_string());
        config.basic_config.role = PDRole::Union;
        config.config_path = Some("/tmp/motor-user-config.json".to_string());
        config.endpoint_config.endpoint_num = 2;
        config.endpoint_config.base_port = 10000;
        config.single_container_config.single_container_flag = single_container;
        config
    }

    #[test]
    fn controller_driven_deployments_build_an_idle_engine() {
        let config = engine_config(false);
        let engine = build_engine(&config)
            .expect("engine service construction must not fail")
            .expect("multi_deployment keeps an engine service for start_cmd");
        assert!(
            engine.params.endpoints.is_empty(),
            "controller-driven deployments must not seed boot endpoints"
        );
    }

    #[test]
    fn single_container_boot_seeds_the_static_endpoints() {
        let config = engine_config(true);
        let engine = build_engine(&config)
            .expect("engine service construction must not fail")
            .expect("single-container builds the static engine");
        assert_eq!(engine.params.endpoints.len(), 2);
    }

    #[test]
    fn a_node_manager_without_an_engine_type_has_no_service() {
        let mut config = engine_config(false);
        config.basic_config.engine_type = None;
        assert!(build_engine(&config).expect("no service").is_none());
    }
}
