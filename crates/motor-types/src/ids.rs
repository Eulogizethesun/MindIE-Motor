// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Enumerations whose wire values are frozen (PLAN.md A6).
//!
//! Values mirror `motor/common/resources/{instance,endpoint,dispatch}.py`,
//! `motor/coordinator/models/request.py` and
//! `motor/coordinator/metrics/metric_types.py` at the `python-reference` tag.

use serde::{Deserialize, Deserializer, Serialize};

/// Lifecycle state of an inference instance (`InsStatus`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InsStatus {
    #[default]
    Initial,
    Inactive,
    Active,
    Paused,
    Deleted,
}

impl InsStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Inactive => "inactive",
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Deleted => "deleted",
        }
    }
}

/// Inference role assigned to an instance (`PDRole`).
///
/// The historical `"both"` literal deserializes to [`PDRole::Union`], matching
/// `PDRole._missing_` in the Python reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PDRole {
    Encode,
    Prefill,
    Decode,
    Union,
}

impl PDRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Encode => "encode",
            Self::Prefill => "prefill",
            Self::Decode => "decode",
            Self::Union => "union",
        }
    }
}

impl<'de> Deserialize<'de> for PDRole {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "encode" => Ok(Self::Encode),
            "prefill" => Ok(Self::Prefill),
            "decode" => Ok(Self::Decode),
            "union" | "both" => Ok(Self::Union),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["encode", "prefill", "decode", "union", "both"],
            )),
        }
    }
}

/// Condition events consumed by the controller state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsConditionEvent {
    InstanceInit,
    InstanceHeartbeatTimeout,
    InstanceNormal,
    InstanceAbnormal,
    InstancePaused,
    InstanceResumed,
}

impl InsConditionEvent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InstanceInit => "instance_init",
            Self::InstanceHeartbeatTimeout => "instance_heartbeat_timeout",
            Self::InstanceNormal => "instance_normal",
            Self::InstanceAbnormal => "instance_abnormal",
            Self::InstancePaused => "instance_paused",
            Self::InstanceResumed => "instance_resumed",
        }
    }
}

/// Observer callback event (`motor/controller/core/observer.py`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum ObserverEvent {
    InstanceInitial = 0,
    InstanceReady = 1,
    InstanceSeparated = 2,
    InstanceRemoved = 3,
    InstancePaused = 4,
    InstanceResumed = 5,
}

impl ObserverEvent {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Endpoint lifecycle state (`EndpointStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EndpointStatus {
    #[default]
    Initial,
    Normal,
    Abnormal,
    Paused,
    Wait2start,
}

impl EndpointStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Normal => "normal",
            Self::Abnormal => "abnormal",
            Self::Paused => "paused",
            Self::Wait2start => "wait2start",
        }
    }
}

/// Ingress protocol family of a request (`RequestType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestType {
    Openai,
    Anthropic,
    Triton,
    Tgi,
    Vllm,
    Mindie,
}

impl RequestType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
            Self::Triton => "triton",
            Self::Tgi => "tgi",
            Self::Vllm => "vllm",
            Self::Mindie => "mindie",
        }
    }
}

/// Request lifecycle state (`ReqState`); wire values contain spaces and capitals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReqState {
    #[default]
    #[serde(rename = "Arrive")]
    Arrive,
    #[serde(rename = "E_Scheduling")]
    EScheduling,
    #[serde(rename = "E_Allocated")]
    EAllocated,
    #[serde(rename = "P_Scheduling")]
    PScheduling,
    #[serde(rename = "P_Allocated")]
    PAllocated,
    #[serde(rename = "Prefill End")]
    PrefillEnd,
    #[serde(rename = "First Token Finish")]
    FirstTokenFinish,
    #[serde(rename = "D_Scheduling")]
    DScheduling,
    #[serde(rename = "D_Allocated")]
    DAllocated,
    #[serde(rename = "Decode End")]
    DecodeEnd,
    #[serde(rename = "Invalid")]
    Invalid,
    #[serde(rename = "Timeout")]
    Timeout,
    #[serde(rename = "Exception")]
    Exception,
    #[serde(rename = "Recompute")]
    Recompute,
}

impl ReqState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Arrive => "Arrive",
            Self::EScheduling => "E_Scheduling",
            Self::EAllocated => "E_Allocated",
            Self::PScheduling => "P_Scheduling",
            Self::PAllocated => "P_Allocated",
            Self::PrefillEnd => "Prefill End",
            Self::FirstTokenFinish => "First Token Finish",
            Self::DScheduling => "D_Scheduling",
            Self::DAllocated => "D_Allocated",
            Self::DecodeEnd => "Decode End",
            Self::Invalid => "Invalid",
            Self::Timeout => "Timeout",
            Self::Exception => "Exception",
            Self::Recompute => "Recompute",
        }
    }
}

/// `/metrics` metric family type (`MetricType`); `NONE` serializes to `""`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MetricType {
    Gauge,
    Counter,
    Histogram,
    Summary,
    #[default]
    #[serde(rename = "")]
    None,
}

impl MetricType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gauge => "gauge",
            Self::Counter => "counter",
            Self::Histogram => "histogram",
            Self::Summary => "summary",
            Self::None => "",
        }
    }

    /// Mirrors `MetricType.from_string`, which upper-cases then looks up the member.
    pub fn from_string(raw: &str) -> Option<Self> {
        match raw.to_ascii_uppercase().as_str() {
            "GAUGE" => Some(Self::Gauge),
            "COUNTER" => Some(Self::Counter),
            "HISTOGRAM" => Some(Self::Histogram),
            "SUMMARY" => Some(Self::Summary),
            "NONE" => Some(Self::None),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pd_role_accepts_historical_both() {
        let role: PDRole = serde_json::from_str("\"both\"").expect("both must resolve to union");
        assert_eq!(role, PDRole::Union);
        assert_eq!(serde_json::to_string(&role).unwrap(), "\"union\"");
    }

    #[test]
    fn req_state_wire_values_keep_spaces() {
        assert_eq!(ReqState::PrefillEnd.as_str(), "Prefill End");
        let encoded = serde_json::to_string(&ReqState::FirstTokenFinish).unwrap();
        assert_eq!(encoded, "\"First Token Finish\"");
    }

    #[test]
    fn metric_type_from_string() {
        assert_eq!(MetricType::from_string("gauge"), Some(MetricType::Gauge));
        assert_eq!(MetricType::from_string("NONE"), Some(MetricType::None));
        assert_eq!(MetricType::from_string("bogus"), None);
    }
}
