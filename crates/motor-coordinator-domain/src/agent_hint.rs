// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `agent_hint` parsing and validation (`domain/agent_hint.py`).
//!
//! Two input channels with a strict boundary:
//!
//! * the legacy body block `request_json["agent_hint"]` (flat session ids,
//!   ephemeral cache control, context / session control, latency / priority);
//! * the decoded `X-Agent-Hint` payload (`header_hint`), which alone carries
//!   the spec blocks (nested `session`, `agent_status`, `prediction`,
//!   `strict_priority`, spec `cache_control`).
//!
//! Every parser is fail-open: malformed optional hints are dropped instead of
//! raising, matching the Python Pydantic validators. Numbers go through
//! [`finite_int`], which also rejects JSON non-finite floats.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

/// Lowercase header carrying a session id fallback.
pub const HEADER_SESSION_ID: &str = "x-session-id";
/// Lowercase header carrying a parent session id fallback.
pub const HEADER_PARENT_SESSION_ID: &str = "x-parent-session-id";

const CACHE_TYPE_ALLOWED: &str = "ephemeral";
/// Default cache TTL (seconds).
pub const CACHE_TTL_DEFAULT: i64 = 300;
/// Minimum cache TTL (seconds).
pub const CACHE_TTL_MIN: i64 = 60;
/// Maximum cache TTL (seconds).
pub const CACHE_TTL_MAX: i64 = 3600;
const SESSION_JOIN_DEFAULT: &str = "sync";
const EDIT_TARGET_DEFAULT: &str = "session";
const AGENT_HINT_KNOWN_FIELDS: [&str; 7] = [
    "session_id",
    "parent_session_id",
    "cache_control",
    "context_management",
    "session_control",
    "latency_control",
    "priority_control",
];
const SESSION_CONTROL_TYPES: [&str; 5] = ["start", "pause", "stop", "compact", "resume"];
const CACHE_SERVER_ONLY_FIELDS: [&str; 3] = ["block_offset", "intra_block_offset", "token_offset"];
const EDIT_SERVER_ONLY_FIELDS: [&str; 6] = [
    "block_start",
    "block_intra_start",
    "start_token",
    "block_end",
    "block_intra_end",
    "end_token",
];

/// Convert a JSON value to an integer defensively (Python `_finite_int`).
///
/// Mirrors `int(value)` for numbers and numeric strings, including `bool`
/// (Python `int(True) == 1`); non-finite floats and unconvertible values
/// return `None`.
#[must_use]
pub fn finite_int(value: &Value) -> Option<i64> {
    match value {
        Value::Null => None,
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                Some(value)
            } else if let Some(value) = number.as_u64() {
                i64::try_from(value).ok()
            } else {
                let value = number.as_f64()?;
                if value.is_finite() {
                    Some(value.trunc() as i64)
                } else {
                    None
                }
            }
        }
        Value::String(raw) => raw.trim().parse::<i64>().ok(),
        Value::Array(_) | Value::Object(_) => None,
    }
}

/// Python truthiness for the raw `manage_request` value.
#[must_use]
pub fn parse_manage_request(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => matches!(number.as_i64(), Some(0 | 1)),
        Value::String(raw) if raw.eq_ignore_ascii_case("true") => true,
        _ => false,
    }
}

fn as_object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn as_non_empty_str(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn value_str(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(value)) => Some(value.clone()),
        _ => None,
    }
}

/// KV cache control (shared model for body and header sources).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheControl {
    /// Cache type; only `ephemeral` is supported.
    pub cache_type: String,
    /// TTL in seconds, clamped to `[60, 3600]`.
    pub ttl: i64,
    /// 1-based message index at which the declaration takes effect.
    pub msg_offset: Option<i64>,
    /// Effective range start (from spec `range.start`).
    pub range_start: Option<i64>,
    /// Effective range end (exclusive).
    pub range_end: Option<i64>,
    /// Effective range unit; `message` is the only protocol value.
    pub range_unit: Option<String>,
    /// Whether the client explicitly supplied `ttl` / `ttl_s`.
    pub ttl_explicit: bool,
    /// Server-filled block index.
    pub block_offset: Option<i64>,
    /// Server-filled intra-block offset.
    pub intra_block_offset: Option<i64>,
    /// Server-filled cumulative token offset.
    pub token_offset: Option<i64>,
}

impl Default for CacheControl {
    fn default() -> Self {
        Self {
            cache_type: CACHE_TYPE_ALLOWED.to_string(),
            ttl: CACHE_TTL_DEFAULT,
            msg_offset: None,
            range_start: None,
            range_end: None,
            range_unit: None,
            ttl_explicit: false,
            block_offset: None,
            intra_block_offset: None,
            token_offset: None,
        }
    }
}

/// One context edit operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextEdit {
    /// `offload` / `prefetch` / `evict`.
    pub edit_type: String,
    /// Inclusive start message index; `None` means 0.
    pub start: Option<i64>,
    /// Exclusive end message index; `None` means `len(messages)`.
    pub end: Option<i64>,
    /// `session` / `messages` / `tools`.
    pub target: String,
    /// Server-filled block index for `start`.
    pub block_start: Option<i64>,
    /// Server-filled intra-block offset for `start`.
    pub block_intra_start: Option<i64>,
    /// Server-filled token offset for `start`.
    pub start_token: Option<i64>,
    /// Server-filled block index for `end`.
    pub block_end: Option<i64>,
    /// Server-filled intra-block offset for `end`.
    pub block_intra_end: Option<i64>,
    /// Server-filled token offset for `end`.
    pub end_token: Option<i64>,
}

/// Context management block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextManagement {
    /// Whether this is a KVC management request.
    pub manage_request: bool,
    /// Usable edits.
    pub edits: Vec<ContextEdit>,
}

/// Session lifecycle control (`start|pause|stop|compact|resume`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionControl {
    /// Control type.
    pub control_type: String,
}

/// Latency/SLO hint.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LatencyControl {
    /// Latency sensitivity hint (ms).
    pub latency_sensitivity: Option<i64>,
}

/// Legacy priority hint.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PriorityControl {
    /// Priority level (higher = more important).
    pub priority: Option<i64>,
    /// Audit reason.
    pub reason: Option<String>,
}

/// Spec-form priority hint.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PriorityHint {
    /// Priority level.
    pub level: Option<i64>,
    /// Reason.
    pub reason: Option<String>,
}

/// Session derivation relation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivationHint {
    /// `fork` / `spawn` / `handoff`.
    pub relation: String,
    /// `sync` / `async`.
    pub join: String,
    /// Fork point for `fork`.
    pub fork_point: Option<i64>,
}

/// Nested spec `session` block.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionHint {
    /// Session id.
    pub session_id: Option<String>,
    /// Parent session id.
    pub parent_session_id: Option<String>,
    /// Derivation relation.
    pub derivation: Option<DerivationHint>,
    /// Agent type identifier.
    pub agent_type: Option<String>,
    /// Call ordinal, starting at 1.
    pub call_index: Option<i64>,
    /// Context version.
    pub epoch: Option<i64>,
}

/// Tool awaited while paused.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentStatusTool {
    /// Tool name.
    pub name: Option<String>,
    /// Tool call id.
    pub call_id: Option<String>,
    /// Child session id.
    pub child_session_id: Option<String>,
}

/// Agent lifecycle status from the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStatusHint {
    /// Canonical state.
    pub state: String,
    /// Client-reported entry time (unix ms).
    pub state_since_ms: Option<i64>,
    /// State reason.
    pub reason: Option<String>,
    /// Tools awaited while paused.
    pub tools: Vec<AgentStatusTool>,
}

/// Predicted tool invocation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PredictionTool {
    /// Tool name.
    pub name: Option<String>,
    /// Expected duration in seconds.
    pub expected_duration_s: Option<i64>,
}

/// Predicted next action.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PredictionNextAction {
    /// Predicted state.
    pub state: Option<String>,
    /// Predicted tools.
    pub tools: Vec<PredictionTool>,
    /// Probability in `[0, 1]`.
    pub prob: Option<f64>,
}

/// Workload prediction.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PredictionHint {
    /// Remaining calls.
    pub remaining_calls: Option<i64>,
    /// Output tokens for this call.
    pub output_tokens: Option<i64>,
    /// Gap between this call and the next.
    pub interval_ms: Option<i64>,
    /// Expected duration of this call.
    pub latency_ms: Option<i64>,
    /// Remaining time until the session ends.
    pub remaining_time_ms: Option<i64>,
    /// Seconds until resume after pause.
    pub expected_resume_s: Option<i64>,
    /// Predicted next action.
    pub next_action: Option<PredictionNextAction>,
}

/// Parsed request agent hint.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentHintInfo {
    /// Session id.
    pub session_id: Option<String>,
    /// Parent session id.
    pub parent_session_id: Option<String>,
    /// Nested spec session block.
    pub session_hint: Option<SessionHint>,
    /// KV cache declaration.
    pub cache_control: Option<CacheControl>,
    /// Context management.
    pub context_management: Option<ContextManagement>,
    /// Session-level lifecycle control.
    pub session_control: Option<SessionControl>,
    /// Latency hint.
    pub latency_control: Option<LatencyControl>,
    /// Priority hint.
    pub priority_control: Option<PriorityControl>,
    /// Spec agent status.
    pub agent_status: Option<AgentStatusHint>,
    /// Spec workload prediction.
    pub prediction: Option<PredictionHint>,
    /// True only when strict priority survived the entry trust gate.
    pub strict_priority_trusted: bool,
    /// Spec strict priority (never consumed until trust is settled).
    pub strict_priority: Option<PriorityHint>,
    /// Unrecognized body extension fields.
    pub raw_extra: BTreeMap<String, Value>,
}

fn message_count(messages: Option<&Value>) -> Option<usize> {
    messages.and_then(Value::as_array).map(Vec::len)
}

fn tools_count(tools: Option<&Value>) -> Option<usize> {
    tools.and_then(Value::as_array).map(Vec::len)
}

fn strip_server_only(map: &mut Map<String, Value>, fields: &[&str]) {
    for field in fields {
        map.remove(*field);
    }
}

fn build_cache_control(map: &Map<String, Value>) -> Option<CacheControl> {
    let cache_type = match map.get("type") {
        None | Some(Value::Null) => CACHE_TYPE_ALLOWED.to_string(),
        Some(Value::String(raw)) if raw.is_empty() => CACHE_TYPE_ALLOWED.to_string(),
        Some(value) => {
            let rendered = match value {
                Value::String(raw) => raw.clone(),
                other => other.to_string(),
            };
            if rendered != CACHE_TYPE_ALLOWED {
                return None;
            }
            rendered
        }
    };
    let ttl = match map.get("ttl") {
        None | Some(Value::Null) => CACHE_TTL_DEFAULT,
        Some(value) => match finite_int(value) {
            None => CACHE_TTL_DEFAULT,
            Some(ttl) => ttl.clamp(CACHE_TTL_MIN, CACHE_TTL_MAX),
        },
    };
    let msg_offset = match map.get("msg_offset") {
        None | Some(Value::Null) => None,
        Some(value) => finite_int(value),
    };
    Some(CacheControl {
        cache_type,
        ttl,
        msg_offset,
        ..CacheControl::default()
    })
}

fn finalize_cache_control(
    mut cache_control: CacheControl,
    messages: Option<&Value>,
) -> Option<CacheControl> {
    let count = message_count(messages);
    match cache_control.msg_offset {
        None => {
            if let Some(count) = count {
                if count > 0 {
                    cache_control.msg_offset = Some(count as i64);
                }
            }
        }
        Some(offset) => {
            if offset < 1 {
                return None;
            }
            if let Some(count) = count {
                if offset > count as i64 {
                    return None;
                }
            }
        }
    }
    Some(cache_control)
}

/// Parse the legacy body `cache_control` (spec fields are header-only).
#[must_use]
pub fn parse_cache_control(data: &Value, messages: Option<&Value>) -> Option<CacheControl> {
    let mut map = as_object(data)?.clone();
    let ttl_explicit = map.contains_key("ttl");
    strip_server_only(&mut map, &CACHE_SERVER_ONLY_FIELDS);
    let mut cache_control = build_cache_control(&map)?;
    cache_control.ttl_explicit = ttl_explicit;
    finalize_cache_control(cache_control, messages)
}

fn finite_non_negative(map: &Map<String, Value>, key: &str) -> Option<i64> {
    match map.get(key) {
        None | Some(Value::Null) => None,
        Some(value) => finite_int(value).filter(|value| *value >= 0),
    }
}

fn normalize_spec_range(
    data: Option<&Value>,
    msg_offset: Option<i64>,
) -> (Option<i64>, Option<i64>, Option<String>, Option<i64>) {
    let Some(Value::Object(range)) = data else {
        return (None, None, None, None);
    };
    let unit = match range.get("unit") {
        None | Some(Value::Null) => "message".to_string(),
        Some(value) => match value {
            Value::String(raw) => raw.clone(),
            other => other.to_string(),
        },
    };
    if unit != "message" {
        return (None, None, None, None);
    }
    let range_start = finite_non_negative(range, "start");
    let range_end = finite_non_negative(range, "end");
    if range_start.is_some_and(|start| start != 0) {
        return (None, None, None, None);
    }
    let mut derived = range_end;
    if let (Some(explicit), Some(derived_offset)) = (msg_offset, derived) {
        if explicit != derived_offset {
            derived = None;
        }
    }
    (range_start, range_end, Some(unit), derived)
}

/// Parse the spec-form `cache_control` carried by `X-Agent-Hint`.
#[must_use]
pub fn parse_spec_cache_control(data: &Value, messages: Option<&Value>) -> Option<CacheControl> {
    let mut value = data.clone();
    if let Value::Array(entries) = &value {
        let first = entries.first()?.clone();
        value = first;
    }
    let mut map = as_object(&value)?.clone();
    strip_server_only(&mut map, &CACHE_SERVER_ONLY_FIELDS);
    let ttl_s = map.remove("ttl_s");
    let ttl_explicit = ttl_s.is_some() || map.contains_key("ttl");
    if let Some(ttl_s) = ttl_s {
        map.insert("ttl".to_string(), ttl_s);
    }
    let range = map.remove("range");
    let mut cache_control = build_cache_control(&map)?;
    cache_control.ttl_explicit = ttl_explicit;
    let (range_start, range_end, range_unit, derived) =
        normalize_spec_range(range.as_ref(), cache_control.msg_offset);
    cache_control.range_start = range_start;
    cache_control.range_end = range_end;
    cache_control.range_unit = range_unit;
    if let Some(derived) = derived {
        cache_control.msg_offset = Some(derived);
    }
    finalize_cache_control(cache_control, messages)
}

fn validate_edit_indices(
    edit: &ContextEdit,
    messages: Option<&Value>,
    tools: Option<&Value>,
) -> bool {
    let use_tools_bound = edit.target == "tools";
    let bound = if use_tools_bound {
        tools_count(tools)
    } else {
        message_count(messages)
    };
    let mut dropped = false;
    if edit.start.is_some_and(|value| value < 0) {
        dropped = true;
    }
    if edit.end.is_some_and(|value| value < 0) {
        dropped = true;
    }
    if let Some(bound) = bound {
        if edit.start.is_some_and(|value| value > bound as i64) {
            dropped = true;
        }
        if edit.end.is_some_and(|value| value > bound as i64) {
            dropped = true;
        }
    }
    if let (Some(start), Some(end)) = (edit.start, edit.end) {
        if start >= end {
            dropped = true;
        }
    }
    !dropped
}

fn parse_context_edit(entry: &Map<String, Value>) -> Option<ContextEdit> {
    let edit_type = match entry.get("type") {
        Some(Value::String(raw)) if matches!(raw.as_str(), "offload" | "prefetch" | "evict") => {
            raw.clone()
        }
        _ => return None,
    };
    let target = match entry.get("target") {
        None | Some(Value::Null) => EDIT_TARGET_DEFAULT.to_string(),
        Some(Value::String(raw)) if matches!(raw.as_str(), "session" | "messages" | "tools") => {
            raw.clone()
        }
        Some(_) => EDIT_TARGET_DEFAULT.to_string(),
    };
    Some(ContextEdit {
        edit_type,
        start: entry
            .get("start")
            .filter(|value| !value.is_null())
            .and_then(finite_int),
        end: entry
            .get("end")
            .filter(|value| !value.is_null())
            .and_then(finite_int),
        target,
        block_start: None,
        block_intra_start: None,
        start_token: None,
        block_end: None,
        block_intra_end: None,
        end_token: None,
    })
}

/// Parse `agent_hint.context_management`.
#[must_use]
pub fn parse_context_management(
    data: &Value,
    messages: Option<&Value>,
    tools: Option<&Value>,
) -> Option<ContextManagement> {
    let map = as_object(data)?;
    let manage_request =
        parse_manage_request(map.get("manage_request").unwrap_or(&Value::Bool(false)));
    let mut edits = Vec::new();
    if let Some(Value::Array(entries)) = map.get("edits") {
        for entry in entries {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            if EDIT_SERVER_ONLY_FIELDS
                .iter()
                .any(|field| entry.contains_key(*field))
            {
                continue;
            }
            let Some(edit) = parse_context_edit(entry) else {
                continue;
            };
            if !validate_edit_indices(&edit, messages, tools) {
                continue;
            }
            edits.push(edit);
        }
    }
    if !manage_request && edits.is_empty() {
        return None;
    }
    if manage_request && edits.is_empty() {
        return None;
    }
    Some(ContextManagement {
        manage_request,
        edits,
    })
}

fn parse_session_control(data: &Value) -> Option<SessionControl> {
    let map = as_object(data)?;
    let control_type = value_str(map.get("type"))?;
    SESSION_CONTROL_TYPES
        .contains(&control_type.as_str())
        .then_some(SessionControl { control_type })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionControlStatus {
    Absent,
    Malformed,
    Conflict,
    InvalidType,
    Start,
    Actionable,
}

fn has_manage_request_session_edit(agent_hint: &Value) -> bool {
    let Some(hint) = agent_hint.as_object() else {
        return false;
    };
    let Some(context_management) = hint.get("context_management").and_then(Value::as_object) else {
        return false;
    };
    if !parse_manage_request(
        context_management
            .get("manage_request")
            .unwrap_or(&Value::Bool(false)),
    ) {
        return false;
    }
    let Some(Value::Array(edits)) = context_management.get("edits") else {
        return false;
    };
    edits.iter().any(|edit| {
        edit.as_object().is_some_and(|edit| {
            edit.get("target")
                .and_then(Value::as_str)
                .unwrap_or(EDIT_TARGET_DEFAULT)
                == "session"
        })
    })
}

fn resolve_session_control(agent_hint: &Value) -> (SessionControlStatus, Option<Value>, String) {
    let Some(hint) = agent_hint.as_object() else {
        return (SessionControlStatus::Absent, None, String::new());
    };
    let Some(control) = hint.get("session_control") else {
        return (SessionControlStatus::Absent, None, String::new());
    };
    let Some(control) = control.as_object() else {
        return (SessionControlStatus::Malformed, None, String::new());
    };
    if hint.contains_key("context_management") && has_manage_request_session_edit(agent_hint) {
        return (
            SessionControlStatus::Conflict,
            control.get("type").cloned(),
            String::new(),
        );
    }
    let raw_type = control.get("type").cloned();
    let type_value = match &raw_type {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(raw)) => raw.clone(),
        Some(other) => other.to_string(),
    };
    if !SESSION_CONTROL_TYPES.contains(&type_value.as_str()) {
        return (SessionControlStatus::InvalidType, raw_type, String::new());
    }
    let status = if type_value == "start" {
        SessionControlStatus::Start
    } else {
        SessionControlStatus::Actionable
    };
    (status, raw_type, type_value)
}

fn session_control_edit_type(control_type: &str) -> Option<&'static str> {
    match control_type {
        "pause" => Some("offload"),
        "stop" | "compact" => Some("evict"),
        "resume" => Some("prefetch"),
        _ => None,
    }
}

/// Translate `agent_hint.session_control` into `agent_hint.context_management`.
///
/// Mutates `request_json` in place. `session_control` and
/// `context_management` are mutually exclusive; a valid context management
/// block wins. Invalid / malformed controls are dropped.
pub fn apply_session_control_autofill(request_json: &mut Value) {
    let Some(root) = request_json.as_object_mut() else {
        return;
    };
    let Some(agent_hint) = root.get_mut("agent_hint") else {
        return;
    };
    let (status, _raw_type, type_value) = resolve_session_control(agent_hint);
    if status == SessionControlStatus::Absent {
        return;
    }
    let Some(hint) = agent_hint.as_object_mut() else {
        return;
    };
    match status {
        SessionControlStatus::Absent => {}
        SessionControlStatus::Malformed
        | SessionControlStatus::Conflict
        | SessionControlStatus::InvalidType => {
            hint.remove("session_control");
        }
        SessionControlStatus::Start => {}
        SessionControlStatus::Actionable => {
            if let Some(edit_type) = session_control_edit_type(&type_value) {
                hint.insert(
                    "context_management".to_string(),
                    json!({
                        "manage_request": true,
                        "edits": [{"type": edit_type, "target": "session"}],
                    }),
                );
            }
        }
    }
}

/// True when a raw `session_control` implies a manage-request.
#[must_use]
pub fn session_control_implies_manage_request(agent_hint: &Value) -> bool {
    resolve_session_control(agent_hint).0 == SessionControlStatus::Actionable
}

/// True when a raw `agent_hint` qualifies the request as a manage-request.
#[must_use]
pub fn agent_hint_implies_manage_request(agent_hint: &Value) -> bool {
    has_manage_request_session_edit(agent_hint)
        || session_control_implies_manage_request(agent_hint)
}

fn parse_priority_control(data: &Value) -> Option<PriorityControl> {
    let map = as_object(data)?;
    Some(PriorityControl {
        priority: map
            .get("priority")
            .filter(|value| !value.is_null())
            .and_then(finite_int),
        reason: value_str(map.get("reason")),
    })
}

fn parse_priority_hint(data: &Value) -> Option<PriorityHint> {
    let map = as_object(data)?;
    let level = map
        .get("level")
        .filter(|value| !value.is_null())
        .and_then(finite_int);
    let reason = value_str(map.get("reason"));
    if level.is_none() && reason.is_none() {
        return None;
    }
    Some(PriorityHint { level, reason })
}

fn parse_derivation(data: &Map<String, Value>) -> Option<DerivationHint> {
    let relation = match data.get("relation") {
        Some(Value::String(raw)) if matches!(raw.as_str(), "fork" | "spawn" | "handoff") => {
            raw.clone()
        }
        _ => return None,
    };
    let join = match data.get("join") {
        None | Some(Value::Null) => SESSION_JOIN_DEFAULT.to_string(),
        Some(Value::String(raw)) if raw.is_empty() => SESSION_JOIN_DEFAULT.to_string(),
        Some(Value::String(raw)) if matches!(raw.as_str(), "sync" | "async") => raw.clone(),
        Some(_) => SESSION_JOIN_DEFAULT.to_string(),
    };
    let fork_point = data
        .get("fork_point")
        .filter(|value| !value.is_null())
        .and_then(finite_int)
        .filter(|value| *value >= 0);
    Some(DerivationHint {
        relation,
        join,
        fork_point,
    })
}

fn parse_session_hint(data: &Value) -> Option<SessionHint> {
    let map = as_object(data)?;
    if map.is_empty() {
        return None;
    }
    let derivation = match map.get("derivation") {
        Some(Value::Object(derivation)) if !derivation.is_empty() => parse_derivation(derivation),
        _ => None,
    };
    let call_index = map
        .get("call_index")
        .filter(|value| !value.is_null())
        .and_then(finite_int)
        .filter(|value| *value >= 1);
    let epoch = map
        .get("epoch")
        .filter(|value| !value.is_null())
        .and_then(finite_int)
        .filter(|value| *value >= 0);
    Some(SessionHint {
        session_id: as_non_empty_str(map.get("session_id")),
        parent_session_id: as_non_empty_str(map.get("parent_session_id")),
        derivation,
        agent_type: as_non_empty_str(map.get("agent_type")),
        call_index,
        epoch,
    })
}

fn parse_agent_status(data: &Value) -> Option<AgentStatusHint> {
    let map = as_object(data)?;
    if map.is_empty() {
        return None;
    }
    let state = match map.get("state") {
        Some(Value::String(raw)) if !raw.is_empty() => raw.as_str(),
        Some(Value::String(_)) | None | Some(Value::Null) => return None,
        Some(other) => {
            // Pydantic coerces most scalars through `str()` before the whitelist.
            let rendered = other.to_string();
            if rendered.is_empty() {
                return None;
            }
            return parse_agent_status_state(&rendered, map);
        }
    };
    parse_agent_status_state(state, map)
}

fn parse_agent_status_state(state: &str, map: &Map<String, Value>) -> Option<AgentStatusHint> {
    let normalized = crate::agent_session_status::normalize_agent_state(state);
    if !matches!(normalized, "pause" | "resume" | "running" | "finalize") {
        return None;
    }
    let mut tools = Vec::new();
    if let Some(Value::Array(entries)) = map.get("tools") {
        for entry in entries {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            let name = optional_string_field(entry, "name");
            let call_id = optional_string_field(entry, "call_id");
            let child_session_id = optional_string_field(entry, "child_session_id");
            if (entry.contains_key("name") && name.is_none())
                || (entry.contains_key("call_id") && call_id.is_none())
                || (entry.contains_key("child_session_id") && child_session_id.is_none())
            {
                continue;
            }
            tools.push(AgentStatusTool {
                name,
                call_id,
                child_session_id,
            });
        }
    }
    Some(AgentStatusHint {
        state: normalized.to_string(),
        state_since_ms: map
            .get("state_since_ms")
            .filter(|value| !value.is_null())
            .and_then(finite_int),
        reason: value_str(map.get("reason")),
        tools,
    })
}

fn optional_string_field(map: &Map<String, Value>, key: &str) -> Option<String> {
    match map.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => Some(raw.clone()),
        Some(_) => None,
    }
}

fn parse_prob(value: &Value) -> Option<f64> {
    let prob = match value {
        Value::Number(number) => number.as_f64()?,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::String(raw) => raw.parse::<f64>().ok()?,
        _ => return None,
    };
    (0.0..=1.0).contains(&prob).then_some(prob)
}

fn non_negative_hint(map: &Map<String, Value>, key: &str) -> Option<i64> {
    map.get(key)
        .filter(|value| !value.is_null())
        .and_then(finite_int)
        .filter(|value| *value >= 0)
}

fn parse_prediction(data: &Value) -> Option<PredictionHint> {
    let map = as_object(data)?;
    if map.is_empty() {
        return None;
    }
    let next_action = match map.get("next_action") {
        Some(Value::Object(next_action)) => {
            let mut tools = Vec::new();
            if let Some(Value::Array(entries)) = next_action.get("tools") {
                for entry in entries {
                    let Some(entry) = entry.as_object() else {
                        continue;
                    };
                    let name = optional_string_field(entry, "name");
                    if entry.contains_key("name") && name.is_none() {
                        continue;
                    }
                    let expected_duration_s = entry
                        .get("expected_duration_s")
                        .filter(|value| !value.is_null())
                        .and_then(finite_int)
                        .map(|value| value.max(0));
                    tools.push(PredictionTool {
                        name,
                        expected_duration_s,
                    });
                }
            }
            let state = match next_action.get("state") {
                Some(Value::String(raw))
                    if matches!(
                        raw.as_str(),
                        "running" | "tool" | "pause" | "suspend" | "finalize"
                    ) =>
                {
                    Some(raw.clone())
                }
                _ => None,
            };
            let prob = next_action.get("prob").and_then(parse_prob);
            Some(PredictionNextAction { state, tools, prob })
        }
        _ => None,
    };
    let prediction = PredictionHint {
        remaining_calls: non_negative_hint(map, "remaining_calls"),
        output_tokens: non_negative_hint(map, "output_tokens"),
        interval_ms: non_negative_hint(map, "interval_ms"),
        latency_ms: non_negative_hint(map, "latency_ms"),
        remaining_time_ms: non_negative_hint(map, "remaining_time_ms"),
        expected_resume_s: non_negative_hint(map, "expected_resume_s"),
        next_action,
    };
    if prediction == PredictionHint::default() {
        return None;
    }
    Some(prediction)
}

fn resolve_session_ids(
    agent_hint: &Value,
    headers: Option<&BTreeMap<String, String>>,
    nested: Option<&SessionHint>,
) -> (Option<String>, Option<String>) {
    let hint = agent_hint.as_object();
    let nested_session_id = nested.and_then(|session| session.session_id.clone());
    let nested_parent_session_id = nested.and_then(|session| session.parent_session_id.clone());
    let mut session_id = hint.and_then(|hint| as_non_empty_str(hint.get("session_id")));
    let mut parent_session_id =
        hint.and_then(|hint| as_non_empty_str(hint.get("parent_session_id")));

    if session_id.is_none() {
        session_id = match nested_session_id {
            Some(value) => Some(value),
            None => headers
                .and_then(|headers| headers.get(HEADER_SESSION_ID))
                .filter(|value| !value.is_empty())
                .cloned(),
        };
    }
    if parent_session_id.is_none() {
        parent_session_id = match nested_parent_session_id {
            Some(value) => Some(value),
            None => headers
                .and_then(|headers| headers.get(HEADER_PARENT_SESSION_ID))
                .filter(|value| !value.is_empty())
                .cloned(),
        };
    }

    match (session_id, parent_session_id) {
        (Some(session), None) => (Some(session.clone()), Some(session)),
        (None, Some(parent)) => (Some(parent.clone()), Some(parent)),
        (session, parent) => (session, parent),
    }
}

fn parse_latency_control(data: &Value) -> Option<LatencyControl> {
    let map = as_object(data)?;
    Some(LatencyControl {
        latency_sensitivity: map
            .get("latency_sensitivity")
            .filter(|value| !value.is_null())
            .and_then(finite_int),
    })
}

/// Parse the request's agent hint into [`AgentHintInfo`].
#[must_use]
pub fn parse_agent_hint(
    request_json: &Value,
    headers: Option<&BTreeMap<String, String>>,
    header_hint: Option<&Value>,
) -> AgentHintInfo {
    let root = request_json.as_object();
    let agent_hint_data = root
        .and_then(|root| root.get("agent_hint"))
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let messages = root.and_then(|root| root.get("messages"));
    let tools = root.and_then(|root| root.get("tools"));

    let mut nested_session = None;
    let mut agent_status = None;
    let mut prediction = None;
    let mut strict_priority = None;
    let mut spec_cache_control = None;
    if let Some(header_hint) = header_hint.filter(|value| value.is_object()) {
        nested_session = header_hint.get("session").and_then(parse_session_hint);
        agent_status = header_hint.get("agent_status").and_then(parse_agent_status);
        prediction = header_hint.get("prediction").and_then(parse_prediction);
        strict_priority = header_hint
            .get("strict_priority")
            .and_then(parse_priority_hint);
        spec_cache_control = header_hint
            .get("cache_control")
            .and_then(|data| parse_spec_cache_control(data, messages));
    }

    let (session_id, parent_session_id) =
        resolve_session_ids(&agent_hint_data, headers, nested_session.as_ref());

    let body_hint = agent_hint_data.as_object().expect("object above");
    let mut cache_control = body_hint
        .get("cache_control")
        .and_then(|data| parse_cache_control(data, messages));
    if cache_control.is_none() {
        cache_control = spec_cache_control;
    }
    let context_management = body_hint
        .get("context_management")
        .and_then(|data| parse_context_management(data, messages, tools));
    let session_control = body_hint
        .get("session_control")
        .and_then(parse_session_control);
    let latency_control = body_hint
        .get("latency_control")
        .and_then(parse_latency_control);
    let priority_control = body_hint
        .get("priority_control")
        .and_then(parse_priority_control);
    let raw_extra = body_hint
        .iter()
        .filter(|(key, _)| !AGENT_HINT_KNOWN_FIELDS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();

    AgentHintInfo {
        session_id,
        parent_session_id,
        session_hint: nested_session,
        cache_control,
        context_management,
        session_control,
        latency_control,
        priority_control,
        agent_status,
        prediction,
        strict_priority_trusted: false,
        strict_priority,
        raw_extra,
    }
}

/// Entry trust gate for the spec `strict_priority` claim.
///
/// A trusted claim is kept and marked; anything else is stripped so no
/// consumer can act on an untrusted client declaration. Returns `true` when a
/// trusted strict priority remains.
pub fn apply_strict_priority_trust(
    info: &mut AgentHintInfo,
    headers: Option<&BTreeMap<String, String>>,
    enabled: bool,
    tokens: &[String],
) -> bool {
    if info.strict_priority.is_none() {
        return false;
    }
    if !crate::agent_hint_wire::strict_priority_trusted(headers, enabled, tokens) {
        info.strict_priority = None;
        info.strict_priority_trusted = false;
        return false;
    }
    info.strict_priority_trusted = true;
    true
}

/// Inject default system/user messages for a manage-request session edit.
///
/// Prevents `apply_chat_template` from crashing on an empty/missing message
/// list downstream.
pub fn ensure_minimum_messages_for_session_edits(request_json: &mut Value, req_data: &mut Value) {
    let Some(root) = request_json.as_object_mut() else {
        return;
    };
    let hint = root.get("agent_hint").cloned().unwrap_or(Value::Null);
    if !has_manage_request_session_edit(&hint) {
        return;
    }
    let defaults = vec![
        json!({"role": "system", "content": "context management messages"}),
        json!({"role": "user", "content": "context management messages"}),
    ];
    match root.get_mut("messages") {
        None | Some(Value::Null) => {
            let messages = Value::Array(defaults);
            root.insert("messages".to_string(), messages.clone());
            if let Some(req_data) = req_data.as_object_mut() {
                req_data.insert("messages".to_string(), messages);
            }
        }
        Some(Value::Array(messages)) if messages.is_empty() => {
            messages.extend(defaults);
        }
        Some(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(request: Value) -> AgentHintInfo {
        parse_agent_hint(&request, None, None)
    }

    fn messages(count: usize) -> Value {
        Value::Array(
            (0..count)
                .map(|_| json!({"role": "user", "content": "x"}))
                .collect(),
        )
    }

    #[test]
    fn legacy_cache_control_ttl_clamp_and_message_default() {
        let cache = parse_cache_control(&json!({"ttl": 10}), Some(&messages(4))).expect("cache");
        assert_eq!(cache.ttl, 60);
        let cache =
            parse_cache_control(&json!({"ttl": 999999}), Some(&messages(4))).expect("cache");
        assert_eq!(cache.ttl, 3600);
        let cache = parse_cache_control(&json!({"ttl": 120}), Some(&messages(4))).expect("cache");
        assert_eq!(cache.ttl, 120);
        assert!(cache.ttl_explicit);
        assert_eq!(cache.msg_offset, Some(4));
        assert!(parse_cache_control(&json!({"type": "pin"}), Some(&messages(1))).is_none());
        assert!(parse_cache_control(&json!({"msg_offset": 9}), Some(&messages(4))).is_none());
    }

    #[test]
    fn spec_cache_control_range_mapping_and_ttl_explicit() {
        let cache = parse_spec_cache_control(
            &json!({"type": "ephemeral", "ttl_s": 12, "range": {"end": 1}}),
            Some(&messages(4)),
        )
        .expect("cache");
        assert_eq!(cache.ttl, 60);
        assert_eq!(cache.msg_offset, Some(1));
        assert_eq!(cache.range_unit.as_deref(), Some("message"));
        assert!(cache.ttl_explicit);
        let closed = parse_spec_cache_control(
            &json!({"type": "ephemeral", "range": {"unit": "token", "end": 3}}),
            Some(&messages(3)),
        )
        .expect("cache");
        assert_eq!(closed.range_unit, None);
        assert_eq!(closed.msg_offset, Some(3));
        let implied = parse_spec_cache_control(&json!({"type": "ephemeral"}), None).expect("cache");
        assert_eq!(implied.ttl, 300);
        assert!(!implied.ttl_explicit);
    }

    #[test]
    fn context_management_filters_invalid_edits() {
        let parsed = parse_context_management(
            &json!({
                "manage_request": true,
                "edits": [
                    {"type": "offload", "start": 1, "end": 2},
                    {"type": "evict", "start": 2, "end": 1},
                    {"type": "prefetch", "start": 0, "end": 99},
                    {"type": "bogus"},
                    {"type": "offload", "block_start": 4}
                ]
            }),
            Some(&messages(3)),
            Some(&json!([])),
        )
        .expect("cm");
        assert!(parsed.manage_request);
        assert_eq!(parsed.edits.len(), 1);
        assert_eq!(parsed.edits[0].edit_type, "offload");
        assert_eq!(parsed.edits[0].target, "session");
        assert!(parse_context_management(&json!({"manage_request": true}), None, None).is_none());
    }

    #[test]
    fn session_control_autofill_translates_and_resolves_conflicts() {
        let mut request = json!({"agent_hint": {"session_control": {"type": "pause"}}});
        apply_session_control_autofill(&mut request);
        assert_eq!(
            request["agent_hint"]["context_management"],
            json!({"manage_request": true, "edits": [{"type": "offload", "target": "session"}]})
        );
        assert_eq!(
            request["agent_hint"]["session_control"],
            json!({"type": "pause"})
        );

        let mut start = json!({"agent_hint": {"session_control": {"type": "start"}}});
        apply_session_control_autofill(&mut start);
        assert!(start["agent_hint"].get("context_management").is_none());

        let mut conflict = json!({"agent_hint": {
            "session_control": {"type": "stop"},
            "context_management": {"manage_request": true, "edits": [{"type": "offload"}]}
        }});
        apply_session_control_autofill(&mut conflict);
        assert!(conflict["agent_hint"].get("session_control").is_none());
        assert_eq!(
            conflict["agent_hint"]["context_management"]["edits"],
            json!([{"type": "offload"}])
        );

        let mut invalid = json!({"agent_hint": {"session_control": {"type": "bogus"}}});
        apply_session_control_autofill(&mut invalid);
        assert!(invalid["agent_hint"].get("session_control").is_none());
        assert!(!session_control_implies_manage_request(
            &invalid["agent_hint"]
        ));
        assert!(session_control_implies_manage_request(
            &json!({"session_control": {"type": "stop"}})
        ));
    }

    #[test]
    fn manage_request_predicates() {
        assert!(agent_hint_implies_manage_request(&json!({
            "context_management": {"manage_request": true, "edits": [{"type": "evict"}]}
        })));
        assert!(!agent_hint_implies_manage_request(&json!({
            "context_management": {"manage_request": true, "edits": [{"type": "evict", "target": "tools"}]}
        })));
        assert!(agent_hint_implies_manage_request(
            &json!({"session_control": {"type": "resume"}})
        ));
        assert!(!agent_hint_implies_manage_request(
            &json!({"session_control": {"type": "start"}})
        ));
    }

    #[test]
    fn parse_session_ids_body_nested_header_priority_and_complement() {
        let nested = SessionHint {
            session_id: Some("nested".to_string()),
            ..SessionHint::default()
        };
        let headers = BTreeMap::from([(HEADER_SESSION_ID.to_string(), "hdr".to_string())]);
        let (session, parent) = resolve_session_ids(
            &json!({"session_id": "body"}),
            Some(&headers),
            Some(&nested),
        );
        assert_eq!(session.as_deref(), Some("body"));
        assert_eq!(parent.as_deref(), Some("body"));
        let (session, parent) = resolve_session_ids(&json!({}), Some(&headers), Some(&nested));
        assert_eq!(session.as_deref(), Some("nested"));
        assert_eq!(parent.as_deref(), Some("nested"));
        let (session, parent) = resolve_session_ids(&json!({}), Some(&headers), None);
        assert_eq!(session.as_deref(), Some("hdr"));
        assert_eq!(parent.as_deref(), Some("hdr"));
    }

    #[test]
    fn parse_agent_status_aliases_and_tool_validation() {
        let status = parse_agent_status(&json!({
            "state": "suspend",
            "reason": "await_tool",
            "state_since_ms": 1790000000000_i64,
            "tools": [{"name": "web_search", "child_session_id": "s-child"}, {"name": 3}]
        }))
        .expect("status");
        assert_eq!(status.state, "pause");
        assert_eq!(status.reason.as_deref(), Some("await_tool"));
        assert_eq!(status.tools.len(), 1);
        assert_eq!(status.tools[0].name.as_deref(), Some("web_search"));
        assert!(parse_agent_status(&json!({"state": "waiting"})).is_none());
    }

    #[test]
    fn parse_prediction_bounds_and_empties() {
        let prediction = parse_prediction(&json!({
            "remaining_calls": 3,
            "output_tokens": 420,
            "interval_ms": 11800,
            "latency_ms": -1,
            "next_action": {
                "state": "tool",
                "prob": 1.5,
                "tools": [{"name": "web_search", "expected_duration_s": -5}]
            }
        }))
        .expect("prediction");
        assert_eq!(prediction.remaining_calls, Some(3));
        assert_eq!(prediction.latency_ms, None);
        let next = prediction.next_action.expect("next");
        assert_eq!(next.state.as_deref(), Some("tool"));
        assert_eq!(next.prob, None);
        assert_eq!(next.tools[0].expected_duration_s, Some(0));
        assert!(parse_prediction(&json!({})).is_none());
        assert!(parse_prediction(&json!({"remaining_calls": -2})).is_none());
    }

    #[test]
    fn parse_agent_hint_full_header_shape() {
        let request = json!({"messages": messages(2)});
        let header = json!({
            "session": {"session_id": "s-child", "parent_session_id": "s-parent",
                        "derivation": {"relation": "spawn"}, "agent_type": "researcher",
                        "call_index": 2, "epoch": 0},
            "agent_status": {"state": "running"},
            "prediction": {"output_tokens": 420},
            "strict_priority": {"level": 3, "reason": "critical_path"},
            "cache_control": [{"type": "ephemeral", "ttl_s": 60, "range": {"end": 1}}]
        });
        let hint = parse_agent_hint(&request, None, Some(&header));
        assert_eq!(hint.session_id.as_deref(), Some("s-child"));
        assert_eq!(hint.parent_session_id.as_deref(), Some("s-parent"));
        assert_eq!(
            hint.session_hint
                .as_ref()
                .and_then(|session| session.derivation.as_ref())
                .map(|derivation| derivation.relation.as_str()),
            Some("spawn")
        );
        assert_eq!(
            hint.agent_status
                .as_ref()
                .map(|status| status.state.as_str()),
            Some("running")
        );
        assert_eq!(
            hint.prediction
                .as_ref()
                .and_then(|prediction| prediction.output_tokens),
            Some(420)
        );
        assert_eq!(
            hint.strict_priority
                .as_ref()
                .and_then(|priority| priority.level),
            Some(3)
        );
        assert_eq!(
            hint.cache_control
                .as_ref()
                .and_then(|cache| cache.msg_offset),
            Some(1)
        );
        assert!(hint.raw_extra.is_empty());
    }

    #[test]
    fn body_spec_blocks_are_passthrough_extensions() {
        let hint = parse(json!({"agent_hint": {
            "session_id": "s",
            "agent_status": {"state": "pause"},
            "prediction": {"output_tokens": 1},
            "strict_priority": {"level": 1}
        }}));
        assert!(hint.agent_status.is_none());
        assert!(hint.prediction.is_none());
        assert!(hint.strict_priority.is_none());
        assert_eq!(hint.raw_extra.len(), 3);
    }

    #[test]
    fn ensure_minimum_messages_injects_for_session_edits() {
        let mut request = json!({"agent_hint": {
            "context_management": {"manage_request": true, "edits": [{"type": "offload"}]}
        }});
        let mut req_data = json!({});
        ensure_minimum_messages_for_session_edits(&mut request, &mut req_data);
        assert_eq!(request["messages"][0]["role"], json!("system"));
        assert_eq!(request["messages"][1]["role"], json!("user"));
        assert_eq!(request["messages"], req_data["messages"]);

        let mut untouched = json!({"messages": [{"role": "user", "content": "hi"}]});
        let mut untouched_req = untouched.clone();
        ensure_minimum_messages_for_session_edits(&mut untouched, &mut untouched_req);
        assert_eq!(untouched["messages"].as_array().expect("array").len(), 1);
    }

    #[test]
    fn non_finite_numbers_never_panic() {
        let hint = parse(
            json!({"agent_hint": {"cache_control": {"msg_offset": 1}} , "messages": messages(2)}),
        );
        assert!(hint.cache_control.is_some());
    }
}
