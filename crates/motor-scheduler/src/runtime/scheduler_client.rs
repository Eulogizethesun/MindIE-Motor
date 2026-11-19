// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduler client adapter (`motor/coordinator/scheduler/runtime/scheduler_client.py`).
//!
//! The policy/scheduling half of the Python client belongs to p13 (strategy
//! arbitration); this module ports the **control-plane adapter**: the instance
//! cache the worker patched from `GET_AVAILABLE_INSTANCES` / PUB deltas, the
//! notification parser, the request builders, and the `RequestOutcome` to
//! `SchedulerRequestResult` mapping. The blocking DEALER transport is behind
//! `feature = "runtime"`; everything in this module compiles with the default
//! feature set (p13 consumes it without `dep:zmq`).
//!
//! Delta semantics match the Python cache: an ADD upserts and moves an
//! instance between role pools (sorted by id), a DEL removes it from every pool
//! (a stale role on the delta cannot orphan an entry), and an incremental
//! delta is only applied when it is the next contiguous version.

use std::collections::BTreeMap;

use motor_protocol::{MsgValue, SchedulerRequest, SchedulerResponse};
use motor_types::{Endpoint, Instance, PDRole, Workload};

use super::wire;
use super::zmq_protocol::{
    SchedulerRequestType, SchedulerResponseType, AGENT_STATUS_TOPIC, CIRCUIT_BREAKER_TOPIC,
    INSTANCE_CHANGE_TOPIC,
};

/// Default frontend address of the scheduler control plane.
pub const DEFAULT_SCHEDULER_ADDRESS: &str = "ipc:///tmp/scheduler_frontend";
/// Default request timeout in seconds.
pub const DEFAULT_TIMEOUT_SECS: f64 = 5.0;
/// Default reconnect interval in seconds.
pub const DEFAULT_RECONNECT_INTERVAL_SECS: f64 = 5.0;
/// Default candidate policy when a role-specific type is unset.
pub const DEFAULT_SCHEDULER_TYPE: &str = "round_robin";
/// Delay after SUB connect so the first PUB burst is not lost.
pub const INSTANCE_PUB_SUB_SETTLE_MS: u64 = 150;
/// Every PD role, in the frozen cache iteration order.
pub const ALL_ROLES: [PDRole; 4] = [
    PDRole::Encode,
    PDRole::Prefill,
    PDRole::Decode,
    PDRole::Union,
];

/// Failure classification of one scheduler request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SchedulerRequestFailureReason {
    /// The deadline passed before a response arrived.
    Timeout,
    /// The caller cancelled the wait.
    Cancelled,
    /// The transport/socket is gone.
    Disconnected,
    /// The socket rejected the send for another reason.
    TransportError,
    /// The wait completed without a response object.
    NoResponse,
}

impl SchedulerRequestFailureReason {
    /// Frozen wire/debug string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Disconnected => "disconnected",
            Self::TransportError => "transport_error",
            Self::NoResponse => "no_response",
        }
    }
}

/// One request outcome: a response or a classified failure.
#[derive(Debug, Clone, PartialEq)]
pub struct SchedulerRequestResult {
    pub response: Option<SchedulerResponse>,
    pub failure_reason: Option<SchedulerRequestFailureReason>,
    pub error: Option<String>,
}

impl SchedulerRequestResult {
    /// Successful response wrapper.
    #[must_use]
    pub fn success(response: SchedulerResponse) -> Self {
        Self {
            response: Some(response),
            failure_reason: None,
            error: None,
        }
    }

    /// Failure wrapper.
    #[must_use]
    pub fn failure(reason: SchedulerRequestFailureReason) -> Self {
        Self {
            response: None,
            failure_reason: Some(reason),
            error: None,
        }
    }

    /// Failure wrapper with transport text.
    #[must_use]
    pub fn failure_with(reason: SchedulerRequestFailureReason, error: impl Into<String>) -> Self {
        Self {
            response: None,
            failure_reason: Some(reason),
            error: Some(error.into()),
        }
    }

    /// Whether a response is present.
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.response.is_some() && self.failure_reason.is_none()
    }
}

/// Client configuration (`SchedulerClientConfig`), minus the policy knobs that
/// p13 owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerClientConfig {
    pub scheduler_address: String,
    /// SUB address for instance-change push; empty disables the subscriber.
    pub instance_pub_address: String,
    pub timeout_ms: u64,
    pub reconnect_interval_ms: u64,
    /// Default applied to both roles when a role-specific field is unset.
    pub scheduler_type: Option<String>,
    pub prefill_scheduler_type: Option<String>,
    pub decode_scheduler_type: Option<String>,
    pub client_index: i64,
    pub client_count: i64,
}

impl Default for SchedulerClientConfig {
    fn default() -> Self {
        Self {
            scheduler_address: DEFAULT_SCHEDULER_ADDRESS.to_string(),
            instance_pub_address: String::new(),
            timeout_ms: (DEFAULT_TIMEOUT_SECS * 1000.0) as u64,
            reconnect_interval_ms: (DEFAULT_RECONNECT_INTERVAL_SECS * 1000.0) as u64,
            scheduler_type: None,
            prefill_scheduler_type: None,
            decode_scheduler_type: None,
            client_index: 0,
            client_count: 1,
        }
    }
}

impl SchedulerClientConfig {
    /// Candidate policy for a role: decode uses the decode type, everything
    /// else the prefill type; both fall back to `scheduler_type` then
    /// `round_robin`.
    #[must_use]
    pub fn scheduler_type_for_role(&self, role: Option<PDRole>) -> &str {
        let role_specific = if role == Some(PDRole::Decode) {
            self.decode_scheduler_type.as_deref()
        } else {
            self.prefill_scheduler_type.as_deref()
        };
        role_specific
            .or(self.scheduler_type.as_deref())
            .unwrap_or(DEFAULT_SCHEDULER_TYPE)
    }

    /// Clamped client index (`max(0, client_index)`).
    #[must_use]
    pub fn clamped_client_index(&self) -> i64 {
        self.client_index.max(0)
    }

    /// Clamped client count (`max(1, client_count)`).
    #[must_use]
    pub fn clamped_client_count(&self) -> i64 {
        self.client_count.max(1)
    }
}

/// Client-local monotonic request ids (`{uuid-prefix}-{seq}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestIdGenerator {
    prefix: String,
    seq: u64,
}

impl RequestIdGenerator {
    /// Generator with a caller-supplied prefix.
    #[must_use]
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            seq: 0,
        }
    }

    /// Next id; the counter starts at 1, matching Python's `+= 1` before use.
    pub fn next_id(&mut self) -> String {
        self.seq += 1;
        format!("{}-{}", self.prefix, self.seq)
    }

    /// Current counter value.
    #[must_use]
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

/// Normalize an instance role string; `hybrid` is the historical `union`
/// alias and `both` deserializes to union as well.
#[must_use]
pub fn role_of(role: &str) -> Option<PDRole> {
    match role.trim().to_lowercase().as_str() {
        "encode" => Some(PDRole::Encode),
        "prefill" => Some(PDRole::Prefill),
        "decode" => Some(PDRole::Decode),
        "union" | "both" | "hybrid" => Some(PDRole::Union),
        _ => None,
    }
}

/// Role pools plus the workload ledger patched from SHM.
///
/// Reads are cheap clones: the Python cache exposes live objects, the Rust
/// mirror exposes snapshots so the caller cannot mutate it without going
/// through [`SchedulerInstanceCache::patch_workload_from_shm`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SchedulerInstanceCache {
    encode: BTreeMap<i64, Instance>,
    prefill: BTreeMap<i64, Instance>,
    decode: BTreeMap<i64, Instance>,
    union: BTreeMap<i64, Instance>,
}

impl SchedulerInstanceCache {
    /// Empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn pool(&self, role: PDRole) -> &BTreeMap<i64, Instance> {
        match role {
            PDRole::Encode => &self.encode,
            PDRole::Prefill => &self.prefill,
            PDRole::Decode => &self.decode,
            PDRole::Union => &self.union,
        }
    }

    fn pool_mut(&mut self, role: PDRole) -> &mut BTreeMap<i64, Instance> {
        match role {
            PDRole::Encode => &mut self.encode,
            PDRole::Prefill => &mut self.prefill,
            PDRole::Decode => &mut self.decode,
            PDRole::Union => &mut self.union,
        }
    }

    /// Instances of one role, sorted by id.
    #[must_use]
    pub fn get_instances(&self, role: PDRole) -> Vec<Instance> {
        self.pool(role).values().cloned().collect()
    }

    /// One cached instance of a role.
    #[must_use]
    pub fn get_instance(&self, role: PDRole, instance_id: i64) -> Option<&Instance> {
        self.pool(role).get(&instance_id)
    }

    /// Every cached instance keyed by id (later roles win, like the Python
    /// merged view).
    #[must_use]
    pub fn all_instances(&self) -> BTreeMap<i64, Instance> {
        let mut merged = BTreeMap::new();
        for role in ALL_ROLES {
            merged.extend(self.pool(role).iter().map(|(id, inst)| (*id, inst.clone())));
        }
        merged
    }

    /// Replace one role pool.
    pub fn replace_all(&mut self, role: PDRole, instances: Vec<Instance>) {
        let pool = self.pool_mut(role);
        pool.clear();
        for instance in instances {
            pool.insert(instance.id, instance);
        }
    }

    /// Replace every role pool from a full instance list (roles are derived
    /// from each instance, unknown roles are skipped).
    pub fn replace_from_list(&mut self, instances: Vec<Instance>) {
        for role in ALL_ROLES {
            let mut pool = Vec::new();
            for instance in &instances {
                if role_of(&instance.role) == Some(role) {
                    pool.push(instance.clone());
                }
            }
            self.replace_all(role, pool);
        }
    }

    /// Incremental ADD upsert.
    ///
    /// Returns `false` without mutating anything when any instance carries an
    /// unknown role, so the caller can fall back to a full pull.
    pub fn apply_add(&mut self, instances: &[Instance]) -> bool {
        let resolved: Option<Vec<PDRole>> =
            instances.iter().map(|inst| role_of(&inst.role)).collect();
        let Some(roles) = resolved else {
            return false;
        };
        for (instance, role) in instances.iter().zip(roles) {
            for existing_role in ALL_ROLES {
                self.pool_mut(existing_role).remove(&instance.id);
            }
            self.pool_mut(role).insert(instance.id, instance.clone());
        }
        true
    }

    /// Incremental DEL; the role on the delta is ignored on purpose.
    pub fn apply_remove(&mut self, instances: &[Instance]) {
        for instance in instances {
            for role in ALL_ROLES {
                self.pool_mut(role).remove(&instance.id);
            }
        }
    }

    /// Patch one endpoint's live workload from SHM.
    ///
    /// Returns `false` when the instance or endpoint is not cached (Python
    /// silently skips the same case).
    pub fn patch_workload_from_shm(
        &mut self,
        instance_id: i64,
        endpoint_id: i64,
        role: PDRole,
        active_tokens: f64,
    ) -> bool {
        let Some(instance) = self.pool_mut(role).get_mut(&instance_id) else {
            return false;
        };
        let Some(endpoint) = find_endpoint_mut(instance, endpoint_id) else {
            return false;
        };
        let old_tokens = endpoint.workload.active_tokens;
        endpoint.workload = Workload { active_tokens };
        instance.gathered_workload.active_tokens += active_tokens - old_tokens;
        true
    }

    /// `(ip, business_port)` of every normal endpoint, in role order.
    #[must_use]
    pub fn active_endpoints(&self) -> Vec<(String, String)> {
        let mut endpoints = Vec::new();
        for role in ALL_ROLES {
            for instance in self.pool(role).values() {
                for pod_endpoints in instance.endpoints.values() {
                    for endpoint in pod_endpoints.values() {
                        if endpoint.status == motor_types::EndpointStatus::Normal {
                            endpoints.push((endpoint.ip.clone(), endpoint.business_port.clone()));
                        }
                    }
                }
            }
        }
        endpoints
    }
}

fn find_endpoint_mut(instance: &mut Instance, endpoint_id: i64) -> Option<&mut Endpoint> {
    instance
        .endpoints
        .values_mut()
        .flat_map(BTreeMap::values_mut)
        .find(|endpoint| endpoint.id == endpoint_id)
}

/// Incremental PUB event kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeltaEvent {
    Add,
    Remove,
}

impl DeltaEvent {
    /// Frozen delta string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Remove => "del",
        }
    }
}

/// Parse a PUB delta `{"event": "add"|"del", "instances": [...]}`.
#[must_use]
pub fn parse_instance_delta(delta: &MsgValue) -> Option<(DeltaEvent, Vec<Instance>)> {
    let event = match wire::as_str(wire::map_get(delta, "event")?)? {
        "add" => DeltaEvent::Add,
        "del" => DeltaEvent::Remove,
        _ => return None,
    };
    let MsgValue::Array(entries) = wire::map_get(delta, "instances")? else {
        return None;
    };
    if entries.is_empty() {
        return None;
    }
    let mut instances = Vec::with_capacity(entries.len());
    for entry in entries {
        let json = wire::msgvalue_to_json(entry)?;
        let instance: Instance = serde_json::from_value(json).ok()?;
        instances.push(instance);
    }
    Some((event, instances))
}

/// Apply a delta only when it is the next contiguous version.
///
/// Returns the new `last_instance_version` on success. A dropped or reordered
/// PUB notification must fall back to a full pull, so a gap returns `None`
/// without mutating the cache.
pub fn apply_instance_delta(
    cache: &mut SchedulerInstanceCache,
    last_version: Option<i64>,
    version: Option<i64>,
    delta: &MsgValue,
) -> Option<i64> {
    let version = version?;
    let last_version = last_version?;
    if version != last_version + 1 {
        return None;
    }
    let (event, instances) = parse_instance_delta(delta)?;
    match event {
        DeltaEvent::Add => {
            if !cache.apply_add(&instances) {
                return None;
            }
        }
        DeltaEvent::Remove => cache.apply_remove(&instances),
    }
    Some(version)
}

/// One decoded PUB notification.
#[derive(Debug, Clone, PartialEq)]
pub enum SchedulerNotification {
    /// Instance list changed; `delta` is present only for ADD/DEL.
    InstanceChange {
        version: Option<i64>,
        delta: Option<MsgValue>,
    },
    /// Circuit-breaker state change for one instance.
    CircuitBreaker { instance_id: i64, state: String },
    /// Out-of-band agent-session event.
    AgentStatus {
        session_id: String,
        state: String,
        epoch: Option<i64>,
    },
    /// Unknown topic or an unparseable payload.
    Ignored,
}

fn parse_int_frame(frames: &[Vec<u8>], index: usize) -> Option<i64> {
    let frame = frames.get(index)?;
    std::str::from_utf8(frame).ok()?.trim().parse().ok()
}

fn parse_msgpack_frame(frames: &[Vec<u8>], index: usize) -> Option<MsgValue> {
    motor_protocol::decode_msgvalue(frames.get(index)?).ok()
}

fn payload_map(frames: &[Vec<u8>], index: usize) -> Option<MsgValue> {
    let payload = parse_msgpack_frame(frames, index)?;
    if wire::python_truthy(&payload) && payload.as_map().is_some() {
        Some(payload)
    } else {
        None
    }
}

/// Parse `[topic, *payload]` into a notification.
///
/// `frames` excludes the topic itself, matching `_InstancePushSubscriber`.
#[must_use]
pub fn parse_notification(topic: &[u8], frames: &[Vec<u8>]) -> SchedulerNotification {
    if topic == INSTANCE_CHANGE_TOPIC {
        let version = parse_int_frame(frames, 0);
        // Python keeps the decoded value even when it is an empty dict; the
        // delta parser is what rejects it (not a truthful ADD/DEL payload).
        let delta = parse_msgpack_frame(frames, 1).filter(|value| value.as_map().is_some());
        return SchedulerNotification::InstanceChange { version, delta };
    }
    if topic == CIRCUIT_BREAKER_TOPIC {
        let Some(payload) = payload_map(frames, 0) else {
            return SchedulerNotification::Ignored;
        };
        let instance_id = wire::map_get(&payload, "instance_id")
            .and_then(wire::msg_int)
            .unwrap_or(0);
        let state = wire::map_get(&payload, "state")
            .and_then(wire::as_str)
            .unwrap_or_default()
            .to_string();
        return SchedulerNotification::CircuitBreaker { instance_id, state };
    }
    if topic == AGENT_STATUS_TOPIC {
        let Some(payload) = payload_map(frames, 0) else {
            return SchedulerNotification::Ignored;
        };
        let session_id =
            wire::map_get(&payload, "session_id").map_or_else(String::new, wire::python_str);
        let state = wire::map_get(&payload, "state").map_or_else(String::new, wire::python_str);
        let epoch = match wire::map_get(&payload, "epoch") {
            Some(MsgValue::Int(number)) => Some(*number),
            Some(MsgValue::UInt(number)) => i64::try_from(*number).ok(),
            _ => None,
        };
        return SchedulerNotification::AgentStatus {
            session_id,
            state,
            epoch,
        };
    }
    SchedulerNotification::Ignored
}

fn request(
    request_type: SchedulerRequestType,
    request_id: String,
    data: MsgValue,
) -> SchedulerRequest {
    SchedulerRequest {
        request_type: request_type.as_str().to_string(),
        request_id,
        data,
    }
}

/// `get_available_instances` request; `role` nil asks for every pool.
#[must_use]
pub fn build_get_available_instances(request_id: String, role: Option<PDRole>) -> SchedulerRequest {
    request(
        SchedulerRequestType::GetAvailableInstances,
        request_id,
        MsgValue::Map(vec![(
            "role".to_string(),
            role.map_or(MsgValue::Nil, |role| {
                MsgValue::Str(role.as_str().to_string())
            }),
        )]),
    )
}

/// `get_instance_status` request.
#[must_use]
pub fn build_get_instance_status(request_id: String) -> SchedulerRequest {
    request(
        SchedulerRequestType::GetInstanceStatus,
        request_id,
        MsgValue::Map(vec![]),
    )
}

/// `circuit_breaker_report` request.
#[must_use]
pub fn build_circuit_breaker_report(
    request_id: String,
    instance_id: i64,
    event: &str,
) -> SchedulerRequest {
    request(
        SchedulerRequestType::CircuitBreakerReport,
        request_id,
        MsgValue::Map(vec![
            ("instance_id".to_string(), MsgValue::Int(instance_id)),
            ("event".to_string(), MsgValue::Str(event.to_string())),
        ]),
    )
}

/// `agent_status_notify` request; `epoch` is omitted when absent.
#[must_use]
pub fn build_agent_status_notify(
    request_id: String,
    session_id: &str,
    state: &str,
    epoch: Option<i64>,
) -> SchedulerRequest {
    let mut data = vec![
        (
            "session_id".to_string(),
            MsgValue::Str(session_id.to_string()),
        ),
        ("state".to_string(), MsgValue::Str(state.to_string())),
    ];
    if let Some(epoch) = epoch {
        data.push(("epoch".to_string(), MsgValue::Int(epoch)));
    }
    request(
        SchedulerRequestType::AgentStatusNotify,
        request_id,
        MsgValue::Map(data),
    )
}

/// Response type of a decoded response, if it is a known one.
#[must_use]
pub fn response_is_success(response: &SchedulerResponse) -> bool {
    SchedulerResponseType::from_wire(&response.response_type)
        == Some(SchedulerResponseType::Success)
}

/// Blocking DEALER transport for the scheduler control plane.
///
/// `runtime`-gated: it owns a socket thread through [`crate::bindings::DealerClient`]
/// so a blocking receive never stalls a caller's reactor thread.
#[cfg(feature = "runtime")]
pub struct SchedulerTransport {
    dealer: Option<crate::bindings::DealerClient>,
    serializer: super::zmq_protocol::SchedulerSerializer,
}

#[cfg(feature = "runtime")]
impl SchedulerTransport {
    /// Connect a DEALER socket and start its thread.
    ///
    /// # Errors
    /// Returns the socket/thread startup error.
    pub fn connect(address: &str, timeout: std::time::Duration) -> Result<Self, String> {
        let dealer = crate::bindings::DealerClient::connect(
            address,
            crate::bindings::DealerConfig::new(timeout),
        )?;
        Ok(Self {
            dealer: Some(dealer),
            serializer: super::zmq_protocol::SchedulerSerializer::default(),
        })
    }

    /// Connected endpoint, if still connected.
    #[must_use]
    pub fn endpoint(&self) -> Option<&str> {
        self.dealer
            .as_ref()
            .map(crate::bindings::DealerClient::endpoint)
    }

    /// Whether a socket is owned.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.dealer.is_some()
    }

    /// Serialize and send one request, mapping the transport outcome.
    #[must_use]
    pub fn send_request_result(&self, request: &SchedulerRequest) -> SchedulerRequestResult {
        let Some(dealer) = self.dealer.as_ref() else {
            return SchedulerRequestResult::failure(SchedulerRequestFailureReason::Disconnected);
        };
        let frames = self.serializer.serialize_request(request);
        match dealer.request(&request.request_id, frames) {
            crate::bindings::RequestOutcome::Response { response, .. } => {
                SchedulerRequestResult::success(response)
            }
            crate::bindings::RequestOutcome::Timeout => {
                SchedulerRequestResult::failure(SchedulerRequestFailureReason::Timeout)
            }
            crate::bindings::RequestOutcome::Disconnected => {
                SchedulerRequestResult::failure(SchedulerRequestFailureReason::Disconnected)
            }
            crate::bindings::RequestOutcome::Transport(error) => {
                SchedulerRequestResult::failure_with(
                    SchedulerRequestFailureReason::TransportError,
                    error,
                )
            }
        }
    }

    /// Response-only convenience (`send_request` in Python).
    #[must_use]
    pub fn send_request(&self, request: &SchedulerRequest) -> Option<SchedulerResponse> {
        self.send_request_result(request).response
    }

    /// Stop the socket thread. Idempotent.
    pub fn disconnect(&mut self) {
        if let Some(dealer) = self.dealer.take() {
            dealer.shutdown();
        }
    }
}

#[cfg(feature = "runtime")]
impl Drop for SchedulerTransport {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_id_generator_counts_from_one() {
        let mut generator = RequestIdGenerator::new("prefix");
        assert_eq!(generator.next_id(), "prefix-1");
        assert_eq!(generator.next_id(), "prefix-2");
        assert_eq!(generator.seq(), 2);
    }

    #[test]
    fn failure_reason_strings_are_frozen() {
        let reasons = [
            (SchedulerRequestFailureReason::Timeout, "timeout"),
            (SchedulerRequestFailureReason::Cancelled, "cancelled"),
            (SchedulerRequestFailureReason::Disconnected, "disconnected"),
            (
                SchedulerRequestFailureReason::TransportError,
                "transport_error",
            ),
            (SchedulerRequestFailureReason::NoResponse, "no_response"),
        ];
        for (reason, text) in reasons {
            assert_eq!(reason.as_str(), text);
        }
    }

    #[test]
    fn role_normalization_covers_aliases() {
        assert_eq!(role_of("ENCODE"), Some(PDRole::Encode));
        assert_eq!(role_of(" hybrid "), Some(PDRole::Union));
        assert_eq!(role_of("both"), Some(PDRole::Union));
        assert_eq!(role_of("bogus"), None);
    }
}
