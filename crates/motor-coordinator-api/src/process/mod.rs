// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Coordinator process model (PLAN.md p18).
//!
//! Ports the process half of `motor/coordinator/daemon/` and
//! `motor/coordinator/process/`:
//!
//! * [`topology`] — role counts, port ownership, metaserver ports, scheduler
//!   shared-memory names and the frozen role spawn argv;
//! * [`role_shm_writer`] — the daemon-owned 9-byte role region: create /
//!   takeover, heartbeat thread, role-byte semantics and unlink-on-stop;
//! * [`reuseport`] — the per-worker `SO_REUSEPORT` binder with the inherited-fd
//!   fallback and the Python log line;
//! * [`restart`] — the sliding-window restart limiter (5 per minute, measured
//!   per supervised child);
//! * [`shutdown`] — the three-stage termination (`TERM -> join 10 s -> KILL`)
//!   in reverse start order;
//! * [`daemon`] — the batch B takeover: role SHM ownership, role spawn in
//!   start order, restart supervision, reverse-order stop and the A8.4
//!   provenance document;
//! * [`orphan`] — `ppid`-based orphan detection shared by the role processes.

pub mod daemon;
#[cfg(unix)]
pub mod kv_usage_publisher;
pub mod orphan;
pub mod restart;
pub mod reuseport;
pub mod role_shm_writer;
#[cfg(unix)]
pub mod scheduler_process;
pub mod shutdown;
pub mod topology;

/// A supervised Coordinator role.
///
/// The daemon itself is not a role: it supervises exactly these three.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// Management plane (`MgmtProcess`).
    Mgmt,
    /// Observability plane (`ObsProcess`).
    Obs,
    /// Inference API workers (`InferenceWorkers`).
    Infer,
}

impl Role {
    /// All supervised roles in start order (`Mgmt -> Obs -> Infer`).
    pub const ALL: [Self; 3] = [Self::Mgmt, Self::Obs, Self::Infer];

    /// All supervised roles in stop order (`Infer -> Obs -> Mgmt`).
    pub const STOP_ORDER: [Self; 3] = [Self::Infer, Self::Obs, Self::Mgmt];

    /// `--role` value frozen by `capabilities/runtime-dispatch.json`.
    #[must_use]
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Mgmt => "mgmt",
            Self::Obs => "obs",
            Self::Infer => "infer",
        }
    }

    /// Process key used in logs and the restart limiter
    /// (`process/constants.py`).
    #[must_use]
    pub fn process_key(self) -> &'static str {
        match self {
            Self::Mgmt => "MgmtProcess",
            Self::Obs => "ObsProcess",
            Self::Infer => "InferenceWorkers",
        }
    }
}

pub use daemon::{
    provenance_document, resolve_config_snapshot, resolve_config_source, CoordinatorDaemon,
    DaemonError, DaemonSettings, DEFAULT_PROVENANCE_PATH,
};
pub use orphan::{OrphanGuard, ParentPidFn};
pub use restart::{RestartLimiter, RestartOutcome, RestartSupervisor};
pub use reuseport::{bind_worker_listener, BindMode, BoundWorker, ReusePortError};
pub use role_shm_writer::RoleShmWriter;
#[cfg(unix)]
pub use scheduler_process::{
    SchedulerProcess, SchedulerRefreshSink, SchedulerShmConfig, SchedulerState,
};
pub use shutdown::{
    stop_all_roles, stop_role, ManagedProcess, ProcessChild, StopEvent, TERMINATE_TIMEOUT,
};
pub use topology::{scheduler_shm_names, spawn_argv, Topology, TopologyError, WorkerSpec};
