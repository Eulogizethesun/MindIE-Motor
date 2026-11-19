// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Coordinator router-class selection (PLAN §p15 batch 1).
//!
//! Ports `dispatch.select_router_class` and the private helpers it uses from
//! `motor/coordinator/router/dispatch.py`:
//!
//! * `_has_compatible_unblocked_pd_pair` — a P/D pair is routable only when both
//!   roles have unblocked instances, both are visible locally, and the engine
//!   types plus a shared coordination capability (minus `decode_colocation`)
//!   line up;
//! * `has_decode_colocation_candidate` — an unblocked Decode instance may serve
//!   a bare local request only when it is a vLLM instance that advertises the
//!   `decode_colocation` capability;
//! * the hybrid-fallback gate — with fallback disabled and no hybrid deployment
//!   the request is rejected with the reference 503 detail instead of silently
//!   degrading.
//!
//! The function is pure: every scheduler RPC becomes a field on [`Topology`].
//! `Some` means "the reference scheduler exposes this method"; `None` means it
//! does not, which the reference treats as permissive.

use std::collections::{BTreeMap, BTreeSet};

use motor_types::{DispatchPlan, PDRole};

/// Decode co-location capability advertised by eligible vLLM Decode instances.
pub const DECODE_COLOCATION: &str = DispatchPlan::DecodeColocation.as_str();
/// Trigger / layerwise coordination capability.
pub const CONCURRENT_ENGINE_SYNC: &str = DispatchPlan::ConcurrentEngineSync.as_str();
/// Handoff (vLLM CPCD-style) coordination capability.
pub const PREFILL_HANDOFF_DECODE: &str = DispatchPlan::PrefillHandoffDecode.as_str();

/// One locally known instance, reduced to the fields router selection reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceView {
    /// Instance id (`Instance.id`).
    pub id: i64,
    /// `Instance.engine_type`; compared trimmed and lowercase.
    pub engine_type: String,
    /// `Instance.dispatch_capabilities`.
    pub dispatch_capabilities: Vec<String>,
}

impl InstanceView {
    /// Build a view from the wire fields.
    #[must_use]
    pub fn new(id: i64, engine_type: impl Into<String>, capabilities: Vec<String>) -> Self {
        Self {
            id,
            engine_type: engine_type.into(),
            dispatch_capabilities: capabilities,
        }
    }

    fn normalized_engine_type(&self) -> String {
        self.engine_type.trim().to_lowercase()
    }

    fn capabilities(&self) -> BTreeSet<&str> {
        self.dispatch_capabilities
            .iter()
            .map(String::as_str)
            .collect()
    }
}

/// Everything router selection needs from the live scheduler.
///
/// * `roles` — `get_available_instance_roles()`;
/// * `unblocked` — `get_unblocked_instances(role)`, absent when the scheduler
///   has no such method (the reference then treats the role as unblocked);
/// * `local_instances` — `get_local_instances(role)`, absent when the scheduler
///   exposes no local view;
/// * `hybrid_deploy` — `deploy_config.hybrid_instances_num is not None`;
/// * `fallback_enabled` — `scheduler_config.enable_pd_separation_fallback_to_hybrid`
///   (defaults to `true`).
#[derive(Debug, Clone, Default)]
pub struct Topology {
    /// Roles with at least one available instance.
    pub roles: BTreeSet<PDRole>,
    /// Unblocked instance ids by role; `None` = the scheduler has no
    /// `get_unblocked_instances`.
    pub unblocked: Option<BTreeMap<PDRole, Vec<i64>>>,
    /// Locally known instances by role; `None` = the scheduler has no
    /// `get_local_instances`.
    pub local_instances: Option<BTreeMap<PDRole, Vec<InstanceView>>>,
    /// `deploy_config.hybrid_instances_num is not None`.
    pub hybrid_deploy: bool,
    /// `scheduler_config.enable_pd_separation_fallback_to_hybrid` (default true).
    pub fallback_enabled: bool,
}

impl Topology {
    /// A topology with no scheduler surfaces but hybrid fallback enabled.
    #[must_use]
    pub fn new() -> Self {
        Self {
            fallback_enabled: true,
            ..Self::default()
        }
    }

    /// Add a role to `get_available_instance_roles`.
    pub fn with_roles(mut self, roles: impl IntoIterator<Item = PDRole>) -> Self {
        self.roles.extend(roles);
        self
    }

    /// Add one unblocked instance id for a role.
    pub fn with_unblocked(mut self, role: PDRole, ids: impl IntoIterator<Item = i64>) -> Self {
        let entry = self
            .unblocked
            .get_or_insert_with(BTreeMap::new)
            .entry(role)
            .or_default();
        entry.extend(ids);
        self
    }

    /// Add one locally known instance.
    pub fn with_instance(mut self, role: PDRole, instance: InstanceView) -> Self {
        self.local_instances
            .get_or_insert_with(BTreeMap::new)
            .entry(role)
            .or_default()
            .push(instance);
        self
    }

    /// Enable or disable the hybrid fallback gate.
    #[must_use]
    pub fn with_fallback(mut self, enabled: bool) -> Self {
        self.fallback_enabled = enabled;
        self
    }

    /// Mark the deployment as PD hybrid (`hybrid_instances_num` present).
    #[must_use]
    pub fn with_hybrid_deploy(mut self, hybrid: bool) -> Self {
        self.hybrid_deploy = hybrid;
        self
    }

    fn has_role(&self, role: PDRole) -> bool {
        self.roles.contains(&role)
    }

    fn unblocked_ids(&self, role: PDRole) -> Option<Vec<i64>> {
        self.unblocked
            .as_ref()
            .map(|table| table.get(&role).cloned().unwrap_or_default())
    }

    fn local(&self, role: PDRole) -> Option<&[InstanceView]> {
        self.local_instances
            .as_ref()
            .map(|table| table.get(&role).map(Vec::as_slice).unwrap_or(&[]))
    }
}

/// Router implementation chosen for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouterClass {
    /// `UnifiedPDRouter`: a protocol-compatible unblocked P/D pair exists.
    UnifiedPd,
    /// `PDHybridRouter`: union / prefill / decode co-location fallback.
    PdHybrid,
}

impl RouterClass {
    /// Python class name (`UnifiedPDRouter` / `PDHybridRouter`).
    #[must_use]
    pub const fn class_name(self) -> &'static str {
        match self {
            Self::UnifiedPd => "UnifiedPDRouter",
            Self::PdHybrid => "PDHybridRouter",
        }
    }
}

/// Successful selection plus the trace-side effects the reference records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Chosen router implementation.
    pub class: RouterClass,
    /// `req_info.trace_obj.set_trace_error_message(...)` payload, if any.
    pub trace_error_message: Option<String>,
    /// `req_info.trace_obj.route_degradation`, if any.
    pub route_degradation: Option<&'static str>,
}

/// The reference raises `HTTPException(503, detail)` for every selection failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionError {
    /// `HTTPException.detail`.
    pub detail: String,
}

impl SelectionError {
    /// HTTP status used by every selection failure (`503`).
    pub const STATUS: u16 = 503;

    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for SelectionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for SelectionError {}

/// `_has_compatible_unblocked_pd_pair` from `dispatch.py`.
#[must_use]
pub fn has_compatible_unblocked_pd_pair(topology: &Topology) -> bool {
    let Some(unblocked_p) = topology.unblocked_ids(PDRole::Prefill) else {
        // No `get_unblocked_instances` on the scheduler: keep routing.
        return true;
    };
    let Some(unblocked_d) = topology.unblocked_ids(PDRole::Decode) else {
        return true;
    };
    let unblocked_p: BTreeSet<i64> = unblocked_p.into_iter().collect();
    let unblocked_d: BTreeSet<i64> = unblocked_d.into_iter().collect();
    if unblocked_p.is_empty() || unblocked_d.is_empty() {
        return false;
    }
    let (Some(prefill_instances), Some(decode_instances)) = (
        topology.local(PDRole::Prefill),
        topology.local(PDRole::Decode),
    ) else {
        return true;
    };
    for prefill in prefill_instances
        .iter()
        .filter(|instance| unblocked_p.contains(&instance.id))
    {
        let prefill_engine = prefill.normalized_engine_type();
        let prefill_caps = prefill.capabilities();
        for decode in decode_instances
            .iter()
            .filter(|instance| unblocked_d.contains(&instance.id))
        {
            let decode_engine = decode.normalized_engine_type();
            let decode_caps = decode.capabilities();
            if prefill_engine.is_empty()
                || decode_engine.is_empty()
                || prefill_caps.is_empty()
                || decode_caps.is_empty()
            {
                return true;
            }
            let shared: BTreeSet<&str> = prefill_caps
                .intersection(&decode_caps)
                .copied()
                .filter(|capability| *capability != DECODE_COLOCATION)
                .collect();
            if prefill_engine == decode_engine && !shared.is_empty() {
                return true;
            }
        }
    }
    false
}

/// `is_decode_colocation_instance` from `motor/common/resources/dispatch.py`.
#[must_use]
pub fn is_decode_colocation_instance(instance: &InstanceView) -> bool {
    instance.normalized_engine_type() == "vllm"
        && instance
            .dispatch_capabilities
            .iter()
            .any(|capability| capability == DECODE_COLOCATION)
}

/// `has_decode_colocation_candidate` from `coordinator/domain/scheduling.py`.
#[must_use]
pub fn has_decode_colocation_candidate(topology: &Topology) -> bool {
    let (Some(unblocked_d), Some(decode_instances)) = (
        topology.unblocked_ids(PDRole::Decode),
        topology.local(PDRole::Decode),
    ) else {
        return false;
    };
    let unblocked_d: BTreeSet<i64> = unblocked_d.into_iter().collect();
    if unblocked_d.is_empty() {
        return false;
    }
    decode_instances.iter().any(|instance| {
        unblocked_d.contains(&instance.id) && is_decode_colocation_instance(instance)
    })
}

/// `get_decode_colocation_candidate_ids` (deterministic order).
#[must_use]
pub fn decode_colocation_candidate_ids(topology: &Topology) -> Vec<i64> {
    let (Some(unblocked_d), Some(decode_instances)) = (
        topology.unblocked_ids(PDRole::Decode),
        topology.local(PDRole::Decode),
    ) else {
        return Vec::new();
    };
    let unblocked_d: BTreeSet<i64> = unblocked_d.into_iter().collect();
    let mut ids: Vec<i64> = decode_instances
        .iter()
        .filter(|instance| {
            unblocked_d.contains(&instance.id) && is_decode_colocation_instance(instance)
        })
        .map(|instance| instance.id)
        .collect();
    ids.sort_unstable();
    ids
}

/// `dispatch.select_router_class`.
///
/// # Errors
///
/// Returns [`SelectionError`] (`HTTP 503`) when no routable topology is
/// available, the fallback gate rejects the request, or hybrid fallback is
/// disabled without a hybrid deployment.
pub fn select_router_class(topology: &Topology) -> Result<Selection, SelectionError> {
    let has_pd_roles = topology.has_role(PDRole::Prefill) && topology.has_role(PDRole::Decode);
    let has_routable_pd_pair = has_pd_roles && has_compatible_unblocked_pd_pair(topology);
    if has_routable_pd_pair {
        return Ok(Selection {
            class: RouterClass::UnifiedPd,
            trace_error_message: None,
            route_degradation: None,
        });
    }

    // Degrade to hybrid mode if any unblocked instance is available. A
    // decode-only instance is deliberately counted: decode co-location can
    // still serve it and the exact routability check happens below.
    let mut unblocked_by_role: BTreeMap<PDRole, bool> = BTreeMap::new();
    let has_unblocked = if topology.unblocked.is_some() {
        let mut any = false;
        for role in [PDRole::Union, PDRole::Prefill, PDRole::Decode] {
            let unblocked = !topology.unblocked_ids(role).unwrap_or_default().is_empty();
            unblocked_by_role.insert(role, unblocked);
            any |= unblocked;
        }
        any
    } else {
        topology.has_role(PDRole::Union)
            || topology.has_role(PDRole::Prefill)
            || topology.has_role(PDRole::Decode)
    };
    if !has_unblocked {
        return Err(SelectionError::new(
            "No routable inference topology is currently available: all instances are circuit-broken or absent",
        ));
    }

    let fallback_enabled = topology.fallback_enabled;
    let is_hybrid_deploy = topology.hybrid_deploy;
    if !fallback_enabled && !is_hybrid_deploy {
        let message = if has_pd_roles {
            "PD separate service has no circuit-breaker-available P/D pair and fallback is disabled"
        } else {
            "PD separate service is unavailable and fallback to hybrid is disabled"
        };
        return Err(SelectionError::new(message));
    }

    let decode_colocation_available = topology.has_role(PDRole::Decode)
        && fallback_enabled
        && has_decode_colocation_candidate(topology);
    let no_unblocked_union_or_prefill = !unblocked_by_role
        .get(&PDRole::Union)
        .copied()
        .unwrap_or(false)
        && !unblocked_by_role
            .get(&PDRole::Prefill)
            .copied()
            .unwrap_or(false);

    if topology.has_role(PDRole::Union)
        || topology.has_role(PDRole::Prefill)
        || decode_colocation_available
    {
        let mut selection = Selection {
            class: RouterClass::PdHybrid,
            trace_error_message: None,
            route_degradation: None,
        };
        if has_pd_roles && !has_routable_pd_pair && topology.has_role(PDRole::Union) {
            selection.trace_error_message = Some(
                "P/D instances are unavailable; falling back to PDHybridRouter via union instances"
                    .to_string(),
            );
        } else if has_pd_roles && !has_routable_pd_pair {
            if decode_colocation_available && no_unblocked_union_or_prefill {
                selection.route_degradation = Some("decode_co_location");
                selection.trace_error_message =
                    Some("PD separate service degraded to decode co-location".to_string());
            } else {
                selection.trace_error_message = Some(
                    "PD separate service degraded to hybrid: no compatible unblocked P/D pair"
                        .to_string(),
                );
            }
        } else if !topology.has_role(PDRole::Union) {
            if decode_colocation_available && no_unblocked_union_or_prefill {
                selection.route_degradation = Some("decode_co_location");
                selection.trace_error_message =
                    Some("PD separate service degraded to decode co-location".to_string());
            } else {
                selection.trace_error_message = Some(
                    "PD separate service degraded to hybrid: only prefill instances available"
                        .to_string(),
                );
            }
        }
        return Ok(selection);
    }

    Err(SelectionError::new(
        "No routable inference topology is currently available",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_only_topology_selects_hybrid_without_degradation() {
        let topology = Topology::new().with_roles([PDRole::Union]);
        let selection = select_router_class(&topology).expect("union is routable");
        assert_eq!(selection.class, RouterClass::PdHybrid);
        assert_eq!(selection.route_degradation, None);
    }

    #[test]
    fn empty_topology_returns_the_reference_detail() {
        let topology = Topology::new();
        let error = select_router_class(&topology).expect_err("no instances");
        assert_eq!(
            error.detail,
            "No routable inference topology is currently available: all instances are circuit-broken or absent"
        );
    }
}
