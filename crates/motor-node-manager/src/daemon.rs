// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Daemon lifecycle state machine (`motor/node_manager/core/daemon.py`).
//!
//! The daemon owns the service set, suicide arbitration (the single decision
//! point for pod rescheduling), the in-place engine restart serialization and
//! the local guard of the Controller-driven FT transaction. Process and HTTP
//! side effects are injected: services are [`DaemonService`] values, fault
//! reports go through [`FaultReporter`], and the engine FT hooks go through
//! [`EngineFtPort`] (p7 provides the real implementation).

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::endpoint_state::HeartbeatState;
use crate::error::NodeManagerError;
use crate::register::RestartParams;
use crate::services::{DaemonService, SERVICE_ENGINE};

/// Suicide arbitration inputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SuicideConfig {
    /// Consecutive abnormal observations that trigger suicide.
    pub threshold: u32,
    /// Arbitration cadence (`heartbeat_interval_seconds`).
    pub interval_seconds: f64,
    /// Whether an external supervisor restarts the container.
    pub restart_managed: bool,
}

impl Default for SuicideConfig {
    fn default() -> Self {
        Self {
            threshold: 5,
            interval_seconds: 3.0,
            restart_managed: true,
        }
    }
}

/// One arbitration round's facts.
#[derive(Debug, Clone, Copy)]
pub struct ArbitrationObservation<'a> {
    /// Endpoint-set generation (`HeartbeatState::generation`).
    pub generation: u64,
    /// Cold-start grace window.
    pub within_grace: bool,
    /// Active ABNORMAL endpoint ids.
    pub abnormal_ids: &'a [i64],
    /// Active NORMAL endpoint ids.
    pub normal_ids: &'a [i64],
}

/// What the daemon must do after one arbitration round.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArbitrationOutcome {
    /// Endpoint ids to report as dead engines.
    pub report_abnormal_ids: Vec<i64>,
    /// Whether the pod should reschedule.
    pub suicide: bool,
    /// Whether the endpoint set changed (counting window restarted).
    pub generation_reset: bool,
}

/// Suicide arbitration (5 consecutive ABNORMAL observations after the grace
/// window, unless the counter is frozen).
#[derive(Debug, Clone)]
pub struct SuicideArbiter {
    config: SuicideConfig,
    abnormal_count: u32,
    freeze_until: Option<Instant>,
    should_suicide: bool,
    last_generation: Option<u64>,
    seen_normal_ep_ids: BTreeSet<i64>,
    reported_abnormal_ep_ids: BTreeSet<i64>,
}

impl SuicideArbiter {
    /// Build an arbiter with the frozen threshold/interval.
    #[must_use]
    pub fn new(config: SuicideConfig) -> Self {
        Self {
            config,
            abnormal_count: 0,
            freeze_until: None,
            should_suicide: false,
            last_generation: None,
            seen_normal_ep_ids: BTreeSet::new(),
            reported_abnormal_ep_ids: BTreeSet::new(),
        }
    }

    /// Current configuration.
    #[must_use]
    pub fn config(&self) -> SuicideConfig {
        self.config
    }

    /// Update the restart-managed flag after a config reload.
    pub fn set_restart_managed(&mut self, restart_managed: bool) {
        self.config.restart_managed = restart_managed;
    }

    /// Current consecutive abnormal count.
    #[must_use]
    pub fn abnormal_count(&self) -> u32 {
        self.abnormal_count
    }

    /// One arbitration round.
    pub fn observe(
        &mut self,
        observation: ArbitrationObservation<'_>,
        now: Instant,
    ) -> ArbitrationOutcome {
        if self.last_generation != Some(observation.generation) {
            self.last_generation = Some(observation.generation);
            self.abnormal_count = 0;
            self.should_suicide = false;
            return ArbitrationOutcome {
                generation_reset: true,
                ..ArbitrationOutcome::default()
            };
        }
        if self.is_frozen(now) || observation.within_grace {
            self.abnormal_count = 0;
            return ArbitrationOutcome::default();
        }
        self.seen_normal_ep_ids
            .extend(observation.normal_ids.iter().copied());
        if observation.abnormal_ids.is_empty() {
            self.abnormal_count = 0;
            self.reported_abnormal_ep_ids.clear();
            return ArbitrationOutcome::default();
        }
        let mut to_report = Vec::new();
        for endpoint_id in observation.abnormal_ids {
            if self.reported_abnormal_ep_ids.contains(endpoint_id) {
                continue;
            }
            if !self.seen_normal_ep_ids.contains(endpoint_id) {
                // Never NORMAL yet: cold start (model loading), not a death.
                continue;
            }
            self.reported_abnormal_ep_ids.insert(*endpoint_id);
            to_report.push(*endpoint_id);
        }
        self.abnormal_count = self.abnormal_count.saturating_add(1);
        let mut suicide = false;
        if self.abnormal_count >= self.config.threshold {
            if self.config.restart_managed {
                self.should_suicide = true;
                suicide = true;
            } else {
                // docker-only deployment: keep the NodeManager alive.
                self.abnormal_count = 0;
            }
        }
        ArbitrationOutcome {
            report_abnormal_ids: to_report,
            suicide,
            generation_reset: false,
        }
    }

    /// Freeze arbitration for `seconds`; never shortens an existing deadline.
    pub fn freeze(&mut self, seconds: f64, now: Instant) {
        let requested = now + Duration::from_secs_f64(seconds.max(0.0));
        self.freeze_until = Some(match self.freeze_until {
            Some(existing) if existing > requested => existing,
            _ => requested,
        });
        self.abnormal_count = 0;
        self.should_suicide = false;
    }

    /// Resume arbitration immediately (container-restart fallback).
    pub fn unfreeze(&mut self) {
        self.freeze_until = None;
    }

    /// Whether the freeze deadline is still in the future.
    #[must_use]
    pub fn is_frozen(&self, now: Instant) -> bool {
        self.freeze_until.is_some_and(|until| now < until)
    }

    /// Whether the pod should reschedule.
    #[must_use]
    pub fn should_suicide(&self) -> bool {
        self.should_suicide
    }

    /// Clear the previous fault episode after a successful engine relaunch.
    pub fn reset_after_relaunch(&mut self) {
        self.freeze_until = None;
        self.abnormal_count = 0;
        self.should_suicide = false;
        self.reported_abnormal_ep_ids.clear();
    }
}

/// Fault-report side effect (`ControllerApiClient.report_software_fault`).
pub trait FaultReporter {
    /// Return `true` only when the Controller explicitly accepted the fault.
    fn report_software_fault(&mut self, payload: &Value) -> bool;
}

/// Engine FT side effects owned by the native engine service (p7).
pub trait EngineFtPort {
    /// Exclude committed scale-down ranks from runtime fault detection.
    fn retire_endpoints(&mut self, endpoint_ids: &[i64]);
    /// Promote the new DP master after a committed scale-down.
    fn promote_virtual_inference_target(&mut self, dp_master_rank: i64);
}

/// No engine service: batch 1 (no native engine yet) and KV-only pods.
#[derive(Debug, Default)]
pub struct NoEngineFt;

impl EngineFtPort for NoEngineFt {
    fn retire_endpoints(&mut self, _endpoint_ids: &[i64]) {}
    fn promote_virtual_inference_target(&mut self, _dp_master_rank: i64) {}
}

/// Identity and timing facts for one fault-report round.
#[derive(Debug, Clone, Copy)]
pub struct FaultContext<'a> {
    /// Pod IP reported in the fault payload.
    pub pod_ip: &'a str,
    /// NodeManager port reported in the fault payload.
    pub node_manager_port: i64,
    /// Whether the in-place relaunch is enabled (freeze only when it is).
    pub enable_relaunch: bool,
    /// Suicide freeze requested after an accepted report.
    pub freeze_seconds: f64,
    /// Arbitration clock.
    pub now: Instant,
}

/// In-place engine restart errors (route maps them to 409/400).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartError {
    /// A second relaunch started while one is in progress.
    InProgress,
    /// The relaunch cannot resolve its launch parameters.
    Param(String),
    /// The relaunch failed after resolving its parameters.
    Other(String),
}

impl From<RestartError> for NodeManagerError {
    fn from(error: RestartError) -> Self {
        match error {
            RestartError::InProgress => Self::RestartInProgress,
            RestartError::Param(reason) | RestartError::Other(reason) => Self::RestartParam(reason),
        }
    }
}

/// Daemon state owner.
pub struct Daemon {
    services: Vec<Box<dyn DaemonService>>,
    /// Suicide arbitration state.
    pub arbiter: SuicideArbiter,
    engine_restart_in_progress: bool,
    engine_ft_transaction_id: Option<String>,
    engine_ft_paused: bool,
    retired_endpoint_ids: HashSet<i64>,
    reported_dead_pids: HashSet<u32>,
    instance_id: Option<i64>,
}

impl Daemon {
    /// Build the daemon from instantiated services (registration order).
    #[must_use]
    pub fn new(services: Vec<Box<dyn DaemonService>>, arbiter: SuicideArbiter) -> Self {
        Self {
            services,
            arbiter,
            engine_restart_in_progress: false,
            engine_ft_transaction_id: None,
            engine_ft_paused: false,
            retired_endpoint_ids: HashSet::new(),
            reported_dead_pids: HashSet::new(),
            instance_id: None,
        }
    }

    /// Service names in registration order.
    #[must_use]
    pub fn service_names(&self) -> Vec<&str> {
        self.services.iter().map(|service| service.name()).collect()
    }

    /// Whether the native engine service is active.
    #[must_use]
    pub fn has_engine(&self) -> bool {
        self.services
            .iter()
            .any(|service| service.name() == SERVICE_ENGINE)
    }

    /// Record the instance id from the accepted start command.
    pub fn set_instance_id(&mut self, instance_id: i64) {
        self.instance_id = Some(instance_id);
    }

    /// Stop every service in reverse registration order.
    pub fn stop_all(&mut self) {
        for service in self.services.iter_mut().rev() {
            service.stop();
        }
    }

    /// Run every service's health check and collect death events.
    pub fn health_check_all(&mut self) -> Vec<(u32, i64)> {
        let mut deaths = Vec::new();
        for service in &mut self.services {
            deaths.extend(service.health_check());
        }
        deaths
    }

    /// Handle engine subprocess deaths: report to the Controller and freeze
    /// suicide only after the report was accepted.
    pub fn handle_engine_deaths(
        &mut self,
        deaths: &[(u32, i64)],
        reporter: &mut dyn FaultReporter,
        context: FaultContext<'_>,
    ) -> Vec<(u32, i64)> {
        let mut handled = Vec::new();
        for (pid, endpoint_id) in deaths {
            if self.retired_endpoint_ids.contains(endpoint_id) {
                continue;
            }
            if self.reported_dead_pids.contains(pid) {
                continue;
            }
            let Some(payload) = self.build_software_fault_payload(
                *endpoint_id,
                "Engine process died",
                context.pod_ip,
                context.node_manager_port,
            ) else {
                continue;
            };
            if reporter.report_software_fault(&payload) {
                if context.enable_relaunch {
                    self.arbiter.freeze(context.freeze_seconds, context.now);
                }
                self.reported_dead_pids.insert(*pid);
                handled.push((*pid, *endpoint_id));
            }
        }
        handled
    }

    /// Report ABNORMAL endpoints that were already NORMAL once.
    pub fn report_abnormal_endpoints(
        &mut self,
        endpoint_ids: &[i64],
        reporter: &mut dyn FaultReporter,
        context: FaultContext<'_>,
    ) -> Vec<i64> {
        let mut handled = Vec::new();
        for endpoint_id in endpoint_ids {
            let Some(payload) = self.build_software_fault_payload(
                *endpoint_id,
                "Engine process died",
                context.pod_ip,
                context.node_manager_port,
            ) else {
                continue;
            };
            if reporter.report_software_fault(&payload) {
                if context.enable_relaunch {
                    self.arbiter.freeze(context.freeze_seconds, context.now);
                }
                handled.push(*endpoint_id);
            }
        }
        handled
    }

    /// Build the software-fault payload; `None` before the first start command.
    #[must_use]
    pub fn build_software_fault_payload(
        &self,
        endpoint_id: i64,
        exception_message: &str,
        pod_ip: &str,
        node_manager_port: i64,
    ) -> Option<Value> {
        let instance_id = self.instance_id?;
        Some(json!({
            "exception_type": "EngineDeadError",
            "exception_message": exception_message,
            "engine_id": endpoint_id,
            "engine_status": 1,
            "pod_ip": pod_ip,
            "node_manager_port": node_manager_port.to_string(),
            "instance_id": instance_id,
        }))
    }

    /// Begin one in-place engine relaunch.
    ///
    /// # Errors
    /// [`RestartError::InProgress`] when another relaunch is running;
    /// [`RestartError::Param`] when the launch parameters are missing or the
    /// instance id does not match.
    pub fn begin_engine_restart(
        &mut self,
        instance_id: Option<i64>,
        params: Option<RestartParams>,
        freeze_seconds: f64,
        now: Instant,
    ) -> Result<RestartParams, RestartError> {
        if self.engine_restart_in_progress {
            return Err(RestartError::InProgress);
        }
        let Some(mut params) = params else {
            return Err(RestartError::Param("no engine start recorded".to_string()));
        };
        if instance_id.is_some_and(|requested| requested != params.instance_id) {
            return Err(RestartError::Param("instance id mismatch".to_string()));
        }
        self.engine_ft_paused = true;
        for endpoint in &mut params.endpoints {
            endpoint.engine_rank = None;
        }
        self.arbiter.freeze(freeze_seconds, now);
        self.engine_restart_in_progress = true;
        Ok(params)
    }

    /// Complete a successful relaunch: resume FT polling, end the fault episode.
    pub fn finish_engine_restart(&mut self) {
        self.engine_ft_paused = false;
        self.arbiter.reset_after_relaunch();
        self.engine_restart_in_progress = false;
    }

    /// Abort a relaunch: resume FT polling and unfreeze the fallback.
    pub fn abort_engine_restart(&mut self) {
        self.engine_ft_paused = false;
        self.arbiter.unfreeze();
        self.engine_restart_in_progress = false;
    }

    /// Whether a relaunch is running.
    #[must_use]
    pub fn is_engine_restart_in_progress(&self) -> bool {
        self.engine_restart_in_progress
    }

    /// Whether runtime FT polling is paused across a relaunch.
    #[must_use]
    pub fn is_engine_ft_paused(&self) -> bool {
        self.engine_ft_paused
    }

    /// Acquire or renew the local suicide guard for one scale-down transaction.
    ///
    /// # Errors
    /// [`NodeManagerError::ActiveTransaction`] when a different transaction
    /// owns a still-frozen guard.
    pub fn guard_engine_ft_transaction(
        &mut self,
        request_id: &str,
        lease_seconds: f64,
        now: Instant,
    ) -> Result<(), NodeManagerError> {
        if let Some(active) = &self.engine_ft_transaction_id {
            if active != request_id && self.arbiter.is_frozen(now) {
                return Err(NodeManagerError::ActiveTransaction(active.clone()));
            }
        }
        self.engine_ft_transaction_id = Some(request_id.to_string());
        self.arbiter.freeze(lease_seconds, now);
        Ok(())
    }

    /// Commit or abort only the transaction that currently owns the guard.
    ///
    /// # Errors
    /// [`NodeManagerError::StaleTransaction`] for a mismatched request id or
    /// [`NodeManagerError::UnmanagedEndpoints`] when a committed retirement
    /// set contains unknown ids.
    pub fn finalize_engine_ft_transaction(
        &mut self,
        request_id: &str,
        retired_endpoint_ids: &[i64],
        commit: bool,
        dp_master_rank: Option<i64>,
        heartbeat: &mut HeartbeatState,
        engine_ft: &mut dyn EngineFtPort,
    ) -> Result<(), NodeManagerError> {
        if self.engine_ft_transaction_id.as_deref() != Some(request_id) {
            return Err(NodeManagerError::StaleTransaction(request_id.to_string()));
        }
        let result = if commit {
            self.commit_retired_endpoints(retired_endpoint_ids, heartbeat, engine_ft)
        } else {
            Ok(())
        };
        self.engine_ft_transaction_id = None;
        self.arbiter.unfreeze();
        if result.is_ok() {
            if let Some(rank) = dp_master_rank.filter(|rank| *rank >= 0) {
                if commit {
                    engine_ft.promote_virtual_inference_target(rank);
                }
            }
        }
        result
    }

    /// Commit local DP retirement across heartbeat and fault detection.
    ///
    /// # Errors
    /// Propagates the heartbeat/FT validation error; neither is mutated on
    /// failure.
    pub fn commit_retired_endpoints(
        &mut self,
        endpoint_ids: &[i64],
        heartbeat: &mut HeartbeatState,
        engine_ft: &mut dyn EngineFtPort,
    ) -> Result<(), NodeManagerError> {
        if endpoint_ids.is_empty() {
            return Ok(());
        }
        heartbeat.validate_retire_endpoints(endpoint_ids)?;
        heartbeat.retire_endpoints(endpoint_ids)?;
        engine_ft.retire_endpoints(endpoint_ids);
        self.retired_endpoint_ids
            .extend(endpoint_ids.iter().copied());
        Ok(())
    }

    /// Committed retired endpoint ids.
    #[must_use]
    pub fn retired_endpoint_ids(&self) -> &HashSet<i64> {
        &self.retired_endpoint_ids
    }

    /// Forget a dead pid so a fresh process with the same pid is reported again.
    pub fn clear_reported_dead_pid(&mut self, pid: u32) {
        self.reported_dead_pids.remove(&pid);
    }

    /// Clear all reported dead pids (endpoint set replaced).
    pub fn clear_reported_dead_pids(&mut self) {
        self.reported_dead_pids.clear();
    }
}
