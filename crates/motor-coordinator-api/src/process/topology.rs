// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Coordinator role topology (`daemon/coordinator_daemon.py`,
//! `process/{base,mgmt_manager,obs_manager,inference_manager}.py`).
//!
//! The daemon starts `Mgmt -> Obs -> Infer` and stops them in reverse order.
//! Mgmt and Obs are single processes; the inference role owns
//! `inference_workers_config.num_workers` workers, each of which binds the
//! infer port itself through `SO_REUSEPORT` and (when enabled) serves its own
//! metaserver on `worker_metaserver_base_port + index`.
//!
//! The scheduler-owned shared-memory names embed the *scheduler* PID:
//! `mindie_workload_<pid>`, `mindie_kvusage_<pid>` and
//! `mindie_schedmetrics_<pid>` (`scheduler/runtime/scheduler_server.py`). The
//! daemon-owned role region keeps its fixed [`motor_config::ROLE_SHM_NAME`].

use std::path::Path;

use motor_config::coordinator::CoordinatorConfig;

use super::Role;

/// Upper bound for a TCP port (inclusive).
pub const MAX_TCP_PORT: u16 = 65_535;
/// Backlog used by every per-worker `SO_REUSEPORT` listener
/// (`inference_manager._LISTEN_BACKLOG`).
pub const LISTEN_BACKLOG: u16 = 2048;

/// Prefix of the scheduler workload shared-memory region.
pub const WORKLOAD_SHM_PREFIX: &str = "mindie_workload_";
/// Prefix of the KV-usage shared-memory region.
pub const KV_USAGE_SHM_PREFIX: &str = "mindie_kvusage_";
/// Prefix of the scheduler-metrics shared-memory region.
pub const SCHED_METRICS_SHM_PREFIX: &str = "mindie_schedmetrics_";

/// Why a configuration cannot be projected onto a role topology.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopologyError {
    /// A configured port is outside `1..=65535`.
    PortOutOfRange {
        /// Configuration field that carries the port.
        field: &'static str,
        /// The offending value.
        value: i64,
    },
    /// `num_workers` must be at least one.
    NoWorkers,
    /// `base + num_workers - 1` left the TCP port range.
    MetaserverRange {
        /// The configured base port.
        base: i64,
        /// Number of workers.
        workers: i64,
        /// The last derived port.
        last: i64,
    },
}

impl std::fmt::Display for TopologyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PortOutOfRange { field, value } => {
                write!(
                    formatter,
                    "{field} must be a TCP port in 1-65535, got {value}"
                )
            }
            Self::NoWorkers => write!(formatter, "num_workers must be >= 1"),
            Self::MetaserverRange {
                base,
                workers,
                last,
            } => write!(
                formatter,
                "worker_metaserver_base_port + num_workers - 1 must be in range 1-65535, \
                 got {base} + {workers} - 1 = {last}"
            ),
        }
    }
}

impl std::error::Error for TopologyError {}

/// One inference worker of the `infer` role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerSpec {
    /// Zero-based worker index; also selects the metaserver port.
    pub index: u32,
    /// Dedicated metaserver port, or `None` when the base port is disabled (`0`).
    pub metaserver_port: Option<u16>,
}

/// Resolved process topology of one Coordinator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topology {
    /// Bind host for the management/observability/inference listeners.
    pub host: String,
    /// `api_config.coordinator_api_mgmt_port`.
    pub mgmt_port: u16,
    /// `api_config.coordinator_obs_port`.
    pub obs_port: u16,
    /// `api_config.coordinator_api_infer_port` (shared through `SO_REUSEPORT`).
    pub infer_port: u16,
    /// Inference workers; length is `inference_workers_config.num_workers`.
    pub workers: Vec<WorkerSpec>,
}

/// Shared-memory regions owned by one scheduler process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchedulerShmNames {
    /// `mindie_workload_<pid>`.
    pub workload: String,
    /// `mindie_kvusage_<pid>`.
    pub kv_usage: String,
    /// `mindie_schedmetrics_<pid>`.
    pub sched_metrics: String,
}

/// Derive the scheduler shared-memory names for a concrete scheduler PID.
#[must_use]
pub fn scheduler_shm_names(owner_pid: u32) -> SchedulerShmNames {
    SchedulerShmNames {
        workload: format!("{WORKLOAD_SHM_PREFIX}{owner_pid}"),
        kv_usage: format!("{KV_USAGE_SHM_PREFIX}{owner_pid}"),
        sched_metrics: format!("{SCHED_METRICS_SHM_PREFIX}{owner_pid}"),
    }
}

fn port(value: i64, field: &'static str) -> Result<u16, TopologyError> {
    if (1..=i64::from(MAX_TCP_PORT)).contains(&value) {
        Ok(value as u16)
    } else {
        Err(TopologyError::PortOutOfRange { field, value })
    }
}

impl Topology {
    /// Project a validated [`CoordinatorConfig`] onto the role topology.
    ///
    /// Mirrors `CoordinatorConfig.validate()`: ports must be TCP ports and the
    /// metaserver range `base + num_workers - 1` must stay inside the port
    /// space. `worker_metaserver_base_port == 0` disables the sidecar.
    ///
    /// # Errors
    /// Returns [`TopologyError`] when the configuration cannot be projected.
    pub fn from_config(config: &CoordinatorConfig) -> Result<Self, TopologyError> {
        let mgmt_port = port(
            config.api_config.coordinator_api_mgmt_port,
            "coordinator_api_mgmt_port",
        )?;
        let obs_port = port(
            config.api_config.coordinator_obs_port,
            "coordinator_obs_port",
        )?;
        let infer_port = port(
            config.api_config.coordinator_api_infer_port,
            "coordinator_api_infer_port",
        )?;
        let workers_raw = config.inference_workers_config.num_workers;
        if workers_raw < 1 {
            return Err(TopologyError::NoWorkers);
        }
        let base_port = config.inference_workers_config.worker_metaserver_base_port;
        let workers = if base_port == 0 {
            (0..workers_raw)
                .map(|index| WorkerSpec {
                    index: index as u32,
                    metaserver_port: None,
                })
                .collect()
        } else {
            (1..=i64::from(MAX_TCP_PORT))
                .contains(&base_port)
                .then_some(())
                .ok_or(TopologyError::PortOutOfRange {
                    field: "worker_metaserver_base_port",
                    value: base_port,
                })?;
            let last = base_port + workers_raw - 1;
            if !(1..=i64::from(MAX_TCP_PORT)).contains(&last) {
                return Err(TopologyError::MetaserverRange {
                    base: base_port,
                    workers: workers_raw,
                    last,
                });
            }
            (0..workers_raw)
                .map(|index| WorkerSpec {
                    index: index as u32,
                    metaserver_port: Some((base_port + index) as u16),
                })
                .collect()
        };
        Ok(Self {
            host: config.api_config.coordinator_api_host.clone(),
            mgmt_port,
            obs_port,
            infer_port,
            workers,
        })
    }

    /// Number of processes the daemon spawns for `role`.
    ///
    /// Mgmt and Obs are single processes; Infer is `num_workers`
    /// (`inference_workers_config.num_workers`, at least one).
    #[must_use]
    pub fn role_count(&self, role: Role) -> usize {
        match role {
            Role::Mgmt | Role::Obs => 1,
            Role::Infer => self.workers.len(),
        }
    }

    /// TCP port owned by `role`.
    ///
    /// Every inference worker binds the *same* port because the listeners join
    /// one `SO_REUSEPORT` group; the daemon itself owns no port.
    #[must_use]
    pub fn role_port(&self, role: Role) -> u16 {
        match role {
            Role::Mgmt => self.mgmt_port,
            Role::Obs => self.obs_port,
            Role::Infer => self.infer_port,
        }
    }

    /// Whether `port` is served by exactly one role.
    #[must_use]
    pub fn port_owner(&self, port: u16) -> Option<Role> {
        Role::ALL
            .into_iter()
            .find(|role| self.role_port(*role) == port)
    }

    /// Total number of supervised role processes.
    #[must_use]
    pub fn process_count(&self) -> usize {
        Role::ALL
            .into_iter()
            .map(|role| self.role_count(role))
            .sum()
    }

    /// Metaserver port for one inference worker.
    ///
    /// # Errors
    /// Returns `None` when the index is outside `workers`.
    #[must_use]
    pub fn metaserver_port(&self, worker_index: u32) -> Option<u16> {
        self.workers
            .iter()
            .find(|worker| worker.index == worker_index)
            .and_then(|worker| worker.metaserver_port)
    }
}

/// Frozen role spawn argv (`daemon/role_adapter.py:SubprocessRoleAdapter.argv`).
///
/// `daemon_pid` travels through argv, never an environment variable; the config
/// snapshot path is the daemon-owned effective configuration (A22).
#[must_use]
pub fn spawn_argv(
    binary: &Path,
    role: Role,
    daemon_pid: u32,
    config_snapshot: &Path,
) -> Vec<String> {
    vec![
        binary.display().to_string(),
        "--role".to_string(),
        role.as_arg().to_string(),
        "--daemon-pid".to_string(),
        daemon_pid.to_string(),
        "--config".to_string(),
        config_snapshot.display().to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduler_names_embed_the_owner_pid() {
        let names = scheduler_shm_names(4242);
        assert_eq!(names.workload, "mindie_workload_4242");
        assert_eq!(names.kv_usage, "mindie_kvusage_4242");
        assert_eq!(names.sched_metrics, "mindie_schedmetrics_4242");
    }

    #[test]
    fn spawn_argv_matches_the_frozen_role_adapter_contract() {
        let argv = spawn_argv(
            Path::new("/opt/bin/motor-coordinator"),
            Role::Mgmt,
            77,
            Path::new("/tmp/config.json"),
        );
        assert_eq!(
            argv,
            vec![
                "/opt/bin/motor-coordinator",
                "--role",
                "mgmt",
                "--daemon-pid",
                "77",
                "--config",
                "/tmp/config.json",
            ]
        );
    }
}
