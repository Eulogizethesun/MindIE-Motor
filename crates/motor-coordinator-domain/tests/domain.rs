// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test domain`: p11 batch 1 contract.
//!
//! Expectations are ported from the frozen Python suite
//! (`tests/coordinator/domain/`, `tests/coordinator/core/test_coordinator_instance_manager.py`)
//! at tag `python-reference`; no expectation is derived from the Rust code.

// One-instance fixtures read better as `&[item.clone()]` than `from_ref`.
#![allow(clippy::cloned_ref_to_slice_refs)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use motor_config::coordinator::CircuitConfig;
use motor_coordinator_domain::cache_declaration::{
    cache_lifecycle_settings, cache_lifecycle_sweep_interval_s, is_truthy_flag, positive_int_or,
    CacheDeclaration, CacheDeclarationTable, DECL_TYPE_EPHEMERAL, TTL_MAX_S, TTL_MIN_S,
};
use motor_coordinator_domain::circuit_breaker::{BreakerState, CircuitBreakerManager};
use motor_coordinator_domain::instance_manager::{
    InstanceManager, KvInstanceRegistrar, RefreshError, RefreshEvent, UpdateInstanceMode, TYPE_MGMT,
};
use motor_coordinator_domain::instance_status::build_instance_status_response;
use motor_coordinator_domain::probe::{
    DaemonLivenessProvider, LivenessProbe, LivenessResult, ReadinessProbe, ReadinessResult,
    RoleHeartbeatResult,
};
use motor_coordinator_domain::scheduling::{
    decode_colocation_candidate_ids, has_decode_colocation_candidate,
    is_decode_colocation_instance, readiness_from_instances, DecodeColocationSource,
    InstanceReadiness,
};
use motor_coordinator_domain::scheduling_pin::{
    all_endpoints, resolve_pinned_instance, select_endpoint_for_instance,
};
use motor_types::{Endpoint, InsStatus, Instance, PDRole, Workload};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn endpoint(id: i64, ip: &str, business_port: &str) -> Endpoint {
    Endpoint {
        id,
        ip: ip.to_string(),
        business_port: business_port.to_string(),
        bootstrap_port: None,
        kv_events_port: None,
        kv_replay_port: None,
        status: Default::default(),
        device_infos: Vec::new(),
        hb_timestamp: 0.0,
        workload: Workload::default(),
        headless: false,
        engine_rank: None,
    }
}

fn instance(id: i64, role: &str, job_name: &str) -> Instance {
    Instance {
        job_name: job_name.to_string(),
        model_name: "test-model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id,
        role: role.to_string(),
        status: InsStatus::Initial,
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: BTreeMap::new(),
        gathered_workload: Workload::default(),
    }
}

fn instance_with_endpoints(
    id: i64,
    role: &str,
    job_name: &str,
    endpoints: BTreeMap<String, BTreeMap<i64, Endpoint>>,
) -> Instance {
    let mut instance = instance(id, role, job_name);
    instance.endpoints = endpoints;
    instance
}

fn one_endpoint(pod_ip: &str, endpoint: Endpoint) -> BTreeMap<String, BTreeMap<i64, Endpoint>> {
    let mut pod = BTreeMap::new();
    pod.insert(endpoint.id, endpoint);
    let mut pods = BTreeMap::new();
    pods.insert(pod_ip.to_string(), pod);
    pods
}

fn add(manager: &mut InstanceManager, instances: &[Instance]) {
    manager
        .refresh_instances(RefreshEvent::Add, instances)
        .expect("ADD must succeed");
}

#[derive(Default)]
struct Recorded {
    registered: Vec<Vec<i64>>,
    unregistered: Vec<Vec<i64>>,
}

struct RecordingRegistrar(Arc<Mutex<Recorded>>);

impl KvInstanceRegistrar for RecordingRegistrar {
    fn register(&mut self, instances: &[Instance]) {
        self.0
            .lock()
            .expect("recorded registrar lock")
            .registered
            .push(instances.iter().map(|instance| instance.id).collect());
    }

    fn unregister(&mut self, instances: &[Instance]) {
        self.0
            .lock()
            .expect("recorded registrar lock")
            .unregistered
            .push(instances.iter().map(|instance| instance.id).collect());
    }
}

struct FixedDaemon(RoleHeartbeatResult);

impl DaemonLivenessProvider for FixedDaemon {
    fn read_role_and_heartbeat(&self) -> RoleHeartbeatResult {
        self.0
    }
}

// ---------------------------------------------------------------------------
// scheduling: readiness matrix
// ---------------------------------------------------------------------------

#[test]
fn readiness_matrix_matches_python_inference() {
    let cases: Vec<(Vec<Instance>, InstanceReadiness)> = vec![
        (vec![], InstanceReadiness::None),
        (
            vec![instance(1, "encode", "e")],
            InstanceReadiness::OnlyEncode,
        ),
        (
            vec![instance(1, "prefill", "p")],
            InstanceReadiness::OnlyPrefill,
        ),
        (
            vec![instance(1, "decode", "d")],
            InstanceReadiness::OnlyDecode,
        ),
        (
            vec![instance(1, "encode", "e"), instance(2, "prefill", "p")],
            InstanceReadiness::EncodePrefill,
        ),
        (
            vec![instance(1, "prefill", "p"), instance(2, "decode", "d")],
            InstanceReadiness::RequiredMet,
        ),
        (
            vec![
                instance(1, "encode", "e"),
                instance(2, "prefill", "p"),
                instance(3, "decode", "d"),
            ],
            InstanceReadiness::RequiredMetEpd,
        ),
        (
            vec![instance(1, "union", "u")],
            InstanceReadiness::RequiredMet,
        ),
        (
            vec![instance(1, "both", "u"), instance(2, "decode", "d")],
            InstanceReadiness::RequiredMet,
        ),
        (
            vec![instance(1, "hybrid", "u")],
            InstanceReadiness::RequiredMet,
        ),
        (
            vec![instance(1, "unknown-role", "x")],
            InstanceReadiness::None,
        ),
    ];
    for (instances, expected) in cases {
        assert_eq!(
            readiness_from_instances(&instances),
            expected,
            "instances={:?}",
            instances
                .iter()
                .map(|i| i.role.as_str())
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn readiness_helpers_match_python_boundaries() {
    assert!(InstanceReadiness::RequiredMet.is_ready());
    assert!(InstanceReadiness::RequiredMetEpd.is_ready());
    assert!(!InstanceReadiness::OnlyPrefill.is_ready());
    assert!(!InstanceReadiness::OnlyDecode.is_run(false));
    assert!(InstanceReadiness::OnlyDecode.is_run(true));
    assert!(InstanceReadiness::OnlyPrefill.is_run(false));
    assert!(InstanceReadiness::EncodePrefill.is_run(false));
    assert!(!InstanceReadiness::None.is_run(true));
    assert_eq!(InstanceReadiness::RequiredMet.as_str(), "required_met");
    assert_eq!(
        InstanceReadiness::RequiredMetEpd.as_str(),
        "required_met_epd"
    );
}

#[test]
fn decode_colocation_eligibility_is_exact() {
    let mut eligible = instance(1, "decode", "d");
    eligible.engine_type = Some("vllm".to_string());
    eligible.dispatch_capabilities = vec!["decode_colocation".to_string()];
    assert!(is_decode_colocation_instance(&eligible));

    let mut upper = eligible.clone();
    upper.engine_type = Some("  VLLM  ".to_string());
    assert!(is_decode_colocation_instance(&upper));

    let mut sglang = eligible.clone();
    sglang.engine_type = Some("sglang".to_string());
    assert!(!is_decode_colocation_instance(&sglang));

    let mut no_capability = eligible.clone();
    no_capability.dispatch_capabilities.clear();
    assert!(!is_decode_colocation_instance(&no_capability));

    let mut other_capability = eligible.clone();
    other_capability.dispatch_capabilities = vec!["concurrent_engine_sync".to_string()];
    assert!(!is_decode_colocation_instance(&other_capability));
}

struct FakeDecodeScheduler {
    unblocked: BTreeSet<i64>,
    local: BTreeMap<i64, Instance>,
}

impl DecodeColocationSource for FakeDecodeScheduler {
    fn unblocked_instances(&self, role: PDRole) -> Vec<i64> {
        if role == PDRole::Decode {
            self.unblocked.iter().copied().collect()
        } else {
            Vec::new()
        }
    }

    fn local_instances(&self, role: Option<PDRole>) -> BTreeMap<i64, Instance> {
        match role {
            Some(PDRole::Decode) | None => self.local.clone(),
            _ => BTreeMap::new(),
        }
    }
}

#[test]
fn decode_colocation_candidates_filter_and_sort() {
    let mut eligible_two = instance(2, "decode", "d2");
    eligible_two.engine_type = Some("vllm".to_string());
    eligible_two.dispatch_capabilities = vec!["decode_colocation".to_string()];
    let mut eligible_five = instance(5, "decode", "d5");
    eligible_five.engine_type = Some("vllm".to_string());
    eligible_five.dispatch_capabilities = vec!["decode_colocation".to_string()];
    let mut blocked_three = instance(3, "decode", "d3");
    blocked_three.engine_type = Some("vllm".to_string());
    blocked_three.dispatch_capabilities = vec!["decode_colocation".to_string()];
    let mut plain_four = instance(4, "decode", "d4");
    plain_four.engine_type = Some("sglang".to_string());

    let mut local = BTreeMap::new();
    for item in [
        eligible_two.clone(),
        blocked_three,
        plain_four,
        eligible_five.clone(),
    ] {
        local.insert(item.id, item);
    }
    let scheduler = FakeDecodeScheduler {
        unblocked: [2, 4].into_iter().collect(),
        local,
    };
    assert_eq!(decode_colocation_candidate_ids(&scheduler), vec![2]);
    assert!(has_decode_colocation_candidate(&scheduler));

    let empty = FakeDecodeScheduler {
        unblocked: BTreeSet::new(),
        local: BTreeMap::new(),
    };
    assert!(decode_colocation_candidate_ids(&empty).is_empty());
    assert!(!has_decode_colocation_candidate(&empty));
}

// ---------------------------------------------------------------------------
// circuit breaker
// ---------------------------------------------------------------------------

#[test]
fn circuit_breaker_defaults_and_two_failures_do_not_trip() {
    let mut breaker = CircuitBreakerManager::default();
    assert!(breaker.is_closed(1));
    assert!(!breaker.is_open(1));
    assert_eq!(breaker.process_failure(1), (false, 0.0));
    assert_eq!(breaker.process_failure(1), (false, 0.0));
    assert!(breaker.is_closed(1));
}

#[test]
fn circuit_breaker_third_failure_trips_at_base_timeout() {
    let mut breaker = CircuitBreakerManager::default();
    breaker.process_failure(1);
    breaker.process_failure(1);
    assert_eq!(breaker.process_failure(1), (true, 30.0));
    assert!(breaker.is_open(1));
    let state = breaker.get(1).expect("state exists");
    assert_eq!(state.trip_count, 1);
    assert_eq!(state.failure_count, 3);
    assert_eq!(state.state, BreakerState::Open);
}

#[test]
fn circuit_breaker_ignores_failures_while_open() {
    let mut breaker = CircuitBreakerManager::default();
    for _ in 0..3 {
        breaker.process_failure(1);
    }
    assert_eq!(breaker.process_failure(1), (false, 0.0));
    assert_eq!(breaker.get(1).expect("state").failure_count, 3);
}

#[test]
fn circuit_breaker_success_on_closed_resets_counters() {
    let mut breaker = CircuitBreakerManager::default();
    breaker.process_failure(1);
    breaker.process_failure(1);
    assert!(!breaker.process_success(1));
    assert_eq!(breaker.process_failure(1), (false, 0.0));
}

#[test]
fn circuit_breaker_success_early_recovers_from_open() {
    let mut breaker = CircuitBreakerManager::default();
    for _ in 0..3 {
        breaker.process_failure(1);
    }
    assert!(breaker.process_success(1));
    assert!(breaker.is_closed(1));
    assert_eq!(breaker.process_failure(1), (false, 0.0));
}

#[test]
fn circuit_breaker_probe_failure_doubles_until_cap() {
    let mut breaker = CircuitBreakerManager::default();
    for _ in 0..3 {
        breaker.process_failure(1);
    }
    let timeouts: Vec<Option<f64>> = (0..5).map(|_| breaker.process_probe_failure(1)).collect();
    assert_eq!(
        timeouts,
        vec![
            Some(60.0),
            Some(120.0),
            Some(240.0),
            Some(300.0),
            Some(300.0)
        ]
    );
    assert_eq!(breaker.get(1).expect("state").trip_count, 6);
    assert!(breaker.is_open(1));
}

#[test]
fn circuit_breaker_probe_failure_is_noop_when_closed_or_unknown() {
    let mut breaker = CircuitBreakerManager::default();
    assert_eq!(breaker.process_probe_failure(1), None);
    for _ in 0..3 {
        breaker.process_failure(1);
    }
    breaker.auto_recover(1);
    assert_eq!(breaker.process_probe_failure(1), None);
}

#[test]
fn circuit_breaker_auto_recover_resets_everything() {
    let mut breaker = CircuitBreakerManager::default();
    for _ in 0..3 {
        breaker.process_failure(1);
    }
    assert!(breaker.auto_recover(1));
    assert!(breaker.is_closed(1));
    let state = breaker.get(1).expect("state");
    assert_eq!(state.trip_count, 0);
    assert_eq!(state.current_timeout, 0.0);
    assert_eq!(breaker.process_failure(1), (false, 0.0));
    assert!(!breaker.auto_recover(1));
}

#[test]
fn circuit_breaker_clear_paths() {
    let mut breaker = CircuitBreakerManager::default();
    breaker.process_failure(1);
    assert!(breaker.clear_instance(1));
    assert!(breaker.get(1).is_none());
    assert!(!breaker.clear_instance(1));

    breaker.process_failure(1);
    breaker.process_failure(2);
    assert_eq!(breaker.clear_all(), 2);
    assert_eq!(breaker.clear_all(), 0);
    assert!(breaker.get_open_instance_ids().is_empty());
}

#[test]
fn circuit_breaker_custom_config_is_honoured() {
    let config = CircuitConfig {
        failure_threshold: 5,
        ..CircuitConfig::default()
    };
    let mut breaker = CircuitBreakerManager::new(config);
    for _ in 0..4 {
        assert_eq!(breaker.process_failure(1), (false, 0.0));
    }
    assert_eq!(breaker.process_failure(1), (true, 30.0));

    let config = CircuitConfig {
        failure_threshold: 1,
        ..CircuitConfig::default()
    };
    let mut breaker = CircuitBreakerManager::new(config);
    assert_eq!(breaker.process_failure(1), (true, 30.0));

    let config = CircuitConfig {
        base_timeout_s: 7.5,
        ..CircuitConfig::default()
    };
    let mut breaker = CircuitBreakerManager::new(config);
    breaker.process_failure(1);
    breaker.process_failure(1);
    assert_eq!(breaker.process_failure(1), (true, 7.5));
    assert_eq!(breaker.process_probe_failure(1), Some(15.0));

    let config = CircuitConfig {
        base_timeout_s: 30.0,
        max_timeout_s: 80.0,
        ..CircuitConfig::default()
    };
    let mut breaker = CircuitBreakerManager::new(config);
    for _ in 0..3 {
        breaker.process_failure(1);
    }
    let timeouts: Vec<Option<f64>> = (0..4).map(|_| breaker.process_probe_failure(1)).collect();
    assert_eq!(
        timeouts,
        vec![Some(60.0), Some(80.0), Some(80.0), Some(80.0)]
    );
}

#[test]
fn circuit_breaker_enable_false_is_inert() {
    let config = CircuitConfig {
        enable: false,
        ..CircuitConfig::default()
    };
    let mut breaker = CircuitBreakerManager::new(config);
    for _ in 0..20 {
        assert_eq!(breaker.process_failure(1), (false, 0.0));
    }
    assert!(breaker.is_closed(1));
    assert!(!breaker.is_open(1));
    assert!(breaker.get(1).is_none());
    assert!(!breaker.process_success(1));
    assert_eq!(breaker.process_probe_failure(1), None);
    assert!(!breaker.auto_recover(1));
    assert_eq!(breaker.clear_all(), 0);
}

#[test]
fn circuit_breaker_open_ids_are_sorted() {
    let mut breaker = CircuitBreakerManager::default();
    for instance_id in [9, 3, 7] {
        for _ in 0..3 {
            breaker.process_failure(instance_id);
        }
    }
    breaker.process_failure(1); // still closed
    assert_eq!(breaker.get_open_instance_ids(), vec![3, 7, 9]);
}

// ---------------------------------------------------------------------------
// cache declaration table
// ---------------------------------------------------------------------------

fn declare(
    table: &mut CacheDeclarationTable,
    session_id: &str,
    ttl_s: i64,
    msg_offset: Option<i64>,
    role: Option<&str>,
    now_ms: i64,
) -> Option<CacheDeclaration> {
    table.declare(
        session_id,
        DECL_TYPE_EPHEMERAL,
        Some(ttl_s),
        msg_offset,
        role,
        now_ms,
        0.0,
    )
}

#[test]
fn cache_declare_records_expiry_window() {
    let mut table = CacheDeclarationTable::default();
    let declaration = declare(&mut table, "s-1", 60, Some(10), None, 1_000).expect("accepted");
    assert_eq!(declaration.session_id, "s-1");
    assert_eq!(declaration.decl_type, DECL_TYPE_EPHEMERAL);
    assert_eq!(declaration.ttl_s, 60);
    assert_eq!(declaration.msg_offset, Some(10));
    assert_eq!(declaration.expire_ms, 61_000);
    assert_eq!(table.len(), 1);
    assert_eq!(declaration.remaining_s(1_000), 60);
    assert_eq!(declaration.remaining_s(31_000), 30);
    assert!(!declaration.is_expired(60_999));
    assert!(declaration.is_expired(61_000));
    assert_eq!(declaration.age_s(6_000), 5);
    assert_eq!(
        declaration.to_view().roles,
        Vec::<String>::new(),
        "no role means empty role list"
    );
}

#[test]
fn cache_declare_clamps_ttl_into_window_and_ceiling() {
    let mut table = CacheDeclarationTable::default();
    assert_eq!(
        declare(&mut table, "low", 5, None, None, 0)
            .expect("accepted")
            .ttl_s,
        TTL_MIN_S
    );
    assert_eq!(
        declare(&mut table, "high", 99_999, None, None, 0)
            .expect("accepted")
            .ttl_s,
        TTL_MAX_S
    );
    table.update_limits(16, 120, 0);
    assert_eq!(
        declare(&mut table, "cfg", 600, None, None, 0)
            .expect("accepted")
            .ttl_s,
        120
    );
    table.update_limits(16, 1, 0);
    assert_eq!(
        declare(&mut table, "floor", 600, None, None, 0)
            .expect("accepted")
            .ttl_s,
        TTL_MIN_S
    );
}

#[test]
fn cache_declare_renews_in_place() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "s-1", 60, None, None, 0);
    let renewed = declare(&mut table, "s-1", 600, Some(3), None, 10_000).expect("accepted");
    assert_eq!(table.len(), 1);
    let current = table.get("s-1", 10_000).expect("present");
    assert_eq!(current.msg_offset, Some(3));
    assert_eq!(current.expire_ms, 610_000);
    assert_eq!(renewed.expire_ms, current.expire_ms);
}

#[test]
fn cache_sweep_returns_expired_and_keeps_active() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "short", 60, None, None, 0);
    declare(&mut table, "long", 600, None, None, 0);
    assert!(table.sweep(59_999).is_empty());
    let expired = table.sweep(60_000);
    assert_eq!(
        expired
            .iter()
            .map(|d| d.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["short"]
    );
    assert!(table.get("short", 60_000).is_none());
    assert!(table.get("long", 60_000).is_some());
    assert_eq!(table.len(), 1);
}

#[test]
fn cache_sweep_orders_by_expiry_and_drains() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "b", 120, None, None, 0);
    declare(&mut table, "a", 60, None, None, 0);
    let expired = table.sweep(600_000);
    assert_eq!(
        expired
            .iter()
            .map(|d| d.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert!(table.sweep(600_000).is_empty());
    assert_eq!(table.pending_release_count(), 0);
}

#[test]
fn cache_lazy_expiry_queues_the_release() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "s-1", 60, None, None, 0);
    assert!(table.get("s-1", 60_000).is_none());
    assert_eq!(table.len(), 0);
    assert_eq!(table.pending_release_count(), 1);
    let expired = table.sweep(60_001);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].session_id, "s-1");
}

#[test]
fn cache_redeclare_cancels_pending_release() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "s-1", 60, None, None, 0);
    table.get("s-1", 60_000);
    declare(&mut table, "s-1", 600, None, None, 60_001);
    assert_eq!(table.pending_release_count(), 0);
    assert!(table.sweep(60_002).is_empty());
    assert!(table.get("s-1", 60_002).is_some());
}

#[test]
fn cache_drop_forgets_active_and_pending() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "s-1", 60, None, None, 0);
    assert!(table.drop_session("s-1"));
    assert!(!table.drop_session("s-1"));

    declare(&mut table, "s-2", 60, None, None, 0);
    table.get("s-2", 60_000);
    assert!(table.drop_session("s-2"));
    assert_eq!(table.pending_release_count(), 0);
    assert!(table.sweep(60_001).is_empty());
}

#[test]
fn cache_get_does_not_refresh_recency() {
    let mut table = CacheDeclarationTable::new(2, TTL_MAX_S);
    declare(&mut table, "old", 600, None, None, 0);
    declare(&mut table, "new", 600, None, None, 1_000);
    assert!(table.get("old", 1_000).is_some());
    declare(&mut table, "newest", 600, None, None, 2_000);
    assert!(table.get("old", 2_000).is_none());
    assert!(table.get("new", 2_000).is_some());
    assert!(table.get("newest", 2_000).is_some());
}

#[test]
fn cache_capacity_eviction_keeps_newest_and_queues_nothing() {
    let mut table = CacheDeclarationTable::new(2, TTL_MAX_S);
    declare(&mut table, "a", 600, None, None, 0);
    declare(&mut table, "b", 600, None, None, 1);
    declare(&mut table, "c", 600, None, None, 2);
    assert_eq!(table.len(), 2);
    assert!(table.get("a", 3).is_none());
    assert!(table.get("b", 3).is_some());
    assert!(table.get("c", 3).is_some());
    assert!(table.sweep(3).is_empty());
}

#[test]
fn cache_update_limits_shrinks_capacity() {
    let mut table = CacheDeclarationTable::new(8, TTL_MAX_S);
    for index in 0..5 {
        declare(&mut table, &format!("s-{index}"), 600, None, None, index);
    }
    table.update_limits(2, 3600, 5);
    assert_eq!(table.len(), 2);
    assert!(table.get("s-4", 10).is_some());
    assert!(table.get("s-3", 10).is_some());
    assert!(table.get("s-0", 10).is_none());
}

#[test]
fn cache_malformed_input_is_rejected_without_panicking() {
    let mut table = CacheDeclarationTable::default();
    assert!(table
        .declare("", DECL_TYPE_EPHEMERAL, Some(60), None, None, 0, 0.0)
        .is_none());
    assert!(table
        .declare("s", "forever", Some(60), None, None, 0, 0.0)
        .is_none());
    assert!(table
        .declare("s", DECL_TYPE_EPHEMERAL, None, None, None, 0, 0.0)
        .is_none());
    assert!(table.get("", 0).is_none());
    assert!(!table.drop_session(""));
    assert!(table.sweep(0).is_empty());
    assert_eq!(table.len(), 0);
}

#[test]
fn cache_snapshot_is_newest_first_and_detached() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "a", 60, None, None, 0);
    declare(&mut table, "b", 60, None, None, 1);
    let snapshot = table.snapshot();
    assert_eq!(
        snapshot
            .iter()
            .map(|d| d.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["b", "a"]
    );
    assert_eq!(table.len(), 2);
}

#[test]
fn cache_pending_release_queue_is_bounded() {
    let mut table = CacheDeclarationTable::new(2, TTL_MAX_S);
    for index in 0..5 {
        declare(&mut table, &format!("s-{index}"), 60, None, None, index);
    }
    assert!(!table.sweep(600_000).is_empty());
    assert_eq!(table.pending_release_count(), 0);
}

#[test]
fn cache_declare_accumulates_roles_across_renewals() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "s-1", 600, None, Some("prefill"), 0);
    declare(&mut table, "s-1", 600, None, Some("decode"), 1);
    declare(&mut table, "s-1", 600, None, Some("prefill"), 2);
    let declaration = table.get("s-1", 3).expect("present");
    assert_eq!(declaration.roles, vec!["prefill", "decode"]);
}

#[test]
fn cache_blank_role_is_ignored_but_declaration_survives() {
    let mut table = CacheDeclarationTable::default();
    let declaration = declare(&mut table, "s-1", 600, None, Some(""), 0).expect("accepted");
    assert!(declaration.roles.is_empty());
}

#[test]
fn cache_active_excludes_expired_and_keeps_order() {
    let mut table = CacheDeclarationTable::default();
    declare(&mut table, "gone", 60, None, Some("union"), 0);
    declare(&mut table, "kept-a", 3_600, None, Some("union"), 10);
    declare(&mut table, "kept-b", 3_600, None, Some("prefill"), 20);
    let active = table.active(60_000);
    assert_eq!(
        active
            .iter()
            .map(|d| d.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["kept-b", "kept-a"]
    );
    assert_eq!(table.len(), 2);
}

#[test]
fn cache_rejects_removed_pin_type() {
    let mut table = CacheDeclarationTable::default();
    assert!(table
        .declare("s-1", "pin", Some(60), None, None, 0, 0.0)
        .is_none());
    assert_eq!(table.len(), 0);
}

#[test]
fn cache_lifecycle_settings_follow_env_contract() {
    assert!(!is_truthy_flag(None));
    for value in ["1", "true", "YES", "On", " on "] {
        assert!(is_truthy_flag(Some(value)), "value={value}");
    }
    for value in ["0", "false", "no", ""] {
        assert!(!is_truthy_flag(Some(value)), "value={value}");
    }
    assert_eq!(positive_int_or(Some("16"), 5), 16);
    for bad in [None, Some(""), Some("abc"), Some("0"), Some("-4")] {
        assert_eq!(positive_int_or(bad, 65536), 65536, "bad={bad:?}");
    }
    assert_eq!(cache_lifecycle_sweep_interval_s(None), 5);
    assert_eq!(cache_lifecycle_sweep_interval_s(Some("30")), 30);
    for bad in ["0", "-1", "abc"] {
        assert_eq!(cache_lifecycle_sweep_interval_s(Some(bad)), 5);
    }

    assert!(cache_lifecycle_settings(|_| None).is_none());
    let settings = cache_lifecycle_settings(|name| match name {
        "MOTOR_CACHE_CONTROL_LIFECYCLE" => Some("1".to_string()),
        "MOTOR_CACHE_CONTROL_MAX" => Some("16".to_string()),
        "MOTOR_CACHE_CONTROL_TTL_MAX_S" => Some("120".to_string()),
        _ => None,
    })
    .expect("enabled");
    assert_eq!(settings.max_declarations, 16);
    assert_eq!(settings.ttl_max_s, 120);
    assert_eq!(settings.sweep_interval_s, 5);

    let settings = cache_lifecycle_settings(|name| match name {
        "MOTOR_CACHE_CONTROL_LIFECYCLE" => Some("1".to_string()),
        "MOTOR_CACHE_CONTROL_MAX" => Some("abc".to_string()),
        "MOTOR_CACHE_CONTROL_TTL_MAX_S" => Some("0".to_string()),
        _ => None,
    })
    .expect("enabled");
    assert_eq!(settings.max_declarations, 65_536);
    assert_eq!(settings.ttl_max_s, 3_600);
}

// ---------------------------------------------------------------------------
// probe
// ---------------------------------------------------------------------------

fn heartbeat(is_master: bool) -> RoleHeartbeatResult {
    RoleHeartbeatResult {
        is_master,
        heartbeat_stale: false,
        orphaned: false,
        isolated: false,
    }
}

#[test]
fn liveness_decisions_match_python() {
    let ok = FixedDaemon(heartbeat(true));
    assert_eq!(LivenessProbe::new(&ok).check(), LivenessResult::Ok);

    let orphaned = FixedDaemon(RoleHeartbeatResult {
        orphaned: true,
        heartbeat_stale: true,
        ..heartbeat(false)
    });
    assert_eq!(
        LivenessProbe::new(&orphaned).check(),
        LivenessResult::DaemonExited
    );

    let stale = FixedDaemon(RoleHeartbeatResult {
        heartbeat_stale: true,
        ..heartbeat(false)
    });
    assert_eq!(
        LivenessProbe::new(&stale).check(),
        LivenessResult::HeartbeatStale
    );
}

fn manager_with(instances: &[Instance]) -> InstanceManager {
    let mut manager = InstanceManager::new("schedule");
    add(&mut manager, instances);
    manager
}

#[test]
fn readiness_probe_standby_and_master_roles() {
    let manager = manager_with(&[instance(1, "prefill", "p")]);
    let daemon = FixedDaemon(RoleHeartbeatResult { ..heartbeat(true) });

    let standby = ReadinessProbe::new(&daemon, &manager, false, false).check();
    assert_eq!(standby.result, ReadinessResult::OkStandby);
    assert!(standby.is_ready);
    assert_eq!(
        standby.instance_readiness,
        Some(InstanceReadiness::OnlyPrefill)
    );

    let master = ReadinessProbe::new(&daemon, &manager, true, false).check();
    assert_eq!(master.result, ReadinessResult::OkMaster);
    assert!(master.is_ready);

    let standby_role = FixedDaemon(heartbeat(false));
    let not_master = ReadinessProbe::new(&standby_role, &manager, true, false).check();
    assert_eq!(not_master.result, ReadinessResult::NotMaster);
    assert!(!not_master.is_ready);
}

#[test]
fn readiness_probe_isolated_and_unhealthy_daemon() {
    let manager = manager_with(&[instance(1, "prefill", "p")]);
    let isolated = FixedDaemon(RoleHeartbeatResult {
        isolated: true,
        ..heartbeat(true)
    });
    let output = ReadinessProbe::new(&isolated, &manager, true, false).check();
    assert_eq!(output.result, ReadinessResult::NotMaster);
    assert!(!output.is_ready);

    let orphaned = FixedDaemon(RoleHeartbeatResult {
        orphaned: true,
        ..heartbeat(true)
    });
    let output = ReadinessProbe::new(&orphaned, &manager, true, false).check();
    assert_eq!(output.result, ReadinessResult::DaemonExited);
    assert!(!output.is_ready);

    let stale = FixedDaemon(RoleHeartbeatResult {
        heartbeat_stale: true,
        ..heartbeat(true)
    });
    let output = ReadinessProbe::new(&stale, &manager, true, false).check();
    assert_eq!(output.result, ReadinessResult::HeartbeatStale);
    assert!(!output.is_ready);
}

#[test]
fn readiness_probe_decode_only_requires_eligible_candidate_and_policy() {
    let mut eligible = instance(1, "decode", "d");
    eligible.engine_type = Some("vllm".to_string());
    eligible.dispatch_capabilities = vec!["decode_colocation".to_string()];
    let manager = manager_with(&[eligible]);
    let daemon = FixedDaemon(heartbeat(true));

    let output = ReadinessProbe::new(&daemon, &manager, false, false).check();
    assert_eq!(output.result, ReadinessResult::OkStandby);
    assert!(!output.is_ready);

    let output = ReadinessProbe::new(&daemon, &manager, false, true).check();
    assert!(output.is_ready);

    let mut ineligible = instance(2, "decode", "d2");
    ineligible.engine_type = Some("sglang".to_string());
    ineligible.dispatch_capabilities = vec!["decode_colocation".to_string()];
    let manager = manager_with(&[ineligible]);
    let output = ReadinessProbe::new(&daemon, &manager, false, true).check();
    assert!(!output.is_ready);
}

#[test]
fn readiness_probe_hot_reloaded_policy_is_observable() {
    let mut eligible = instance(1, "decode", "d");
    eligible.engine_type = Some("vllm".to_string());
    eligible.dispatch_capabilities = vec!["decode_colocation".to_string()];
    let manager = manager_with(&[eligible]);
    let daemon = FixedDaemon(heartbeat(true));
    let mut probe = ReadinessProbe::new(&daemon, &manager, false, false);
    assert!(!probe.check().is_ready);
    probe.set_allow_decode_only(true);
    assert!(probe.allow_decode_only());
    assert!(probe.check().is_ready);
}

// ---------------------------------------------------------------------------
// instance manager
// ---------------------------------------------------------------------------

#[test]
fn instance_manager_starts_empty() {
    let manager = InstanceManager::new("schedule");
    assert!(!manager.has_required_instances());
    assert_eq!(
        manager.get_required_instances_status(),
        InstanceReadiness::None
    );
    assert!(manager.get_available_instances(None).is_empty());
    assert_eq!(manager.snapshot_instances().len(), 0);
    assert_eq!(manager.get_all_instances().0.len(), 0);
}

#[test]
fn instance_manager_add_and_readiness() {
    let mut manager = InstanceManager::new("schedule");
    add(&mut manager, &[instance(1, "prefill", "p")]);
    assert!(manager.has_required_instances());
    add(&mut manager, &[instance(2, "decode", "d")]);
    assert_eq!(
        manager.get_required_instances_status(),
        InstanceReadiness::RequiredMet
    );

    let prefill = manager.get_available_instances(Some(PDRole::Prefill));
    assert_eq!(prefill.len(), 1);
    assert_eq!(prefill[&1].id, 1);
    let hybrid = manager.get_available_instances(Some(PDRole::Union));
    assert!(hybrid.is_empty());
    assert!(manager
        .get_available_instances_by_role("unknown")
        .is_empty());
    assert_eq!(
        manager.get_available_instances(None).len(),
        2,
        "role=None merges every role pool"
    );
}

#[test]
fn instance_manager_stop_clears_everything() {
    let mut manager = InstanceManager::new("schedule");
    add(
        &mut manager,
        &[
            instance(1, "prefill", "p"),
            instance(2, "decode", "d"),
            instance(3, "union", "u"),
        ],
    );
    assert!(manager.has_required_instances());
    manager.stop();
    assert!(!manager.has_required_instances());
    assert!(manager
        .get_available_instances(Some(PDRole::Prefill))
        .is_empty());
    assert!(manager.get_available_instances(None).is_empty());
}

#[test]
fn instance_manager_get_all_and_snapshot_include_every_pool() {
    let mut manager = InstanceManager::new("schedule");
    add(
        &mut manager,
        &[instance(1, "prefill", "p"), instance(2, "decode", "d")],
    );
    assert!(manager.update_instance_state(2, UpdateInstanceMode::Unavailable));
    add(&mut manager, &[instance(3, "union", "u")]);
    manager
        .refresh_instances(RefreshEvent::Pause, &[instance(3, "union", "u")])
        .expect("pause");

    let (available, unavailable) = manager.get_all_instances();
    assert_eq!(available.len(), 1);
    assert_eq!(unavailable.len(), 1);
    let snapshot: BTreeSet<i64> = manager
        .snapshot_instances()
        .iter()
        .map(|instance| instance.id)
        .collect();
    assert_eq!(snapshot, [1, 2, 3].into_iter().collect());
    assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
    assert_eq!(manager.get_tracked_instance_pool(2), Some("unavailable"));
    assert_eq!(manager.get_tracked_instance_pool(3), Some("paused"));
    assert_eq!(manager.get_tracked_instance_pool(9), None);
}

#[test]
fn workload_update_tracks_endpoint_and_aggregate() {
    let mut manager = InstanceManager::new("schedule");
    let ep = endpoint(1, "127.0.0.1", "8080");
    let item = instance_with_endpoints(1, "prefill", "p", one_endpoint("127.0.0.1", ep));
    add(&mut manager, &[item]);

    let (role, workload) = manager.update_instance_workload_sync(
        1,
        1,
        &Workload {
            active_tokens: 10.0,
        },
    );
    assert_eq!(role, Some(PDRole::Prefill));
    assert_eq!(
        workload,
        Some(Workload {
            active_tokens: 10.0
        })
    );
    assert_eq!(manager.get_endpoint_workload_sync(1, 1).1, workload);
    assert_eq!(
        manager.get_available_instances(Some(PDRole::Prefill))[&1]
            .gathered_workload
            .active_tokens,
        10.0
    );
    assert!(manager.has_instance_endpoint(1, 1));
    assert!(!manager.has_instance_endpoint(1, 2));
}

#[test]
fn workload_floor_rebuilds_aggregate_from_siblings() {
    let mut manager = InstanceManager::new("schedule");
    let mut endpoints = one_endpoint("127.0.0.1", endpoint(1, "127.0.0.1", "8080"));
    endpoints.insert(
        "127.0.0.2".to_string(),
        one_endpoint("127.0.0.2", endpoint(2, "127.0.0.2", "8080"))
            .remove("127.0.0.2")
            .expect("pod map"),
    );
    add(
        &mut manager,
        &[instance_with_endpoints(1, "prefill", "p", endpoints)],
    );

    manager.update_instance_workload(
        1,
        1,
        &Workload {
            active_tokens: 100.0,
        },
    );
    manager.update_instance_workload(
        1,
        2,
        &Workload {
            active_tokens: 100.0,
        },
    );
    let (_, workload) = manager.update_instance_workload_sync(
        1,
        1,
        &Workload {
            active_tokens: -150.0,
        },
    );
    assert_eq!(workload, Some(Workload::default()));
    assert_eq!(
        manager.get_endpoint_workload_sync(1, 2).1,
        Some(Workload {
            active_tokens: 100.0
        })
    );
    assert_eq!(
        manager.get_available_instances(Some(PDRole::Prefill))[&1]
            .gathered_workload
            .active_tokens,
        100.0
    );
}

#[test]
fn workload_update_unknown_instance_or_endpoint_is_noop() {
    let mut manager = InstanceManager::new("schedule");
    assert_eq!(
        manager.update_instance_workload_sync(999, 1, &Workload::default()),
        (None, None)
    );
    add(&mut manager, &[instance(1, "prefill", "p")]);
    assert_eq!(
        manager.update_instance_workload_sync(1, 1, &Workload::default()),
        (None, None)
    );
    assert_eq!(manager.get_endpoint_workload_sync(999, 1), (None, None));
}

#[test]
fn unavailable_pool_delete_and_state_moves() {
    let mut manager = InstanceManager::new("schedule");
    add(&mut manager, &[instance(1, "prefill", "p")]);
    assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
    assert_eq!(manager.get_tracked_instance_pool(1), Some("unavailable"));
    assert!(manager.update_instance_state(1, UpdateInstanceMode::Available));
    assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
    assert!(!manager.update_instance_state(1, UpdateInstanceMode::Available));

    assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
    assert!(manager.delete_unavailable_instance(1));
    assert!(!manager.delete_unavailable_instance(1));
    assert_eq!(manager.get_tracked_instance_pool(1), None);
}

#[test]
fn add_duplicate_same_identity_is_ignored() {
    let mut manager = InstanceManager::new("schedule");
    let item = instance(1, "prefill", "p");
    add(&mut manager, &[item.clone()]);
    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Add, &[item])
        .expect("duplicate ADD");
    assert!(!changed);
    assert_eq!(manager.get_available_instances(None).len(), 1);
}

#[test]
fn add_rejects_cross_role_id_collision() {
    let mut manager = InstanceManager::new("schedule");
    add(&mut manager, &[instance(1, "prefill", "p")]);
    let conflicting = instance(1, "decode", "conflicting-decode");
    let error = manager
        .refresh_instances(RefreshEvent::Add, &[conflicting])
        .expect_err("must reject");
    assert_eq!(error, RefreshError::InstanceIdConflict(1));
    assert_eq!(
        manager.get_available_instances(Some(PDRole::Prefill))[&1].job_name,
        "p"
    );
    assert!(manager
        .get_available_instances(Some(PDRole::Decode))
        .is_empty());
}

#[test]
fn add_rejects_invalid_role() {
    let mut manager = InstanceManager::new("schedule");
    let error = manager
        .refresh_instances(RefreshEvent::Add, &[instance(1, "unknown_role", "x")])
        .expect_err("must reject");
    assert_eq!(
        error,
        RefreshError::InvalidRole {
            instance_id: 1,
            role: "unknown_role".to_string()
        }
    );
    assert!(manager.get_available_instances(None).is_empty());
}

#[test]
fn del_removes_available_and_unavailable_entries() {
    let mut manager = InstanceManager::new("schedule");
    add(
        &mut manager,
        &[instance(1, "prefill", "p"), instance(2, "decode", "d")],
    );
    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Del, &[instance(1, "prefill", "p")])
        .expect("DEL");
    assert!(changed);
    assert!(manager
        .get_available_instances(Some(PDRole::Prefill))
        .is_empty());
    assert_eq!(
        manager.get_available_instances(Some(PDRole::Decode)).len(),
        1
    );

    assert!(manager.update_instance_state(2, UpdateInstanceMode::Unavailable));
    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Del, &[instance(2, "decode", "d")])
        .expect("DEL unavailable");
    assert!(changed);
    assert_eq!(manager.get_tracked_instance_pool(2), None);
}

#[test]
fn del_not_found_is_a_noop() {
    let mut manager = InstanceManager::new("schedule");
    let (changed, removed) = manager
        .refresh_instances(RefreshEvent::Del, &[instance(1, "prefill", "p")])
        .expect("DEL");
    assert!(!changed);
    assert!(removed.is_empty());
}

#[test]
fn del_rejects_identity_mismatch_but_accepts_reordered_endpoints() {
    let mut manager = InstanceManager::new("schedule");
    let existing = instance_with_endpoints(
        1,
        "prefill",
        "existing-prefill",
        one_endpoint("10.0.0.1", endpoint(0, "10.0.0.1", "8000")),
    );
    add(&mut manager, &[existing.clone()]);

    let mismatched = instance_with_endpoints(
        1,
        "prefill",
        "other-prefill",
        one_endpoint("10.0.0.2", endpoint(0, "10.0.0.2", "8000")),
    );
    let error = manager
        .refresh_instances(RefreshEvent::Del, &[mismatched])
        .expect_err("must reject");
    assert_eq!(error, RefreshError::InstanceIdMismatch(1));
    assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));

    let mut pod = BTreeMap::new();
    pod.insert(0, endpoint(0, "10.0.0.1", "8000"));
    pod.insert(1, endpoint(1, "10.0.0.1", "8001"));
    let mut reordered_pod = BTreeMap::new();
    reordered_pod.insert(0, endpoint(0, "10.0.0.1", "8001"));
    reordered_pod.insert(1, endpoint(1, "10.0.0.1", "8000"));
    let mut stored = BTreeMap::new();
    stored.insert("10.0.0.1".to_string(), pod);
    let mut reordered = BTreeMap::new();
    reordered.insert("10.0.0.1".to_string(), reordered_pod);

    let mut manager = InstanceManager::new("schedule");
    add(
        &mut manager,
        &[instance_with_endpoints(1, "prefill", "p", stored)],
    );
    let (changed, _) = manager
        .refresh_instances(
            RefreshEvent::Del,
            &[instance_with_endpoints(1, "prefill", "p", reordered)],
        )
        .expect("reordered DEL");
    assert!(changed);
    assert_eq!(manager.get_tracked_instance_pool(1), None);
}

#[test]
fn set_applies_add_remove_and_rejects_duplicate_ids_before_mutation() {
    let mut manager = InstanceManager::new("schedule");
    let (changed, removed) = manager
        .refresh_instances(
            RefreshEvent::Set,
            &[
                instance(10, "prefill", "new-p"),
                instance(20, "decode", "new-d"),
            ],
        )
        .expect("SET");
    assert!(changed);
    assert!(removed.is_empty());
    assert_eq!(
        manager.get_available_instances(Some(PDRole::Prefill)).len(),
        1
    );
    assert_eq!(
        manager.get_available_instances(Some(PDRole::Decode)).len(),
        1
    );

    let (changed, removed) = manager
        .refresh_instances(RefreshEvent::Set, &[instance(20, "decode", "new-d")])
        .expect("SET");
    assert!(changed);
    assert_eq!(removed, vec![10]);
    assert!(manager
        .get_available_instances(Some(PDRole::Prefill))
        .is_empty());

    let mut isolated = InstanceManager::new("schedule");
    let error = isolated
        .refresh_instances(
            RefreshEvent::Set,
            &[
                instance(1, "prefill", "p"),
                instance(1, "decode", "conflicting-decode"),
            ],
        )
        .expect_err("duplicate ids");
    assert_eq!(error, RefreshError::DuplicateInstanceIds);
    assert!(isolated.get_available_instances(None).is_empty());
}

#[test]
fn unknown_event_name_is_a_noop() {
    let mut manager = InstanceManager::new("schedule");
    let (changed, removed) = manager
        .refresh_instances_by_name("unknown", &[instance(1, "prefill", "p")])
        .expect("ignored");
    assert!(!changed);
    assert!(removed.is_empty());
    assert!(manager.get_available_instances(None).is_empty());
    assert_eq!(RefreshEvent::parse("add"), Some(RefreshEvent::Add));
    assert_eq!(RefreshEvent::parse("del"), Some(RefreshEvent::Del));
    assert_eq!(RefreshEvent::parse("set"), Some(RefreshEvent::Set));
    assert_eq!(RefreshEvent::parse("pause"), Some(RefreshEvent::Pause));
    assert_eq!(RefreshEvent::parse("resume"), Some(RefreshEvent::Resume));
    assert_eq!(RefreshEvent::parse("replace"), None);
    assert_eq!(RefreshEvent::Add.as_str(), "add");
}

#[test]
fn same_job_name_with_new_id_replaces_stale_entry_in_every_pool() {
    for mode in ["available", "unavailable", "paused"] {
        let mut manager = InstanceManager::new("schedule");
        add(&mut manager, &[instance(1, "prefill", "test-prefill")]);
        if mode == "unavailable" {
            assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
        } else if mode == "paused" {
            manager
                .refresh_instances(
                    RefreshEvent::Pause,
                    &[instance(1, "prefill", "test-prefill")],
                )
                .expect("pause");
        }
        add(&mut manager, &[instance(100, "prefill", "test-prefill")]);
        assert_eq!(manager.get_tracked_instance_pool(1), None, "mode={mode}");
        assert_eq!(
            manager.get_tracked_instance_pool(100),
            Some("available"),
            "mode={mode}"
        );
    }
}

#[test]
fn structural_comparison_ignores_runtime_state() {
    let ep = endpoint(1, "10.0.0.1", "8080");
    let mut existing =
        instance_with_endpoints(1, "prefill", "test", one_endpoint("10.0.0.1", ep.clone()));
    existing.gathered_workload = Workload {
        active_tokens: 100.0,
    };
    existing
        .endpoints
        .get_mut("10.0.0.1")
        .expect("pod")
        .get_mut(&1)
        .expect("endpoint")
        .workload = Workload {
        active_tokens: 100.0,
    };
    let new = instance_with_endpoints(1, "prefill", "test", one_endpoint("10.0.0.1", ep));
    assert!(!InstanceManager::instance_needs_update(&existing, &new));

    let mut different_role = new.clone();
    different_role.role = "decode".to_string();
    assert!(InstanceManager::instance_needs_update(
        &existing,
        &different_role
    ));

    let mut different_job = new.clone();
    different_job.job_name = "other".to_string();
    assert!(InstanceManager::instance_needs_update(
        &existing,
        &different_job
    ));

    let different_endpoints = instance_with_endpoints(
        1,
        "prefill",
        "test",
        one_endpoint("10.0.0.2", endpoint(2, "10.0.0.2", "8080")),
    );
    assert!(InstanceManager::instance_needs_update(
        &existing,
        &different_endpoints
    ));

    let mut with_node_manager = new.clone();
    with_node_manager.node_managers = vec![motor_types::NodeManagerInfo {
        pod_ip: "10.0.0.1".to_string(),
        port: "8080".to_string(),
        device_num: 8,
    }];
    assert!(InstanceManager::instance_needs_update(
        &existing,
        &with_node_manager
    ));
}

#[test]
fn set_refreshes_same_id_on_structural_change_and_keeps_aggregate_clean() {
    let mut manager = InstanceManager::new("schedule");
    add(&mut manager, &[instance(1, "prefill", "test-prefill")]);
    let updated = instance_with_endpoints(
        1,
        "prefill",
        "test-prefill",
        one_endpoint("10.0.0.1", endpoint(1, "10.0.0.1", "8080")),
    );
    let (changed, removed) = manager
        .refresh_instances(RefreshEvent::Set, &[updated])
        .expect("SET");
    assert!(changed);
    assert!(removed.is_empty());
    let stored = &manager.get_available_instances(Some(PDRole::Prefill))[&1];
    assert_eq!(stored.endpoints.len(), 1);
    assert_eq!(stored.gathered_workload.active_tokens, 0.0);
    assert_eq!(stored.endpoints["10.0.0.1"][&1].workload.active_tokens, 0.0);
}

#[test]
fn set_no_diff_returns_false_and_keeps_pool() {
    let mut manager = InstanceManager::new("schedule");
    let item = instance(1, "prefill", "p");
    add(&mut manager, &[item.clone()]);
    let (changed, removed) = manager
        .refresh_instances(RefreshEvent::Set, &[item])
        .expect("SET");
    assert!(!changed);
    assert!(removed.is_empty());
    assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
}

#[test]
fn set_moves_unavailable_and_paused_entries_back_to_available() {
    for mode in ["unavailable", "paused"] {
        let mut manager = InstanceManager::new("schedule");
        let item = instance(1, "prefill", "p");
        add(&mut manager, &[item.clone()]);
        if mode == "unavailable" {
            assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
        } else {
            manager
                .refresh_instances(RefreshEvent::Pause, &[item.clone()])
                .expect("pause");
        }
        let (changed, _) = manager
            .refresh_instances(RefreshEvent::Set, &[item])
            .expect("SET");
        assert!(changed, "mode={mode}");
        assert_eq!(
            manager.get_tracked_instance_pool(1),
            Some("available"),
            "mode={mode}"
        );
    }
}

#[test]
fn set_empty_list_clears_pools_and_reports_removed_ids() {
    let mut manager = InstanceManager::new("schedule");
    add(
        &mut manager,
        &[instance(1, "prefill", "p"), instance(2, "decode", "d")],
    );
    let (changed, mut removed) = manager
        .refresh_instances(RefreshEvent::Set, &[])
        .expect("SET empty");
    assert!(changed);
    removed.sort_unstable();
    assert_eq!(removed, vec![1, 2]);
    assert!(manager.get_available_instances(None).is_empty());
}

#[test]
fn set_handles_pod_restart_new_id_same_job_name() {
    let mut manager = InstanceManager::new("schedule");
    add(&mut manager, &[instance(1, "prefill", "test-prefill")]);
    let (changed, _) = manager
        .refresh_instances(
            RefreshEvent::Set,
            &[instance(100, "prefill", "test-prefill")],
        )
        .expect("SET");
    assert!(changed);
    assert_eq!(manager.get_tracked_instance_pool(1), None);
    assert_eq!(manager.get_tracked_instance_pool(100), Some("available"));
}

#[test]
fn pause_and_resume_move_only_available_entries() {
    let mut manager = InstanceManager::new("schedule");
    add(
        &mut manager,
        &[instance(1, "prefill", "p"), instance(2, "decode", "d")],
    );
    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Pause, &[instance(1, "prefill", "p")])
        .expect("pause");
    assert!(changed);
    assert_eq!(manager.get_tracked_instance_pool(1), Some("paused"));
    assert!(manager
        .get_available_instances(Some(PDRole::Prefill))
        .is_empty());

    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Pause, &[instance(1, "prefill", "p")])
        .expect("pause twice");
    assert!(!changed, "already paused is a no-op");

    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Resume, &[instance(1, "prefill", "p")])
        .expect("resume");
    assert!(changed);
    assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));

    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Resume, &[instance(9, "prefill", "missing")])
        .expect("resume missing");
    assert!(!changed);
}

#[test]
fn kv_registration_is_mgmt_only_and_tracks_add_and_set() {
    let recorded = Arc::new(Mutex::new(Recorded::default()));
    let registrar = RecordingRegistrar(Arc::clone(&recorded));
    let mut manager = InstanceManager::with_registrar(TYPE_MGMT, Box::new(registrar));
    add(&mut manager, &[instance(1, "prefill", "p")]);
    let updated = instance_with_endpoints(
        1,
        "prefill",
        "p",
        one_endpoint("10.0.0.1", endpoint(1, "10.0.0.1", "8080")),
    );
    manager
        .refresh_instances(RefreshEvent::Set, &[updated])
        .expect("SET");
    manager
        .refresh_instances(RefreshEvent::Del, &[instance(1, "prefill", "p")])
        .expect("DEL");

    let recorded = recorded.lock().expect("recorded");
    assert_eq!(recorded.registered.first(), Some(&vec![1]));
    assert!(
        recorded.registered.iter().any(|ids| ids == &vec![1]),
        "SET refresh registers the new instance"
    );
    assert_eq!(recorded.unregistered, vec![vec![1]]);

    let mut scheduler_manager = InstanceManager::new("schedule");
    add(&mut scheduler_manager, &[instance(1, "prefill", "p")]);
    let (deleted, _) = scheduler_manager
        .refresh_instances(RefreshEvent::Del, &[instance(1, "prefill", "p")])
        .expect("DEL");
    assert!(deleted);
}

// ---------------------------------------------------------------------------
// instance status response
// ---------------------------------------------------------------------------

#[test]
fn instance_status_response_reports_pools_health_and_breaker_view() {
    let mut manager = InstanceManager::new("schedule");
    let mut active = instance_with_endpoints(
        2,
        "decode",
        "d",
        one_endpoint("10.0.0.2", endpoint(1, "10.0.0.2", "8081")),
    );
    active.status = InsStatus::Active;
    let mut initial = instance(1, "prefill", "p");
    initial.status = InsStatus::Initial;
    add(&mut manager, &[active, initial]);

    let mut breaker = CircuitBreakerManager::default();
    for _ in 0..3 {
        breaker.process_failure(2);
    }

    let response = build_instance_status_response(&manager, Some(&breaker));
    assert_eq!(response.count, 2);
    assert_eq!(response.instances[0].role, "decode");
    assert_eq!(response.instances[1].role, "prefill");
    let decode = &response.instances[0];
    assert_eq!(decode.id, 2);
    assert_eq!(decode.pool, "available");
    assert!(!decode.healthy, "tripped breaker blocks health");
    assert_eq!(decode.circuit_breaker.state, "open");
    assert_eq!(decode.circuit_breaker.trip_count, 1);
    assert_eq!(decode.endpoints.len(), 1);
    assert_eq!(decode.endpoints[0].business_port, "8081");
    assert!(!decode.endpoints[0].headless);
    assert!(!response.instances[1].healthy, "initial is not active");
    assert_eq!(
        response.instances[1].circuit_breaker,
        Default::default(),
        "unknown breaker renders the closed view"
    );

    let no_breaker = build_instance_status_response(&manager, None);
    assert_eq!(no_breaker.instances[0].circuit_breaker.state, "closed");
}

// ---------------------------------------------------------------------------
// pinned endpoint selection
// ---------------------------------------------------------------------------

#[test]
fn pinned_instance_resolution_and_endpoint_rules() {
    let mut manager = InstanceManager::new("schedule");
    let mut pod = BTreeMap::new();
    pod.insert(0, endpoint(0, "10.0.0.1", "8000"));
    pod.insert(1, endpoint(1, "10.0.0.1", "8001"));
    let item = instance_with_endpoints(
        7,
        "prefill",
        "p",
        one_endpoint("10.0.0.1", endpoint(0, "10.0.0.1", "8000")),
    );
    let mut multi = item.clone();
    multi
        .endpoints
        .get_mut("10.0.0.1")
        .expect("pod")
        .extend(pod);
    add(&mut manager, &[multi]);

    let available = manager.get_available_instances(Some(PDRole::Prefill));
    let resolved = resolve_pinned_instance(&available, 7).expect("pinned");
    assert_eq!(resolved.id, 7);
    assert!(resolve_pinned_instance(&available, 99).is_none());

    let mut counters = BTreeMap::new();
    let first =
        select_endpoint_for_instance(resolved, "round_robin", &mut counters, None).expect("first");
    let second =
        select_endpoint_for_instance(resolved, "round_robin", &mut counters, None).expect("second");
    assert_ne!(first.id, second.id, "round-robin cycles endpoints");
    assert_eq!(counters[&7], 0, "counter wraps after two selections");
}

#[test]
fn endpoint_enumeration_respects_multi_endpoint_and_headless_flags() {
    let mut pod = BTreeMap::new();
    pod.insert(0, endpoint(0, "10.0.0.1", "8000"));
    pod.insert(1, endpoint(1, "10.0.0.1", "8001"));
    let mut headless = endpoint(2, "10.0.0.1", "8002");
    headless.headless = true;
    pod.insert(2, headless);
    let mut item = instance_with_endpoints(
        1,
        "prefill",
        "p",
        one_endpoint("10.0.0.1", endpoint(0, "10.0.0.1", "8000")),
    );
    item.endpoints.get_mut("10.0.0.1").expect("pod").extend(pod);

    assert_eq!(all_endpoints(&item, false).len(), 2);
    assert_eq!(all_endpoints(&item, true).len(), 3);

    item.enable_multi_endpoints = false;
    let endpoints = all_endpoints(&item, false);
    assert_eq!(endpoints.len(), 1);
    assert_eq!(endpoints[0].id, 0);
}

#[test]
fn load_balance_picks_min_workload_and_respects_blocked_fallback() {
    let mut low = endpoint(0, "10.0.0.1", "8000");
    low.workload = Workload { active_tokens: 5.0 };
    let mut high = endpoint(1, "10.0.0.1", "8001");
    high.workload = Workload {
        active_tokens: 50.0,
    };
    let mut item = instance_with_endpoints(3, "prefill", "p", one_endpoint("10.0.0.1", low));
    item.endpoints
        .get_mut("10.0.0.1")
        .expect("pod")
        .insert(1, high);

    let mut counters = BTreeMap::new();
    let selected =
        select_endpoint_for_instance(&item, "load_balance", &mut counters, None).expect("selected");
    assert_eq!(selected.id, 0);

    let blocked = |_instance_id: i64| true;
    assert!(
        select_endpoint_for_instance(&item, "load_balance", &mut counters, Some(&blocked))
            .is_none(),
        "blocked instance yields no endpoint"
    );
    assert!(
        select_endpoint_for_instance(&item, "round_robin", &mut counters, Some(&blocked)).is_none()
    );
}
