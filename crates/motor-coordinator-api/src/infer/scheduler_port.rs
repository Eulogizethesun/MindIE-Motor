// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Live scheduler instance source for the inference role (PLAN §p18).
//!
//! The reference inference worker keeps its view through
//! `SchedulerConnectionManager` → `AsyncSchedulerClient`: a DEALER transport
//! batches `get_available_instances`, and the cache it fills backs router
//! selection. This module ports the **snapshot** half of that client: a pull
//! loop refreshes a [`SchedulerSnapshot`] that implements [`SchedulingPort`],
//! so [`crate::infer::service::InferenceService`] sees the same instance list
//! the reference client exposes.
//!
//! The push half (SUB `instance_change` deltas and circuit-breaker events) is
//! still p18 batch B; until it lands the block set is maintained by
//! [`SchedulerSnapshot::apply_circuit_breaker`], which is the same state the
//! SUB listener will drive. Pull-only means a circuit-breaker change becomes
//! visible on the next refresh, never never.

use std::process;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use motor_protocol::{MsgValue, SchedulerResponse};
use motor_scheduler::runtime::scheduler_client::{
    build_get_available_instances, response_is_success, RequestIdGenerator, SchedulerTransport,
};
use motor_scheduler::runtime::wire;
use motor_types::Instance;

use crate::infer::service::SchedulingPort;
use crate::infer::topology::SchedulerView;

/// Decode the `get_available_instances` success payload into instances.
///
/// The scheduler answers `{"instances": [<Instance>, ...], ...}`; the extra
/// keys (`workload_shm_name` and friends) belong to the workload reader and
/// are ignored here.
///
/// # Errors
///
/// Returns the scheduler-reported error, or the decode failure when a payload
/// is not an `Instance` document.
pub fn decode_available_instances(response: &SchedulerResponse) -> Result<Vec<Instance>, String> {
    if !response_is_success(response) {
        return Err(response
            .error
            .clone()
            .unwrap_or_else(|| format!("scheduler response type {:?}", response.response_type)));
    }
    let Some(data) = response.data.as_ref() else {
        return Err("scheduler response carries no data".to_string());
    };
    let Some(MsgValue::Array(items)) = wire::map_get(data, "instances") else {
        return Err("scheduler response has no instances array".to_string());
    };
    let mut instances = Vec::with_capacity(items.len());
    for item in items {
        let Some(json) = wire::msgvalue_to_json(item) else {
            return Err("instance payload is not JSON-compatible".to_string());
        };
        let instance: Instance = serde_json::from_value(json)
            .map_err(|error| format!("invalid instance payload: {error}"))?;
        instances.push(instance);
    }
    Ok(instances)
}

/// Shared instance snapshot behind [`SchedulingPort`].
///
/// Reads clone the view, matching the reference's lock-free read of the
/// instance cache: a selection sees one coherent snapshot, never a half-applied
/// refresh.
#[derive(Debug, Default)]
pub struct SchedulerSnapshot {
    view: RwLock<SchedulerView>,
}

impl SchedulerSnapshot {
    /// Empty snapshot (the state before the first successful pull).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Current view; cheap clone of the cached list.
    #[must_use]
    pub fn snapshot(&self) -> SchedulerView {
        self.read().clone()
    }

    /// Replace the instance list, preserving the circuit-breaker block set.
    ///
    /// Returns the number of instances now visible.
    pub fn apply_instances(&self, instances: Vec<Instance>) -> usize {
        let count = instances.len();
        let mut guard = self.write();
        let blocked = guard.blocked().clone();
        *guard = SchedulerView::with_blocked(instances, blocked);
        count
    }

    /// Apply one `get_available_instances` response.
    ///
    /// # Errors
    ///
    /// Propagates [`decode_available_instances`]; a rejected response leaves
    /// the previous snapshot untouched.
    pub fn apply_response(&self, response: &SchedulerResponse) -> Result<usize, String> {
        let instances = decode_available_instances(response)?;
        Ok(self.apply_instances(instances))
    }

    /// Apply one circuit-breaker event (`open`/`closed`).
    ///
    /// # Errors
    ///
    /// Rejects a state other than `open`/`closed`.
    pub fn apply_circuit_breaker(&self, instance_id: i64, state: &str) -> Result<bool, String> {
        let blocked = match state {
            "open" => true,
            "closed" => false,
            other => return Err(format!("unknown circuit-breaker state {other:?}")),
        };
        let mut guard = self.write();
        let instances = guard.instances().to_vec();
        let mut set = guard.blocked().clone();
        if blocked {
            set.insert(instance_id);
        } else {
            set.remove(&instance_id);
        }
        *guard = SchedulerView::with_blocked(instances, set);
        Ok(blocked)
    }

    fn read(&self) -> RwLockReadGuard<'_, SchedulerView> {
        self.view
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, SchedulerView> {
        self.view
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SchedulingPort for SchedulerSnapshot {
    fn view(&self) -> SchedulerView {
        self.snapshot()
    }
}

/// Connection knobs for the pull loop.
///
/// Defaults are `SchedulerProcessConfig` (`scheduler_client.py`): 5 s request
/// timeout and a 5 s refresh interval.
#[derive(Debug, Clone)]
pub struct SchedulerLinkConfig {
    /// Scheduler frontend DEALER address (`ipc://.../scheduler_frontend`).
    pub scheduler_address: String,
    /// Per-request timeout.
    pub timeout: Duration,
    /// Delay between refreshes (also the reconnect cadence).
    pub refresh_interval: Duration,
}

impl SchedulerLinkConfig {
    /// Defaults over one address.
    #[must_use]
    pub fn new(scheduler_address: impl Into<String>) -> Self {
        Self {
            scheduler_address: scheduler_address.into(),
            timeout: Duration::from_secs(5),
            refresh_interval: Duration::from_secs(5),
        }
    }
}

/// Background pull loop that keeps a [`SchedulerSnapshot`] fresh.
///
/// The role starts it before serving; dropping the worker stops the thread. A
/// scheduler that is not up yet is retried once per refresh interval, so the
/// inference role starts (and answers `503`) exactly like the reference, which
/// retries the connection in the background.
#[derive(Debug)]
pub struct SchedulerWorker {
    stop: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl SchedulerWorker {
    /// Start the pull loop.
    ///
    /// # Errors
    ///
    /// Returns the thread-spawn failure.
    pub fn spawn(
        snapshot: Arc<SchedulerSnapshot>,
        config: SchedulerLinkConfig,
    ) -> Result<Self, String> {
        let (stop, receiver) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("motor-coordinator-infer-scheduler".to_string())
            .spawn(move || run_pull_loop(&snapshot, &config, &receiver))
            .map_err(|error| format!("spawn scheduler snapshot worker: {error}"))?;
        Ok(Self {
            stop: Some(stop),
            handle: Some(handle),
        })
    }

    /// Ask the loop to stop and wait for it. Idempotent.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    /// Whether the loop thread is still owned.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }
}

impl Drop for SchedulerWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_pull_loop(snapshot: &SchedulerSnapshot, config: &SchedulerLinkConfig, stop: &Receiver<()>) {
    let mut ids = RequestIdGenerator::new(format!("motor-coordinator-infer-{}", process::id()));
    let mut transport: Option<SchedulerTransport> = None;
    let mut last_count: Option<usize> = None;
    loop {
        if transport.is_none() {
            match SchedulerTransport::connect(&config.scheduler_address, config.timeout) {
                Ok(connected) => {
                    eprintln!(
                        "motor-coordinator: scheduler client connected to {}",
                        config.scheduler_address
                    );
                    transport = Some(connected);
                }
                Err(error) => {
                    eprintln!("motor-coordinator: scheduler connect failed: {error}");
                }
            }
        }
        if let Some(client) = transport.as_ref() {
            let request = build_get_available_instances(ids.next_id(), None);
            let result = client.send_request_result(&request);
            match result.response.as_ref() {
                Some(response) => match snapshot.apply_response(response) {
                    Ok(count) => {
                        if last_count != Some(count) {
                            eprintln!(
                                "motor-coordinator: scheduler snapshot now has {count} instance(s)"
                            );
                            last_count = Some(count);
                        }
                    }
                    Err(error) => {
                        eprintln!("motor-coordinator: scheduler snapshot rejected: {error}");
                    }
                },
                None => {
                    eprintln!(
                        "motor-coordinator: scheduler request failed: {:?} {}",
                        result.failure_reason,
                        result.error.as_deref().unwrap_or_default()
                    );
                    // Drop the transport so the next tick reconnects.
                    transport = None;
                    last_count = None;
                }
            }
        }
        match stop.recv_timeout(config.refresh_interval) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::Instant;

    use motor_scheduler::bindings::FrontendRouter;
    use motor_scheduler::runtime::zmq_protocol::SchedulerSerializer;
    use motor_types::{InsStatus, Workload};

    fn instance(id: i64, role: &str) -> Instance {
        Instance {
            job_name: format!("job-{id}"),
            model_name: "model".to_string(),
            engine_type: Some("vllm".to_string()),
            dispatch_capabilities: Vec::new(),
            ft_capability: Default::default(),
            id,
            role: role.to_string(),
            status: InsStatus::Active,
            parallel_config: None,
            enable_multi_endpoints: true,
            node_managers: Vec::new(),
            endpoints: BTreeMap::new(),
            gathered_workload: Workload::default(),
        }
    }

    fn success_response(ids: &[i64]) -> SchedulerResponse {
        let instances = ids
            .iter()
            .map(|id| {
                wire::json_to_msgvalue(
                    &serde_json::to_value(instance(*id, "decode")).expect("serialize instance"),
                )
            })
            .collect();
        SchedulerResponse {
            response_type: "success".to_string(),
            request_id: "r1".to_string(),
            data: Some(MsgValue::Map(vec![(
                "instances".to_string(),
                MsgValue::Array(instances),
            )])),
            error: None,
        }
    }

    #[test]
    fn decode_reads_the_success_payload() {
        let instances = decode_available_instances(&success_response(&[3, 5])).expect("decode");
        assert_eq!(
            instances.iter().map(|inst| inst.id).collect::<Vec<_>>(),
            vec![3, 5]
        );
        assert_eq!(instances[0].role, "decode");
        assert_eq!(instances[0].endpoints.len(), 0);
    }

    #[test]
    fn decode_rejects_error_and_malformed_payloads() {
        let error = SchedulerResponse {
            response_type: "error".to_string(),
            request_id: "r1".to_string(),
            data: None,
            error: Some("boom".to_string()),
        };
        assert_eq!(
            decode_available_instances(&error).unwrap_err(),
            "boom".to_string()
        );
        let no_instances = SchedulerResponse {
            response_type: "success".to_string(),
            request_id: "r1".to_string(),
            data: Some(MsgValue::Map(vec![])),
            error: None,
        };
        assert_eq!(
            decode_available_instances(&no_instances).unwrap_err(),
            "scheduler response has no instances array".to_string()
        );
        let undecodable = SchedulerResponse {
            response_type: "success".to_string(),
            request_id: "r1".to_string(),
            data: Some(MsgValue::Map(vec![(
                "instances".to_string(),
                MsgValue::Array(vec![MsgValue::Str("not-an-instance".to_string())]),
            )])),
            error: None,
        };
        assert!(decode_available_instances(&undecodable)
            .unwrap_err()
            .starts_with("invalid instance payload"));
    }

    #[test]
    fn refresh_keeps_the_circuit_breaker_block_set() {
        let snapshot = SchedulerSnapshot::new();
        assert_eq!(snapshot.apply_response(&success_response(&[1, 2])), Ok(2));
        assert_eq!(snapshot.apply_circuit_breaker(2, "open"), Ok(true));
        assert!(snapshot.view().blocked().contains(&2));
        // A later refresh replaces the instance list but not the block set.
        assert_eq!(
            snapshot.apply_response(&success_response(&[1, 2, 3])),
            Ok(3)
        );
        assert!(snapshot.view().blocked().contains(&2));
        assert_eq!(snapshot.view().instances().len(), 3);
        assert_eq!(snapshot.apply_circuit_breaker(2, "closed"), Ok(false));
        assert!(snapshot.view().blocked().is_empty());
        assert_eq!(
            snapshot.apply_circuit_breaker(1, "half-open").unwrap_err(),
            "unknown circuit-breaker state \"half-open\"".to_string()
        );
    }

    #[test]
    fn rejected_response_leaves_the_snapshot_untouched() {
        let snapshot = SchedulerSnapshot::new();
        snapshot
            .apply_response(&success_response(&[4]))
            .expect("seed");
        let error = SchedulerResponse {
            response_type: "error".to_string(),
            request_id: "r2".to_string(),
            data: None,
            error: Some("scheduler overloaded".to_string()),
        };
        assert!(snapshot.apply_response(&error).is_err());
        assert_eq!(snapshot.view().instances().len(), 1);
    }

    #[test]
    fn pull_loop_fills_the_snapshot_over_the_dealer_transport() {
        // The fake scheduler is an external system double: it answers exactly
        // one `get_available_instances` and echoes the request id.
        let frontend = FrontendRouter::bind("tcp://127.0.0.1:0").expect("bind frontend");
        let address = frontend.endpoint().to_string();
        let server = thread::spawn(move || {
            let serializer = SchedulerSerializer::default();
            let inbound = frontend
                .recv_timeout(Duration::from_secs(10))
                .expect("one scheduler request");
            let request = serializer
                .deserialize_request(&inbound.frames)
                .expect("decodable request");
            let mut response = success_response(&[7, 9]);
            response.request_id = request.request_id;
            let frames = serializer.serialize_response(&response);
            frontend.send(&inbound.client_id, frames).expect("send");
            frontend.shutdown();
        });

        let snapshot = Arc::new(SchedulerSnapshot::new());
        let worker = SchedulerWorker::spawn(
            Arc::clone(&snapshot),
            SchedulerLinkConfig {
                scheduler_address: address,
                timeout: Duration::from_millis(500),
                refresh_interval: Duration::from_millis(50),
            },
        )
        .expect("spawn worker");
        assert!(worker.is_running());

        let deadline = Instant::now() + Duration::from_secs(10);
        while snapshot.view().instances().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let view = snapshot.view();
        assert_eq!(
            view.instances()
                .iter()
                .map(|inst| inst.id)
                .collect::<Vec<_>>(),
            vec![7, 9]
        );
        drop(worker);
        server.join().expect("fake scheduler thread");
    }
}
