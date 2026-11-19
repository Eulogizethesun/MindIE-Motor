// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2: scheduler client adapter (`scheduler_client` target).
//!
//! Covers the instance cache patched from GET/PUB deltas, the notification
//! parser, request-id/request builders and the DEALER outcome mapping. The
//! cache and delta semantics come from the frozen Python reference
//! (`scheduler_client.py`); no scheduling policy is exercised here (p13).

use std::collections::BTreeMap;
use std::time::Duration;

use motor_protocol::{encode_msgvalue, MsgValue};
use motor_scheduler::runtime::scheduler_client::{
    apply_instance_delta, build_agent_status_notify, build_circuit_breaker_report,
    build_get_available_instances, build_get_instance_status, parse_instance_delta,
    parse_notification, role_of, DeltaEvent, RequestIdGenerator, SchedulerClientConfig,
    SchedulerInstanceCache, SchedulerNotification, SchedulerRequestFailureReason,
};
use motor_scheduler::runtime::wire;
use motor_scheduler::runtime::zmq_protocol::{
    SchedulerRequestType, AGENT_STATUS_TOPIC, CIRCUIT_BREAKER_TOPIC, INSTANCE_CHANGE_TOPIC,
};
use motor_types::{Endpoint, EndpointStatus, InsStatus, Instance, PDRole, Workload};

fn endpoint(id: i64, ip: &str, business_port: &str, status: EndpointStatus) -> Endpoint {
    Endpoint {
        id,
        ip: ip.to_string(),
        business_port: business_port.to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status,
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

fn instance(id: i64, role: &str, endpoints: Vec<Endpoint>) -> Instance {
    let mut pods: BTreeMap<String, BTreeMap<i64, Endpoint>> = BTreeMap::new();
    for ep in endpoints {
        pods.entry(ep.ip.clone()).or_default().insert(ep.id, ep);
    }
    Instance {
        job_name: format!("job-{id}"),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id,
        role: role.to_string(),
        status: InsStatus::Active,
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: pods,
        gathered_workload: Workload::default(),
    }
}

fn instance_value(instance: &Instance) -> MsgValue {
    wire::json_to_msgvalue(&serde_json::to_value(instance).expect("serialize instance"))
}

#[test]
fn instance_cache_replace_all_sorts_and_separates_roles() {
    let mut cache = SchedulerInstanceCache::new();
    cache.replace_all(
        PDRole::Prefill,
        vec![
            instance(2, "prefill", vec![]),
            instance(1, "prefill", vec![]),
        ],
    );
    cache.replace_all(PDRole::Decode, vec![instance(3, "decode", vec![])]);
    assert_eq!(
        cache
            .get_instances(PDRole::Prefill)
            .iter()
            .map(|inst| inst.id)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(cache.get_instances(PDRole::Decode).len(), 1);
    assert!(cache.get_instances(PDRole::Encode).is_empty());
    assert_eq!(cache.get_instance(PDRole::Decode, 3).unwrap().id, 3);
    assert!(cache.get_instance(PDRole::Decode, 1).is_none());
}

#[test]
fn instance_cache_apply_add_upserts_and_moves_between_roles() {
    let mut cache = SchedulerInstanceCache::new();
    cache.replace_all(PDRole::Prefill, vec![instance(1, "prefill", vec![])]);
    assert!(cache.apply_add(&[instance(1, "decode", vec![])]));
    assert!(cache.get_instances(PDRole::Prefill).is_empty());
    assert_eq!(cache.get_instances(PDRole::Decode).len(), 1);
    // An unknown role rejects the whole delta without mutating the cache.
    assert!(!cache.apply_add(&[instance(2, "bogus", vec![])]));
    assert_eq!(cache.get_instances(PDRole::Decode).len(), 1);
}

#[test]
fn instance_cache_apply_remove_ignores_stale_role() {
    let mut cache = SchedulerInstanceCache::new();
    cache.replace_all(PDRole::Union, vec![instance(4, "union", vec![])]);
    // The delta claims a different role; DEL still removes it everywhere.
    cache.apply_remove(&[instance(4, "prefill", vec![])]);
    assert!(cache.get_instances(PDRole::Union).is_empty());
}

#[test]
fn instance_cache_patch_workload_adjusts_gathered_total() {
    let mut cache = SchedulerInstanceCache::new();
    cache.replace_all(
        PDRole::Prefill,
        vec![instance(
            1,
            "prefill",
            vec![endpoint(10, "10.0.0.1", "8000", EndpointStatus::Normal)],
        )],
    );
    assert!(cache.patch_workload_from_shm(1, 10, PDRole::Prefill, 7.5));
    let cached = cache.get_instance(PDRole::Prefill, 1).unwrap();
    let endpoint = cached.endpoints.get("10.0.0.1").unwrap().get(&10).unwrap();
    assert!((endpoint.workload.active_tokens - 7.5).abs() < f64::EPSILON);
    assert!((cached.gathered_workload.active_tokens - 7.5).abs() < f64::EPSILON);
    // Replacing the patch applies a delta, not a double count.
    assert!(cache.patch_workload_from_shm(1, 10, PDRole::Prefill, 2.0));
    assert!(
        (cache
            .get_instance(PDRole::Prefill, 1)
            .unwrap()
            .gathered_workload
            .active_tokens
            - 2.0)
            .abs()
            < f64::EPSILON
    );
    // Missing instance or endpoint is skipped.
    assert!(!cache.patch_workload_from_shm(9, 10, PDRole::Prefill, 1.0));
    assert!(!cache.patch_workload_from_shm(1, 99, PDRole::Prefill, 1.0));
}

#[test]
fn active_endpoints_keep_only_normal_status() {
    let mut cache = SchedulerInstanceCache::new();
    cache.replace_all(
        PDRole::Prefill,
        vec![instance(
            1,
            "prefill",
            vec![
                endpoint(10, "10.0.0.1", "8000", EndpointStatus::Normal),
                endpoint(11, "10.0.0.1", "8001", EndpointStatus::Abnormal),
            ],
        )],
    );
    assert_eq!(
        cache.active_endpoints(),
        vec![("10.0.0.1".to_string(), "8000".to_string())]
    );
}

#[test]
fn role_aliases_match_the_frozen_enum() {
    assert_eq!(role_of("both"), Some(PDRole::Union));
    assert_eq!(role_of("hybrid"), Some(PDRole::Union));
    assert_eq!(role_of("decode"), Some(PDRole::Decode));
    assert_eq!(role_of("unknown"), None);
}

#[test]
fn request_id_generator_is_monotonic() {
    let mut generator = RequestIdGenerator::new("abc");
    assert_eq!(generator.next_id(), "abc-1");
    assert_eq!(generator.next_id(), "abc-2");
}

#[test]
fn request_builders_freeze_the_wire_shape() {
    let available = build_get_available_instances("r1".to_string(), Some(PDRole::Prefill));
    assert_eq!(
        available.request_type,
        SchedulerRequestType::GetAvailableInstances.as_str()
    );
    assert_eq!(
        wire::map_get(&available.data, "role").and_then(wire::as_str),
        Some("prefill")
    );
    let all = build_get_available_instances("r2".to_string(), None);
    assert_eq!(
        wire::map_get(&all.data, "role"),
        Some(&MsgValue::Nil),
        "a full pull sends an explicit nil role"
    );
    let status = build_get_instance_status("r3".to_string());
    assert_eq!(
        status.request_type,
        SchedulerRequestType::GetInstanceStatus.as_str()
    );
    assert!(status
        .data
        .as_map()
        .is_some_and(|entries| entries.is_empty()));
    let report = build_circuit_breaker_report("r4".to_string(), 7, "failure");
    assert_eq!(
        wire::map_get(&report.data, "instance_id").and_then(wire::msg_int),
        Some(7)
    );
    assert_eq!(
        wire::map_get(&report.data, "event").and_then(wire::as_str),
        Some("failure")
    );
    let notify = build_agent_status_notify("r5".to_string(), "sess", "finalize", Some(3));
    assert_eq!(
        wire::map_get(&notify.data, "epoch").and_then(wire::msg_int),
        Some(3)
    );
    let no_epoch = build_agent_status_notify("r6".to_string(), "sess", "finalize", None);
    assert!(wire::map_get(&no_epoch.data, "epoch").is_none());
}

#[test]
fn config_resolves_role_specific_scheduler_types() {
    let mut config = SchedulerClientConfig::default();
    assert_eq!(config.scheduler_type_for_role(None), "round_robin");
    config.scheduler_type = Some("load_balance".to_string());
    assert_eq!(
        config.scheduler_type_for_role(Some(PDRole::Prefill)),
        "load_balance"
    );
    config.prefill_scheduler_type = Some("dynamic_bucket".to_string());
    config.decode_scheduler_type = Some("kv_cache_affinity".to_string());
    assert_eq!(
        config.scheduler_type_for_role(Some(PDRole::Prefill)),
        "dynamic_bucket"
    );
    assert_eq!(
        config.scheduler_type_for_role(Some(PDRole::Decode)),
        "kv_cache_affinity"
    );
    config.client_index = -4;
    config.client_count = 0;
    assert_eq!(config.clamped_client_index(), 0);
    assert_eq!(config.clamped_client_count(), 1);
}

#[test]
fn notification_parses_instance_change_and_delta() {
    let inst = instance(1, "decode", vec![]);
    let payload = MsgValue::Map(vec![
        ("event".to_string(), MsgValue::Str("add".to_string())),
        (
            "instances".to_string(),
            MsgValue::Array(vec![instance_value(&inst)]),
        ),
    ]);
    let frames = vec![b"7".to_vec(), encode_msgvalue(&payload)];
    let parsed = parse_notification(INSTANCE_CHANGE_TOPIC, &frames);
    let SchedulerNotification::InstanceChange { version, delta } = parsed else {
        panic!("expected instance change, got {parsed:?}");
    };
    assert_eq!(version, Some(7));
    assert_eq!(delta, Some(payload));
    // A non-numeric version frame is None, not an error.
    let parsed = parse_notification(INSTANCE_CHANGE_TOPIC, &[b"x".to_vec()]);
    assert_eq!(
        parsed,
        SchedulerNotification::InstanceChange {
            version: None,
            delta: None
        }
    );
}

#[test]
fn notification_parses_circuit_breaker_and_agent_status() {
    let cb = MsgValue::Map(vec![
        ("instance_id".to_string(), MsgValue::Int(9)),
        ("state".to_string(), MsgValue::Str("open".to_string())),
    ]);
    assert_eq!(
        parse_notification(CIRCUIT_BREAKER_TOPIC, &[encode_msgvalue(&cb)]),
        SchedulerNotification::CircuitBreaker {
            instance_id: 9,
            state: "open".to_string()
        }
    );
    let agent = MsgValue::Map(vec![
        ("session_id".to_string(), MsgValue::Str("s".to_string())),
        ("state".to_string(), MsgValue::Str("finalize".to_string())),
        ("epoch".to_string(), MsgValue::Int(4)),
    ]);
    assert_eq!(
        parse_notification(AGENT_STATUS_TOPIC, &[encode_msgvalue(&agent)]),
        SchedulerNotification::AgentStatus {
            session_id: "s".to_string(),
            state: "finalize".to_string(),
            epoch: Some(4)
        }
    );
    // Booleans are not epochs (`isinstance(epoch, int) and not bool`).
    let bool_epoch = MsgValue::Map(vec![
        ("session_id".to_string(), MsgValue::Str("s".to_string())),
        ("state".to_string(), MsgValue::Str("finalize".to_string())),
        ("epoch".to_string(), MsgValue::Bool(true)),
    ]);
    assert_eq!(
        parse_notification(AGENT_STATUS_TOPIC, &[encode_msgvalue(&bool_epoch)]),
        SchedulerNotification::AgentStatus {
            session_id: "s".to_string(),
            state: "finalize".to_string(),
            epoch: None
        }
    );
    assert_eq!(
        parse_notification(b"unknown", &[]),
        SchedulerNotification::Ignored
    );
}

#[test]
fn instance_delta_requires_a_contiguous_version() {
    let inst = instance(5, "union", vec![]);
    let delta = MsgValue::Map(vec![
        ("event".to_string(), MsgValue::Str("add".to_string())),
        (
            "instances".to_string(),
            MsgValue::Array(vec![instance_value(&inst)]),
        ),
    ]);
    let (event, parsed) = parse_instance_delta(&delta).expect("parse delta");
    assert_eq!(event, DeltaEvent::Add);
    assert_eq!(parsed.len(), 1);
    let mut cache = SchedulerInstanceCache::new();
    // No previous version: cannot apply incrementally.
    assert_eq!(
        apply_instance_delta(&mut cache, None, Some(1), &delta),
        None
    );
    // Gap: the notification must fall back to a full pull.
    assert_eq!(
        apply_instance_delta(&mut cache, Some(2), Some(4), &delta),
        None
    );
    assert!(cache.all_instances().is_empty());
    assert_eq!(
        apply_instance_delta(&mut cache, Some(3), Some(4), &delta),
        Some(4)
    );
    assert_eq!(cache.get_instances(PDRole::Union).len(), 1);
    // Empty instance lists are rejected.
    let empty = MsgValue::Map(vec![
        ("event".to_string(), MsgValue::Str("del".to_string())),
        ("instances".to_string(), MsgValue::Array(vec![])),
    ]);
    assert!(parse_instance_delta(&empty).is_none());
    let wrong_event = MsgValue::Map(vec![
        ("event".to_string(), MsgValue::Str("set".to_string())),
        (
            "instances".to_string(),
            MsgValue::Array(vec![instance_value(&inst)]),
        ),
    ]);
    assert!(parse_instance_delta(&wrong_event).is_none());
}

#[cfg(feature = "runtime")]
#[test]
fn transport_maps_timeout_and_disconnect() {
    use motor_scheduler::runtime::scheduler_client::SchedulerTransport;

    let mut transport =
        SchedulerTransport::connect("tcp://127.0.0.1:1", Duration::from_millis(150))
            .expect("connect dealer");
    assert!(transport.is_connected());
    let request = build_get_instance_status("timeout".to_string());
    let result = transport.send_request_result(&request);
    assert_eq!(
        result.failure_reason,
        Some(SchedulerRequestFailureReason::Timeout),
        "no listener must time out, got {result:?}"
    );
    assert!(transport.send_request(&request).is_none());

    transport.disconnect();
    assert!(!transport.is_connected());
    let result = transport.send_request_result(&request);
    assert_eq!(
        result.failure_reason,
        Some(SchedulerRequestFailureReason::Disconnected)
    );
}
