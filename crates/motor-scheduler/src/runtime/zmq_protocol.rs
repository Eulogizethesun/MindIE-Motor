// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduler ZMQ protocol (`motor/coordinator/scheduler/runtime/zmq_protocol.py`).
//!
//! The wire model itself (request/response structs, msgpack encoding and the
//! frozen byte contract) lives in `motor-protocol`; this module owns the
//! scheduler-facing vocabulary and the threshold-configurable zero-copy
//! serializer:
//!
//! * `ZMQMessageSerializer` replaces every dict/list whose msgpack encoding is
//!   **strictly larger** than the threshold with `{"__ref__": index}` and ships
//!   the blob in an auxiliary frame; a single-frame payload stays single-frame.
//! * `msgspec.Struct` encodes as a map in field order and keeps `None` fields as
//!   `nil`; `data`/`error` are therefore always present.
//! * Enum values are encoded as their `.value` string.
//!
//! Frame layout on the wire:
//!
//! ```text
//! DEALER -> ROUTER: [""]                  + [main, *aux]
//! ROUTER -> DEALER: [client_id, ""]        + [main, *aux]
//! PUB/SUB:          [topic]                + [payload...]
//! ```

use motor_protocol::{
    decode_msgvalue, encode_msgvalue, MsgValue, MsgpackError, SchedulerRequest, SchedulerResponse,
    DEFAULT_ZERO_COPY_THRESHOLD, ZERO_COPY_REF_KEY,
};

pub use motor_protocol::{
    pack_send_frames, unpack_recv_payload, AGENT_STATUS_TOPIC, CIRCUIT_BREAKER_TOPIC,
    INSTANCE_CHANGE_TOPIC,
};

/// Control-plane request types served by the scheduler ROUTER.
///
/// Data-plane allocate/release is CAS on the workload SHM; there is no
/// `allocate`/`update`/`refresh` RPC (matches the frozen Python enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SchedulerRequestType {
    /// Worker/Obs fetch the instance list and the workload SHM name.
    GetAvailableInstances,
    /// Obs fetches the authoritative all-pool health view.
    GetInstanceStatus,
    /// Compatibility wire value for entry-side sampling admission.
    ConfirmSample,
    /// Record one precision result (global consecutive counter + probing).
    RecordPrecisionResult,
    /// Clear probing after a probe/alarm.
    FinishPrecisionAction,
    /// External recovery cleared the precision alarm state.
    DismissPrecisionAlarmState,
    /// Worker reports instance failure/success.
    CircuitBreakerReport,
    /// Worker relays an out-of-band `agent_status` event to PUB.
    AgentStatusNotify,
}

impl SchedulerRequestType {
    /// Every wire value, in the frozen declaration order.
    pub const ALL: [Self; 8] = [
        Self::GetAvailableInstances,
        Self::GetInstanceStatus,
        Self::ConfirmSample,
        Self::RecordPrecisionResult,
        Self::FinishPrecisionAction,
        Self::DismissPrecisionAlarmState,
        Self::CircuitBreakerReport,
        Self::AgentStatusNotify,
    ];

    /// Wire string (`str, Enum` value in the Python reference).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GetAvailableInstances => "get_available_instances",
            Self::GetInstanceStatus => "get_instance_status",
            Self::ConfirmSample => "confirm_sample",
            Self::RecordPrecisionResult => "record_precision_result",
            Self::FinishPrecisionAction => "finish_precision_action",
            Self::DismissPrecisionAlarmState => "dismiss_precision_alarm_state",
            Self::CircuitBreakerReport => "circuit_breaker_report",
            Self::AgentStatusNotify => "agent_status_notify",
        }
    }

    /// Parse a wire string; unknown values are rejected (never silently mapped).
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// Scheduler response types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SchedulerResponseType {
    Success,
    Error,
}

impl SchedulerResponseType {
    /// Wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
        }
    }

    /// Parse a wire string.
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "success" => Some(Self::Success),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Candidate policy values for worker-local `select_and_allocate`.
pub const CANDIDATE_POLICY_LOAD_BALANCE: &str = "load_balance";
/// Round-robin candidate policy.
pub const CANDIDATE_POLICY_ROUND_ROBIN: &str = "round_robin";
/// KV-cache-affinity candidate policy.
pub const CANDIDATE_POLICY_KV_CACHE_AFFINITY: &str = "kv_cache_affinity";
/// Dynamic-bucket candidate policy.
pub const CANDIDATE_POLICY_DYNAMIC_BUCKET: &str = "dynamic_bucket";

/// The frozen candidate-policy set.
pub const KNOWN_CANDIDATE_POLICIES: [&str; 4] = [
    CANDIDATE_POLICY_LOAD_BALANCE,
    CANDIDATE_POLICY_ROUND_ROBIN,
    CANDIDATE_POLICY_KV_CACHE_AFFINITY,
    CANDIDATE_POLICY_DYNAMIC_BUCKET,
];

/// Whether `policy` is one of the four frozen candidate policies.
#[must_use]
pub fn is_known_candidate_policy(policy: &str) -> bool {
    KNOWN_CANDIDATE_POLICIES.contains(&policy)
}

fn ref_marker(index: usize) -> MsgValue {
    MsgValue::Map(vec![(
        ZERO_COPY_REF_KEY.to_string(),
        MsgValue::UInt(index as u64),
    )])
}

/// Recursively replace large dict/list values with `{"__ref__": index}`.
///
/// Mirrors `_replace_large_with_refs`: the blob is the msgpack encoding of the
/// **whole** value, and the replacement only happens when `len(blob) >
/// threshold` (strictly greater). An existing one-key `__ref__` map is left
/// untouched so a caller can pass a payload through twice.
fn replace_large(value: &MsgValue, threshold: usize, aux: &mut Vec<Vec<u8>>) -> MsgValue {
    match value {
        MsgValue::Map(entries) => {
            if entries.len() == 1
                && entries[0].0 == ZERO_COPY_REF_KEY
                && !matches!(entries[0].1, MsgValue::Nil)
            {
                return value.clone();
            }
            let mut out = Vec::with_capacity(entries.len());
            for (key, item) in entries {
                let replaced = match item {
                    MsgValue::Map(_) | MsgValue::Array(_) => {
                        let blob = encode_msgvalue(item);
                        if blob.len() > threshold {
                            aux.push(blob);
                            ref_marker(aux.len() - 1)
                        } else {
                            replace_large(item, threshold, aux)
                        }
                    }
                    other => other.clone(),
                };
                out.push((key.clone(), replaced));
            }
            MsgValue::Map(out)
        }
        MsgValue::Array(items) => {
            let blob = encode_msgvalue(value);
            if blob.len() > threshold {
                aux.push(blob);
                ref_marker(aux.len() - 1)
            } else {
                MsgValue::Array(
                    items
                        .iter()
                        .map(|item| replace_large(item, threshold, aux))
                        .collect(),
                )
            }
        }
        other => other.clone(),
    }
}

/// Resolve `{"__ref__": index}` markers against the auxiliary frames.
///
/// An out-of-range index is **not** an error here: the Python reference falls
/// through to the generic dict walk and leaves the marker in place, so the
/// caller sees the literal map instead of a panic.
fn resolve_refs(value: &MsgValue, aux: &[Vec<u8>]) -> Result<MsgValue, MsgpackError> {
    if let MsgValue::Map(entries) = value {
        if entries.len() == 1 && entries[0].0 == ZERO_COPY_REF_KEY {
            if let MsgValue::UInt(index) = entries[0].1 {
                if let Ok(index) = usize::try_from(index) {
                    if index < aux.len() {
                        let decoded = decode_msgvalue(&aux[index])?;
                        return resolve_refs(&decoded, aux);
                    }
                }
            }
        }
        return entries
            .iter()
            .map(|(key, item)| Ok((key.clone(), resolve_refs(item, aux)?)))
            .collect::<Result<Vec<_>, MsgpackError>>()
            .map(MsgValue::Map);
    }
    if let MsgValue::Array(items) = value {
        return items
            .iter()
            .map(|item| resolve_refs(item, aux))
            .collect::<Result<Vec<_>, MsgpackError>>()
            .map(MsgValue::Array);
    }
    Ok(value.clone())
}

/// Python truthiness of a decoded msgpack value.
///
/// `deserialize_response` only resolves zero-copy refs when `obj.data` is
/// truthy; an empty `{}`, `[]`, `""`, `0` or `nil` therefore keeps the raw
/// marker (Python `_resolve_refs` is never called).
fn is_truthy(value: &MsgValue) -> bool {
    match value {
        MsgValue::Nil => false,
        MsgValue::Bool(flag) => *flag,
        MsgValue::Int(number) => *number != 0,
        MsgValue::UInt(number) => *number != 0,
        MsgValue::F64(number) => *number != 0.0,
        MsgValue::Str(text) => !text.is_empty(),
        MsgValue::Bin(bytes) => !bytes.is_empty(),
        MsgValue::Array(items) => !items.is_empty(),
        MsgValue::Map(entries) => !entries.is_empty(),
    }
}

/// Threshold-configurable scheduler serializer (`ZMQMessageSerializer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerSerializer {
    threshold: usize,
}

impl Default for SchedulerSerializer {
    fn default() -> Self {
        Self {
            threshold: DEFAULT_ZERO_COPY_THRESHOLD,
        }
    }
}

impl SchedulerSerializer {
    /// Serializer with an explicit zero-copy threshold in bytes.
    #[must_use]
    pub const fn new(threshold: usize) -> Self {
        Self { threshold }
    }

    /// The configured zero-copy threshold.
    #[must_use]
    pub const fn threshold(self) -> usize {
        self.threshold
    }

    /// Serialize a request into one frame plus zero-copy auxiliary frames.
    #[must_use]
    pub fn serialize_request(&self, request: &SchedulerRequest) -> Vec<Vec<u8>> {
        let mut aux = Vec::new();
        let data = replace_large(&request.data, self.threshold, &mut aux);
        let main = SchedulerRequest {
            request_type: request.request_type.clone(),
            request_id: request.request_id.clone(),
            data,
        }
        .encode();
        let mut frames = vec![main];
        frames.extend(aux);
        frames
    }

    /// Deserialize a request from `[main, *aux]`.
    ///
    /// # Errors
    /// Malformed msgpack or a dangling zero-copy reference outside the
    /// auxiliary frames.
    pub fn deserialize_request(
        &self,
        frames: &[Vec<u8>],
    ) -> Result<SchedulerRequest, MsgpackError> {
        let main = frames
            .first()
            .ok_or_else(|| MsgpackError("empty frame list".to_string()))?;
        let mut request = SchedulerRequest::decode(main)?;
        if frames.len() > 1 {
            request.data = resolve_refs(&request.data, &frames[1..])?;
        }
        Ok(request)
    }

    /// Serialize a response into one frame plus zero-copy auxiliary frames.
    #[must_use]
    pub fn serialize_response(&self, response: &SchedulerResponse) -> Vec<Vec<u8>> {
        let mut aux = Vec::new();
        let data = response
            .data
            .as_ref()
            .map(|value| replace_large(value, self.threshold, &mut aux));
        let main = SchedulerResponse {
            response_type: response.response_type.clone(),
            request_id: response.request_id.clone(),
            data,
            error: response.error.clone(),
        }
        .encode();
        let mut frames = vec![main];
        frames.extend(aux);
        frames
    }

    /// Deserialize a response from `[main, *aux]`.
    ///
    /// # Errors
    /// Malformed msgpack or a dangling zero-copy reference.
    pub fn deserialize_response(
        &self,
        frames: &[Vec<u8>],
    ) -> Result<SchedulerResponse, MsgpackError> {
        let main = frames
            .first()
            .ok_or_else(|| MsgpackError("empty frame list".to_string()))?;
        let mut response = SchedulerResponse::decode(main)?;
        if frames.len() > 1 {
            // Python: `... if obj.data else None`. Auxiliary frames are only
            // produced for a non-empty payload, so a falsy `data` means the
            // response carries no payload at all after resolution.
            if let Some(data) = response.data.take() {
                response.data = if is_truthy(&data) {
                    Some(resolve_refs(&data, &frames[1..])?)
                } else {
                    None
                };
            }
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big_payload(size: usize) -> MsgValue {
        // Only dict/list values are candidates for zero-copy replacement.
        MsgValue::Map(vec![(
            "blob".to_string(),
            MsgValue::Array(vec![MsgValue::Str("x".repeat(size))]),
        )])
    }

    #[test]
    fn threshold_is_strictly_greater_than() {
        // The encoded list below is exactly `threshold` bytes: it stays inline.
        let value = MsgValue::Array(vec![MsgValue::Str("abcd".to_string())]);
        let encoded_len = encode_msgvalue(&value).len();
        let request = SchedulerRequest {
            request_type: SchedulerRequestType::ConfirmSample.as_str().to_string(),
            request_id: "r".to_string(),
            data: MsgValue::Map(vec![("value".to_string(), value)]),
        };
        let serializer = SchedulerSerializer::new(encoded_len);
        assert_eq!(serializer.serialize_request(&request).len(), 1);

        let serializer = SchedulerSerializer::new(encoded_len - 1);
        assert_eq!(serializer.serialize_request(&request).len(), 2);
    }

    #[test]
    fn request_type_wire_roundtrip_is_exhaustive() {
        for kind in SchedulerRequestType::ALL {
            assert_eq!(SchedulerRequestType::from_wire(kind.as_str()), Some(kind));
        }
        assert_eq!(SchedulerRequestType::from_wire("allocate"), None);
        assert_eq!(
            SchedulerResponseType::from_wire("success"),
            Some(SchedulerResponseType::Success)
        );
        assert_eq!(SchedulerResponseType::from_wire("nope"), None);
    }

    #[test]
    fn response_with_empty_data_serializes_single_frame() {
        let serializer = SchedulerSerializer::new(1);
        let frames = serializer.serialize_response(&SchedulerResponse {
            response_type: SchedulerResponseType::Success.as_str().to_string(),
            request_id: "r".to_string(),
            data: Some(MsgValue::Map(vec![])),
            error: None,
        });
        assert_eq!(frames.len(), 1);
        assert_eq!(
            serializer.deserialize_response(&frames).unwrap().data,
            Some(MsgValue::Map(vec![]))
        );
    }

    #[test]
    fn existing_ref_marker_is_not_rewrapped() {
        let mut aux = Vec::new();
        let marker = MsgValue::Map(vec![(ZERO_COPY_REF_KEY.to_string(), MsgValue::UInt(7))]);
        assert_eq!(replace_large(&marker, 0, &mut aux), marker);
        assert!(aux.is_empty());
    }

    #[test]
    fn resolve_out_of_range_keeps_literal_map() {
        let marker = ref_marker(3);
        assert_eq!(resolve_refs(&marker, &[]).unwrap(), marker);
    }

    #[test]
    fn serialize_request_zero_copy_is_round_trippable() {
        let serializer = SchedulerSerializer::default();
        let request = SchedulerRequest {
            request_type: SchedulerRequestType::GetAvailableInstances
                .as_str()
                .to_string(),
            request_id: "req-1".to_string(),
            data: big_payload(4096),
        };
        let frames = serializer.serialize_request(&request);
        assert!(frames.len() >= 2);
        assert_eq!(serializer.deserialize_request(&frames).unwrap(), request);
    }
}
