// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 `--test argv_golden`: replay the frozen Python native-engine launches.
//!
//! Each case freezes one `NativeEngineService.pull` call from the reference
//! implementation (tag `python-reference`): engine × role × headless × TP/DP
//! variants plus env-pipeline cases. Both `argv` token order and the final
//! environment must match exactly.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use motor_config::node_manager::VLLMStartupAccelerationConfig;
use motor_node_manager::native_engine::{
    NativeEngineService, NativeEngineServiceConfig, PullRequest,
};
use motor_node_manager::supervisor::{
    CommandSpec, ProcessSpawner, ProcessSupervisor, ReadinessProbe, SpawnedProcess, WaitOutcome,
};
use motor_node_manager::NodeManagerError;
use motor_types::resources::Endpoint;
use motor_types::{EndpointStatus, PDRole, ParallelConfig, Workload};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Golden {
    schema: u32,
    case_count: usize,
    launch_count: usize,
    supports_enable_scale_out: bool,
    cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
struct Case {
    id: String,
    #[serde(rename = "config")]
    config: String,
    role: String,
    service: ServiceConfig,
    instance_id: i64,
    master_dp_ip: String,
    d2d_peer_ips: Option<Vec<String>>,
    node_rank: i64,
    base_env: BTreeMap<String, String>,
    extra_env: BTreeMap<String, String>,
    endpoints: Vec<EndpointCase>,
    launches: Vec<Launch>,
}

#[derive(Debug, Deserialize)]
struct ServiceConfig {
    engine_type: String,
    device_num: i64,
    local_world_size: i64,
    enable_multi_endpoints: bool,
    single_container_flag: bool,
    device_offset: i64,
    kv_port: Option<i64>,
    lookup_rpc_port: Option<i64>,
    dp_rpc_port: Option<i64>,
    startup_acceleration: StartupAcceleration,
    enable_dp_scale_up: bool,
}

#[derive(Debug, Deserialize)]
struct StartupAcceleration {
    enable_startup_plan: bool,
    enable_graph_reuse: bool,
    cache_root: String,
}

#[derive(Debug, Deserialize)]
struct EndpointCase {
    id: i64,
    ip: String,
    business_port: String,
    headless: bool,
}

#[derive(Debug, Deserialize)]
struct Launch {
    endpoint_id: i64,
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    probe: ProbeCase,
}

#[derive(Debug, Deserialize)]
struct ProbeCase {
    path: String,
    timeout_seconds: f64,
    startup_timeout_seconds: f64,
    max_attempts: i64,
    process_only: bool,
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("crates/<crate>")
        .to_path_buf()
}

fn golden() -> Golden {
    let path = repo_root().join("fixtures/p6/argv_golden.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).expect("argv golden schema")
}

fn role(value: &str) -> PDRole {
    match value {
        "encode" => PDRole::Encode,
        "prefill" => PDRole::Prefill,
        "decode" => PDRole::Decode,
        "union" => PDRole::Union,
        other => panic!("unknown role {other}"),
    }
}

#[derive(Debug)]
struct UnusedProcess;

impl SpawnedProcess for UnusedProcess {
    fn pid(&self) -> u32 {
        0
    }
    fn poll(&mut self) -> Option<i32> {
        Some(0)
    }
    fn wait(&mut self, _timeout: Duration) -> WaitOutcome {
        WaitOutcome::Exited
    }
    fn terminate_group(&mut self) {}
    fn kill_group(&mut self) {}
    fn group_exists(&mut self) -> bool {
        false
    }
}

#[derive(Debug, Default)]
struct UnusedSpawner;

impl ProcessSpawner for UnusedSpawner {
    type Process = UnusedProcess;

    fn spawn(&mut self, _command: &CommandSpec) -> Result<Self::Process, NodeManagerError> {
        Err(NodeManagerError::Spawn(
            "argv_golden only plans launches".to_string(),
        ))
    }
}

#[derive(Debug)]
struct UnusedProbe;

impl ReadinessProbe for UnusedProbe {
    fn probe(
        &mut self,
        _endpoint_id: i64,
        _host: &str,
        _port: u16,
        _spec: &motor_node_manager::supervisor::ProbeSpec,
    ) -> Result<u16, String> {
        Err("argv_golden does not probe".to_string())
    }
}

#[test]
fn golden_meta_is_frozen() {
    let golden = golden();
    assert_eq!(golden.schema, 1);
    assert!(
        !golden.supports_enable_scale_out,
        "the golden must be generated where vLLM is not installed"
    );
    assert_eq!(golden.case_count, golden.cases.len());
    assert!(
        golden.case_count >= 40,
        "PLAN requires >=40 argv combinations, got {}",
        golden.case_count
    );
    let launches: usize = golden.cases.iter().map(|case| case.launches.len()).sum();
    assert_eq!(golden.launch_count, launches);
}

#[test]
fn rust_launch_specs_match_the_python_reference_token_for_token() {
    let golden = golden();
    let root = repo_root();
    for case in &golden.cases {
        let config_path = root.join(&case.config);
        let config_path = config_path
            .to_str()
            .unwrap_or_else(|| panic!("{} config path is not UTF-8", case.id))
            .to_string();

        let endpoints: Vec<Endpoint> = case
            .endpoints
            .iter()
            .map(|endpoint| Endpoint {
                id: endpoint.id,
                ip: endpoint.ip.clone(),
                business_port: endpoint.business_port.clone(),
                bootstrap_port: None,
                kv_events_port: None,
                kv_replay_port: None,
                status: EndpointStatus::Initial,
                device_infos: Vec::new(),
                hb_timestamp: 0.0,
                workload: Workload::default(),
                headless: endpoint.headless,
                engine_rank: None,
            })
            .collect();

        let parallel = ParallelConfig {
            local_world_size: case.service.local_world_size,
            ..ParallelConfig::default()
        };
        let service_config = NativeEngineServiceConfig {
            engine_type: case.service.engine_type.clone(),
            config_path,
            device_num: case.service.device_num,
            parallel_config: parallel,
            enable_multi_endpoints: case.service.enable_multi_endpoints,
            single_container_flag: case.service.single_container_flag,
            device_offset: case.service.device_offset,
            kv_port: case.service.kv_port,
            lookup_rpc_port: case.service.lookup_rpc_port,
            dp_rpc_port: case.service.dp_rpc_port,
            snapshot_metadata: None,
            startup_acceleration_config: VLLMStartupAccelerationConfig {
                enable_startup_plan: case.service.startup_acceleration.enable_startup_plan,
                enable_graph_reuse: case.service.startup_acceleration.enable_graph_reuse,
                cache_root: case.service.startup_acceleration.cache_root.clone(),
            },
            enable_dp_scale_up: case.service.enable_dp_scale_up,
        };
        let backend = service_config
            .build_backend()
            .unwrap_or_else(|error| panic!("{}: {error}", case.id));
        let supervisor =
            ProcessSupervisor::new(UnusedSpawner, UnusedProbe, Duration::from_secs(10));
        let service = NativeEngineService::new(service_config, backend, supervisor);

        let extra_env = (!case.extra_env.is_empty()).then_some(&case.extra_env);
        let d2d_peer_ips = case.d2d_peer_ips.as_deref();
        let request = PullRequest {
            role: role(&case.role),
            endpoints: &endpoints,
            instance_id: case.instance_id,
            master_dp_ip: &case.master_dp_ip,
            d2d_peer_ips,
            node_rank: case.node_rank,
            base_env: &case.base_env,
            extra_env,
        };
        let planned = service
            .plan(&request)
            .unwrap_or_else(|error| panic!("{}: plan failed: {error}", case.id));
        assert_eq!(
            planned.len(),
            case.launches.len(),
            "{}: launch count",
            case.id
        );
        for (actual, expected) in planned.iter().zip(&case.launches) {
            assert_eq!(actual.endpoint_id, expected.endpoint_id, "{}", case.id);
            assert_eq!(actual.spec.command.argv, expected.argv, "{}: argv", case.id);
            assert_eq!(actual.spec.command.env, expected.env, "{}: env", case.id);
            assert_eq!(
                actual.spec.probe.path, expected.probe.path,
                "{}: probe",
                case.id
            );
            assert_eq!(
                actual.spec.probe.timeout_seconds as f64, expected.probe.timeout_seconds,
                "{}: probe timeout",
                case.id
            );
            assert_eq!(
                actual.spec.probe.startup_timeout_seconds as f64,
                expected.probe.startup_timeout_seconds,
                "{}: probe startup timeout",
                case.id
            );
            assert_eq!(
                i64::from(actual.spec.probe.max_attempts),
                expected.probe.max_attempts,
                "{}: probe attempts",
                case.id
            );
            assert_eq!(
                actual.spec.probe.process_only, expected.probe.process_only,
                "{}: probe process_only",
                case.id
            );
        }
    }
}
