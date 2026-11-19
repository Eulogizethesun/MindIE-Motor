// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p17: middleware verdicts (token bucket, priority reserve, strict bypass,
//! body-size order, skip paths and rate-limit headers).

mod support;

use motor_coordinator_api::middleware::{
    MiddlewareDecision, RateLimitConfigState, RateLimitMiddleware, SimpleRateLimiter,
};

/// `{"session":{"session_id":"s-1"},"priority":{"level":5},"strict_priority":{"level":7,...}}`
const STRICT_HINT: &str = "eyJzZXNzaW9uIjp7InNlc3Npb25faWQiOiJzLTEifSwicHJpb3JpdHkiOnsibGV2ZWwiOjV9LCJzdHJpY3RfcHJpb3JpdHkiOnsibGV2ZWwiOjcsInJlYXNvbiI6ImVtZXJnZW5jeSJ9fQ";
/// `{"priority":{"level":5}}` without a strict section.
const PRIORITY_HINT: &str = "eyJwcmlvcml0eSI6eyJsZXZlbCI6NX19";

fn middleware(limiter: SimpleRateLimiter, config: RateLimitConfigState) -> RateLimitMiddleware {
    RateLimitMiddleware::new(limiter, config)
}

#[test]
fn allows_capacity_then_blocks_with_the_frozen_body() {
    let mw = middleware(
        SimpleRateLimiter::new(2, 60, 0.0, 3, 0.0),
        RateLimitConfigState::default(),
    );
    let headers = support::headers(&[]);
    for expected in [true, true] {
        match mw.handle("/v1/completions", "POST", &headers, None, 0, 0.0) {
            MiddlewareDecision::Allow { headers } => {
                assert!(expected);
                assert_eq!(
                    headers
                        .iter()
                        .map(|(name, _)| name.as_str())
                        .collect::<Vec<_>>(),
                    vec![
                        "X-RateLimit-Remaining",
                        "X-RateLimit-Limit",
                        "X-RateLimit-Window"
                    ]
                );
            }
            MiddlewareDecision::Reject(response) => panic!("unexpected rejection {response:?}"),
        }
    }
    let rejected = mw.handle("/v1/completions", "POST", &headers, None, 0, 0.0);
    let MiddlewareDecision::Reject(response) = rejected else {
        panic!("third request must be rate limited");
    };
    assert_eq!(response.status, 429);
    let body = support::body_json(&response);
    assert_eq!(body["error"], "rate_limit_exceeded");
    assert_eq!(body["details"]["limit"], 2);
    assert_eq!(body["details"]["window_size"], 60);
    assert!(response
        .headers
        .iter()
        .any(|(name, value)| name == "X-RateLimit-Limit" && value == "2"));
    assert_eq!(mw.stats().blocked_requests, 1);
}

#[test]
fn refills_after_the_window() {
    let mw = middleware(
        SimpleRateLimiter::new(1, 60, 0.0, 3, 0.0),
        RateLimitConfigState::default(),
    );
    let headers = support::headers(&[]);
    assert!(matches!(
        mw.handle("/v1/completions", "POST", &headers, None, 0, 0.0),
        MiddlewareDecision::Allow { .. }
    ));
    assert!(matches!(
        mw.handle("/v1/completions", "POST", &headers, None, 0, 1.0),
        MiddlewareDecision::Reject(_)
    ));
    assert!(matches!(
        mw.handle("/v1/completions", "POST", &headers, None, 0, 60.0),
        MiddlewareDecision::Allow { .. }
    ));
}

#[test]
fn reserve_blocks_normal_but_admits_priority() {
    // max=10, reserve ratio 0.5 -> reserve = 5 tokens.
    let mut limiter = SimpleRateLimiter::new(10, 60, 0.5, 3, 0.0);
    assert_eq!(limiter.reserve(), 5);
    let mut normal = motor_coordinator_api::middleware::RequestData {
        endpoint: "/v1/completions".to_string(),
        method: "POST".to_string(),
        ..Default::default()
    };
    for _ in 0..5 {
        assert!(limiter.is_allowed(&normal, 0.0).allowed);
    }
    // Available is 5; a normal request must keep the reserve intact.
    assert!(!limiter.is_allowed(&normal, 0.0).allowed);
    normal.priority = Some(5);
    assert!(
        limiter.is_allowed(&normal, 0.0).allowed,
        "high priority may dip into the reserve"
    );
}

#[test]
fn strict_bypass_requires_a_trusted_token() {
    let config = RateLimitConfigState {
        strict_priority_enabled: true,
        strict_priority_tokens: vec!["secret".to_string()],
        ..RateLimitConfigState::default()
    };
    // One-token bucket, already consumed.
    let mw = middleware(SimpleRateLimiter::new(1, 60, 0.0, 3, 0.0), config);
    let untrusted = support::headers(&[("x-agent-hint", STRICT_HINT)]);
    assert!(matches!(
        mw.handle("/v1/completions", "POST", &untrusted, None, 0, 0.0),
        MiddlewareDecision::Allow { .. }
    ));
    assert!(matches!(
        mw.handle("/v1/completions", "POST", &untrusted, None, 0, 0.0),
        MiddlewareDecision::Reject(_)
    ));
    let trusted = support::headers(&[
        ("x-agent-hint", STRICT_HINT),
        ("x-strict-priority-token", "secret"),
    ]);
    assert!(
        matches!(
            mw.handle("/v1/completions", "POST", &trusted, None, 0, 0.0),
            MiddlewareDecision::Allow { .. }
        ),
        "a trusted strict-priority request bypasses the exhausted bucket"
    );
    assert_eq!(mw.stats().blocked_requests, 1);
}

#[test]
fn body_size_is_checked_before_the_limiter() {
    let config = RateLimitConfigState {
        max_request_body_size: 1.0,
        ..RateLimitConfigState::default()
    };
    let mw = middleware(SimpleRateLimiter::new(1, 60, 0.0, 3, 0.0), config);
    let headers = support::headers(&[("content-length", "2097152")]);
    let decision = mw.handle("/v1/completions", "POST", &headers, Some(2_097_152), 0, 0.0);
    let MiddlewareDecision::Reject(response) = decision else {
        panic!("oversize body must be rejected");
    };
    assert_eq!(response.status, 413);
    assert_eq!(
        support::body_json(&response)["error"],
        "request_body_too_large"
    );
    // The rejected body did not consume the token: the next request passes.
    assert!(matches!(
        mw.handle(
            "/v1/completions",
            "POST",
            &support::headers(&[]),
            None,
            0,
            0.0
        ),
        MiddlewareDecision::Allow { .. }
    ));
    let stats = mw.stats();
    assert_eq!(stats.body_size_rejected_requests, 1);
    assert_eq!(stats.blocked_requests, 0);
}

#[test]
fn skip_paths_and_disabled_config_pass() {
    let mw = middleware(
        SimpleRateLimiter::new(1, 60, 0.0, 3, 0.0),
        RateLimitConfigState::default(),
    );
    let headers = support::headers(&[]);
    assert!(matches!(
        mw.handle("/liveness", "GET", &headers, None, 0, 0.0),
        MiddlewareDecision::Allow { headers } if headers.is_empty()
    ));
    assert!(matches!(
        mw.handle("/v1/completions", "POST", &headers, None, 0, 0.0),
        MiddlewareDecision::Allow { .. }
    ));
    assert!(matches!(
        mw.handle("/metrics", "GET", &headers, None, 0, 0.0),
        MiddlewareDecision::Allow { .. }
    ));

    let disabled = middleware(
        SimpleRateLimiter::new(1, 60, 0.0, 3, 0.0),
        RateLimitConfigState {
            enabled: false,
            ..RateLimitConfigState::default()
        },
    );
    for _ in 0..5 {
        assert!(matches!(
            disabled.handle("/v1/completions", "POST", &headers, None, 0, 0.0),
            MiddlewareDecision::Allow { .. }
        ));
    }
}

#[test]
fn priority_is_parsed_from_the_hint_header() {
    // Sanity: the fixture folds two hint shapes; only the strict one carries a
    // strict level once the token is trusted.
    let headers = support::headers(&[
        ("x-agent-hint", PRIORITY_HINT),
        ("x-strict-priority-token", "secret"),
    ]);
    let data = motor_coordinator_api::middleware::extract_request_data(
        "/v1/completions",
        "POST",
        &headers,
        true,
        &["secret".to_string()],
    );
    assert_eq!(data.priority, Some(5));
    assert_eq!(data.strict_priority, None, "the hint has no strict section");
}
