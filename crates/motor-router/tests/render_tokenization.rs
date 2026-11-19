// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p14: Render-first tokenization, context-budget clamping, local-tokenizer
//! fallback and sampling-param synchronisation.
//!
//! `fixtures/p14/render_tokenization.json` executes the frozen Python
//! reference for every case; the Rust side replays the same inputs and compares
//! tokenized results, Render request payloads, local-tokenizer calls and the
//! fail-closed obfuscation errors.

use std::cell::RefCell;
use std::path::PathBuf;

use motor_router::json::OrderedValue;
use motor_router::render::client::{RenderClientError, RenderPort};
use motor_router::render::models::{DerenderedStreamChunk, TokenizedRequest, TokenizerSource};
use motor_router::render::ports::{ImageObfuscator, LocalTokenizer, TokenObfuscator};
use motor_router::render::tokenization::{RenderSettings, TokenizationError, TokenizationService};

fn fixture() -> OrderedValue {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p14/render_tokenization.json");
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

fn render_error_from(document: &OrderedValue, operation: &str) -> RenderClientError {
    let name = text(document, "error");
    let message = text(document, "message");
    match name {
        "RenderRequestError" => RenderClientError::request(
            operation,
            u16::try_from(
                document
                    .get("status_code")
                    .and_then(OrderedValue::as_i64)
                    .expect("request status"),
            )
            .expect("status fits"),
            document
                .get("detail")
                .cloned()
                .unwrap_or(OrderedValue::Null),
        ),
        "RenderTimeoutError" => RenderClientError::Timeout(message.to_string()),
        "RenderUnsupportedError" => RenderClientError::Unsupported(message.to_string()),
        "RenderUnavailableError" => RenderClientError::Unavailable(message.to_string()),
        "RenderInvalidResponseError" => RenderClientError::InvalidResponse(message.to_string()),
        other => panic!("unknown render error {other}"),
    }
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

struct FixtureTokenizer {
    chat_result: Vec<i64>,
    encode_result: Vec<i64>,
    chat_error: bool,
    encode_error: bool,
    calls: RefCell<Vec<OrderedValue>>,
}

impl FixtureTokenizer {
    fn from_setup(setup: &OrderedValue) -> Self {
        let local = setup.get("local").expect("local setup");
        let read = |key: &str| -> Vec<i64> {
            local
                .get(key)
                .and_then(OrderedValue::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|id| id.as_i64().expect("token id"))
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            chat_result: read("chat_result"),
            encode_result: read("encode_result"),
            chat_error: local
                .get("chat_error")
                .is_some_and(|value| !value.is_null()),
            encode_error: local
                .get("encode_error")
                .is_some_and(|value| !value.is_null()),
            calls: RefCell::new(Vec::new()),
        }
    }
}

impl LocalTokenizer for FixtureTokenizer {
    fn apply_chat_template(
        &self,
        messages: &OrderedValue,
        tools: Option<&OrderedValue>,
        _req_data: &OrderedValue,
    ) -> Result<Vec<i64>, String> {
        self.calls.borrow_mut().push(OrderedValue::object(vec![
            ("op".to_string(), OrderedValue::from("chat")),
            ("messages".to_string(), messages.clone()),
            (
                "tools".to_string(),
                tools.cloned().unwrap_or(OrderedValue::Null),
            ),
        ]));
        if self.chat_error {
            return Err("boom".to_string());
        }
        Ok(self.chat_result.clone())
    }

    fn encode(&self, prompt: &str) -> Result<Vec<i64>, String> {
        self.calls.borrow_mut().push(OrderedValue::object(vec![
            ("op".to_string(), OrderedValue::from("encode")),
            ("prompt".to_string(), OrderedValue::from(prompt)),
        ]));
        if self.encode_error {
            return Err("boom".to_string());
        }
        Ok(self.encode_result.clone())
    }
}

struct DummyTokenizer;

impl LocalTokenizer for DummyTokenizer {
    fn apply_chat_template(
        &self,
        _messages: &OrderedValue,
        _tools: Option<&OrderedValue>,
        _req_data: &OrderedValue,
    ) -> Result<Vec<i64>, String> {
        Ok(vec![1])
    }

    fn encode(&self, _prompt: &str) -> Result<Vec<i64>, String> {
        Ok(vec![1])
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

struct MarkImageObfuscator;

impl ImageObfuscator for MarkImageObfuscator {
    fn obfuscate_render_features(&self, features: &mut OrderedValue) -> usize {
        features.insert("obfuscated", OrderedValue::Bool(true));
        0
    }
}

fn assert_calls(actual: &[(String, OrderedValue)], expected: &OrderedValue, label: &str) {
    let expected = expected.as_array().expect("calls");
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
                .or_else(|| expected[index].get("request"))
                .expect("payload")
                .to_compact_string(),
            "{label}: call {index} payload"
        );
    }
}

#[test]
fn tokenization_matches_the_frozen_reference() {
    let document = fixture();
    let obfuscator = ShiftObfuscator;
    let image = MarkImageObfuscator;
    for entry in document
        .get("tokenization")
        .and_then(OrderedValue::as_array)
        .expect("tokenization cases")
    {
        let name = text(entry, "name");
        let setup = entry.get("setup").expect("setup");
        let render_reply = setup
            .get("render_result")
            .filter(|value| !value.is_null())
            .map(|result| Ok(tokenized_list(result)))
            .or_else(|| {
                setup
                    .get("render_error")
                    .filter(|value| !value.is_null())
                    .map(|error| Err(render_error_from(error, "Render")))
            });
        let client_present = setup
            .get("render_client_present")
            .and_then(OrderedValue::as_bool)
            .expect("client present");
        let port = FakeRenderPort::new(render_reply, None);
        let local = FixtureTokenizer::from_setup(setup);
        let obfuscation = setup
            .get("obfuscation")
            .and_then(OrderedValue::as_bool)
            .expect("obfuscation");
        let image_obfuscation = setup
            .get("image_obfuscation")
            .and_then(OrderedValue::as_bool)
            .expect("image obfuscation");
        let service = TokenizationService::new(
            RenderSettings {
                enable: entry
                    .get("enable")
                    .and_then(OrderedValue::as_bool)
                    .expect("enable"),
                context_budget_enabled: text(entry, "context_budget") == "on",
            },
            if client_present {
                Some(&port as &dyn RenderPort)
            } else {
                None
            },
            &local,
            if obfuscation {
                Some(&obfuscator as &dyn TokenObfuscator)
            } else {
                None
            },
            if image_obfuscation {
                Some(&image as &dyn ImageObfuscator)
            } else {
                None
            },
        );
        let mut request = entry.get("request").expect("request").clone();
        let result = service.tokenize("req-1", text(entry, "api"), &mut request);
        let expected = entry.get("expected").expect("expected");
        match text(expected, "kind") {
            "ok" => {
                let expected_tokenized = expected.get("tokenized").expect("tokenized");
                match result {
                    Ok(Some(items)) => assert_eq!(
                        tokenized_documents(&items).to_compact_string(),
                        expected_tokenized.to_compact_string(),
                        "{name}: tokenized results"
                    ),
                    Ok(None) => assert!(
                        expected_tokenized.is_null(),
                        "{name}: expected token metadata"
                    ),
                    Err(error) => panic!("{name}: unexpected error {error:?}"),
                }
            }
            "http_exception" => {
                let TokenizationError::Http(http) =
                    result.expect_err(&format!("{name} should fail"))
                else {
                    panic!("{name}: expected HTTP error");
                };
                assert_eq!(
                    i64::from(http.status),
                    optional_int(expected, "status_code").expect("status"),
                    "{name}: status"
                );
                assert_eq!(
                    http.detail.to_compact_string(),
                    expected.get("detail").expect("detail").to_compact_string(),
                    "{name}: detail"
                );
            }
            "error" => {
                let error = result.expect_err(&format!("{name} should fail"));
                let (actual_name, actual_message) = match &error {
                    TokenizationError::TokenObfuscationRequired => (
                        "TokenObfuscationError",
                        "Render is required for token-obfuscated inference".to_string(),
                    ),
                    TokenizationError::ImageObfuscationRequired => (
                        "ImageObfuscationError",
                        "Render is required for image-obfuscated inference".to_string(),
                    ),
                    TokenizationError::Obfuscation(message) => {
                        ("TokenObfuscationError", message.clone())
                    }
                    TokenizationError::Http(http) => panic!("{name}: unexpected HTTP {http:?}"),
                };
                assert_eq!(actual_name, text(expected, "error"), "{name}: error class");
                assert_eq!(
                    actual_message,
                    text(expected, "message"),
                    "{name}: error message"
                );
            }
            other => panic!("unexpected kind {other}"),
        }
        assert_eq!(
            request.to_compact_string(),
            entry
                .get("request_after")
                .expect("request after")
                .to_compact_string(),
            "{name}: request mutation"
        );
        assert_eq!(
            OrderedValue::Array(local.calls.borrow().iter().cloned().collect()).to_compact_string(),
            entry
                .get("local_calls")
                .expect("local calls")
                .to_compact_string(),
            "{name}: local tokenizer calls"
        );
        assert_calls(
            &port.render_calls.borrow(),
            entry.get("render_calls").expect("render calls"),
            name,
        );
    }
}

#[test]
fn sampling_param_sync_matches_the_frozen_reference() {
    let document = fixture();
    let obfuscator = ShiftObfuscator;
    let dummy = DummyTokenizer;
    for entry in document
        .get("sync_sampling")
        .and_then(OrderedValue::as_array)
        .expect("sync cases")
    {
        let name = text(entry, "name");
        let obfuscation = entry
            .get("obfuscation")
            .and_then(OrderedValue::as_bool)
            .expect("obfuscation");
        let service = TokenizationService::new(
            RenderSettings::default(),
            None,
            &dummy,
            if obfuscation {
                Some(&obfuscator as &dyn TokenObfuscator)
            } else {
                None
            },
            None,
        );
        let mut results = vec![TokenizedRequest {
            prompt_token_ids: vec![1, 2],
            engine_prompt_token_ids: None,
            tokenizer_source: TokenizerSource::Render,
            metadata: OrderedValue::object(vec![(
                "sampling_params".to_string(),
                entry
                    .get("sampling_params")
                    .expect("sampling params")
                    .clone(),
            )]),
        }];
        service.sync_sampling_params(entry.get("request").expect("request"), &mut results);
        assert_eq!(
            tokenized_documents(&results).to_compact_string(),
            entry.get("expected").expect("expected").to_compact_string(),
            "{name}: sampling params"
        );
    }
}
