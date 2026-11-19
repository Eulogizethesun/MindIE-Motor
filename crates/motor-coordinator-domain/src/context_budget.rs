// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Context-budget clamping (`scheduler/policy/kv_cache_affinity.py`
//! `adapt_context_budget`).
//!
//! Before routing, the active output-token limit is clamped so prompt +
//! completion fit the smallest configured model context. The function is pure:
//! the caller supplies the context-budget switch and the AIGW max-sequence
//! limits (config loading stays in `motor-config` / p17).
//!
//! Contract, preserved verbatim:
//! * chat requests (`messages` present) prefer `max_completion_tokens`, then
//!   `max_tokens`; completions requests only read `max_tokens`;
//! * only positive JSON integers count (bools and floats are ignored);
//! * the smallest positive `p_max_seqlen` / `d_max_seqlen` is the model limit;
//! * no limit, no prompt tokens, or no room for at least one output token is a
//!   no-op (no field is rewritten).

use serde_json::Value;

/// AIGW prefill max sequence length key.
pub const AIGW_P_MAX_SEQLEN: &str = "p_max_seqlen";
/// AIGW decode max sequence length key.
pub const AIGW_D_MAX_SEQLEN: &str = "d_max_seqlen";

/// What happened to the output-token limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextBudgetOutcome {
    /// The requested value already fits; the field is unchanged.
    Fits {
        /// Parameter that was inspected (`max_completion_tokens` / `max_tokens`).
        parameter: String,
        /// Requested output tokens.
        requested: i64,
        /// Prompt token count.
        prompt_tokens: i64,
        /// Smallest configured model context.
        max_model_len: i64,
    },
    /// The request was clamped to `max_model_len - prompt_tokens`.
    Clamped {
        /// Parameter that was rewritten.
        parameter: String,
        /// Requested output tokens.
        requested: i64,
        /// Effective (clamped) output tokens.
        effective: i64,
        /// Prompt token count.
        prompt_tokens: i64,
        /// Smallest configured model context.
        max_model_len: i64,
    },
}

fn positive_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().filter(|value| *value > 0),
        _ => None,
    }
}

/// Clamp the active output-token limit before routing.
///
/// Returns `None` for every no-op branch (disabled, no requested tokens, no
/// configured limits, empty prompt, or no room for one output token).
#[must_use]
pub fn adapt_context_budget(
    req_data: &mut Value,
    token_ids: &[i64],
    enabled: bool,
    context_limits: &[i64],
) -> Option<ContextBudgetOutcome> {
    if !enabled {
        return None;
    }
    let request = req_data.as_object_mut()?;
    let parameters: &[&str] = if request.contains_key("messages") {
        &["max_completion_tokens", "max_tokens"]
    } else {
        &["max_tokens"]
    };
    let mut requested = None;
    let mut parameter = "";
    for candidate in parameters {
        if let Some(value) = request.get(*candidate).and_then(positive_int) {
            requested = Some(value);
            parameter = candidate;
            break;
        }
    }
    let requested = requested?;

    let max_model_len = context_limits
        .iter()
        .copied()
        .filter(|limit| *limit > 0)
        .min()?;
    if token_ids.is_empty() {
        return None;
    }
    let prompt_tokens = token_ids.len() as i64;
    let available_tokens = max_model_len - prompt_tokens;
    if available_tokens < 1 {
        return None;
    }
    let effective = requested.min(available_tokens);
    if effective < requested {
        request.insert(parameter.to_string(), serde_json::json!(effective));
        Some(ContextBudgetOutcome::Clamped {
            parameter: parameter.to_string(),
            requested,
            effective,
            prompt_tokens,
            max_model_len,
        })
    } else {
        Some(ContextBudgetOutcome::Fits {
            parameter: parameter.to_string(),
            requested,
            prompt_tokens,
            max_model_len,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chat_prefers_max_completion_tokens_and_clamps() {
        let mut body = json!({"messages": [], "max_completion_tokens": 100, "max_tokens": 900});
        let outcome =
            adapt_context_budget(&mut body, &vec![1; 1000], true, &[1024]).expect("clamped");
        assert_eq!(
            outcome,
            ContextBudgetOutcome::Clamped {
                parameter: "max_completion_tokens".to_string(),
                requested: 100,
                effective: 24,
                prompt_tokens: 1000,
                max_model_len: 1024,
            }
        );
        assert_eq!(body["max_completion_tokens"], json!(24));
        assert_eq!(body["max_tokens"], json!(900));
    }

    #[test]
    fn completion_uses_max_tokens_and_fits_unchanged() {
        let mut body = json!({"max_tokens": 100});
        let outcome =
            adapt_context_budget(&mut body, &vec![1; 100], true, &[1024, 2048]).expect("fits");
        assert_eq!(
            outcome,
            ContextBudgetOutcome::Fits {
                parameter: "max_tokens".to_string(),
                requested: 100,
                prompt_tokens: 100,
                max_model_len: 1024,
            }
        );
        assert_eq!(body["max_tokens"], json!(100));
    }

    #[test]
    fn chat_falls_back_to_max_tokens_when_completion_value_is_invalid() {
        let mut body = json!({"messages": [], "max_completion_tokens": true, "max_tokens": 50});
        let outcome =
            adapt_context_budget(&mut body, &vec![1; 1000], true, &[1024]).expect("clamped");
        assert_eq!(
            outcome,
            ContextBudgetOutcome::Clamped {
                parameter: "max_tokens".to_string(),
                requested: 50,
                effective: 24,
                prompt_tokens: 1000,
                max_model_len: 1024,
            }
        );
    }

    #[test]
    fn no_op_branches() {
        let mut body = json!({"max_tokens": 10});
        assert!(adapt_context_budget(&mut body, &[1, 2], false, &[1024]).is_none());
        assert!(adapt_context_budget(&mut body, &[1, 2], true, &[]).is_none());
        assert!(adapt_context_budget(&mut body, &[], true, &[1024]).is_none());
        assert!(adapt_context_budget(&mut body, &vec![1; 1024], true, &[1024]).is_none());
        let mut no_requested = json!({"max_tokens": 0});
        assert!(adapt_context_budget(&mut no_requested, &[1], true, &[1024]).is_none());
        let mut float_requested = json!({"max_tokens": 10.5});
        assert!(adapt_context_budget(&mut float_requested, &[1], true, &[1024]).is_none());
        let mut negative_limits = json!({"max_tokens": 10});
        assert!(adapt_context_budget(&mut negative_limits, &[1], true, &[-1, 0]).is_none());
    }
}
