// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test refresh_validation`: ADD / SET / DEL / PAUSE / RESUME branch matrix
//! for the p11 instance manager (PLAN.md p11: >=60 cases, including invalid
//! roles and all-or-nothing rejection).
//!
//! Every expected outcome is ported from the frozen Python suite
//! `tests/coordinator/core/test_coordinator_instance_manager.py`.

// One-instance fixtures read better as `&[item.clone()]` than `from_ref`.
#![allow(clippy::cloned_ref_to_slice_refs)]

use std::collections::{BTreeMap, BTreeSet};

use motor_coordinator_domain::instance_manager::{
    InstanceManager, RefreshError, RefreshEvent, UpdateInstanceMode,
};
use motor_coordinator_domain::scheduling::InstanceReadiness;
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

fn with_one_endpoint(mut item: Instance, pod_ip: &str, ep: Endpoint) -> Instance {
    let mut pod = BTreeMap::new();
    pod.insert(ep.id, ep);
    item.endpoints.insert(pod_ip.to_string(), pod);
    item
}

fn add(manager: &mut InstanceManager, instances: &[Instance]) {
    manager
        .refresh_instances(RefreshEvent::Add, instances)
        .expect("ADD must succeed");
}

fn manager_with(instances: &[Instance]) -> InstanceManager {
    let mut manager = InstanceManager::new("schedule");
    add(&mut manager, instances);
    manager
}

fn role_ids(manager: &InstanceManager, role: PDRole) -> BTreeSet<i64> {
    manager
        .get_available_instances(Some(role))
        .keys()
        .copied()
        .collect()
}

// ---------------------------------------------------------------------------
// Case table
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Scenario {
    AddRole(&'static str, &'static str),
    AddDuplicateSame,
    AddConflict(&'static str),
    AddInvalidRole(&'static str),
    AddDuplicateIds,
    AddSameJobNewId(&'static str),
    DelCase(&'static str),
    DelDuplicateIds,
    SetCase(&'static str),
    PauseCase(&'static str),
    ResumeCase(&'static str),
    WorkloadCase(&'static str),
    ReadOnlyCase(&'static str),
}

#[derive(Debug, Clone, Copy)]
struct Case {
    name: &'static str,
    scenario: Scenario,
}

fn cases() -> Vec<Case> {
    use Scenario::{AddConflict, AddDuplicateIds, AddDuplicateSame, AddInvalidRole, AddRole};
    use Scenario::{AddSameJobNewId, DelCase, DelDuplicateIds, PauseCase, ReadOnlyCase};
    use Scenario::{ResumeCase, SetCase, WorkloadCase};
    vec![
        Case {
            name: "add_role_encode",
            scenario: AddRole("encode", "encode"),
        },
        Case {
            name: "add_role_prefill",
            scenario: AddRole("prefill", "prefill"),
        },
        Case {
            name: "add_role_decode",
            scenario: AddRole("decode", "decode"),
        },
        Case {
            name: "add_role_union",
            scenario: AddRole("union", "union"),
        },
        Case {
            name: "add_role_both_alias",
            scenario: AddRole("both", "union"),
        },
        Case {
            name: "add_role_hybrid_alias",
            scenario: AddRole("hybrid", "union"),
        },
        Case {
            name: "add_invalid_role_unknown",
            scenario: AddInvalidRole("unknown_role"),
        },
        Case {
            name: "add_invalid_role_empty",
            scenario: AddInvalidRole(""),
        },
        Case {
            name: "add_duplicate_same_identity",
            scenario: AddDuplicateSame,
        },
        Case {
            name: "add_conflict_role",
            scenario: AddConflict("role"),
        },
        Case {
            name: "add_conflict_job_name",
            scenario: AddConflict("job_name"),
        },
        Case {
            name: "add_conflict_endpoint_ip",
            scenario: AddConflict("endpoint_ip"),
        },
        Case {
            name: "add_conflict_business_port",
            scenario: AddConflict("business_port"),
        },
        Case {
            name: "add_conflict_bootstrap_port",
            scenario: AddConflict("bootstrap_port"),
        },
        Case {
            name: "add_conflict_kv_events_port",
            scenario: AddConflict("kv_events_port"),
        },
        Case {
            name: "add_conflict_kv_replay_port",
            scenario: AddConflict("kv_replay_port"),
        },
        Case {
            name: "add_conflict_headless",
            scenario: AddConflict("headless"),
        },
        Case {
            name: "add_duplicate_ids_request",
            scenario: AddDuplicateIds,
        },
        Case {
            name: "add_same_job_new_id_available",
            scenario: AddSameJobNewId("available"),
        },
        Case {
            name: "add_same_job_new_id_unavailable",
            scenario: AddSameJobNewId("unavailable"),
        },
        Case {
            name: "add_same_job_new_id_paused",
            scenario: AddSameJobNewId("paused"),
        },
        Case {
            name: "del_available",
            scenario: DelCase("available"),
        },
        Case {
            name: "del_unavailable",
            scenario: DelCase("unavailable"),
        },
        Case {
            name: "del_paused",
            scenario: DelCase("paused"),
        },
        Case {
            name: "del_not_found",
            scenario: DelCase("not_found"),
        },
        Case {
            name: "del_identity_mismatch_ip",
            scenario: DelCase("mismatch_ip"),
        },
        Case {
            name: "del_identity_mismatch_port",
            scenario: DelCase("mismatch_port"),
        },
        Case {
            name: "del_identity_mismatch_role",
            scenario: DelCase("mismatch_role"),
        },
        Case {
            name: "del_reordered_ports_accepted",
            scenario: DelCase("reordered"),
        },
        Case {
            name: "del_empty_endpoints_skips_identity",
            scenario: DelCase("empty_endpoints"),
        },
        Case {
            name: "del_duplicate_ids_request",
            scenario: DelDuplicateIds,
        },
        Case {
            name: "set_empty_clears",
            scenario: SetCase("empty_clears"),
        },
        Case {
            name: "set_add_only",
            scenario: SetCase("add_only"),
        },
        Case {
            name: "set_remove_only",
            scenario: SetCase("remove_only"),
        },
        Case {
            name: "set_no_diff",
            scenario: SetCase("no_diff"),
        },
        Case {
            name: "set_same_id_endpoints",
            scenario: SetCase("endpoints"),
        },
        Case {
            name: "set_same_id_role",
            scenario: SetCase("role"),
        },
        Case {
            name: "set_same_id_job_name",
            scenario: SetCase("job_name"),
        },
        Case {
            name: "set_same_id_model_name",
            scenario: SetCase("model_name"),
        },
        Case {
            name: "set_same_id_engine_type",
            scenario: SetCase("engine_type"),
        },
        Case {
            name: "set_same_id_parallel_config",
            scenario: SetCase("parallel_config"),
        },
        Case {
            name: "set_same_id_multi_endpoints",
            scenario: SetCase("multi_endpoints"),
        },
        Case {
            name: "set_same_id_capabilities",
            scenario: SetCase("capabilities"),
        },
        Case {
            name: "set_same_id_node_manager",
            scenario: SetCase("node_manager"),
        },
        Case {
            name: "set_same_id_kv_events_port",
            scenario: SetCase("kv_events"),
        },
        Case {
            name: "set_unavailable_to_available",
            scenario: SetCase("unavailable_to_available"),
        },
        Case {
            name: "set_paused_to_available",
            scenario: SetCase("paused_to_available"),
        },
        Case {
            name: "set_pod_restart_new_id",
            scenario: SetCase("pod_restart"),
        },
        Case {
            name: "set_duplicate_ids",
            scenario: SetCase("duplicate_ids"),
        },
        Case {
            name: "set_invalid_role",
            scenario: SetCase("invalid_role"),
        },
        Case {
            name: "set_empty_payload_empty_pools",
            scenario: SetCase("empty_empty"),
        },
        Case {
            name: "pause_available",
            scenario: PauseCase("available"),
        },
        Case {
            name: "pause_twice",
            scenario: PauseCase("twice"),
        },
        Case {
            name: "pause_not_available",
            scenario: PauseCase("not_available"),
        },
        Case {
            name: "pause_then_set_refresh",
            scenario: PauseCase("then_set"),
        },
        Case {
            name: "pause_resume_roundtrip",
            scenario: PauseCase("roundtrip"),
        },
        Case {
            name: "resume_paused",
            scenario: ResumeCase("paused"),
        },
        Case {
            name: "resume_not_paused",
            scenario: ResumeCase("not_paused"),
        },
        Case {
            name: "resume_invalid_role",
            scenario: ResumeCase("invalid_role"),
        },
        Case {
            name: "workload_add",
            scenario: WorkloadCase("add"),
        },
        Case {
            name: "workload_floor",
            scenario: WorkloadCase("floor"),
        },
        Case {
            name: "workload_sibling_rebuild",
            scenario: WorkloadCase("sibling"),
        },
        Case {
            name: "workload_unknown_instance",
            scenario: WorkloadCase("unknown_instance"),
        },
        Case {
            name: "workload_unknown_endpoint",
            scenario: WorkloadCase("unknown_endpoint"),
        },
        Case {
            name: "get_available_all_roles",
            scenario: ReadOnlyCase("get_all_roles"),
        },
        Case {
            name: "get_available_unknown_role",
            scenario: ReadOnlyCase("get_unknown_role"),
        },
        Case {
            name: "snapshot_all_pools",
            scenario: ReadOnlyCase("snapshot"),
        },
        Case {
            name: "stop_clears",
            scenario: ReadOnlyCase("stop"),
        },
        Case {
            name: "state_available",
            scenario: ReadOnlyCase("state_available"),
        },
        Case {
            name: "state_unavailable",
            scenario: ReadOnlyCase("state_unavailable"),
        },
        Case {
            name: "state_missing",
            scenario: ReadOnlyCase("state_missing"),
        },
        Case {
            name: "delete_unavailable_missing",
            scenario: ReadOnlyCase("delete_unavailable_missing"),
        },
        Case {
            name: "readiness_role_matrix",
            scenario: ReadOnlyCase("readiness_matrix"),
        },
    ]
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

#[test]
fn refresh_validation_matrix_has_at_least_sixty_cases() {
    let cases = cases();
    assert!(
        cases.len() >= 60,
        "p11 requires >=60 refresh cases, got {}",
        cases.len()
    );
    for case in &cases {
        let outcome = std::panic::catch_unwind(|| run(case.scenario));
        assert!(
            outcome.is_ok(),
            "refresh_validation case failed: {}",
            case.name
        );
    }
}

fn run(scenario: Scenario) {
    match scenario {
        Scenario::AddRole(role, canonical) => add_role(role, canonical),
        Scenario::AddDuplicateSame => add_duplicate_same(),
        Scenario::AddConflict(field) => add_conflict(field),
        Scenario::AddInvalidRole(role) => add_invalid_role(role),
        Scenario::AddDuplicateIds => add_duplicate_ids(),
        Scenario::AddSameJobNewId(mode) => add_same_job_new_id(mode),
        Scenario::DelCase(kind) => del_case(kind),
        Scenario::DelDuplicateIds => del_duplicate_ids(),
        Scenario::SetCase(kind) => set_case(kind),
        Scenario::PauseCase(kind) => pause_case(kind),
        Scenario::ResumeCase(kind) => resume_case(kind),
        Scenario::WorkloadCase(kind) => workload_case(kind),
        Scenario::ReadOnlyCase(kind) => read_only_case(kind),
    }
}

fn add_role(role: &str, canonical: &str) {
    let mut manager = InstanceManager::new("schedule");
    let item = instance(1, role, "job");
    let (changed, removed) = manager
        .refresh_instances(RefreshEvent::Add, &[item])
        .expect("ADD");
    assert!(changed);
    assert!(removed.is_empty());
    let parsed = match canonical {
        "encode" => PDRole::Encode,
        "prefill" => PDRole::Prefill,
        "decode" => PDRole::Decode,
        "union" => PDRole::Union,
        _ => unreachable!("canonical role"),
    };
    assert_eq!(role_ids(&manager, parsed), [1].into_iter().collect());
    let expected_readiness = match canonical {
        "encode" => InstanceReadiness::OnlyEncode,
        "prefill" => InstanceReadiness::OnlyPrefill,
        "decode" => InstanceReadiness::OnlyDecode,
        _ => InstanceReadiness::RequiredMet,
    };
    assert_eq!(manager.get_required_instances_status(), expected_readiness);
}

fn add_duplicate_same() {
    let mut manager = InstanceManager::new("schedule");
    let item = instance(1, "prefill", "p");
    add(&mut manager, &[item.clone()]);
    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Add, &[item])
        .expect("duplicate ADD");
    assert!(!changed);
    assert_eq!(manager.get_available_instances(None).len(), 1);
}

fn add_conflict(field: &str) {
    let base = with_one_endpoint(
        instance(1, "prefill", "p"),
        "10.0.0.1",
        endpoint(0, "10.0.0.1", "8000"),
    );
    let mut manager = manager_with(&[base.clone()]);
    let mut conflicting = base.clone();
    match field {
        "role" => conflicting.role = "decode".to_string(),
        "job_name" => conflicting.job_name = "other".to_string(),
        "endpoint_ip" => {
            conflicting.endpoints.clear();
            conflicting =
                with_one_endpoint(conflicting, "10.0.0.1", endpoint(0, "10.0.0.2", "8000"));
        }
        "business_port" => {
            conflicting.endpoints.clear();
            conflicting =
                with_one_endpoint(conflicting, "10.0.0.1", endpoint(0, "10.0.0.1", "8001"));
        }
        "bootstrap_port" => {
            conflicting
                .endpoints
                .get_mut("10.0.0.1")
                .and_then(|pod| pod.get_mut(&0))
                .expect("ep")
                .bootstrap_port = Some(9000);
        }
        "kv_events_port" => {
            conflicting
                .endpoints
                .get_mut("10.0.0.1")
                .and_then(|pod| pod.get_mut(&0))
                .expect("ep")
                .kv_events_port = Some(5557);
        }
        "kv_replay_port" => {
            conflicting
                .endpoints
                .get_mut("10.0.0.1")
                .and_then(|pod| pod.get_mut(&0))
                .expect("ep")
                .kv_replay_port = Some(5558);
        }
        "headless" => {
            conflicting
                .endpoints
                .get_mut("10.0.0.1")
                .and_then(|pod| pod.get_mut(&0))
                .expect("ep")
                .headless = true;
        }
        other => unreachable!("conflict field {other}"),
    }
    let error = manager
        .refresh_instances(RefreshEvent::Add, &[conflicting])
        .expect_err("must reject");
    assert_eq!(error, RefreshError::InstanceIdConflict(1));
    assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
    assert_eq!(
        manager.get_available_instances(Some(PDRole::Prefill)).len(),
        1
    );
}

fn add_invalid_role(role: &str) {
    let mut manager = InstanceManager::new("schedule");
    let error = manager
        .refresh_instances(RefreshEvent::Add, &[instance(1, role, "job")])
        .expect_err("must reject");
    assert_eq!(
        error,
        RefreshError::InvalidRole {
            instance_id: 1,
            role: role.to_string()
        }
    );
    assert!(manager.get_available_instances(None).is_empty());
}

fn add_duplicate_ids() {
    let mut manager = InstanceManager::new("schedule");
    let error = manager
        .refresh_instances(
            RefreshEvent::Add,
            &[instance(1, "prefill", "p"), instance(1, "decode", "d")],
        )
        .expect_err("must reject");
    assert_eq!(error, RefreshError::DuplicateInstanceIds);
    assert!(manager.get_available_instances(None).is_empty());
}

fn add_same_job_new_id(mode: &str) {
    let mut manager = InstanceManager::new("schedule");
    let old = instance(1, "prefill", "test-prefill");
    add(&mut manager, &[old.clone()]);
    match mode {
        "available" => {}
        "unavailable" => {
            assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
        }
        "paused" => {
            manager
                .refresh_instances(RefreshEvent::Pause, &[old])
                .expect("pause");
        }
        other => unreachable!("mode {other}"),
    }
    add(&mut manager, &[instance(100, "prefill", "test-prefill")]);
    assert_eq!(manager.get_tracked_instance_pool(1), None, "mode={mode}");
    assert_eq!(manager.get_tracked_instance_pool(100), Some("available"));
}

fn del_case(kind: &str) {
    match kind {
        "available" | "unavailable" | "paused" | "not_found" | "empty_endpoints" => {
            let mut manager = InstanceManager::new("schedule");
            let item = instance(1, "prefill", "p");
            let mut seeded = false;
            let mut moved = false;
            if kind != "not_found" {
                add(&mut manager, &[item.clone()]);
                seeded = true;
            }
            if kind == "unavailable" {
                assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
                moved = true;
            }
            if kind == "paused" {
                manager
                    .refresh_instances(RefreshEvent::Pause, &[item.clone()])
                    .expect("pause");
                moved = true;
            }
            let (changed, removed) = manager
                .refresh_instances(RefreshEvent::Del, &[item])
                .expect("DEL");
            assert!(removed.is_empty());
            if kind == "not_found" {
                assert!(!changed);
            } else {
                assert!(changed, "kind={kind} seeded={seeded} moved={moved}");
                assert_eq!(manager.get_tracked_instance_pool(1), None);
            }
        }
        "mismatch_ip" | "mismatch_port" | "mismatch_role" => {
            let existing = with_one_endpoint(
                instance(1, "prefill", "p"),
                "10.0.0.1",
                endpoint(0, "10.0.0.1", "8000"),
            );
            let mut manager = manager_with(&[existing.clone()]);
            let mut requested = existing.clone();
            match kind {
                "mismatch_ip" => {
                    requested.endpoints.clear();
                    requested =
                        with_one_endpoint(requested, "10.0.0.1", endpoint(0, "10.0.0.2", "8000"));
                }
                "mismatch_port" => {
                    requested.endpoints.clear();
                    requested =
                        with_one_endpoint(requested, "10.0.0.1", endpoint(0, "10.0.0.1", "9000"));
                }
                _ => requested.role = "decode".to_string(),
            }
            let error = manager
                .refresh_instances(RefreshEvent::Del, &[requested])
                .expect_err("must reject");
            assert_eq!(error, RefreshError::InstanceIdMismatch(1));
            assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
        }
        "reordered" => {
            let mut physical = endpoint(0, "10.0.0.1", "8000");
            physical.id = 0;
            let mut second = endpoint(1, "10.0.0.1", "8001");
            second.id = 1;
            let existing =
                with_one_endpoint(instance(1, "prefill", "p"), "10.0.0.1", physical.clone());
            let mut existing = existing;
            existing
                .endpoints
                .get_mut("10.0.0.1")
                .expect("pod")
                .insert(1, second);
            let mut manager = manager_with(&[existing]);

            let mut reordered_first = endpoint(0, "10.0.0.1", "8001");
            reordered_first.id = 0;
            let mut reordered_second = endpoint(1, "10.0.0.1", "8000");
            reordered_second.id = 1;
            let mut requested = instance(1, "prefill", "p");
            requested.endpoints.insert("10.0.0.1".to_string(), {
                let mut pod = BTreeMap::new();
                pod.insert(0, reordered_first);
                pod.insert(1, reordered_second);
                pod
            });
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Del, &[requested])
                .expect("reordered DEL");
            assert!(changed);
            assert_eq!(manager.get_tracked_instance_pool(1), None);
        }
        other => unreachable!("del kind {other}"),
    }
}

fn del_duplicate_ids() {
    let mut manager = InstanceManager::new("schedule");
    let error = manager
        .refresh_instances(
            RefreshEvent::Del,
            &[instance(1, "prefill", "p"), instance(1, "decode", "d")],
        )
        .expect_err("must reject");
    assert_eq!(error, RefreshError::DuplicateInstanceIds);
}

fn set_case(kind: &str) {
    match kind {
        "empty_clears" => {
            let mut manager =
                manager_with(&[instance(1, "prefill", "p"), instance(2, "decode", "d")]);
            let (changed, mut removed) = manager
                .refresh_instances(RefreshEvent::Set, &[])
                .expect("SET");
            assert!(changed);
            removed.sort_unstable();
            assert_eq!(removed, vec![1, 2]);
            assert!(manager.get_available_instances(None).is_empty());
        }
        "add_only" => {
            let mut manager = InstanceManager::new("schedule");
            let (changed, removed) = manager
                .refresh_instances(RefreshEvent::Set, &[instance(10, "prefill", "p")])
                .expect("SET");
            assert!(changed);
            assert!(removed.is_empty());
            assert_eq!(
                role_ids(&manager, PDRole::Prefill),
                [10].into_iter().collect()
            );
        }
        "remove_only" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            let (changed, removed) = manager
                .refresh_instances(RefreshEvent::Set, &[])
                .expect("SET");
            assert!(changed);
            assert_eq!(removed, vec![1]);
        }
        "no_diff" => {
            let item = instance(1, "prefill", "p");
            let mut manager = manager_with(&[item.clone()]);
            let (changed, removed) = manager
                .refresh_instances(RefreshEvent::Set, &[item])
                .expect("SET");
            assert!(!changed);
            assert!(removed.is_empty());
        }
        "endpoints" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            let updated = with_one_endpoint(
                instance(1, "prefill", "p"),
                "10.0.0.1",
                endpoint(0, "10.0.0.1", "8000"),
            );
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Set, &[updated])
                .expect("SET");
            assert!(changed);
            assert_eq!(
                manager.get_available_instances(Some(PDRole::Prefill))[&1]
                    .endpoints
                    .len(),
                1
            );
        }
        "role" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Set, &[instance(1, "decode", "p")])
                .expect("SET");
            assert!(changed);
            assert!(role_ids(&manager, PDRole::Prefill).is_empty());
            assert_eq!(
                role_ids(&manager, PDRole::Decode),
                [1].into_iter().collect()
            );
        }
        "job_name" => set_field_case("job_name"),
        "model_name" => set_field_case("model_name"),
        "engine_type" => set_field_case("engine_type"),
        "parallel_config" => set_field_case("parallel_config"),
        "multi_endpoints" => set_field_case("multi_endpoints"),
        "capabilities" => set_field_case("capabilities"),
        "node_manager" => set_field_case("node_manager"),
        "kv_events" => set_field_case("kv_events"),
        "unavailable_to_available" => {
            let item = instance(1, "prefill", "p");
            let mut manager = manager_with(&[item.clone()]);
            assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Set, &[item])
                .expect("SET");
            assert!(changed);
            assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
        }
        "paused_to_available" => {
            let item = instance(1, "prefill", "p");
            let mut manager = manager_with(&[item.clone()]);
            manager
                .refresh_instances(RefreshEvent::Pause, &[item.clone()])
                .expect("pause");
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Set, &[item])
                .expect("SET");
            assert!(changed);
            assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
        }
        "pod_restart" => {
            let mut manager = manager_with(&[instance(1, "prefill", "test-prefill")]);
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
        "duplicate_ids" => {
            let mut manager = InstanceManager::new("schedule");
            let error = manager
                .refresh_instances(
                    RefreshEvent::Set,
                    &[
                        instance(1, "prefill", "p"),
                        instance(1, "decode", "conflicting-decode"),
                    ],
                )
                .expect_err("must reject");
            assert_eq!(error, RefreshError::DuplicateInstanceIds);
            assert!(manager.get_available_instances(None).is_empty());
        }
        "invalid_role" => {
            let mut manager = InstanceManager::new("schedule");
            let error = manager
                .refresh_instances(RefreshEvent::Set, &[instance(1, "bogus", "p")])
                .expect_err("must reject");
            assert_eq!(
                error,
                RefreshError::InvalidRole {
                    instance_id: 1,
                    role: "bogus".to_string()
                }
            );
        }
        "empty_empty" => {
            let mut manager = InstanceManager::new("schedule");
            let (changed, removed) = manager
                .refresh_instances(RefreshEvent::Set, &[])
                .expect("SET");
            assert!(!changed);
            assert!(removed.is_empty());
        }
        other => unreachable!("set kind {other}"),
    }
}

fn set_field_case(field: &str) {
    let base = with_one_endpoint(
        instance(1, "prefill", "p"),
        "10.0.0.1",
        endpoint(0, "10.0.0.1", "8000"),
    );
    let mut manager = manager_with(&[base.clone()]);
    let mut updated = base.clone();
    match field {
        "job_name" => updated.job_name = "renamed".to_string(),
        "model_name" => updated.model_name = "renamed-model".to_string(),
        "engine_type" => updated.engine_type = Some("vllm".to_string()),
        "parallel_config" => {
            updated.parallel_config = Some(motor_types::ParallelConfig::new(
                2, 1, 1, None, 1, None, None, 29500, false,
            ));
        }
        "multi_endpoints" => updated.enable_multi_endpoints = false,
        "capabilities" => updated.dispatch_capabilities = vec!["decode_colocation".to_string()],
        "node_manager" => {
            updated.node_managers = vec![motor_types::NodeManagerInfo {
                pod_ip: "10.0.0.1".to_string(),
                port: "8080".to_string(),
                device_num: 8,
            }];
        }
        "kv_events" => {
            updated
                .endpoints
                .get_mut("10.0.0.1")
                .and_then(|pod| pod.get_mut(&0))
                .expect("ep")
                .kv_events_port = Some(5557);
        }
        other => unreachable!("set field {other}"),
    }
    let (changed, _) = manager
        .refresh_instances(RefreshEvent::Set, &[updated])
        .expect("SET");
    assert!(changed, "field {field} must trigger refresh");
    let stored = &manager.get_available_instances(Some(PDRole::Prefill))[&1];
    match field {
        "job_name" => assert_eq!(stored.job_name, "renamed"),
        "model_name" => assert_eq!(stored.model_name, "renamed-model"),
        "engine_type" => assert_eq!(stored.engine_type.as_deref(), Some("vllm")),
        "parallel_config" => assert_eq!(
            stored.parallel_config.as_ref().map(|config| config.dp_size),
            Some(2)
        ),
        "multi_endpoints" => assert!(!stored.enable_multi_endpoints),
        "capabilities" => assert_eq!(
            stored.dispatch_capabilities,
            vec!["decode_colocation".to_string()]
        ),
        "node_manager" => assert_eq!(stored.node_managers.len(), 1),
        "kv_events" => assert_eq!(stored.endpoints["10.0.0.1"][&0].kv_events_port, Some(5557)),
        other => unreachable!("set field {other}"),
    }
}

fn pause_case(kind: &str) {
    match kind {
        "available" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Pause, &[instance(1, "prefill", "p")])
                .expect("pause");
            assert!(changed);
            assert_eq!(manager.get_tracked_instance_pool(1), Some("paused"));
            assert!(role_ids(&manager, PDRole::Prefill).is_empty());
        }
        "twice" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            manager
                .refresh_instances(RefreshEvent::Pause, &[instance(1, "prefill", "p")])
                .expect("pause");
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Pause, &[instance(1, "prefill", "p")])
                .expect("pause twice");
            assert!(!changed);
        }
        "not_available" => {
            let mut manager = InstanceManager::new("schedule");
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Pause, &[instance(9, "prefill", "missing")])
                .expect("pause");
            assert!(!changed);
            assert_eq!(manager.get_tracked_instance_pool(9), None);
        }
        "then_set" => {
            let item = instance(1, "prefill", "p");
            let mut manager = manager_with(&[item.clone()]);
            manager
                .refresh_instances(RefreshEvent::Pause, &[item.clone()])
                .expect("pause");
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Set, &[item])
                .expect("SET");
            assert!(changed);
            assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
        }
        "roundtrip" => {
            let item = instance(1, "prefill", "p");
            let mut manager = manager_with(&[item.clone()]);
            manager
                .refresh_instances(RefreshEvent::Pause, &[item.clone()])
                .expect("pause");
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Resume, &[item])
                .expect("resume");
            assert!(changed);
            assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
        }
        other => unreachable!("pause kind {other}"),
    }
}

fn resume_case(kind: &str) {
    match kind {
        "paused" => {
            let item = instance(1, "prefill", "p");
            let mut manager = manager_with(&[item.clone()]);
            manager
                .refresh_instances(RefreshEvent::Pause, &[item.clone()])
                .expect("pause");
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Resume, &[item])
                .expect("resume");
            assert!(changed);
            assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
        }
        "not_paused" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            let (changed, _) = manager
                .refresh_instances(RefreshEvent::Resume, &[instance(1, "prefill", "p")])
                .expect("resume");
            assert!(!changed);
        }
        "invalid_role" => {
            let item = instance(1, "prefill", "p");
            let mut manager = manager_with(&[item.clone()]);
            manager
                .refresh_instances(RefreshEvent::Pause, &[item])
                .expect("pause");
            let error = manager
                .refresh_instances(RefreshEvent::Resume, &[instance(1, "bogus", "p")])
                .expect_err("must reject");
            assert_eq!(
                error,
                RefreshError::InvalidRole {
                    instance_id: 1,
                    role: "bogus".to_string()
                }
            );
            assert_eq!(manager.get_tracked_instance_pool(1), Some("paused"));
        }
        other => unreachable!("resume kind {other}"),
    }
}

fn workload_case(kind: &str) {
    match kind {
        "add" => {
            let item = with_one_endpoint(
                instance(1, "prefill", "p"),
                "127.0.0.1",
                endpoint(1, "127.0.0.1", "8080"),
            );
            let mut manager = manager_with(&[item]);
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
            assert_eq!(
                manager.get_available_instances(Some(PDRole::Prefill))[&1]
                    .gathered_workload
                    .active_tokens,
                10.0
            );
        }
        "floor" => {
            let item = with_one_endpoint(
                instance(1, "prefill", "p"),
                "127.0.0.1",
                endpoint(1, "127.0.0.1", "8080"),
            );
            let mut manager = manager_with(&[item]);
            manager.update_instance_workload(
                1,
                1,
                &Workload {
                    active_tokens: 10.0,
                },
            );
            let (_, workload) = manager.update_instance_workload_sync(
                1,
                1,
                &Workload {
                    active_tokens: -30.0,
                },
            );
            assert_eq!(workload, Some(Workload::default()));
            assert_eq!(
                manager.get_available_instances(Some(PDRole::Prefill))[&1]
                    .gathered_workload
                    .active_tokens,
                0.0
            );
        }
        "sibling" => {
            let mut item = with_one_endpoint(
                instance(1, "prefill", "p"),
                "127.0.0.1",
                endpoint(1, "127.0.0.1", "8080"),
            );
            item.endpoints.insert("127.0.0.2".to_string(), {
                let mut pod = BTreeMap::new();
                pod.insert(2, endpoint(2, "127.0.0.2", "8080"));
                pod
            });
            let mut manager = manager_with(&[item]);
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
            manager.update_instance_workload(
                1,
                1,
                &Workload {
                    active_tokens: -150.0,
                },
            );
            assert_eq!(
                manager.get_endpoint_workload_sync(1, 1).1,
                Some(Workload::default())
            );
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
        "unknown_instance" => {
            let mut manager = InstanceManager::new("schedule");
            assert_eq!(
                manager.update_instance_workload_sync(999, 1, &Workload::default()),
                (None, None)
            );
        }
        "unknown_endpoint" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            assert_eq!(
                manager.update_instance_workload_sync(1, 1, &Workload::default()),
                (None, None)
            );
            assert_eq!(manager.get_endpoint_workload_sync(1, 1), (None, None));
        }
        other => unreachable!("workload kind {other}"),
    }
}

fn read_only_case(kind: &str) {
    match kind {
        "get_all_roles" => {
            let manager = manager_with(&[
                instance(1, "encode", "e"),
                instance(2, "prefill", "p"),
                instance(3, "decode", "d"),
                instance(4, "union", "u"),
            ]);
            assert_eq!(manager.get_available_instances(None).len(), 4);
            for (role, expected) in [
                (PDRole::Encode, 1),
                (PDRole::Prefill, 2),
                (PDRole::Decode, 3),
                (PDRole::Union, 4),
            ] {
                assert_eq!(role_ids(&manager, role), [expected].into_iter().collect());
            }
        }
        "get_unknown_role" => {
            let manager = manager_with(&[instance(1, "prefill", "p")]);
            assert!(manager
                .get_available_instances_by_role("unknown")
                .is_empty());
        }
        "snapshot" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            add(&mut manager, &[instance(2, "decode", "d")]);
            assert!(manager.update_instance_state(2, UpdateInstanceMode::Unavailable));
            add(&mut manager, &[instance(3, "union", "u")]);
            manager
                .refresh_instances(RefreshEvent::Pause, &[instance(3, "union", "u")])
                .expect("pause");
            let snapshot: BTreeSet<i64> = manager
                .snapshot_instances()
                .iter()
                .map(|item| item.id)
                .collect();
            assert_eq!(snapshot, [1, 2, 3].into_iter().collect());
        }
        "stop" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            assert!(manager.has_required_instances());
            manager.stop();
            assert!(!manager.has_required_instances());
            assert!(manager.get_available_instances(None).is_empty());
            assert!(manager.get_all_instances().0.is_empty());
        }
        "state_available" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
            assert!(manager.update_instance_state(1, UpdateInstanceMode::Available));
            assert_eq!(manager.get_tracked_instance_pool(1), Some("available"));
            assert!(!manager.update_instance_state(1, UpdateInstanceMode::Available));
        }
        "state_unavailable" => {
            let mut manager = manager_with(&[instance(1, "prefill", "p")]);
            assert!(manager.update_instance_state(1, UpdateInstanceMode::Unavailable));
            assert_eq!(manager.get_tracked_instance_pool(1), Some("unavailable"));
            assert!(role_ids(&manager, PDRole::Prefill).is_empty());
        }
        "state_missing" => {
            let mut manager = InstanceManager::new("schedule");
            assert!(!manager.update_instance_state(9, UpdateInstanceMode::Available));
            assert!(!manager.update_instance_state(9, UpdateInstanceMode::Unavailable));
        }
        "delete_unavailable_missing" => {
            let mut manager = InstanceManager::new("schedule");
            assert!(!manager.delete_unavailable_instance(9));
        }
        "readiness_matrix" => {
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
            ];
            for (instances, expected) in cases {
                let mut manager = InstanceManager::new("schedule");
                add(&mut manager, &instances);
                assert_eq!(manager.get_required_instances_status(), expected);
            }
        }
        other => unreachable!("read-only kind {other}"),
    }
}
