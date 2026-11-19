// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Render-first tokenization with the Coordinator tokenizer as fallback.
//!
//! Ports `motor/coordinator/render/tokenization_service.py`. Render is used
//! only when configured *and* the entry API has a Render contract; a Render
//! client failure silently falls back to the local tokenizer unless token or
//! image obfuscation is configured, in which case it fails closed.

use crate::json::OrderedValue;
use crate::render::api_spec::{get_render_api_spec, RenderApiSpec};
use crate::render::client::{RenderClientError, RenderPort};
use crate::render::models::{TokenizedRequest, TokenizerSource};
use crate::render::ports::{ImageObfuscator, LocalTokenizer, TokenObfuscator};
use crate::render::response::HttpError;

const MESSAGES: &str = "messages";
const FEATURES: &str = "features";
const MAX_COMPLETION_TOKENS: &str = "max_completion_tokens";
const MAX_TOKENS: &str = "max_tokens";
const PROMPT: &str = "prompt";
const TEMPERATURE: &str = "temperature";
const TOOLS: &str = "tools";

/// Render-related settings consumed by tokenization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderSettings {
    /// `render_config.enable`.
    pub enable: bool,
    /// `context_budget_mode == "on"`.
    pub context_budget_enabled: bool,
}

/// Tokenization failure that is not a silent fallback.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenizationError {
    /// Render rejected the request; the status/detail are forwarded verbatim.
    Http(HttpError),
    /// Obfuscated inference needs Render; falling back would send plaintext.
    TokenObfuscationRequired,
    /// Image-obfuscated inference needs Render.
    ImageObfuscationRequired,
    /// The native token-obfuscation SDK failed.
    Obfuscation(String),
}

/// Produce prompt token ids without coupling callers to Render response shapes.
pub struct TokenizationService<'a> {
    settings: RenderSettings,
    render_client: Option<&'a dyn RenderPort>,
    local_tokenizer: &'a dyn LocalTokenizer,
    obfuscation_service: Option<&'a dyn TokenObfuscator>,
    image_obfuscation_service: Option<&'a dyn ImageObfuscator>,
}

impl<'a> TokenizationService<'a> {
    /// Build the service with its ports.
    #[must_use]
    pub fn new(
        settings: RenderSettings,
        render_client: Option<&'a dyn RenderPort>,
        local_tokenizer: &'a dyn LocalTokenizer,
        obfuscation_service: Option<&'a dyn TokenObfuscator>,
        image_obfuscation_service: Option<&'a dyn ImageObfuscator>,
    ) -> Self {
        Self {
            settings,
            render_client,
            local_tokenizer,
            obfuscation_service,
            image_obfuscation_service,
        }
    }

    /// Prefer Render and fall back without making token metadata mandatory.
    ///
    /// Returns `Ok(None)` when neither path can produce ids; the request then
    /// continues without token metadata, exactly as the reference does.
    ///
    /// # Errors
    ///
    /// Returns [`TokenizationError`] when Render rejects the request or when a
    /// configured obfuscation path makes a fallback unsafe.
    pub fn tokenize(
        &self,
        _request_id: &str,
        api: &str,
        request_data: &mut OrderedValue,
    ) -> Result<Option<Vec<TokenizedRequest>>, TokenizationError> {
        let spec = get_render_api_spec(api);
        if self.settings.enable {
            let Some(spec) = spec else {
                return Ok(self.tokenize_local(request_data));
            };
            let Some(render_client) = self.render_client else {
                self.refuse_unsafe_fallback()?;
                return Ok(self.tokenize_local(request_data));
            };
            self.apply_render_chat_template_defaults(request_data);
            let output_budget = self.select_output_budget(spec, request_data);
            let render_request = prepare_render_request(request_data, output_budget);
            match render_client.render(api, &render_request) {
                Ok(mut result) => {
                    self.obfuscate(&mut result)?;
                    self.obfuscate_images(&mut result)?;
                    return Ok(Some(result));
                }
                Err(error @ RenderClientError::Request { .. }) => {
                    return Err(TokenizationError::Http(HttpError {
                        status: error.status_code().unwrap_or(0),
                        detail: error.detail().cloned().unwrap_or(OrderedValue::Null),
                    }));
                }
                Err(_error) => {
                    self.refuse_unsafe_fallback()?;
                }
            }
        }
        Ok(self.tokenize_local(request_data))
    }

    fn refuse_unsafe_fallback(&self) -> Result<(), TokenizationError> {
        if self.obfuscation_service.is_some() {
            return Err(TokenizationError::TokenObfuscationRequired);
        }
        if self.image_obfuscation_service.is_some() {
            return Err(TokenizationError::ImageObfuscationRequired);
        }
        Ok(())
    }

    fn tokenize_local(&self, request_data: &OrderedValue) -> Option<Vec<TokenizedRequest>> {
        let messages = request_data.get(MESSAGES).filter(|value| !value.is_null());
        if let Some(messages) = messages {
            let tools = request_data.get(TOOLS).filter(|value| !value.is_null());
            let token_ids = self
                .local_tokenizer
                .apply_chat_template(messages, tools, request_data)
                .ok()?;
            if token_ids.is_empty() {
                return None;
            }
            return Some(vec![local_request(token_ids)]);
        }

        let prompt = request_data.get(PROMPT).filter(|value| !value.is_null())?;
        let token_ids: Vec<i64> = match prompt {
            OrderedValue::Array(items) if items.iter().all(is_python_int) => {
                items.iter().map(python_int_value).collect()
            }
            OrderedValue::Array(items) => {
                let mut tokenized_prompts = Vec::with_capacity(items.len());
                for item in items {
                    let item_token_ids = match item {
                        OrderedValue::String(text) => self.local_tokenizer.encode(text).ok()?,
                        OrderedValue::Array(ids) => ids
                            .iter()
                            .map(|value| value.as_i64())
                            .collect::<Option<Vec<i64>>>()?,
                        _ => return None,
                    };
                    tokenized_prompts.push(
                        TokenizedRequest::new(
                            item_token_ids,
                            None,
                            TokenizerSource::Local,
                            OrderedValue::empty_object(),
                        )
                        .ok()?,
                    );
                }
                if tokenized_prompts.is_empty() {
                    return None;
                }
                return Some(tokenized_prompts);
            }
            OrderedValue::String(text) => self.local_tokenizer.encode(text).ok()?,
            _ => return None,
        };

        if token_ids.is_empty() {
            return None;
        }
        Some(vec![local_request(token_ids)])
    }

    fn obfuscate(&self, results: &mut [TokenizedRequest]) -> Result<(), TokenizationError> {
        let Some(service) = self.obfuscation_service else {
            return Ok(());
        };
        for result in results {
            let engine_ids = service
                .obfuscate(&result.prompt_token_ids)
                .map_err(TokenizationError::Obfuscation)?;
            result.engine_prompt_token_ids = Some(engine_ids);
        }
        Ok(())
    }

    fn obfuscate_images(
        &self,
        results: &mut [TokenizedRequest],
    ) -> Result<usize, TokenizationError> {
        let Some(service) = self.image_obfuscation_service else {
            return Ok(0);
        };
        let mut replaced = 0;
        for result in results {
            let Some(features) = result
                .metadata
                .get_mut(FEATURES)
                .filter(|value| value.as_object().is_some())
            else {
                continue;
            };
            replaced += service.obfuscate_render_features(features);
        }
        Ok(replaced)
    }

    fn apply_render_chat_template_defaults(&self, request_data: &mut OrderedValue) {
        if !request_data.contains_key(MESSAGES) || self.obfuscation_service.is_none() {
            return;
        }
        let configured = request_data
            .get("chat_template_kwargs")
            .filter(|value| !value.is_null());
        if let Some(configured) = configured {
            if configured.as_object().is_none() {
                // Preserve malformed input; Render owns its validation.
                return;
            }
            if configured.contains_key("enable_thinking") {
                return;
            }
        }
        let mut template_kwargs = configured
            .and_then(OrderedValue::as_object)
            .map(<[(String, OrderedValue)]>::to_vec)
            .unwrap_or_default();

        let thinking = request_data
            .get("thinking")
            .filter(|value| value.as_object().is_some());
        let enable_thinking = if let Some(thinking) = thinking {
            match thinking.get("type").and_then(OrderedValue::as_str) {
                Some("enabled") => Some(true),
                Some("disabled") => Some(false),
                _ => None,
            }
        } else {
            None
        };
        let enable_thinking = match enable_thinking {
            Some(value) => value,
            None => {
                let Some(reasoning_effort) = request_data
                    .get("reasoning_effort")
                    .filter(|value| !value.is_null())
                else {
                    return;
                };
                reasoning_effort.as_str() != Some("none")
            }
        };
        template_kwargs.push((
            "enable_thinking".to_string(),
            OrderedValue::Bool(enable_thinking),
        ));
        request_data.insert(
            "chat_template_kwargs",
            OrderedValue::object(template_kwargs),
        );
    }

    fn select_output_budget(
        &self,
        spec: &RenderApiSpec,
        request_data: &OrderedValue,
    ) -> Option<(&'static str, i64)> {
        if !self.settings.context_budget_enabled {
            return None;
        }
        for parameter in spec.output_budget_fields {
            if let Some(requested) = request_data.get(parameter).and_then(OrderedValue::as_i64) {
                if requested > 0 {
                    return Some((parameter, requested));
                }
            }
        }
        None
    }

    /// Keep Render metadata aligned with the request after budget adaptation.
    pub fn sync_sampling_params(
        &self,
        request_data: &OrderedValue,
        results: &mut [TokenizedRequest],
    ) {
        let parameters: &[&str] = if request_data.contains_key(MESSAGES) {
            &[MAX_COMPLETION_TOKENS, MAX_TOKENS]
        } else {
            &[MAX_TOKENS]
        };
        let mut effective_tokens = None;
        for parameter in parameters {
            if let Some(value) = request_data.get(parameter).and_then(OrderedValue::as_i64) {
                if value > 0 {
                    effective_tokens = Some(value);
                    break;
                }
            }
        }

        for result in results {
            let Some(sampling_params) = result
                .metadata
                .get_mut("sampling_params")
                .filter(|value| value.as_object().is_some())
            else {
                continue;
            };
            if let Some(tokens) = effective_tokens {
                sampling_params.insert(MAX_TOKENS, OrderedValue::from(tokens));
            }
            self.guard_obfuscated_thinking_sampling(request_data, sampling_params);
        }
    }

    fn guard_obfuscated_thinking_sampling(
        &self,
        request_data: &OrderedValue,
        sampling_params: &mut OrderedValue,
    ) {
        if self.obfuscation_service.is_none() || !thinking_enabled(request_data) {
            return;
        }
        if request_data.contains_key(TEMPERATURE) {
            return;
        }
        sampling_params.insert(TEMPERATURE, OrderedValue::from(0.0));
    }
}

fn local_request(token_ids: Vec<i64>) -> TokenizedRequest {
    TokenizedRequest {
        prompt_token_ids: token_ids,
        engine_prompt_token_ids: None,
        tokenizer_source: TokenizerSource::Local,
        metadata: OrderedValue::empty_object(),
    }
}

fn prepare_render_request(
    request_data: &OrderedValue,
    output_budget: Option<(&'static str, i64)>,
) -> OrderedValue {
    let Some((parameter, _)) = output_budget else {
        return request_data.clone();
    };
    let mut render_request = request_data.clone();
    render_request.insert(parameter, OrderedValue::from(1));
    render_request
}

fn is_python_int(value: &OrderedValue) -> bool {
    value.as_i64().is_some() || matches!(value, OrderedValue::Bool(_))
}

fn python_int_value(value: &OrderedValue) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| i64::from(matches!(value, OrderedValue::Bool(true))))
}

/// Whether thinking is enabled for this request.
#[must_use]
pub fn thinking_enabled(request_data: &OrderedValue) -> bool {
    if let Some(configured) = request_data
        .get("chat_template_kwargs")
        .filter(|value| value.as_object().is_some())
    {
        if let Some(value) = configured.get("enable_thinking") {
            return value.is_truthy();
        }
    }
    if let Some(thinking) = request_data
        .get("thinking")
        .filter(|value| value.as_object().is_some())
    {
        match thinking.get("type").and_then(OrderedValue::as_str) {
            Some("enabled") => return true,
            Some("disabled") => return false,
            _ => {}
        }
    }
    if let Some(effort) = request_data
        .get("reasoning_effort")
        .filter(|value| !value.is_null())
    {
        return effort.as_str() != Some("none");
    }
    false
}
