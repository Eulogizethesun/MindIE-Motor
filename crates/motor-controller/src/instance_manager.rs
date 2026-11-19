// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Instance registry and lifecycle driver (PLAN.md p8 batch 1).
//!
//! Ports `motor/controller/core/instance_manager.py` up to the state machine:
//! add/remove, heartbeat handling, forced separation and the management loop's
//! heartbeat-timeout flow. ETCD persistence, restore, master/standby and
//! observability alarms are p8 batch 2 and are intentionally absent here.
//!
//! OS/HTTP touch points sit behind [`NodeManagerProbe`] and [`ShutdownSink`]
//! so the state machine is testable with a fixed [`Clock`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use motor_config::controller::ControllerConfig;
use motor_types::{
    HeartbeatMsg, InsConditionEvent, InsStatus, Instance, NodeManagerInfo, ObserverEvent,
};

use crate::instance_state;
use crate::observer::Observer;
use crate::state_machine;

/// Wall clock used for heartbeat windows.
pub trait Clock: Send + Sync {
    /// Seconds since the Unix epoch.
    fn now(&self) -> f64;
}

/// Default clock backed by the system time.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs_f64())
            .unwrap_or(0.0)
    }
}

/// Direct NodeManager health probe used before ACTIVE → INACTIVE.
pub trait NodeManagerProbe: Send + Sync {
    /// `NodeManagerApiClient.query_status`: `Ok(true)` when every endpoint the
    /// NodeManager owns is normal. Errors and malformed responses count as
    /// abnormal, matching the Python `except` branches.
    fn query_status(&self, node_manager: &NodeManagerInfo) -> Result<bool, String>;
}

/// Partial-loss shutdown dispatch (`NodeManagerApiClient.stop`).
pub trait ShutdownSink: Send + Sync {
    /// Ask one surviving NodeManager to exit.
    fn stop_node_manager(&self, node_manager: &NodeManagerInfo) -> Result<(), String>;
}

/// Probe that always reports normal; used before batch 2 wires HTTP.
#[derive(Debug, Default, Clone, Copy)]
pub struct AlwaysHealthyProbe;

impl NodeManagerProbe for AlwaysHealthyProbe {
    fn query_status(&self, _node_manager: &NodeManagerInfo) -> Result<bool, String> {
        Ok(true)
    }
}

/// Shutdown sink that records nothing (batch 1 default).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopShutdownSink;

impl ShutdownSink for NoopShutdownSink {
    fn stop_node_manager(&self, _node_manager: &NodeManagerInfo) -> Result<(), String> {
        Ok(())
    }
}

/// Timing knobs copied from [`ControllerConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceManagerConfig {
    /// `instance_config.instance_manager_check_interval` (seconds).
    pub check_interval_seconds: u64,
    /// `fault_tolerance_config.enable_dp_scale_down` (p9/p10).
    pub enable_dp_scale_down: bool,
}

impl From<&ControllerConfig> for InstanceManagerConfig {
    fn from(config: &ControllerConfig) -> Self {
        Self {
            check_interval_seconds: u64::try_from(
                config.instance_config.instance_manager_check_interval,
            )
            .unwrap_or(1),
            enable_dp_scale_down: config.fault_tolerance_config.enable_fault_tolerance
                && config.fault_tolerance_config.enable_dp_scale_down,
        }
    }
}

/// Heartbeat API failure classes (`HEARTBEAT_HANDLER_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatError {
    /// Unknown instance; NodeManager must re-register (503).
    ReRegister,
    /// The pod is unknown or the status key-set mismatched (500).
    UpdateFailed,
    /// No legal transition for the detected event (500).
    TransitionFailed,
}

/// Result of one management-loop pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagementTick {
    /// Ids that changed state.
    pub changed: Vec<i64>,
    /// Ids whose detected event had no legal transition.
    pub failed: Vec<i64>,
}

#[derive(Debug, Default)]
struct ManagerState {
    instances: BTreeMap<i64, Instance>,
    /// Instances forcibly separated; heartbeats must not reactivate them.
    forced_separated: BTreeSet<i64>,
    /// Instance ids whose partial-loss shutdown was already dispatched.
    partial_loss_shutdown_sent: BTreeSet<i64>,
}

/// Controller instance registry.
pub struct InstanceManager {
    config: InstanceManagerConfig,
    state: Mutex<ManagerState>,
    observers: Mutex<Vec<Arc<dyn Observer>>>,
    probe: Arc<dyn NodeManagerProbe>,
    shutdown: Arc<dyn ShutdownSink>,
    clock: Arc<dyn Clock>,
}

impl InstanceManager {
    /// Create a manager with default ports and the system clock.
    #[must_use]
    pub fn new(config: InstanceManagerConfig) -> Self {
        Self::with_ports(
            config,
            Arc::new(AlwaysHealthyProbe),
            Arc::new(NoopShutdownSink),
            Arc::new(SystemClock),
        )
    }

    /// Create a manager with explicit ports (tests inject a fixed clock).
    #[must_use]
    pub fn with_ports(
        config: InstanceManagerConfig,
        probe: Arc<dyn NodeManagerProbe>,
        shutdown: Arc<dyn ShutdownSink>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            config,
            state: Mutex::new(ManagerState::default()),
            observers: Mutex::new(Vec::new()),
            probe,
            shutdown,
            clock,
        }
    }

    /// Copy the timing knobs from a parsed controller configuration.
    #[must_use]
    pub fn from_controller_config(config: &ControllerConfig) -> Self {
        Self::new(InstanceManagerConfig::from(config))
    }

    /// Effective check interval used by the management loop.
    #[must_use]
    pub fn check_interval_seconds(&self) -> u64 {
        self.config.check_interval_seconds
    }

    /// Whether DP scale-down coordination is enabled (p9/p10).
    #[must_use]
    pub fn dp_scale_down_enabled(&self) -> bool {
        self.config.enable_dp_scale_down
    }

    /// Attach an observer (idempotent by pointer identity is not required;
    /// Python appends each distinct object once).
    pub fn attach(&self, observer: Arc<dyn Observer>) {
        let mut observers = self.observers.lock().expect("observers lock");
        if !observers
            .iter()
            .any(|existing| Arc::ptr_eq(existing, &observer))
        {
            observers.push(observer);
        }
    }

    /// Number of observers currently attached.
    #[must_use]
    pub fn observer_count(&self) -> usize {
        self.observers.lock().expect("observers lock").len()
    }

    fn notify(&self, instance: &Instance, event: ObserverEvent) {
        let observers: Vec<Arc<dyn Observer>> = self
            .observers
            .lock()
            .expect("observers lock")
            .iter()
            .cloned()
            .collect();
        for observer in observers {
            observer.update(instance, event);
        }
    }

    /// Insert an instance. Returns false when the id already exists.
    pub fn add_instance(&self, mut instance: Instance) -> bool {
        let now = self.clock.now();
        instance_state::initialize_endpoints(&mut instance, now);
        {
            let mut state = self.state.lock().expect("state lock");
            if state.instances.contains_key(&instance.id) {
                return false;
            }
            state.instances.insert(instance.id, instance.clone());
        }
        self.notify(&instance, ObserverEvent::InstanceInitial);
        true
    }

    /// Replace an existing instance in place (replacement-pod joins and roster
    /// rollback). Observers are not re-notified: the instance identity and its
    /// lifecycle state do not change. Returns false when the id is unknown.
    pub fn replace_instance(&self, instance: Instance) -> bool {
        let mut state = self.state.lock().expect("state lock");
        match state.instances.get_mut(&instance.id) {
            Some(existing) => {
                *existing = instance;
                true
            }
            None => false,
        }
    }

    /// Remove an instance by id (also drops forced-separation state).
    pub fn del_instance(&self, instance_id: i64) -> bool {
        let mut state = self.state.lock().expect("state lock");
        let removed = state.instances.remove(&instance_id).is_some();
        state.forced_separated.remove(&instance_id);
        state.partial_loss_shutdown_sent.remove(&instance_id);
        removed
    }

    /// Clone one instance.
    #[must_use]
    pub fn get_instance(&self, instance_id: i64) -> Option<Instance> {
        self.state
            .lock()
            .expect("state lock")
            .instances
            .get(&instance_id)
            .cloned()
    }

    /// Current number of registered instances.
    #[must_use]
    pub fn instance_count(&self) -> usize {
        self.state.lock().expect("state lock").instances.len()
    }

    fn instances_matching(&self, statuses: &[InsStatus]) -> Vec<Instance> {
        let state = self.state.lock().expect("state lock");
        state
            .instances
            .values()
            .filter(|instance| statuses.contains(&instance.status))
            .cloned()
            .collect()
    }

    /// Instances in `ACTIVE`.
    #[must_use]
    pub fn active_instances(&self) -> Vec<Instance> {
        self.instances_matching(&[InsStatus::Active])
    }

    /// Instances in `INITIAL`.
    #[must_use]
    pub fn initial_instances(&self) -> Vec<Instance> {
        self.instances_matching(&[InsStatus::Initial])
    }

    /// Instances in `INACTIVE`.
    #[must_use]
    pub fn inactive_instances(&self) -> Vec<Instance> {
        self.instances_matching(&[InsStatus::Inactive])
    }

    /// Instances matching any status; `None` means the Python default
    /// `{INITIAL, ACTIVE, INACTIVE}` (DELETED excluded).
    #[must_use]
    pub fn instances_with_status(&self, statuses: Option<&[InsStatus]>) -> Vec<Instance> {
        let default = [InsStatus::Initial, InsStatus::Active, InsStatus::Inactive];
        self.instances_matching(statuses.unwrap_or(&default))
    }

    /// Instances matching one PD role string.
    #[must_use]
    pub fn instances_by_role(&self, role: &str) -> Vec<Instance> {
        let state = self.state.lock().expect("state lock");
        state
            .instances
            .values()
            .filter(|instance| instance.role == role)
            .cloned()
            .collect()
    }

    /// First instance whose endpoint map contains `pod_ip`.
    #[must_use]
    pub fn get_instance_by_pod_ip(&self, pod_ip: &str) -> Option<Instance> {
        let state = self.state.lock().expect("state lock");
        state
            .instances
            .values()
            .find(|instance| instance.endpoints.contains_key(pod_ip))
            .cloned()
    }

    /// Highest-id instance for a job name (`recover_instance` stale check).
    #[must_use]
    pub fn get_instance_by_job_name(&self, job_name: &str) -> Option<Instance> {
        let state = self.state.lock().expect("state lock");
        state
            .instances
            .values()
            .filter(|instance| instance.job_name == job_name)
            .max_by_key(|instance| instance.id)
            .cloned()
    }

    /// Whether any instance uses this job name.
    #[must_use]
    pub fn has_instance_by_job_name(&self, job_name: &str) -> bool {
        self.state
            .lock()
            .expect("state lock")
            .instances
            .values()
            .any(|instance| instance.job_name == job_name)
    }

    /// Whether an ACTIVE instance uses this job name.
    #[must_use]
    pub fn has_active_instance_by_job_name(&self, job_name: &str) -> bool {
        self.state
            .lock()
            .expect("state lock")
            .instances
            .values()
            .any(|instance| instance.job_name == job_name && instance.status == InsStatus::Active)
    }

    /// Force-separate an instance: mark it INACTIVE once and block reactivation.
    pub fn separate_instance(&self, instance_id: i64) -> bool {
        let snapshot = {
            let mut state = self.state.lock().expect("state lock");
            if !state.instances.contains_key(&instance_id) {
                return false;
            }
            state.forced_separated.insert(instance_id);
            let Some(instance) = state.instances.get_mut(&instance_id) else {
                return false;
            };
            if instance.status != InsStatus::Active {
                return true;
            }
            instance.status = InsStatus::Inactive;
            instance.clone()
        };
        self.notify(&snapshot, ObserverEvent::InstanceSeparated);
        true
    }

    /// Remove an instance from forced separation so heartbeats may recover it.
    ///
    /// A stale instance (a newer instance with the same job name exists) is
    /// cleared without logging recovery, matching the Python branch.
    pub fn recover_instance(&self, instance_id: i64) -> bool {
        let mut state = self.state.lock().expect("state lock");
        let Some(instance) = state.instances.get(&instance_id) else {
            return false;
        };
        let stale = state
            .instances
            .values()
            .any(|candidate| candidate.job_name == instance.job_name && candidate.id > instance_id);
        state.forced_separated.remove(&instance_id);
        !stale
    }

    /// Whether the instance is in the forced-separated set.
    #[must_use]
    pub fn is_instance_separated(&self, instance_id: i64) -> bool {
        self.state
            .lock()
            .expect("state lock")
            .forced_separated
            .contains(&instance_id)
    }

    /// Handle one NodeManager heartbeat.
    ///
    /// Mirrors `InstanceManager.handle_heartbeat`: invalid input is a plain
    /// `false`, an unknown instance asks the caller for re-registration, and a
    /// failed update or transition is a 500-class error.
    pub fn handle_heartbeat(&self, message: Option<&HeartbeatMsg>) -> Result<bool, HeartbeatError> {
        let Some(message) = message else {
            return Ok(false);
        };
        if !self
            .state
            .lock()
            .expect("state lock")
            .instances
            .contains_key(&message.ins_id)
        {
            return Err(HeartbeatError::ReRegister);
        }
        let now = self.clock.now();
        let ignored: BTreeSet<i64> = BTreeSet::new();
        let updated = {
            let mut state = self.state.lock().expect("state lock");
            let instance = state
                .instances
                .get_mut(&message.ins_id)
                .expect("instance presence checked above");
            instance_state::update_heartbeat(instance, &message.ip, now, &message.status, &ignored)
        };
        if !updated {
            return Err(HeartbeatError::UpdateFailed);
        }
        if self.handle_state_transition(message.ins_id, None) {
            Ok(true)
        } else {
            Err(HeartbeatError::TransitionFailed)
        }
    }

    /// Run the management loop once: every non-DELETED instance whose endpoints
    /// have timed out gets an `INSTANCE_HEARTBEAT_TIMEOUT` transition.
    pub fn management_tick(&self) -> ManagementTick {
        let now = self.clock.now();
        let ids: Vec<i64> = {
            let state = self.state.lock().expect("state lock");
            state
                .instances
                .values()
                .filter(|instance| instance.status != InsStatus::Deleted)
                .map(|instance| instance.id)
                .collect()
        };
        let ignored: BTreeSet<i64> = BTreeSet::new();
        let mut changed = Vec::new();
        let mut failed = Vec::new();
        for id in ids {
            let alive = {
                let state = self.state.lock().expect("state lock");
                state.instances.get(&id).is_some_and(|instance| {
                    instance_state::is_all_endpoints_alive(instance, now, &ignored)
                })
            };
            if alive {
                continue;
            }
            let before = self.get_instance(id).map(|instance| instance.status);
            if self.handle_state_transition(id, Some(InsConditionEvent::InstanceHeartbeatTimeout)) {
                if let (Some(before), Some(after)) = (before, self.get_instance(id)) {
                    if before != after.status {
                        changed.push(id);
                    }
                }
            } else {
                failed.push(id);
            }
        }
        ManagementTick { changed, failed }
    }

    /// Drive one state transition for an instance.
    ///
    /// Returns `false` only when the detected/forced event has no legal cell
    /// (Python logs `No valid state transition ...`). A stale-ready heartbeat
    /// and a forced-separated reactivation both return `true` without a state
    /// change, exactly like the Python early returns.
    pub fn handle_state_transition(
        &self,
        instance_id: i64,
        event_override: Option<InsConditionEvent>,
    ) -> bool {
        let now = self.clock.now();
        let (from_state, mut instance) = {
            let state = self.state.lock().expect("state lock");
            let Some(instance) = state.instances.get(&instance_id) else {
                return false;
            };
            (instance.status, instance.clone())
        };
        let ignored: BTreeSet<i64> = BTreeSet::new();
        let event = match event_override {
            Some(event) => event,
            None => match detect_event(&instance, from_state, now, &ignored) {
                Detected::Event(event) => event,
                Detected::StaleReady => return true,
            },
        };
        let Some(to_state) = state_machine::transition(from_state, event) else {
            return false;
        };
        {
            let state = self.state.lock().expect("state lock");
            if to_state == InsStatus::Active && state.forced_separated.contains(&instance_id) {
                return true;
            }
        }

        let mut notifications: Vec<ObserverEvent> = Vec::new();
        let mut remove_instance = false;
        let mut clear_forced = false;
        let mut clear_partial_loss = false;
        match to_state {
            InsStatus::Initial => {
                if from_state == InsStatus::Inactive && event == InsConditionEvent::InstanceInit {
                    instance.status = InsStatus::Initial;
                }
            }
            InsStatus::Active => {
                if from_state != InsStatus::Active {
                    clear_partial_loss = true;
                    if event == InsConditionEvent::InstanceNormal
                        || event == InsConditionEvent::InstanceResumed
                    {
                        instance.status = InsStatus::Active;
                        notifications.push(if event == InsConditionEvent::InstanceResumed {
                            ObserverEvent::InstanceResumed
                        } else {
                            ObserverEvent::InstanceReady
                        });
                    }
                }
            }
            InsStatus::Inactive => {
                if from_state != InsStatus::Inactive {
                    if event == InsConditionEvent::InstanceAbnormal {
                        instance.status = InsStatus::Inactive;
                        notifications.push(ObserverEvent::InstanceSeparated);
                    } else if event == InsConditionEvent::InstanceHeartbeatTimeout {
                        let (has_abnormal, reachable) = self.probe_node_managers(&instance);
                        if has_abnormal {
                            instance.status = InsStatus::Inactive;
                            notifications.push(ObserverEvent::InstanceSeparated);
                            self.dispatch_partial_loss(instance_id, &reachable);
                        } else {
                            instance_state::refresh_heartbeat_timestamps(&mut instance, now);
                        }
                    }
                }
            }
            InsStatus::Paused => {
                if event == InsConditionEvent::InstancePaused && from_state != InsStatus::Paused {
                    instance.status = InsStatus::Paused;
                    notifications.push(ObserverEvent::InstancePaused);
                }
            }
            InsStatus::Deleted => {
                if event == InsConditionEvent::InstanceHeartbeatTimeout
                    || event == InsConditionEvent::InstanceAbnormal
                {
                    instance.status = InsStatus::Deleted;
                    notifications.push(ObserverEvent::InstanceRemoved);
                    remove_instance = true;
                    clear_forced = true;
                }
            }
        }

        let changed = from_state != instance.status;
        let snapshot = instance.clone();
        {
            let mut state = self.state.lock().expect("state lock");
            let Some(current) = state.instances.get(&instance_id) else {
                return true;
            };
            if current.status == from_state {
                if remove_instance {
                    state.instances.remove(&instance_id);
                } else {
                    state.instances.insert(instance_id, instance);
                }
            }
            if clear_partial_loss {
                state.partial_loss_shutdown_sent.remove(&instance_id);
            }
            if clear_forced || remove_instance {
                state.forced_separated.remove(&instance_id);
            }
        }
        if changed {
            for event in notifications {
                self.notify(&snapshot, event);
            }
        }
        true
    }

    fn probe_node_managers(&self, instance: &Instance) -> (bool, Vec<NodeManagerInfo>) {
        if instance.node_managers.is_empty() {
            return (true, Vec::new());
        }
        let mut reachable = Vec::new();
        let mut has_abnormal = false;
        for node_manager in &instance.node_managers {
            match self.probe.query_status(node_manager) {
                Ok(true) => reachable.push(node_manager.clone()),
                Ok(false) | Err(_) => has_abnormal = true,
            }
        }
        (has_abnormal, reachable)
    }

    fn dispatch_partial_loss(&self, instance_id: i64, reachable: &[NodeManagerInfo]) {
        let already_sent = {
            let mut state = self.state.lock().expect("state lock");
            !state.partial_loss_shutdown_sent.insert(instance_id)
        };
        if already_sent {
            return;
        }
        for node_manager in reachable {
            // Python logs failures but never fails the transition.
            let _ = self.shutdown.stop_node_manager(node_manager);
        }
    }
}

enum Detected {
    Event(InsConditionEvent),
    /// Every endpoint reports NORMAL but a heartbeat is stale; the management
    /// loop owns the timeout flow this round.
    StaleReady,
}

fn detect_event(
    instance: &Instance,
    from_state: InsStatus,
    now: f64,
    ignored: &BTreeSet<i64>,
) -> Detected {
    if instance_state::is_all_endpoints_paused(instance, ignored) {
        return Detected::Event(InsConditionEvent::InstancePaused);
    }
    if instance_state::is_all_endpoints_ready(instance, ignored) {
        if !instance_state::is_all_endpoints_heartbeat_fresh(instance, now, ignored) {
            return Detected::StaleReady;
        }
        return Detected::Event(if from_state == InsStatus::Paused {
            InsConditionEvent::InstanceResumed
        } else {
            InsConditionEvent::InstanceNormal
        });
    }
    if instance_state::is_have_one_endpoint_abnormal(instance, ignored) {
        return Detected::Event(InsConditionEvent::InstanceAbnormal);
    }
    if instance_state::is_any_endpoint_paused(instance, ignored) {
        // Mixed PAUSED + NORMAL/INITIAL (no ABNORMAL) is a PAUSED event.
        return Detected::Event(InsConditionEvent::InstancePaused);
    }
    Detected::Event(InsConditionEvent::InstanceInit)
}
