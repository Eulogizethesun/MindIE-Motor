// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 `--test daemon`: service lifecycle, suicide arbitration, engine restart
//! serialization and the FT transaction guard.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use motor_node_manager::daemon::{
    ArbitrationObservation, Daemon, EngineFtPort, FaultContext, FaultReporter, RestartError,
    SuicideArbiter, SuicideConfig,
};
use motor_node_manager::endpoint_state::HeartbeatState;
use motor_node_manager::error::NodeManagerError;
use motor_node_manager::register::RestartParams;
use motor_node_manager::services::DaemonService;
use motor_types::{Endpoint, EndpointStatus, StartCmdMsg};

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl Recorder {
    fn push(&self, value: &str) {
        self.0.lock().expect("recorder").push(value.to_string());
    }

    fn values(&self) -> Vec<String> {
        self.0.lock().expect("recorder").clone()
    }
}

struct FakeService {
    name: String,
    recorder: Recorder,
    deaths: Vec<(u32, i64)>,
}

impl DaemonService for FakeService {
    fn name(&self) -> &str {
        &self.name
    }

    fn stop(&mut self) {
        self.recorder.push(&self.name);
    }

    fn health_check(&mut self) -> Vec<(u32, i64)> {
        self.deaths.clone()
    }
}

struct FakeReporter {
    accepted: bool,
    calls: usize,
    recorder: Recorder,
}

impl FaultReporter for FakeReporter {
    fn report_software_fault(&mut self, payload: &Value) -> bool {
        self.calls += 1;
        let endpoint = payload["engine_id"].as_i64().unwrap_or(-1);
        self.recorder.push(&format!("report:{endpoint}"));
        self.accepted
    }
}

#[derive(Default)]
struct FakeEngineFt {
    retired: Vec<i64>,
    promoted: Vec<i64>,
}

impl EngineFtPort for FakeEngineFt {
    fn retire_endpoints(&mut self, endpoint_ids: &[i64]) {
        self.retired.extend(endpoint_ids.iter().copied());
    }

    fn promote_virtual_inference_target(&mut self, dp_master_rank: i64) {
        self.promoted.push(dp_master_rank);
    }
}

fn arbiter() -> SuicideArbiter {
    SuicideArbiter::new(SuicideConfig {
        threshold: 3,
        interval_seconds: 3.0,
        restart_managed: true,
    })
}

fn endpoint(id: i64, status: EndpointStatus) -> Endpoint {
    Endpoint {
        id,
        ip: "10.0.0.1".to_string(),
        business_port: "8000".to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status,
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: motor_types::Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

fn start_command(instance_id: i64, endpoints: Vec<Endpoint>) -> StartCmdMsg {
    StartCmdMsg {
        job_name: "job".to_string(),
        role: "union".to_string(),
        instance_id,
        endpoints,
        master_dp_ip: "10.0.0.2".to_string(),
        ranktable: None,
        d2d_peer_ips: None,
        node_rank: 0,
        extra_env: BTreeMap::new(),
    }
}

fn observation<'a>(
    generation: u64,
    abnormal: &'a [i64],
    normal: &'a [i64],
) -> ArbitrationObservation<'a> {
    ArbitrationObservation {
        generation,
        within_grace: false,
        abnormal_ids: abnormal,
        normal_ids: normal,
    }
}

#[test]
fn services_stop_in_reverse_registration_order() {
    let recorder = Recorder::default();
    let services: Vec<Box<dyn DaemonService>> = ["first", "second", "third"]
        .iter()
        .map(|name| {
            Box::new(FakeService {
                name: (*name).to_string(),
                recorder: recorder.clone(),
                deaths: Vec::new(),
            }) as Box<dyn DaemonService>
        })
        .collect();
    let mut daemon = Daemon::new(services, arbiter());
    daemon.stop_all();
    assert_eq!(recorder.values(), vec!["third", "second", "first"]);
}

#[test]
fn health_checks_aggregate_service_deaths() {
    let services: Vec<Box<dyn DaemonService>> = vec![
        Box::new(FakeService {
            name: "engine".to_string(),
            recorder: Recorder::default(),
            deaths: vec![(11, 0)],
        }),
        Box::new(FakeService {
            name: "kv_store".to_string(),
            recorder: Recorder::default(),
            deaths: vec![(12, 1)],
        }),
    ];
    let mut daemon = Daemon::new(services, arbiter());
    assert_eq!(daemon.health_check_all(), vec![(11, 0), (12, 1)]);
    assert!(daemon.has_engine());
    assert_eq!(daemon.service_names(), vec!["engine", "kv_store"]);
}

#[test]
fn suicide_after_the_threshold_of_consecutive_abnormal_observations() {
    let now = Instant::now();
    let mut arbiter = arbiter();
    // First observation establishes the generation baseline.
    let first = arbiter.observe(observation(1, &[0], &[]), now);
    assert!(first.generation_reset);
    // The endpoint must have been NORMAL once before it counts.
    let _ = arbiter.observe(observation(1, &[], &[0]), now);
    for _ in 0..2 {
        let outcome = arbiter.observe(observation(1, &[0], &[]), now);
        assert!(!outcome.suicide);
    }
    let outcome = arbiter.observe(observation(1, &[0], &[]), now);
    assert!(outcome.suicide);
    assert!(arbiter.should_suicide());
}

#[test]
fn a_generation_change_restarts_the_counting_window() {
    let now = Instant::now();
    let mut arbiter = arbiter();
    let _ = arbiter.observe(observation(1, &[], &[0]), now);
    let _ = arbiter.observe(observation(1, &[0], &[]), now);
    let _ = arbiter.observe(observation(1, &[0], &[]), now);
    assert_eq!(arbiter.abnormal_count(), 2);
    let reset = arbiter.observe(observation(2, &[0], &[]), now);
    assert!(reset.generation_reset);
    assert_eq!(arbiter.abnormal_count(), 0);
    assert!(!arbiter.should_suicide());
}

#[test]
fn a_frozen_arbiter_does_not_count() {
    let now = Instant::now();
    let mut arbiter = arbiter();
    let _ = arbiter.observe(observation(1, &[], &[0]), now);
    arbiter.freeze(30.0, now);
    for _ in 0..5 {
        let outcome = arbiter.observe(observation(1, &[0], &[]), now);
        assert!(!outcome.suicide);
    }
    assert_eq!(arbiter.abnormal_count(), 0);
    arbiter.unfreeze();
    for _ in 0..3 {
        let _ = arbiter.observe(observation(1, &[0], &[]), now);
    }
    assert!(arbiter.should_suicide());
}

#[test]
fn freeze_never_shortens_the_existing_deadline() {
    let now = Instant::now();
    let mut arbiter = arbiter();
    arbiter.freeze(60.0, now);
    arbiter.freeze(5.0, now);
    assert!(arbiter.is_frozen(now + Duration::from_secs(30)));
}

#[test]
fn a_docker_only_deployment_keeps_the_node_manager_alive() {
    let now = Instant::now();
    let mut arbiter = SuicideArbiter::new(SuicideConfig {
        threshold: 2,
        interval_seconds: 3.0,
        restart_managed: false,
    });
    let _ = arbiter.observe(observation(1, &[], &[0]), now);
    let outcome = arbiter.observe(observation(1, &[0], &[]), now);
    assert!(!outcome.suicide);
    let outcome = arbiter.observe(observation(1, &[0], &[]), now);
    assert!(!outcome.suicide);
    assert_eq!(arbiter.abnormal_count(), 0);
}

#[test]
fn abnormal_endpoints_are_reported_only_after_being_normal_once() {
    let now = Instant::now();
    let mut arbiter = arbiter();
    let _ = arbiter.observe(observation(1, &[], &[]), now);
    let cold_start = arbiter.observe(observation(1, &[0], &[]), now);
    assert!(cold_start.report_abnormal_ids.is_empty());
    let _ = arbiter.observe(observation(1, &[], &[0]), now);
    let first = arbiter.observe(observation(1, &[0], &[]), now);
    assert_eq!(first.report_abnormal_ids, vec![0]);
    let second = arbiter.observe(observation(1, &[0], &[]), now);
    assert!(second.report_abnormal_ids.is_empty());
}

#[test]
fn engine_deaths_are_reported_and_deduplicated_by_pid() {
    let now = Instant::now();
    let recorder = Recorder::default();
    let mut reporter = FakeReporter {
        accepted: true,
        calls: 0,
        recorder: recorder.clone(),
    };
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    daemon.set_instance_id(5);
    let context = FaultContext {
        pod_ip: "10.0.0.1",
        node_manager_port: 1026,
        enable_relaunch: true,
        freeze_seconds: 30.0,
        now,
    };
    let handled = daemon.handle_engine_deaths(&[(100, 1), (100, 1)], &mut reporter, context);
    assert_eq!(handled, vec![(100, 1)]);
    assert_eq!(reporter.calls, 1);
    assert_eq!(recorder.values(), vec!["report:1"]);
    assert!(daemon.arbiter.is_frozen(now));
    let second = daemon.handle_engine_deaths(&[(100, 1)], &mut reporter, context);
    assert!(second.is_empty());
}

#[test]
fn a_rejected_fault_report_does_not_freeze_suicide() {
    let now = Instant::now();
    let mut reporter = FakeReporter {
        accepted: false,
        calls: 0,
        recorder: Recorder::default(),
    };
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    daemon.set_instance_id(5);
    let handled = daemon.handle_engine_deaths(
        &[(100, 1)],
        &mut reporter,
        FaultContext {
            pod_ip: "10.0.0.1",
            node_manager_port: 1026,
            enable_relaunch: true,
            freeze_seconds: 30.0,
            now,
        },
    );
    assert!(handled.is_empty());
    assert!(!daemon.arbiter.is_frozen(now));
}

#[test]
fn no_fault_is_reported_before_the_first_start_command() {
    let now = Instant::now();
    let mut reporter = FakeReporter {
        accepted: true,
        calls: 0,
        recorder: Recorder::default(),
    };
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    let handled = daemon.handle_engine_deaths(
        &[(100, 1)],
        &mut reporter,
        FaultContext {
            pod_ip: "10.0.0.1",
            node_manager_port: 1026,
            enable_relaunch: true,
            freeze_seconds: 30.0,
            now,
        },
    );
    assert!(handled.is_empty());
    assert_eq!(reporter.calls, 0);
}

fn restart_params(instance_id: i64) -> RestartParams {
    RestartParams {
        role: "union".to_string(),
        endpoints: vec![endpoint(0, EndpointStatus::Normal)],
        instance_id,
        master_dp_ip: "10.0.0.2".to_string(),
        d2d_peer_ips: None,
        node_rank: 0,
        extra_env: BTreeMap::new(),
    }
}

#[test]
fn restart_serializes_and_freezes_suicide() {
    let now = Instant::now();
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    let params = daemon
        .begin_engine_restart(None, Some(restart_params(3)), 30.0, now)
        .expect("begin");
    assert_eq!(params.instance_id, 3);
    assert!(daemon.is_engine_restart_in_progress());
    assert!(daemon.is_engine_ft_paused());
    assert!(daemon.arbiter.is_frozen(now));
    assert_eq!(
        daemon.begin_engine_restart(None, Some(restart_params(3)), 30.0, now),
        Err(RestartError::InProgress)
    );
    daemon.finish_engine_restart();
    assert!(!daemon.is_engine_restart_in_progress());
    assert!(!daemon.is_engine_ft_paused());
    assert!(!daemon.arbiter.is_frozen(now));
}

#[test]
fn restart_requires_launch_parameters_and_a_matching_instance() {
    let now = Instant::now();
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    assert_eq!(
        daemon.begin_engine_restart(None, None, 30.0, now),
        Err(RestartError::Param("no engine start recorded".to_string()))
    );
    assert_eq!(
        daemon.begin_engine_restart(Some(9), Some(restart_params(3)), 30.0, now),
        Err(RestartError::Param("instance id mismatch".to_string()))
    );
    assert!(!daemon.is_engine_restart_in_progress());
}

#[test]
fn aborting_a_restart_unfreezes_the_fallback() {
    let now = Instant::now();
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    daemon
        .begin_engine_restart(None, Some(restart_params(3)), 30.0, now)
        .expect("begin");
    daemon.abort_engine_restart();
    assert!(!daemon.is_engine_restart_in_progress());
    assert!(!daemon.arbiter.is_frozen(now));
}

#[test]
fn ft_guard_serializes_transactions_and_renews_the_same_id() {
    let now = Instant::now();
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    daemon
        .guard_engine_ft_transaction("request-a", 30.0, now)
        .expect("guard");
    daemon
        .guard_engine_ft_transaction("request-a", 30.0, now)
        .expect("renew");
    assert_eq!(
        daemon.guard_engine_ft_transaction("request-b", 30.0, now),
        Err(NodeManagerError::ActiveTransaction("request-a".to_string()))
    );
}

#[test]
fn ft_finalize_commits_only_the_owning_transaction() {
    let now = Instant::now();
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    let mut heartbeat = HeartbeatState::new();
    heartbeat.update_endpoint(&start_command(
        1,
        vec![
            endpoint(0, EndpointStatus::Normal),
            endpoint(1, EndpointStatus::Normal),
        ],
    ));
    let mut engine_ft = FakeEngineFt::default();
    daemon
        .guard_engine_ft_transaction("request-a", 30.0, now)
        .expect("guard");
    assert_eq!(
        daemon.finalize_engine_ft_transaction(
            "request-b",
            &[1],
            true,
            Some(0),
            &mut heartbeat,
            &mut engine_ft
        ),
        Err(NodeManagerError::StaleTransaction("request-b".to_string()))
    );
    daemon
        .finalize_engine_ft_transaction(
            "request-a",
            &[1],
            true,
            Some(0),
            &mut heartbeat,
            &mut engine_ft,
        )
        .expect("finalize");
    assert_eq!(engine_ft.retired, vec![1]);
    assert_eq!(engine_ft.promoted, vec![0]);
    assert!(daemon.retired_endpoint_ids().contains(&1));
    assert!(!daemon.arbiter.is_frozen(now));
    assert_eq!(
        daemon.finalize_engine_ft_transaction(
            "request-a",
            &[],
            false,
            None,
            &mut heartbeat,
            &mut engine_ft
        ),
        Err(NodeManagerError::StaleTransaction("request-a".to_string()))
    );
}

#[test]
fn committing_an_unmanaged_endpoint_fails_without_mutation() {
    let mut daemon = Daemon::new(Vec::new(), arbiter());
    let mut heartbeat = HeartbeatState::new();
    heartbeat.update_endpoint(&start_command(1, vec![endpoint(0, EndpointStatus::Normal)]));
    let mut engine_ft = FakeEngineFt::default();
    assert_eq!(
        daemon.commit_retired_endpoints(&[5], &mut heartbeat, &mut engine_ft),
        Err(NodeManagerError::UnmanagedEndpoints(vec![5]))
    );
    assert!(daemon.retired_endpoint_ids().is_empty());
    assert!(engine_ft.retired.is_empty());
}
