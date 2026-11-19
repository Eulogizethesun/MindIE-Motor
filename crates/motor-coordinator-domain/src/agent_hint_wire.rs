// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Wire-format adapter for the `X-Agent-Hint` HTTP header
//! (`domain/agent_hint_wire.py`).
//!
//! The header carries a base64url-encoded UTF-8 JSON object (padding
//! optional). Only the legacy-representable fields are merged into
//! `request_json["agent_hint"]`; the decoded payload is returned so
//! [`crate::agent_hint::parse_agent_hint`] can consume the spec blocks that
//! must never enter the request body. Body fields always win; header values
//! only fill gaps. Any decode/merge problem is swallowed.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::agent_hint::{CACHE_TTL_MAX, CACHE_TTL_MIN};

/// Lowercase header name (Starlette normalization).
pub const AGENT_HINT_WIRE_HEADER: &str = "x-agent-hint";
const AGENT_HINT_WIRE_HEADER_ALT: &str = "X-Agent-Hint";
/// Lowercase strict-priority bearer token header.
pub const STRICT_PRIORITY_TOKEN_HEADER: &str = "x-strict-priority-token";
const STRICT_PRIORITY_TOKEN_HEADER_ALT: &str = "X-Strict-Priority-Token";
const MAX_HEADER_VALUE_CHARS: usize = 16 * 1024;

fn header_value<'a>(
    headers: &'a BTreeMap<String, String>,
    name: &str,
    alt: &str,
) -> Option<&'a str> {
    headers
        .get(name)
        .or_else(|| headers.get(alt))
        .map(String::as_str)
}

fn base64_value(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

fn decode_base64url(raw: &str) -> Option<Vec<u8>> {
    let unpadded = raw.trim_end_matches('=');
    let mut accumulator = 0_u32;
    let mut bits = 0_u32;
    let mut decoded = Vec::with_capacity(unpadded.len() * 3 / 4);
    for byte in unpadded.bytes() {
        // Python's non-validating decoder ignores whitespace; reject other
        // non-alphabet bytes deterministically.
        if byte.is_ascii_whitespace() {
            continue;
        }
        let value = base64_value(byte)?;
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push((accumulator >> bits) as u8);
        }
    }
    Some(decoded)
}

/// Decode a base64url `X-Agent-Hint` value into its JSON object.
///
/// Returns `None` for missing, oversized or malformed input; never panics.
#[must_use]
pub fn decode_agent_hint_header(value: &str) -> Option<Value> {
    let value = value.trim();
    if value.is_empty() || value.len() > MAX_HEADER_VALUE_CHARS {
        return None;
    }
    let bytes = decode_base64url(value)?;
    let decoded: Value = serde_json::from_slice(&bytes).ok()?;
    decoded.is_object().then_some(decoded)
}

fn as_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Bool(_) => None,
        Value::Number(number) => number.as_i64().or_else(|| {
            number
                .as_f64()
                .filter(|value| value.is_finite() && value.fract() == 0.0)
                .map(|value| value as i64)
        }),
        _ => None,
    }
}

fn fill_if_absent(map: &mut Map<String, Value>, key: &str, value: Value) {
    if map.get(key).is_none_or(Value::is_null) {
        map.insert(key.to_string(), value);
    }
}

fn merge_session_fields(agent_hint: &mut Map<String, Value>, decoded: &Map<String, Value>) {
    let Some(Value::Object(session)) = decoded.get("session") else {
        return;
    };
    if let Some(Value::String(session_id)) = session.get("session_id") {
        if !session_id.is_empty() {
            fill_if_absent(agent_hint, "session_id", json!(session_id));
        }
    }
    if let Some(Value::String(parent)) = session.get("parent_session_id") {
        if !parent.is_empty() {
            fill_if_absent(agent_hint, "parent_session_id", json!(parent));
        }
    }
}

fn merge_priority(agent_hint: &mut Map<String, Value>, decoded: &Map<String, Value>) {
    let Some(Value::Object(priority)) = decoded.get("priority") else {
        return;
    };
    let Some(level) = as_int(priority.get("level")) else {
        return;
    };
    if !agent_hint
        .get("priority_control")
        .is_some_and(Value::is_object)
    {
        agent_hint.insert("priority_control".to_string(), json!({}));
    }
    let Some(Value::Object(priority_control)) = agent_hint.get_mut("priority_control") else {
        return;
    };
    if priority_control.get("priority").is_none_or(Value::is_null) {
        priority_control.insert("priority".to_string(), json!(level));
    }
    if let Some(Value::String(reason)) = priority.get("reason") {
        if priority_control.get("reason").is_none_or(Value::is_null) {
            priority_control.insert("reason".to_string(), json!(reason));
        }
    }
}

fn merge_latency(agent_hint: &mut Map<String, Value>, decoded: &Map<String, Value>) {
    let Some(Value::Object(prediction)) = decoded.get("prediction") else {
        return;
    };
    let Some(latency_ms) = as_int(prediction.get("latency_ms")) else {
        return;
    };
    if !agent_hint
        .get("latency_control")
        .is_some_and(Value::is_object)
    {
        agent_hint.insert("latency_control".to_string(), json!({}));
    }
    let Some(Value::Object(latency_control)) = agent_hint.get_mut("latency_control") else {
        return;
    };
    if latency_control
        .get("latency_sensitivity")
        .is_none_or(Value::is_null)
    {
        latency_control.insert("latency_sensitivity".to_string(), json!(latency_ms));
    }
}

/// Decode `X-Agent-Hint` from headers and merge its legacy-compatible fields
/// into the body. Returns the decoded payload for `parse_agent_hint`.
pub fn apply_agent_hint_header(
    request_json: &mut Value,
    headers: Option<&BTreeMap<String, String>>,
) -> Option<Value> {
    let headers = headers?;
    let raw = header_value(headers, AGENT_HINT_WIRE_HEADER, AGENT_HINT_WIRE_HEADER_ALT)?;
    let decoded = decode_agent_hint_header(raw)?;
    let root = request_json.as_object_mut()?;
    if !root.get("agent_hint").is_some_and(Value::is_object) {
        root.insert("agent_hint".to_string(), json!({}));
    }
    let agent_hint = root
        .get_mut("agent_hint")
        .and_then(Value::as_object_mut)
        .expect("inserted above");
    let decoded_map = decoded.as_object().expect("decode returned an object");
    merge_session_fields(agent_hint, decoded_map);
    merge_priority(agent_hint, decoded_map);
    merge_latency(agent_hint, decoded_map);
    Some(decoded)
}

fn map_spec_cache_control(decoded: Option<&Value>) -> Option<Value> {
    let decoded = decoded?.as_object()?;
    let raw = decoded.get("cache_control")?;
    let raw = match raw {
        Value::Array(entries) => entries.first()?,
        other => other,
    };
    let raw = raw.as_object()?;
    let cache_type = match raw.get("type") {
        Some(Value::String(raw)) => Some(raw.as_str()),
        _ => None,
    };
    if !matches!(cache_type, None | Some("" | "ephemeral")) {
        return None;
    }
    let mut mapped = Map::new();
    mapped.insert("type".to_string(), json!("ephemeral"));
    let ttl = as_int(raw.get("ttl_s")).or_else(|| as_int(raw.get("ttl")));
    if let Some(ttl) = ttl {
        mapped.insert(
            "ttl".to_string(),
            json!(ttl.clamp(CACHE_TTL_MIN, CACHE_TTL_MAX)),
        );
    }
    let mut msg_offset = as_int(raw.get("msg_offset"));
    if let Some(Value::Object(range)) = raw.get("range") {
        let unit_ok = match range.get("unit") {
            None | Some(Value::Null) => true,
            Some(Value::String(unit)) => unit.is_empty() || unit == "message",
            Some(_) => false,
        };
        let start_ok = match range.get("start") {
            None | Some(Value::Null) => true,
            Some(value) => as_int(Some(value)).is_some_and(|start| start == 0),
        };
        let end = as_int(range.get("end"));
        if unit_ok && start_ok {
            if let Some(end) = end.filter(|end| *end > 0) {
                msg_offset = Some(end);
            }
        }
    }
    if let Some(msg_offset) = msg_offset.filter(|offset| *offset >= 1) {
        mapped.insert("msg_offset".to_string(), json!(msg_offset));
    }
    Some(Value::Object(mapped))
}

/// Merge the header spec `cache_control` into the body forwarded to the engine.
pub fn apply_spec_cache_control_to_engine_body(engine_body: &mut Value, decoded: Option<&Value>) {
    let Some(root) = engine_body.as_object_mut() else {
        return;
    };
    let Some(mapped) = map_spec_cache_control(decoded) else {
        return;
    };
    if !root.get("agent_hint").is_some_and(Value::is_object) {
        if root.get("agent_hint").is_some_and(|value| !value.is_null()) {
            return;
        }
        root.insert("agent_hint".to_string(), json!({}));
    }
    let Some(agent_hint) = root.get_mut("agent_hint").and_then(Value::as_object_mut) else {
        return;
    };
    if agent_hint.get("cache_control").is_none_or(Value::is_null) {
        agent_hint.insert("cache_control".to_string(), mapped);
    }
}

/// Extract the spec `priority.level` from `X-Agent-Hint` headers.
#[must_use]
pub fn extract_priority_from_hint_headers(
    headers: Option<&BTreeMap<String, String>>,
) -> Option<i64> {
    let headers = headers?;
    let raw = header_value(headers, AGENT_HINT_WIRE_HEADER, AGENT_HINT_WIRE_HEADER_ALT)?;
    let decoded = decode_agent_hint_header(raw)?;
    let priority = decoded.get("priority")?.as_object()?;
    as_int(priority.get("level"))
}

/// Extract spec `strict_priority.{level, reason}` from `X-Agent-Hint` headers.
#[must_use]
pub fn extract_strict_priority_from_hint_headers(
    headers: Option<&BTreeMap<String, String>>,
) -> Option<(i64, Option<String>)> {
    let headers = headers?;
    let raw = header_value(headers, AGENT_HINT_WIRE_HEADER, AGENT_HINT_WIRE_HEADER_ALT)?;
    let decoded = decode_agent_hint_header(raw)?;
    let strict = decoded.get("strict_priority")?.as_object()?;
    let level = as_int(strict.get("level"))?;
    let reason = strict
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some((level, reason))
}

/// `X-Strict-Priority-Token` header value (trimmed, empty -> `None`).
#[must_use]
pub fn extract_strict_priority_token(headers: Option<&BTreeMap<String, String>>) -> Option<String> {
    let headers = headers?;
    let token = header_value(
        headers,
        STRICT_PRIORITY_TOKEN_HEADER,
        STRICT_PRIORITY_TOKEN_HEADER_ALT,
    )?;
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_string())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

fn constant_time_token_match(token: &str, tokens: &[String]) -> bool {
    let token = token.as_bytes();
    let mut matched = false;
    for candidate in tokens {
        matched |= constant_time_eq(token, candidate.as_bytes());
    }
    matched
}

/// Trust rule shared by the rate-limit middleware and the dispatch entry:
/// enabled channel, non-empty token list, matching bearer token.
#[must_use]
pub fn strict_priority_trusted(
    headers: Option<&BTreeMap<String, String>>,
    enabled: bool,
    tokens: &[String],
) -> bool {
    if !enabled || tokens.is_empty() {
        return false;
    }
    extract_strict_priority_token(headers)
        .is_some_and(|token| constant_time_token_match(&token, tokens))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN_HINT_B64: &str = concat!(
        "eyJzZXNzaW9uIjp7InNlc3Npb25faWQiOiJzLTdmM2EyYyIsImFnZW50X3R5cGUiOiJyZXNlYXJjaGVy",
        "IiwiZXBvY2giOjB9LCJwcmlvcml0eSI6eyJsZXZlbCI6MSwicmVhc29uIjoidXNlcl93YWl0aW5nIn0s",
        "InByZWRpY3Rpb24iOnsibGF0ZW5jeV9tcyI6NDEwMCwicmVtYWluaW5nX2NhbGxzIjozLCJvdXRwdXRf",
        "dG9rZW5zIjo0MjB9fQ"
    );

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    fn b64(obj: &Value) -> String {
        // Test-only encoder over the same url-safe alphabet (no padding, like
        // the Dify plugin).
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let bytes = serde_json::to_vec(obj).expect("json");
        let mut output = String::new();
        let mut accumulator = 0_u32;
        let mut bits = 0_u32;
        for byte in bytes {
            accumulator = (accumulator << 8) | u32::from(byte);
            bits += 8;
            while bits >= 6 {
                bits -= 6;
                output.push(ALPHABET[((accumulator >> bits) & 0x3f) as usize] as char);
            }
        }
        if bits > 0 {
            output.push(ALPHABET[((accumulator << (6 - bits)) & 0x3f) as usize] as char);
        }
        output
    }

    #[test]
    fn golden_vector_decodes_to_the_documented_hint() {
        let decoded = decode_agent_hint_header(GOLDEN_HINT_B64).expect("golden");
        assert_eq!(
            decoded,
            json!({
                "session": {"session_id": "s-7f3a2c", "agent_type": "researcher", "epoch": 0},
                "priority": {"level": 1, "reason": "user_waiting"},
                "prediction": {"latency_ms": 4100, "remaining_calls": 3, "output_tokens": 420},
            })
        );
        let padded = format!(
            "{GOLDEN_HINT_B64}{}",
            "=".repeat((4 - GOLDEN_HINT_B64.len() % 4) % 4)
        );
        assert_eq!(decode_agent_hint_header(&padded), Some(decoded));
    }

    #[test]
    fn malformed_headers_return_none() {
        assert!(decode_agent_hint_header("").is_none());
        assert!(decode_agent_hint_header("   ").is_none());
        assert!(decode_agent_hint_header("not-base64!!").is_none());
        assert!(decode_agent_hint_header(&b64(&json!(["not", "an", "object"]))).is_none());
        assert!(decode_agent_hint_header(&"x".repeat(20_000)).is_none());
    }

    #[test]
    fn apply_merges_legacy_fields_and_body_wins() {
        let mut request = json!({});
        let decoded = apply_agent_hint_header(
            &mut request,
            Some(&headers(&[(AGENT_HINT_WIRE_HEADER, GOLDEN_HINT_B64)])),
        );
        assert!(decoded.is_some());
        assert_eq!(
            request,
            json!({"agent_hint": {
                "session_id": "s-7f3a2c",
                "priority_control": {"priority": 1, "reason": "user_waiting"},
                "latency_control": {"latency_sensitivity": 4100},
            }})
        );

        let mut body = json!({"agent_hint": {"session_id": "body-session", "priority_control": {"priority": 9}}});
        apply_agent_hint_header(
            &mut body,
            Some(&headers(&[("X-Agent-Hint", GOLDEN_HINT_B64)])),
        );
        assert_eq!(body["agent_hint"]["session_id"], json!("body-session"));
        assert_eq!(body["agent_hint"]["priority_control"]["priority"], json!(9));
        assert_eq!(
            body["agent_hint"]["priority_control"]["reason"],
            json!("user_waiting")
        );
    }

    #[test]
    fn apply_without_or_with_bad_header_is_noop() {
        let mut request = json!({});
        assert!(apply_agent_hint_header(&mut request, Some(&BTreeMap::new())).is_none());
        assert!(apply_agent_hint_header(&mut request, None).is_none());
        assert!(allow_bad(&mut request).is_none());
        assert_eq!(request, json!({}));
    }

    fn allow_bad(request: &mut Value) -> Option<Value> {
        apply_agent_hint_header(
            request,
            Some(&headers(&[(AGENT_HINT_WIRE_HEADER, "@@@bad@@@")])),
        )
    }

    #[test]
    fn non_dict_body_hint_is_replaced() {
        let mut request = json!({"agent_hint": "garbage"});
        apply_agent_hint_header(
            &mut request,
            Some(&headers(&[(AGENT_HINT_WIRE_HEADER, GOLDEN_HINT_B64)])),
        );
        assert_eq!(request["agent_hint"]["session_id"], json!("s-7f3a2c"));
    }

    #[test]
    fn spec_cache_control_mapping_and_clamping() {
        let mut engine = json!({});
        apply_spec_cache_control_to_engine_body(
            &mut engine,
            Some(&json!({"cache_control": [
                {"type": "ephemeral", "ttl_s": 120, "range": {"start": 0, "end": 5}},
                {"type": "ephemeral", "ttl_s": 60}
            ]})),
        );
        assert_eq!(
            engine["agent_hint"]["cache_control"],
            json!({"type": "ephemeral", "ttl": 120, "msg_offset": 5})
        );

        let mut clamped = json!({});
        apply_spec_cache_control_to_engine_body(
            &mut clamped,
            Some(&json!({"cache_control": {"type": "ephemeral", "ttl_s": 999999}})),
        );
        assert_eq!(clamped["agent_hint"]["cache_control"]["ttl"], json!(3600));

        let mut bad = json!({});
        apply_spec_cache_control_to_engine_body(
            &mut bad,
            Some(&json!({"cache_control": {"type": "pin"}})),
        );
        assert!(bad.get("agent_hint").is_none());

        let mut start = json!({});
        apply_spec_cache_control_to_engine_body(
            &mut start,
            Some(
                &json!({"cache_control": {"type": "ephemeral", "ttl_s": 60, "range": {"start": 2, "end": 9}}}),
            ),
        );
        assert_eq!(
            start["agent_hint"]["cache_control"],
            json!({"type": "ephemeral", "ttl": 60})
        );

        let mut zero = json!({});
        apply_spec_cache_control_to_engine_body(
            &mut zero,
            Some(
                &json!({"cache_control": {"type": "ephemeral", "ttl_s": 60, "range": {"end": 0}, "msg_offset": 0}}),
            ),
        );
        assert_eq!(
            zero["agent_hint"]["cache_control"],
            json!({"type": "ephemeral", "ttl": 60})
        );

        let mut body_wins =
            json!({"agent_hint": {"cache_control": {"type": "ephemeral", "ttl": 42}}});
        apply_spec_cache_control_to_engine_body(
            &mut body_wins,
            Some(&json!({"cache_control": {"type": "ephemeral", "ttl_s": 600}})),
        );
        assert_eq!(
            body_wins["agent_hint"]["cache_control"],
            json!({"type": "ephemeral", "ttl": 42})
        );
    }

    #[test]
    fn priority_and_strict_priority_extraction() {
        let priority = b64(&json!({"priority": {"level": 3, "reason": "critical_path"}}));
        assert_eq!(
            extract_priority_from_hint_headers(Some(&headers(&[(
                AGENT_HINT_WIRE_HEADER,
                &priority
            )]))),
            Some(3)
        );
        assert_eq!(
            extract_priority_from_hint_headers(Some(&headers(&[(
                AGENT_HINT_WIRE_HEADER,
                &b64(&json!({"priority": {"level": "high"}}))
            )]))),
            None
        );
        let strict = b64(&json!({
            "strict_priority": {"level": 5, "reason": "critical_path"}
        }));
        assert_eq!(
            extract_strict_priority_from_hint_headers(Some(&headers(&[(
                AGENT_HINT_WIRE_HEADER,
                &strict
            )]))),
            Some((5, Some("critical_path".to_string())))
        );
        let noreason = b64(&json!({"strict_priority": {"level": 2}}));
        assert_eq!(
            extract_strict_priority_from_hint_headers(Some(&headers(&[(
                AGENT_HINT_WIRE_HEADER,
                &noreason
            )]))),
            Some((2, None))
        );
    }

    #[test]
    fn strict_priority_trust_rule_and_constant_time_scan() {
        let token_headers = headers(&[(STRICT_PRIORITY_TOKEN_HEADER, "tok-1")]);
        let tokens = vec!["tok-1".to_string(), "tok-2".to_string()];
        assert!(strict_priority_trusted(Some(&token_headers), true, &tokens));
        assert!(!strict_priority_trusted(
            Some(&token_headers),
            false,
            &tokens
        ));
        assert!(!strict_priority_trusted(Some(&token_headers), true, &[]));
        assert!(!strict_priority_trusted(
            Some(&headers(&[(STRICT_PRIORITY_TOKEN_HEADER, "other")])),
            true,
            &tokens
        ));
        assert!(strict_priority_trusted(
            Some(&headers(&[(STRICT_PRIORITY_TOKEN_HEADER_ALT, "tok-1")])),
            true,
            &tokens
        ));
        let prefix = vec!["secret-abc".to_string(), "secret-def".to_string()];
        assert!(!strict_priority_trusted(
            Some(&headers(&[(STRICT_PRIORITY_TOKEN_HEADER, "secret-a")])),
            true,
            &prefix
        ));
    }
}
