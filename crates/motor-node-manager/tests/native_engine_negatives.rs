// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 native engine negative contracts: unsupported engines/roles, invalid
//! dispatch profiles, standalone UCM, endpoint validation and the reference
//! graph-reuse overrides.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use motor_config::node_manager::VLLMStartupAccelerationConfig;
use motor_node_manager::native_engine::backends::vllm::python_int;
use motor_node_manager::native_engine::{
    build_vllm_graph_reuse_engine_overrides, get_backend, LaunchContext, OrderedJson,
};
use motor_types::PDRole;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_config(contents: &str) -> PathBuf {
    let index = COUNTER.fetch_add(1, Ordering::SeqCst);
    let directory =
        std::env::temp_dir().join(format!("motor-p6-neg-{}-{index}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("temp config dir");
    let path = directory.join("user_config.json");
    std::fs::write(&path, contents).expect("temp config");
    path
}

fn context(role: PDRole, config_path: &str) -> LaunchContext {
    LaunchContext {
        role,
        instance_id: 0,
        dp_rank: 0,
        node_rank: 0,
        host: "10.0.0.1".to_string(),
        business_port: 8000,
        config_path: config_path.to_string(),
        master_dp_ip: Some("10.0.0.1".to_string()),
        kv_port: None,
        lookup_rpc_port: None,
        dp_rpc_port: None,
        d2d_peer_ips: Vec::new(),
        environment: BTreeMap::new(),
        headless: false,
        snapshot_metadata: None,
        engine_config_overrides: OrderedJson::empty_object(),
    }
}

fn pd_config(connector: &str, dispatch_profile: Option<&str>) -> String {
    let profile = dispatch_profile
        .map(|value| {
            format!(
                "
    \"dispatch_profile\": \"{value}\","
            )
        })
        .unwrap_or_default();
    format!(
        r#"{{
  "motor_engine_prefill_config": {{
    "engine_type": "vllm",{profile}
    "engine_config": {{
      "model": "/mnt/model",
      "served_model_name": "model",
      "data_parallel_size": 1,
      "tensor_parallel_size": 1,
      "pipeline_parallel_size": 1,
      "kv_transfer_config": {{"kv_connector": "{connector}"}}
    }}
  }},
  "motor_engine_decode_config": {{
    "engine_type": "vllm",{profile}
    "engine_config": {{
      "model": "/mnt/model",
      "served_model_name": "model",
      "kv_transfer_config": {{"kv_connector": "{connector}"}}
    }}
  }}
}}"#
    )
}

#[test]
fn unsupported_engine_types_are_rejected() {
    let Err(error) = get_backend(Some("bogus")) else {
        panic!("bogus engine must be rejected");
    };
    assert_eq!(error.to_string(), "Unsupported engine type: bogus");
    let Err(error) = get_backend(None) else {
        panic!("missing engine must be rejected");
    };
    assert_eq!(error.to_string(), "Unsupported engine type: ");
}

#[test]
fn sglang_rejects_the_encode_role() {
    let backend = get_backend(Some("sglang")).expect("sglang backend");
    let error = backend
        .prepare(&context(PDRole::Encode, "/nonexistent.json"))
        .expect_err("encode role");
    assert_eq!(error.to_string(), "SGLang encode role is not supported");
}

#[test]
fn vllm_pd_rejects_an_unknown_dispatch_profile() {
    let path = temp_config(&pd_config("BogusConnector", None));
    let backend = get_backend(Some("vllm")).expect("vllm backend");
    let error = backend
        .prepare(&context(PDRole::Prefill, path.to_str().expect("temp path")))
        .expect_err("unknown dispatch profile");
    assert!(
        error
            .to_string()
            .contains("only supports handoff or trigger connectors"),
        "{error}"
    );
    assert!(error
        .to_string()
        .contains("resolved dispatch profile is unknown"));
}

#[test]
fn vllm_pd_rejects_a_standalone_ucm_connector() {
    let path = temp_config(&pd_config("UCMConnector", Some("handoff")));
    let backend = get_backend(Some("vllm")).expect("vllm backend");
    let error = backend
        .prepare(&context(PDRole::Decode, path.to_str().expect("temp path")))
        .expect_err("standalone UCM");
    assert!(
        error
            .to_string()
            .contains("standalone UCMConnector is only supported"),
        "{error}"
    );
}

#[test]
fn endpoint_validation_rejects_bad_ports_and_multicast_hosts() {
    let backend = get_backend(Some("vllm")).expect("vllm backend");
    let mut bad_port = context(PDRole::Union, "/nonexistent.json");
    bad_port.business_port = 80;
    let error = backend.prepare(&bad_port).expect_err("port");
    assert_eq!(error.to_string(), "80 port must be between 1024 and 65535");

    let mut multicast = context(PDRole::Union, "/nonexistent.json");
    multicast.host = "239.1.1.1".to_string();
    let error = backend.prepare(&multicast).expect_err("multicast");
    assert_eq!(error.to_string(), "239.1.1.1 is multicast ip");
}

#[test]
fn graph_reuse_overrides_match_the_reference() {
    let config = VLLMStartupAccelerationConfig {
        enable_startup_plan: false,
        enable_graph_reuse: true,
        cache_root: String::new(),
    };
    assert_eq!(
        build_vllm_graph_reuse_engine_overrides(&config, PDRole::Decode).dumps(),
        r#"{"enforce_eager": false, "compilation_config": {"cudagraph_mode": "FULL_DECODE_ONLY"}, "additional_config": {"ascend_compilation_config": {"enable_npugraph_ex": true}}}"#
    );
    assert_eq!(
        build_vllm_graph_reuse_engine_overrides(&config, PDRole::Prefill).dumps(),
        r#"{"enforce_eager": false, "compilation_config": {"cudagraph_mode": "FULL"}, "additional_config": {"ascend_compilation_config": {"enable_npugraph_ex": true}}}"#
    );
    let disabled = VLLMStartupAccelerationConfig::default();
    assert_eq!(
        build_vllm_graph_reuse_engine_overrides(&disabled, PDRole::Decode).dumps(),
        "{}"
    );
}

#[test]
fn python_int_matches_python_scalar_conversion() {
    let parse = |text: &str| serde_json::from_str::<OrderedJson>(text).expect("json");
    assert_eq!(python_int(&parse("true")).expect("bool"), 1);
    assert_eq!(python_int(&parse("12")).expect("int"), 12);
    assert_eq!(python_int(&parse("2.9")).expect("float"), 2);
    assert_eq!(python_int(&parse(r#"" 42 ""#)).expect("string"), 42);
    assert!(python_int(&parse(r#""x""#)).is_err());
    assert!(python_int(&parse("null")).is_err());
}

#[test]
fn snapshot_metadata_selects_the_snapshot_health_probe() {
    use motor_node_manager::native_engine::backends::base;
    use motor_node_manager::native_engine::EndpointConfig;

    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("crates/<crate>")
        .to_path_buf();
    let config_path = root
        .join("fixtures/config/vllm__pd_hybrid__user_config.json")
        .to_string_lossy()
        .into_owned();
    let snapshot = root
        .join("fixtures/p6/messages.json")
        .to_string_lossy()
        .into_owned();
    let mut launch_context = context(PDRole::Union, &config_path);
    launch_context.snapshot_metadata = Some(snapshot);
    let mut endpoint_config = EndpointConfig::from_context(&launch_context, "vllm");
    let deploy_config = endpoint_config.load_deploy_config().expect("deploy");

    let probe = base::probe_spec(&endpoint_config, &deploy_config, false);
    assert_eq!(probe.path, "/snapshot/health");
    assert!(!probe.process_only);
    assert_eq!(probe.timeout_seconds, 5);
    assert_eq!(probe.startup_timeout_seconds, 1800);
    assert_eq!(probe.max_attempts, 3);

    let headless = base::probe_spec(&endpoint_config, &deploy_config, true);
    assert_eq!(headless.path, "/snapshot/health");
    assert!(headless.process_only);

    let plain_context = context(PDRole::Union, &config_path);
    let mut plain_config = EndpointConfig::from_context(&plain_context, "vllm");
    let plain_deploy = plain_config.load_deploy_config().expect("deploy");
    assert_eq!(
        base::probe_spec(&plain_config, &plain_deploy, false).path,
        "/health"
    );
}
