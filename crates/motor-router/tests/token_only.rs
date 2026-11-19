// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p14: token-only request selection, attempt replay, per-prompt engine ids,
//! readiness callbacks and ordered GenerateResponse finishing.
//!
//! `fixtures/p14/token_only.json` records the reference selection decision,
//! replay budget, id round-trips and unsupported-status classifier.

use std::cell::RefCell;
use std::path::PathBuf;

use motor_router::json::OrderedValue;
use motor_router::render::client::{RenderClientError, RenderPort};
use motor_router::render::models::{DerenderedStreamChunk, TokenizedRequest, TokenizerSource};
use motor_router::render::ports::TokenObfuscator;
use motor_router::token_only::{
    parse_token_only_request_id, select_token_only_requests, token_only_request_id,
    token_only_requests_for_attempt, FinishError, ResponseReadyCallbacks, RetryRequestPlan,
    TokenOnlyRequestInfo,
};
use motor_router::upstream_error::UpstreamHttpError;

fn fixture() -> OrderedValue {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p14/token_only.json");
    let bytes = std::fs::read(path).expect("read render fixture");
    OrderedValue::from_slice(&bytes).expect("parse render fixture")
}

fn text<'a>(value: &'a OrderedValue, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(OrderedValue::as_str)
        .unwrap_or_else(|| panic!("missing string field {key}"))
}

fn optional_int(value: &OrderedValue, key: &str) -> Option<i64> {
    value.get(key).and_then(OrderedValue::as_i64)
}

fn tokenized_document(item: &TokenizedRequest) -> OrderedValue {
    OrderedValue::object(vec![
        (
            "prompt_token_ids".to_string(),
            OrderedValue::Array(
                item.prompt_token_ids
                    .iter()
                    .map(|id| (*id).into())
                    .collect(),
            ),
        ),
        (
            "engine_prompt_token_ids".to_string(),
            item.engine_prompt_token_ids
                .as_ref()
                .map_or(OrderedValue::Null, |ids| {
                    OrderedValue::Array(ids.iter().map(|id| (*id).into()).collect())
                }),
        ),
        (
            "tokenizer_source".to_string(),
            OrderedValue::from(item.tokenizer_source.as_str()),
        ),
        ("metadata".to_string(), item.metadata.clone()),
    ])
}

fn tokenized_documents(items: &[TokenizedRequest]) -> OrderedValue {
    OrderedValue::Array(items.iter().map(tokenized_document).collect())
}

fn tokenized_from(value: &OrderedValue) -> TokenizedRequest {
    let prompt_token_ids = value
        .get("prompt_token_ids")
        .and_then(OrderedValue::as_array)
        .expect("prompt ids")
        .iter()
        .map(|id| id.as_i64().expect("token id"))
        .collect();
    let engine_prompt_token_ids = value
        .get("engine_prompt_token_ids")
        .filter(|ids| !ids.is_null())
        .map(|ids| {
            ids.as_array()
                .expect("engine ids")
                .iter()
                .map(|id| id.as_i64().expect("token id"))
                .collect()
        });
    let source = match text(value, "tokenizer_source") {
        "render" => TokenizerSource::Render,
        "local" => TokenizerSource::Local,
        other => panic!("unknown tokenizer source {other}"),
    };
    TokenizedRequest {
        prompt_token_ids,
        engine_prompt_token_ids,
        tokenizer_source: source,
        metadata: value.get("metadata").expect("metadata").clone(),
    }
}

fn tokenized_list(value: &OrderedValue) -> Vec<TokenizedRequest> {
    value
        .as_array()
        .expect("tokenized array")
        .iter()
        .map(tokenized_from)
        .collect()
}

struct FakeRenderPort {
    render_reply: RefCell<Option<Result<Vec<TokenizedRequest>, RenderClientError>>>,
    derender_reply: RefCell<Option<Result<OrderedValue, RenderClientError>>>,
    render_calls: RefCell<Vec<(String, OrderedValue)>>,
    derender_calls: RefCell<Vec<(String, OrderedValue)>>,
}

impl FakeRenderPort {
    fn new(
        render_reply: Option<Result<Vec<TokenizedRequest>, RenderClientError>>,
        derender_reply: Option<Result<OrderedValue, RenderClientError>>,
    ) -> Self {
        Self {
            render_reply: RefCell::new(render_reply),
            derender_reply: RefCell::new(derender_reply),
            render_calls: RefCell::new(Vec::new()),
            derender_calls: RefCell::new(Vec::new()),
        }
    }
}

impl RenderPort for FakeRenderPort {
    fn render(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<Vec<TokenizedRequest>, RenderClientError> {
        self.render_calls
            .borrow_mut()
            .push((api.to_string(), request.clone()));
        self.render_reply
            .borrow_mut()
            .take()
            .expect("scripted render reply")
    }

    fn derender(
        &self,
        api: &str,
        request: &OrderedValue,
    ) -> Result<OrderedValue, RenderClientError> {
        self.derender_calls
            .borrow_mut()
            .push((api.to_string(), request.clone()));
        self.derender_reply
            .borrow_mut()
            .take()
            .expect("scripted derender reply")
    }

    fn derender_stream_chunk(
        &self,
        _api: &str,
        _request: &OrderedValue,
    ) -> Result<DerenderedStreamChunk, RenderClientError> {
        unreachable!("tokenization tests never stream")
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

struct TestInfo {
    api: String,
    request: OrderedValue,
    requests: Vec<TokenizedRequest>,
    obfuscator: Option<ShiftObfuscator>,
}

impl TestInfo {
    fn from_document(document: &OrderedValue) -> Self {
        let obfuscator = document
            .get("obfuscator")
            .and_then(OrderedValue::as_bool)
            .unwrap_or(false);
        Self {
            api: text(document, "api").to_string(),
            request: document.get("request").expect("request").clone(),
            requests: tokenized_list(document.get("requests").expect("requests")),
            obfuscator: if obfuscator {
                Some(ShiftObfuscator)
            } else {
                None
            },
        }
    }
}

impl TokenOnlyRequestInfo for TestInfo {
    fn effective_entry_api(&self) -> &str {
        &self.api
    }

    fn req_data(&self) -> &OrderedValue {
        &self.request
    }

    fn tokenized_requests(&self) -> &[TokenizedRequest] {
        &self.requests
    }

    fn req_id(&self) -> &str {
        "req-1"
    }

    fn token_obfuscator(&self) -> Option<&dyn TokenObfuscator> {
        self.obfuscator
            .as_ref()
            .map(|service| service as &dyn TokenObfuscator)
    }
}

#[test]
fn token_only_selection_and_ids_match_the_frozen_reference() {
    let document = fixture();
    let token_only = document.get("token_only").expect("token only section");
    for case in token_only
        .get("select")
        .and_then(OrderedValue::as_array)
        .expect("select cases")
    {
        let info = TestInfo::from_document(case.get("info").expect("info"));
        let selected = select_token_only_requests(
            &info,
            case.get("render_client_present")
                .and_then(OrderedValue::as_bool)
                .expect("present"),
            case.get("allow_streaming")
                .and_then(OrderedValue::as_bool)
                .expect("allow streaming"),
            case.get("require_render_client")
                .and_then(OrderedValue::as_bool)
                .expect("require"),
        );
        assert_eq!(
            tokenized_documents(&selected).to_compact_string(),
            case.get("expected").expect("expected").to_compact_string(),
            "{}: selection",
            text(case, "name")
        );
    }

    for case in token_only
        .get("retry")
        .and_then(OrderedValue::as_array)
        .expect("retry cases")
    {
        let info = TestInfo::from_document(case.get("info").expect("info"));
        let plan = RetryRequestPlan {
            cached_output_tokens: optional_int(case, "cached_output_tokens").expect("cached"),
            prompt_token_ids: case
                .get("prompt_token_ids")
                .and_then(OrderedValue::as_array)
                .expect("prompt ids")
                .iter()
                .map(|id| id.as_i64().expect("token id"))
                .collect(),
        };
        let replayed = token_only_requests_for_attempt(&info, true, false, Some(&plan), true);
        assert_eq!(
            tokenized_documents(&replayed).to_compact_string(),
            case.get("expected").expect("expected").to_compact_string(),
            "{}: retry",
            text(case, "name")
        );
    }

    for case in token_only
        .get("request_ids")
        .and_then(OrderedValue::as_array)
        .expect("request id cases")
    {
        let actual = token_only_request_id(
            text(case, "request_id"),
            optional_int(case, "prompt_index"),
            optional_int(case, "attempt_seq"),
            optional_int(case, "generation"),
        );
        assert_eq!(actual, text(case, "expected"), "request id");
    }

    for case in token_only
        .get("parse_ids")
        .and_then(OrderedValue::as_array)
        .expect("parse id cases")
    {
        let (body, attempt_seq, generation, prompt_index) =
            parse_token_only_request_id(text(case, "input"));
        let expected = case.get("expected").expect("expected");
        assert_eq!(body, text(expected, "request_id"), "parse body");
        assert_eq!(
            attempt_seq,
            optional_int(expected, "attempt_seq"),
            "parse attempt"
        );
        assert_eq!(
            generation,
            optional_int(expected, "generation"),
            "parse generation"
        );
        assert_eq!(
            prompt_index,
            optional_int(expected, "prompt_index"),
            "parse prompt"
        );
    }

    let ready = token_only.get("response_ready").expect("response ready");
    let mut callbacks = ResponseReadyCallbacks::new(3).expect("callbacks");
    let marks = ready
        .get("marks")
        .and_then(OrderedValue::as_array)
        .expect("marks");
    let expected = ready
        .get("expected")
        .and_then(OrderedValue::as_array)
        .expect("expected");
    let mut fired = 0_i64;
    for (index, mark) in marks.iter().enumerate() {
        let mark = usize::try_from(mark.as_i64().expect("mark")).expect("mark");
        let fired_now = callbacks.mark_ready(mark).expect("mark ready");
        assert_eq!(
            fired_now,
            expected[index].as_bool().expect("expected flag"),
            "ready mark {index}"
        );
        fired += i64::from(fired_now);
    }
    assert_eq!(
        fired,
        optional_int(ready, "fired").expect("fired"),
        "fired count"
    );

    for case in token_only
        .get("unsupported")
        .and_then(OrderedValue::as_array)
        .expect("unsupported cases")
    {
        let error = UpstreamHttpError {
            status_code: u16::try_from(optional_int(case, "status_code").expect("status"))
                .expect("status fits"),
            body: Vec::new(),
            headers: std::collections::BTreeMap::new(),
            phase: "stream".to_string(),
            truncated: false,
        };
        assert_eq!(
            motor_router::token_only::is_token_only_unsupported(&error),
            case.get("expected")
                .and_then(OrderedValue::as_bool)
                .expect("expected"),
            "unsupported status"
        );
    }
}

#[test]
fn finish_token_only_response_validates_and_derenders() {
    let port = FakeRenderPort::new(
        None,
        Some(Ok(OrderedValue::object(vec![(
            "choices".to_string(),
            OrderedValue::Array(vec![OrderedValue::object(vec![(
                "index".to_string(),
                OrderedValue::from(0_i64),
            )])]),
        )]))),
    );
    let info = TestInfo {
        api: "/v1/chat/completions".to_string(),
        request: OrderedValue::object(vec![
            ("model".to_string(), OrderedValue::from("glm")),
            ("messages".to_string(), OrderedValue::Array(Vec::new())),
        ]),
        requests: vec![TokenizedRequest {
            prompt_token_ids: vec![5, 6],
            engine_prompt_token_ids: None,
            tokenizer_source: TokenizerSource::Render,
            metadata: OrderedValue::empty_object(),
        }],
        obfuscator: Some(ShiftObfuscator),
    };
    let generate_responses = [OrderedValue::object(vec![(
        "choices".to_string(),
        OrderedValue::Array(vec![OrderedValue::object(vec![
            ("index".to_string(), OrderedValue::from(0_i64)),
            (
                "token_ids".to_string(),
                OrderedValue::Array(vec![OrderedValue::from(111_i64)]),
            ),
        ])]),
    )])];
    let result =
        motor_router::token_only::finish_token_only_response(&port, &info, &generate_responses);
    match result {
        Ok(value) => {
            assert_eq!(
                value
                    .get("prompt_token_ids")
                    .expect("prompt ids")
                    .to_compact_string(),
                "[5,6]"
            );
        }
        Err(FinishError::Engine(error)) => panic!("unexpected engine error {error}"),
        Err(FinishError::Derender(error)) => panic!("unexpected derender error {error:?}"),
        Err(FinishError::Obfuscation(error)) => panic!("unexpected obfuscation error {error}"),
    }
}
