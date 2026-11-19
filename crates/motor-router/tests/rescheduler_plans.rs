// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p15 batch 2: token-replay plans and resume eligibility.
//!
//! Mirrors `motor/coordinator/router/rescheduler/rescheduler.py`: Chat ingress
//! is replayed as a `v1/completions` token-id prompt, `max_tokens` shrinks by
//! the already-generated tokens, and requests with tools / logprobs /
//! multimodal parts are refused with HTTP 502.

use motor_router::json::OrderedValue;
use motor_router::rescheduler::{
    has_finish_reason, has_visible_output_without_token_ids, python_int, RescheduleError,
    Rescheduler, RetryRequestPlan,
};

fn json(text: &str) -> OrderedValue {
    OrderedValue::parse_str(text).expect("json")
}

fn plan(api: &str, remove_chat_fields: bool, ids: Vec<i64>, cached: usize) -> RetryRequestPlan {
    RetryRequestPlan {
        prompt_token_ids: ids,
        api: api.to_string(),
        remove_chat_fields,
        cached_output_tokens: cached,
    }
}

#[test]
fn prompt_plus_cached_tokens_form_the_replay_prompt() {
    let rescheduler = Rescheduler::new(true);
    let body = json(r#"{"prompt":"hello","max_tokens":8}"#);
    let plan = rescheduler
        .build_retry_plan(&body, &[10, 11], &[12, 13], "v1/completions", "req")
        .expect("plan")
        .expect("some");
    assert_eq!(plan.prompt_token_ids, vec![10, 11, 12, 13]);
    assert_eq!(plan.cached_output_tokens, 2);
    assert_eq!(plan.api, "v1/completions");
    assert!(!plan.remove_chat_fields);
    let (replayed, api) = Rescheduler::apply_retry_plan(&body, &plan, false);
    assert_eq!(api, "v1/completions");
    assert_eq!(
        replayed
            .get("prompt")
            .and_then(OrderedValue::as_array)
            .map(<[OrderedValue]>::len),
        Some(4)
    );
    assert_eq!(
        replayed.get("max_tokens").and_then(OrderedValue::as_i64),
        Some(6)
    );
}

#[test]
fn prefill_leg_keeps_the_original_max_tokens() {
    let body = json(r#"{"prompt":[1],"max_tokens":8}"#);
    let plan = plan("v1/completions", false, vec![1, 2, 3], 2);
    let (replayed, _) = Rescheduler::apply_retry_plan(&body, &plan, true);
    assert_eq!(
        replayed.get("max_tokens").and_then(OrderedValue::as_i64),
        Some(8)
    );
}

#[test]
fn max_tokens_never_drops_below_one() {
    let body = json(r#"{"prompt":[1],"max_tokens":2}"#);
    let plan = plan("v1/completions", false, vec![1, 2, 3, 4], 3);
    let (replayed, _) = Rescheduler::apply_retry_plan(&body, &plan, false);
    assert_eq!(
        replayed.get("max_tokens").and_then(OrderedValue::as_i64),
        Some(1)
    );
}

#[test]
fn chat_replay_drops_chat_fields_and_keeps_completion_token_precedence() {
    let body = json(
        r#"{"messages":[{"role":"user","content":"hi"}],"tools":[],"max_completion_tokens":12,"stream_options":{"include_usage":true}}"#,
    );
    let plan = plan("v1/completions", true, vec![1, 2], 1);
    let (replayed, api) = Rescheduler::apply_retry_plan(&body, &plan, false);
    assert_eq!(api, "v1/completions");
    assert!(replayed.get("messages").is_none());
    assert!(replayed.get("tools").is_none());
    assert!(replayed.get("max_completion_tokens").is_none());
    // `stream_options` is not part of `_CHAT_ONLY_KEYS_RECOMPUTE`.
    assert!(replayed.get("stream_options").is_some());
    assert_eq!(
        replayed.get("max_tokens").and_then(OrderedValue::as_i64),
        Some(11)
    );
}

#[test]
fn structured_response_format_is_ineligible() {
    let rescheduler = Rescheduler::new(true);
    let body = json(r#"{"messages":[],"response_format":{"type":"json_object"}}"#);
    assert!(!rescheduler.completions_retry_eligible_for_chat_request(&body));
    let text = json(r#"{"messages":[],"response_format":{"type":"text"}}"#);
    assert!(rescheduler.completions_retry_eligible_for_chat_request(&text));
    let absent = json(r#"{"messages":[]}"#);
    assert!(rescheduler.completions_retry_eligible_for_chat_request(&absent));
}

#[test]
fn multimodal_chat_content_is_ineligible() {
    let rescheduler = Rescheduler::new(true);
    let body = json(
        r#"{"messages":[{"role":"user","content":[{"type":"text","text":"x"},{"type":"image_url","image_url":{"url":"u"}}]}]}"#,
    );
    assert!(!rescheduler.completions_retry_eligible_for_chat_request(&body));
}

#[test]
fn invalid_n_is_a_502() {
    let rescheduler = Rescheduler::new(true);
    let body = json(r#"{"n":"many"}"#);
    let error = rescheduler
        .build_retry_plan(&body, &[1], &[2], "v1/completions", "req")
        .expect_err("invalid n");
    assert_eq!(
        error,
        RescheduleError {
            detail: "Rescheduling aborted: invalid n parameter.".to_string(),
        }
    );
}

#[test]
fn missing_token_ids_produce_no_plan() {
    let rescheduler = Rescheduler::new(true);
    let body = json(r#"{"prompt":"x"}"#);
    assert!(rescheduler
        .build_retry_plan(&body, &[], &[2], "v1/completions", "req")
        .expect("none")
        .is_none());
    assert!(rescheduler
        .build_retry_plan(&body, &[1], &[], "v1/completions", "req")
        .expect("none")
        .is_none());
}

#[test]
fn resume_requires_complete_replay_progress() {
    let mut rescheduler = Rescheduler::new(true);
    assert!(rescheduler.can_resume_after_visible_output(&json("{}"), &[1], &[2]));
    let chunk = json(r#"{"choices":[{"delta":{"content":"hi"}}]}"#);
    rescheduler.observe_chunk(&chunk);
    assert!(!rescheduler.can_resume_after_visible_output(&json("{}"), &[1], &[2]));
}

#[test]
fn token_ids_keep_replay_progress_complete() {
    let mut rescheduler = Rescheduler::new(true);
    let chunk = json(r#"{"choices":[{"delta":{"content":"hi"},"token_ids":[5]}]}"#);
    assert!(!has_visible_output_without_token_ids(&chunk));
    rescheduler.observe_chunk(&chunk);
    assert!(rescheduler.can_resume_after_visible_output(&json("{}"), &[1], &[2]));
}

#[test]
fn finish_reason_finishes_the_stream() {
    let mut rescheduler = Rescheduler::new(true);
    let chunk = json(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#);
    assert!(has_finish_reason(&chunk));
    rescheduler.observe_chunk(&chunk);
    assert!(rescheduler.stream_finished);
    assert!(!rescheduler.can_resume_after_visible_output(&json("{}"), &[1], &[2]));
}

#[test]
fn python_int_matches_the_reference_conversions() {
    assert_eq!(python_int(&json("true")), Some(1));
    assert_eq!(python_int(&json("2.9")), Some(2));
    assert_eq!(python_int(&json(" 3 ")), Some(3));
    assert_eq!(python_int(&json("3.5")), Some(3));
    assert_eq!(python_int(&json("null")), None);
}
