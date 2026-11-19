// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Metaserver callback validation (PLAN §p15 batch 2).
//!
//! Ports the request-validation half of `dispatch.handle_metaserver_request`
//! and `UnifiedPDRouter.handle_metaserver_request`:
//!
//! * 400 — missing/invalid `attempt` query parameter or `request_id`;
//! * 404 — unknown request id or missing Trigger attempt;
//! * 409 — stale attempt / generation / prompt callback, cancelled request,
//!   inactive attempt, missing decode resource, or a prefill dispatch that
//!   never completed;
//! * `{}` — the callback is a duplicate of an already-completed prefill
//!   (idempotent retry success).
//!
//! The actual forwarding POST stays in p17.

use std::collections::BTreeMap;

use crate::adapters::pd_protocol::trim_vllm_engine_request_id;
use crate::dispatch_session::AttemptState;
use crate::json::OrderedValue;
use crate::token_only::parse_token_only_request_id;

/// Render plan subset the callback validates against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPlanView {
    /// Prompt generation number.
    pub generation: i64,
    /// Engine request id per prompt.
    pub prompt_engine_request_ids: Vec<String>,
}

/// Trigger-attempt state visible to the callback validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerAttemptView {
    /// Attempt sequence.
    pub attempt_seq: u32,
    /// Render plan, when one was resolved.
    pub render_plan: Option<RenderPlanView>,
    /// `req_info.is_cancelled`.
    pub cancelled: bool,
    /// Attempt lifecycle state.
    pub state: AttemptState,
    /// Whether a decode resource is allocated.
    pub has_decode_resource: bool,
    /// Per-prompt completion flags.
    pub prompt_prefill_completed: BTreeMap<Option<i64>, bool>,
    /// Per-prompt dispatch flags.
    pub prompt_prefill_dispatched: BTreeMap<Option<i64>, bool>,
}

/// Raw callback inputs.
#[derive(Debug, Clone)]
pub struct MetaserverCallback<'a> {
    /// Parsed JSON body; `None` when parsing failed.
    pub body: Option<&'a OrderedValue>,
    /// Raw `?attempt=` query value.
    pub attempt_query: Option<&'a str>,
    /// Whether `request_manager.get_req_info(request_id)` found a request.
    pub request_found: bool,
    /// `req_info._trigger_attempt`.
    pub trigger_attempt: Option<&'a TriggerAttemptView>,
}

/// What the caller should do after validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackDecision {
    /// Return `{}` without forwarding (duplicate completed callback).
    IdempotentSuccess,
    /// Forward the callback to P for this prompt.
    Forward {
        /// Prompt index after single-prompt normalization.
        prompt_index: Option<i64>,
    },
}

/// Callback rejection with the reference status and detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaserverError {
    /// HTTP status.
    pub status: u16,
    /// `HTTPException.detail`.
    pub detail: String,
}

impl MetaserverError {
    fn new(status: u16, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for MetaserverError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.status, self.detail)
    }
}

impl std::error::Error for MetaserverError {}

/// Validate one metaserver callback.
///
/// # Errors
///
/// Returns the first reference rejection (400/404/409) in evaluation order.
pub fn validate_callback(
    callback: &MetaserverCallback<'_>,
) -> Result<CallbackDecision, MetaserverError> {
    let Some(body) = callback.body else {
        return Err(MetaserverError::new(400, "Invalid JSON format"));
    };
    let Some(entries) = body.as_object() else {
        return Err(MetaserverError::new(400, "Empty request json"));
    };
    if entries.is_empty() {
        return Err(MetaserverError::new(400, "Empty request json"));
    }
    let raw_request_id = entries
        .iter()
        .find(|(key, _)| key == "request_id")
        .map(|(_, value)| value);
    let engine_request_id = trim_vllm_engine_request_id(&python_string_or_empty(raw_request_id));
    let (request_id, id_attempt_seq, generation, prompt_index) =
        parse_token_only_request_id(&engine_request_id);
    if request_id.is_empty() {
        return Err(MetaserverError::new(400, "Missing request_id"));
    }
    if !callback.request_found {
        return Err(MetaserverError::new(
            404,
            format!("Request ID {request_id} not found"),
        ));
    }
    let attempt_seq = match callback.attempt_query {
        None => return Err(MetaserverError::new(400, "Missing attempt query parameter")),
        Some(raw) => raw
            .parse::<i64>()
            .map_err(|_| MetaserverError::new(400, "Invalid attempt query parameter"))?,
    };
    let Some(attempt) = callback.trigger_attempt else {
        return Err(MetaserverError::new(404, "Trigger attempt not found"));
    };
    if i64::from(attempt.attempt_seq) != attempt_seq {
        return Err(MetaserverError::new(409, "Stale trigger attempt callback"));
    }
    if id_attempt_seq.is_some_and(|value| value != attempt_seq) {
        return Err(MetaserverError::new(409, "Stale trigger attempt callback"));
    }
    let plan = attempt.render_plan.as_ref();
    if let Some(generation) = generation {
        match plan {
            Some(plan) if generation == plan.generation => {}
            _ => {
                return Err(MetaserverError::new(
                    409,
                    "Stale trigger generation callback",
                ))
            }
        }
    }
    let prompt_index = match plan {
        None => {
            if prompt_index.is_some() {
                return Err(MetaserverError::new(409, "Invalid trigger prompt callback"));
            }
            None
        }
        Some(plan) => {
            let normalized = match prompt_index {
                None if plan.prompt_engine_request_ids.len() == 1 => Some(0),
                other => other,
            };
            let Some(index) = normalized else {
                return Err(MetaserverError::new(409, "Invalid trigger prompt callback"));
            };
            let Some(expected) = usize::try_from(index)
                .ok()
                .and_then(|index| plan.prompt_engine_request_ids.get(index))
            else {
                return Err(MetaserverError::new(409, "Invalid trigger prompt callback"));
            };
            if engine_request_id != *expected {
                return Err(MetaserverError::new(409, "Invalid trigger prompt callback"));
            }
            Some(index)
        }
    };

    if attempt.cancelled {
        return Err(MetaserverError::new(409, "Request already cancelled"));
    }
    if attempt.is_inactive() {
        return Err(MetaserverError::new(
            409,
            "Trigger attempt is no longer active",
        ));
    }
    if !attempt.has_decode_resource {
        return Err(MetaserverError::new(
            409,
            "Trigger decode resource is missing",
        ));
    }
    if attempt
        .prompt_prefill_completed
        .get(&prompt_index)
        .copied()
        .unwrap_or(false)
    {
        return Ok(CallbackDecision::IdempotentSuccess);
    }
    if attempt
        .prompt_prefill_dispatched
        .get(&prompt_index)
        .copied()
        .unwrap_or(false)
    {
        return Err(MetaserverError::new(
            409,
            "Prefill dispatch did not complete",
        ));
    }
    Ok(CallbackDecision::Forward { prompt_index })
}

impl TriggerAttemptView {
    fn is_inactive(&self) -> bool {
        matches!(
            self.state,
            AttemptState::Stopping | AttemptState::Stopped | AttemptState::Done
        )
    }
}

/// Python `str(value or "")`.
fn python_string_or_empty(value: Option<&OrderedValue>) -> String {
    match value {
        None => String::new(),
        Some(value) if !value.is_truthy() => String::new(),
        Some(OrderedValue::String(text)) => text.clone(),
        Some(OrderedValue::Number(number)) => number.to_string(),
        Some(OrderedValue::Bool(boolean)) => {
            if *boolean {
                "True".to_string()
            } else {
                String::new()
            }
        }
        Some(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(text: &str) -> OrderedValue {
        OrderedValue::parse_str(text).expect("json")
    }

    fn attempt() -> TriggerAttemptView {
        TriggerAttemptView {
            attempt_seq: 2,
            render_plan: Some(RenderPlanView {
                generation: 7,
                prompt_engine_request_ids: vec!["req#a2#g7#p0".to_string()],
            }),
            cancelled: false,
            state: AttemptState::Active,
            has_decode_resource: true,
            prompt_prefill_completed: BTreeMap::new(),
            prompt_prefill_dispatched: BTreeMap::new(),
        }
    }

    #[test]
    fn unknown_request_is_a_404() {
        let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
        let callback = MetaserverCallback {
            body: Some(&request),
            attempt_query: Some("2"),
            request_found: false,
            trigger_attempt: None,
        };
        let error = validate_callback(&callback).expect_err("404");
        assert_eq!(error.status, 404);
        assert_eq!(error.detail, "Request ID req not found");
    }

    #[test]
    fn stale_attempt_is_a_409() {
        let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
        let attempt = attempt();
        let callback = MetaserverCallback {
            body: Some(&request),
            attempt_query: Some("3"),
            request_found: true,
            trigger_attempt: Some(&attempt),
        };
        let error = validate_callback(&callback).expect_err("stale");
        assert_eq!(error.status, 409);
        assert_eq!(error.detail, "Stale trigger attempt callback");
    }

    #[test]
    fn completed_prefill_is_an_idempotent_success() {
        let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
        let mut attempt = attempt();
        attempt.prompt_prefill_completed.insert(Some(0), true);
        let callback = MetaserverCallback {
            body: Some(&request),
            attempt_query: Some("2"),
            request_found: true,
            trigger_attempt: Some(&attempt),
        };
        assert_eq!(
            validate_callback(&callback).expect("idempotent"),
            CallbackDecision::IdempotentSuccess
        );
    }

    #[test]
    fn in_flight_prefill_rejects_a_second_callback() {
        let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
        let mut attempt = attempt();
        attempt.prompt_prefill_dispatched.insert(Some(0), true);
        let callback = MetaserverCallback {
            body: Some(&request),
            attempt_query: Some("2"),
            request_found: true,
            trigger_attempt: Some(&attempt),
        };
        let error = validate_callback(&callback).expect_err("in flight");
        assert_eq!(error.detail, "Prefill dispatch did not complete");
    }

    #[test]
    fn single_prompt_without_suffix_is_normalized_to_zero() {
        let request = body(r#"{"request_id":"req#a2#g7"}"#);
        let attempt = attempt();
        let callback = MetaserverCallback {
            body: Some(&request),
            attempt_query: Some("2"),
            request_found: true,
            trigger_attempt: Some(&attempt),
        };
        // No `#p` suffix means the engine id does not equal the per-prompt id.
        let error = validate_callback(&callback).expect_err("prompt mismatch");
        assert_eq!(error.detail, "Invalid trigger prompt callback");
    }

    #[test]
    fn unknown_generation_is_rejected() {
        let request = body(r#"{"request_id":"req#a2#g8#p0"}"#);
        let attempt = attempt();
        let callback = MetaserverCallback {
            body: Some(&request),
            attempt_query: Some("2"),
            request_found: true,
            trigger_attempt: Some(&attempt),
        };
        let error = validate_callback(&callback).expect_err("stale generation");
        assert_eq!(error.detail, "Stale trigger generation callback");
    }
}
