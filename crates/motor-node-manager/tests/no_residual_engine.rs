// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 `--test no_residual_engine`: start → stop leaves no engine process.
//!
//! A real process tree is spawned through [`StdProcessSpawner`] (POSIX
//! process group). The stub engine holds a background child so a leader-only
//! kill would leave a residual process; the test asserts the whole group is
//! gone after `stop_all`. The second test drives the full
//! `NativeEngineService` → `vllm` backend → spawner path with a `vllm` shim on
//! `PATH`, proving the argv that the golden freezes is actually executable.

use std::collections::BTreeMap;
#[cfg(unix)]
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[cfg(unix)]
use motor_node_manager::native_engine::{
    NativeEngineService, NativeEngineServiceConfig, PullRequest,
};
use motor_node_manager::supervisor::{
    CommandSpec, ProbeSpec, ProcessSupervisor, StdProcessSpawner,
};
#[cfg(unix)]
use motor_types::{Endpoint, EndpointStatus, PDRole, ParallelConfig, Workload};

#[derive(Debug)]
struct NeverProbe;

impl motor_node_manager::supervisor::ReadinessProbe for NeverProbe {
    fn probe(
        &mut self,
        _endpoint_id: i64,
        _host: &str,
        _port: u16,
        _spec: &ProbeSpec,
    ) -> Result<u16, String> {
        Err("readiness is not part of no_residual_engine".to_string())
    }
}

fn process_is_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        motor_sys::group_exists(pid) || {
            // Also cover a leader that left the group but is still running.
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
    }
    #[cfg(not(unix))]
    {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
    }
}

fn wait_until_gone(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if !process_is_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[cfg(unix)]
fn write_stub_engine(path: &PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(path.parent().expect("stub parent")).expect("stub dir");
    std::fs::write(path, "#!/bin/sh\n/bin/sleep 300 &\nwait\n").expect("stub script");
    let mut permissions = std::fs::metadata(path)
        .expect("stub metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("stub mode");
}

#[cfg(unix)]
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("crates/<crate>")
        .to_path_buf()
}

#[cfg(unix)]
fn endpoint(id: i64) -> Endpoint {
    Endpoint {
        id,
        ip: "127.0.0.1".to_string(),
        business_port: "8000".to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: EndpointStatus::Initial,
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

#[test]
fn stopped_engine_group_leaves_no_residual_process() {
    let mut supervisor =
        ProcessSupervisor::new(StdProcessSpawner, NeverProbe, Duration::from_secs(3));

    #[cfg(unix)]
    let argv = {
        let root = std::env::temp_dir().join(format!("motor-p6-nr-{}", std::process::id()));
        let stub = root.join("engine-stub.sh");
        write_stub_engine(&stub);
        vec![stub.to_string_lossy().into_owned()]
    };
    #[cfg(not(unix))]
    let argv = {
        // Directly spawn a single blocking process (no shell, no child):
        // Windows has no process-group kill, so the test asserts the process
        // itself is gone and does not leave a shell descendant behind.
        let ping = std::path::Path::new(&std::env::var("SystemRoot").expect("SystemRoot"))
            .join("System32")
            .join("ping.exe");
        vec![
            ping.to_string_lossy().into_owned(),
            "-n".to_string(),
            "60".to_string(),
            "127.0.0.1".to_string(),
        ]
    };

    let command = CommandSpec {
        argv,
        env: BTreeMap::new(),
        cwd: None,
    };
    let started = supervisor
        .start(1, command, ProbeSpec::default(), Instant::now())
        .expect("engine stub starts");
    assert!(started);
    let pid = supervisor.pid_list()[0];
    std::thread::sleep(Duration::from_millis(300));
    assert!(process_is_alive(pid), "engine stub must be running");

    let stopped = supervisor.stop_all();
    assert_eq!(stopped, vec![pid]);
    assert!(
        wait_until_gone(pid),
        "engine pid {pid} still alive after stop_all"
    );
    assert!(supervisor.pid_list().is_empty());
}

#[cfg(unix)]
#[test]
fn native_engine_service_stop_leaves_no_residual_vllm_process() {
    let root = std::env::temp_dir().join(format!("motor-p6-nr-svc-{}", std::process::id()));
    let bin = root.join("bin");
    write_stub_engine(&bin.join("vllm"));

    let mut base_env = BTreeMap::new();
    base_env.insert(
        "PATH".to_string(),
        format!("{}:/usr/bin:/bin", bin.display()),
    );
    base_env.insert("HOME".to_string(), "/root".to_string());

    let parallel = ParallelConfig {
        local_world_size: 2,
        ..ParallelConfig::default()
    };
    let service_config = NativeEngineServiceConfig {
        engine_type: "vllm".to_string(),
        config_path: repo_root()
            .join("fixtures/config/vllm__user_config.json")
            .to_string_lossy()
            .into_owned(),
        device_num: 8,
        parallel_config: parallel,
        enable_multi_endpoints: true,
        single_container_flag: true,
        device_offset: 0,
        kv_port: Some(30001),
        lookup_rpc_port: Some(30002),
        dp_rpc_port: Some(9000),
        snapshot_metadata: None,
        startup_acceleration_config: Default::default(),
        enable_dp_scale_up: false,
    };
    let backend = service_config.build_backend().expect("vllm backend");
    let supervisor = ProcessSupervisor::new(StdProcessSpawner, NeverProbe, Duration::from_secs(3));
    let mut service = NativeEngineService::new(service_config, backend, supervisor);

    let endpoints = vec![endpoint(0)];
    let request = PullRequest {
        role: PDRole::Prefill,
        endpoints: &endpoints,
        instance_id: 0,
        master_dp_ip: "10.0.0.1",
        d2d_peer_ips: None,
        node_rank: 0,
        base_env: &base_env,
        extra_env: None,
    };
    service
        .pull(&request, Instant::now())
        .expect("engine pulls");
    let pid = service.pid_list()[0];
    std::thread::sleep(Duration::from_millis(300));
    assert!(process_is_alive(pid), "shimmed vllm engine must be running");

    service.stop();
    assert!(
        wait_until_gone(pid),
        "engine pid {pid} still alive after NativeEngineService::stop"
    );
    assert!(service.pid_list().is_empty());
}
