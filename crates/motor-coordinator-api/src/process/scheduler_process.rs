// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! In-process scheduler control plane owned by `--role mgmt`.
//!
//! The Python management process hosts the scheduler request dispatcher and
//! therefore shares its instance manager with `POST /instances/refresh`: a
//! refresh pushed by the controller is visible to the inference workers'
//! `get_available_instances` on the next pull. This module keeps that shape:
//!
//! * the ROUTER frontend binds `<tempdir>/scheduler_frontend` (the frozen
//!   `SchedulerProcessConfig` address) on the management process;
//! * the dispatcher and its [`InstanceManager`] live on one thread, so the
//!   `POST /instances/refresh` handler does not race the request dispatcher;
//! * refreshes and snapshots cross the thread boundary as channel commands.
//!
//! The inference role keeps its DEALER pull loop unchanged; it now reaches a
//! live scheduler instead of timing out against a missing frontend.

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use motor_config::coordinator::CircuitConfig;
use motor_coordinator_domain::circuit_breaker::CircuitBreakerManager;
use motor_coordinator_domain::instance_manager::{InstanceManager, RefreshEvent, TYPE_MGMT};
use motor_coordinator_domain::scheduling::{
    readiness_from_instances, role_from_str, InstanceReadiness,
};
use motor_scheduler::runtime::scheduler_server::{SchedulerFrontend, SchedulerRequestDispatcher};
use motor_types::Instance;
use serde_json::Value;

use crate::services::{ManagementState, RefreshError, RefreshSink, RefreshSummary};

/// How long the scheduler loop waits for one frontend request before it drains
/// the channel again. Small enough that an HTTP refresh is acknowledged
/// promptly, large enough that an idle loop does not spin.
const FRONTEND_WAIT: Duration = Duration::from_millis(50);

/// How long an HTTP refresh waits for the scheduler thread to apply it.
const REFRESH_ACK_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a status snapshot waits for the scheduler thread to answer.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(2);

enum SchedulerCommand {
    Refresh {
        event: RefreshEvent,
        instances: Vec<Instance>,
        reply: Sender<Result<bool, String>>,
    },
    Snapshot {
        reply: Sender<Vec<Instance>>,
    },
    Stop,
}

/// One running scheduler control plane.
#[derive(Debug)]
pub struct SchedulerProcess {
    commands: Sender<SchedulerCommand>,
    handle: Option<JoinHandle<()>>,
}

impl SchedulerProcess {
    /// Bind the scheduler frontend and start its dispatcher thread.
    ///
    /// The bind happens on the caller thread so a busy/invalid address is
    /// reported before the management role starts serving.
    ///
    /// # Errors
    ///
    /// Returns the bind failure or the thread-spawn failure.
    pub fn start(address: &str, circuit_config: CircuitConfig) -> Result<Self, String> {
        remove_stale_ipc(address);
        let frontend = SchedulerFrontend::bind(address)
            .map_err(|error| format!("bind scheduler frontend {address}: {error}"))?;
        let (commands, receiver) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("motor-scheduler-control".to_string())
            .spawn(move || run_loop(frontend, circuit_config, &receiver))
            .map_err(|error| format!("spawn scheduler control thread: {error}"))?;
        Ok(Self {
            commands,
            handle: Some(handle),
        })
    }

    /// Apply one refresh on the scheduler thread and wait for the outcome.
    ///
    /// # Errors
    ///
    /// Returns the scheduler-reported validation failure or a channel timeout.
    pub fn refresh(&self, event: RefreshEvent, instances: Vec<Instance>) -> Result<bool, String> {
        let (reply, response) = mpsc::channel();
        self.commands
            .send(SchedulerCommand::Refresh {
                event,
                instances,
                reply,
            })
            .map_err(|_| "scheduler control thread is not running".to_string())?;
        response
            .recv_timeout(REFRESH_ACK_TIMEOUT)
            .map_err(|_| "scheduler did not acknowledge the refresh".to_string())?
    }

    /// Available instances as seen by the scheduler's instance manager.
    #[must_use]
    pub fn snapshot(&self) -> Vec<Instance> {
        let (reply, response) = mpsc::channel();
        if self
            .commands
            .send(SchedulerCommand::Snapshot { reply })
            .is_err()
        {
            return Vec::new();
        }
        response.recv_timeout(SNAPSHOT_TIMEOUT).unwrap_or_default()
    }

    /// Stop the dispatcher thread (idempotent).
    pub fn stop(&mut self) {
        let _ = self.commands.send(SchedulerCommand::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SchedulerProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Remove a stale ZeroMQ IPC socket left by a previous (crashed) mgmt process.
fn remove_stale_ipc(address: &str) {
    let Some(path) = address.strip_prefix("ipc://") else {
        return;
    };
    let path = Path::new(path);
    if path.exists() {
        match std::fs::remove_file(path) {
            Ok(()) => eprintln!(
                "motor-coordinator: removed stale scheduler socket {}",
                path.display()
            ),
            Err(error) => eprintln!(
                "motor-coordinator: cannot remove stale scheduler socket {}: {error}",
                path.display()
            ),
        }
    }
}

fn run_loop(
    frontend: SchedulerFrontend,
    circuit_config: CircuitConfig,
    receiver: &Receiver<SchedulerCommand>,
) {
    let mut dispatcher = SchedulerRequestDispatcher::new(
        InstanceManager::new(TYPE_MGMT),
        CircuitBreakerManager::new(circuit_config),
    );
    loop {
        loop {
            match receiver.try_recv() {
                Ok(SchedulerCommand::Refresh {
                    event,
                    instances,
                    reply,
                }) => {
                    let outcome = dispatcher
                        .apply_refresh(event, &instances)
                        .map_err(|error| error.to_string());
                    let _ = reply.send(outcome);
                }
                Ok(SchedulerCommand::Snapshot { reply }) => {
                    let instances = dispatcher
                        .instance_manager()
                        .get_available_instances(None)
                        .into_values()
                        .collect();
                    let _ = reply.send(instances);
                }
                Ok(SchedulerCommand::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    frontend.shutdown();
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        let _ = frontend.handle_one(&mut dispatcher, FRONTEND_WAIT);
    }
}

/// `ManagementState` view over the scheduler-owned instance manager.
#[derive(Debug, Clone)]
pub struct SchedulerState {
    process: Arc<SchedulerProcess>,
}

impl SchedulerState {
    /// Wrap the running scheduler.
    #[must_use]
    pub fn new(process: Arc<SchedulerProcess>) -> Self {
        Self { process }
    }
}

impl ManagementState for SchedulerState {
    fn readiness(&self) -> InstanceReadiness {
        readiness_from_instances(self.process.snapshot().iter())
    }

    fn available_decode(&self) -> Vec<Instance> {
        self.process
            .snapshot()
            .into_iter()
            .filter(|instance| {
                role_from_str(instance.role.trim()) == Some(motor_types::PDRole::Decode)
            })
            .collect()
    }

    fn instances_json(&self) -> Value {
        let instances = self.process.snapshot();
        serde_json::json!({"count": instances.len(), "instances": instances})
    }
}

/// `RefreshSink` bridge from `POST /instances/refresh` to the scheduler thread.
#[derive(Debug, Clone)]
pub struct SchedulerRefreshSink {
    process: Arc<SchedulerProcess>,
}

impl SchedulerRefreshSink {
    /// Wrap the running scheduler.
    #[must_use]
    pub fn new(process: Arc<SchedulerProcess>) -> Self {
        Self { process }
    }
}

impl RefreshSink for SchedulerRefreshSink {
    fn apply_refresh(&self, body: &Value) -> Result<RefreshSummary, RefreshError> {
        let (event, instances) = parse_refresh(body)?;
        let instance_count = instances.len();
        self.process.refresh(event, instances).map_err(|message| {
            if message.contains("already belongs to another instance") {
                RefreshError::Conflict(message)
            } else if message.contains("scheduler") {
                RefreshError::Unavailable(message)
            } else {
                RefreshError::BadRequest(message)
            }
        })?;
        Ok(RefreshSummary {
            event_type: event.as_str().to_string(),
            instance_count,
        })
    }
}

/// Parse the frozen `{"event": "...", "instances": [...]}` refresh payload.
fn parse_refresh(body: &Value) -> Result<(RefreshEvent, Vec<Instance>), RefreshError> {
    let Some(object) = body.as_object() else {
        return Err(RefreshError::BadRequest(
            "Request body must be a JSON object".to_string(),
        ));
    };
    let event = object
        .get("event")
        .and_then(Value::as_str)
        .ok_or_else(|| RefreshError::BadRequest("'event' is required".to_string()))?;
    let event = RefreshEvent::parse(event)
        .ok_or_else(|| RefreshError::BadRequest(format!("Unknown event type: {event}")))?;
    let raw_instances = object
        .get("instances")
        .ok_or_else(|| RefreshError::BadRequest("'instances' is required".to_string()))?;
    let instances: Vec<Instance> = serde_json::from_value(raw_instances.clone())
        .map_err(|error| RefreshError::BadRequest(format!("Invalid instance payload: {error}")))?;
    Ok((event, instances))
}
