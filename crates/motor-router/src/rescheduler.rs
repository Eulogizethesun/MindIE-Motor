// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Rescheduling / token replay (PLAN §p15 batch 2).
//!
//! Ports the decision half of `motor/coordinator/router/rescheduler/rescheduler.py`:
//! replay-progress tracking, the Chat→Completions eligibility gate, and the
//! shared [`RetryRequestPlan`] each leg applies. Chunk rewriting itself is
//! already covered by the p14 stream adapters.

use crate::json::OrderedValue;
use crate::strategies::base::field;

/// Chat-only fields dropped when a retry switches to an OpenAI Completions body.
pub const CHAT_ONLY_KEYS_RECOMPUTE: &[&str] = &[
    "messages",
    "tools",
    "tool_choice",
    "functions",
    "function_call",
    "modalities",
    "parallel_tool_calls",
    "response_format",
    "reasoning_effort",
    "include_reasoning",
    "audio",
    "metadata",
];

/// Replay prompt shared by all legs of one retry attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryRequestPlan {
    /// Prompt token ids plus already generated output token ids.
    pub prompt_token_ids: Vec<i64>,
    /// API to target (`v1/completions` for Chat ingress).
    pub api: String,
    /// Whether chat-only body fields must be removed.
    pub remove_chat_fields: bool,
    /// Cumulative completion tokens already produced (for `max_tokens`).
    pub cached_output_tokens: usize,
}

/// The reference raises `HTTPException(502, detail)` for replay refusals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RescheduleError {
    /// `HTTPException.detail`.
    pub detail: String,
}

impl RescheduleError {
    /// Status used by every reschedule refusal.
    pub const STATUS: u16 = 502;

    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for RescheduleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for RescheduleError {}

/// What one observed decode chunk did to replay state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkObservation {
    /// A choice carried a non-null `finish_reason`.
    pub finish_reason: bool,
    /// Visible output arrived without a `token_ids` field.
    pub visible_output_without_token_ids: bool,
}

/// Mutable rescheduler state (`Rescheduler`).
#[derive(Debug, Clone)]
pub struct Rescheduler {
    /// `exception_config.reschedule_enabled`.
    pub enable: bool,
    /// Whether the current attempt replays a partial stream.
    pub is_rescheduling: bool,
    /// Completed transport retries.
    pub retry_count: u32,
    /// Every visible chunk so far carried token ids (safe to continue).
    pub replay_progress_complete: bool,
    /// A finish reason was observed.
    pub stream_finished: bool,
}

impl Rescheduler {
    /// Fresh state for one request.
    #[must_use]
    pub fn new(enable: bool) -> Self {
        Self {
            enable,
            is_rescheduling: false,
            retry_count: 0,
            replay_progress_complete: true,
            stream_finished: false,
        }
    }

    /// Record one parsed decode chunk.
    pub fn observe_chunk(&mut self, chunk_json: &OrderedValue) -> ChunkObservation {
        let visible_output_without_token_ids = has_visible_output_without_token_ids(chunk_json);
        if self.enable && visible_output_without_token_ids {
            self.replay_progress_complete = false;
        }
        let finish_reason = has_finish_reason(chunk_json);
        if finish_reason {
            self.stream_finished = true;
        }
        ChunkObservation {
            finish_reason,
            visible_output_without_token_ids,
        }
    }

    /// `Rescheduler.can_resume_after_visible_output`.
    #[must_use]
    pub fn can_resume_after_visible_output(
        &self,
        req_data: &OrderedValue,
        prompt_token_ids: &[i64],
        cached_token_ids: &[i64],
    ) -> bool {
        if !self.enable
            || !self.replay_progress_complete
            || self.stream_finished
            || prompt_token_ids.is_empty()
            || cached_token_ids.is_empty()
        {
            return false;
        }
        let Some(n) = (match req_data.get("n") {
            None => Some(1),
            Some(value) => python_int(value),
        }) else {
            return false;
        };
        if n != 1 {
            return false;
        }
        if req_data.contains_key(field::MESSAGES) {
            return self.completions_retry_eligible_for_chat_request(req_data);
        }
        true
    }

    /// `Rescheduler.build_retry_plan`.
    ///
    /// # Errors
    ///
    /// Returns the reference 502 details for a non-integer / non-1 `n` and for
    /// Chat requests that cannot be replayed as token-id Completions.
    pub fn build_retry_plan(
        &self,
        req_data: &OrderedValue,
        prompt_token_ids: &[i64],
        cached_token_ids: &[i64],
        request_api: &str,
        _req_id: &str,
    ) -> Result<Option<RetryRequestPlan>, RescheduleError> {
        if prompt_token_ids.is_empty() || cached_token_ids.is_empty() {
            return Ok(None);
        }
        let n = match req_data.get("n") {
            None => 1,
            Some(value) => python_int(value).ok_or_else(|| {
                RescheduleError::new("Rescheduling aborted: invalid n parameter.")
            })?,
        };
        if n != 1 {
            return Err(RescheduleError::new(
                "Rescheduling does not support parallel sampling (n>1).",
            ));
        }
        let mut all_ids = prompt_token_ids.to_vec();
        all_ids.extend_from_slice(cached_token_ids);
        let is_chat = req_data.contains_key(field::MESSAGES);
        let reschedule_api = if is_chat {
            if !self.completions_retry_eligible_for_chat_request(req_data) {
                return Err(RescheduleError::new(
                    "Rescheduling is not supported for this Chat request (tools, logprobs, \
top_logprobs, non-text multimodal content, structured response_format, or n>1). vLLM \
does not accept token-id arrays in Chat messages.",
                ));
            }
            "v1/completions".to_string()
        } else {
            request_api.to_string()
        };
        Ok(Some(RetryRequestPlan {
            prompt_token_ids: all_ids,
            api: reschedule_api,
            remove_chat_fields: is_chat,
            cached_output_tokens: cached_token_ids.len(),
        }))
    }

    /// `Rescheduler.apply_retry_plan`: mutate one leg's body and return its API.
    #[must_use]
    pub fn apply_retry_plan(
        request: &OrderedValue,
        plan: &RetryRequestPlan,
        prefill: bool,
    ) -> (OrderedValue, String) {
        let mut body = request.clone();
        if plan.remove_chat_fields {
            for key in CHAT_ONLY_KEYS_RECOMPUTE {
                body.remove(key);
            }
            if let Some(max_completion_tokens) = body.remove(field::MAX_COMPLETION_TOKENS) {
                // Preserve `max_completion_tokens` precedence through the
                // field the Completion protocol actually consumes.
                body.insert(field::MAX_TOKENS, max_completion_tokens);
            }
        }
        body.insert(
            field::PROMPT,
            OrderedValue::Array(
                plan.prompt_token_ids
                    .iter()
                    .map(|id| OrderedValue::Number(serde_json::Number::from(*id)))
                    .collect(),
            ),
        );
        if !prefill {
            if let Some(value) = body.get(field::MAX_TOKENS).cloned() {
                if let Some(max_tokens) = python_int(&value) {
                    let reduced = std::cmp::max(1, max_tokens - plan.cached_output_tokens as i64);
                    body.insert(
                        field::MAX_TOKENS,
                        OrderedValue::Number(serde_json::Number::from(reduced)),
                    );
                }
            }
        }
        (body, plan.api.clone())
    }

    /// `Rescheduler.completions_retry_eligible_for_chat_request`.
    #[must_use]
    pub fn completions_retry_eligible_for_chat_request(&self, req_data: &OrderedValue) -> bool {
        if let Some(response_format) = req_data.get("response_format") {
            if !response_format.is_null() {
                if let Some(entries) = response_format.as_object() {
                    let rtype = entries
                        .iter()
                        .find(|(key, _)| key == "type")
                        .map(|(_, value)| value);
                    if let Some(rtype) = rtype {
                        if !rtype.is_null() && rtype.as_str() != Some("text") {
                            return false;
                        }
                    }
                } else {
                    return false;
                }
            }
        }
        for key in ["tools", "logprobs", "top_logprobs"] {
            if req_data.get(key).is_some_and(OrderedValue::is_truthy) {
                return false;
            }
        }
        let Some(messages) = req_data.get(field::MESSAGES) else {
            return true;
        };
        let Some(messages) = messages.as_array() else {
            return true;
        };
        for message in messages {
            let Some(content) = message.get("content") else {
                continue;
            };
            let Some(parts) = content.as_array() else {
                continue;
            };
            for part in parts {
                let Some(part_type) = part.get("type") else {
                    continue;
                };
                if part_type.is_truthy() && part_type.as_str() != Some("text") {
                    return false;
                }
            }
        }
        true
    }
}

/// `_has_visible_output_without_token_ids`.
#[must_use]
pub fn has_visible_output_without_token_ids(chunk_json: &OrderedValue) -> bool {
    let Some(choices) = chunk_json.get(field::CHOICES) else {
        return false;
    };
    let Some(choices) = choices.as_array() else {
        return false;
    };
    for choice in choices {
        if choice.as_object().is_none() {
            continue;
        }
        if let Some(token_ids) = choice.get(field::TOKEN_IDS) {
            if token_ids.as_array().is_some_and(|ids| !ids.is_empty()) {
                continue;
            }
        }
        if choice.get(field::TEXT).is_some_and(OrderedValue::is_truthy) {
            return true;
        }
        for field_name in [field::DELTA, field::MESSAGE] {
            let Some(payload) = choice.get(field_name) else {
                continue;
            };
            let Some(entries) = payload.as_object() else {
                continue;
            };
            if entries
                .iter()
                .any(|(key, value)| key != "role" && value.is_truthy())
            {
                return true;
            }
        }
    }
    false
}

/// `_has_finish_reason`.
#[must_use]
pub fn has_finish_reason(chunk_json: &OrderedValue) -> bool {
    chunk_json
        .get(field::CHOICES)
        .and_then(OrderedValue::as_array)
        .is_some_and(|choices| {
            choices.iter().any(|choice| {
                choice
                    .get(field::FINISH_REASON)
                    .is_some_and(|value| !value.is_null())
            })
        })
}

/// Python `int()` over a JSON value: booleans are ints, floats truncate,
/// integral strings parse, everything else is an error.
#[must_use]
pub fn python_int(value: &OrderedValue) -> Option<i64> {
    match value {
        OrderedValue::Bool(boolean) => Some(i64::from(*boolean)),
        OrderedValue::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value.trunc() as i64)),
        OrderedValue::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> OrderedValue {
        OrderedValue::parse_str(text).expect("json")
    }

    #[test]
    fn chat_retry_becomes_a_completions_prompt() {
        let rescheduler = Rescheduler::new(true);
        let body = json(r#"{"messages":[{"role":"user","content":"hi"}],"max_tokens":10}"#);
        let plan = rescheduler
            .build_retry_plan(&body, &[1, 2], &[3], "v1/chat/completions", "req")
            .expect("plan")
            .expect("some");
        assert_eq!(plan.api, "v1/completions");
        assert!(plan.remove_chat_fields);
        assert_eq!(plan.prompt_token_ids, vec![1, 2, 3]);
        let (replayed, api) = Rescheduler::apply_retry_plan(&body, &plan, false);
        assert_eq!(api, "v1/completions");
        assert!(replayed.get("messages").is_none());
        assert_eq!(
            replayed
                .get("prompt")
                .and_then(OrderedValue::as_array)
                .map(<[OrderedValue]>::len),
            Some(3)
        );
        assert_eq!(
            replayed.get("max_tokens").and_then(OrderedValue::as_i64),
            Some(9)
        );
    }

    #[test]
    fn tools_make_a_chat_request_ineligible() {
        let rescheduler = Rescheduler::new(true);
        let body = json(r#"{"messages":[],"tools":[{"type":"function"}]}"#);
        let error = rescheduler
            .build_retry_plan(&body, &[1], &[2], "v1/chat/completions", "req")
            .expect_err("tools");
        assert_eq!(RescheduleError::STATUS, 502);
        assert!(error
            .detail
            .starts_with("Rescheduling is not supported for this Chat request"));
    }

    #[test]
    fn parallel_sampling_is_refused() {
        let rescheduler = Rescheduler::new(true);
        let body = json(r#"{"n":2}"#);
        let error = rescheduler
            .build_retry_plan(&body, &[1], &[2], "v1/completions", "req")
            .expect_err("n>1");
        assert_eq!(
            error.detail,
            "Rescheduling does not support parallel sampling (n>1)."
        );
    }

    #[test]
    fn visible_output_without_token_ids_blocks_resume() {
        let mut rescheduler = Rescheduler::new(true);
        let chunk = json(r#"{"choices":[{"text":"hello"}]}"#);
        let observation = rescheduler.observe_chunk(&chunk);
        assert!(observation.visible_output_without_token_ids);
        assert!(!rescheduler.can_resume_after_visible_output(&json("{}"), &[1], &[2]));
    }
}
