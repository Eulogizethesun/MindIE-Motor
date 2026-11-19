// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 `--test supervisor`: process-group ownership and runtime-state commits.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use motor_node_manager::error::NodeManagerError;
use motor_node_manager::runtime::RuntimeState;
use motor_node_manager::supervisor::{
    CommandSpec, ProbeSpec, ProcessSpawner, ProcessSupervisor, ReadinessProbe, SpawnedProcess,
    WaitOutcome,
};

#[derive(Debug, Default)]
struct ProcState {
    exit_code: Option<i32>,
    terminated: u32,
    killed: u32,
    group_alive: bool,
}

#[derive(Debug, Clone, Default)]
struct ProcHandle(Arc<Mutex<ProcState>>);

impl ProcHandle {
    fn exit(&self, code: i32) {
        self.0.lock().expect("proc state").exit_code = Some(code);
    }

    fn snapshot(&self) -> ProcState {
        let state = self.0.lock().expect("proc state");
        ProcState {
            exit_code: state.exit_code,
            terminated: state.terminated,
            killed: state.killed,
            group_alive: state.group_alive,
        }
    }
}

#[derive(Debug)]
struct FakeProcess {
    pid: u32,
    state: ProcHandle,
    exit_on_term: bool,
}

impl SpawnedProcess for FakeProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn poll(&mut self) -> Option<i32> {
        self.state.snapshot().exit_code
    }

    fn wait(&mut self, _timeout: Duration) -> WaitOutcome {
        let state = self.state.snapshot();
        if state.exit_code.is_some() {
            WaitOutcome::Exited
        } else {
            WaitOutcome::TimedOut
        }
    }

    fn terminate_group(&mut self) {
        let mut state = self.state.0.lock().expect("proc state");
        state.terminated += 1;
        if self.exit_on_term {
            state.exit_code = Some(-15);
        }
    }

    fn kill_group(&mut self) {
        let mut state = self.state.0.lock().expect("proc state");
        state.killed += 1;
        state.group_alive = false;
        state.exit_code = Some(-9);
    }

    fn group_exists(&mut self) -> bool {
        self.state.snapshot().group_alive
    }
}

#[derive(Debug, Default)]
struct FakeSpawner {
    next_pid: u32,
    spawn_count: u32,
    immediate_exit: Option<i32>,
    exit_on_term: Option<bool>,
    workers: Vec<u32>,
    killed_pids: Vec<u32>,
    handles: Vec<ProcHandle>,
}

impl FakeSpawner {
    fn last_handle(&self) -> ProcHandle {
        self.handles.last().expect("a process was spawned").clone()
    }
}

impl ProcessSpawner for FakeSpawner {
    type Process = FakeProcess;

    fn spawn(&mut self, _command: &CommandSpec) -> Result<Self::Process, NodeManagerError> {
        self.spawn_count += 1;
        self.next_pid += 1;
        let handle = ProcHandle::default();
        handle.0.lock().expect("proc state").group_alive = true;
        if let Some(code) = self.immediate_exit {
            handle.exit(code);
        }
        self.handles.push(handle.clone());
        Ok(FakeProcess {
            pid: 1000 + self.next_pid,
            state: handle,
            exit_on_term: self.exit_on_term.unwrap_or(true),
        })
    }

    fn find_worker_pids(&mut self, _leader_pid: u32) -> Vec<u32> {
        self.workers.clone()
    }

    fn kill_pid(&mut self, pid: u32) -> bool {
        self.killed_pids.push(pid);
        true
    }
}

#[derive(Debug)]
struct FakeProbe {
    result: Result<u16, String>,
}

impl Default for FakeProbe {
    fn default() -> Self {
        Self { result: Ok(200) }
    }
}

impl ReadinessProbe for FakeProbe {
    fn probe(
        &mut self,
        _endpoint_id: i64,
        _host: &str,
        _port: u16,
        _spec: &ProbeSpec,
    ) -> Result<u16, String> {
        self.result.clone()
    }
}

fn command(marker: &str) -> CommandSpec {
    CommandSpec {
        argv: vec!["/bin/engine".to_string(), marker.to_string()],
        env: BTreeMap::new(),
        cwd: None,
    }
}

fn probe() -> ProbeSpec {
    ProbeSpec {
        path: "/health".to_string(),
        timeout_seconds: 1,
        startup_timeout_seconds: 30,
        max_attempts: 1,
        tls_config: None,
        process_only: false,
    }
}

fn supervisor_with(
    spawner: FakeSpawner,
    result: Result<u16, String>,
) -> ProcessSupervisor<FakeSpawner, FakeProbe> {
    ProcessSupervisor::new(spawner, FakeProbe { result }, Duration::from_secs(10))
}

fn supervisor(result: Result<u16, String>) -> ProcessSupervisor<FakeSpawner, FakeProbe> {
    supervisor_with(FakeSpawner::default(), result)
}

#[test]
fn start_is_idempotent_for_the_same_spec() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    assert_eq!(supervisor.start(1, command("a"), probe(), now), Ok(true));
    assert_eq!(supervisor.start(1, command("a"), probe(), now), Ok(false));
    assert_eq!(supervisor.pid_list().len(), 1);
}

#[test]
fn start_rejects_a_different_spec_while_running() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    assert_eq!(supervisor.start(1, command("a"), probe(), now), Ok(true));
    assert_eq!(
        supervisor.start(1, command("b"), probe(), now),
        Err(NodeManagerError::AlreadyRunning(1))
    );
}

#[test]
fn start_replaces_a_dead_record() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    supervisor
        .start(1, command("a"), probe(), now)
        .expect("start");
    // A stopped record is removed from the map; starting again spawns.
    supervisor.stop(1);
    assert_eq!(supervisor.start(1, command("a"), probe(), now), Ok(true));
    assert_eq!(supervisor.pid_list().len(), 1);
}

#[test]
fn immediate_exit_is_an_error() {
    let spawner = FakeSpawner {
        immediate_exit: Some(3),
        ..FakeSpawner::default()
    };
    let mut supervisor = supervisor_with(spawner, Ok(200));
    assert_eq!(
        supervisor.start(1, command("a"), probe(), Instant::now()),
        Err(NodeManagerError::ImmediateExit(3))
    );
}

#[test]
fn ready_status_commits_on_200() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    supervisor
        .start(1, command("a"), probe(), now)
        .expect("start");
    assert_eq!(
        supervisor.state(1, "127.0.0.1", 8080, now),
        RuntimeState::Ready
    );
}

#[test]
fn starting_is_kept_inside_the_startup_timeout() {
    let now = Instant::now();
    let mut supervisor = supervisor(Err("connection refused".to_string()));
    supervisor
        .start(1, command("a"), probe(), now)
        .expect("start");
    assert_eq!(
        supervisor.state(1, "127.0.0.1", 8080, now + Duration::from_secs(1)),
        RuntimeState::Starting
    );
}

#[test]
fn unhealthy_after_the_startup_timeout() {
    let now = Instant::now();
    let mut supervisor = supervisor(Err("connection refused".to_string()));
    supervisor
        .start(1, command("a"), probe(), now)
        .expect("start");
    assert_eq!(
        supervisor.state(1, "127.0.0.1", 8080, now + Duration::from_secs(31)),
        RuntimeState::Unhealthy
    );
}

#[test]
fn snapshot_health_status_mapping() {
    let now = Instant::now();
    let mut spec = probe();
    spec.path = "/snapshot/health".to_string();

    let mut accepted = supervisor(Ok(202));
    accepted
        .start(1, command("a"), spec.clone(), now)
        .expect("start");
    assert_eq!(
        accepted.state(1, "127.0.0.1", 8080, now),
        RuntimeState::Running
    );

    let mut unexpected = supervisor(Ok(500));
    unexpected.start(1, command("a"), spec, now).expect("start");
    assert_eq!(
        unexpected.state(1, "127.0.0.1", 8080, now),
        RuntimeState::Unhealthy
    );
}

#[test]
fn process_only_probe_reports_running() {
    let now = Instant::now();
    let mut supervisor = supervisor(Err("never called".to_string()));
    let mut spec = probe();
    spec.process_only = true;
    supervisor.start(1, command("a"), spec, now).expect("start");
    assert_eq!(
        supervisor.state(1, "127.0.0.1", 8080, now),
        RuntimeState::Running
    );
}

#[test]
fn a_dead_process_is_reported_once_and_its_group_is_killed() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    supervisor
        .start(7, command("a"), probe(), now)
        .expect("start");
    let handle = supervisor.spawner().last_handle();
    handle.exit(1);
    let deaths = supervisor.dead_pids();
    assert_eq!(deaths.len(), 1);
    assert_eq!(deaths[0].1, 7);
    assert_eq!(handle.snapshot().killed, 1);
    assert!(supervisor.dead_pids().is_empty());
    assert_eq!(
        supervisor.state(7, "127.0.0.1", 8080, now),
        RuntimeState::Stopped
    );
}

#[test]
fn stop_all_terminates_then_kills_the_group() {
    let now = Instant::now();
    let spawner = FakeSpawner {
        exit_on_term: Some(false),
        ..FakeSpawner::default()
    };
    let mut supervisor = supervisor_with(spawner, Ok(200));
    supervisor
        .start(1, command("a"), probe(), now)
        .expect("start");
    supervisor
        .start(2, command("b"), probe(), now)
        .expect("start");
    let stopped = supervisor.stop_all();
    assert_eq!(stopped.len(), 2);
    assert!(supervisor.pid_list().is_empty());
}

#[test]
fn stop_all_waits_for_a_graceful_exit() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    supervisor
        .start(1, command("a"), probe(), now)
        .expect("start");
    assert_eq!(supervisor.stop_all().len(), 1);
    assert!(supervisor.pid_list().is_empty());
}

#[test]
fn rebind_maps_sorted_ids_and_resets_state() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    supervisor
        .start(0, command("a"), probe(), now)
        .expect("start");
    supervisor
        .start(1, command("b"), probe(), now)
        .expect("start");
    let mapping = supervisor
        .rebind_endpoint_ids(&[4, 5], now + Duration::from_secs(1))
        .expect("rebind");
    assert_eq!(mapping.get(&0), Some(&4));
    assert_eq!(mapping.get(&1), Some(&5));
    assert_eq!(
        supervisor.state(4, "127.0.0.1", 8080, now + Duration::from_secs(2)),
        RuntimeState::Ready
    );
}

#[test]
fn rebind_rejects_a_count_mismatch() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    supervisor
        .start(0, command("a"), probe(), now)
        .expect("start");
    assert!(matches!(
        supervisor.rebind_endpoint_ids(&[1, 2], now),
        Err(NodeManagerError::Spawn(_))
    ));
}

#[test]
fn kill_workers_only_targets_selected_endpoints() {
    let now = Instant::now();
    let spawner = FakeSpawner {
        workers: vec![9001, 9002],
        ..FakeSpawner::default()
    };
    let mut supervisor = supervisor_with(spawner, Ok(200));
    supervisor
        .start(1, command("a"), probe(), now)
        .expect("start");
    supervisor
        .start(2, command("b"), probe(), now)
        .expect("start");
    let report = supervisor.kill_workers(Some(&[2]));
    assert_eq!(report.endpoint_ids, vec![2]);
    assert_eq!(report.killed_pids, vec![9001, 9002]);
}

#[test]
fn stop_reports_the_stopped_pid() {
    let now = Instant::now();
    let mut supervisor = supervisor(Ok(200));
    supervisor
        .start(7, command("a"), probe(), now)
        .expect("start");
    let pid = supervisor.stop(7).expect("stop");
    assert!(pid > 1000);
    assert!(supervisor.probe_spec(7).is_none());
}
