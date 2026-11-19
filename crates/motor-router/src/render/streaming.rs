// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Stateful client-side orchestration for stateless streaming Derender calls.
//!
//! Ports `motor/coordinator/render/streaming_response.py`. The reference fans
//! several async engine streams into one queue; the port keeps the same byte
//! contract but takes the queue order as an explicit event list, so a replay is
//! deterministic. Per-choice Derender state and the attempt snapshot live in the
//! same places as in the reference.

use std::collections::BTreeMap;

use crate::adapters::stream::{encode_stream_chunk_bytes, parse_stream_chunk_json};
use crate::json::OrderedValue;
use crate::render::api_spec::get_render_api_spec;
use crate::render::client::{RenderClientError, RenderPort};
use crate::render::models::TokenizedRequest;
use crate::render::ports::TokenObfuscator;
use crate::render::response::{derender_http_exception, HttpError};

const SSE_TEMPLATE: &[u8] = b"data: {}\n\n";
const CREATE_KEYS: [&str; 3] = ["created", "usage", "system_fingerprint"];
const USAGE_METADATA_KEYS: [&str; 2] = ["created", "system_fingerprint"];

/// Failure of one streaming Derender step.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamingError {
    /// Client-visible HTTP error (Render client failure).
    Http(HttpError),
    /// The native token-obfuscation SDK failed; the enclosing scope maps it.
    Obfuscation(String),
}

impl From<HttpError> for StreamingError {
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

/// Mutable Derender state at an attempt boundary.
pub type ProcessorSnapshot = (BTreeMap<i64, OrderedValue>, bool);

/// Convert Generate SSE chunks to OpenAI SSE while carrying state per choice.
pub struct StreamingDerenderProcessor<'a> {
    render_client: &'a dyn RenderPort,
    api: String,
    request_id: String,
    request_data: OrderedValue,
    request_payload_field: &'static str,
    prompt_token_ids: Vec<i64>,
    states: BTreeMap<i64, OrderedValue>,
    choice_index_offset: i64,
    emit_prompt_token_ids: bool,
    prompt_ids_emitted: bool,
    obfuscation_service: Option<&'a dyn TokenObfuscator>,
}

impl<'a> StreamingDerenderProcessor<'a> {
    /// Build a processor for one logical prompt stream.
    ///
    /// # Errors
    ///
    /// Returns a message when the API has no Render/Derender contract.
    ///
    /// The parameter list mirrors the reference constructor one-for-one; a
    /// config struct would only hide which fields become carried state.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        render_client: &'a dyn RenderPort,
        api: &str,
        request_id: &str,
        request_data: &OrderedValue,
        tokenized_request: &TokenizedRequest,
        choice_index_offset: i64,
        emit_prompt_token_ids: bool,
        obfuscation_service: Option<&'a dyn TokenObfuscator>,
    ) -> Result<Self, String> {
        let Some(spec) = get_render_api_spec(api) else {
            return Err(format!("Unsupported streaming Derender API: {api}"));
        };
        Ok(Self {
            render_client,
            api: spec.api.to_string(),
            request_id: request_id.to_string(),
            request_data: request_data.clone(),
            request_payload_field: spec.request_payload_field,
            prompt_token_ids: tokenized_request.prompt_token_ids.clone(),
            states: BTreeMap::new(),
            choice_index_offset,
            emit_prompt_token_ids,
            prompt_ids_emitted: false,
            obfuscation_service,
        })
    }

    /// Process one complete upstream SSE frame.
    ///
    /// # Errors
    ///
    /// Returns [`StreamingError::Http`] for an invalid Generate chunk or a
    /// Render failure, and [`StreamingError::Obfuscation`] when the native
    /// token permutation fails.
    pub fn process(&mut self, raw_chunk: &[u8]) -> Result<Vec<u8>, StreamingError> {
        self.process_inner(raw_chunk)
    }

    /// Capture mutable Derender state at an attempt boundary.
    #[must_use]
    pub fn snapshot(&self) -> ProcessorSnapshot {
        (self.states.clone(), self.prompt_ids_emitted)
    }

    /// Whether `prompt_token_ids` has already been emitted on this stream.
    #[must_use]
    pub fn prompt_ids_emitted(&self) -> bool {
        self.prompt_ids_emitted
    }

    /// Restore state when an attempt fails before the response is committed.
    pub fn restore(&mut self, snapshot: &ProcessorSnapshot) {
        self.states = snapshot.0.clone();
        self.prompt_ids_emitted = snapshot.1;
    }

    fn process_inner(&mut self, raw_chunk: &[u8]) -> Result<Vec<u8>, StreamingError> {
        let Some(mut generate_chunk) = parse_stream_chunk_json(raw_chunk) else {
            if raw_chunk.windows(6).any(|window| window == b"[DONE]") {
                return Ok(raw_chunk.to_vec());
            }
            return Err(invalid_response("Generate stream chunk is not valid JSON"));
        };

        let Some(choices) = generate_chunk
            .get("choices")
            .and_then(OrderedValue::as_array)
        else {
            return Err(invalid_response(
                "Generate stream chunk contains invalid choices",
            ));
        };
        if choices.is_empty() {
            return Ok(self.usage_chunk(raw_chunk, &generate_chunk));
        }
        if let Some(service) = self.obfuscation_service {
            let restored = service
                .deobfuscate_generate_responses(std::slice::from_ref(&generate_chunk))
                .map_err(StreamingError::Obfuscation)?;
            generate_chunk = restored.into_iter().next().ok_or_else(|| {
                StreamingError::Obfuscation("empty deobfuscation result".to_string())
            })?;
        }

        let Some(choices) = generate_chunk
            .get("choices")
            .and_then(OrderedValue::as_array)
        else {
            return Err(invalid_response(
                "Generate stream chunk contains invalid choices",
            ));
        };
        if choices.len() != 1 || choices[0].as_object().is_none() {
            return Err(invalid_response(
                "Streaming Derender requires exactly one choice per chunk",
            ));
        }
        let generate_choice = choices[0].clone();
        let Some(choice_index) = generate_choice
            .get("index")
            .map_or(Some(0), OrderedValue::as_i64)
        else {
            return Err(invalid_response(
                "Generate stream chunk contains invalid choice index",
            ));
        };
        if choice_index < 0 {
            return Err(invalid_response(
                "Generate stream chunk contains invalid choice index",
            ));
        }

        let payload = OrderedValue::object(vec![
            ("stream".to_string(), OrderedValue::Bool(true)),
            (
                "model".to_string(),
                self.request_data
                    .get("model")
                    .cloned()
                    .unwrap_or(OrderedValue::Null),
            ),
            ("generate_chunk".to_string(), generate_chunk.clone()),
            (
                "stream_state".to_string(),
                self.states
                    .get(&choice_index)
                    .cloned()
                    .unwrap_or(OrderedValue::Null),
            ),
            (
                "prompt_token_ids".to_string(),
                OrderedValue::Array(
                    self.prompt_token_ids
                        .iter()
                        .map(|id| (*id).into())
                        .collect(),
                ),
            ),
            (
                "prompt_tokens".to_string(),
                OrderedValue::from(i64::try_from(self.prompt_token_ids.len()).unwrap_or(i64::MAX)),
            ),
            (
                self.request_payload_field.to_string(),
                self.request_data.clone(),
            ),
        ]);

        let result = self
            .render_client
            .derender_stream_chunk(&self.api, &payload)
            .map_err(|error| StreamingError::Http(derender_http_exception(&error)))?;
        self.states.insert(choice_index, result.stream_state);
        let mut chunk = result.chunk;
        chunk.insert("id", OrderedValue::from(self.request_id.clone()));
        inject_token_ids(&mut chunk, &generate_choice, choice_index);
        remap_choice_indices(&mut chunk, self.choice_index_offset);
        if self.emit_prompt_token_ids && !self.prompt_ids_emitted {
            chunk.insert(
                "prompt_token_ids",
                OrderedValue::Array(
                    self.prompt_token_ids
                        .iter()
                        .map(|id| (*id).into())
                        .collect(),
                ),
            );
            self.prompt_ids_emitted = true;
        }
        Ok(encode_stream_chunk_bytes(SSE_TEMPLATE, &chunk))
    }

    fn usage_chunk(&self, raw_chunk: &[u8], generate_chunk: &OrderedValue) -> Vec<u8> {
        let mut chunk = OrderedValue::empty_object();
        for key in CREATE_KEYS {
            if let Some(value) = generate_chunk.get(key) {
                chunk.insert(key, value.clone());
            }
        }
        chunk.insert("id", OrderedValue::from(self.request_id.clone()));
        chunk.insert("object", OrderedValue::from(self.object_name()));
        chunk.insert(
            "model",
            self.request_data
                .get("model")
                .cloned()
                .unwrap_or(OrderedValue::Null),
        );
        chunk.insert("choices", OrderedValue::Array(Vec::new()));
        encode_stream_chunk_bytes(raw_chunk, &chunk)
    }

    fn object_name(&self) -> &'static str {
        if self.api.contains("chat") {
            "chat.completion.chunk"
        } else {
            "text_completion"
        }
    }
}

fn invalid_response(message: &str) -> StreamingError {
    StreamingError::Http(derender_http_exception(
        &RenderClientError::InvalidResponse(message.to_string()),
    ))
}

fn inject_token_ids(chunk: &mut OrderedValue, generate_choice: &OrderedValue, choice_index: i64) {
    let Some(token_ids) = generate_choice
        .get("token_ids")
        .and_then(OrderedValue::as_array)
    else {
        return;
    };
    let token_ids = OrderedValue::Array(token_ids.to_vec());
    let Some(choices) = chunk
        .get_mut("choices")
        .and_then(OrderedValue::as_array_mut)
    else {
        return;
    };
    for choice in choices.iter_mut() {
        if choice.as_object().is_none() {
            continue;
        }
        let index = choice.get("index").map_or(Some(0), OrderedValue::as_i64);
        if index == Some(choice_index) {
            choice.insert("token_ids", token_ids.clone());
            return;
        }
    }
}

fn remap_choice_indices(chunk: &mut OrderedValue, offset: i64) {
    let Some(choices) = chunk
        .get_mut("choices")
        .and_then(OrderedValue::as_array_mut)
    else {
        return;
    };
    for choice in choices.iter_mut() {
        if choice.as_object().is_none() {
            continue;
        }
        let index = choice.get("index").map_or(Some(0), OrderedValue::as_i64);
        if let Some(index) = index {
            choice.insert("index", OrderedValue::from(offset.saturating_add(index)));
        }
    }
}

/// Own Derender state for every logical stream across engine attempts.
pub struct StreamingRenderSession<'a> {
    processors: Vec<StreamingDerenderProcessor<'a>>,
    attempt_snapshot: Option<Vec<ProcessorSnapshot>>,
}

impl<'a> StreamingRenderSession<'a> {
    /// Build one processor per Render prompt.
    ///
    /// # Errors
    ///
    /// Returns a message for an empty prompt batch or an unsupported API.
    pub fn new(
        render_client: &'a dyn RenderPort,
        api: &str,
        request_id: &str,
        request_data: &OrderedValue,
        tokenized_requests: &[TokenizedRequest],
        choices_per_prompt: i64,
        obfuscation_service: Option<&'a dyn TokenObfuscator>,
    ) -> Result<Self, String> {
        if tokenized_requests.is_empty() {
            return Err("Streaming Render session requires tokenized requests".to_string());
        }
        let choices_per_prompt = choices_per_prompt.max(1);
        let emit_prompt_token_ids = tokenized_requests.len() == 1;
        let mut processors = Vec::with_capacity(tokenized_requests.len());
        for (index, tokenized) in tokenized_requests.iter().enumerate() {
            let offset = i64::try_from(index)
                .unwrap_or(i64::MAX)
                .saturating_mul(choices_per_prompt);
            processors.push(StreamingDerenderProcessor::new(
                render_client,
                api,
                request_id,
                request_data,
                tokenized,
                offset,
                emit_prompt_token_ids,
                obfuscation_service,
            )?);
        }
        Ok(Self {
            processors,
            attempt_snapshot: None,
        })
    }

    /// Snapshot state before an engine attempt starts producing chunks.
    pub fn begin_attempt(&mut self) {
        self.attempt_snapshot = Some(
            self.processors
                .iter()
                .map(StreamingDerenderProcessor::snapshot)
                .collect(),
        );
    }

    /// Keep state produced by a successful or client-visible attempt.
    pub fn commit_attempt(&mut self) {
        self.attempt_snapshot = None;
    }

    /// Discard Derender progress that was never committed to the client.
    pub fn rollback_attempt(&mut self) {
        if let Some(snapshots) = self.attempt_snapshot.take() {
            for (processor, snapshot) in self.processors.iter_mut().zip(snapshots.iter()) {
                processor.restore(snapshot);
            }
        }
    }

    /// Commit visible progress or restore an uncommitted attempt.
    pub fn finish_attempt(&mut self, committed: bool) {
        if committed {
            self.commit_attempt();
        } else {
            self.rollback_attempt();
        }
    }

    /// Stable processor for one logical prompt stream.
    ///
    /// # Errors
    ///
    /// Returns the reference `IndexError` message for an out-of-range index.
    pub fn processor_mut(
        &mut self,
        prompt_index: usize,
    ) -> Result<&mut StreamingDerenderProcessor<'a>, String> {
        if prompt_index >= self.processors.len() {
            return Err("Streaming Render prompt index is out of range".to_string());
        }
        Ok(&mut self.processors[prompt_index])
    }

    /// Processors in Render prompt order.
    #[must_use]
    pub fn processors(&self) -> &[StreamingDerenderProcessor<'a>] {
        &self.processors
    }
}

/// One event of the shared SSE fan-in, in arrival order.
#[derive(Debug, Clone, PartialEq)]
pub enum MergeEvent {
    /// An upstream Generate chunk already rendered to client bytes.
    Rendered(Vec<u8>),
    /// A usage-only upstream chunk.
    Usage(OrderedValue),
    /// `[DONE]` from one prompt stream (the merge emits its own terminator).
    Skipped,
    /// A Render/obfuscation failure for this stream.
    Error(StreamingError),
}

/// Inputs of the multi-prompt SSE merge.
#[derive(Debug, Clone, Copy)]
pub struct MergeConfig<'a> {
    /// Entry API path.
    pub api: &'a str,
    /// Client request id.
    pub request_id: &'a str,
    /// Request model value.
    pub model: Option<&'a OrderedValue>,
    /// Prompt token ids in Render prompt order.
    pub prompt_token_ids: &'a [Vec<i64>],
    /// Emit `prompt_token_ids` on the first visible chunk.
    pub emit_prompt_token_ids: bool,
}

/// Merge one rendered token-only stream per prompt into one OpenAI SSE body.
///
/// # Errors
///
/// Returns [`StreamingError::Http`] when a rendered chunk is not JSON or an
/// event carries a Render failure; [`StreamingError::Obfuscation`] is forwarded.
pub fn merge_derender_events<I>(
    events: I,
    config: &MergeConfig<'_>,
) -> Result<Vec<Vec<u8>>, StreamingError>
where
    I: IntoIterator<Item = MergeEvent>,
{
    let mut output = Vec::new();
    let mut usage = OrderedValue::empty_object();
    let mut usage_metadata = OrderedValue::empty_object();
    let mut prompt_ids_emitted = !config.emit_prompt_token_ids;

    for event in events {
        match event {
            MergeEvent::Error(error) => return Err(error),
            MergeEvent::Skipped => {}
            MergeEvent::Usage(chunk) => {
                if let Some(chunk_usage) = chunk
                    .get("usage")
                    .filter(|value| value.as_object().is_some())
                {
                    merge_usage(&mut usage, chunk_usage);
                }
                for key in USAGE_METADATA_KEYS {
                    if let Some(value) = chunk.get(key) {
                        if !usage_metadata.contains_key(key) {
                            usage_metadata.insert(key, value.clone());
                        }
                    }
                }
            }
            MergeEvent::Rendered(rendered) => {
                let mut rendered = rendered;
                if !prompt_ids_emitted {
                    let Some(mut rendered_json) = parse_stream_chunk_json(&rendered) else {
                        return Err(invalid_response("Derender stream chunk is not valid JSON"));
                    };
                    let prompt_ids = if config.prompt_token_ids.len() == 1 {
                        OrderedValue::Array(
                            config.prompt_token_ids[0]
                                .iter()
                                .map(|id| (*id).into())
                                .collect(),
                        )
                    } else {
                        OrderedValue::Array(
                            config
                                .prompt_token_ids
                                .iter()
                                .map(|ids| {
                                    OrderedValue::Array(ids.iter().map(|id| (*id).into()).collect())
                                })
                                .collect(),
                        )
                    };
                    rendered_json.insert("prompt_token_ids", prompt_ids);
                    rendered = encode_stream_chunk_bytes(&rendered, &rendered_json);
                    prompt_ids_emitted = true;
                }
                output.push(rendered);
            }
        }
    }

    if usage.as_object().is_some_and(|entries| !entries.is_empty()) {
        let mut usage_chunk = usage_metadata;
        usage_chunk.insert("id", OrderedValue::from(config.request_id));
        usage_chunk.insert(
            "object",
            OrderedValue::from(if config.api.contains("chat") {
                "chat.completion.chunk"
            } else {
                "text_completion"
            }),
        );
        usage_chunk.insert("model", config.model.cloned().unwrap_or(OrderedValue::Null));
        usage_chunk.insert("choices", OrderedValue::Array(Vec::new()));
        usage_chunk.insert("usage", usage);
        output.push(encode_stream_chunk_bytes(SSE_TEMPLATE, &usage_chunk));
    }
    output.push(b"data: [DONE]\n\n".to_vec());
    Ok(output)
}

/// Accumulate streaming usage counters the way the reference does.
pub fn merge_usage(target: &mut OrderedValue, incoming: &OrderedValue) {
    merge_usage_into(target, incoming);
}

fn merge_usage_into(target: &mut OrderedValue, incoming: &OrderedValue) {
    let Some(entries) = incoming.as_object() else {
        return;
    };
    for (key, value) in entries {
        match value {
            OrderedValue::Bool(_) => {
                if !target.contains_key(key) {
                    target.insert(key.clone(), value.clone());
                }
            }
            OrderedValue::Number(number) => {
                let incremented = match target.get(key) {
                    Some(OrderedValue::Number(existing)) => {
                        match (existing.as_i64(), number.as_i64()) {
                            (Some(existing), Some(incoming)) => {
                                OrderedValue::from(existing.saturating_add(incoming))
                            }
                            _ => OrderedValue::from(
                                existing.as_f64().unwrap_or(0.0) + number.as_f64().unwrap_or(0.0),
                            ),
                        }
                    }
                    _ => value.clone(),
                };
                target.insert(key.clone(), incremented);
            }
            OrderedValue::Object(_) => {
                let existing_is_object = target
                    .get(key)
                    .is_some_and(|existing| existing.as_object().is_some());
                if existing_is_object {
                    if let Some(nested) = target.get_mut(key) {
                        merge_usage_into(nested, value);
                    }
                } else if !target.contains_key(key) {
                    target.insert(key.clone(), OrderedValue::empty_object());
                    if let Some(nested) = target.get_mut(key) {
                        merge_usage_into(nested, value);
                    }
                }
            }
            _ => {
                if !target.contains_key(key) {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
    }
}

/// Build one derendered chunk for a single stream through a session processor.
///
/// This is the synchronous projection of `merge_derender_streams`'s per-prompt
/// pump and keeps the same error mapping.
///
/// # Errors
///
/// Forwards [`StreamingError`] from the processor.
pub fn pump_chunk(
    processor: &mut StreamingDerenderProcessor<'_>,
    raw_chunk: &[u8],
) -> Result<MergeEvent, StreamingError> {
    let Some(chunk_json) = parse_stream_chunk_json(raw_chunk) else {
        if raw_chunk.windows(6).any(|window| window == b"[DONE]") {
            return Ok(MergeEvent::Skipped);
        }
        return Err(invalid_response("Generate stream chunk is not valid JSON"));
    };
    let Some(choices) = chunk_json.get("choices").and_then(OrderedValue::as_array) else {
        return Err(invalid_response(
            "Generate stream chunk contains invalid choices",
        ));
    };
    if choices.is_empty() {
        return Ok(MergeEvent::Usage(chunk_json));
    }
    processor.process(raw_chunk).map(MergeEvent::Rendered)
}
