// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test dto_golden`: the p2 wire DTOs must expose exactly the Python field
//! sets, and every required/optional boundary must behave like pydantic.
//!
//! Golden data is generated from the frozen Python reference on the linux-gate
//! venv and registered by `fixtures/manifests/p2.json` (A12):
//! `fixtures/p2/golden.json`.

use motor_types::{
    DerenderedStreamChunk, DeviceInfo, Endpoint, ErrorResponse, FtCapabilitySnapshot, Instance,
    NodeManagerInfo, ParallelConfig, RequestInfo, RequestResponse, SchedulingConstraint,
    TokenizedRequest, Workload,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;

fn golden() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p2/golden.json");
    let raw = std::fs::read_to_string(path).expect("read p2 golden.json");
    serde_json::from_str(&raw).expect("parse p2 golden.json")
}

fn strings(value: &Value, key: &str) -> Vec<String> {
    value[key]
        .as_array()
        .unwrap_or_else(|| panic!("{key} must be an array"))
        .iter()
        .map(|item| item.as_str().expect("string item").to_string())
        .collect()
}

fn string_array(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("expected an array, got {value}"))
        .iter()
        .map(|item| item.as_str().expect("string item").to_string())
        .collect()
}

fn check_model<T>(golden: &Value, name: &str, sample: Value)
where
    T: Serialize + DeserializeOwned,
{
    let typed: T = serde_json::from_value(sample.clone())
        .unwrap_or_else(|err| panic!("{name}: canonical sample must deserialize: {err}"));
    let encoded = serde_json::to_value(&typed).expect("serialize");
    let actual: BTreeSet<String> = encoded
        .as_object()
        .unwrap_or_else(|| panic!("{name} must serialize as an object"))
        .keys()
        .cloned()
        .collect();
    let expected: BTreeSet<String> = strings(&golden["wire_fields"], name).into_iter().collect();
    assert_eq!(
        actual, expected,
        "{name}: wire field set differs from Python"
    );

    if let Some(expected_json) = golden["json_samples"].get(name).and_then(Value::as_str) {
        let actual_json = serde_json::to_string(&typed).expect("serialize to compact JSON");
        assert_eq!(
            actual_json, expected_json,
            "{name}: compact JSON bytes differ from Python model_dump_json"
        );
    }

    let required: BTreeSet<String> = strings(&golden["required_fields"], name)
        .into_iter()
        .collect();
    for field in &required {
        let mut mutated = sample.clone();
        mutated
            .as_object_mut()
            .expect("object sample")
            .remove(field);
        assert!(
            serde_json::from_value::<T>(mutated).is_err(),
            "{name}: required field {field} was accepted as missing"
        );
    }
    for field in expected.difference(&required) {
        let mut mutated = sample.clone();
        mutated
            .as_object_mut()
            .expect("object sample")
            .remove(field);
        assert!(
            serde_json::from_value::<T>(mutated).is_ok(),
            "{name}: optional field {field} must be omittable"
        );
    }
}

#[test]
fn dto_field_sets_match_python_reference() {
    let golden = golden();
    check_model::<Workload>(&golden, "Workload", json!({}));
    check_model::<DeviceInfo>(
        &golden,
        "DeviceInfo",
        json!({"device_ip": null, "device_id": "dev", "rank_id": "0", "super_device_id": null}),
    );
    check_model::<Endpoint>(
        &golden,
        "Endpoint",
        json!({
            "id": 1,
            "ip": "127.0.0.1",
            "business_port": "8000",
            "bootstrap_port": null,
            "kv_events_port": null,
            "kv_replay_port": null,
            "status": "initial",
            "device_infos": [],
            "hb_timestamp": 0.0,
            "workload": {"active_tokens": 0.0},
            "headless": false,
            "engine_rank": null
        }),
    );
    check_model::<NodeManagerInfo>(
        &golden,
        "NodeManagerInfo",
        json!({"pod_ip": "10.0.0.1", "port": "8080", "device_num": 0}),
    );
    check_model::<FtCapabilitySnapshot>(
        &golden,
        "FtCapabilitySnapshot",
        json!({
            "enabled": false,
            "scale_down_supported": false,
            "external_lb": false,
            "auto_recovery": false,
            "fused_mc2_enabled": false,
            "eplb_enabled": false,
            "num_redundant_experts": 0
        }),
    );
    check_model::<ParallelConfig>(
        &golden,
        "ParallelConfig",
        json!({
            "dp_size": 1,
            "pcp_size": 1,
            "tp_size": 1,
            "ep_size": 1,
            "pp_size": 1,
            "world_size": 1,
            "local_world_size": 1,
            "dp_master_port": 29500
        }),
    );
    check_model::<Instance>(
        &golden,
        "Instance",
        json!({
            "job_name": "job",
            "model_name": "model",
            "engine_type": null,
            "dispatch_capabilities": [],
            "ft_capability": {
                "enabled": false,
                "scale_down_supported": false,
                "external_lb": false,
                "auto_recovery": false,
                "fused_mc2_enabled": false,
                "eplb_enabled": false,
                "num_redundant_experts": 0
            },
            "id": 1,
            "role": "prefill",
            "status": "initial",
            "parallel_config": null,
            "enable_multi_endpoints": true,
            "node_managers": [],
            "endpoints": {},
            "gathered_workload": {"active_tokens": 0.0}
        }),
    );
    check_model::<RequestResponse>(
        &golden,
        "RequestResponse",
        json!({"request_id": "r", "status": "ok", "message": null, "data": null}),
    );
    check_model::<ErrorResponse>(
        &golden,
        "ErrorResponse",
        json!({"message": "m", "type": "t", "code": 1}),
    );
    check_model::<TokenizedRequest>(
        &golden,
        "TokenizedRequest",
        json!({
            "prompt_token_ids": [1],
            "engine_prompt_token_ids": null,
            "tokenizer_source": "render",
            "metadata": {}
        }),
    );
    check_model::<DerenderedStreamChunk>(
        &golden,
        "DerenderedStreamChunk",
        json!({"chunk": {"choices": []}, "stream_state": {}}),
    );
    check_model::<SchedulingConstraint>(
        &golden,
        "SchedulingConstraint",
        json!({"pinned_instances": {}, "reason": "internal"}),
    );
    check_model::<RequestInfo>(
        &golden,
        "RequestInfo",
        json!({
            "req_id": "r",
            "req_data": {},
            "req_len": 0,
            "token_ids": null,
            "api": "/v1/chat/completions",
            "entry_api": "",
            "recompute_engine_mode": null,
            "client_expects_token_ids": false,
            "client_expects_chat_shape": false,
            "state": "Arrive",
            "status": {},
            "trace_obj": {},
            "prompt_tokens_details": {},
            "prompt_token_ids": [],
            "cached_token_ids": [],
            "scheduling_constraint": null,
            "agent_hint_info": {}
        }),
    );
}

#[test]
fn enum_values_match_python_reference() {
    use motor_types::{
        EndpointStatus, InsConditionEvent, InsStatus, PDRole, ReqState, RequestType,
    };
    let golden = golden();
    let enums = &golden["enums"];

    let ins_status = string_array(&enums["InsStatus"]);
    let ours = [
        InsStatus::Initial,
        InsStatus::Inactive,
        InsStatus::Active,
        InsStatus::Paused,
        InsStatus::Deleted,
    ]
    .iter()
    .map(|value| value.as_str().to_string())
    .collect::<Vec<_>>();
    assert_eq!(ours, ins_status);

    let roles = string_array(&enums["PDRole"]);
    let ours = [
        PDRole::Encode,
        PDRole::Prefill,
        PDRole::Decode,
        PDRole::Union,
    ]
    .iter()
    .map(|value| value.as_str().to_string())
    .collect::<Vec<_>>();
    assert_eq!(ours, roles);
    assert_eq!(enums["PDRole_both"].as_str(), Some("union"));

    let events = string_array(&enums["InsConditionEvent"]);
    let ours = [
        InsConditionEvent::InstanceInit,
        InsConditionEvent::InstanceHeartbeatTimeout,
        InsConditionEvent::InstanceNormal,
        InsConditionEvent::InstanceAbnormal,
        InsConditionEvent::InstancePaused,
        InsConditionEvent::InstanceResumed,
    ]
    .iter()
    .map(|value| value.as_str().to_string())
    .collect::<Vec<_>>();
    assert_eq!(ours, events);

    let endpoint_status = string_array(&enums["EndpointStatus"]);
    let ours = [
        EndpointStatus::Initial,
        EndpointStatus::Normal,
        EndpointStatus::Abnormal,
        EndpointStatus::Paused,
        EndpointStatus::Wait2start,
    ]
    .iter()
    .map(|value| value.as_str().to_string())
    .collect::<Vec<_>>();
    assert_eq!(ours, endpoint_status);

    let request_types = enums["RequestType"].as_object().expect("RequestType");
    for (name, value) in request_types {
        let expected = match name.as_str() {
            "OPENAI" => RequestType::Openai,
            "ANTHROPIC" => RequestType::Anthropic,
            "TRITON" => RequestType::Triton,
            "TGI" => RequestType::Tgi,
            "VLLM" => RequestType::Vllm,
            "MINDIE" => RequestType::Mindie,
            other => panic!("unexpected RequestType {other}"),
        };
        assert_eq!(expected.as_str(), value.as_str().expect("value"));
    }

    let req_states = enums["ReqState"].as_object().expect("ReqState");
    for (name, value) in req_states {
        let expected = match name.as_str() {
            "ARRIVE" => ReqState::Arrive,
            "E_SCHEDULING" => ReqState::EScheduling,
            "E_ALLOCATED" => ReqState::EAllocated,
            "P_SCHEDULING" => ReqState::PScheduling,
            "P_ALLOCATED" => ReqState::PAllocated,
            "PREFILL_END" => ReqState::PrefillEnd,
            "FIRST_TOKEN_FINISH" => ReqState::FirstTokenFinish,
            "D_SCHEDULING" => ReqState::DScheduling,
            "D_ALLOCATED" => ReqState::DAllocated,
            "DECODE_END" => ReqState::DecodeEnd,
            "INVALID" => ReqState::Invalid,
            "TIMEOUT" => ReqState::Timeout,
            "EXCEPTION" => ReqState::Exception,
            "RECOMPUTE" => ReqState::Recompute,
            other => panic!("unexpected ReqState {other}"),
        };
        assert_eq!(expected.as_str(), value.as_str().expect("value"));
    }
}

#[test]
fn dispatch_profiles_match_python_reference() {
    use motor_types::classify_vllm_dispatch_profile;
    let golden = golden();
    let dispatch = &golden["dispatch"];

    let cases: [(&str, Value, Option<&str>); 6] = [
        (
            "explicit_handoff",
            json!({}),
            Some("prefill_handoff_decode"),
        ),
        (
            "explicit_trigger",
            json!({}),
            Some("concurrent_engine_sync"),
        ),
        (
            "connector_handoff",
            json!({"kv_transfer_config": {"kv_connector": "MooncakeConnectorV1"}}),
            None,
        ),
        (
            "connector_trigger",
            json!({"kv_transfer_config": {"kv_connector": "mooncakelayerwiseconnector"}}),
            None,
        ),
        (
            "multi_handoff",
            json!({"kv_transfer_config": {
                "kv_connector": "MultiConnector",
                "kv_connector_extra_config": {
                    "connectors": [{"kv_connector": "NixlConnector"}, {"kv_connector": "x"}]
                }
            }}),
            None,
        ),
        (
            "unknown",
            json!({"kv_transfer_config": {"kv_connector": "other"}}),
            None,
        ),
    ];
    for (name, config, explicit) in cases {
        let expected = dispatch[name].as_str().expect("expected profile");
        let actual = classify_vllm_dispatch_profile(&config, explicit)
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        assert_eq!(actual.as_str(), expected, "{name}");
    }
    assert_eq!(dispatch["explicit_bogus"].as_str(), Some("ValueError"));
    assert!(classify_vllm_dispatch_profile(&json!({}), Some("bogus")).is_err());
}

#[test]
fn observer_event_values_are_frozen() {
    use motor_types::ObserverEvent;
    let golden = golden();
    let events = golden["enums"]["ObserverEvent"]
        .as_object()
        .expect("ObserverEvent");
    for (name, value) in events {
        let expected = match name.as_str() {
            "INSTANCE_INITIAL" => ObserverEvent::InstanceInitial,
            "INSTANCE_READY" => ObserverEvent::InstanceReady,
            "INSTANCE_SEPARATED" => ObserverEvent::InstanceSeparated,
            "INSTANCE_REMOVED" => ObserverEvent::InstanceRemoved,
            "INSTANCE_PAUSED" => ObserverEvent::InstancePaused,
            "INSTANCE_RESUMED" => ObserverEvent::InstanceResumed,
            other => panic!("unexpected ObserverEvent {other}"),
        };
        assert_eq!(u64::from(expected.as_u8()), value.as_u64().expect("value"));
    }
}
