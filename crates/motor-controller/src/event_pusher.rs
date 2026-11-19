// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Instance event pusher (PLAN.md p8 batch 1).
//!
//! Ports `motor/controller/core/event_pusher.py`. The three frozen semantics
//! from the phase plan are the contract:
//!
//! 1. a failed incremental refresh enqueues exactly **one** full `SET`;
//! 2. a failed `SET` is **not** recursively re-enqueued (unless it was already
//!    a heartbeat-loss resync, which keeps retrying);
//! 3. a failed `SET` does **not** advance the sent fingerprint.
//!
//! The coordinator transport and the serving overlay sit behind ports, so the
//! queueing rules are testable without HTTP or DP scale-down (p10).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use motor_config::controller::ControllerConfig;
use motor_types::{EventType, Instance, ObserverEvent};

use crate::observer::Observer;

/// Consecutive Coordinator heartbeat failures before a full SET is pushed.
pub const HB_LOSS_SET_THRESHOLD: u32 = 1;

/// Delay before retrying a heartbeat-loss SET.
pub const HA_SET_RETRY_DELAY_SECS: f64 = 1.0;

/// Timing and switch subset copied from [`ControllerConfig`].
#[derive(Debug, Clone, PartialEq)]
pub struct EventPusherConfig {
    /// `event_config.coordinator_heartbeat_interval` (seconds).
    pub coordinator_heartbeat_interval: f64,
    /// `event_config.coordinator_set_sync_interval` (seconds; 0 disables).
    pub coordinator_set_sync_interval: i64,
    /// `fault_tolerance_config.enable_fault_tolerance && enable_dp_scale_down`.
    pub enable_dp_scale_down: bool,
}

impl From<&ControllerConfig> for EventPusherConfig {
    fn from(config: &ControllerConfig) -> Self {
        let ft = &config.fault_tolerance_config;
        Self {
            coordinator_heartbeat_interval: config.event_config.coordinator_heartbeat_interval,
            coordinator_set_sync_interval: config.event_config.coordinator_set_sync_interval,
            enable_dp_scale_down: ft.enable_fault_tolerance && ft.enable_dp_scale_down,
        }
    }
}

/// Coordinator refresh transport (`CoordinatorApiClient.send_instance_refresh`).
pub trait InstanceRefreshSender {
    /// POST one instance-refresh event. `Err` means the HTTP call failed.
    fn send(&mut self, event: EventType, instances: &[Instance]) -> Result<(), String>;
    /// Target the promoted Coordinator master pod during failover.
    fn set_refresh_host(&mut self, _host: Option<&str>) {}
    /// Drop the keep-alive client after a heartbeat loss.
    fn reset_client(&mut self) {}
}

/// Serving projection used when DP scale-down is enabled (p10 overlay).
pub trait ServingView: Send + Sync {
    /// Return the instance as the Coordinator should see it, or `None` when the
    /// whole instance is withdrawn from the serving view.
    fn project(&self, instance: &Instance) -> Option<Instance>;
}

/// Identity projection: every instance is published as-is.
#[derive(Debug, Default, Clone, Copy)]
pub struct IdentityServingView;

impl ServingView for IdentityServingView {
    fn project(&self, instance: &Instance) -> Option<Instance> {
        Some(instance.clone())
    }
}

/// One queued push.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// Event type sent to the Coordinator.
    pub event_type: EventType,
    /// Instance payload for incremental events; `None` for `SET`.
    pub instance: Option<Instance>,
}

/// Outcome of an observer notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// Event queued for the consumer.
    Enqueued(EventType),
    /// Event not handled by the pusher (e.g. `INSTANCE_INITIAL`).
    Ignored,
    /// Withdrawn serving view or a stale instance superseded by a newer id.
    Suppressed,
}

/// Outcome of one consumer step.
#[derive(Debug, Clone, PartialEq)]
pub enum ProcessOutcome {
    /// The event was sent successfully.
    Sent {
        /// Event type.
        event_type: EventType,
        /// Instance ids in the payload (`SET` carries the whole snapshot).
        instance_ids: Vec<i64>,
    },
    /// `SET` was skipped because the in-memory roster is empty.
    EmptySetSkipped,
    /// The send failed. `requeued_set` is true when this failure enqueued the
    /// single authoritative full `SET`.
    SendFailed {
        /// Failed event type.
        event_type: EventType,
        /// Whether a full `SET` was queued by this failure.
        requeued_set: bool,
    },
    /// A heartbeat-loss `SET` failed; the caller must wait
    /// [`HA_SET_RETRY_DELAY_SECS`] and re-enqueue it.
    ResyncRetryPending,
}

/// Outcome of one Coordinator heartbeat probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeartbeatTick {
    /// A full `SET` was queued.
    pub enqueued_set: bool,
    /// Drop the keep-alive client.
    pub reset_client: bool,
    /// Clear an explicit refresh host.
    pub clear_refresh_host: bool,
    /// First successful heartbeat observed.
    pub first_success: bool,
    /// This failure crossed [`HB_LOSS_SET_THRESHOLD`] and started a resync.
    pub heartbeat_lost: bool,
}

/// Input of [`EventPusher::coordinator_heartbeat_tick`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorHeartbeat {
    /// The Coordinator answered; `ready` is `response["ready"]`.
    Response {
        /// Whether the Coordinator reports ready.
        ready: bool,
    },
    /// The heartbeat call failed.
    Failure {
        /// Transport error text (logged by the caller).
        error: String,
    },
}

#[derive(Debug)]
struct PusherState {
    instances: BTreeMap<String, Instance>,
    queue: VecDeque<Event>,
    failed_incremental_set_pending: bool,
    ready_false_set_sent: bool,
    is_coordinator_reset: bool,
    resync_after_hb_loss: bool,
    is_first_heartbeat_success: bool,
    hb_loss_count: u32,
    last_sent_fingerprint: Option<Vec<i64>>,
    last_set_sync_time: f64,
}

/// Observer that forwards instance lifecycle changes to the Coordinator.
pub struct EventPusher {
    config: EventPusherConfig,
    view: Arc<dyn ServingView>,
    state: Mutex<PusherState>,
}

impl EventPusher {
    /// Create a pusher with identity serving projection.
    #[must_use]
    pub fn new(config: EventPusherConfig, now: f64) -> Self {
        Self::with_serving_view(config, Arc::new(IdentityServingView), now)
    }

    /// Create a pusher from a parsed controller configuration.
    #[must_use]
    pub fn from_controller_config(config: &ControllerConfig, now: f64) -> Self {
        Self::new(EventPusherConfig::from(config), now)
    }

    /// Create a pusher with an explicit serving projection.
    #[must_use]
    pub fn with_serving_view(
        config: EventPusherConfig,
        view: Arc<dyn ServingView>,
        now: f64,
    ) -> Self {
        let initial = PusherState {
            instances: BTreeMap::new(),
            queue: VecDeque::new(),
            failed_incremental_set_pending: false,
            ready_false_set_sent: false,
            is_coordinator_reset: false,
            resync_after_hb_loss: false,
            is_first_heartbeat_success: false,
            hb_loss_count: 0,
            last_sent_fingerprint: None,
            last_set_sync_time: now,
        };
        Self {
            config,
            view,
            state: Mutex::new(initial),
        }
    }

    /// Number of queued events.
    #[must_use]
    pub fn queued_events(&self) -> usize {
        self.state.lock().expect("pusher lock").queue.len()
    }

    /// Last successfully sent `SET` fingerprint.
    #[must_use]
    pub fn last_sent_fingerprint(&self) -> Option<Vec<i64>> {
        self.state
            .lock()
            .expect("pusher lock")
            .last_sent_fingerprint
            .clone()
    }

    /// Whether the heartbeat-loss resync flag is set.
    #[must_use]
    pub fn resync_after_hb_loss(&self) -> bool {
        self.state.lock().expect("pusher lock").resync_after_hb_loss
    }

    /// Apply the `INSTANCE_READY`/`SEPARATED`/`PAUSED`/`RESUMED`/`REMOVED` rules.
    pub fn update_event(&self, instance: &Instance, event: ObserverEvent) -> UpdateOutcome {
        let mut state = self.state.lock().expect("pusher lock");
        match event {
            ObserverEvent::InstanceReady => {
                state
                    .instances
                    .insert(instance.job_name.clone(), instance.clone());
                let Some(projected) = self.view.project(instance) else {
                    return UpdateOutcome::Suppressed;
                };
                state.queue.push_back(Event {
                    event_type: EventType::Add,
                    instance: Some(projected),
                });
                UpdateOutcome::Enqueued(EventType::Add)
            }
            ObserverEvent::InstanceSeparated => {
                if state.instances.remove(&instance.job_name).is_none() {
                    return UpdateOutcome::Ignored;
                }
                state.queue.push_back(Event {
                    event_type: EventType::Del,
                    instance: Some(instance.clone()),
                });
                UpdateOutcome::Enqueued(EventType::Del)
            }
            ObserverEvent::InstancePaused => {
                if state.instances.remove(&instance.job_name).is_none() {
                    return UpdateOutcome::Ignored;
                }
                state.queue.push_back(Event {
                    event_type: EventType::Pause,
                    instance: Some(instance.clone()),
                });
                UpdateOutcome::Enqueued(EventType::Pause)
            }
            ObserverEvent::InstanceResumed => {
                state
                    .instances
                    .insert(instance.job_name.clone(), instance.clone());
                let Some(projected) = self.view.project(instance) else {
                    return UpdateOutcome::Suppressed;
                };
                state.queue.push_back(Event {
                    event_type: EventType::Resume,
                    instance: Some(projected),
                });
                UpdateOutcome::Enqueued(EventType::Resume)
            }
            ObserverEvent::InstanceRemoved => {
                let live_id = state.instances.get(&instance.job_name).map(|live| live.id);
                if live_id.is_some_and(|id| id > instance.id) {
                    return UpdateOutcome::Suppressed;
                }
                state.queue.push_back(Event {
                    event_type: EventType::Del,
                    instance: Some(instance.clone()),
                });
                UpdateOutcome::Enqueued(EventType::Del)
            }
            ObserverEvent::InstanceInitial => UpdateOutcome::Ignored,
        }
    }

    /// Queue an explicit event (`SET` from restore/failover paths).
    pub fn push_event(&self, event_type: EventType) {
        let mut state = self.state.lock().expect("pusher lock");
        state.queue.push_back(Event {
            event_type,
            instance: None,
        });
    }

    /// Re-enqueue a heartbeat-loss `SET` after the retry delay.
    pub fn requeue_resync_set(&self) {
        self.push_event(EventType::Set);
    }

    /// Coordinator failover: target the reporting master and push all instances.
    pub fn notify_coordinator_failover(
        &self,
        sender: &mut dyn InstanceRefreshSender,
        master_host: Option<&str>,
    ) {
        sender.set_refresh_host(master_host);
        {
            let mut state = self.state.lock().expect("pusher lock");
            state.resync_after_hb_loss = true;
        }
        self.push_event(EventType::Set);
    }

    /// Snapshot of the serving view and its id fingerprint.
    fn serving_snapshot(&self) -> (Vec<Instance>, Vec<i64>) {
        let instances: Vec<Instance> = {
            let state = self.state.lock().expect("pusher lock");
            state.instances.values().cloned().collect()
        };
        let projected: Vec<Instance> = instances
            .iter()
            .filter_map(|instance| self.view.project(instance))
            .collect();
        let mut fingerprint: Vec<i64> = projected.iter().map(|instance| instance.id).collect();
        fingerprint.sort_unstable();
        (projected, fingerprint)
    }

    /// Process one queued event.
    pub fn process_next(&self, sender: &mut dyn InstanceRefreshSender) -> Option<ProcessOutcome> {
        let event = {
            let mut state = self.state.lock().expect("pusher lock");
            state.queue.pop_front()?
        };
        if event.event_type == EventType::Set {
            {
                let mut state = self.state.lock().expect("pusher lock");
                state.failed_incremental_set_pending = false;
            }
            let (instances, fingerprint) = self.serving_snapshot();
            if instances.is_empty() {
                return Some(ProcessOutcome::EmptySetSkipped);
            }
            let instance_ids: Vec<i64> = instances.iter().map(|instance| instance.id).collect();
            if sender.send(EventType::Set, &instances).is_err() {
                let resync = self.state.lock().expect("pusher lock").resync_after_hb_loss;
                if resync {
                    return Some(ProcessOutcome::ResyncRetryPending);
                }
                return Some(ProcessOutcome::SendFailed {
                    event_type: EventType::Set,
                    requeued_set: false,
                });
            }
            {
                let mut state = self.state.lock().expect("pusher lock");
                state.last_sent_fingerprint = Some(fingerprint);
                state.is_coordinator_reset = false;
                state.resync_after_hb_loss = false;
            }
            return Some(ProcessOutcome::Sent {
                event_type: EventType::Set,
                instance_ids,
            });
        }

        let Some(instance) = event.instance else {
            return Some(ProcessOutcome::EmptySetSkipped);
        };
        let instance_ids = vec![instance.id];
        if sender
            .send(event.event_type, std::slice::from_ref(&instance))
            .is_err()
        {
            let mut state = self.state.lock().expect("pusher lock");
            let mut requeued = false;
            if !state.failed_incremental_set_pending {
                state.failed_incremental_set_pending = true;
                state.queue.push_back(Event {
                    event_type: EventType::Set,
                    instance: None,
                });
                requeued = true;
            }
            return Some(ProcessOutcome::SendFailed {
                event_type: event.event_type,
                requeued_set: requeued,
            });
        }
        Some(ProcessOutcome::Sent {
            event_type: event.event_type,
            instance_ids,
        })
    }

    /// Drain the queue (bounded by the initial length to avoid chasing the
    /// authoritative `SET` forever when the transport keeps failing).
    pub fn drain(&self, sender: &mut dyn InstanceRefreshSender) -> Vec<ProcessOutcome> {
        let mut outcomes = Vec::new();
        let mut budget = self.queued_events();
        while budget > 0 {
            let Some(outcome) = self.process_next(sender) else {
                break;
            };
            outcomes.push(outcome);
            budget -= 1;
        }
        outcomes
    }

    /// Coordinator heartbeat path (`_coordinator_heartbeat_detector`).
    pub fn coordinator_heartbeat_tick(&self, outcome: &CoordinatorHeartbeat) -> HeartbeatTick {
        let mut tick = HeartbeatTick {
            enqueued_set: false,
            reset_client: false,
            clear_refresh_host: false,
            first_success: false,
            heartbeat_lost: false,
        };
        let mut state = self.state.lock().expect("pusher lock");
        match outcome {
            CoordinatorHeartbeat::Response { ready } => {
                if !state.is_first_heartbeat_success {
                    state.is_first_heartbeat_success = true;
                    tick.first_success = true;
                }
                if !ready {
                    if !state.ready_false_set_sent {
                        state.is_coordinator_reset = true;
                        state.ready_false_set_sent = true;
                    }
                } else {
                    state.ready_false_set_sent = false;
                }
                if state.is_coordinator_reset {
                    state.queue.push_back(Event {
                        event_type: EventType::Set,
                        instance: None,
                    });
                    state.is_coordinator_reset = false;
                    state.hb_loss_count = 0;
                    tick.enqueued_set = true;
                }
            }
            CoordinatorHeartbeat::Failure { .. } => {
                tick.reset_client = true;
                tick.clear_refresh_host = true;
                if state.is_first_heartbeat_success {
                    state.hb_loss_count += 1;
                    if state.hb_loss_count >= HB_LOSS_SET_THRESHOLD {
                        state.is_coordinator_reset = true;
                        let already_resyncing = state.resync_after_hb_loss;
                        state.resync_after_hb_loss = true;
                        state.hb_loss_count = 0;
                        if !already_resyncing {
                            state.queue.push_back(Event {
                                event_type: EventType::Set,
                                instance: None,
                            });
                            tick.enqueued_set = true;
                            tick.heartbeat_lost = true;
                        }
                    }
                }
            }
        }
        tick
    }

    /// Periodic full `SET` fallback. Returns true when a `SET` was queued.
    pub fn periodic_tick(&self, now: f64) -> bool {
        if self.config.coordinator_set_sync_interval <= 0 {
            return false;
        }
        let mut state = self.state.lock().expect("pusher lock");
        let interval = self.config.coordinator_set_sync_interval as f64;
        if now - state.last_set_sync_time < interval {
            return false;
        }
        state.queue.push_back(Event {
            event_type: EventType::Set,
            instance: None,
        });
        state.last_set_sync_time = now;
        true
    }

    /// Heartbeat interval used by the detector loop.
    #[must_use]
    pub fn heartbeat_interval(&self) -> f64 {
        self.config.coordinator_heartbeat_interval
    }
}

impl Observer for EventPusher {
    fn update(&self, instance: &Instance, event: ObserverEvent) {
        let _ = self.update_event(instance, event);
    }
}
