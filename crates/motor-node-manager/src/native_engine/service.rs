// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Native engine service
//! (`motor/node_manager/core/services/native_engine/service.py`).
//!
//! Owns the launch-environment pipeline (startup acceleration, Controller
//! extra env, DP scale-up, POD_IP / IPv6 / visible-device derivation, D2D peer
//! filtering), builds one [`LaunchContext`] per endpoint via the engine backend
//! and hands the resulting commands to the process supervisor. Virtual
//! inference and engine-FT hooks are p7 (`aux`).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use motor_config::node_manager::{NodeManagerConfig, VLLMStartupAccelerationConfig};
use motor_types::{Endpoint, PDRole, ParallelConfig};

use super::backends::{self, NativeEngineBackend};
use super::endpoint::format_address;
use super::models::{LaunchContext, LaunchSpec, NativeEngineError};
use super::ordered_json::OrderedJson;
use super::startup_acceleration::{
    build_vllm_graph_reuse_engine_overrides, build_vllm_startup_environment,
};
use crate::runtime::RuntimeState;
use crate::supervisor::{
    HttpReadinessProbe, KillWorkersReport, ProcessSpawner, ProcessSupervisor, ReadinessProbe,
};

/// Default snapshot metadata path (`MOTOR_SNAPSHOT_METADATA_PATH`).
pub const SNAPSHOT_METADATA_PATH: &str = "/snapshot/snapshot_metadata.json";
/// DP scale-up forces vLLM-Ascend MoE distribute v3.
pub const VLLM_ASCEND_MOE_DISTRIBUTE_V3_ENV: &str = "VLLM_ASCEND_ENABLE_MOE_DISTRIBUTE_V3";

/// Static configuration of one engine service instance.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeEngineServiceConfig {
    /// Normalized engine type (`vllm` / `sglang`).
    pub engine_type: String,
    /// `user_config.json` path.
    pub config_path: String,
    /// Local device count.
    pub device_num: i64,
    /// Basic (device-level) parallel configuration.
    pub parallel_config: ParallelConfig,
    /// Multi-endpoint device split.
    pub enable_multi_endpoints: bool,
    /// Single-container deployment.
    pub single_container_flag: bool,
    /// Single-container device offset.
    pub device_offset: i64,
    /// Single-container KV port.
    pub kv_port: Option<i64>,
    /// Single-container lookup RPC port.
    pub lookup_rpc_port: Option<i64>,
    /// Single-container DP RPC port.
    pub dp_rpc_port: Option<i64>,
    /// Snapshot metadata path when snapshot mode is enabled.
    pub snapshot_metadata: Option<String>,
    /// vLLM startup acceleration.
    pub startup_acceleration_config: VLLMStartupAccelerationConfig,
    /// Enable DP scale-up (forces MoE distribute v3).
    pub enable_dp_scale_up: bool,
}

impl NativeEngineServiceConfig {
    /// Derive the service configuration from the NodeManager config.
    ///
    /// # Errors
    /// Returns an error when the role-derived engine type or config path is
    /// missing.
    pub fn from_node_manager(config: &NodeManagerConfig) -> Result<Self, NativeEngineError> {
        let engine_type = config
            .basic_config
            .engine_type
            .clone()
            .ok_or_else(|| NativeEngineError::new("engine_type is required"))?
            .trim()
            .to_ascii_lowercase();
        let config_path = config
            .config_path
            .clone()
            .ok_or_else(|| NativeEngineError::new("config_path is required"))?;
        let single = &config.single_container_config;
        let snapshot_metadata = if config.snapshot_config.enable_snapshot {
            Some(
                if config.snapshot_config.snapshot_metadata_path.is_empty() {
                    SNAPSHOT_METADATA_PATH.to_string()
                } else {
                    config.snapshot_config.snapshot_metadata_path.clone()
                },
            )
        } else {
            None
        };
        Ok(Self {
            engine_type,
            config_path,
            device_num: config.basic_config.device_num,
            parallel_config: config.basic_config.parallel_config.clone(),
            enable_multi_endpoints: config.basic_config.enable_multi_endpoints,
            single_container_flag: single.single_container_flag,
            device_offset: single.device_offset.unwrap_or(0),
            kv_port: single.kv_port,
            lookup_rpc_port: single.lookup_rpc_port,
            dp_rpc_port: single.dp_rpc_port,
            snapshot_metadata,
            startup_acceleration_config: config.vllm_startup_acceleration_config.clone(),
            enable_dp_scale_up: config.fault_tolerance_config.enable_dp_scale_up,
        })
    }

    /// Build the stateless backend for the configured engine type.
    ///
    /// # Errors
    /// Unsupported engine types.
    pub fn build_backend(&self) -> Result<Box<dyn NativeEngineBackend>, NativeEngineError> {
        backends::get_backend(Some(&self.engine_type))
    }
}

/// One endpoint launch request (`NativeEngineService.pull` arguments).
#[derive(Debug, Clone, Copy)]
pub struct PullRequest<'a> {
    /// P/D role.
    pub role: PDRole,
    /// Endpoints owned by this node.
    pub endpoints: &'a [Endpoint],
    /// Instance id.
    pub instance_id: i64,
    /// DP master address.
    pub master_dp_ip: &'a str,
    /// D2D peers encoded as `endpoint_id:ip`.
    pub d2d_peer_ips: Option<&'a [String]>,
    /// Cross-node rank.
    pub node_rank: i64,
    /// Base environment (`os.environ` in Python).
    pub base_env: &'a BTreeMap<String, String>,
    /// Controller start-command extra env.
    pub extra_env: Option<&'a BTreeMap<String, String>>,
}

/// One planned endpoint launch.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedLaunch {
    /// Endpoint id.
    pub endpoint_id: i64,
    /// Launch specification produced by the backend.
    pub spec: LaunchSpec,
}

/// Native engine lifecycle owner.
pub struct NativeEngineService<P: ProcessSpawner, R: ReadinessProbe> {
    config: NativeEngineServiceConfig,
    backend: Box<dyn NativeEngineBackend>,
    supervisor: ProcessSupervisor<P, R>,
    restart_count: u64,
}

impl<P: ProcessSpawner, R: ReadinessProbe> NativeEngineService<P, R> {
    /// Build the service with an explicit backend and supervisor.
    #[must_use]
    pub fn new(
        config: NativeEngineServiceConfig,
        backend: Box<dyn NativeEngineBackend>,
        supervisor: ProcessSupervisor<P, R>,
    ) -> Self {
        Self {
            config,
            backend,
            supervisor,
            restart_count: 0,
        }
    }

    /// Static configuration.
    #[must_use]
    pub fn config(&self) -> &NativeEngineServiceConfig {
        &self.config
    }

    /// Number of in-place relaunches performed so far.
    #[must_use]
    pub fn restart_count(&self) -> u64 {
        self.restart_count
    }

    /// Supervisor accessor (inspection and rebind).
    #[must_use]
    pub fn supervisor(&self) -> &ProcessSupervisor<P, R> {
        &self.supervisor
    }

    /// Mutable supervisor accessor (state observation / worker kill).
    pub fn supervisor_mut(&mut self) -> &mut ProcessSupervisor<P, R> {
        &mut self.supervisor
    }

    /// Build the final environment and launch spec for every endpoint.
    ///
    /// # Errors
    /// Propagates backend/context errors (single-container slicing, D2D peer
    /// parsing, engine config validation).
    pub fn plan(&self, request: &PullRequest<'_>) -> Result<Vec<PlannedLaunch>, NativeEngineError> {
        let mut base_env = request.base_env.clone();
        let mut engine_config_overrides = OrderedJson::empty_object();
        if self.config.engine_type == "vllm" {
            let startup_environment = build_vllm_startup_environment(
                &self.config.startup_acceleration_config,
                &base_env,
            )?;
            engine_config_overrides = build_vllm_graph_reuse_engine_overrides(
                &self.config.startup_acceleration_config,
                request.role,
            );
            base_env.extend(startup_environment);
        }
        if let Some(extra_env) = request.extra_env {
            if !extra_env.is_empty() {
                base_env.extend(
                    extra_env
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone())),
                );
            }
        }
        if self.config.engine_type == "vllm" && self.config.enable_dp_scale_up {
            base_env.insert(
                VLLM_ASCEND_MOE_DISTRIBUTE_V3_ENV.to_string(),
                "1".to_string(),
            );
        }
        if let Some(pod_ip) = base_env.get("POD_IP").filter(|ip| !ip.is_empty()).cloned() {
            if base_env.get("VLLM_HOST_IP").is_none_or(|ip| ip.is_empty()) {
                base_env.insert("VLLM_HOST_IP".to_string(), pod_ip);
            }
        }
        if base_env
            .get("MOONCAKE_ASCEND_IPV6_EXPERIMENT")
            .is_some_and(|value| value == "1")
        {
            base_env
                .entry("MC_USE_IPV6".to_string())
                .or_insert_with(|| "1".to_string());
        }

        let mut planned = Vec::with_capacity(request.endpoints.len());
        for (index, endpoint) in request.endpoints.iter().enumerate() {
            let mut environment = base_env.clone();
            if self.config.enable_multi_endpoints {
                let device_ids =
                    self.endpoint_visible_device_ids(&environment, index, self.config.device_num)?;
                environment.insert("ASCEND_RT_VISIBLE_DEVICES".to_string(), device_ids);
            }
            let peer_ips = get_d2d_peer_ips(endpoint.id, request.d2d_peer_ips)?;
            let business_port: i64 = endpoint.business_port.trim().parse().map_err(|_| {
                NativeEngineError::new(format!(
                    "invalid literal for int() with base 10: '{}'",
                    endpoint.business_port
                ))
            })?;
            let context = LaunchContext {
                role: request.role,
                instance_id: request.instance_id,
                dp_rank: endpoint.id,
                node_rank: request.node_rank,
                host: endpoint.ip.clone(),
                business_port,
                config_path: self.config.config_path.clone(),
                master_dp_ip: Some(request.master_dp_ip.to_string()),
                kv_port: if self.config.single_container_flag {
                    self.config.kv_port
                } else {
                    None
                },
                lookup_rpc_port: if self.config.single_container_flag {
                    self.config.lookup_rpc_port
                } else {
                    None
                },
                dp_rpc_port: if self.config.single_container_flag {
                    self.config.dp_rpc_port
                } else {
                    None
                },
                d2d_peer_ips: peer_ips,
                environment,
                headless: endpoint.headless,
                snapshot_metadata: self.config.snapshot_metadata.clone(),
                engine_config_overrides: engine_config_overrides.clone(),
            };
            let spec = self.backend.prepare(&context)?;
            planned.push(PlannedLaunch {
                endpoint_id: endpoint.id,
                spec,
            });
        }
        Ok(planned)
    }

    /// Launch native engine subprocesses for every endpoint on this node.
    ///
    /// # Errors
    /// Returns `Failed to pull engine: ...` after stopping every endpoint that
    /// already started (Python rollback contract).
    pub fn pull(
        &mut self,
        request: &PullRequest<'_>,
        now: Instant,
    ) -> Result<(), NativeEngineError> {
        let planned = self
            .plan(request)
            .map_err(|error| NativeEngineError::new(format!("Failed to pull engine: {error}")))?;
        let mut started = Vec::new();
        for launch in planned {
            match self.supervisor.start(
                launch.endpoint_id,
                launch.spec.command,
                launch.spec.probe,
                now,
            ) {
                Ok(started_now) => {
                    if started_now {
                        started.push(launch.endpoint_id);
                    }
                }
                Err(error) => {
                    for endpoint_id in started.iter().rev() {
                        self.supervisor.stop(*endpoint_id);
                    }
                    return Err(NativeEngineError::new(format!(
                        "Failed to pull engine: {error}"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Stop every native process group and return the stopped PIDs.
    pub fn stop(&mut self) -> Vec<u32> {
        self.supervisor.stop_all()
    }

    /// `SIGKILL` vLLM worker children for the given endpoints (or all local).
    pub fn kill_workers(&mut self, endpoint_ids: Option<&[i64]>) -> KillWorkersReport {
        self.supervisor.kill_workers(endpoint_ids)
    }

    /// Snapshot of engine PIDs.
    #[must_use]
    pub fn pid_list(&self) -> Vec<u32> {
        self.supervisor.pid_list()
    }

    /// Remap supervisor runtime keys after a host snapshot restore.
    ///
    /// # Errors
    /// [`crate::error::NodeManagerError::Spawn`] when the counts differ.
    pub fn rebind_endpoints_after_restore(
        &mut self,
        endpoints: &[Endpoint],
        now: Instant,
    ) -> Result<BTreeMap<i64, i64>, crate::error::NodeManagerError> {
        let ids: Vec<i64> = endpoints.iter().map(|endpoint| endpoint.id).collect();
        self.supervisor.rebind_endpoint_ids(&ids, now)
    }

    /// Observe one endpoint's runtime state.
    pub fn runtime_state(
        &mut self,
        endpoint: &Endpoint,
        _instance_id: i64,
        now: Instant,
    ) -> Result<RuntimeState, NativeEngineError> {
        let port: u16 = endpoint.business_port.trim().parse().map_err(|_| {
            NativeEngineError::new(format!(
                "invalid literal for int() with base 10: '{}'",
                endpoint.business_port
            ))
        })?;
        Ok(self.supervisor.state(endpoint.id, &endpoint.ip, port, now))
    }

    /// Native metrics URL for a routable local endpoint.
    #[must_use]
    pub fn metrics_target(&self, endpoint: &Endpoint) -> Option<String> {
        if endpoint.headless {
            return None;
        }
        let probe = self.supervisor.probe_spec(endpoint.id)?;
        let scheme = if probe
            .tls_config
            .as_ref()
            .is_some_and(|config| config.enable_tls)
        {
            "https"
        } else {
            "http"
        };
        Some(format!(
            "{scheme}://{}/metrics",
            format_address(&endpoint.ip, endpoint.business_port.trim())
        ))
    }

    /// Relaunch the native engines in place (stop → banner → pull).
    ///
    /// # Errors
    /// Propagates the pull failure after the old engines were stopped.
    pub fn restart(
        &mut self,
        request: &PullRequest<'_>,
        now: Instant,
        timestamp: &str,
    ) -> Result<(), NativeEngineError> {
        self.stop();
        self.restart_count += 1;
        print!(
            "{}",
            relaunch_banner(self.restart_count, request.instance_id, timestamp)
        );
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
        self.pull(request, now)
    }

    /// Wait until every non-headless endpoint's readiness probe succeeds.
    ///
    /// `None` uses the longest configured probe startup timeout (default 60s).
    pub fn wait_ready(
        &mut self,
        endpoints: &[Endpoint],
        timeout: Option<Duration>,
        now: Instant,
    ) -> bool {
        let http_endpoints: Vec<&Endpoint> = endpoints
            .iter()
            .filter(|endpoint| !endpoint.headless)
            .collect();
        let timeout = timeout.unwrap_or_else(|| {
            let longest = http_endpoints
                .iter()
                .filter_map(|endpoint| self.supervisor.probe_spec(endpoint.id))
                .map(|probe| Duration::from_secs(probe.startup_timeout_seconds))
                .max();
            longest.unwrap_or(Duration::from_secs(60))
        });
        let deadline = now + timeout;
        for endpoint in http_endpoints {
            let Ok(port) = endpoint.business_port.trim().parse::<u16>() else {
                return false;
            };
            loop {
                if Instant::now() >= deadline {
                    return false;
                }
                if self
                    .supervisor
                    .state(endpoint.id, &endpoint.ip, port, Instant::now())
                    == RuntimeState::Ready
                {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        true
    }

    /// Deaths `(pid, endpoint_id)` for the daemon's death handling.
    pub fn health_check(&mut self) -> Vec<(u32, i64)> {
        self.supervisor.dead_pids()
    }

    /// Visible device ids for one engine process.
    fn endpoint_visible_device_ids(
        &self,
        environment: &BTreeMap<String, String>,
        index: usize,
        device_size: i64,
    ) -> Result<String, NativeEngineError> {
        let start_devices = environment
            .get("MOTOR_START_DEVICES")
            .map(|value| value.trim())
            .unwrap_or_default();
        if start_devices.is_empty() {
            self.calc_visible_device_ids(index, device_size)
        } else {
            self.slice_start_devices(start_devices, index)
        }
    }

    fn slice_start_devices(
        &self,
        start_devices: &str,
        index: usize,
    ) -> Result<String, NativeEngineError> {
        let cards: Vec<&str> = start_devices
            .split(',')
            .map(str::trim)
            .filter(|card| !card.is_empty())
            .collect();
        let local_world_size = self.config.parallel_config.local_world_size;
        let start = i64::try_from(index).unwrap_or(i64::MAX) * local_world_size;
        let end = start + local_world_size;
        if start < 0 || end > i64::try_from(cards.len()).unwrap_or(i64::MAX) {
            return Err(NativeEngineError::new(format!(
                "MOTOR_START_DEVICES={start_devices:?} has {count} card(s); endpoint index={index} \
                 needs {local_world_size} card(s) at offset {start}",
                count = cards.len()
            )));
        }
        Ok(cards[start as usize..end as usize].join(","))
    }

    fn calc_visible_device_ids(
        &self,
        index: usize,
        device_size: i64,
    ) -> Result<String, NativeEngineError> {
        if device_size <= 0 {
            return Err(NativeEngineError::new(
                "device_num must be greater than 0 to derive visible devices",
            ));
        }
        let local_world_size = self.config.parallel_config.local_world_size;
        let start_device_id =
            i64::try_from(index).unwrap_or(i64::MAX) * local_world_size % device_size;
        let end_device_id = start_device_id + local_world_size;
        let mut device_ids: Vec<i64> = if end_device_id > device_size {
            (start_device_id..device_size)
                .chain(0..(end_device_id - device_size))
                .collect()
        } else {
            (start_device_id..end_device_id).collect()
        };
        if self.config.single_container_flag {
            device_ids = device_ids
                .into_iter()
                .map(|device| device + self.config.device_offset)
                .collect();
        }
        Ok(device_ids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(","))
    }
}

impl<P: ProcessSpawner> NativeEngineService<P, HttpReadinessProbe> {
    /// Build the service with the production HTTP readiness probe.
    ///
    /// # Errors
    /// Unsupported engine types and missing config fields.
    pub fn with_spawner(
        config: NativeEngineServiceConfig,
        spawner: P,
        stop_grace: Duration,
    ) -> Result<Self, NativeEngineError> {
        let backend = config.build_backend()?;
        Ok(Self::new(
            config,
            backend,
            ProcessSupervisor::with_spawner(spawner, stop_grace),
        ))
    }
}

/// Engine relaunch banner printed between the old and new engine logs.
#[must_use]
pub fn relaunch_banner(count: u64, instance_id: i64, timestamp: &str) -> String {
    format!(
        "\n{} [ENGINE RELAUNCH #{count}] instance_id={instance_id} {timestamp} {}\n",
        "=".repeat(24),
        "=".repeat(24)
    )
}

fn get_d2d_peer_ips(
    endpoint_id: i64,
    d2d_peer_ips: Option<&[String]>,
) -> Result<Vec<String>, NativeEngineError> {
    let Some(entries) = d2d_peer_ips else {
        return Ok(Vec::new());
    };
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let endpoint_id_text = endpoint_id.to_string();
    let mut peers = Vec::new();
    for entry in entries {
        let Some((encoded_id, ip)) = entry.split_once(':') else {
            return Err(NativeEngineError::new(
                "not enough values to unpack (expected 2, got 1)",
            ));
        };
        if encoded_id == endpoint_id_text {
            peers.push(ip.to_string());
        }
    }
    Ok(peers)
}
