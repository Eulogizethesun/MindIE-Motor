// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Liveness / readiness decisions (`domain/probe.py`).
//!
//! The daemon heartbeat lives in the role SHM, which is an OS touch point.
//! This crate only declares the [`DaemonLivenessProvider`] port; the concrete
//! shared-memory reader lands with the service layer (p17). The probe itself
//! performs no HTTP: callers map [`LivenessResult`] / [`ReadinessResult`] onto
//! status codes.

use std::collections::BTreeMap;

use motor_types::{Instance, PDRole};

use crate::instance_manager::InstanceManager;
use crate::scheduling::{is_decode_colocation_instance, InstanceReadiness};

/// Result of reading role SHM: master/standby and daemon heartbeat liveness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RoleHeartbeatResult {
    pub is_master: bool,
    pub heartbeat_stale: bool,
    /// The current process is orphaned (parent is not the daemon).
    pub orphaned: bool,
    /// Lock renew failed; stay out of the inference service.
    pub isolated: bool,
}

/// Liveness probe decision (route layer maps to HTTP 200/503).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivenessResult {
    Ok,
    DaemonExited,
    HeartbeatStale,
}

impl LivenessResult {
    /// Frozen decision string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::DaemonExited => "daemon_exited",
            Self::HeartbeatStale => "heartbeat_stale",
        }
    }
}

/// Readiness probe decision (route layer maps to HTTP 200/503).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadinessResult {
    OkMaster,
    OkStandby,
    NotMaster,
    HeartbeatStale,
    DaemonExited,
}

impl ReadinessResult {
    /// Frozen decision string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OkMaster => "ok_master",
            Self::OkStandby => "ok_standby",
            Self::NotMaster => "not_master",
            Self::HeartbeatStale => "heartbeat_stale",
            Self::DaemonExited => "daemon_exited",
        }
    }

    /// Whether this result is a positive (`ok_*`) outcome.
    #[must_use]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::OkMaster | Self::OkStandby)
    }
}

/// Output of [`ReadinessProbe::check`] for the route layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadinessProbeOutput {
    pub result: ReadinessResult,
    pub is_ready: bool,
    pub instance_readiness: Option<InstanceReadiness>,
}

/// Provides daemon liveness and master/standby role from role SHM. No HTTP.
pub trait DaemonLivenessProvider {
    /// Read role SHM (and the optional orphan check). Never raises.
    fn read_role_and_heartbeat(&self) -> RoleHeartbeatResult;
}

/// Read-only instance view needed by the readiness decision.
pub trait InstanceReadinessSource {
    fn required_instances_status(&self) -> InstanceReadiness;
    fn available_instances(&self, role: Option<PDRole>) -> BTreeMap<i64, Instance>;
}

impl InstanceReadinessSource for InstanceManager {
    fn required_instances_status(&self) -> InstanceReadiness {
        self.get_required_instances_status()
    }

    fn available_instances(&self, role: Option<PDRole>) -> BTreeMap<i64, Instance> {
        self.get_available_instances(role)
    }
}

/// Liveness decision only. No HTTP.
#[derive(Debug, Clone, Copy)]
pub struct LivenessProbe<'a, P: DaemonLivenessProvider + ?Sized> {
    provider: &'a P,
}

impl<'a, P: DaemonLivenessProvider + ?Sized> LivenessProbe<'a, P> {
    /// Borrow a provider and build the probe.
    #[must_use]
    pub const fn new(provider: &'a P) -> Self {
        Self { provider }
    }

    /// Liveness decision.
    #[must_use]
    pub fn check(&self) -> LivenessResult {
        let result = self.provider.read_role_and_heartbeat();
        if result.orphaned {
            LivenessResult::DaemonExited
        } else if result.heartbeat_stale {
            LivenessResult::HeartbeatStale
        } else {
            LivenessResult::Ok
        }
    }
}

/// Readiness decision only. No HTTP.
#[derive(Debug, Clone, Copy)]
pub struct ReadinessProbe<
    'a,
    D: DaemonLivenessProvider + ?Sized,
    S: InstanceReadinessSource + ?Sized,
> {
    daemon: &'a D,
    instance_manager: &'a S,
    enable_master_standby: bool,
    allow_decode_only: bool,
}

impl<'a, D: DaemonLivenessProvider + ?Sized, S: InstanceReadinessSource + ?Sized>
    ReadinessProbe<'a, D, S>
{
    /// Build a readiness probe.
    #[must_use]
    pub const fn new(
        daemon: &'a D,
        instance_manager: &'a S,
        enable_master_standby: bool,
        allow_decode_only: bool,
    ) -> Self {
        Self {
            daemon,
            instance_manager,
            enable_master_standby,
            allow_decode_only,
        }
    }

    /// Whether decode-only topology can serve through hybrid fallback.
    #[must_use]
    pub const fn allow_decode_only(&self) -> bool {
        self.allow_decode_only
    }

    /// Apply a hot-reloaded decode co-location policy.
    pub const fn set_allow_decode_only(&mut self, value: bool) {
        self.allow_decode_only = value;
    }

    /// Readiness decision.
    #[must_use]
    pub fn check(&self) -> ReadinessProbeOutput {
        let readiness = self.instance_manager.required_instances_status();
        let is_run = if readiness == InstanceReadiness::OnlyDecode {
            let decode_instances = self
                .instance_manager
                .available_instances(Some(PDRole::Decode));
            self.allow_decode_only && decode_instances.values().any(is_decode_colocation_instance)
        } else {
            readiness.is_run(false)
        };

        let result = self.daemon.read_role_and_heartbeat();
        let decision = if result.orphaned {
            ReadinessResult::DaemonExited
        } else if result.heartbeat_stale {
            ReadinessResult::HeartbeatStale
        } else if self.enable_master_standby {
            if result.isolated || !result.is_master {
                // Standby stays not-ready, same as before this policy existed:
                // workers still run so promotion can become ready without a
                // cold start.
                ReadinessResult::NotMaster
            } else {
                ReadinessResult::OkMaster
            }
        } else {
            ReadinessResult::OkStandby
        };
        let is_ready = decision.is_ok() && is_run;
        ReadinessProbeOutput {
            result: decision,
            is_ready,
            instance_readiness: Some(readiness),
        }
    }
}
