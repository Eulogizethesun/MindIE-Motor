// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Tracing facade, ported from `motor/coordinator/tracer/tracing.py`.
//!
//! Batch A owns the decisions and the timing contract; the OTLP transport
//! itself rides on the batch B HTTP/TLS stack (`motor-rt::http`), because an
//! exporter needs a client and this phase deliberately lands the client last.
//! Everything observable in the Python module is represented here:
//!
//! * protocol selection is frozen to `grpc` / `http/protobuf` and driven by
//!   `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL`; an empty endpoint disables tracing,
//!   an unknown protocol disables tracing with the Python log line;
//! * `TraceObj` keeps the TTFT/TPOT/token-count computation and the exact
//!   attribute/event names;
//! * W3C `traceparent` / `tracestate` extraction and injection (the two
//!   headers Python's `TraceContextTextMapPropagator` touches);
//! * the `ParentBased(TraceIdRatioBased)` sampling shape.

use std::collections::BTreeMap;
use std::fmt;

/// Instrumenting module name (`TracerManager._INSTRUMENTING_MODULE_NAME`).
pub const INSTRUMENTING_MODULE_NAME: &str = "mindie.motor";
/// gRPC OTLP protocol value.
pub const PROTOCOL_GRPC: &str = "grpc";
/// HTTP/protobuf OTLP protocol value.
pub const PROTOCOL_HTTP: &str = "http/protobuf";
/// Environment variable that selects the OTLP protocol.
pub const PROTOCOL_ENV: &str = "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL";
/// Headers touched by the trace-context propagator (in order).
pub const TRACE_HEADERS: [&str; 2] = ["traceparent", "tracestate"];

/// OTLP protocol selected for the exporter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TracerProtocol {
    Grpc,
    HttpProtobuf,
}

impl TracerProtocol {
    /// Frozen wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grpc => PROTOCOL_GRPC,
            Self::HttpProtobuf => PROTOCOL_HTTP,
        }
    }
}

/// Result of resolving the protocol (`TracerManager.get_protocol`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TracingMode {
    /// Endpoint is empty (`check: endpoint empty, tracing disabled`).
    DisabledEmptyEndpoint,
    /// Protocol value is not in the frozen whitelist.
    DisabledInvalidProtocol(String),
    /// Tracing is enabled with this protocol.
    Enabled(TracerProtocol),
}

impl TracingMode {
    /// Whether spans are exported.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        matches!(self, Self::Enabled(_))
    }

    /// Selected protocol, when enabled.
    #[must_use]
    pub fn protocol(&self) -> Option<TracerProtocol> {
        match self {
            Self::Enabled(protocol) => Some(*protocol),
            _ => None,
        }
    }
}

/// Resolve the tracing mode from the endpoint and the protocol env value.
///
/// The endpoint is trimmed; only when it is non-empty is the protocol
/// validated. The protocol defaults to `grpc` when the env variable is unset.
#[must_use]
pub fn resolve_mode(endpoint: &str, protocol_env: Option<&str>) -> TracingMode {
    let protocol = protocol_env.unwrap_or(PROTOCOL_GRPC);
    let parsed = match protocol {
        PROTOCOL_GRPC => Some(TracerProtocol::Grpc),
        PROTOCOL_HTTP => Some(TracerProtocol::HttpProtobuf),
        _ => None,
    };
    if parsed.is_none() {
        return TracingMode::DisabledInvalidProtocol(protocol.to_string());
    }
    if endpoint.trim().is_empty() {
        return TracingMode::DisabledEmptyEndpoint;
    }
    TracingMode::Enabled(parsed.expect("protocol validated above"))
}

/// Tracer configuration (`TracerConfig` in `motor/config/coordinator.py`).
#[derive(Debug, Clone, PartialEq)]
pub struct TracerConfig {
    pub endpoint: String,
    pub root_sampling_rate: f64,
    pub remote_parent_sampled: f64,
    pub remote_parent_not_sampled: f64,
    pub local_parent_sampled: f64,
    pub local_parent_not_sampled: f64,
}

impl Default for TracerConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            root_sampling_rate: 1.0,
            remote_parent_sampled: 1.0,
            remote_parent_not_sampled: 1.0,
            local_parent_sampled: 1.0,
            local_parent_not_sampled: 1.0,
        }
    }
}

/// Holds the current tracing decision and re-resolves on config reload.
#[derive(Debug, Clone)]
pub struct TracerManager {
    config: TracerConfig,
    mode: TracingMode,
}

impl TracerManager {
    /// Build from `config` and the current process environment.
    #[must_use]
    pub fn new(config: TracerConfig) -> Self {
        let mode = resolve_mode(
            &config.endpoint,
            std::env::var(PROTOCOL_ENV).ok().as_deref(),
        );
        Self { config, mode }
    }

    /// Build with an explicit env value (test seam).
    #[must_use]
    pub fn with_env(config: TracerConfig, protocol_env: Option<&str>) -> Self {
        let mode = resolve_mode(&config.endpoint, protocol_env);
        Self { config, mode }
    }

    /// Current mode.
    #[must_use]
    pub fn mode(&self) -> &TracingMode {
        &self.mode
    }

    /// Current configuration.
    #[must_use]
    pub fn config(&self) -> &TracerConfig {
        &self.config
    }

    /// Apply a reloaded configuration and re-resolve the protocol.
    pub fn update_config(&mut self, config: TracerConfig) -> &TracingMode {
        let mode = resolve_mode(
            &config.endpoint,
            std::env::var(PROTOCOL_ENV).ok().as_deref(),
        );
        self.config = config;
        self.mode = mode;
        &self.mode
    }
}

/// Span operations `TraceObj` needs from the exporter.
pub trait SpanSink: Send + Sync {
    /// Set a string attribute.
    fn set_attribute(&self, key: &str, value: &str);
    /// Add an event with string attributes.
    fn add_event(&self, name: &str, attributes: &[(&str, &str)]);
    /// Record an exception message.
    fn record_exception(&self, message: &str);
    /// Mark the span as failed with a human-readable description.
    fn set_error_status(&self, description: &str);
}

/// `TraceObj` records one request's timing and span annotations.
#[derive(Default)]
pub struct TraceObj {
    pub time_start: i64,
    pub time_first_token: i64,
    pub count_token: i64,
    pub error_message: String,
    pub meta_error_message: String,
    pub span: Option<std::sync::Arc<dyn SpanSink>>,
    pub meta_span: Option<std::sync::Arc<dyn SpanSink>>,
    pub trace_headers: BTreeMap<String, String>,
    pub meta_trace_headers: BTreeMap<String, String>,
}

impl fmt::Debug for TraceObj {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TraceObj")
            .field("time_start", &self.time_start)
            .field("time_first_token", &self.time_first_token)
            .field("count_token", &self.count_token)
            .field("error_message", &self.error_message)
            .field("meta_error_message", &self.meta_error_message)
            .field("has_span", &self.span.is_some())
            .field("has_meta_span", &self.meta_span.is_some())
            .field("trace_headers", &self.trace_headers)
            .field("meta_trace_headers", &self.meta_trace_headers)
            .finish()
    }
}

impl TraceObj {
    /// Empty trace object.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn sink(&self, is_meta: bool) -> Option<&std::sync::Arc<dyn SpanSink>> {
        if is_meta {
            self.meta_span.as_ref()
        } else {
            self.span.as_ref()
        }
    }

    /// Record the request start timestamp (nanoseconds).
    pub fn set_time_start(&mut self, now_ns: i64) {
        self.time_start = now_ns;
    }

    /// Record the first-token timestamp and its event.
    pub fn set_time_first_token(&mut self, now_ns: i64) {
        self.time_first_token = now_ns;
        self.add_trace_event("Received the first token", &[], false);
    }

    /// Record the output token count.
    pub fn set_count_token(&mut self, count: i64) {
        self.count_token = count;
    }

    /// Set `TTFT(ms)` / `TPOT(ms)` / `TOKEN_COUNT` and return the log line.
    ///
    /// TTFT is only computed when `time_first_token` was set; TPOT is only
    /// computed when `count_token > 0`; otherwise both render as `N/A`.
    pub fn set_end_and_ttft_tpot(&self, now_ns: i64) -> String {
        let ttft = if self.time_first_token > 0 {
            format!("{}", (self.time_first_token - self.time_start) / 1_000_000)
        } else {
            "N/A".to_string()
        };
        let tpot = if self.count_token > 0 {
            let elapsed = (now_ns - self.time_first_token) as f64;
            python_float_repr(elapsed / (self.count_token as f64 * 1_000_000.0))
        } else {
            "N/A".to_string()
        };
        self.set_trace_attribute("TTFT(ms)", &ttft, false);
        self.set_trace_attribute("TPOT(ms)", &tpot, false);
        self.set_trace_attribute("TOKEN_COUNT", &self.count_token.to_string(), false);
        format!(
            "Tracer: TTFT: {ttft}ms, TPOT: {tpot}ms, count_token: {}",
            self.count_token
        )
    }

    /// Record a safe request structure (already serialised by the caller).
    pub fn set_trace_prompt(&self, structure_json: &str, is_meta: bool) {
        self.set_trace_attribute("request.structure", structure_json, is_meta);
    }

    /// Record an error message and return the formatted log line.
    ///
    /// The full-width colon in `error message：` is frozen.
    pub fn set_trace_error_message(&self, error_log: &str, is_meta: bool) -> String {
        let formatted = format!("error message：{error_log}");
        self.set_trace_attribute("error.message", &formatted, is_meta);
        self.add_trace_event("Error message", &[("error.message", &formatted)], is_meta);
        formatted
    }

    /// Record a timeout event and its attributes.
    pub fn set_trace_timeout(&self, timeout_type: &str, elapsed_ms: f64, is_meta: bool) {
        let elapsed = format!("{}", elapsed_ms as i64);
        self.set_trace_attribute("timeout.type", timeout_type, is_meta);
        self.set_trace_attribute("timeout.elapsed_ms", &elapsed, is_meta);
        self.add_trace_event(
            "Request timeout",
            &[
                ("timeout.type", timeout_type),
                ("timeout.elapsed_ms", &elapsed),
            ],
            is_meta,
        );
    }

    /// Set a span attribute when a span is attached.
    pub fn set_trace_attribute(&self, key: &str, value: &str, is_meta: bool) {
        if let Some(sink) = self.sink(is_meta) {
            sink.set_attribute(key, value);
        }
    }

    /// Add a span event when a span is attached.
    pub fn add_trace_event(&self, name: &str, attributes: &[(&str, &str)], is_meta: bool) {
        if let Some(sink) = self.sink(is_meta) {
            sink.add_event(name, attributes);
        }
    }

    /// Copy of the trace headers for outgoing requests.
    #[must_use]
    pub fn get_trace_headers_dict(&self, is_meta: bool) -> BTreeMap<String, String> {
        if is_meta {
            self.meta_trace_headers.clone()
        } else {
            self.trace_headers.clone()
        }
    }

    /// Record an exception on the span.
    pub fn set_trace_exception(&self, message: &str, is_meta: bool) {
        if let Some(sink) = self.sink(is_meta) {
            sink.record_exception(message);
        }
    }

    /// Mark the span failed; `description` is `"{type}: {message}"` in Python.
    pub fn set_trace_status(&self, description: &str, is_meta: bool) {
        if let Some(sink) = self.sink(is_meta) {
            sink.set_error_status(description);
        }
    }
}

/// Render a float the way Python's f-string does for the timing values we
/// produce: an integral value keeps its `.0` suffix (`3.0`, not `3`).
#[must_use]
pub fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-inf".to_string()
        } else {
            "inf".to_string()
        };
    }
    let mut text = format!("{value}");
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        text.push_str(".0");
    }
    text
}

/// Ratio sampler (`TraceIdRatioBased`) over the lower 63 bits of the trace id.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraceIdRatioBased {
    ratio: f64,
    bound: u64,
}

impl TraceIdRatioBased {
    /// Build a sampler; `ratio` is clamped to `[0.0, 1.0]`.
    #[must_use]
    pub fn new(ratio: f64) -> Self {
        let ratio = ratio.clamp(0.0, 1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bound = (ratio * 9_223_372_036_854_775_808.0_f64) as u64; // 2^63
        Self { ratio, bound }
    }

    /// Sampling ratio.
    #[must_use]
    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Decide whether `trace_id` is sampled.
    #[must_use]
    pub fn should_sample(&self, trace_id: &[u8; 16]) -> bool {
        let mut tail = [0_u8; 8];
        tail.copy_from_slice(&trace_id[8..]);
        let value = u64::from_be_bytes(tail) & 0x7fff_ffff_ffff_ffff;
        value < self.bound
    }
}

/// Parent relationship for the `ParentBased` sampler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentKind {
    Root,
    RemoteSampled,
    RemoteNotSampled,
    LocalSampled,
    LocalNotSampled,
}

/// `ParentBased(TraceIdRatioBased(...))`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParentBasedSampler {
    pub root: TraceIdRatioBased,
    pub remote_parent_sampled: TraceIdRatioBased,
    pub remote_parent_not_sampled: TraceIdRatioBased,
    pub local_parent_sampled: TraceIdRatioBased,
    pub local_parent_not_sampled: TraceIdRatioBased,
}

impl ParentBasedSampler {
    /// Build the sampler from the five configured rates.
    #[must_use]
    pub fn from_config(config: &TracerConfig) -> Self {
        Self {
            root: TraceIdRatioBased::new(config.root_sampling_rate),
            remote_parent_sampled: TraceIdRatioBased::new(config.remote_parent_sampled),
            remote_parent_not_sampled: TraceIdRatioBased::new(config.remote_parent_not_sampled),
            local_parent_sampled: TraceIdRatioBased::new(config.local_parent_sampled),
            local_parent_not_sampled: TraceIdRatioBased::new(config.local_parent_not_sampled),
        }
    }

    /// Sample according to the parent kind.
    #[must_use]
    pub fn should_sample(&self, parent: ParentKind, trace_id: &[u8; 16]) -> bool {
        let sampler = match parent {
            ParentKind::Root => &self.root,
            ParentKind::RemoteSampled => &self.remote_parent_sampled,
            ParentKind::RemoteNotSampled => &self.remote_parent_not_sampled,
            ParentKind::LocalSampled => &self.local_parent_sampled,
            ParentKind::LocalNotSampled => &self.local_parent_not_sampled,
        };
        sampler.should_sample(trace_id)
    }
}

/// Parsed W3C trace context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceContext {
    pub trace_id: String,
    pub span_id: String,
    pub sampled: bool,
    pub trace_state: Option<String>,
}

fn is_lower_hex(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Parse a `traceparent` header (`version-trace_id-span_id-flags`).
#[must_use]
pub fn parse_traceparent(value: &str) -> Option<TraceContext> {
    let mut parts = value.trim().split('-');
    let version = parts.next()?;
    let trace_id = parts.next()?;
    let span_id = parts.next()?;
    let flags = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if version != "00" || !is_lower_hex(trace_id) || trace_id.len() != 32 {
        return None;
    }
    if !is_lower_hex(span_id) || span_id.len() != 16 {
        return None;
    }
    if flags.len() != 2 || !is_lower_hex(flags) {
        return None;
    }
    if trace_id.bytes().all(|b| b == b'0') || span_id.bytes().all(|b| b == b'0') {
        return None;
    }
    let sampled = u8::from_str_radix(flags, 16).ok()? & 0x01 == 1;
    Some(TraceContext {
        trace_id: trace_id.to_string(),
        span_id: span_id.to_string(),
        sampled,
        trace_state: None,
    })
}

/// Render a `traceparent` value from a context.
#[must_use]
pub fn format_traceparent(context: &TraceContext) -> String {
    format!(
        "00-{}-{}-{:02x}",
        context.trace_id,
        context.span_id,
        u8::from(context.sampled)
    )
}

/// Extract the context from incoming headers (the two Python-propagation keys).
#[must_use]
pub fn extract_trace_context(headers: &BTreeMap<String, String>) -> Option<TraceContext> {
    let mut context = parse_traceparent(headers.get("traceparent")?)?;
    context.trace_state = headers.get("tracestate").cloned();
    Some(context)
}

/// Inject the context into outgoing headers.
#[must_use]
pub fn inject_trace_context(context: &TraceContext) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("traceparent".to_string(), format_traceparent(context));
    if let Some(state) = &context.trace_state {
        headers.insert("tracestate".to_string(), state.clone());
    }
    headers
}

/// Whether either propagation header is present.
#[must_use]
pub fn contains_trace_headers(headers: &BTreeMap<String, String>) -> bool {
    TRACE_HEADERS.iter().any(|name| headers.contains_key(*name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_follows_endpoint_and_env() {
        let default = TracerConfig::default();
        assert_eq!(
            resolve_mode(&default.endpoint, None),
            TracingMode::DisabledEmptyEndpoint
        );
        assert_eq!(
            resolve_mode("  ", Some(PROTOCOL_HTTP)),
            TracingMode::DisabledEmptyEndpoint
        );
        assert_eq!(
            resolve_mode("http://collector:4317", None),
            TracingMode::Enabled(TracerProtocol::Grpc)
        );
        assert_eq!(
            resolve_mode("http://collector:4318", Some(PROTOCOL_HTTP)),
            TracingMode::Enabled(TracerProtocol::HttpProtobuf)
        );
        assert_eq!(
            resolve_mode("http://collector:4317", Some("udp")),
            TracingMode::DisabledInvalidProtocol("udp".to_string())
        );
        let mut manager = TracerManager::with_env(TracerConfig::default(), None);
        assert!(!manager.mode().is_enabled());
        let config = TracerConfig {
            endpoint: "http://collector:4317".to_string(),
            ..TracerConfig::default()
        };
        assert_eq!(
            manager.update_config(config).protocol(),
            Some(TracerProtocol::Grpc)
        );
    }

    #[test]
    fn ratio_sampler_boundaries_are_deterministic() {
        let mut zero = [0_u8; 16];
        zero[15] = 1;
        let mut max = [0xff_u8; 16];
        max[8] = 0x7f;
        assert!(!TraceIdRatioBased::new(0.0).should_sample(&zero));
        assert!(TraceIdRatioBased::new(1.0).should_sample(&max));
        // Half of the 63-bit space: a value just below the bound samples.
        let half = TraceIdRatioBased::new(0.5);
        let mut below = [0_u8; 16];
        below[8] = 0x3f;
        below[9..].copy_from_slice(&[0xff; 7]);
        let mut above = [0_u8; 16];
        above[8] = 0x40;
        assert!(half.should_sample(&below));
        assert!(!half.should_sample(&above));
        assert_eq!(TraceIdRatioBased::new(2.0).ratio(), 1.0);
        assert_eq!(TraceIdRatioBased::new(-1.0).ratio(), 0.0);
    }

    #[test]
    fn parent_based_dispatches_to_the_matching_sampler() {
        let config = TracerConfig {
            root_sampling_rate: 0.0,
            remote_parent_sampled: 1.0,
            remote_parent_not_sampled: 0.0,
            local_parent_sampled: 1.0,
            local_parent_not_sampled: 0.0,
            ..TracerConfig::default()
        };
        let sampler = ParentBasedSampler::from_config(&config);
        let id = [0x01_u8; 16];
        assert!(!sampler.should_sample(ParentKind::Root, &id));
        assert!(sampler.should_sample(ParentKind::RemoteSampled, &id));
        assert!(!sampler.should_sample(ParentKind::RemoteNotSampled, &id));
        assert!(sampler.should_sample(ParentKind::LocalSampled, &id));
        assert!(!sampler.should_sample(ParentKind::LocalNotSampled, &id));
    }

    #[test]
    fn traceparent_parses_and_rejects_invalid_values() {
        let valid = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let context = parse_traceparent(valid).expect("valid traceparent");
        assert_eq!(context.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(context.span_id, "00f067aa0ba902b7");
        assert!(context.sampled);
        assert_eq!(
            format_traceparent(&context),
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        );
        assert!(
            parse_traceparent("01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01").is_none()
        );
        assert!(
            parse_traceparent("00-00000000000000000000000000000000-00f067aa0ba902b7-01").is_none()
        );
        assert!(
            parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01").is_none()
        );
        assert!(
            parse_traceparent("00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01").is_none()
        );
        assert!(
            parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7").is_none()
        );
        assert!(
            parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-extra")
                .is_none()
        );
    }

    #[test]
    fn headers_round_trip_with_tracestate() {
        let mut headers = BTreeMap::new();
        headers.insert(
            "traceparent".to_string(),
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00".to_string(),
        );
        headers.insert("tracestate".to_string(), "vendor=value".to_string());
        assert!(contains_trace_headers(&headers));
        let context = extract_trace_context(&headers).expect("context");
        assert!(!context.sampled);
        assert_eq!(context.trace_state.as_deref(), Some("vendor=value"));
        let injected = inject_trace_context(&context);
        assert_eq!(injected, headers);
        let mut empty = BTreeMap::new();
        assert!(!contains_trace_headers(&empty));
        empty.insert("traceparent".to_string(), "garbage".to_string());
        assert!(contains_trace_headers(&empty));
        assert!(extract_trace_context(&empty).is_none());
    }

    #[test]
    fn float_repr_keeps_python_dot_zero() {
        assert_eq!(python_float_repr(3.0), "3.0");
        assert_eq!(python_float_repr(1.5), "1.5");
        assert_eq!(python_float_repr(-0.0), "-0.0");
        assert_eq!(python_float_repr(1.0 / 3.0), "0.3333333333333333");
    }
}
