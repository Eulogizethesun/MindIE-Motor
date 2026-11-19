// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Pure half of `strategies/unified_pd.py` (p15 batches 1 and 2).
//!
//! Two decisions drive the unified P/D path:
//!
//! * cluster detection — unblocked vLLM P/D instances are either all
//!   handoff-capable or all trigger/layerwise-capable; mixing them is a 503;
//! * per-attempt coordination mode — adapters default to handoff/bootstrap,
//!   but trigger mode requires a Decode resource, so a Trigger cluster detected
//!   without one is a 503 rather than a late `RuntimeError`.
//!
//! The streaming/non-streaming attempt executors stay in p17 (they need the
//! coordinator binary and the async HTTP client).

use std::collections::BTreeSet;

use motor_types::PDRole;

use crate::adapters::pd_protocol::{Adapter, CoordinationMode};
use crate::dispatch::{
    InstanceView, Topology, CONCURRENT_ENGINE_SYNC, DECODE_COLOCATION, PREFILL_HANDOFF_DECODE,
};

/// `_pd_cluster_uses_trigger` / `_detect_vllm_trigger_cluster`.
///
/// # Errors
///
/// Returns the reference `HTTPException(503)` detail when the cluster mixes
/// handoff and trigger/layerwise vLLM instances.
pub fn detect_vllm_trigger_cluster(
    prefill: &[InstanceView],
    decode: &[InstanceView],
) -> Result<bool, String> {
    let mut combined = vllm_dispatch_plans(prefill);
    combined.extend(vllm_dispatch_plans(decode));
    if combined.is_empty() {
        return Ok(false);
    }
    let trigger = combined.contains(CONCURRENT_ENGINE_SYNC);
    let handoff = combined.contains(PREFILL_HANDOFF_DECODE);
    if trigger && handoff {
        return Err(
            "Mixed vLLM handoff and layerwise/trigger P/D instances are not supported".to_string(),
        );
    }
    Ok(trigger)
}

/// `_vllm_dispatch_plans`: one plan token per unblocked vLLM instance.
///
/// Trigger/layerwise instances advertise `concurrent_engine_sync`; every other
/// vLLM instance is treated as handoff.
#[must_use]
pub fn vllm_dispatch_plans(instances: &[InstanceView]) -> BTreeSet<&'static str> {
    let mut plans = BTreeSet::new();
    for instance in instances {
        if instance.engine_type.trim().to_lowercase() != "vllm" {
            continue;
        }
        if instance
            .dispatch_capabilities
            .iter()
            .any(|capability| capability == CONCURRENT_ENGINE_SYNC)
        {
            plans.insert(CONCURRENT_ENGINE_SYNC);
        } else {
            plans.insert(PREFILL_HANDOFF_DECODE);
        }
    }
    plans
}

/// Wire-shape inputs for `_select_coordination_mode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordinationInput {
    /// `ADAPTERS[engine_type]`; unknown engine types cannot route.
    pub adapter: Adapter,
    /// Prefill engine type (trimmed/lowercased comparison happens here).
    pub prefill_engine_type: Option<String>,
    /// Decode engine type.
    pub decode_engine_type: Option<String>,
    /// Cluster detection result (`_pd_uses_trigger`); `None` means not run.
    pub pd_uses_trigger: Option<bool>,
    /// `dispatch_capabilities` of the selected resource.
    pub selected_capabilities: Vec<String>,
    /// Whether a decode resource exists.
    pub has_decode_resource: bool,
    /// Whether a prefill resource exists.
    pub has_prefill_resource: bool,
}

/// `_select_coordination_mode` from `unified_pd.py`.
///
/// # Errors
///
/// * bootstrap without a decode instance — `RuntimeError` in the reference;
/// * P/D engine types that differ — `RuntimeError`;
/// * trigger selected without a decode resource — `HTTPException(503)`.
///
/// The `RuntimeError` branches are surfaced as plain messages so the caller can
/// decide how to render them (the reference lets them reach the generic 500).
pub fn select_coordination_mode(
    input: &CoordinationInput,
) -> Result<CoordinationMode, CoordinationError> {
    let adapter = input.adapter;
    if adapter.coordination_mode() == CoordinationMode::Bootstrap {
        if !input.has_decode_resource {
            return Err(CoordinationError::Runtime(format!(
                "{} bootstrap requires a decode instance",
                adapter.engine_type()
            )));
        }
        if input.has_prefill_resource {
            ensure_engine_types_match(adapter, input.decode_engine_type.as_deref())?;
        }
        return Ok(CoordinationMode::Bootstrap);
    }
    if input.pd_uses_trigger == Some(true) {
        return require_trigger_decode(input.has_decode_resource);
    }
    if input
        .selected_capabilities
        .iter()
        .any(|capability| capability == CONCURRENT_ENGINE_SYNC)
    {
        return require_trigger_decode(input.has_decode_resource);
    }
    if input.has_decode_resource && input.has_prefill_resource {
        ensure_engine_types_match(adapter, input.decode_engine_type.as_deref())?;
    }
    Ok(adapter.coordination_mode())
}

/// `_require_trigger_decode`.
///
/// # Errors
///
/// Returns the reference 503 detail when trigger mode has no Decode resource.
pub fn require_trigger_decode(
    has_decode_resource: bool,
) -> Result<CoordinationMode, CoordinationError> {
    if !has_decode_resource {
        return Err(CoordinationError::ServiceUnavailable(
            "Trigger P/D requires a decode instance; cluster detection and \
allocated instance capabilities are inconsistent"
                .to_string(),
        ));
    }
    Ok(CoordinationMode::Trigger)
}

fn ensure_engine_types_match(
    adapter: Adapter,
    decode_engine_type: Option<&str>,
) -> Result<(), CoordinationError> {
    let Some(decode_engine_type) = decode_engine_type else {
        return Err(CoordinationError::Runtime(format!(
            "P/D engine types must match: prefill={}, decode=None",
            adapter.engine_type()
        )));
    };
    if decode_engine_type.trim().to_lowercase() != adapter.engine_type() {
        // Python `{value!r}` uses single quotes for strings.
        return Err(CoordinationError::Runtime(format!(
            "P/D engine types must match: prefill={}, decode='{decode_engine_type}'",
            adapter.engine_type()
        )));
    }
    Ok(())
}

/// Coordination selection failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinationError {
    /// The reference raises `RuntimeError` (surfaced as a generic 500).
    Runtime(String),
    /// The reference raises `HTTPException(503, detail)`.
    ServiceUnavailable(String),
}

impl CoordinationError {
    /// HTTP status the reference would produce for this branch.
    #[must_use]
    pub const fn status(&self) -> u16 {
        match self {
            Self::Runtime(_) => 500,
            Self::ServiceUnavailable(_) => 503,
        }
    }

    /// Error detail / message.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Runtime(message) | Self::ServiceUnavailable(message) => message,
        }
    }
}

impl std::fmt::Display for CoordinationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for CoordinationError {}

/// `_should_defer_decode_allocation`: handoff adapters allocate Decode only
/// after prefill completes.
#[must_use]
pub fn should_defer_decode_allocation(engine_type: &str) -> bool {
    Adapter::from_engine_type(&engine_type.trim().to_lowercase())
        .is_some_and(|adapter| adapter.coordination_mode() == CoordinationMode::Handoff)
}

/// `_ensure_trigger_metaserver`: polling the configured metaserver port.
///
/// # Errors
///
/// Returns the reference 503 detail for a missing or non-positive port.
pub fn ensure_trigger_metaserver(worker_metaserver_port: Option<i64>) -> Result<i64, String> {
    match worker_metaserver_port {
        Some(port) if port > 0 => Ok(port),
        _ => Err(
            "layerwise/trigger PD requires inference_workers_config.worker_metaserver_base_port > 0"
                .to_string(),
        ),
    }
}

/// `_trigger_metaserver_url` callback shape (host must be concrete).
///
/// # Errors
///
/// Returns the reference 503 detail when the advertised host is unspecified.
pub fn trigger_metaserver_url(host: &str, port: i64, attempt_seq: u32) -> Result<String, String> {
    let trimmed = host.trim();
    if trimmed.is_empty() || trimmed == "0.0.0.0" || trimmed == "::" || trimmed == "[::]" {
        return Err(
            "Trigger metaserver requires POD_IP or a concrete coordinator_api_host".to_string(),
        );
    }
    let host = if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]")
    } else {
        trimmed.to_string()
    };
    Ok(format!(
        "http://{host}:{port}/v1/metaserver?attempt={attempt_seq}"
    ))
}

/// Cluster-level trigger detection over a topology (P/D local views).
///
/// # Errors
///
/// Propagates the mixed-cluster 503 from [`detect_vllm_trigger_cluster`].
pub fn topology_uses_trigger(topology: &Topology) -> Result<bool, String> {
    let empty: Vec<InstanceView> = Vec::new();
    let prefill = topology
        .local_instances
        .as_ref()
        .map(|table| table.get(&PDRole::Prefill).cloned().unwrap_or_default())
        .unwrap_or(empty);
    let decode = topology
        .local_instances
        .as_ref()
        .map(|table| table.get(&PDRole::Decode).cloned().unwrap_or_default())
        .unwrap_or_default();
    detect_vllm_trigger_cluster(&prefill, &decode)
}

/// Capability helpers shared with the tuned capability matrix.
#[must_use]
pub fn is_decode_colocation_capability(capability: &str) -> bool {
    capability == DECODE_COLOCATION
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vllm(id: i64, caps: &[&str]) -> InstanceView {
        InstanceView::new(
            id,
            "vllm",
            caps.iter().map(|cap| (*cap).to_string()).collect(),
        )
    }

    #[test]
    fn mixed_clusters_are_rejected() {
        let prefill = vec![vllm(1, &[CONCURRENT_ENGINE_SYNC])];
        let decode = vec![vllm(2, &[])];
        let error = detect_vllm_trigger_cluster(&prefill, &decode).expect_err("mixed");
        assert!(error.contains("Mixed vLLM handoff"));
    }

    #[test]
    fn trigger_requires_a_decode_resource() {
        let error = require_trigger_decode(false).expect_err("missing decode");
        assert_eq!(error.status(), 503);
    }

    #[test]
    fn handoff_engine_defers_decode_allocation() {
        assert!(should_defer_decode_allocation("vllm"));
        assert!(should_defer_decode_allocation(" VLLM "));
        assert!(!should_defer_decode_allocation("sglang"));
        assert!(!should_defer_decode_allocation("unknown"));
    }
}
