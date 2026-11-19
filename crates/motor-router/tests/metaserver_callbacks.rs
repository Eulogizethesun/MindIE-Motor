// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p15 batch 2: Trigger metaserver callbacks.
//!
//! 404 for an unknown request/attempt, 409 for a stale attempt/generation or an
//! in-flight prefill, and `{}` for a duplicate callback after prefill
//! completion. Mirrors `dispatch.handle_metaserver_request` plus
//! `UnifiedPDRouter.handle_metaserver_request`.

use std::collections::BTreeMap;

use motor_router::dispatch_session::AttemptState;
use motor_router::json::OrderedValue;
use motor_router::metaserver::{
    validate_callback, CallbackDecision, MetaserverCallback, MetaserverError, RenderPlanView,
    TriggerAttemptView,
};

fn body(text: &str) -> OrderedValue {
    OrderedValue::parse_str(text).expect("json")
}

fn attempt() -> TriggerAttemptView {
    TriggerAttemptView {
        attempt_seq: 2,
        render_plan: Some(RenderPlanView {
            generation: 7,
            prompt_engine_request_ids: vec!["req#a2#g7#p0".to_string(), "req#a2#g7#p1".to_string()],
        }),
        cancelled: false,
        state: AttemptState::Active,
        has_decode_resource: true,
        prompt_prefill_completed: BTreeMap::new(),
        prompt_prefill_dispatched: BTreeMap::new(),
    }
}

fn error(status: u16, detail: &str) -> MetaserverError {
    MetaserverError {
        status,
        detail: detail.to_string(),
    }
}

#[test]
fn unknown_request_is_404() {
    let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: false,
        trigger_attempt: None,
    };
    assert_eq!(
        validate_callback(&callback).expect_err("404"),
        error(404, "Request ID req not found")
    );
}

#[test]
fn missing_trigger_attempt_is_404() {
    let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: None,
    };
    assert_eq!(
        validate_callback(&callback).expect_err("404"),
        error(404, "Trigger attempt not found")
    );
}

#[test]
fn stale_attempt_is_409() {
    let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
    let attempt = attempt();
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("1"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect_err("stale"),
        error(409, "Stale trigger attempt callback")
    );
}

#[test]
fn stale_generation_is_409() {
    let request = body(r#"{"request_id":"req#a2#g8#p0"}"#);
    let attempt = attempt();
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect_err("stale generation"),
        error(409, "Stale trigger generation callback")
    );
}

#[test]
fn prompt_index_out_of_range_is_409() {
    let request = body(r#"{"request_id":"req#a2#g7#p2"}"#);
    let attempt = attempt();
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect_err("bad prompt"),
        error(409, "Invalid trigger prompt callback")
    );
}

#[test]
fn completed_prefill_is_an_idempotent_retry_success() {
    let request = body(r#"{"request_id":"req#a2#g7#p1"}"#);
    let mut attempt = attempt();
    attempt.prompt_prefill_completed.insert(Some(1), true);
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
fn in_flight_prefill_is_409() {
    let request = body(r#"{"request_id":"req#a2#g7#p1"}"#);
    let mut attempt = attempt();
    attempt.prompt_prefill_dispatched.insert(Some(1), true);
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect_err("in flight"),
        error(409, "Prefill dispatch did not complete")
    );
}

#[test]
fn cancelled_request_is_409() {
    let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
    let mut attempt = attempt();
    attempt.cancelled = true;
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect_err("cancelled"),
        error(409, "Request already cancelled")
    );
}

#[test]
fn inactive_attempt_is_409() {
    let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
    let mut attempt = attempt();
    attempt.state = AttemptState::Stopping;
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect_err("inactive"),
        error(409, "Trigger attempt is no longer active")
    );
}

#[test]
fn missing_decode_resource_is_409() {
    let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
    let mut attempt = attempt();
    attempt.has_decode_resource = false;
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect_err("no decode"),
        error(409, "Trigger decode resource is missing")
    );
}

#[test]
fn forward_decision_carries_the_prompt_index() {
    let request = body(r#"{"request_id":"req#a2#g7#p1"}"#);
    let attempt = attempt();
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect("forward"),
        CallbackDecision::Forward {
            prompt_index: Some(1)
        }
    );
}

#[test]
fn request_id_prefixes_are_trimmed() {
    let request = body(r#"{"request_id":"cmpl-req#a2#g7#p0-1"}"#);
    let attempt = attempt();
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: Some("2"),
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect("trimmed"),
        CallbackDecision::Forward {
            prompt_index: Some(0)
        }
    );
}

#[test]
fn missing_attempt_query_is_400() {
    let request = body(r#"{"request_id":"req#a2#g7#p0"}"#);
    let attempt = attempt();
    let callback = MetaserverCallback {
        body: Some(&request),
        attempt_query: None,
        request_found: true,
        trigger_attempt: Some(&attempt),
    };
    assert_eq!(
        validate_callback(&callback).expect_err("missing query"),
        error(400, "Missing attempt query parameter")
    );
}
