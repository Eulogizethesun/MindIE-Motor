// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test request_manager`: request id and workload-ledger contract.
//!
//! Expectations are ported from the frozen Python suite
//! `tests/coordinator/core/test_request_manager.py` (tag `python-reference`).

use std::collections::BTreeMap;

use motor_coordinator_domain::request_manager::{RequestIdGenerator, RequestManager, WorkloadKey};
use motor_types::{PDRole, RequestInfo, Workload};

fn request(req_id: &str) -> RequestInfo {
    RequestInfo {
        req_id: req_id.to_string(),
        req_data: serde_json::json!({"test": "data"}),
        req_len: 100,
        token_ids: None,
        api: "/test/api".to_string(),
        entry_api: String::new(),
        recompute_engine_mode: None,
        client_expects_token_ids: false,
        client_expects_chat_shape: false,
        state: Default::default(),
        status: BTreeMap::new(),
        trace_obj: serde_json::Value::Null,
        prompt_tokens_details: serde_json::Value::Null,
        prompt_token_ids: Vec::new(),
        cached_token_ids: Vec::new(),
        scheduling_constraint: None,
        agent_hint_info: serde_json::Value::Null,
    }
}

fn workload(tokens: f64) -> Workload {
    Workload {
        active_tokens: tokens,
    }
}

#[test]
fn request_id_has_the_frozen_structure_and_counter() {
    let mut generator = RequestIdGenerator::default();
    let first = generator.generate(1_691_234_567_890_123, "deadbeef");
    let second = generator.generate(1_691_234_567_890_123, "deadbeef");
    let third = generator.generate(1_691_234_567_890_124, "cafebabe");
    assert_eq!(first.len(), 28);
    assert!(first[..16]
        .chars()
        .all(|character| character.is_ascii_digit()));
    assert_eq!(&first[16..20], "0000");
    assert_eq!(&second[16..20], "0001");
    assert_eq!(&third[16..20], "0000");
    assert_eq!(&first[20..], "deadbeef");
    assert_eq!(&third[..16], "1691234567890124");
}

#[test]
fn request_lifecycle_add_get_delete_and_duplicates() {
    let mut manager = RequestManager::new();
    let id = manager.generate_request_id(1_691_234_567_890_123, "00000000");
    assert!(manager.add_req_info(request(&id)));
    assert!(manager.get_req_info(&id).is_some());
    assert!(!manager.add_req_info(request(&id)));
    assert!(manager.del_req_info(&id).deleted);
    assert!(!manager.del_req_info("non_existent_id").deleted);
    assert!(manager.get_req_info(&id).is_none());
}

#[test]
fn workload_add_get_update_delete_and_duplicate_rejection() {
    let mut manager = RequestManager::new();
    let id = "req-1";
    assert!(manager.add_req_workload(id, PDRole::Prefill, workload(5.0), None, None));
    assert!(!manager.add_req_workload(id, PDRole::Prefill, workload(5.0), None, None));
    assert_eq!(
        manager
            .get_req_workload(id, PDRole::Prefill)
            .map(|workload| workload.active_tokens),
        Some(5.0)
    );
    assert!(manager.update_req_workload(id, PDRole::Prefill, workload(3.0)));
    assert_eq!(
        manager
            .get_req_workload(id, PDRole::Prefill)
            .map(|workload| workload.active_tokens),
        Some(3.0)
    );
    assert!(!manager.update_req_workload(id, PDRole::Decode, workload(1.0)));
    assert!(manager.del_req_workload(id, PDRole::Prefill));
    assert!(manager.get_req_workload(id, PDRole::Prefill).is_none());
    assert!(!manager.del_req_workload(id, PDRole::Prefill));
}

#[test]
fn attempt_keys_are_isolated_from_legacy_keys() {
    let mut manager = RequestManager::new();
    let req_id = "req-attempt";
    assert!(manager.add_req_attempt_workload(
        req_id,
        Some(1),
        PDRole::Prefill,
        workload(3.0),
        Some(1),
        Some(10),
    ));
    assert!(manager.add_req_workload(req_id, PDRole::Decode, workload(5.0), Some(2), Some(20),));
    let mut residuals = manager.pop_residual_workloads(req_id);
    residuals.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(residuals.len(), 2);
    let attempt = residuals
        .iter()
        .find(|(key, _, _)| {
            *key == WorkloadKey::Attempt {
                req_id: req_id.to_string(),
                attempt_seq: 1,
                role: PDRole::Prefill,
            }
        })
        .expect("attempt residual");
    assert_eq!(attempt.2, Some((1, 10)));
    let legacy = residuals
        .iter()
        .find(|(key, _, _)| {
            *key == WorkloadKey::Legacy {
                req_id: req_id.to_string(),
                role: PDRole::Decode,
            }
        })
        .expect("legacy residual");
    assert_eq!(legacy.2, Some((2, 20)));
    assert!(manager.pop_residual_workloads(req_id).is_empty());
}

#[test]
fn deleting_a_request_drops_orphan_workloads() {
    let mut manager = RequestManager::new();
    assert!(manager.add_req_info(request("req-orphan")));
    assert!(manager.add_req_workload("req-orphan", PDRole::Prefill, workload(5.0), None, None,));
    let outcome = manager.del_req_info("req-orphan");
    assert!(outcome.deleted);
    assert_eq!(
        outcome.orphan_workloads,
        vec![WorkloadKey::Legacy {
            req_id: "req-orphan".to_string(),
            role: PDRole::Prefill,
        }]
    );
    assert!(manager
        .get_req_workload("req-orphan", PDRole::Prefill)
        .is_none());
}
