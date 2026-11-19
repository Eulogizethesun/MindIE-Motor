// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Stateless native-engine protocol mapping for PD requests.
//!
//! Ports `motor/coordinator/router/adapters/pd_protocol.py`: the two engines
//! differ in how the PD handoff is expressed (vLLM hands the decode leg a KV
//! ticket; SGLang bootstraps decode against the prefill endpoint), so the
//! adapter owns the body shape and keeps caller input untouched.

use blake2::digest::consts::U8;
use blake2::{Blake2b, Digest};

use motor_types::TokenizedRequest;

use crate::json::OrderedValue;

/// Native token-only generate endpoint.
pub const NATIVE_GENERATE_API: &str = "inference/v1/generate";
/// Prefix vLLM adds to token-only engine request IDs.
pub const VLLM_GENERATE_REQUEST_PREFIX: &str = "generate-tokens-";
/// Chat completion response id prefix.
pub const CHAT_COMPLETION_PREFIX: &str = "chatcmpl-";
/// Completion response id prefix.
pub const COMPLETION_PREFIX: &str = "cmpl-";

type Blake2b64 = Blake2b<U8>;

/// How the two engine legs coordinate the KV handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordinationMode {
    /// vLLM: prefill returns a `kv_transfer_params` ticket forwarded to decode.
    Handoff,
    /// SGLang: decode bootstraps against the prefill endpoint.
    Bootstrap,
    /// Callback-driven trigger mode (prefill starts from a metaserver callback).
    Trigger,
}

impl CoordinationMode {
    /// Wire name (`handoff` / `bootstrap` / `trigger`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Handoff => "handoff",
            Self::Bootstrap => "bootstrap",
            Self::Trigger => "trigger",
        }
    }
}

/// Strip vLLM/OpenAI id prefixes so Coordinator can look up the original req_id.
#[must_use]
pub fn trim_vllm_engine_request_id(request_id: &str) -> String {
    let value = request_id.trim().to_string();
    let value = value
        .strip_prefix(VLLM_GENERATE_REQUEST_PREFIX)
        .unwrap_or(&value)
        .to_string();
    if let Some(rest) = value.strip_prefix(CHAT_COMPLETION_PREFIX) {
        return rest.to_string();
    }
    if let Some(completion_id) = value.strip_prefix(COMPLETION_PREFIX) {
        // `rpartition("-")`: split at the last hyphen; the tail must be all digits.
        if let Some((head, tail)) = completion_id.rsplit_once('-') {
            if !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit()) {
                return head.to_string();
            }
        }
    }
    value
}

/// One engine endpoint (only the bootstrap fields matter to the PD protocol).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineEndpointMetadata {
    /// Host name or address.
    pub host: String,
    /// SGLang bootstrap port (vLLM does not use it).
    pub bootstrap_port: Option<i64>,
}

/// Identity of one engine leg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegContext {
    /// Engine-side request id.
    pub engine_request_id: String,
    /// PD pair id (stable across both legs).
    pub pair_id: String,
    /// Attempt sequence inside the pair.
    pub attempt_seq: i64,
    /// Client-facing API path (`/v1/chat/completions`, ...).
    pub api: String,
    /// Endpoint serving this leg.
    pub endpoint: EngineEndpointMetadata,
    /// The other leg's endpoint (SGLang decode needs the prefill address).
    pub peer_endpoint: Option<EngineEndpointMetadata>,
}

/// One request to send to the native engine.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineRequest {
    /// Engine API path.
    pub api: String,
    /// Ordered JSON body.
    pub body: OrderedValue,
}

/// PD leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnginePhase {
    /// Prefill.
    Prefill,
    /// Decode.
    Decode,
}

impl EnginePhase {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prefill => "prefill",
            Self::Decode => "decode",
        }
    }
}

/// Generation budget overrides for a token-only leg.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GenerationConstraint {
    /// `sampling_params.max_tokens` override.
    pub max_tokens: Option<i64>,
    /// `sampling_params.min_tokens` override.
    pub min_tokens: Option<i64>,
    /// `stream` flag.
    pub stream: bool,
}

/// KV transfer parameters attached to a token-only leg.
#[derive(Debug, Clone, PartialEq)]
pub struct KVTransferDescriptor {
    /// Ordered JSON object forwarded to the engine.
    pub params: OrderedValue,
}

/// Topology-neutral description of one token-only engine leg.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineLegSpec {
    /// Leg identity.
    pub context: LegContext,
    /// Leg phase.
    pub phase: EnginePhase,
    /// Generation overrides.
    pub generation: GenerationConstraint,
    /// KV transfer parameters (absent for a non-PD token-only call).
    pub kv_transfer: Option<KVTransferDescriptor>,
}

/// Prefill-side PD metadata.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrefillMetadata {
    /// vLLM KV handoff ticket.
    pub handoff_ticket: Option<OrderedValue>,
    /// Engine usage object (copied, never mutated by the caller).
    pub usage: Option<OrderedValue>,
}

/// A native engine request/response cannot satisfy the PD contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineProtocolError {
    /// Engine family (`vllm` / `sglang`).
    pub engine_type: String,
    /// Leg phase (`prefill` / `decode`).
    pub phase: String,
    /// Failure detail.
    pub message: String,
}

impl EngineProtocolError {
    fn new(engine_type: &str, phase: EnginePhase, message: impl Into<String>) -> Self {
        Self {
            engine_type: engine_type.to_string(),
            phase: phase.as_str().to_string(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for EngineProtocolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} {} protocol error: {}",
            self.engine_type, self.phase, self.message
        )
    }
}

impl std::error::Error for EngineProtocolError {}

/// Engine families supported by the router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adapter {
    /// vLLM (`HANDOFF`).
    Vllm,
    /// SGLang (`BOOTSTRAP`).
    Sglang,
}

impl Adapter {
    /// Look up an adapter by engine type.
    #[must_use]
    pub fn from_engine_type(engine_type: &str) -> Option<Self> {
        match engine_type {
            "vllm" => Some(Self::Vllm),
            "sglang" => Some(Self::Sglang),
            _ => None,
        }
    }

    /// Engine type name.
    #[must_use]
    pub fn engine_type(self) -> &'static str {
        match self {
            Self::Vllm => "vllm",
            Self::Sglang => "sglang",
        }
    }

    /// Coordination mode.
    #[must_use]
    pub fn coordination_mode(self) -> CoordinationMode {
        match self {
            Self::Vllm => CoordinationMode::Handoff,
            Self::Sglang => CoordinationMode::Bootstrap,
        }
    }

    /// Engine response fields the router must strip before the client sees them.
    #[must_use]
    pub fn internal_response_fields(self) -> &'static [&'static str] {
        match self {
            Self::Vllm => &["kv_transfer_params"],
            Self::Sglang => &[
                "bootstrap_host",
                "bootstrap_port",
                "bootstrap_room",
                "routed_dp_rank",
            ],
        }
    }

    /// Build the prefill-leg request body.
    ///
    /// # Errors
    ///
    /// Returns [`EngineProtocolError`] when SGLang bootstrap metadata is invalid.
    pub fn build_prefill_request(
        self,
        request: &OrderedValue,
        context: &LegContext,
    ) -> Result<EngineRequest, EngineProtocolError> {
        match self {
            Self::Vllm => Ok(build_vllm_prefill(request, context)),
            Self::Sglang => {
                let mut engine_request =
                    build_sglang_request(request, context, &context.endpoint, "prefill")?;
                engine_request.body.insert("stream", false.into());
                engine_request.body.remove("stream_options");
                Ok(engine_request)
            }
        }
    }

    /// Parse the prefill response into PD metadata.
    ///
    /// # Errors
    ///
    /// Returns [`EngineProtocolError`] when vLLM omits or contradicts the
    /// handoff ticket.
    pub fn parse_prefill_response(
        self,
        response: &OrderedValue,
    ) -> Result<PrefillMetadata, EngineProtocolError> {
        match self {
            Self::Vllm => {
                let Some(ticket) = response.get("kv_transfer_params") else {
                    return Err(EngineProtocolError::new(
                        "vllm",
                        EnginePhase::Prefill,
                        "Missing kv_transfer_params",
                    ));
                };
                if ticket.as_object().is_none_or(|entries| entries.is_empty()) {
                    return Err(EngineProtocolError::new(
                        "vllm",
                        EnginePhase::Prefill,
                        "Missing kv_transfer_params",
                    ));
                }
                if ticket
                    .get("do_remote_prefill")
                    .and_then(OrderedValue::as_bool)
                    != Some(true)
                {
                    return Err(EngineProtocolError::new(
                        "vllm",
                        EnginePhase::Prefill,
                        "do_remote_prefill must be true",
                    ));
                }
                Ok(PrefillMetadata {
                    handoff_ticket: Some(ticket.clone()),
                    usage: response
                        .get("usage")
                        .filter(|usage| usage.as_object().is_some())
                        .cloned(),
                })
            }
            Self::Sglang => Ok(PrefillMetadata {
                handoff_ticket: None,
                usage: response
                    .get("usage")
                    .filter(|usage| usage.as_object().is_some())
                    .cloned(),
            }),
        }
    }

    /// Build the decode-leg request body.
    ///
    /// # Errors
    ///
    /// Returns [`EngineProtocolError`] when the handoff ticket or the SGLang
    /// peer endpoint is missing/invalid.
    pub fn build_decode_request(
        self,
        request: &OrderedValue,
        context: &LegContext,
        prefill: Option<&PrefillMetadata>,
    ) -> Result<EngineRequest, EngineProtocolError> {
        match self {
            Self::Vllm => {
                let Some(ticket) = prefill
                    .and_then(|metadata| metadata.handoff_ticket.as_ref())
                    .filter(|ticket| {
                        ticket
                            .as_object()
                            .is_some_and(|entries| !entries.is_empty())
                    })
                else {
                    return Err(EngineProtocolError::new(
                        "vllm",
                        EnginePhase::Decode,
                        "Missing handoff ticket",
                    ));
                };
                let mut body = request.clone();
                inject_vllm_request_id(&mut body, &context.engine_request_id);
                body.insert("kv_transfer_params", ticket.clone());
                Ok(EngineRequest {
                    api: context.api.clone(),
                    body,
                })
            }
            Self::Sglang => {
                let Some(peer) = &context.peer_endpoint else {
                    return Err(EngineProtocolError::new(
                        "sglang",
                        EnginePhase::Decode,
                        "Missing prefill endpoint metadata",
                    ));
                };
                build_sglang_request(request, context, peer, "decode")
            }
        }
    }

    /// Inject the engine-side request id into an existing body.
    pub fn inject_request_id(self, body: &mut OrderedValue, request_id: &str) {
        match self {
            Self::Vllm => inject_vllm_request_id(body, request_id),
            Self::Sglang => {
                body.remove("request_id");
                body.insert("rid", request_id.into());
            }
        }
    }

    /// Build the abort request, when the engine exposes one.
    #[must_use]
    pub fn build_abort_request(self, context: &LegContext) -> Option<EngineRequest> {
        match self {
            Self::Vllm => None,
            Self::Sglang => Some(EngineRequest {
                api: "abort_request".to_string(),
                body: OrderedValue::object(vec![(
                    "rid".to_string(),
                    context.engine_request_id.clone().into(),
                )]),
            }),
        }
    }

    /// Reuse one Render prompt through vLLM's native OpenAI request shape.
    ///
    /// Returns `false` when the shape cannot carry the ids (batch of ≠1, lost
    /// `kv_transfer_params`, or an unknown API).
    #[must_use]
    pub fn inject_render_prompt_tokens(
        self,
        body: &mut OrderedValue,
        api: &str,
        tokenized_requests: &[TokenizedRequest],
    ) -> bool {
        if self != Self::Vllm || tokenized_requests.len() != 1 {
            return false;
        }
        let prompt_token_ids = tokenized_requests[0]
            .physical_prompt_token_ids()
            .iter()
            .map(|id| OrderedValue::from(*id))
            .collect::<Vec<_>>();
        let normalized_api = api.trim_matches('/');
        match normalized_api {
            "v1/chat/completions" => {
                let mut kv_transfer_params = match body.get("kv_transfer_params") {
                    None => OrderedValue::empty_object(),
                    Some(OrderedValue::Object(entries)) => OrderedValue::Object(entries.clone()),
                    Some(_) => return false,
                };
                kv_transfer_params
                    .insert("prompt_token_ids", OrderedValue::Array(prompt_token_ids));
                body.insert("kv_transfer_params", kv_transfer_params);
                true
            }
            "v1/completions" => {
                body.insert("prompt", OrderedValue::Array(prompt_token_ids));
                true
            }
            _ => false,
        }
    }

    /// Build one native token-only request from a topology-neutral engine leg.
    ///
    /// # Errors
    ///
    /// Returns [`EngineProtocolError`] when the Render metadata lacks
    /// `sampling_params`.
    pub fn build_tokenized_request(
        self,
        prompt_token_ids: &[i64],
        metadata: &OrderedValue,
        leg: &EngineLegSpec,
    ) -> Result<EngineRequest, EngineProtocolError> {
        if self != Self::Vllm {
            return Err(EngineProtocolError::new(
                self.engine_type(),
                leg.phase,
                "The token-only generate path is only defined for vLLM",
            ));
        }
        let phase = leg.phase.as_str();
        let mut body = metadata.clone();
        let sampling_params = match &leg.kv_transfer {
            None => {
                let Some(sampling_params) = body.get("sampling_params") else {
                    return Err(EngineProtocolError::new(
                        "vllm",
                        leg.phase,
                        "Render metadata is missing sampling_params",
                    ));
                };
                if sampling_params.as_object().is_none() {
                    return Err(EngineProtocolError::new(
                        "vllm",
                        leg.phase,
                        "Render metadata is missing sampling_params",
                    ));
                }
                let sampling_params = sampling_params.clone();
                body.remove("kv_transfer_params");
                sampling_params
            }
            Some(descriptor) => {
                let sampling_params = with_kv_transfer_params(
                    body.get("sampling_params"),
                    &descriptor.params,
                    phase,
                )?;
                body.insert("kv_transfer_params", descriptor.params.clone());
                sampling_params
            }
        };
        let mut sampling_params = sampling_params;
        if let Some(max_tokens) = leg.generation.max_tokens {
            sampling_params.insert("max_tokens", max_tokens.into());
        }
        if let Some(min_tokens) = leg.generation.min_tokens {
            sampling_params.insert("min_tokens", min_tokens.into());
        }
        body.insert("sampling_params", sampling_params);
        body.insert("request_id", leg.context.engine_request_id.clone().into());
        body.insert(
            "token_ids",
            OrderedValue::Array(prompt_token_ids.iter().map(|id| (*id).into()).collect()),
        );
        body.insert("stream", leg.generation.stream.into());
        Ok(EngineRequest {
            api: NATIVE_GENERATE_API.to_string(),
            body,
        })
    }

    /// Validate the GenerateResponse fields consumed by Derender.
    ///
    /// # Errors
    ///
    /// Returns [`EngineProtocolError`] for non-list `choices` or invalid
    /// `token_ids` (negative, boolean or non-integer).
    pub fn validate_tokenized_decode_response(
        self,
        response: &OrderedValue,
    ) -> Result<OrderedValue, EngineProtocolError> {
        let Some(choices) = response.get("choices").and_then(OrderedValue::as_array) else {
            return Err(EngineProtocolError::new(
                "vllm",
                EnginePhase::Decode,
                "Token-only response has invalid choices",
            ));
        };
        for choice in choices {
            let valid = choice
                .get("token_ids")
                .and_then(OrderedValue::as_array)
                .is_some_and(|token_ids| {
                    token_ids
                        .iter()
                        .all(|id| id.as_i64().is_some_and(|value| value >= 0))
                });
            if !valid {
                return Err(EngineProtocolError::new(
                    "vllm",
                    EnginePhase::Decode,
                    "Token-only response has invalid token_ids",
                ));
            }
        }
        Ok(response.clone())
    }

    /// Build a Trigger-mode decode request (vLLM only).
    ///
    /// # Errors
    ///
    /// Returns [`EngineProtocolError`] for non-vLLM adapters.
    pub fn build_trigger_decode_request(
        self,
        request: &OrderedValue,
        context: &LegContext,
        metaserver_url: &str,
    ) -> Result<EngineRequest, EngineProtocolError> {
        if self != Self::Vllm {
            return Err(EngineProtocolError::new(
                self.engine_type(),
                EnginePhase::Decode,
                "Trigger decode is only defined for vLLM",
            ));
        }
        let mut body = request.clone();
        inject_vllm_request_id(&mut body, &context.engine_request_id);
        body.insert(
            "kv_transfer_params",
            OrderedValue::object(vec![
                ("do_remote_decode".to_string(), false.into()),
                ("do_remote_prefill".to_string(), true.into()),
                ("metaserver".to_string(), metaserver_url.into()),
            ]),
        );
        Ok(EngineRequest {
            api: context.api.clone(),
            body,
        })
    }

    /// Build a Trigger-mode prefill request (vLLM only).
    ///
    /// # Errors
    ///
    /// Returns [`EngineProtocolError`] for non-vLLM adapters.
    pub fn build_trigger_prefill_request(
        self,
        request: &OrderedValue,
        context: &LegContext,
        kv_transfer_params: &OrderedValue,
    ) -> Result<EngineRequest, EngineProtocolError> {
        if self != Self::Vllm {
            return Err(EngineProtocolError::new(
                self.engine_type(),
                EnginePhase::Prefill,
                "Trigger prefill is only defined for vLLM",
            ));
        }
        let mut body = request.clone();
        inject_vllm_request_id(&mut body, &context.engine_request_id);
        body.insert("stream", false.into());
        body.insert("max_tokens", 1.into());
        body.insert("min_tokens", 1.into());
        body.remove("stream_options");
        if body.contains_key("max_completion_tokens") {
            body.insert("max_completion_tokens", 1.into());
        }
        let mut params = kv_transfer_params.clone();
        params.insert("do_remote_decode", true.into());
        params.insert("do_remote_prefill", false.into());
        params.remove("metaserver");
        body.insert("kv_transfer_params", params);
        Ok(EngineRequest {
            api: context.api.clone(),
            body,
        })
    }
}

fn inject_vllm_request_id(body: &mut OrderedValue, request_id: &str) {
    body.remove("rid");
    body.insert("request_id", request_id.into());
}

fn kv_transfer_params_object() -> OrderedValue {
    OrderedValue::object(vec![
        ("do_remote_decode".to_string(), true.into()),
        ("do_remote_prefill".to_string(), false.into()),
        ("remote_engine_id".to_string(), OrderedValue::Null),
        ("remote_block_ids".to_string(), OrderedValue::Null),
        ("remote_host".to_string(), OrderedValue::Null),
        ("remote_port".to_string(), OrderedValue::Null),
    ])
}

fn build_vllm_prefill(request: &OrderedValue, context: &LegContext) -> EngineRequest {
    let mut body = request.clone();
    inject_vllm_request_id(&mut body, &context.engine_request_id);
    body.insert("stream", false.into());
    body.remove("stream_options");
    let is_responses = context.api.trim_matches('/') == "v1/responses";
    if is_responses {
        // The prefill leg must finish synchronously so the Coordinator can
        // receive the KV handoff ticket before dispatching decode. Responses
        // uses max_output_tokens rather than the Completions budget fields.
        body.insert("background", false.into());
        body.insert("max_output_tokens", 1.into());
        body.remove("max_tokens");
        body.insert("min_tokens", 1.into());
        body.remove("max_completion_tokens");
    } else {
        body.insert("max_tokens", 1.into());
        body.insert("min_tokens", 1.into());
        if body.contains_key("max_completion_tokens") {
            body.insert("max_completion_tokens", 1.into());
        }
    }
    body.insert("kv_transfer_params", kv_transfer_params_object());
    EngineRequest {
        api: context.api.clone(),
        body,
    }
}

fn build_sglang_request(
    request: &OrderedValue,
    context: &LegContext,
    prefill_endpoint: &EngineEndpointMetadata,
    phase: &str,
) -> Result<EngineRequest, EngineProtocolError> {
    let port = validate_prefill_endpoint(prefill_endpoint, phase)?;
    let mut body = request.clone();
    body.remove("request_id");
    body.insert("rid", context.engine_request_id.clone().into());
    body.insert("bootstrap_host", prefill_endpoint.host.clone().into());
    body.insert("bootstrap_port", port.into());
    body.insert(
        "bootstrap_room",
        stable_bootstrap_room(&context.pair_id, context.attempt_seq).into(),
    );
    Ok(EngineRequest {
        api: context.api.clone(),
        body,
    })
}

fn validate_prefill_endpoint(
    endpoint: &EngineEndpointMetadata,
    phase: &str,
) -> Result<i64, EngineProtocolError> {
    let phase = match phase {
        "decode" => EnginePhase::Decode,
        _ => EnginePhase::Prefill,
    };
    if endpoint.host.is_empty() {
        return Err(EngineProtocolError::new(
            "sglang",
            phase,
            "Missing prefill bootstrap host",
        ));
    }
    match endpoint.bootstrap_port {
        Some(port) if (1..=65_535).contains(&port) => Ok(port),
        _ => Err(EngineProtocolError::new(
            "sglang",
            phase,
            "Missing or invalid prefill bootstrap port",
        )),
    }
}

fn stable_bootstrap_room(pair_id: &str, attempt_seq: i64) -> i64 {
    let raw = format!("{pair_id}:{attempt_seq}");
    let digest = Blake2b64::digest(raw.as_bytes());
    let mut bytes = [0_u8; 8];
    bytes.copy_from_slice(&digest);
    (u64::from_be_bytes(bytes) & ((1_u64 << 63) - 1)) as i64
}

fn with_kv_transfer_params(
    sampling_params: Option<&OrderedValue>,
    kv_transfer_params: &OrderedValue,
    phase: &str,
) -> Result<OrderedValue, EngineProtocolError> {
    let phase = match phase {
        "decode" => EnginePhase::Decode,
        _ => EnginePhase::Prefill,
    };
    let Some(sampling_params) = sampling_params.filter(|value| value.as_object().is_some()) else {
        return Err(EngineProtocolError::new(
            "vllm",
            phase,
            "Render metadata is missing sampling_params",
        ));
    };
    let mut updated = sampling_params.clone();
    let mut extra_args = match updated.get("extra_args") {
        None => OrderedValue::empty_object(),
        Some(OrderedValue::Object(entries)) => OrderedValue::Object(entries.clone()),
        Some(_) => {
            return Err(EngineProtocolError::new(
                "vllm",
                phase,
                "Render metadata has invalid sampling_params.extra_args",
            ));
        }
    };
    extra_args.insert("kv_transfer_params", kv_transfer_params.clone());
    updated.insert("extra_args", extra_args);
    Ok(updated)
}
