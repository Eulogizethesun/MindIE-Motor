// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shared vLLM token-only request selection and response handling.
//!
//! Ports `motor/coordinator/router/token_only.py`. Request metadata is reached
//! through [`TokenOnlyRequestInfo`] so the router crate never depends on the
//! Coordinator request class; Render-dependent helpers use [`RenderPort`].

use crate::adapters::pd_protocol::{
    self, Adapter, EngineLegSpec, EnginePhase, EngineProtocolError, EngineRequest,
    GenerationConstraint, KVTransferDescriptor,
};
use crate::json::OrderedValue;
use crate::render::api_spec::get_render_api_spec;
use crate::render::client::RenderPort;
use crate::render::models::{TokenizedRequest, TokenizerSource};
use crate::render::ports::TokenObfuscator;
use crate::render::response::{derender_response, DerenderFailure, DerenderResponseParams};
use crate::render::streaming::StreamingRenderSession;
use crate::upstream_error::UpstreamHttpError;

const TOKEN_ONLY_UNSUPPORTED_STATUS: [u16; 2] = [404, 501];

/// Request view consumed by the token-only helpers.
pub trait TokenOnlyRequestInfo {
    /// Entry API path (`/v1/chat/completions`, ...).
    fn effective_entry_api(&self) -> &str;
    /// Original client request body.
    fn req_data(&self) -> &OrderedValue;
    /// Tokenized prompts produced for this request.
    fn tokenized_requests(&self) -> &[TokenizedRequest];
    /// Client request id.
    fn req_id(&self) -> &str;
    /// Configured token obfuscator, if any.
    fn token_obfuscator(&self) -> Option<&dyn TokenObfuscator>;
}

/// Retry plan for one attempt replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryRequestPlan {
    /// Output tokens already cached by the engine.
    pub cached_output_tokens: i64,
    /// Prompt token ids replayed to the decoder.
    pub prompt_token_ids: Vec<i64>,
}

/// Return the ordered Render batch when the requested token-only path is supported.
#[must_use]
pub fn select_token_only_requests(
    info: &dyn TokenOnlyRequestInfo,
    render_client_present: bool,
    allow_streaming: bool,
    require_render_client: bool,
) -> Vec<TokenizedRequest> {
    let requests = info.tokenized_requests();
    if (require_render_client && !render_client_present) || requests.is_empty() {
        return Vec::new();
    }
    let Some(spec) = get_render_api_spec(info.effective_entry_api()) else {
        return Vec::new();
    };
    if requests
        .iter()
        .any(|item| item.tokenizer_source != TokenizerSource::Render)
    {
        return Vec::new();
    }
    if !spec.supports_prompt_batch && requests.len() != 1 {
        return Vec::new();
    }
    if info
        .req_data()
        .get("stream")
        .is_some_and(OrderedValue::is_truthy)
        && !allow_streaming
    {
        return Vec::new();
    }
    requests.to_vec()
}

/// Return original Render tokens or one replay prompt for the active attempt.
#[must_use]
pub fn token_only_requests_for_attempt(
    info: &dyn TokenOnlyRequestInfo,
    render_client_present: bool,
    allow_streaming: bool,
    retry_plan: Option<&RetryRequestPlan>,
    require_render_client: bool,
) -> Vec<TokenizedRequest> {
    let requests = select_token_only_requests(
        info,
        render_client_present,
        allow_streaming,
        require_render_client,
    );
    let Some(retry_plan) = retry_plan else {
        return requests;
    };
    if requests.is_empty() {
        return requests;
    }
    if requests.len() != 1 {
        return Vec::new();
    }

    let mut metadata = requests[0].metadata.clone();
    if let Some(sampling_params) = metadata
        .get_mut("sampling_params")
        .filter(|value| value.as_object().is_some())
    {
        if let Some(max_tokens) = sampling_params.get("max_tokens") {
            if let Some(max_tokens) = python_int(max_tokens) {
                sampling_params.insert(
                    "max_tokens",
                    OrderedValue::from(
                        max_tokens
                            .saturating_sub(retry_plan.cached_output_tokens)
                            .max(1),
                    ),
                );
            }
        }
    }
    let replay_prompt_token_ids = retry_plan.prompt_token_ids.clone();
    let engine_prompt_token_ids = match info.token_obfuscator() {
        Some(service) => service.obfuscate(&replay_prompt_token_ids).ok(),
        None => None,
    };
    match TokenizedRequest::new(
        replay_prompt_token_ids,
        engine_prompt_token_ids,
        requests[0].tokenizer_source,
        metadata,
    ) {
        Ok(request) => vec![request],
        Err(_) => Vec::new(),
    }
}

/// Create the request-scoped Derender state holder after Render tokenization.
///
/// # Errors
///
/// Returns the session's API/empty-batch refusal message.
pub fn build_streaming_render_session<'a>(
    info: &'a dyn TokenOnlyRequestInfo,
    render_client: Option<&'a dyn RenderPort>,
) -> Result<Option<StreamingRenderSession<'a>>, String> {
    let Some(render_client) = render_client else {
        return Ok(None);
    };
    let requests = select_token_only_requests(info, true, true, true);
    if requests.is_empty() {
        return Ok(None);
    }
    let choices_per_prompt = info
        .req_data()
        .get("n")
        .and_then(python_int)
        .unwrap_or(1)
        .max(1);
    StreamingRenderSession::new(
        render_client,
        info.effective_entry_api(),
        info.req_id(),
        info.req_data(),
        &requests,
        choices_per_prompt,
        info.token_obfuscator(),
    )
    .map(Some)
}

/// Return the indexed batch item, or the only item for a singular request.
#[must_use]
pub fn active_token_only_request(
    requests: &[TokenizedRequest],
    prompt_index: Option<usize>,
) -> Option<&TokenizedRequest> {
    match prompt_index {
        Some(index) => requests.get(index),
        None if requests.len() == 1 => requests.first(),
        None => None,
    }
}

/// Build a stable per-prompt engine request id.
#[must_use]
pub fn token_only_request_id(
    request_id: &str,
    prompt_index: Option<i64>,
    attempt_seq: Option<i64>,
    generation: Option<i64>,
) -> String {
    let mut request_id = request_id.to_string();
    if let Some(attempt_seq) = attempt_seq {
        request_id = format!("{request_id}#a{attempt_seq}");
    }
    if let Some(generation) = generation {
        request_id = format!("{request_id}#g{generation}");
    }
    if let Some(prompt_index) = prompt_index {
        request_id = format!("{request_id}#p{prompt_index}");
    }
    request_id
}

/// Split the optional attempt, generation and prompt suffixes from an id.
#[must_use]
pub fn parse_token_only_request_id(
    request_id: &str,
) -> (String, Option<i64>, Option<i64>, Option<i64>) {
    let mut remaining = request_id.to_string();
    let prompt_index = pop_numeric_suffix(&mut remaining, "#p");
    let generation = pop_numeric_suffix(&mut remaining, "#g");
    let attempt_seq = pop_numeric_suffix(&mut remaining, "#a");
    (remaining, attempt_seq, generation, prompt_index)
}

fn pop_numeric_suffix(remaining: &mut String, marker: &str) -> Option<i64> {
    let index = remaining.rfind(marker)?;
    let suffix = &remaining[index + marker.len()..];
    if suffix.is_empty() || !suffix.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    let value = suffix.parse::<i64>().ok()?;
    remaining.truncate(index);
    Some(value)
}

/// Build an ordered engine batch without exposing topology names to Render data.
///
/// # Errors
///
/// Forwards [`EngineProtocolError`] from the request builder.
pub fn build_token_only_batch<F>(
    adapter: Adapter,
    tokenized_requests: &[TokenizedRequest],
    leg_factory: F,
) -> Result<Vec<EngineRequest>, EngineProtocolError>
where
    F: Fn(usize) -> EngineLegSpec,
{
    tokenized_requests
        .iter()
        .enumerate()
        .map(|(index, tokenized)| {
            adapter.build_tokenized_request(
                tokenized.physical_prompt_token_ids(),
                &tokenized.metadata,
                &leg_factory(index),
            )
        })
        .collect()
}

/// Build a required KV descriptor without allowing an incomplete engine leg.
///
/// # Errors
///
/// Returns the reference `Missing kv_transfer_params` error when the params are
/// absent or an empty object.
pub fn require_kv_transfer(
    params: Option<&OrderedValue>,
    phase: EnginePhase,
) -> Result<KVTransferDescriptor, EngineProtocolError> {
    let Some(params) =
        params.filter(|value| value.as_object().is_some_and(|entries| !entries.is_empty()))
    else {
        return Err(EngineProtocolError {
            engine_type: "vllm".to_string(),
            phase: phase.as_str().to_string(),
            message: "Missing kv_transfer_params".to_string(),
        });
    };
    Ok(KVTransferDescriptor {
        params: params.clone(),
    })
}

/// Translate Trigger decode state into the shared token-only engine contract.
///
/// # Errors
///
/// Forwards [`EngineProtocolError`] from the request builder.
pub fn build_trigger_token_only_decode_request(
    adapter: Adapter,
    tokenized: &TokenizedRequest,
    context: &pd_protocol::LegContext,
    metaserver_url: &str,
    stream: bool,
) -> Result<EngineRequest, EngineProtocolError> {
    let kv_transfer = OrderedValue::object(vec![
        ("do_remote_decode".to_string(), OrderedValue::Bool(false)),
        ("do_remote_prefill".to_string(), OrderedValue::Bool(true)),
        ("metaserver".to_string(), OrderedValue::from(metaserver_url)),
    ]);
    adapter.build_tokenized_request(
        tokenized.physical_prompt_token_ids(),
        &tokenized.metadata,
        &EngineLegSpec {
            context: context.clone(),
            phase: EnginePhase::Decode,
            generation: GenerationConstraint {
                stream,
                ..GenerationConstraint::default()
            },
            kv_transfer: Some(KVTransferDescriptor {
                params: kv_transfer,
            }),
        },
    )
}

/// Translate a Trigger callback into the shared token-only engine contract.
///
/// # Errors
///
/// Forwards [`EngineProtocolError`] for non-object params or from the builder.
pub fn build_trigger_token_only_prefill_request(
    adapter: Adapter,
    tokenized: &TokenizedRequest,
    context: &pd_protocol::LegContext,
    kv_transfer_params: &OrderedValue,
) -> Result<EngineRequest, EngineProtocolError> {
    let Some(mut params) = kv_transfer_params
        .as_object()
        .map(<[(String, OrderedValue)]>::to_vec)
    else {
        return Err(EngineProtocolError {
            engine_type: "vllm".to_string(),
            phase: EnginePhase::Prefill.as_str().to_string(),
            message: "Missing kv_transfer_params".to_string(),
        });
    };
    params.retain(|(key, _)| key != "metaserver");
    let mut params = OrderedValue::object(params);
    params.insert("do_remote_decode", OrderedValue::Bool(true));
    params.insert("do_remote_prefill", OrderedValue::Bool(false));
    adapter.build_tokenized_request(
        tokenized.physical_prompt_token_ids(),
        &tokenized.metadata,
        &EngineLegSpec {
            context: context.clone(),
            phase: EnginePhase::Prefill,
            generation: GenerationConstraint {
                max_tokens: Some(1),
                min_tokens: Some(1),
                stream: false,
            },
            kv_transfer: Some(KVTransferDescriptor { params }),
        },
    )
}

/// Return whether the engine explicitly lacks the token-only endpoint.
#[must_use]
pub fn is_token_only_unsupported(error: &UpstreamHttpError) -> bool {
    TOKEN_ONLY_UNSUPPORTED_STATUS.contains(&error.status_code)
}

/// Run token-only first and replay natively only for an explicit unsupported response.
///
/// # Errors
///
/// Returns the engine error when the token-only attempt fails with anything
/// other than 404/501 or when fallback is disabled.
pub fn run_token_only_or_fallback<T, R, S, F>(
    token_only: Option<&T>,
    fallback: &T,
    mut send: S,
    mut on_unsupported: Option<F>,
    allow_fallback: bool,
) -> Result<(R, bool), UpstreamHttpError>
where
    S: FnMut(&T) -> Result<R, UpstreamHttpError>,
    F: FnMut(&UpstreamHttpError),
{
    let Some(token_only) = token_only else {
        return Ok((send(fallback)?, false));
    };
    match send(token_only) {
        Ok(result) => Ok((result, true)),
        Err(error) => {
            if !is_token_only_unsupported(&error) || !allow_fallback {
                return Err(error);
            }
            if let Some(callback) = on_unsupported.as_mut() {
                callback(&error);
            }
            Ok((send(fallback)?, false))
        }
    }
}

/// Idempotent readiness callbacks that fire once every stream is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseReadyCallbacks {
    stream_count: usize,
    ready: Vec<bool>,
    notified: bool,
}

impl ResponseReadyCallbacks {
    /// Build one callback per stream.
    ///
    /// # Errors
    ///
    /// Returns the reference `stream_count must be positive` message.
    pub fn new(stream_count: usize) -> Result<Self, String> {
        if stream_count == 0 {
            return Err("stream_count must be positive".to_string());
        }
        Ok(Self {
            stream_count,
            ready: vec![false; stream_count],
            notified: false,
        })
    }

    /// Mark one stream ready; returns whether this call fired the all-ready hook.
    ///
    /// # Errors
    ///
    /// Returns a message for an out-of-range index.
    pub fn mark_ready(&mut self, index: usize) -> Result<bool, String> {
        if index >= self.stream_count {
            return Err("stream index is out of range".to_string());
        }
        self.ready[index] = true;
        if self.ready.iter().all(|ready| *ready) && !self.notified {
            self.notified = true;
            return Ok(true);
        }
        Ok(false)
    }
}

/// Failure of [`finish_token_only_response`].
#[derive(Debug, Clone, PartialEq)]
pub enum FinishError {
    /// The Generate response violated the token-only contract.
    Engine(EngineProtocolError),
    /// Derender failed (HTTP-visible or structural).
    Derender(DerenderFailure),
    /// The native obfuscation SDK failed.
    Obfuscation(String),
}

/// Validate ordered Generate responses and convert them into one response.
///
/// # Errors
///
/// Returns [`FinishError`] for a protocol violation, derender failure or
/// obfuscation failure.
pub fn finish_token_only_response(
    render_client: &dyn RenderPort,
    info: &dyn TokenOnlyRequestInfo,
    generate_responses: &[OrderedValue],
) -> Result<OrderedValue, FinishError> {
    let adapter = Adapter::Vllm;
    let mut validated = Vec::with_capacity(generate_responses.len());
    for response in generate_responses {
        validated.push(
            adapter
                .validate_tokenized_decode_response(response)
                .map_err(FinishError::Engine)?,
        );
    }
    if let Some(obfuscator) = info.token_obfuscator() {
        validated = obfuscator
            .deobfuscate_generate_responses(&validated)
            .map_err(FinishError::Obfuscation)?;
    }
    let tokenized_requests = info.tokenized_requests();
    let model = info.req_data().get("model");
    derender_response(
        render_client,
        &DerenderResponseParams {
            api: info.effective_entry_api(),
            request_id: info.req_id(),
            model,
            tokenized_requests,
            request_data: info.req_data(),
            generate_responses: &validated,
        },
    )
    .map_err(FinishError::Derender)
}

/// Convert a JSON value the way Python `int(value)` would for the supported
/// scalars (bool is an int; strings may carry surrounding whitespace).
#[must_use]
pub fn python_int(value: &OrderedValue) -> Option<i64> {
    match value {
        OrderedValue::Bool(flag) => Some(i64::from(*flag)),
        OrderedValue::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64)),
        OrderedValue::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}
