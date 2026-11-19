// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p7 `yuanrong_lifecycle`: replay the frozen `dscli`/env contract and
//! exercise the restart/backoff/timeout state machine with fake ports.

#![cfg(feature = "aux")]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use motor_config::node_manager::KVCacheStoreConfig;
use motor_node_manager::aux::yuanrong::{
    command_matches_worker, expand_args, restart_backoff_seconds, validate_etcd_address,
    WorkerProbe, YuanrongHealth, YuanrongParams, YuanrongService, DEFAULT_LOG_ROOT,
    RESTART_BACKOFF_BASE_S, RESTART_BACKOFF_MAX_S, WORKER_KILL_TIMEOUT_S, WORKER_READY_TIMEOUT_S,
    WORKER_STOP_TIMEOUT_S,
};
use motor_node_manager::supervisor::{CommandSpec, ProcessSpawner, SpawnedProcess, WaitOutcome};
use motor_node_manager::NodeManagerError;
use serde_json::Value;

const LOG_PLACEHOLDER: &str = "{log_root}";
const LOG_ROOT: &str = "/var/log/p7-test";

fn fixture() -> Value {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p7/yuanrong_golden.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    serde_json::from_str(&text).expect("invalid yuanrong golden")
}

fn substitute(value: &str) -> String {
    value.replace(LOG_PLACEHOLDER, LOG_ROOT)
}

fn env_map(value: &Value) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for (key, entry) in value.as_object().expect("env object") {
        env.insert(key.clone(), substitute(entry.as_str().expect("env value")));
    }
    env
}

fn params_of(case: &Value) -> YuanrongParams {
    let config_value = &case["config"];
    let config = KVCacheStoreConfig {
        enable: config_value["enable"].as_bool().unwrap_or(false),
        backend: config_value["backend"].as_str().unwrap_or("").to_string(),
        etcd_address: config_value["etcd_address"]
            .as_str()
            .unwrap_or("")
            .to_string(),
        worker_port: config_value["worker_port"].as_i64().unwrap_or(0),
        shared_memory_size_mb: config_value["shared_memory_size_mb"].as_i64().unwrap_or(0),
        worker_launcher: motor_config::node_manager::YuanrongWorkerLauncherConfig {
            start_args: config_value["start_args"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|item| item.as_object().cloned().expect("arg object"))
                        .collect()
                })
                .unwrap_or_default(),
            worker_args: config_value["worker_args"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|item| item.as_object().cloned().expect("arg object"))
                        .collect()
                })
                .unwrap_or_default(),
        },
        ..KVCacheStoreConfig::default()
    };
    YuanrongParams::from_config(&config, &env_map(&case["env"])).expect("yuanrong params")
}

#[test]
fn golden_argv_and_client_env_match_the_reference() {
    let document = fixture();
    let cases = document["cases"].as_array().expect("cases");
    assert!(cases.len() >= 3, "fixture must cover env/log-root variants");
    for case in cases {
        let id = case["id"].as_str().expect("id");
        let params = params_of(case);
        let expected = &case["expected"];
        let expected_argv: Vec<String> = expected["argv"]
            .as_array()
            .expect("argv")
            .iter()
            .map(|token| substitute(token.as_str().expect("token")))
            .collect();
        assert_eq!(
            params.start_argv().expect("start argv"),
            expected_argv,
            "{id}"
        );
        let expected_stop: Vec<String> = expected["stop_argv"]
            .as_array()
            .expect("stop argv")
            .iter()
            .map(|token| substitute(token.as_str().expect("token")))
            .collect();
        assert_eq!(params.stop_argv(), expected_stop, "{id}");
        assert_eq!(
            params.worker_address,
            expected["worker_address"].as_str().expect("address"),
            "{id}"
        );
        assert_eq!(
            params.etcd_address,
            expected["etcd_address"].as_str().expect("etcd"),
            "{id}"
        );
        assert_eq!(
            params.shared_memory_size_mb,
            expected["shared_memory_size_mb"].as_i64().expect("shared"),
            "{id}"
        );

        let client_env: BTreeMap<String, String> = params.client_env.iter().cloned().collect();
        let expected_env: BTreeMap<String, String> = expected["client_env"]
            .as_object()
            .expect("client env")
            .iter()
            .map(|(key, value)| (key.clone(), substitute(value.as_str().expect("value"))))
            .collect();
        assert_eq!(client_env, expected_env, "{id}: client env");
        let mut removed: Vec<String> = params.removed_env.clone();
        removed.sort();
        let mut expected_removed: Vec<String> = expected["removed_env"]
            .as_array()
            .expect("removed")
            .iter()
            .map(|item| item.as_str().expect("removed item").to_string())
            .collect();
        expected_removed.sort();
        assert_eq!(removed, expected_removed, "{id}: removed env");
        assert_eq!(
            params.client_log_dir,
            substitute(expected["client_log_dir"].as_str().expect("client log")),
            "{id}: client log dir"
        );
    }
}

#[test]
fn log_root_derivation_matches_the_reference() {
    let document = fixture();
    for case in document["cases"].as_array().expect("cases") {
        let id = case["id"].as_str().expect("id");
        let params = params_of(case);
        let expected = &case["expected"];
        assert_eq!(
            params.client_log_dir,
            substitute(expected["client_log_dir"].as_str().expect("log dir")),
            "{id}"
        );
        // The role home is the client log's parent.
        let role_home = params.client_log_dir.trim_end_matches("/client");
        assert_eq!(
            role_home,
            substitute(expected["role_home"].as_str().expect("role home")),
            "{id}"
        );
    }
}

#[test]
fn constants_are_frozen() {
    let document = fixture();
    let constants = &document["constants"];
    assert_eq!(
        constants["default_log_root"].as_str(),
        Some(DEFAULT_LOG_ROOT)
    );
    assert_eq!(
        constants["restart_backoff_base_s"].as_u64(),
        Some(RESTART_BACKOFF_BASE_S)
    );
    assert_eq!(
        constants["restart_backoff_max_s"].as_u64(),
        Some(RESTART_BACKOFF_MAX_S)
    );
    assert_eq!(
        constants["worker_ready_timeout_s"].as_u64(),
        Some(WORKER_READY_TIMEOUT_S)
    );
    assert_eq!(
        constants["worker_stop_timeout_s"].as_u64(),
        Some(WORKER_STOP_TIMEOUT_S)
    );
    assert_eq!(
        constants["worker_kill_timeout_s"].as_u64(),
        Some(WORKER_KILL_TIMEOUT_S)
    );
}

#[test]
fn etcd_validation_matches_the_reference() {
    let document = fixture();
    for case in document["etcd_cases"].as_array().expect("etcd cases") {
        let address = case["address"].as_str().expect("address");
        let expected = case["ok"].as_bool().expect("ok");
        let actual = validate_etcd_address(address);
        assert_eq!(
            actual.is_ok(),
            expected,
            "etcd address {address:?}: {actual:?}"
        );
    }
}

#[test]
fn worker_command_matching_matches_the_reference() {
    let document = fixture();
    for case in document["command_cases"].as_array().expect("command cases") {
        let command = case["command"].as_str().expect("command");
        let address = case["address"].as_str().expect("address");
        let expected = case["matches"].as_bool().expect("matches");
        assert_eq!(
            command_matches_worker(command, address),
            expected,
            "command {command:?}"
        );
    }
}

#[test]
fn restart_backoff_matches_the_reference() {
    let document = fixture();
    for case in document["backoff"].as_array().expect("backoff") {
        let failures = u32::try_from(case["failures"].as_u64().expect("failures")).expect("u32");
        assert_eq!(
            restart_backoff_seconds(failures),
            case["seconds"].as_u64().expect("seconds"),
            "failures={failures}"
        );
    }
}

#[test]
fn invalid_launcher_arguments_are_rejected() {
    let document = fixture();
    for case in document["invalid_args"].as_array().expect("invalid args") {
        let records: Vec<serde_json::Map<String, Value>> = case["records"]
            .as_array()
            .expect("records")
            .iter()
            .map(|record| record.as_object().cloned().expect("record object"))
            .collect();
        let expected = case["ok"].as_bool().expect("ok");
        let result = expand_args(&records, "worker_launcher.start_args");
        assert_eq!(result.is_ok(), expected, "records {records:?}: {result:?}");
    }
}

// ---------------------------------------------------------------------------
// state machine
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct FakeProcess {
    pid: u32,
    exit_code: Option<i32>,
    killed: bool,
}

impl SpawnedProcess for FakeProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn poll(&mut self) -> Option<i32> {
        self.exit_code
    }

    fn wait(&mut self, _timeout: Duration) -> WaitOutcome {
        WaitOutcome::Exited
    }

    fn terminate_group(&mut self) {
        self.exit_code = Some(0);
    }

    fn kill_group(&mut self) {
        self.killed = true;
        self.exit_code = Some(-1);
    }

    fn group_exists(&mut self) -> bool {
        self.exit_code.is_none()
    }
}

#[derive(Debug, Default)]
struct FakeSpawner {
    spawns: Vec<Vec<String>>,
    fail: bool,
    /// Fail the n-th `dscli start` spawn (1-based); `0` never fails.
    fail_from_start: usize,
    start_count: usize,
    immediate_exit: Option<i32>,
}

impl ProcessSpawner for FakeSpawner {
    type Process = FakeProcess;

    fn spawn(&mut self, command: &CommandSpec) -> Result<Self::Process, NodeManagerError> {
        self.spawns.push(command.argv.clone());
        let is_start = command.argv.get(1).is_some_and(|token| token == "start");
        if is_start {
            self.start_count += 1;
        }
        if self.fail
            || (is_start && self.fail_from_start != 0 && self.start_count >= self.fail_from_start)
        {
            return Err(NodeManagerError::Spawn("dscli not found".to_string()));
        }
        let mut process = FakeProcess {
            pid: 1000 + self.spawns.len() as u32,
            exit_code: None,
            killed: false,
        };
        if is_start {
            process.exit_code = self.immediate_exit;
        }
        Ok(process)
    }
}

#[derive(Debug, Default)]
struct FakeProbe {
    port_open: bool,
    pids: Vec<u32>,
    kill_fails: bool,
}

impl WorkerProbe for FakeProbe {
    fn port_open(&mut self, _host: &str, _port: u16) -> bool {
        self.port_open
    }

    fn worker_pids(&mut self, _worker_address: &str) -> Result<Vec<u32>, String> {
        Ok(self.pids.clone())
    }

    fn pid_matches(&mut self, pid: u32, _worker_address: &str) -> Result<bool, String> {
        Ok(self.pids.contains(&pid))
    }

    fn kill_pid(&mut self, pid: u32) -> Result<(), String> {
        if self.kill_fails {
            return Err("kill failed".to_string());
        }
        self.pids.retain(|item| *item != pid);
        Ok(())
    }
}

fn params() -> YuanrongParams {
    let mut env = BTreeMap::new();
    env.insert("POD_IP".to_string(), "10.1.2.3".to_string());
    env.insert("ETCD_ADDRESS".to_string(), "127.0.0.1:2379".to_string());
    env.insert("ROLE".to_string(), "prefill".to_string());
    let config = KVCacheStoreConfig {
        enable: true,
        backend: "yuanrong".to_string(),
        etcd_address: String::new(),
        worker_port: 31501,
        shared_memory_size_mb: 4096,
        ..KVCacheStoreConfig::default()
    };
    YuanrongParams::from_config(&config, &env).expect("params")
}

#[test]
fn pull_spawns_dscli_then_detects_an_immediate_nonzero_exit() {
    let spawner = FakeSpawner {
        immediate_exit: Some(3),
        ..FakeSpawner::default()
    };
    let mut service = YuanrongService::new(params(), spawner, FakeProbe::default(), true);
    let error = service
        .pull(Instant::now())
        .expect_err("exit 3 is an error");
    assert!(error.contains("exited with code 3"), "{error}");
    assert_eq!(service.params().worker_address, "10.1.2.3:31501");
}

#[test]
fn pull_is_idempotent_when_the_worker_process_exists() {
    let mut service = YuanrongService::new(
        params(),
        FakeSpawner::default(),
        FakeProbe {
            port_open: true,
            pids: vec![42],
            kill_fails: false,
        },
        true,
    );
    service.pull(Instant::now()).expect("existing worker");
    // No dscli spawn is observable from outside; the ready predicate is.
    assert!(service.worker_ready().expect("ready"));
}

#[test]
fn health_check_backs_off_after_a_failed_restart_and_retries_later() {
    let mut service = YuanrongService::new(
        params(),
        FakeSpawner {
            fail_from_start: 2,
            ..FakeSpawner::default()
        },
        FakeProbe::default(),
        true,
    );
    let start = Instant::now();
    // First start succeeds; the recovery start fails.
    service.pull(start).expect("launcher starts");
    let failure = service.health_check(start + Duration::from_secs(31));
    assert!(
        matches!(failure, YuanrongHealth::RestartFailed(_)),
        "{failure:?}"
    );
    let backoff = service.health_check(start + Duration::from_secs(32));
    assert_eq!(backoff, YuanrongHealth::Backoff);
    let retry = service.health_check(start + Duration::from_secs(42));
    assert!(
        matches!(retry, YuanrongHealth::RestartFailed(_)),
        "{retry:?}"
    );
}

#[test]
fn health_check_reports_ready_and_resets_failures() {
    let mut service = YuanrongService::new(
        params(),
        FakeSpawner::default(),
        FakeProbe {
            port_open: true,
            pids: vec![7],
            kill_fails: false,
        },
        true,
    );
    let now = Instant::now();
    service.pull(now).expect("existing worker");
    assert_eq!(service.health_check(now), YuanrongHealth::Ready);
}

#[test]
fn disabled_restart_disarms_the_health_check() {
    let mut service = YuanrongService::new(
        params(),
        FakeSpawner::default(),
        FakeProbe::default(),
        false,
    );
    let now = Instant::now();
    service.pull(now).expect("launcher starts");
    assert_eq!(
        service.health_check(now + Duration::from_secs(31)),
        YuanrongHealth::Disarmed
    );
    assert_eq!(
        service.health_check(now + Duration::from_secs(61)),
        YuanrongHealth::NotStarted
    );
}

#[test]
fn stop_forces_cleanup_of_a_surviving_worker() {
    let mut service = YuanrongService::new(
        params(),
        FakeSpawner::default(),
        FakeProbe {
            port_open: true,
            pids: vec![99],
            kill_fails: false,
        },
        true,
    );
    let now = Instant::now();
    service.pull(now).expect("existing worker");
    service.stop(now).expect("forced cleanup");
    assert!(!service.worker_ready().expect("probe"));
}

#[test]
fn stop_reports_a_worker_that_survives_sigkill() {
    let mut service = YuanrongService::new(
        params(),
        FakeSpawner::default(),
        FakeProbe {
            port_open: true,
            pids: vec![123],
            kill_fails: true,
        },
        true,
    );
    let now = Instant::now();
    service.pull(now).expect("existing worker");
    let error = service.stop(now).expect_err("surviving worker");
    assert!(error.contains("kill failed"), "{error}");
}
