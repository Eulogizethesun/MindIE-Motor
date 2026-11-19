// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Rate-limit and body-size middleware (`middleware/rate_limiter.py`,
//! `middleware/fastapi_middleware.py`).
//!
//! The observable contract:
//!
//! * one global token bucket per inference app; `capacity = max_requests`,
//!   refill `max_requests / window_size` tokens per second;
//! * `priority_reserve_ratio` reserves a slice of the bucket for high-priority
//!   hints (`priority.level >= priority_admission_level`) — normal requests stop
//!   at the reserve floor, high-priority requests may dip into it;
//! * a trusted `X-Strict-Priority-Token` bypasses the bucket entirely (the
//!   strict request is not counted, so it cannot deplete normal capacity);
//! * the body-size check runs *before* the limiter, so a rejected body does not
//!   consume a token; `Content-Length` is trusted when present, otherwise the
//!   actual byte count is checked;
//! * skip paths are prefix matches against the frozen default list
//!   (`motor-config::default_rate_limit_skip_paths`, p3);
//! * when the limiter itself errors the request is allowed (fail-open).

use std::collections::BTreeMap;
use std::sync::Mutex;

use motor_coordinator_domain::agent_hint_wire::{
    extract_priority_from_hint_headers, extract_strict_priority_from_hint_headers,
    strict_priority_trusted,
};

use crate::http::Response;

/// Request data handed to the limiter (mirrors the middleware dict).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestData {
    pub endpoint: String,
    pub method: String,
    /// `X-Agent-Hint.priority.level`, when present.
    pub priority: Option<i64>,
    /// Trusted hard-priority level (`X-Agent-Hint.strict_priority.level`).
    pub strict_priority: Option<i64>,
}

/// Limiter verdict plus the `limit_info` projection used for headers.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitInfo {
    pub allowed: bool,
    pub available: i64,
    pub limit: i64,
    pub window_size: i64,
    pub scope: &'static str,
    pub priority: Option<i64>,
    pub reserve: i64,
    pub strict: bool,
    pub timestamp: f64,
}

/// Limiter verdict.
#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitOutcome {
    pub allowed: bool,
    pub info: LimitInfo,
}

/// Token bucket with injectable time (seconds).
#[derive(Debug, Clone)]
pub struct TokenBucket {
    capacity: f64,
    refill_rate: f64,
    tokens: f64,
    last_refill: f64,
}

impl TokenBucket {
    /// New full bucket.
    #[must_use]
    pub fn new(capacity: i64, refill_rate: f64, now: f64) -> Self {
        let capacity = capacity as f64;
        Self {
            capacity,
            refill_rate,
            tokens: capacity,
            last_refill: now,
        }
    }

    fn refill(&mut self, now: f64) {
        let elapsed = now - self.last_refill;
        self.tokens = self.capacity.min(self.tokens + elapsed * self.refill_rate);
        self.last_refill = now;
    }

    /// Consume `tokens` keeping at least `floor` available.
    pub fn try_consume(&mut self, now: f64, tokens: f64, floor: i64) -> bool {
        self.refill(now);
        if self.tokens - tokens >= floor as f64 {
            self.tokens -= tokens;
            true
        } else {
            false
        }
    }

    /// `int(min(capacity, tokens + elapsed*rate))` — CPython truncation.
    #[must_use]
    pub fn available(&mut self, now: f64) -> i64 {
        self.refill(now);
        self.tokens as i64
    }

    /// Hot-reload (capacity/refill changes add or truncate the delta).
    pub fn update_params(&mut self, capacity: i64, refill_rate: f64, now: f64) {
        if capacity < 0 || refill_rate < 0.0 || !refill_rate.is_finite() {
            return;
        }
        let old_capacity = self.capacity;
        let elapsed = now - self.last_refill;
        if elapsed > 0.0 {
            self.tokens = self.capacity.min(self.tokens + elapsed * self.refill_rate);
        }
        self.last_refill = now;
        self.capacity = capacity as f64;
        self.refill_rate = refill_rate;
        if self.tokens > self.capacity {
            self.tokens = self.capacity;
        } else if self.capacity > old_capacity {
            self.tokens = self
                .capacity
                .min(self.tokens + (self.capacity - old_capacity));
        }
    }
}

/// Global token-bucket limiter.
#[derive(Debug)]
pub struct SimpleRateLimiter {
    max_requests: i64,
    window_size: i64,
    priority_reserve_ratio: f64,
    priority_admission_level: i64,
    reserve: i64,
    bucket: TokenBucket,
}

impl SimpleRateLimiter {
    /// Build a limiter; `now` seeds the bucket clock.
    #[must_use]
    pub fn new(
        max_requests: i64,
        window_size: i64,
        priority_reserve_ratio: f64,
        priority_admission_level: i64,
        now: f64,
    ) -> Self {
        let refill_rate = if window_size > 0 {
            max_requests as f64 / window_size as f64
        } else {
            0.0
        };
        let reserve = Self::compute_reserve(max_requests, priority_reserve_ratio);
        Self {
            max_requests,
            window_size,
            priority_reserve_ratio,
            priority_admission_level,
            reserve,
            bucket: TokenBucket::new(max_requests, refill_rate, now),
        }
    }

    fn compute_reserve(max_requests: i64, ratio: f64) -> i64 {
        if max_requests <= 0 {
            return 0;
        }
        let scaled = (max_requests as f64 * ratio) as i64;
        scaled.min(max_requests - 1)
    }

    /// Default limiter (`max_requests=100`, `window_size=60`, no reserve).
    #[must_use]
    pub fn with_defaults(now: f64) -> Self {
        Self::new(100, 60, 0.0, 3, now)
    }

    /// Reserve token count.
    #[must_use]
    pub const fn reserve(&self) -> i64 {
        self.reserve
    }

    /// `max_requests` as configured.
    #[must_use]
    pub const fn max_requests(&self) -> i64 {
        self.max_requests
    }

    /// `window_size` as configured.
    #[must_use]
    pub const fn window_size(&self) -> i64 {
        self.window_size
    }

    /// Whether the reserve ratio was configured.
    #[must_use]
    pub const fn priority_reserve_ratio(&self) -> f64 {
        self.priority_reserve_ratio
    }

    /// Verdict for one request.
    pub fn is_allowed(&mut self, data: &RequestData, now: f64) -> RateLimitOutcome {
        if data.strict_priority.is_some() {
            let available = self.bucket.available(now);
            return RateLimitOutcome {
                allowed: true,
                info: LimitInfo {
                    allowed: true,
                    available,
                    limit: self.max_requests,
                    window_size: self.window_size,
                    scope: "global",
                    priority: data.priority,
                    reserve: self.reserve,
                    strict: true,
                    timestamp: now,
                },
            };
        }

        let priority = data.priority;
        let high_priority = priority.is_some_and(|level| level >= self.priority_admission_level);
        let floor = if high_priority { 0 } else { self.reserve };
        let allowed = self.bucket.try_consume(now, 1.0, floor);
        let available = self.bucket.available(now);
        RateLimitOutcome {
            allowed,
            info: LimitInfo {
                allowed,
                available,
                limit: self.max_requests,
                window_size: self.window_size,
                scope: "global",
                priority,
                reserve: self.reserve,
                strict: false,
                timestamp: now,
            },
        }
    }

    /// Hot-reload `max_requests` / `window_size` / `priority_reserve_ratio`.
    pub fn update_config(
        &mut self,
        max_requests: Option<i64>,
        window_size: Option<i64>,
        priority_reserve_ratio: Option<f64>,
        now: f64,
    ) -> bool {
        if let Some(value) = max_requests {
            if value < 0 {
                return false;
            }
        }
        if let Some(value) = window_size {
            if value <= 0 {
                return false;
            }
        }
        if let Some(value) = priority_reserve_ratio {
            if !(0.0..=0.9).contains(&value) {
                return false;
            }
        }
        if let Some(value) = max_requests {
            self.max_requests = value;
        }
        if let Some(value) = window_size {
            self.window_size = value;
        }
        if let Some(value) = priority_reserve_ratio {
            self.priority_reserve_ratio = value;
        }
        self.reserve = Self::compute_reserve(self.max_requests, self.priority_reserve_ratio);
        let refill_rate = if self.window_size > 0 {
            self.max_requests as f64 / self.window_size as f64
        } else {
            0.0
        };
        self.bucket
            .update_params(self.max_requests, refill_rate, now);
        true
    }
}

/// Hot-reloadable middleware configuration.
#[derive(Debug, Clone)]
pub struct RateLimitConfigState {
    pub enabled: bool,
    pub skip_paths: Vec<String>,
    pub strict_priority_enabled: bool,
    pub strict_priority_tokens: Vec<String>,
    pub error_message: String,
    pub error_status_code: u16,
    /// MB; `<= 0` disables the check.
    pub max_request_body_size: f64,
}

impl Default for RateLimitConfigState {
    fn default() -> Self {
        Self {
            enabled: true,
            skip_paths: motor_config::coordinator::default_rate_limit_skip_paths(),
            strict_priority_enabled: false,
            strict_priority_tokens: Vec::new(),
            error_message: "Request too frequent, please try again later".to_string(),
            error_status_code: 429,
            max_request_body_size: 0.0,
        }
    }
}

/// Middleware verdict for one request.
#[derive(Debug, Clone, PartialEq)]
pub enum MiddlewareDecision {
    /// Forward the request; the headers must be added to the response.
    Allow { headers: Vec<(String, String)> },
    /// Answer directly with this response.
    Reject(Response),
}

/// Middleware counters (`stats` in the Python middleware).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MiddlewareStats {
    pub total_requests: u64,
    pub allowed_requests: u64,
    pub blocked_requests: u64,
    pub body_size_rejected_requests: u64,
}

/// Request boundary: body-size limit, then rate limit.
#[derive(Debug)]
pub struct RateLimitMiddleware {
    limiter: Mutex<SimpleRateLimiter>,
    config: Mutex<RateLimitConfigState>,
    stats: Mutex<MiddlewareStats>,
}

impl RateLimitMiddleware {
    /// Build with an explicit limiter.
    #[must_use]
    pub fn new(limiter: SimpleRateLimiter, config: RateLimitConfigState) -> Self {
        Self {
            limiter: Mutex::new(limiter),
            config: Mutex::new(config),
            stats: Mutex::new(MiddlewareStats::default()),
        }
    }

    /// Default limiter plus the frozen skip list.
    #[must_use]
    pub fn with_defaults(now: f64) -> Self {
        Self::new(
            SimpleRateLimiter::with_defaults(now),
            RateLimitConfigState::default(),
        )
    }

    /// Snapshot of the counters.
    #[must_use]
    pub fn stats(&self) -> MiddlewareStats {
        *self.stats.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Live configuration guard (hot reload mutates it in place).
    pub fn with_config<R>(&self, f: impl FnOnce(&mut RateLimitConfigState) -> R) -> R {
        let mut guard = self
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        f(&mut guard)
    }

    /// Live limiter guard.
    pub fn with_limiter<R>(&self, f: impl FnOnce(&mut SimpleRateLimiter) -> R) -> R {
        let mut guard = self
            .limiter
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        f(&mut guard)
    }

    /// Run the middleware for one request.
    ///
    /// `content_length` is the raw header value when present (invalid values
    /// become `None`, mirroring the ASGI `-1` sentinel); `body_len` is the
    /// already-buffered body length used when the header is absent.
    pub fn handle(
        &self,
        path: &str,
        method: &str,
        headers: &BTreeMap<String, String>,
        content_length: Option<i64>,
        body_len: usize,
        now: f64,
    ) -> MiddlewareDecision {
        let config = self
            .config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let mut stats = self.stats.lock().unwrap_or_else(|error| error.into_inner());
        stats.total_requests += 1;
        if !config.enabled || should_skip_path(path, &config.skip_paths) {
            stats.allowed_requests += 1;
            return MiddlewareDecision::Allow {
                headers: Vec::new(),
            };
        }
        drop(stats);

        if let Some(rejection) = body_size_rejection(&config, content_length, body_len) {
            let mut stats = self.stats.lock().unwrap_or_else(|error| error.into_inner());
            stats.body_size_rejected_requests += 1;
            return MiddlewareDecision::Reject(rejection);
        }

        let data = extract_request_data(
            path,
            method,
            headers,
            config.strict_priority_enabled,
            &config.strict_priority_tokens,
        );
        let outcome = {
            let mut limiter = self
                .limiter
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            limiter.is_allowed(&data, now)
        };
        let mut stats = self.stats.lock().unwrap_or_else(|error| error.into_inner());
        if outcome.allowed {
            stats.allowed_requests += 1;
            drop(stats);
            MiddlewareDecision::Allow {
                headers: rate_limit_headers(&outcome.info),
            }
        } else {
            stats.blocked_requests += 1;
            drop(stats);
            MiddlewareDecision::Reject(rate_limit_response(&config, &outcome.info))
        }
    }
}

/// `any(path.startswith(skip_path))`.
#[must_use]
pub fn should_skip_path(path: &str, skip_paths: &[String]) -> bool {
    skip_paths
        .iter()
        .any(|prefix| path.starts_with(prefix.as_str()))
}

/// Extract the limiter input from the request headers (priority + trusted strict).
#[must_use]
pub fn extract_request_data(
    path: &str,
    method: &str,
    headers: &BTreeMap<String, String>,
    strict_enabled: bool,
    strict_tokens: &[String],
) -> RequestData {
    let mut selected = BTreeMap::new();
    for name in ["x-agent-hint", "x-strict-priority-token"] {
        if let Some(value) = headers.get(name) {
            selected.insert(name.to_string(), value.clone());
        }
    }
    let strict_priority = if strict_priority_trusted(Some(&selected), strict_enabled, strict_tokens)
    {
        extract_strict_priority_from_hint_headers(Some(&selected)).map(|(level, _reason)| level)
    } else {
        None
    };
    RequestData {
        endpoint: path.to_string(),
        method: method.to_string(),
        priority: extract_priority_from_hint_headers(Some(&selected)),
        strict_priority,
    }
}

/// Bytes allowed by `max_request_body_size` (MB), or `None` when disabled.
#[must_use]
pub fn max_body_bytes(max_request_body_size_mb: f64) -> Option<usize> {
    if max_request_body_size_mb <= 0.0 || max_request_body_size_mb.is_nan() {
        return None;
    }
    Some((max_request_body_size_mb * 1024.0 * 1024.0) as usize)
}

/// Body-size rejection, or `None` when the request may proceed.
#[must_use]
pub fn body_size_rejection(
    config: &RateLimitConfigState,
    content_length: Option<i64>,
    body_len: usize,
) -> Option<Response> {
    let max_bytes = max_body_bytes(config.max_request_body_size)?;
    match content_length {
        Some(length) if length >= 0 => {
            if length as usize > max_bytes {
                Some(Response::json(
                    413,
                    &serde_json::json!({
                        "error": "request_body_too_large",
                        "message": format!("Request body size ({length} bytes) exceeds maximum"),
                    }),
                ))
            } else {
                None
            }
        }
        _ => {
            if body_len > max_bytes {
                Some(Response::json(
                    413,
                    &serde_json::json!({
                        "error": "request_body_too_large",
                        "message": format!(
                            "Request body size exceeds maximum ({max_bytes} bytes)"
                        ),
                    }),
                ))
            } else {
                None
            }
        }
    }
}

/// `X-RateLimit-*` headers for an allowed/quota verdict.
#[must_use]
pub fn rate_limit_headers(info: &LimitInfo) -> Vec<(String, String)> {
    vec![
        (
            "X-RateLimit-Remaining".to_string(),
            info.available.to_string(),
        ),
        ("X-RateLimit-Limit".to_string(), info.limit.to_string()),
        (
            "X-RateLimit-Window".to_string(),
            info.window_size.to_string(),
        ),
    ]
}

fn rate_limit_response(config: &RateLimitConfigState, info: &LimitInfo) -> Response {
    let body = serde_json::json!({
        "error": "rate_limit_exceeded",
        "message": config.error_message,
        "details": {
            "available": info.available,
            "limit": info.limit,
            "window_size": info.window_size,
        },
    });
    let mut response = Response::json(config.error_status_code, &body);
    for (name, value) in rate_limit_headers(info) {
        response = response.with_header(&name, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_refills_and_honours_floor() {
        let mut bucket = TokenBucket::new(2, 1.0, 0.0);
        assert!(bucket.try_consume(0.0, 1.0, 1));
        // One token left; floor 1 blocks the normal request.
        assert!(!bucket.try_consume(0.0, 1.0, 1));
        // High priority may dip into the reserve.
        assert!(bucket.try_consume(0.0, 1.0, 0));
        // One second later one token is back.
        assert_eq!(bucket.available(1.0), 1);
    }

    #[test]
    fn skip_paths_are_prefixes() {
        let paths = motor_config::coordinator::default_rate_limit_skip_paths();
        assert!(should_skip_path("/liveness", &paths));
        assert!(should_skip_path("/metrics?type=full", &paths));
        assert!(!should_skip_path("/v1/completions", &paths));
    }

    #[test]
    fn body_limit_messages_match_the_python_shapes() {
        let config = RateLimitConfigState {
            max_request_body_size: 1.0,
            ..RateLimitConfigState::default()
        };
        let over_header = body_size_rejection(&config, Some(2 * 1024 * 1024), 0).unwrap();
        assert_eq!(over_header.status, 413);
        let text = String::from_utf8(over_header.body).unwrap();
        assert!(text.contains("\"message\":\"Request body size (2097152 bytes) exceeds maximum\""));

        let over_actual = body_size_rejection(&config, None, 2 * 1024 * 1024).unwrap();
        let text = String::from_utf8(over_actual.body).unwrap();
        assert!(text.contains("Request body size exceeds maximum (1048576 bytes)"));
        assert!(body_size_rejection(&config, Some(10), 10).is_none());
    }
}
