// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Transport-independent router helpers from `strategies/base.py` (p15 batch 1).
//!
//! The async HTTP/fastapi plumbing of `BaseRouter` lands with the coordinator
//! binary in p17; this module fixes the pure decisions that shape a request:
//! lifecycle states, the prefill request rewrite, engine request-id lookup and
//! cancellation classification.

use motor_types::PDRole;

use crate::json::OrderedValue;

/// Cancellation reason literals from `motor/common/utils/error.py`.
pub mod cancel_reason {
    /// `NODE_FAULT`.
    pub const NODE_FAULT: &str = "Node fault";
    /// `CLIENT_DISCONNECT`.
    pub const CLIENT_DISCONNECT: &str = "Client disconnected";
    /// `DISPATCH_ABORT`.
    pub const DISPATCH_ABORT: &str = "Cancelled by dispatch";
    /// `SCOPE_ABORT`.
    pub const SCOPE_ABORT: &str = "Cancelled via cancel scope";
    /// `INFER_TIMEOUT`.
    pub const INFER_TIMEOUT: &str = "Infer timeout";
    /// Reason used when the cancellation carries no argument.
    pub const DEFAULT_REASON: &str = "Exception";
}

/// OpenAI request/response field names used by the router (`OpenAIField`).
pub mod field {
    /// `messages`.
    pub const MESSAGES: &str = "messages";
    /// `prompt`.
    pub const PROMPT: &str = "prompt";
    /// `model`.
    pub const MODEL: &str = "model";
    /// `stream`.
    pub const STREAM: &str = "stream";
    /// `stream_options`.
    pub const STREAM_OPTIONS: &str = "stream_options";
    /// `min_tokens`.
    pub const MIN_TOKENS: &str = "min_tokens";
    /// `max_tokens`.
    pub const MAX_TOKENS: &str = "max_tokens";
    /// `max_completion_tokens`.
    pub const MAX_COMPLETION_TOKENS: &str = "max_completion_tokens";
    /// `return_token_ids`.
    pub const RETURN_TOKEN_IDS: &str = "return_token_ids";
    /// `choices`.
    pub const CHOICES: &str = "choices";
    /// `usage`.
    pub const USAGE: &str = "usage";
    /// `token_ids`.
    pub const TOKEN_IDS: &str = "token_ids";
    /// `text`.
    pub const TEXT: &str = "text";
    /// `delta`.
    pub const DELTA: &str = "delta";
    /// `message`.
    pub const MESSAGE: &str = "message";
    /// `finish_reason`.
    pub const FINISH_REASON: &str = "finish_reason";
}

/// Request lifecycle state (`ReqState`), wire values preserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReqState {
    /// Request arrived.
    Arrive,
    /// Scheduling an encode instance.
    EScheduling,
    /// Encode instance allocated.
    EAllocated,
    /// Scheduling a prefill instance.
    PScheduling,
    /// Prefill instance allocated.
    PAllocated,
    /// Prefill completed.
    PrefillEnd,
    /// First token received.
    FirstTokenFinish,
    /// Scheduling a decode instance.
    DScheduling,
    /// Decode instance allocated.
    DAllocated,
    /// Decode completed.
    DecodeEnd,
    /// Invalid.
    Invalid,
    /// Timed out.
    Timeout,
    /// Failed.
    Exception,
    /// Recomputing.
    Recompute,
}

impl ReqState {
    /// Reference label (`ReqState` value), used in status logs.
    #[must_use]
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

/// `_scheduling_state_for_role`.
#[must_use]
pub const fn scheduling_state_for_role(role: PDRole) -> ReqState {
    match role {
        PDRole::Encode => ReqState::EScheduling,
        PDRole::Prefill => ReqState::PScheduling,
        PDRole::Decode | PDRole::Union => ReqState::DScheduling,
    }
}

/// `_allocated_state_for_role`.
#[must_use]
pub const fn allocated_state_for_role(role: PDRole) -> ReqState {
    match role {
        PDRole::Encode => ReqState::EAllocated,
        PDRole::Prefill => ReqState::PAllocated,
        PDRole::Decode | PDRole::Union => ReqState::DAllocated,
    }
}

/// Result of `check_cancel_error`: the normalized reason and whether the
/// attempt may be retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelDisposition {
    /// Normalized reason.
    pub reason: String,
    /// Whether the caller may reschedule.
    pub retry: bool,
}

/// `check_cancel_error` from `strategies/base.py`.
///
/// Client disconnect, dispatch abort and infer timeout are terminal; a cancel
/// scope abort is normalized to the `SCOPE_ABORT` literal; a node fault keeps
/// its full reason and is retryable. Anything else keeps the reason and retries.
#[must_use]
pub fn check_cancel_error(reason: &str) -> CancelDisposition {
    if reason.is_empty() {
        return CancelDisposition {
            reason: cancel_reason::DEFAULT_REASON.to_string(),
            retry: true,
        };
    }
    if matches!(
        reason,
        cancel_reason::CLIENT_DISCONNECT
            | cancel_reason::DISPATCH_ABORT
            | cancel_reason::INFER_TIMEOUT
    ) {
        return CancelDisposition {
            reason: reason.to_string(),
            retry: false,
        };
    }
    if reason.starts_with(cancel_reason::SCOPE_ABORT) {
        return CancelDisposition {
            reason: cancel_reason::SCOPE_ABORT.to_string(),
            retry: false,
        };
    }
    if reason.starts_with(cancel_reason::NODE_FAULT) {
        return CancelDisposition {
            reason: reason.to_string(),
            retry: true,
        };
    }
    CancelDisposition {
        reason: reason.to_string(),
        retry: true,
    }
}

fn number(value: i64) -> OrderedValue {
    OrderedValue::Number(serde_json::Number::from(value))
}

/// `BaseRouter._apply_prefill_params`.
///
/// Forces a single-token non-streaming prefill body, drops `stream_options`
/// and (optionally) sets `min_tokens=1`. Key order follows the reference
/// `dict.copy()` + assignment semantics via [`OrderedValue`].
#[must_use]
pub fn apply_prefill_params(request: &OrderedValue, set_min_tokens: bool) -> OrderedValue {
    let mut prefill = request.clone();
    let Some(entries) = prefill.as_object_mut() else {
        return prefill;
    };
    insert_or_replace(entries, field::STREAM, OrderedValue::Bool(false));
    insert_or_replace(entries, field::MAX_TOKENS, number(1));
    if entries
        .iter()
        .any(|(key, _)| key == field::MAX_COMPLETION_TOKENS)
    {
        insert_or_replace(entries, field::MAX_COMPLETION_TOKENS, number(1));
    }
    if set_min_tokens {
        insert_or_replace(entries, field::MIN_TOKENS, number(1));
    }
    entries.retain(|(key, _)| key != field::STREAM_OPTIONS);
    prefill
}

fn insert_or_replace(entries: &mut Vec<(String, OrderedValue)>, key: &str, value: OrderedValue) {
    if let Some(entry) = entries.iter_mut().find(|(existing, _)| existing == key) {
        entry.1 = value;
    } else {
        entries.push((key.to_string(), value));
    }
}

/// `BaseRouter._forward_request_id`: prefer a non-empty `request_id`/`rid`.
#[must_use]
pub fn forward_request_id(request: &OrderedValue, fallback: &str) -> String {
    if let Some(entries) = request.as_object() {
        for key in ["request_id", "rid"] {
            if let Some((_, OrderedValue::String(value))) =
                entries.iter().find(|(existing, _)| existing == key)
            {
                if !value.is_empty() {
                    return value.clone();
                }
            }
        }
    }
    fallback.to_string()
}

/// Trace id length used by `_is_valid_trace_id`.
pub const TRACE_ID_LENGTH: usize = 32;

/// `_is_valid_trace_id`: 32 hex digits, not the all-zero id.
#[must_use]
pub fn is_valid_trace_id(trace_id: &str) -> bool {
    trace_id.len() == TRACE_ID_LENGTH
        && trace_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        && trace_id.bytes().any(|byte| byte != b'0')
}

/// `_extract_trace_id_from_traceparent`.
///
/// Splits at `-`, requires at least four parts and validates part index 1.
#[must_use]
pub fn extract_trace_id_from_traceparent(traceparent: Option<&str>) -> Option<String> {
    let value = traceparent?.trim();
    if value.is_empty() {
        return None;
    }
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() < 4 {
        return None;
    }
    let trace_id = parts[1].to_lowercase();
    if is_valid_trace_id(&trace_id) {
        Some(trace_id)
    } else {
        None
    }
}

/// Append the reference's unique request-id suffix shape.
///
/// Python uses `uuid4().hex[:8]`; the caller supplies the random suffix so the
/// decision stays deterministic and testable.
#[must_use]
pub fn append_unique_request_id_suffix(upstream_id: &str, suffix: &str) -> String {
    format!("{upstream_id}-{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_classification_matches_reference() {
        assert_eq!(
            check_cancel_error(cancel_reason::CLIENT_DISCONNECT),
            CancelDisposition {
                reason: cancel_reason::CLIENT_DISCONNECT.to_string(),
                retry: false,
            }
        );
        let scope = check_cancel_error("Cancelled via cancel scope: upstream");
        assert_eq!(scope.reason, cancel_reason::SCOPE_ABORT);
        assert!(!scope.retry);
        let node = check_cancel_error("Node fault: pod removed");
        assert!(node.retry);
        assert!(node.reason.starts_with(cancel_reason::NODE_FAULT));
    }

    #[test]
    fn prefill_params_force_single_token() {
        let request = OrderedValue::parse_str(
            r#"{"model":"m","stream":true,"stream_options":{"x":1},"max_tokens":9,"max_completion_tokens":8,"messages":[]}"#,
        )
        .expect("json");
        let prefill = apply_prefill_params(&request, true);
        assert_eq!(
            prefill.to_compact_string(),
            r#"{"model":"m","stream":false,"max_tokens":1,"max_completion_tokens":1,"messages":[],"min_tokens":1}"#
        );
    }

    #[test]
    fn traceparent_validation() {
        assert_eq!(
            extract_trace_id_from_traceparent(Some(
                "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01"
            ))
            .as_deref(),
            Some("4bf92f3577b34da6a3ce929d0e0e4736")
        );
        assert!(extract_trace_id_from_traceparent(Some(
            "00-00000000000000000000000000000000-01-01"
        ))
        .is_none());
        assert!(extract_trace_id_from_traceparent(Some("bad")).is_none());
    }
}
