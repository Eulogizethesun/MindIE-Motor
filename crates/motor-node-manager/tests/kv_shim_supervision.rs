// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p7 `kv_shim_supervision`: startup-grace detection, intent-driven restarts
//! and bounded `SIGKILL`/wait semantics for the KV payload supervisor.

#![cfg(feature = "aux")]

use std::collections::BTreeMap;
use std::time::Duration;

use motor_node_manager::aux::kv_shim::{
    KvShimSupervisor, ShimHealth, ShimStartOutcome, ShimStopOutcome, KILL_WAIT_TIMEOUT_SEC,
};
use motor_node_manager::supervisor::{CommandSpec, ProcessSpawner, SpawnedProcess, WaitOutcome};
use motor_node_manager::NodeManagerError;

const GRACE: Duration = Duration::from_millis(20);

fn spec() -> CommandSpec {
    CommandSpec {
        argv: vec!["/bin/true".to_string()],
        env: BTreeMap::new(),
        cwd: None,
    }
}

#[derive(Debug, Default)]
struct FakeProcess {
    pid: u32,
    polls: usize,
    exit_after_polls: usize,
    exit_code: i32,
    killed: bool,
}

impl SpawnedProcess for FakeProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn poll(&mut self) -> Option<i32> {
        self.polls += 1;
        if self.killed || (self.exit_after_polls != 0 && self.polls >= self.exit_after_polls) {
            Some(self.exit_code)
        } else {
            None
        }
    }

    fn wait(&mut self, timeout: Duration) -> WaitOutcome {
        if self.killed {
            WaitOutcome::Exited
        } else if timeout.is_zero() {
            WaitOutcome::TimedOut
        } else {
            self.killed = true;
            WaitOutcome::Exited
        }
    }

    fn terminate_group(&mut self) {
        self.killed = true;
    }

    fn kill_group(&mut self) {
        self.killed = true;
    }

    fn group_exists(&mut self) -> bool {
        !self.killed
    }
}

#[derive(Debug, Default)]
struct FakeSpawner {
    fail: bool,
    exit_after_polls: usize,
    exit_code: i32,
    spawns: usize,
}

impl ProcessSpawner for FakeSpawner {
    type Process = FakeProcess;

    fn spawn(&mut self, _command: &CommandSpec) -> Result<Self::Process, NodeManagerError> {
        self.spawns += 1;
        if self.fail {
            return Err(NodeManagerError::Spawn("spawn failed".to_string()));
        }
        Ok(FakeProcess {
            pid: 500 + self.spawns as u32,
            polls: 0,
            exit_after_polls: self.exit_after_polls,
            exit_code: self.exit_code,
            killed: false,
        })
    }
}

#[test]
fn startup_grace_detects_an_immediate_exit() {
    let spawner = FakeSpawner {
        exit_after_polls: 1,
        exit_code: 7,
        ..FakeSpawner::default()
    };
    let mut supervisor = KvShimSupervisor::new("mooncake_store_service", spawner, true, GRACE);
    let error = supervisor.start(&spec()).expect_err("immediate exit");
    assert!(error.contains("exited immediately with code 7"), "{error}");
    // The mooncake intent survives a failed start so the next tick retries.
    assert!(supervisor.desired_running());
}

#[test]
fn memcache_failed_start_clears_the_desired_flag() {
    let spawner = FakeSpawner {
        exit_after_polls: 1,
        exit_code: 1,
        ..FakeSpawner::default()
    };
    let mut supervisor = KvShimSupervisor::new("LocalService", spawner, false, GRACE);
    supervisor.start(&spec()).expect_err("immediate exit");
    assert!(!supervisor.desired_running());
}

#[test]
fn spawn_failure_is_fail_closed_and_keeps_the_intent_when_retrying() {
    let spawner = FakeSpawner {
        fail: true,
        ..FakeSpawner::default()
    };
    let mut supervisor = KvShimSupervisor::new("mooncake_store_service", spawner, true, GRACE);
    let error = supervisor.start(&spec()).expect_err("spawn failure");
    assert!(error.contains("failed to start"), "{error}");
    assert!(supervisor.desired_running());
}

#[test]
fn live_payload_is_started_once_and_stopped_with_sigkill() {
    let mut supervisor =
        KvShimSupervisor::new("LocalService", FakeSpawner::default(), false, GRACE);
    assert_eq!(
        supervisor.start(&spec()).expect("start"),
        ShimStartOutcome::Started
    );
    assert_eq!(
        supervisor.start(&spec()).expect("second start"),
        ShimStartOutcome::AlreadyRunning
    );
    assert_eq!(supervisor.stop(), ShimStopOutcome::Stopped);
    assert!(!supervisor.is_alive());
    assert_eq!(supervisor.stop(), ShimStopOutcome::NotRunning);
}

#[test]
fn stop_times_out_only_when_the_payload_ignores_sigkill() {
    // A process that never becomes exited would hang the real wait; the fake
    // models the bounded wait by returning TimedOut for a zero timeout.
    struct Stubborn;
    impl SpawnedProcess for Stubborn {
        fn pid(&self) -> u32 {
            1
        }
        fn poll(&mut self) -> Option<i32> {
            None
        }
        fn wait(&mut self, _timeout: Duration) -> WaitOutcome {
            WaitOutcome::TimedOut
        }
        fn terminate_group(&mut self) {}
        fn kill_group(&mut self) {}
        fn group_exists(&mut self) -> bool {
            true
        }
    }
    struct Spawner;
    impl ProcessSpawner for Spawner {
        type Process = Stubborn;
        fn spawn(&mut self, _command: &CommandSpec) -> Result<Stubborn, NodeManagerError> {
            Ok(Stubborn)
        }
    }
    let mut supervisor = KvShimSupervisor::new("stubborn", Spawner, true, GRACE);
    supervisor.start(&spec()).expect("start");
    assert_eq!(supervisor.stop(), ShimStopOutcome::TimedOut);
}

#[test]
fn health_check_restarts_a_dead_payload_only_when_desired() {
    let spawner = FakeSpawner {
        exit_after_polls: 2,
        ..FakeSpawner::default()
    };
    let mut supervisor = KvShimSupervisor::new("mooncake_store_service", spawner, true, GRACE);
    // Not desired yet: no restart.
    assert_eq!(
        supervisor.health_check(&spec(), true),
        ShimHealth::NotDesired
    );
    supervisor.start(&spec()).expect("start");
    // Grace poll consumes poll #1; the health tick sees the death at poll #2.
    let health = supervisor.health_check(&spec(), true);
    assert!(
        matches!(health, ShimHealth::Restarted | ShimHealth::Alive),
        "{health:?}"
    );
    assert_eq!(KILL_WAIT_TIMEOUT_SEC, 5.0);
}

#[test]
fn health_check_disarms_when_restarts_are_disabled() {
    let spawner = FakeSpawner {
        exit_after_polls: 1,
        exit_code: 0,
        ..FakeSpawner::default()
    };
    let mut supervisor = KvShimSupervisor::new("LocalService", spawner, false, GRACE);
    // `start` observes the exit and clears the intent; the health check is a no-op.
    let _ = supervisor.start(&spec());
    assert!(matches!(
        supervisor.health_check(&spec(), false),
        ShimHealth::NotDesired | ShimHealth::Disarmed
    ));
}

#[cfg(unix)]
#[test]
fn real_processes_are_killed_and_reaped() {
    use motor_node_manager::supervisor::StdProcessSpawner;

    let mut supervisor = KvShimSupervisor::new(
        "test-payload",
        StdProcessSpawner,
        true,
        Duration::from_millis(50),
    );
    let exit_spec = CommandSpec {
        argv: vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "exit 7".to_string(),
        ],
        env: BTreeMap::new(),
        cwd: None,
    };
    let error = supervisor.start(&exit_spec).expect_err("immediate exit");
    assert!(error.contains("exited immediately"), "{error}");

    let sleep_spec = CommandSpec {
        argv: vec!["/bin/sleep".to_string(), "30".to_string()],
        env: BTreeMap::new(),
        cwd: None,
    };
    supervisor.start(&sleep_spec).expect("sleep starts");
    assert!(supervisor.is_alive());
    let mut supervisor = supervisor;
    supervisor.set_kill_timeout(Duration::from_secs(2));
    assert_eq!(supervisor.stop(), ShimStopOutcome::Stopped);
    assert!(!supervisor.is_alive());
}
