// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p18: three-stage termination, reverse role order and daemon-death health.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_config::{ROLE_SHM_MASTER, ROLE_SHM_NAME};
#[cfg(unix)]
use motor_coordinator_api::process::shutdown::ProcessChild;
use motor_coordinator_api::process::shutdown::{
    stop_all_roles, stop_role, ManagedProcess, StopEvent, TERMINATE_TIMEOUT,
};
use motor_coordinator_api::process::{Role, RoleShmWriter};
use motor_coordinator_api::role_shm::RoleShmReader;
use motor_coordinator_domain::probe::DaemonLivenessProvider;

#[derive(Default)]
struct Traces {
    events: Arc<Mutex<Vec<String>>>,
}

struct FakeChild {
    name: String,
    pid: u32,
    alive: bool,
    exits_on_term: bool,
    traces: Arc<Mutex<Vec<String>>>,
}

impl ManagedProcess for FakeChild {
    fn name(&self) -> &str {
        &self.name
    }

    fn pid(&self) -> u32 {
        self.pid
    }

    fn is_alive(&self) -> bool {
        self.alive
    }

    fn terminate(&mut self) {
        self.traces
            .lock()
            .expect("traces")
            .push(format!("term:{}", self.name));
        if self.exits_on_term {
            self.alive = false;
        }
    }

    fn wait_timeout(&mut self, _timeout: Duration) -> bool {
        self.traces
            .lock()
            .expect("traces")
            .push(format!("wait:{}", self.name));
        !self.alive
    }

    fn kill(&mut self) {
        self.traces
            .lock()
            .expect("traces")
            .push(format!("kill:{}", self.name));
        self.alive = false;
    }
}

fn child(name: &str, pid: u32, exits_on_term: bool, traces: &Traces) -> Box<dyn ManagedProcess> {
    Box::new(FakeChild {
        name: name.to_string(),
        pid,
        alive: true,
        exits_on_term,
        traces: Arc::clone(&traces.events),
    })
}

#[test]
fn roles_stop_in_reverse_start_order_and_each_role_stops_its_children() {
    let traces = Traces::default();
    let mut groups: BTreeMap<Role, Vec<Box<dyn ManagedProcess>>> = BTreeMap::new();
    groups.insert(Role::Mgmt, vec![child("MgmtServer", 11, true, &traces)]);
    groups.insert(Role::Obs, vec![child("ObsServer", 12, true, &traces)]);
    groups.insert(
        Role::Infer,
        vec![
            child("InferenceWorker-0", 13, true, &traces),
            child("InferenceWorker-1", 14, true, &traces),
        ],
    );

    let mut logs = Vec::new();
    let stopped = stop_all_roles(&mut groups, Duration::from_millis(5), &mut |line| {
        logs.push(line)
    });
    let names: Vec<&str> = Role::STOP_ORDER
        .iter()
        .flat_map(|role| stopped.get(role).into_iter().flatten())
        .map(StopEvent::name)
        .collect();
    assert_eq!(
        names,
        vec![
            "InferenceWorker-0",
            "InferenceWorker-1",
            "ObsServer",
            "MgmtServer"
        ]
    );
    let role_order: Vec<Role> = Role::STOP_ORDER
        .into_iter()
        .filter(|role| stopped.contains_key(role))
        .collect();
    assert_eq!(role_order, vec![Role::Infer, Role::Obs, Role::Mgmt]);
    assert!(logs.is_empty(), "all children exited after SIGTERM");
    assert_eq!(
        traces.events.lock().expect("traces").as_slice(),
        &[
            "term:InferenceWorker-0".to_string(),
            "term:InferenceWorker-1".to_string(),
            "wait:InferenceWorker-0".to_string(),
            "wait:InferenceWorker-1".to_string(),
            "term:ObsServer".to_string(),
            "wait:ObsServer".to_string(),
            "term:MgmtServer".to_string(),
            "wait:MgmtServer".to_string(),
        ]
    );
}

#[test]
fn a_child_that_ignores_sigterm_is_killed_after_the_join_timeout() {
    let traces = Traces::default();
    let mut children = vec![child("ObsServer", 21, false, &traces)];
    let mut logs = Vec::new();
    let events = stop_role(&mut children, Duration::from_millis(1), &mut |line| {
        logs.push(line)
    });
    assert_eq!(
        events,
        vec![StopEvent::Killed {
            name: "ObsServer".to_string(),
            pid: 21,
        }]
    );
    assert_eq!(logs, vec!["ObsServer (PID: 21) did not terminate, killing"]);
    assert_eq!(
        traces.events.lock().expect("traces").as_slice(),
        &[
            "term:ObsServer".to_string(),
            "wait:ObsServer".to_string(),
            "kill:ObsServer".to_string(),
        ]
    );
}

#[test]
fn the_join_timeout_is_ten_seconds_like_the_python_manager() {
    assert_eq!(TERMINATE_TIMEOUT, Duration::from_secs(10));
}

#[test]
fn killing_the_daemon_makes_mgmt_report_unhealthy_through_ppid() {
    let dir = temp_dir("daemon-death");
    let mut writer = RoleShmWriter::new(ROLE_SHM_NAME, Duration::ZERO, true)
        .with_root(&dir)
        .with_clock(Arc::new(|| 1_000_000_000));
    writer.start().expect("start");
    writer.write_role(ROLE_SHM_MASTER).expect("role");

    // The daemon advertises PID 41; the role is re-parented to PID 1 (kill -9).
    let reader = RoleShmReader::new(Some(41))
        .with_root(&dir)
        .with_parent_pid(Box::new(|| Some(1)));
    let result = reader.read_role_and_heartbeat();
    assert!(result.orphaned);
    assert!(!result.is_master);

    // While the daemon is alive the same region reads as master.
    let alive = RoleShmReader::new(Some(41))
        .with_root(&dir)
        .with_parent_pid(Box::new(|| Some(41)));
    let result = alive.read_role_and_heartbeat();
    assert!(!result.orphaned);
    assert!(result.is_master);

    writer.stop().expect("stop");
    let _ = std::fs::remove_dir_all(dir);
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("motor-p18-shutdown-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn already_exited_children_are_reported_without_signals() {
    let traces = Traces::default();
    let mut children: Vec<Box<dyn ManagedProcess>> = vec![Box::new(FakeChild {
        name: "InferenceWorker-3".to_string(),
        pid: 31,
        alive: false,
        exits_on_term: true,
        traces: Arc::clone(&traces.events),
    })];
    let events = stop_role(&mut children, Duration::from_millis(1), &mut |_| {});
    assert_eq!(
        events,
        vec![StopEvent::AlreadyExited {
            name: "InferenceWorker-3".to_string(),
            pid: 31,
        }]
    );
    let events = traces.events.lock().expect("traces");
    assert!(events.is_empty());
}

#[cfg(unix)]
fn spawn_shell(script: &str) -> std::process::Child {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .spawn()
        .expect("spawn shell")
}

#[cfg(unix)]
#[test]
fn a_real_child_exits_on_sigterm() {
    let child = spawn_shell("sleep 30");
    let mut children: Vec<Box<dyn ManagedProcess>> =
        vec![Box::new(ProcessChild::new("MgmtServer", child))];
    let mut logs = Vec::new();
    let events = stop_role(&mut children, Duration::from_secs(2), &mut |line| {
        logs.push(line)
    });
    assert!(matches!(
        events.as_slice(),
        [StopEvent::Terminated { name, .. }] if name == "MgmtServer"
    ));
    assert!(logs.is_empty());
}

#[cfg(unix)]
#[test]
fn a_real_child_that_ignores_sigterm_is_killed() {
    let dir = temp_dir("trap-term");
    let ready = dir.join("ready");
    let child = spawn_shell(&format!(
        "trap '' TERM; echo ready > '{}'; while :; do sleep 0.05; done",
        ready.display()
    ));
    // The trap must be installed before the first SIGTERM, otherwise the child
    // exits on it and the test would assert the wrong stage.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "child never became ready"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut children: Vec<Box<dyn ManagedProcess>> =
        vec![Box::new(ProcessChild::new("ObsServer", child))];
    let mut logs = Vec::new();
    let events = stop_role(&mut children, Duration::from_millis(200), &mut |line| {
        logs.push(line)
    });
    assert!(matches!(
        events.as_slice(),
        [StopEvent::Killed { name, .. }] if name == "ObsServer"
    ));
    assert_eq!(logs.len(), 1);
    assert!(logs[0].starts_with("ObsServer (PID: "));
    assert!(logs[0].ends_with(") did not terminate, killing"));
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn process_child_spawns_the_frozen_role_argv() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("spawn-argv");
    let binary = dir.join("fake-coordinator");
    let captured = dir.join("argv.txt");
    std::fs::write(
        &binary,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
            captured.display()
        ),
    )
    .expect("write script");
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let mut child = ProcessChild::spawn(
        "MgmtServer",
        &binary,
        Role::Mgmt,
        4242,
        &dir.join("snapshot.json"),
    )
    .expect("spawn");
    assert!(child.wait_timeout(Duration::from_secs(5)));
    let argv = std::fs::read_to_string(&captured).expect("argv");
    assert_eq!(
        argv.lines().collect::<Vec<_>>(),
        vec![
            "--role",
            "mgmt",
            "--daemon-pid",
            "4242",
            "--config",
            dir.join("snapshot.json").to_str().expect("utf8"),
        ]
    );
    let _ = std::fs::remove_dir_all(dir);
}
