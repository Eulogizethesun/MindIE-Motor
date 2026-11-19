// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p14: non-streaming Derender payload construction, response normalisation
//! and the Render error → HTTPException mapping.
//!
//! `fixtures/p14/render_normalization.json` records the reference payload and
//! final body for Chat and Completion batches, plus every error branch.

use std::cell::RefCell;
use std::path::PathBuf;

use motor_router::json::OrderedValue;
use motor_router::render::client::{RenderClientError, RenderPort};
use motor_router::render::models::{DerenderedStreamChunk, TokenizedRequest, TokenizerSource};
use motor_router::render::response::{
    derender_http_exception, derender_response, DerenderFailure, DerenderResponseParams,
};

fn fixture() -> OrderedValue {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p14/render_normalization.json");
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
fn derender_response_matches_the_frozen_reference() {
    let document = fixture();
    let response_section = document.get("response").expect("response section");
    for case in response_section
        .get("cases")
        .and_then(OrderedValue::as_array)
        .expect("response cases")
    {
        let name = text(case, "name");
        let fake_response = case.get("fake_response").filter(|value| !value.is_null());
        let error = case.get("error").filter(|value| !value.is_null());
        let reply = if let Some(error) = error {
            Err(render_error_from(error, text(case, "operation")))
        } else {
            Ok(fake_response.expect("fake response").clone())
        };
        let port = FakeRenderPort::new(None, Some(reply));
        let tokenized_requests = tokenized_list(case.get("tokenized").expect("tokenized"));
        let generate_responses: Vec<OrderedValue> = case
            .get("generate_responses")
            .and_then(OrderedValue::as_array)
            .expect("generate responses")
            .to_vec();
        let request_data = case.get("request_data").expect("request data");
        let model = case.get("model").cloned().unwrap_or(OrderedValue::Null);
        let result = derender_response(
            &port,
            &DerenderResponseParams {
                api: text(case, "api"),
                request_id: text(case, "request_id"),
                model: Some(&model),
                tokenized_requests: &tokenized_requests,
                request_data,
                generate_responses: &generate_responses,
            },
        );
        let expected = case.get("expected").expect("expected");
        match text(expected, "kind") {
            "ok" => {
                let value = result.expect("derender response");
                assert_eq!(
                    value.to_compact_string(),
                    expected.get("value").expect("value").to_compact_string(),
                    "{name}: response body"
                );
            }
            "http_exception" => {
                let DerenderFailure::Http(http) = result.expect_err(&format!("{name} should fail"))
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
                let DerenderFailure::Runtime(runtime) =
                    result.expect_err(&format!("{name} should fail"))
                else {
                    panic!("{name}: expected runtime error");
                };
                assert_eq!(
                    runtime.message,
                    text(expected, "message"),
                    "{name}: runtime message"
                );
            }
            other => panic!("unexpected kind {other}"),
        }
        assert_calls(
            &port.derender_calls.borrow(),
            case.get("calls").expect("calls"),
            name,
        );
    }

    for case in response_section
        .get("http_mapping")
        .and_then(OrderedValue::as_array)
        .expect("http mapping")
    {
        let error = match text(case, "name") {
            "request" => RenderClientError::request(
                "Derender",
                422,
                OrderedValue::object(vec![("detail".to_string(), OrderedValue::from("bad"))]),
            ),
            "timeout" => RenderClientError::Timeout("Derender request timed out".to_string()),
            "unsupported" => {
                RenderClientError::Unsupported("Derender returned HTTP 404".to_string())
            }
            "unavailable" => {
                RenderClientError::Unavailable("Derender returned HTTP 502".to_string())
            }
            "invalid" => RenderClientError::InvalidResponse(
                "Derender response contains invalid choices".to_string(),
            ),
            other => panic!("unknown mapping case {other}"),
        };
        let mapped = derender_http_exception(&error);
        assert_eq!(
            i64::from(mapped.status),
            optional_int(case, "status_code").expect("status"),
            "http mapping status"
        );
        assert_eq!(
            mapped.detail.to_compact_string(),
            case.get("detail").expect("detail").to_compact_string(),
            "http mapping detail"
        );
    }
}
