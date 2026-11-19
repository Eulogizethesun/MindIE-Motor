// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p14: streaming Derender byte transcript, attempt rollback and SSE fan-in.
//!
//! `fixtures/p14/derender_stream.json` records the reference processor output for
//! each upstream Generate frame, the exact Derender payload it sent (including
//! carried state), the session rollback transcript and the multi-prompt merge
//! order. Frames are compared byte-for-byte.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;

use motor_router::adapters::stream::parse_stream_chunk_json;
use motor_router::json::OrderedValue;
use motor_router::render::client::{RenderClientError, RenderPort};
use motor_router::render::models::{DerenderedStreamChunk, TokenizedRequest, TokenizerSource};
use motor_router::render::ports::TokenObfuscator;
use motor_router::render::streaming::{
    merge_derender_events, MergeConfig, MergeEvent, StreamingDerenderProcessor,
    StreamingRenderSession,
};

fn fixture() -> OrderedValue {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p14/derender_stream.json");
    let bytes = std::fs::read(path).expect("read render fixture");
    OrderedValue::from_slice(&bytes).expect("parse render fixture")
}

fn text<'a>(value: &'a OrderedValue, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(OrderedValue::as_str)
        .unwrap_or_else(|| panic!("missing string field {key}"))
}

fn integer(value: &OrderedValue, key: &str) -> i64 {
    value
        .get(key)
        .and_then(OrderedValue::as_i64)
        .unwrap_or_else(|| panic!("missing integer field {key}"))
}

fn ids(value: &OrderedValue, key: &str) -> Vec<i64> {
    value
        .get(key)
        .and_then(OrderedValue::as_array)
        .unwrap_or_else(|| panic!("missing array field {key}"))
        .iter()
        .map(|item| item.as_i64().expect("token id"))
        .collect()
}

fn chunk_from(document: &OrderedValue) -> DerenderedStreamChunk {
    DerenderedStreamChunk {
        chunk: document.get("chunk").expect("chunk").clone(),
        stream_state: document.get("stream_state").expect("stream_state").clone(),
    }
}

struct ScriptedRenderPort {
    results: RefCell<VecDeque<DerenderedStreamChunk>>,
    calls: RefCell<Vec<(String, OrderedValue)>>,
}

impl ScriptedRenderPort {
    fn new(results: impl IntoIterator<Item = DerenderedStreamChunk>) -> Self {
        Self {
            results: RefCell::new(results.into_iter().collect()),
            calls: RefCell::new(Vec::new()),
        }
    }
}

impl RenderPort for ScriptedRenderPort {
    fn render(
        &self,
        _api: &str,
        _request: &OrderedValue,
    ) -> Result<Vec<TokenizedRequest>, RenderClientError> {
        unreachable!("streaming tests never tokenize")
    }

    fn derender(
        &self,
        _api: &str,
        _request: &OrderedValue,
    ) -> Result<OrderedValue, RenderClientError> {
        unreachable!("streaming tests never derender non-streaming")
    }

    fn derender_stream_chunk(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<DerenderedStreamChunk, RenderClientError> {
        self.calls
            .borrow_mut()
            .push((api.to_string(), request.clone()));
        Ok(self
            .results
            .borrow_mut()
            .pop_front()
            .expect("scripted Derender result"))
    }

    fn health(&self) -> bool {
        false
    }
}

struct ShiftObfuscator;

impl TokenObfuscator for ShiftObfuscator {
    fn obfuscate(&self, token_ids: &[i64]) -> Result<Vec<i64>, String> {
        Ok(token_ids.iter().map(|token_id| token_id + 100).collect())
    }

    fn deobfuscate(&self, token_ids: &[i64]) -> Result<Vec<i64>, String> {
        Ok(token_ids.iter().map(|token_id| token_id - 100).collect())
    }

    fn deobfuscate_generate_responses(
        &self,
        responses: &[OrderedValue],
    ) -> Result<Vec<OrderedValue>, String> {
        let mut restored = responses.to_vec();
        for response in &mut restored {
            let Some(choices) = response
                .get_mut("choices")
                .and_then(OrderedValue::as_array_mut)
            else {
                continue;
            };
            for choice in choices {
                let Some(token_ids) = choice.get("token_ids").and_then(OrderedValue::as_array)
                else {
                    continue;
                };
                let shifted: Vec<OrderedValue> = token_ids
                    .iter()
                    .map(|token_id| OrderedValue::from(token_id.as_i64().unwrap_or(0) - 100))
                    .collect();
                choice.insert("token_ids", OrderedValue::Array(shifted));
            }
        }
        Ok(restored)
    }
}

fn tokenized(prompt_ids: &[i64]) -> TokenizedRequest {
    TokenizedRequest {
        prompt_token_ids: prompt_ids.to_vec(),
        engine_prompt_token_ids: None,
        tokenizer_source: TokenizerSource::Render,
        metadata: OrderedValue::empty_object(),
    }
}

fn results_for(case: &OrderedValue) -> Vec<DerenderedStreamChunk> {
    case.get("derender_results")
        .and_then(OrderedValue::as_array)
        .expect("derender_results")
        .iter()
        .map(chunk_from)
        .collect()
}

fn assert_calls(actual: &[(String, OrderedValue)], expected: &OrderedValue, label: &str) {
    let expected = expected.as_array().expect("render calls");
    assert_eq!(actual.len(), expected.len(), "{label}: call count");
    for (index, (api, payload)) in actual.iter().enumerate() {
        assert_eq!(
            api,
            text(&expected[index], "api"),
            "{label}: call {index} api"
        );
        assert_eq!(
            payload.to_compact_string(),
            expected[index]
                .get("payload")
                .expect("payload")
                .to_compact_string(),
            "{label}: call {index} payload"
        );
    }
}

fn assert_error(error: &motor_router::render::streaming::StreamingError, expected: &OrderedValue) {
    match error {
        motor_router::render::streaming::StreamingError::Http(http) => {
            assert_eq!(
                i64::from(http.status),
                integer(expected, "status_code"),
                "error status"
            );
            assert_eq!(http.detail_text(), text(expected, "detail"), "error detail");
        }
        motor_router::render::streaming::StreamingError::Obfuscation(message) => {
            panic!("unexpected obfuscation failure: {message}")
        }
    }
}

#[test]
fn streaming_derender_matches_the_frozen_reference() {
    let document = fixture();
    let streaming = document.get("streaming").expect("streaming section");
    let obfuscator = ShiftObfuscator;
    for case in streaming
        .get("processor_cases")
        .and_then(OrderedValue::as_array)
        .expect("processor cases")
    {
        let name = text(case, "name");
        let port = ScriptedRenderPort::new(results_for(case));
        let prompt_ids = ids(case, "prompt_token_ids");
        let request = case.get("request").expect("request").clone();
        let api = text(case, "api");
        let offset = integer(case, "choice_index_offset");
        let emit = case
            .get("emit_prompt_token_ids")
            .and_then(OrderedValue::as_bool)
            .expect("emit");
        let obfuscation = if name.contains("obfuscation") {
            Some(&obfuscator)
        } else {
            None
        };
        let mut processor = StreamingDerenderProcessor::new(
            &port,
            api,
            "req-1",
            &request,
            &tokenized(&prompt_ids),
            offset,
            emit,
            obfuscation.map(|service| service as &dyn TokenObfuscator),
        )
        .expect("processor");
        let steps = case
            .get("steps")
            .and_then(OrderedValue::as_array)
            .expect("steps");
        for (index, step) in steps.iter().enumerate() {
            let input = text(step, "input").as_bytes();
            let expected = step.get("expected").expect("expected");
            let result = processor.process(input);
            match text(expected, "kind") {
                "ok" => {
                    let output =
                        result.unwrap_or_else(|error| panic!("{name} step {index}: {error:?}"));
                    assert_eq!(
                        String::from_utf8_lossy(&output),
                        text(expected, "output"),
                        "{name} step {index}: output bytes"
                    );
                }
                "http_exception" => {
                    let error = result.expect_err(&format!("{name} step {index} should fail"));
                    assert_error(&error, expected);
                }
                other => panic!("unexpected kind {other}"),
            }
        }
        assert_eq!(
            processor.prompt_ids_emitted(),
            case.get("prompt_ids_emitted")
                .and_then(OrderedValue::as_bool)
                .expect("prompt_ids_emitted"),
            "{name}: prompt ids emitted"
        );
        assert_calls(
            &port.calls.borrow(),
            case.get("render_calls").expect("render_calls"),
            name,
        );
    }
}

#[test]
fn streaming_session_rollback_restores_derender_state() {
    let document = fixture();
    let session_document = document
        .get("streaming")
        .and_then(|streaming| streaming.get("session"))
        .expect("session section");
    let port = ScriptedRenderPort::new(results_for(session_document));
    let request_data = OrderedValue::object(vec![
        ("model".to_string(), OrderedValue::from("glm")),
        (
            "messages".to_string(),
            OrderedValue::Array(vec![OrderedValue::object(vec![
                ("role".to_string(), OrderedValue::from("user")),
                ("content".to_string(), OrderedValue::from("hi")),
            ])]),
        ),
    ]);
    let tokenized_requests = [tokenized(&[5, 6])];
    let mut session = StreamingRenderSession::new(
        &port,
        "/v1/chat/completions",
        "req-1",
        &request_data,
        &tokenized_requests,
        1,
        None,
    )
    .expect("session");
    let frame = document
        .get("streaming")
        .and_then(|streaming| streaming.get("processor_cases"))
        .and_then(OrderedValue::as_array)
        .and_then(|cases| cases.first())
        .and_then(|case| case.get("steps"))
        .and_then(OrderedValue::as_array)
        .and_then(|steps| steps.first())
        .map(|step| text(step, "input").as_bytes().to_vec())
        .expect("first frame");

    session.begin_attempt();
    let first = session
        .processor_mut(0)
        .expect("processor")
        .process(&frame)
        .expect("first attempt");
    session.rollback_attempt();
    let second = session
        .processor_mut(0)
        .expect("processor")
        .process(&frame)
        .expect("replay after rollback");
    session.commit_attempt();

    assert_eq!(
        String::from_utf8_lossy(&first),
        text(session_document, "first"),
        "first attempt output"
    );
    assert_eq!(
        String::from_utf8_lossy(&second),
        text(session_document, "after_rollback"),
        "rollback replay output"
    );
    assert_eq!(
        session.processors()[0].prompt_ids_emitted(),
        session_document
            .get("prompt_ids_emitted")
            .and_then(OrderedValue::as_bool)
            .expect("prompt ids emitted")
    );
    assert_calls(
        &port.calls.borrow(),
        session_document.get("render_calls").expect("render calls"),
        "session",
    );
}

#[test]
fn merge_derender_streams_matches_the_frozen_reference() {
    let document = fixture();
    let merge = document.get("merge").expect("merge section");
    let derender_results = merge
        .get("derender_results")
        .and_then(OrderedValue::as_array)
        .expect("derender results");
    let ports: Vec<ScriptedRenderPort> = derender_results
        .iter()
        .map(|results| {
            let scripted = results
                .as_array()
                .expect("per-stream results")
                .iter()
                .map(chunk_from)
                .collect::<Vec<_>>();
            ScriptedRenderPort::new(scripted)
        })
        .collect();

    let prompt_ids: Vec<Vec<i64>> = merge
        .get("prompt_token_ids")
        .and_then(OrderedValue::as_array)
        .expect("prompt ids")
        .iter()
        .map(|ids_value| {
            ids_value
                .as_array()
                .expect("prompt id list")
                .iter()
                .map(|item| item.as_i64().expect("token id"))
                .collect()
        })
        .collect();
    let model = OrderedValue::from(text(merge, "model"));
    let api = text(merge, "api");
    let request = merge
        .get("render_calls")
        .and_then(OrderedValue::as_array)
        .and_then(|clients| clients.first())
        .and_then(OrderedValue::as_array)
        .and_then(|calls| calls.first())
        .and_then(|call| call.get("payload"))
        .and_then(|payload| payload.get("chat_request"))
        .cloned()
        .expect("merge chat_request");
    let tokenized_requests: Vec<TokenizedRequest> =
        prompt_ids.iter().map(|ids| tokenized(ids)).collect();
    let mut processors: Vec<StreamingDerenderProcessor<'_>> = ports
        .iter()
        .enumerate()
        .map(|(index, port)| {
            StreamingDerenderProcessor::new(
                port,
                api,
                text(merge, "request_id"),
                &request,
                &tokenized_requests[index],
                i64::try_from(index).expect("index"),
                false,
                None,
            )
            .expect("merge processor")
        })
        .collect();

    let mut events = Vec::new();
    for event in merge
        .get("events")
        .and_then(OrderedValue::as_array)
        .expect("events")
    {
        let stream = usize::try_from(integer(event, "stream")).expect("stream index");
        let raw = text(event, "raw").as_bytes();
        match text(event, "event") {
            "chunk" => {
                let rendered = processors[stream]
                    .process(raw)
                    .expect("merge processor output");
                events.push(MergeEvent::Rendered(rendered));
            }
            "usage" => {
                let chunk = parse_stream_chunk_json(raw).expect("usage chunk");
                events.push(MergeEvent::Usage(chunk));
            }
            other => panic!("unexpected merge event {other}"),
        }
    }
    let config = MergeConfig {
        api,
        request_id: text(merge, "request_id"),
        model: Some(&model),
        prompt_token_ids: &prompt_ids,
        emit_prompt_token_ids: merge
            .get("emit_prompt_token_ids")
            .and_then(OrderedValue::as_bool)
            .expect("emit"),
    };
    let merged = merge_derender_events(events, &config).expect("merge");
    let expected = merge
        .get("outputs")
        .and_then(OrderedValue::as_array)
        .expect("outputs");
    assert_eq!(merged.len(), expected.len(), "merged output count");
    for (index, output) in merged.iter().enumerate() {
        assert_eq!(
            String::from_utf8_lossy(output),
            expected[index].as_str().expect("expected output"),
            "merged output {index}"
        );
    }
    let calls = merge
        .get("render_calls")
        .and_then(OrderedValue::as_array)
        .expect("render calls");
    for (index, port) in ports.iter().enumerate() {
        assert_calls(&port.calls.borrow(), &calls[index], "merge");
    }
}
