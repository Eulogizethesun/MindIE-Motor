// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduling facade value types and topology readiness (`domain/scheduling.py`).
//!
//! Only pure decisions live here. The scheduler client that talks ZMQ lives in
//! `motor-scheduler` (p12).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use motor_types::dispatch::DispatchPlan;
use motor_types::{Endpoint, Instance, PDRole, Workload};

/// Wire value of the decode co-location dispatch plan.
pub const DECODE_COLOCATION: &str = DispatchPlan::DecodeColocation.as_str();

/// Topology readiness for the configured deploy mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InstanceReadiness {
    /// PD/EPD: encode, prefill and decode instances are all present.
    RequiredMetEpd,
    /// PD: only encode and prefill instances are present.
    EncodePrefill,
    /// PD: both prefill and decode; single node: at least one hybrid instance.
    RequiredMet,
    /// PD mode: only prefill instances are present.
    OnlyPrefill,
    /// PD mode: only decode instances are present.
    OnlyDecode,
    /// EPD mode: only encode instances are present.
    OnlyEncode,
    /// No required instances.
    None,
    /// Unknown deploy mode (never inferred by [`readiness_from_instances`]).
    Unknown,
}

impl InstanceReadiness {
    /// Frozen snake-case wire value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RequiredMetEpd => "required_met_epd",
            Self::EncodePrefill => "encode_prefill",
            Self::RequiredMet => "required_met",
            Self::OnlyPrefill => "only_prefill",
            Self::OnlyDecode => "only_decode",
            Self::OnlyEncode => "only_encode",
            Self::None => "none",
            Self::Unknown => "unknown",
        }
    }

    /// True when the required instances for the deploy mode are present.
    #[must_use]
    pub const fn is_ready(self) -> bool {
        matches!(self, Self::RequiredMet | Self::RequiredMetEpd)
    }

    /// Whether this topology can accept inference traffic.
    ///
    /// A decode-only topology is routable only when PD-separation fallback can
    /// co-locate prefill on a decode instance; callers pass that policy
    /// explicitly so deployments without fallback do not become ready.
    #[must_use]
    pub const fn is_run(self, allow_decode_only: bool) -> bool {
        matches!(
            self,
            Self::RequiredMet | Self::RequiredMetEpd | Self::OnlyPrefill | Self::EncodePrefill
        ) || (allow_decode_only && matches!(self, Self::OnlyDecode))
    }
}

/// Parse the `Instance.role` string into a [`PDRole`] (`union` aliases included).
#[must_use]
pub fn role_from_str(role: &str) -> Option<PDRole> {
    match role {
        "encode" => Some(PDRole::Encode),
        "prefill" => Some(PDRole::Prefill),
        "decode" => Some(PDRole::Decode),
        "union" | "both" | "hybrid" => Some(PDRole::Union),
        _ => None,
    }
}

/// Infer readiness from the available native-engine roles.
#[must_use]
pub fn readiness_from_instances<'a, I>(instances: I) -> InstanceReadiness
where
    I: IntoIterator<Item = &'a Instance>,
{
    let mut encode = false;
    let mut prefill = false;
    let mut decode = false;
    let mut union = false;
    for instance in instances {
        match role_from_str(&instance.role) {
            Some(PDRole::Encode) => encode = true,
            Some(PDRole::Prefill) => prefill = true,
            Some(PDRole::Decode) => decode = true,
            Some(PDRole::Union) => union = true,
            None => {}
        }
    }

    if prefill && decode {
        return if encode {
            InstanceReadiness::RequiredMetEpd
        } else {
            InstanceReadiness::RequiredMet
        };
    }
    if union {
        return InstanceReadiness::RequiredMet;
    }
    if encode && prefill {
        return InstanceReadiness::EncodePrefill;
    }
    if prefill {
        return InstanceReadiness::OnlyPrefill;
    }
    if decode {
        return InstanceReadiness::OnlyDecode;
    }
    if encode {
        return InstanceReadiness::OnlyEncode;
    }
    InstanceReadiness::None
}

/// Whether an instance may execute a bare decode co-location request.
#[must_use]
pub fn is_decode_colocation_instance(instance: &Instance) -> bool {
    instance
        .engine_type
        .as_deref()
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case("vllm")
        && instance
            .dispatch_capabilities
            .iter()
            .any(|capability| capability == DECODE_COLOCATION)
}

/// Read-only scheduler view needed by the decode co-location helpers.
pub trait DecodeColocationSource {
    /// Instance IDs of `role` that are not blocked by the circuit breaker.
    fn unblocked_instances(&self, role: PDRole) -> Vec<i64>;
    /// The scheduler's local instance view for `role` (`None` = all roles).
    fn local_instances(&self, role: Option<PDRole>) -> BTreeMap<i64, Instance>;
}

/// Eligible unblocked decode IDs in deterministic (ascending) order.
#[must_use]
pub fn decode_colocation_candidate_ids<S: DecodeColocationSource + ?Sized>(
    scheduler: &S,
) -> Vec<i64> {
    let unblocked: BTreeSet<i64> = scheduler
        .unblocked_instances(PDRole::Decode)
        .into_iter()
        .collect();
    if unblocked.is_empty() {
        return Vec::new();
    }
    let instances = scheduler.local_instances(Some(PDRole::Decode));
    instances
        .iter()
        .filter(|(instance_id, instance)| {
            unblocked.contains(instance_id) && is_decode_colocation_instance(instance)
        })
        .map(|(instance_id, _)| *instance_id)
        .collect()
}

/// Whether an unblocked decode instance can execute a bare local request.
#[must_use]
pub fn has_decode_colocation_candidate<S: DecodeColocationSource + ?Sized>(scheduler: &S) -> bool {
    !decode_colocation_candidate_ids(scheduler).is_empty()
}

/// Output type of scheduling allocation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScheduledResource {
    pub instance: Option<Instance>,
    pub endpoint: Option<Endpoint>,
}

/// Workload action sent with a scheduling workload update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkloadAction {
    #[serde(rename = "Allocation")]
    Allocation,
    #[serde(rename = "Release_Tokens")]
    ReleaseTokens,
}

impl WorkloadAction {
    /// Frozen enum value from `motor/common/resources/endpoint.py`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allocation => "Allocation",
            Self::ReleaseTokens => "Release_Tokens",
        }
    }
}

/// Parameters for an update-workload call (G.FNM.03: group related args).
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateWorkloadParams {
    pub instance_id: i64,
    pub endpoint_id: i64,
    pub role: PDRole,
    pub req_id: String,
    pub workload_action: WorkloadAction,
    pub workload_change: Workload,
    pub operation_id: Option<String>,
}
