// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shared response assembly and error mapping for token-only requests.
//!
//! Ports `motor/coordinator/render/response.py`. A Render-side failure never
//! enters engine retry logic: it becomes an `HTTPException` with the status the
//! reference chooses (400/422 echo, 504 timeout, 501 unsupported, 502 other).

use crate::json::OrderedValue;
use crate::render::client::{RenderClientError, RenderPort};
use crate::render::models::TokenizedRequest;

/// `HTTPException` raised by the render layer.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpError {
    /// Status code.
    pub status: u16,
    /// JSON body under `detail`.
    pub detail: OrderedValue,
}

impl HttpError {
    /// Render the `detail` value as text (logging / fixtures).
    #[must_use]
    pub fn detail_text(&self) -> String {
        match &self.detail {
            OrderedValue::String(value) => value.clone(),
            other => other.to_compact_string(),
        }
    }
}

/// Non-HTTP failure (programming error / unsupported API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeError {
    /// Message.
    pub message: String,
}

impl RuntimeError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// Failure of a Derender call.
#[derive(Debug, Clone, PartialEq)]
pub enum DerenderFailure {
    /// Client-visible HTTP error.
    Http(HttpError),
    /// Unsupported API or impossible request shape.
    Runtime(RuntimeError),
}

impl From<HttpError> for DerenderFailure {
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

/// Map a Render-side response failure without entering engine retry logic.
#[must_use]
pub fn derender_http_exception(error: &RenderClientError) -> HttpError {
    match error {
        RenderClientError::Request {
            status_code,
            detail,
            ..
        } => HttpError {
            status: *status_code,
            detail: detail.clone(),
        },
        RenderClientError::Timeout(_) => HttpError {
            status: 504,
            detail: OrderedValue::from(error.to_string()),
        },
        RenderClientError::Unsupported(_) => HttpError {
            status: 501,
            detail: OrderedValue::from(error.to_string()),
        },
        RenderClientError::Unavailable(_) | RenderClientError::InvalidResponse(_) => HttpError {
            status: 502,
            detail: OrderedValue::from(error.to_string()),
        },
    }
}

/// Inputs of one non-streaming Derender call.
#[derive(Debug, Clone, Copy)]
pub struct DerenderResponseParams<'a> {
    /// Entry API path.
    pub api: &'a str,
    /// Client request id.
    pub request_id: &'a str,
    /// Request model value (copied into the response).
    pub model: Option<&'a OrderedValue>,
    /// Render-tokenized prompts in request order.
    pub tokenized_requests: &'a [TokenizedRequest],
    /// Original request body.
    pub request_data: &'a OrderedValue,
    /// Ordered token-only Generate responses.
    pub generate_responses: &'a [OrderedValue],
}

/// Convert ordered token-only Generate responses into one OpenAI response.
///
/// # Errors
///
/// Returns a [`DerenderFailure`] for an unsupported API, a batch that cannot
/// satisfy the API shape, a missing `token_ids` field, or any Render-side
/// failure (mapped to an [`HttpError`]).
pub fn derender_response(
    render_client: &dyn RenderPort,
    params: &DerenderResponseParams<'_>,
) -> Result<OrderedValue, DerenderFailure> {
    let Some(spec) = crate::render::api_spec::get_render_api_spec(params.api) else {
        return Err(DerenderFailure::Runtime(RuntimeError::new(format!(
            "Unsupported Derender API: {}",
            params.api
        ))));
    };
    let prompt_token_ids: Vec<Vec<i64>> = params
        .tokenized_requests
        .iter()
        .map(|item| item.prompt_token_ids.clone())
        .collect();

    let (generate_payload, prompt_tokens, response_prompt_token_ids) = if spec.supports_prompt_batch
    {
        (
            OrderedValue::Array(params.generate_responses.to_vec()),
            OrderedValue::Array(
                prompt_token_ids
                    .iter()
                    .map(|ids| OrderedValue::from(i64::try_from(ids.len()).unwrap_or(i64::MAX)))
                    .collect(),
            ),
            OrderedValue::Array(
                prompt_token_ids
                    .iter()
                    .map(|ids| OrderedValue::Array(ids.iter().map(|id| (*id).into()).collect()))
                    .collect(),
            ),
        )
    } else {
        if prompt_token_ids.len() != 1 || params.generate_responses.len() != 1 {
            return Err(DerenderFailure::Runtime(RuntimeError::new(
                "Chat Derender requires exactly one prompt and GenerateResponse",
            )));
        }
        (
            params.generate_responses[0].clone(),
            OrderedValue::from(i64::try_from(prompt_token_ids[0].len()).unwrap_or(i64::MAX)),
            OrderedValue::Array(prompt_token_ids[0].iter().map(|id| (*id).into()).collect()),
        )
    };

    let payload = OrderedValue::object(vec![
        ("stream".to_string(), OrderedValue::Bool(false)),
        (
            "model".to_string(),
            params.model.cloned().unwrap_or(OrderedValue::Null),
        ),
        (spec.generate_payload_field.to_string(), generate_payload),
        ("prompt_tokens".to_string(), prompt_tokens),
        (
            spec.request_payload_field.to_string(),
            params.request_data.clone(),
        ),
    ]);

    let mut response = render_client
        .derender(params.api, &payload)
        .map_err(|error| DerenderFailure::Http(derender_http_exception(&error)))?;

    response.insert("id", OrderedValue::from(params.request_id));
    response.insert("prompt_token_ids", response_prompt_token_ids);

    let mut generated_choices: Vec<&OrderedValue> = Vec::new();
    for generate_response in params.generate_responses {
        if let Some(choices) = generate_response
            .get("choices")
            .and_then(OrderedValue::as_array)
        {
            generated_choices.extend(choices.iter());
        }
    }
    let response_choices = response
        .get("choices")
        .and_then(OrderedValue::as_array)
        .map(<[OrderedValue]>::to_vec)
        .unwrap_or_default();
    for index in 0..response_choices.len() {
        let Some(generated_choice) = generated_choices.get(index) else {
            continue;
        };
        let Some(token_ids) = generated_choice
            .get("token_ids")
            .and_then(OrderedValue::as_array)
        else {
            return Err(DerenderFailure::Runtime(RuntimeError::new(
                "Generate response choice is missing token_ids",
            )));
        };
        let token_ids = OrderedValue::Array(token_ids.to_vec());
        if let Some(target) = response
            .get_mut("choices")
            .and_then(OrderedValue::as_array_mut)
            .and_then(|choices| choices.get_mut(index))
            .and_then(OrderedValue::as_object_mut)
        {
            let mut replaced = false;
            for (key, value) in target.iter_mut() {
                if key == "token_ids" {
                    *value = token_ids.clone();
                    replaced = true;
                }
            }
            if !replaced {
                target.push(("token_ids".to_string(), token_ids));
            }
        }
    }
    Ok(response)
}
