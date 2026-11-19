// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p15 batch 2: coordination-mode selection.
//!
//! HANDOFF / BOOTSTRAP / TRIGGER selection, mixed-cluster rejection and the
//! Trigger-without-Decode 503, mirroring `UnifiedPDRouter._select_coordination_mode`
//! and `_detect_vllm_trigger_cluster`.

use motor_router::adapters::pd_protocol::{Adapter, CoordinationMode};
use motor_router::dispatch::Topology;
use motor_router::dispatch::{InstanceView, CONCURRENT_ENGINE_SYNC, PREFILL_HANDOFF_DECODE};
use motor_router::strategies::unified_pd::{
    detect_vllm_trigger_cluster, ensure_trigger_metaserver, select_coordination_mode,
    should_defer_decode_allocation, topology_uses_trigger, trigger_metaserver_url,
    vllm_dispatch_plans, CoordinationError, CoordinationInput,
};
use motor_types::PDRole;

fn vllm(id: i64, caps: &[&str]) -> InstanceView {
    InstanceView::new(
        id,
        "vllm",
        caps.iter().map(|cap| (*cap).to_string()).collect(),
    )
}

fn input(adapter: Adapter) -> CoordinationInput {
    CoordinationInput {
        adapter,
        prefill_engine_type: Some(adapter.engine_type().to_string()),
        decode_engine_type: Some(adapter.engine_type().to_string()),
        pd_uses_trigger: None,
        selected_capabilities: Vec::new(),
        has_decode_resource: true,
        has_prefill_resource: true,
    }
}

#[test]
fn vllm_defaults_to_handoff() {
    let mode = select_coordination_mode(&input(Adapter::Vllm)).expect("handoff");
    assert_eq!(mode, CoordinationMode::Handoff);
}

#[test]
fn sglang_defaults_to_bootstrap() {
    let mode = select_coordination_mode(&input(Adapter::Sglang)).expect("bootstrap");
    assert_eq!(mode, CoordinationMode::Bootstrap);
}

#[test]
fn bootstrap_without_decode_is_a_runtime_error() {
    let mut request = input(Adapter::Sglang);
    request.has_decode_resource = false;
    let error = select_coordination_mode(&request).expect_err("no decode");
    assert_eq!(
        error,
        CoordinationError::Runtime("sglang bootstrap requires a decode instance".to_string())
    );
    assert_eq!(error.status(), 500);
}

#[test]
fn hybrid_cluster_detection_selects_trigger() {
    let mut request = input(Adapter::Vllm);
    request.pd_uses_trigger = Some(true);
    assert_eq!(
        select_coordination_mode(&request).expect("trigger"),
        CoordinationMode::Trigger
    );
}

#[test]
fn allocated_trigger_capability_selects_trigger() {
    let mut request = input(Adapter::Vllm);
    request.selected_capabilities = vec![CONCURRENT_ENGINE_SYNC.to_string()];
    assert_eq!(
        select_coordination_mode(&request).expect("trigger"),
        CoordinationMode::Trigger
    );
}

#[test]
fn trigger_without_decode_is_the_reference_503() {
    let mut request = input(Adapter::Vllm);
    request.pd_uses_trigger = Some(true);
    request.has_decode_resource = false;
    let error = select_coordination_mode(&request).expect_err("trigger without decode");
    assert_eq!(error.status(), 503);
    assert_eq!(
        error.message(),
        "Trigger P/D requires a decode instance; cluster detection and allocated instance \
capabilities are inconsistent"
    );
}

#[test]
fn mismatched_engine_types_are_a_runtime_error() {
    let mut request = input(Adapter::Vllm);
    request.decode_engine_type = Some("sglang".to_string());
    let error = select_coordination_mode(&request).expect_err("mismatch");
    assert_eq!(error.status(), 500);
    assert!(error.message().starts_with("P/D engine types must match"));
}

#[test]
fn mixed_trigger_and_handoff_clusters_are_rejected() {
    let prefill = vec![vllm(1, &[CONCURRENT_ENGINE_SYNC])];
    let decode = vec![vllm(2, &[PREFILL_HANDOFF_DECODE])];
    let error = detect_vllm_trigger_cluster(&prefill, &decode).expect_err("mixed");
    assert_eq!(
        error,
        "Mixed vLLM handoff and layerwise/trigger P/D instances are not supported"
    );
}

#[test]
fn non_vllm_instances_do_not_contribute_a_plan() {
    let plans = vllm_dispatch_plans(&[InstanceView::new(1, "sglang", vec![])]);
    assert!(plans.is_empty());
    let plans = vllm_dispatch_plans(&[vllm(2, &[])]);
    assert_eq!(
        plans.into_iter().collect::<Vec<_>>(),
        vec![PREFILL_HANDOFF_DECODE]
    );
}

#[test]
fn topology_detection_uses_local_views() {
    let topology = Topology::new()
        .with_instance(PDRole::Prefill, vllm(1, &[CONCURRENT_ENGINE_SYNC]))
        .with_instance(PDRole::Decode, vllm(2, &[CONCURRENT_ENGINE_SYNC]));
    assert!(topology_uses_trigger(&topology).expect("trigger cluster"));
}

#[test]
fn decode_allocation_deferral_follows_the_adapter() {
    assert!(should_defer_decode_allocation("vllm"));
    assert!(should_defer_decode_allocation(" VLLM "));
    assert!(!should_defer_decode_allocation("sglang"));
}

#[test]
fn metaserver_configuration_guards() {
    assert_eq!(ensure_trigger_metaserver(Some(9)).expect("port"), 9);
    assert!(ensure_trigger_metaserver(None).is_err());
    assert!(ensure_trigger_metaserver(Some(0)).is_err());
    assert_eq!(
        trigger_metaserver_url("10.0.0.1", 8080, 2).expect("url"),
        "http://10.0.0.1:8080/v1/metaserver?attempt=2"
    );
    assert!(trigger_metaserver_url("0.0.0.0", 8080, 2).is_err());
    assert!(trigger_metaserver_url("::", 8080, 2).is_err());
    assert_eq!(
        trigger_metaserver_url("fd00::1", 8080, 2).expect("ipv6 url"),
        "http://[fd00::1]:8080/v1/metaserver?attempt=2"
    );
}
