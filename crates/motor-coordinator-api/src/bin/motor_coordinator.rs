// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-coordinator` role entry (A8 role adapter target).
//!
//! Spawn argv is frozen by `motor/coordinator/daemon/role_adapter.py`:
//!
//! ```text
//! motor-coordinator --role <obs|mgmt|infer|daemon> --daemon-pid <pid> --config <snapshot>
//! ```
//!
//! p17 serves the observability and management roles. p18 adds `--role infer`
//! (the inference ingress behind a per-worker `SO_REUSEPORT` listener) and the
//! batch B daemon takeover: `--role daemon` (the default when the flag is
//! omitted) owns the role SHM region, spawns the three role processes, writes
//! `out/runtime_provenance.json` and supervises them until `SIGTERM`.

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;

use motor_config::coordinator::CoordinatorConfig;
use motor_coordinator_api::http::Request;
use motor_coordinator_api::services::{
    AlarmClearSink, ApiKeyGate, CollectorMetrics, InstanceStatusSource, ManagementService,
    ObservabilityService,
};
#[cfg(not(unix))]
use motor_coordinator_api::services::{ManagementState, RefreshError, RefreshSink, RefreshSummary};
use motor_coordinator_api::RoleShmReader;
use motor_coordinator_domain::probe::DaemonLivenessProvider;
#[cfg(not(unix))]
use motor_coordinator_domain::scheduling::InstanceReadiness;
use motor_metrics::MetricsCollector;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Obs,
    Mgmt,
    Infer,
    Daemon,
}

impl Role {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "obs" => Some(Self::Obs),
            "mgmt" => Some(Self::Mgmt),
            "infer" => Some(Self::Infer),
            "daemon" => Some(Self::Daemon),
            _ => None,
        }
    }
}

struct Args {
    role: Role,
    daemon_pid: Option<u32>,
    config: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut role = None;
    let mut daemon_pid = None;
    let mut config = None;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--role" => {
                let raw = args.next().ok_or("--role requires a value")?;
                role = Some(Role::parse(&raw).ok_or_else(|| format!("unknown role {raw:?}"))?);
            }
            "--daemon-pid" => {
                let raw = args.next().ok_or("--daemon-pid requires a value")?;
                daemon_pid = Some(
                    raw.parse::<u32>()
                        .map_err(|error| format!("invalid --daemon-pid {raw:?}: {error}"))?,
                );
            }
            "--config" => {
                config = Some(PathBuf::from(
                    args.next().ok_or("--config requires a value")?,
                ));
            }
            "--help" | "-h" => {
                println!(
                    "motor-coordinator --role {{obs|mgmt|infer|daemon}} --daemon-pid <pid> \
                     --config <snapshot>"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(Args {
        // The startup dispatcher (A8) selects the component entry the same way
        // the Python `motor.coordinator.main` runs: no `--role` means daemon.
        role: role.unwrap_or(Role::Daemon),
        daemon_pid,
        config,
    })
}

fn load_config(path: Option<&PathBuf>) -> Result<CoordinatorConfig, String> {
    // Python parity: `--config` (daemon-owned snapshot) wins, then
    // `CoordinatorConfig.from_json()`'s `USER_CONFIG_PATH`, then defaults.
    let user_config = motor_config::env::user_config_path();
    let explicit = motor_coordinator_api::process::resolve_config_source(
        path.map(PathBuf::as_path),
        user_config.as_deref(),
    );
    match explicit {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("read {}: {error}", path.display()))?;
            let value: serde_json::Value = serde_json::from_str(&text)
                .map_err(|error| format!("parse {}: {error}", path.display()))?;
            CoordinatorConfig::from_json_value(&value)
                .map_err(|error| format!("invalid coordinator config: {error}"))
        }
        None => Ok(CoordinatorConfig::new_default()),
    }
}

/// Empty management state: the instance manager is wired in batch B.
#[cfg(not(unix))]
struct UnwiredState;
#[cfg(not(unix))]
impl ManagementState for UnwiredState {
    fn readiness(&self) -> InstanceReadiness {
        InstanceReadiness::None
    }

    fn available_decode(&self) -> Vec<motor_types::Instance> {
        Vec::new()
    }

    fn instances_json(&self) -> serde_json::Value {
        serde_json::json!({"count": 0, "instances": []})
    }
}

#[cfg(not(unix))]
struct UnwiredRefresh;
#[cfg(not(unix))]
impl RefreshSink for UnwiredRefresh {
    fn apply_refresh(&self, _body: &serde_json::Value) -> Result<RefreshSummary, RefreshError> {
        Err(RefreshError::Unavailable(
            "Coordinator control plane is unavailable".to_string(),
        ))
    }
}

struct UnwiredAlarm;
impl AlarmClearSink for UnwiredAlarm {
    fn clear_precision_alarm(
        &self,
        _p_instance_id: Option<i64>,
        _d_instance_id: i64,
    ) -> Result<bool, String> {
        Err("control plane unavailable".to_string())
    }
}

struct UnwiredInstances;
impl InstanceStatusSource for UnwiredInstances {
    fn instance_status(&self) -> Option<serde_json::Value> {
        None
    }
}

fn api_key_gate(config: &CoordinatorConfig) -> ApiKeyGate {
    if !config.mgmt_api_key_config.enable_api_key {
        return ApiKeyGate::disabled();
    }
    let path = &config.mgmt_api_key_config.api_key_file;
    match std::fs::read_to_string(path) {
        Ok(key) => ApiKeyGate::enabled(key.trim().to_string()),
        Err(error) => {
            eprintln!("motor-coordinator: cannot read mgmt api key file {path:?}: {error}");
            ApiKeyGate::enabled(String::new())
        }
    }
}

fn metrics_collector(config: &CoordinatorConfig) -> MetricsCollector {
    let mut collector = MetricsCollector::new(
        config.prometheus_metrics_config.clone(),
        config.deploy_config.clone(),
    );
    collector.update_config(
        config.prometheus_metrics_config.clone(),
        config.deploy_config.clone(),
        config.standby_config.enable_master_standby,
    );
    collector
}

fn serve<F>(host: &str, port: i64, handler: F) -> ExitCode
where
    F: Fn(&Request) -> motor_coordinator_api::http::Response,
{
    let address = format!("{host}:{port}");
    let listener = match TcpListener::bind(&address) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("motor-coordinator: cannot bind {address}: {error}");
            return ExitCode::FAILURE;
        }
    };
    println!("motor-coordinator: serving http://{address}");
    serve_listener(listener, handler)
}

fn serve_listener<F>(listener: TcpListener, handler: F) -> ExitCode
where
    F: Fn(&Request) -> motor_coordinator_api::http::Response,
{
    match motor_coordinator_api::http::serve(listener, handler) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("motor-coordinator: server error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Scheduler frontend address, mirroring `SchedulerProcessConfig`.
///
/// `ipc_dir` is not user-configurable in the reference: the address is always
/// `<tempdir>/scheduler_frontend`.
#[cfg(unix)]
fn scheduler_address() -> String {
    let base = std::env::temp_dir();
    let base = base.to_string_lossy();
    format!("ipc://{}/scheduler_frontend", base.trim_end_matches('/'))
}

/// Frozen `InferenceSettings` for this worker.
///
/// `worker_metaserver_port` is `Some` only after the sidecar listener bound;
/// a wildcard-only host still fails the trigger leg closed with the reference
/// 503 (the sidecar can listen on `0.0.0.0`, but Decode cannot call it back).
#[cfg(unix)]
fn inference_settings(
    config: &CoordinatorConfig,
    worker_metaserver_port: Option<i64>,
) -> motor_coordinator_api::infer::InferenceSettings {
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or_default();
    let infer_timeout = infer_timeout(config);
    motor_coordinator_api::infer::InferenceSettings {
        model: config.aigw_model.clone(),
        hybrid_deploy: config.deploy_config.hybrid_instances_num.is_some(),
        fallback_enabled: config
            .scheduler_config
            .enable_pd_separation_fallback_to_hybrid,
        infer_timeout,
        metaserver_host: metaserver_bind_host(config),
        worker_metaserver_port,
        created,
        agent_status_enabled: config.agent_status_config.enabled,
        agent_status_session_ttl_s: config.agent_status_config.session_ttl_s,
        agent_status_max_sessions: usize::try_from(config.agent_status_config.max_sessions)
            .unwrap_or(65536),
        max_retry: usize::try_from(config.exception_config.max_retry.max(0)).unwrap_or(5),
        endpoint_instance_score_weight: config.scheduler_config.endpoint_instance_score_weight,
    }
}

/// `exception_config.infer_timeout` with the reference default fallback.
#[cfg(unix)]
fn infer_timeout(config: &CoordinatorConfig) -> std::time::Duration {
    let timeout_secs = config.exception_config.infer_timeout;
    if timeout_secs > 0 {
        std::time::Duration::from_secs(u64::try_from(timeout_secs).unwrap_or(u64::MAX))
    } else {
        motor_coordinator_api::infer::InferenceSettings::default().infer_timeout
    }
}

/// `metaserver_bind_host`: prefer `POD_IP`, else `coordinator_api_host`.
#[cfg(unix)]
fn metaserver_bind_host(config: &CoordinatorConfig) -> String {
    std::env::var("POD_IP")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| config.api_config.coordinator_api_host.clone())
}

/// Start the dedicated per-worker metaserver listener, if configured.
///
/// Returns the port this process advertises in Trigger callbacks. A bind or
/// setup failure logs ERROR and returns `None`, matching the reference: the
/// infer port continues and Trigger P/D answers `503`.
#[cfg(unix)]
fn start_metaserver_sidecar(
    config: &CoordinatorConfig,
    worker_index: u32,
    scheduler: std::sync::Arc<motor_coordinator_api::infer::SchedulerSnapshot>,
    triggers: std::sync::Arc<motor_coordinator_api::infer::TriggerRegistry>,
) -> Option<i64> {
    use motor_coordinator_api::infer::{HttpEngineTransport, MetaserverService};

    /// Callbacks are one per in-flight trigger prompt.
    const MAX_INFLIGHT_METASERVER_REQUESTS: usize = 128;

    let base = config.inference_workers_config.worker_metaserver_base_port;
    if base <= 0 {
        return None;
    }
    let port = base.saturating_add(i64::from(worker_index));
    let Ok(port_u16) = u16::try_from(port) else {
        eprintln!("motor-coordinator: worker metaserver port {port} is out of range");
        return None;
    };
    let host = metaserver_bind_host(config);
    let listener = match std::net::TcpListener::bind((host.as_str(), port_u16)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!(
                "motor-coordinator: worker {worker_index}: metaserver failed to initialize on \
                 {host}:{port_u16}: {error}; infer port continues, trigger PD will return 503"
            );
            return None;
        }
    };
    let service = MetaserverService::new(
        triggers,
        scheduler,
        std::sync::Arc::new(HttpEngineTransport::default()),
        infer_timeout(config),
    );
    let spawn = std::thread::Builder::new()
        .name(format!("motor-metaserver-{worker_index}"))
        .spawn(move || {
            if let Err(error) = motor_coordinator_api::http::serve_parallel(
                listener,
                move |request| service.handle(request),
                MAX_INFLIGHT_METASERVER_REQUESTS,
            ) {
                eprintln!("motor-coordinator: metaserver listener stopped: {error}");
            }
        });
    match spawn {
        Ok(_) => {
            println!(
                "motor-coordinator: worker {worker_index}: metaserver sidecar on \
                 http://{host}:{port_u16}"
            );
            Some(port)
        }
        Err(error) => {
            eprintln!(
                "motor-coordinator: worker {worker_index}: metaserver thread failed: {error}"
            );
            None
        }
    }
}

fn main() -> ExitCode {
    // p21 `P21_VENV_BINS`: every installed motor-* ELF answers --version rc0.
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("motor-coordinator: {error}");
            return ExitCode::from(2);
        }
    };
    let config = match load_config(args.config.as_ref()) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("motor-coordinator: {error}");
            return ExitCode::from(2);
        }
    };
    let host = config.api_config.coordinator_api_host.clone();
    if config.mgmt_tls_config.enable_tls {
        eprintln!(
            "motor-coordinator: mgmt TLS is configured; the Rust role serves plain HTTP until the \
             service layer wires motor-rt::tls (p17 batch B)"
        );
    }

    match args.role {
        Role::Obs => {
            let collector = CollectorMetrics::new(metrics_collector(&config));
            let service =
                ObservabilityService::new(api_key_gate(&config), collector, UnwiredInstances)
                    .with_central_lifecycle(config.agent_status_config.central_lifecycle);
            serve(
                &host,
                config.api_config.coordinator_obs_port,
                move |request| service.handle(request),
            )
        }
        Role::Mgmt => serve_mgmt(&config, args.daemon_pid),
        Role::Infer => serve_infer(&config),
        Role::Daemon => serve_daemon(&config, args.config.as_ref()),
    }
}

/// `--role mgmt`: the management HTTP plane plus the in-process scheduler
/// control plane.
///
/// The controller pushes instances through `POST /instances/refresh`; that
/// handler applies the refresh to the same instance manager the scheduler
/// frontend serves from, so the inference workers pull a live view.
#[cfg(unix)]
fn serve_mgmt(config: &CoordinatorConfig, daemon_pid: Option<u32>) -> ExitCode {
    use std::sync::Arc;

    use motor_coordinator_api::process::kv_usage_publisher;
    use motor_coordinator_api::process::{
        SchedulerProcess, SchedulerRefreshSink, SchedulerShmConfig, SchedulerState,
    };

    let address = scheduler_address();
    let pid = std::process::id();
    let workload_name = format!("/motor-workload-{pid}");
    let kv_usage_name = format!("motor-kv-usage-{pid}");
    if let Err(error) = kv_usage_publisher::prepare_kv_usage_shm(&kv_usage_name) {
        eprintln!("motor-coordinator: kv usage shm unavailable: {error}");
    }
    let scheduler = match SchedulerProcess::start_with_shm(
        &address,
        config.circuit_config.clone(),
        Some(SchedulerShmConfig {
            workload_name,
            kv_usage_name: kv_usage_name.clone(),
        }),
    ) {
        Ok(process) => Arc::new(process),
        Err(error) => {
            eprintln!("motor-coordinator: {error}");
            return ExitCode::FAILURE;
        }
    };
    kv_usage_publisher::spawn(Arc::clone(&scheduler), kv_usage_name);
    println!("motor-coordinator: scheduler control plane on {address}");
    let daemon: Box<dyn DaemonLivenessProvider + Send + Sync> =
        Box::new(RoleShmReader::new(daemon_pid));
    let service = ManagementService::new(
        daemon,
        SchedulerState::new(Arc::clone(&scheduler)),
        SchedulerRefreshSink::new(Arc::clone(&scheduler)),
        UnwiredAlarm,
        api_key_gate(config),
    )
    .with_master_standby(config.standby_config.enable_master_standby)
    .with_allow_decode_only(
        config
            .scheduler_config
            .enable_pd_separation_fallback_to_hybrid,
    );
    serve(
        &config.api_config.coordinator_api_host,
        config.api_config.coordinator_api_mgmt_port,
        move |request| service.handle(request),
    )
}

/// Non-Unix builds have no blocking scheduler transport; the management plane
/// keeps serving with the control plane reported unavailable.
#[cfg(not(unix))]
fn serve_mgmt(config: &CoordinatorConfig, daemon_pid: Option<u32>) -> ExitCode {
    let daemon: Box<dyn DaemonLivenessProvider + Send + Sync> =
        Box::new(RoleShmReader::new(daemon_pid));
    let service = ManagementService::new(
        daemon,
        UnwiredState,
        UnwiredRefresh,
        UnwiredAlarm,
        api_key_gate(config),
    )
    .with_master_standby(config.standby_config.enable_master_standby)
    .with_allow_decode_only(
        config
            .scheduler_config
            .enable_pd_separation_fallback_to_hybrid,
    );
    serve(
        &config.api_config.coordinator_api_host,
        config.api_config.coordinator_api_mgmt_port,
        move |request| service.handle(request),
    )
}

/// `--role daemon`: the p18 batch B takeover.
///
/// The daemon loads the same `CoordinatorConfig` the Python daemon used,
/// projects it onto the role topology, spawns `Mgmt -> Obs -> Infer` with the
/// frozen argv and supervises them until `SIGINT`/`SIGTERM`.
#[cfg(unix)]
fn serve_daemon(config: &CoordinatorConfig, config_path: Option<&PathBuf>) -> ExitCode {
    use motor_coordinator_api::process::{CoordinatorDaemon, DaemonSettings, Topology};

    let topology = match Topology::from_config(config) {
        Ok(topology) => topology,
        Err(error) => {
            eprintln!("motor-coordinator: invalid role topology: {error}");
            return ExitCode::from(2);
        }
    };
    let snapshot = match motor_coordinator_api::process::resolve_config_snapshot(
        config_path.map(PathBuf::as_path),
    ) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("motor-coordinator: cannot prepare the role config snapshot: {error}");
            return ExitCode::from(2);
        }
    };
    let binary = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("motor-coordinator: cannot resolve the daemon binary: {error}");
            return ExitCode::from(2);
        }
    };
    let settings = DaemonSettings::new(binary, snapshot);
    let mut daemon = CoordinatorDaemon::new(settings, topology);
    if let Err(error) = daemon.start() {
        eprintln!("motor-coordinator: daemon start failed: {error}");
        return ExitCode::from(2);
    }
    let mut application = motor_rt::app::Application::new(std::time::Duration::from_millis(500));
    if let Err(error) = application.install_signal_handlers() {
        eprintln!("motor-coordinator: signal handlers unavailable: {error}");
    }
    println!("motor-coordinator: daemon serving the mgmt/obs/infer roles");
    let code = daemon.run(|| application.stop_requested());
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Non-Unix builds have no `ppid`/signal model, so the daemon fails closed.
#[cfg(not(unix))]
fn serve_daemon(_config: &CoordinatorConfig, _config_path: Option<&PathBuf>) -> ExitCode {
    eprintln!("motor-coordinator: --role daemon requires a Unix process model (p18)");
    ExitCode::from(2)
}

/// KV-cache-affinity runtime for `prefill_scheduler_type = kv_cache_affinity`.
///
/// `None` keeps the prefill selection on load balance. An empty
/// `conductor_service` still enables affinity ranking but without a conductor
/// (the policy falls back per request, exactly like a failed query).
#[cfg(unix)]
fn affinity_runtime(
    config: &CoordinatorConfig,
) -> Option<motor_coordinator_api::infer::scheduler_port::AffinityRuntime> {
    use motor_coordinator_api::infer::scheduler_port::{
        AffinityRuntime, ConductorTarget, LiveConductor,
    };

    if config.scheduler_config.prefill_scheduler_type
        != motor_config::coordinator::SchedulerType::KvCacheAffinity
    {
        return None;
    }
    let affinity = &config.scheduler_config.kv_affinity;
    let conductor = &config.scheduler_config.kv_conductor_config;
    let params = motor_scheduler::policy::kv_cache_affinity::AffinityParams {
        mode: affinity.mode.clone(),
        overlap_credit: affinity.overlap_credit,
        prefill_load_scale: affinity.prefill_load_scale,
        load_weight: affinity.load_weight,
        load_gate_topn: usize::try_from(affinity.load_gate_topn.max(0)).unwrap_or(0),
        w_npu: affinity.w_npu,
        w_cpu: affinity.w_cpu,
        w_disk: affinity.w_disk,
        hit_rate_threshold: affinity.hit_rate_threshold,
        top_k: 1,
        block_size: conductor.block_size,
    };
    let target = (!conductor.conductor_service.is_empty()).then(|| ConductorTarget {
        host: conductor.conductor_service.clone(),
        port: conductor.http_server_port,
        query_encoding: conductor.query_encoding.clone(),
        block_size: conductor.block_size,
        timeout: std::time::Duration::from_secs(3),
    });
    Some(AffinityRuntime {
        params,
        conductor: target.map(LiveConductor::new),
    })
}

/// `--role infer`: per-worker `SO_REUSEPORT` listener + scheduler-backed ingress.
#[cfg(unix)]
fn serve_infer(config: &CoordinatorConfig) -> ExitCode {
    use std::sync::Arc;

    use motor_coordinator_api::infer::{
        HttpEngineTransport, InferenceService, SchedulerLinkConfig, SchedulerSnapshot,
        SchedulerWorker, TriggerRegistry,
    };
    use motor_coordinator_api::process::bind_worker_listener;

    /// In-flight cap for one inference worker (thread per connection).
    const MAX_INFLIGHT_INFERENCE_REQUESTS: usize = 1024;

    let host = config.api_config.coordinator_api_host.clone();
    let port = match u16::try_from(config.api_config.coordinator_api_infer_port) {
        Ok(port) if port > 0 => port,
        _ => {
            eprintln!(
                "motor-coordinator: invalid coordinator_api_infer_port {}",
                config.api_config.coordinator_api_infer_port
            );
            return ExitCode::from(2);
        }
    };
    let worker_index = u32::try_from(config.worker_index.unwrap_or(0)).unwrap_or(0);
    let mut bind_log = |line: String| eprintln!("motor-coordinator: {line}");
    let listener = match bind_worker_listener(&host, port, worker_index, None, true, &mut bind_log)
    {
        Ok(bound) => bound.listener,
        Err(error) => {
            eprintln!("motor-coordinator: {error}");
            return ExitCode::FAILURE;
        }
    };
    let snapshot = Arc::new(SchedulerSnapshot::new());
    snapshot
        .set_endpoint_instance_score_weight(config.scheduler_config.endpoint_instance_score_weight);
    if let Some(affinity) = affinity_runtime(config) {
        snapshot.set_kv_affinity(affinity);
    }
    let worker = match SchedulerWorker::spawn(
        Arc::clone(&snapshot),
        SchedulerLinkConfig::new(scheduler_address()),
    ) {
        Ok(worker) => Some(worker),
        Err(error) => {
            // The role still serves; every inference request is 503 until a
            // scheduler snapshot lands, exactly like the reference's
            // background reconnect path.
            eprintln!("motor-coordinator: {error}");
            None
        }
    };
    let triggers = Arc::new(TriggerRegistry::new());
    // The per-worker metaserver sidecar mirrors `run_inference_worker_proc`:
    // a bind/init failure is logged and drops this process's metaserver port,
    // while the infer listener keeps serving (Trigger then fails closed 503).
    let worker_metaserver_port = start_metaserver_sidecar(
        config,
        worker_index,
        Arc::clone(&snapshot),
        Arc::clone(&triggers),
    );
    let service = InferenceService::new(
        inference_settings(config, worker_metaserver_port),
        snapshot,
        Arc::new(HttpEngineTransport::default()),
    )
    .with_trigger_registry(triggers);
    println!("motor-coordinator: serving inference role on http://{host}:{port}");
    // One engine call can occupy a request for `infer_timeout`, so the role
    // accepts concurrently (the Python worker serves on an event loop).
    let code = match motor_coordinator_api::http::serve_parallel(
        listener,
        move |request| service.handle_server(request),
        MAX_INFLIGHT_INFERENCE_REQUESTS,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("motor-coordinator: server error: {error}");
            ExitCode::FAILURE
        }
    };
    if let Some(mut worker) = worker {
        worker.stop();
    }
    code
}

/// Non-Unix builds have no blocking scheduler transport, so `--role infer`
/// fails closed instead of serving an empty view.
#[cfg(not(unix))]
fn serve_infer(_config: &CoordinatorConfig) -> ExitCode {
    eprintln!("motor-coordinator: --role infer requires the Unix scheduler transport (p18)");
    ExitCode::from(2)
}
