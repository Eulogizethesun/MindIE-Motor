// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p15: router-class selection over topology × circuit breaker × decode
//! co-location, with the frozen Python reference details.
//!
//! Every expectation below is a literal from
//! `motor/coordinator/router/dispatch.py` at tag `python-reference`
//! (`bed3374c`); `fixtures/p15/dispatch_replay.json` replays the same matrix
//! through `motor-conformance`, and is regenerated only by
//! `scripts/gen_p15_fixtures.py` against that tag.

use motor_router::dispatch::{
    decode_colocation_candidate_ids, has_compatible_unblocked_pd_pair,
    has_decode_colocation_candidate, select_router_class, InstanceView, RouterClass,
    SelectionError, Topology, CONCURRENT_ENGINE_SYNC, DECODE_COLOCATION, PREFILL_HANDOFF_DECODE,
};
use motor_types::PDRole;

fn vllm(id: i64, caps: &[&str]) -> InstanceView {
    InstanceView::new(
        id,
        "vllm",
        caps.iter().map(|cap| (*cap).to_string()).collect(),
    )
}

fn sglang(id: i64) -> InstanceView {
    InstanceView::new(id, "sglang", Vec::new())
}

fn sglang_with_caps(id: i64, caps: &[&str]) -> InstanceView {
    InstanceView::new(
        id,
        "sglang",
        caps.iter().map(|cap| (*cap).to_string()).collect(),
    )
}

#[test]
fn compatible_unblocked_pair_selects_unified_pd() {
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode])
        .with_unblocked(PDRole::Prefill, [1])
        .with_unblocked(PDRole::Decode, [2])
        .with_instance(PDRole::Prefill, vllm(1, &[PREFILL_HANDOFF_DECODE]))
        .with_instance(PDRole::Decode, vllm(2, &[PREFILL_HANDOFF_DECODE]));
    let selection = select_router_class(&topology).expect("routable pair");
    assert_eq!(selection.class, RouterClass::UnifiedPd);
    assert_eq!(selection.class.class_name(), "UnifiedPDRouter");
    assert!(selection.trace_error_message.is_none());
    assert!(has_compatible_unblocked_pd_pair(&topology));
}

#[test]
fn decode_colocation_alone_is_not_a_coordination_pair() {
    // Shared capability is only decode_colocation, which is removed from the
    // intersection before the comparison.
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode])
        .with_unblocked(PDRole::Prefill, [1])
        .with_unblocked(PDRole::Decode, [2])
        .with_instance(PDRole::Prefill, vllm(1, &[DECODE_COLOCATION]))
        .with_instance(PDRole::Decode, vllm(2, &[DECODE_COLOCATION]));
    assert!(!has_compatible_unblocked_pd_pair(&topology));
    let selection = select_router_class(&topology).expect("hybrid fallback");
    assert_eq!(selection.class, RouterClass::PdHybrid);
    assert_eq!(
        selection.trace_error_message.as_deref(),
        Some("PD separate service degraded to hybrid: no compatible unblocked P/D pair")
    );
}

#[test]
fn mixed_engine_types_fall_back_to_hybrid() {
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode])
        .with_unblocked(PDRole::Prefill, [1])
        .with_unblocked(PDRole::Decode, [2])
        .with_instance(PDRole::Prefill, vllm(1, &[PREFILL_HANDOFF_DECODE]))
        .with_instance(
            PDRole::Decode,
            sglang_with_caps(2, &[PREFILL_HANDOFF_DECODE]),
        );
    assert!(!has_compatible_unblocked_pd_pair(&topology));
    let selection = select_router_class(&topology).expect("hybrid fallback");
    assert_eq!(selection.class, RouterClass::PdHybrid);
}

#[test]
fn missing_local_view_keeps_the_pair_routable() {
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode])
        .with_unblocked(PDRole::Prefill, [1])
        .with_unblocked(PDRole::Decode, [2]);
    assert!(has_compatible_unblocked_pd_pair(&topology));
    assert_eq!(
        select_router_class(&topology).expect("routable").class,
        RouterClass::UnifiedPd
    );
}

#[test]
fn circuit_broken_pd_pair_degrades_via_union() {
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode, PDRole::Union])
        .with_unblocked(PDRole::Prefill, [])
        .with_unblocked(PDRole::Decode, [])
        .with_unblocked(PDRole::Union, [9])
        .with_instance(PDRole::Union, vllm(9, &[PREFILL_HANDOFF_DECODE]));
    let selection = select_router_class(&topology).expect("union fallback");
    assert_eq!(selection.class, RouterClass::PdHybrid);
    assert_eq!(
        selection.trace_error_message.as_deref(),
        Some("P/D instances are unavailable; falling back to PDHybridRouter via union instances")
    );
}

#[test]
fn decode_colocation_degradation_is_recorded() {
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode])
        .with_unblocked(PDRole::Prefill, [])
        .with_unblocked(PDRole::Decode, [2])
        .with_instance(PDRole::Decode, vllm(2, &[DECODE_COLOCATION]));
    let selection = select_router_class(&topology).expect("decode co-location");
    assert_eq!(selection.class, RouterClass::PdHybrid);
    assert_eq!(selection.route_degradation, Some("decode_co_location"));
    assert_eq!(
        selection.trace_error_message.as_deref(),
        Some("PD separate service degraded to decode co-location")
    );
    assert_eq!(decode_colocation_candidate_ids(&topology), vec![2]);
    assert!(has_decode_colocation_candidate(&topology));
}

#[test]
fn non_vllm_decode_is_not_eligible_for_colocation() {
    let topology = Topology::new()
        .with_roles([PDRole::Decode])
        .with_unblocked(PDRole::Decode, [2])
        .with_instance(PDRole::Decode, sglang(2));
    assert!(decode_colocation_candidate_ids(&topology).is_empty());
}

#[test]
fn no_unblocked_instances_is_the_reference_503() {
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode])
        .with_unblocked(PDRole::Prefill, [])
        .with_unblocked(PDRole::Decode, []);
    let error: SelectionError = select_router_class(&topology).expect_err("no instances");
    assert_eq!(SelectionError::STATUS, 503);
    assert_eq!(
        error.detail,
        "No routable inference topology is currently available: all instances are circuit-broken or absent"
    );
    let body = motor_protocol::http_error::detail_body(&error.detail);
    assert_eq!(
        String::from_utf8(body).expect("utf8"),
        format!(r#"{{"detail":"{}"}}"#, error.detail)
    );
}

#[test]
fn fallback_disabled_without_hybrid_deploy_is_a_503() {
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode])
        .with_unblocked(PDRole::Prefill, [1])
        .with_unblocked(PDRole::Decode, [2])
        .with_instance(PDRole::Prefill, vllm(1, &[PREFILL_HANDOFF_DECODE]))
        .with_instance(
            PDRole::Decode,
            sglang_with_caps(2, &[PREFILL_HANDOFF_DECODE]),
        )
        .with_fallback(false);
    let error = select_router_class(&topology).expect_err("fallback disabled");
    assert_eq!(
        error.detail,
        "PD separate service has no circuit-breaker-available P/D pair and fallback is disabled"
    );

    let no_pd = Topology::new()
        .with_roles([PDRole::Union])
        .with_fallback(false);
    let error = select_router_class(&no_pd).expect_err("fallback disabled");
    assert_eq!(
        error.detail,
        "PD separate service is unavailable and fallback to hybrid is disabled"
    );
}

#[test]
fn hybrid_deploy_allows_union_even_when_fallback_is_disabled() {
    let topology = Topology::new()
        .with_roles([PDRole::Union])
        .with_fallback(false)
        .with_hybrid_deploy(true);
    assert_eq!(
        select_router_class(&topology).expect("hybrid deploy").class,
        RouterClass::PdHybrid
    );
}

#[test]
fn prefill_only_topology_degrades_with_the_prefill_detail() {
    let topology = Topology::new()
        .with_roles([PDRole::Prefill])
        .with_unblocked(PDRole::Prefill, [1]);
    let selection = select_router_class(&topology).expect("prefill only");
    assert_eq!(selection.class, RouterClass::PdHybrid);
    assert_eq!(
        selection.trace_error_message.as_deref(),
        Some("PD separate service degraded to hybrid: only prefill instances available")
    );
}

#[test]
fn trigger_capability_is_not_a_shared_coordination_capability() {
    // `concurrent_engine_sync` is shared by P/D, so the pair is routable.
    let topology = Topology::new()
        .with_roles([PDRole::Prefill, PDRole::Decode])
        .with_unblocked(PDRole::Prefill, [1])
        .with_unblocked(PDRole::Decode, [2])
        .with_instance(PDRole::Prefill, vllm(1, &[CONCURRENT_ENGINE_SYNC]))
        .with_instance(PDRole::Decode, vllm(2, &[CONCURRENT_ENGINE_SYNC]));
    assert!(has_compatible_unblocked_pd_pair(&topology));
}
