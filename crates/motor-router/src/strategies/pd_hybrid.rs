// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Pure half of `strategies/pd_hybrid.py` (p15 batch 1).
//!
//! `PDHybridRouter._resolve_candidate_roles` picks exactly one scheduling role
//! before the first attempt. It is the decision that turns a topology into
//! `(role,)` or an empty tuple, and it is also where decode co-location is
//! recorded on the trace object. The HTTP lifecycle stays in p17.

use motor_types::PDRole;

use crate::dispatch::{
    decode_colocation_candidate_ids, has_decode_colocation_candidate, Topology, DECODE_COLOCATION,
};

/// Trace-side effect of a decode co-location degradation.
pub const DECODE_COLOCATION_MESSAGE: &str =
    "No union or prefill instances available, degraded to decode co-location";

/// Resolution outcome for one hybrid request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateRoles {
    /// Roles to schedule, at most one entry.
    pub roles: Vec<PDRole>,
    /// `trace_obj.set_trace_error_message(..., is_meta=True)` payload.
    pub trace_error_message: Option<String>,
    /// `trace_obj.route_degradation`, when decode co-location was chosen.
    pub route_degradation: Option<&'static str>,
}

impl CandidateRoles {
    fn empty() -> Self {
        Self {
            roles: Vec::new(),
            trace_error_message: None,
            route_degradation: None,
        }
    }

    fn single(role: PDRole) -> Self {
        Self {
            roles: vec![role],
            trace_error_message: None,
            route_degradation: None,
        }
    }

    /// Whether any role was resolved.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.roles.is_empty()
    }
}

/// `PDHybridRouter._resolve_candidate_roles`.
///
/// `decode_colocation_enabled` is
/// `scheduler_config.enable_pd_separation_fallback_to_hybrid`.
#[must_use]
pub fn resolve_candidate_roles(
    topology: &Topology,
    decode_colocation_enabled: bool,
) -> CandidateRoles {
    if let Some(unblocked) = &topology.unblocked {
        for role in [PDRole::Union, PDRole::Prefill] {
            if !unblocked.get(&role).cloned().unwrap_or_default().is_empty() {
                return CandidateRoles::single(role);
            }
        }
        if decode_colocation_enabled && has_decode_colocation_candidate(topology) {
            return CandidateRoles {
                roles: vec![PDRole::Decode],
                trace_error_message: Some(DECODE_COLOCATION_MESSAGE.to_string()),
                route_degradation: Some("decode_co_location"),
            };
        }
        return CandidateRoles::empty();
    }

    if topology.roles.contains(&PDRole::Union) {
        return CandidateRoles::single(PDRole::Union);
    }
    if topology.roles.contains(&PDRole::Prefill) {
        let mut resolved = CandidateRoles::single(PDRole::Prefill);
        resolved.trace_error_message = Some(
            "No union instances available, using prefill instances for single-node scheduling"
                .to_string(),
        );
        return resolved;
    }
    if topology.roles.contains(&PDRole::Decode)
        && decode_colocation_enabled
        && has_decode_colocation_candidate(topology)
    {
        return CandidateRoles {
            roles: vec![PDRole::Decode],
            trace_error_message: Some(DECODE_COLOCATION_MESSAGE.to_string()),
            route_degradation: Some("decode_co_location"),
        };
    }
    CandidateRoles::empty()
}

/// `PDHybridRouter.prepare_resource` decode-co-location gate.
///
/// Returns the pinned target id or the reference 503 detail when no eligible
/// Decode instance can serve a bare local request.
///
/// # Errors
///
/// Returns the reference `HTTPException(503)` details:
/// `No eligible Decode instance for co-location` or
/// `Target Decode instance is not eligible for co-location`.
pub fn pin_decode_colocation_target(
    topology: &Topology,
    requested_target: Option<i64>,
) -> Result<i64, String> {
    let candidates = decode_colocation_candidate_ids(topology);
    if candidates.is_empty() {
        return Err("No eligible Decode instance for co-location".to_string());
    }
    if let Some(target) = requested_target {
        if !candidates.contains(&target) {
            return Err("Target Decode instance is not eligible for co-location".to_string());
        }
        return Ok(target);
    }
    // The scheduler chooses; the caller only needs to know a candidate exists.
    Ok(candidates[0])
}

/// Capabilities a decode-co-location allocation must request.
#[must_use]
pub fn decode_colocation_requirements() -> (&'static str, &'static str) {
    ("vllm", DECODE_COLOCATION)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::InstanceView;

    #[test]
    fn union_wins_over_prefill_when_unblocked_view_exists() {
        let topology = Topology::new()
            .with_unblocked(PDRole::Union, [1])
            .with_unblocked(PDRole::Prefill, [2]);
        let resolved = resolve_candidate_roles(&topology, true);
        assert_eq!(resolved.roles, vec![PDRole::Union]);
    }

    #[test]
    fn prefill_only_without_unblocked_view_records_a_message() {
        let topology = Topology::new().with_roles([PDRole::Prefill]);
        let resolved = resolve_candidate_roles(&topology, true);
        assert_eq!(resolved.roles, vec![PDRole::Prefill]);
        assert!(resolved
            .trace_error_message
            .as_deref()
            .is_some_and(|message| message.contains("using prefill instances")));
    }

    #[test]
    fn decode_colocation_requires_a_vllm_capable_instance() {
        let topology = Topology::new()
            .with_roles([PDRole::Decode])
            .with_unblocked(PDRole::Decode, [7])
            .with_instance(
                PDRole::Decode,
                InstanceView::new(7, "vllm", vec![DECODE_COLOCATION.to_string()]),
            );
        let resolved = resolve_candidate_roles(&topology, true);
        assert_eq!(resolved.roles, vec![PDRole::Decode]);
        assert_eq!(resolved.route_degradation, Some("decode_co_location"));
    }
}
