// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test tracing_contract`: `TraceObj` timing/attribute/event names and the
//! W3C propagation surface, recorded through a fake `SpanSink`.

use std::sync::{Arc, Mutex};

use motor_rt::tracing::{
    contains_trace_headers, extract_trace_context, format_traceparent, inject_trace_context,
    parse_traceparent, SpanSink, TraceContext, TraceObj,
};

type RecordedAttributes = Vec<(String, String)>;
type RecordedEvent = (String, Vec<(String, String)>);

#[derive(Default)]
struct RecordingSpan {
    attributes: Mutex<RecordedAttributes>,
    events: Mutex<Vec<RecordedEvent>>,
    exceptions: Mutex<Vec<String>>,
    status: Mutex<Option<String>>,
}

impl RecordingSpan {
    fn attribute(&self, key: &str) -> Option<String> {
        self.attributes
            .lock()
            .unwrap()
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    fn event_names(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }
}

impl SpanSink for RecordingSpan {
    fn set_attribute(&self, key: &str, value: &str) {
        self.attributes
            .lock()
            .unwrap()
            .push((key.to_string(), value.to_string()));
    }

    fn add_event(&self, name: &str, attributes: &[(&str, &str)]) {
        self.events.lock().unwrap().push((
            name.to_string(),
            attributes
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
        ));
    }

    fn record_exception(&self, message: &str) {
        self.exceptions.lock().unwrap().push(message.to_string());
    }

    fn set_error_status(&self, description: &str) {
        *self.status.lock().unwrap() = Some(description.to_string());
    }
}

#[test]
fn ttft_and_tpot_match_the_python_format() {
    let span = Arc::new(RecordingSpan::default());
    let mut trace = TraceObj::new();
    trace.span = Some(span.clone());
    trace.set_time_start(1_000_000_000);
    trace.set_time_first_token(1_050_000_000);
    trace.set_count_token(2);
    let line = trace.set_end_and_ttft_tpot(1_150_000_000);
    assert_eq!(line, "Tracer: TTFT: 50ms, TPOT: 50.0ms, count_token: 2");
    assert_eq!(span.attribute("TTFT(ms)").as_deref(), Some("50"));
    assert_eq!(span.attribute("TPOT(ms)").as_deref(), Some("50.0"));
    assert_eq!(span.attribute("TOKEN_COUNT").as_deref(), Some("2"));
    assert_eq!(
        span.event_names(),
        vec!["Received the first token".to_string()]
    );
}

#[test]
fn missing_first_token_and_zero_tokens_render_na() {
    let span = Arc::new(RecordingSpan::default());
    let mut trace = TraceObj::new();
    trace.span = Some(span.clone());
    trace.set_time_start(5_000_000);
    let line = trace.set_end_and_ttft_tpot(9_000_000);
    assert_eq!(line, "Tracer: TTFT: N/Ams, TPOT: N/Ams, count_token: 0");
    assert_eq!(span.attribute("TTFT(ms)").as_deref(), Some("N/A"));
    assert_eq!(span.attribute("TPOT(ms)").as_deref(), Some("N/A"));
}

#[test]
fn error_message_uses_the_frozen_full_width_colon() {
    let span = Arc::new(RecordingSpan::default());
    let trace = TraceObj {
        span: Some(span.clone()),
        ..TraceObj::new()
    };
    let formatted = trace.set_trace_error_message("boom", false);
    assert_eq!(formatted, "error message：boom");
    assert_eq!(
        span.attribute("error.message").as_deref(),
        Some("error message：boom")
    );
    let events = span.events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "Error message");
    assert_eq!(events[0].1[0].0, "error.message");
    assert_eq!(events[0].1[0].1, "error message：boom");
}

#[test]
fn timeout_records_type_and_integer_elapsed() {
    let span = Arc::new(RecordingSpan::default());
    let trace = TraceObj {
        span: Some(span.clone()),
        ..TraceObj::new()
    };
    trace.set_trace_timeout("first_token_timeout", 12.9, false);
    assert_eq!(
        span.attribute("timeout.type").as_deref(),
        Some("first_token_timeout")
    );
    assert_eq!(span.attribute("timeout.elapsed_ms").as_deref(), Some("12"));
    let events = span.events.lock().unwrap();
    assert_eq!(events[0].0, "Request timeout");
    assert_eq!(events[0].1[1].1, "12");
}

#[test]
fn meta_span_routes_annotations_separately() {
    let span = Arc::new(RecordingSpan::default());
    let meta = Arc::new(RecordingSpan::default());
    let trace = TraceObj {
        span: Some(span.clone()),
        meta_span: Some(meta.clone()),
        ..TraceObj::new()
    };
    trace.add_trace_event("meta-event", &[], true);
    trace.set_trace_exception("meta boom", true);
    trace.set_trace_status("ValueError: meta boom", true);
    assert!(span.event_names().is_empty());
    assert_eq!(meta.event_names(), vec!["meta-event".to_string()]);
    // Python stores only the raw message on the trace object.
    assert!(trace.error_message.is_empty());
    assert!(trace.meta_error_message.is_empty());
    assert_eq!(meta.exceptions.lock().unwrap().as_slice(), ["meta boom"]);
    assert_eq!(
        meta.status.lock().unwrap().as_deref(),
        Some("ValueError: meta boom")
    );
}

#[test]
fn no_span_is_a_no_op_and_headers_are_copied() {
    let mut trace = TraceObj::new();
    trace
        .trace_headers
        .insert("traceparent".to_string(), "tp".to_string());
    trace
        .meta_trace_headers
        .insert("tracestate".to_string(), "ts".to_string());
    trace.add_trace_event("ignored", &[], false);
    let copied = trace.get_trace_headers_dict(false);
    assert_eq!(copied.get("traceparent").map(String::as_str), Some("tp"));
    assert_eq!(
        trace
            .get_trace_headers_dict(true)
            .get("tracestate")
            .map(String::as_str),
        Some("ts")
    );
}

#[test]
fn propagation_helpers_round_trip() {
    let context = TraceContext {
        trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_string(),
        span_id: "00f067aa0ba902b7".to_string(),
        sampled: true,
        trace_state: Some("vendor=value".to_string()),
    };
    let headers = inject_trace_context(&context);
    assert!(contains_trace_headers(&headers));
    let parsed = extract_trace_context(&headers).expect("context");
    assert_eq!(parsed, context);
    assert_eq!(
        format_traceparent(&parsed),
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
    );
    assert!(
        !parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00")
            .expect("not sampled")
            .sampled
    );
}
