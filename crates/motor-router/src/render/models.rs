// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Coordinator-owned, runtime-neutral tokenization results.
//!
//! Ports `motor/coordinator/render/models.py`. The pydantic validators become
//! explicit constructors so every caller sees the same refusal messages.

use crate::json::OrderedValue;

/// Frontend component that produced the final prompt token ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenizerSource {
    /// The vLLM Render sidecar.
    Render,
    /// The Coordinator-local tokenizer fallback.
    Local,
}

impl TokenizerSource {
    /// Wire value (`render` / `local`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Render => "render",
            Self::Local => "local",
        }
    }
}

/// Runtime-neutral prompt tokenization result used by the Coordinator.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenizedRequest {
    /// Semantic prompt token ids.
    pub prompt_token_ids: Vec<i64>,
    /// Physical ids the engine must consume (token obfuscation).
    pub engine_prompt_token_ids: Option<Vec<i64>>,
    /// Which frontend produced the ids.
    pub tokenizer_source: TokenizerSource,
    /// Render metadata forwarded to the engine request builder.
    pub metadata: OrderedValue,
}

impl TokenizedRequest {
    /// Validate and build one result.
    ///
    /// # Errors
    ///
    /// Mirrors the pydantic validator messages: an empty list or any negative /
    /// non-integer id is refused.
    pub fn new(
        prompt_token_ids: Vec<i64>,
        engine_prompt_token_ids: Option<Vec<i64>>,
        tokenizer_source: TokenizerSource,
        metadata: OrderedValue,
    ) -> Result<Self, String> {
        if prompt_token_ids.is_empty() {
            return Err("prompt_token_ids must not be empty".to_string());
        }
        if prompt_token_ids.iter().any(|id| *id < 0) {
            return Err("prompt_token_ids must contain non-negative integers".to_string());
        }
        if let Some(engine_ids) = &engine_prompt_token_ids {
            if engine_ids.is_empty() {
                return Err("prompt_token_ids must not be empty".to_string());
            }
            if engine_ids.iter().any(|id| *id < 0) {
                return Err("prompt_token_ids must contain non-negative integers".to_string());
            }
        }
        Ok(Self {
            prompt_token_ids,
            engine_prompt_token_ids,
            tokenizer_source,
            metadata,
        })
    }

    /// Token ids that must be submitted to the inference engine.
    #[must_use]
    pub fn physical_prompt_token_ids(&self) -> &[i64] {
        self.engine_prompt_token_ids
            .as_deref()
            .unwrap_or(self.prompt_token_ids.as_slice())
    }

    /// Whether the token ids belong to the Render sidecar.
    #[must_use]
    pub fn is_render(&self) -> bool {
        self.tokenizer_source == TokenizerSource::Render
    }
}

/// One normalized streaming Derender result with client-carried state.
#[derive(Debug, Clone, PartialEq)]
pub struct DerenderedStreamChunk {
    /// OpenAI chunk emitted to the client.
    pub chunk: OrderedValue,
    /// Opaque state the next Derender call must send back.
    pub stream_state: OrderedValue,
}

impl DerenderedStreamChunk {
    /// Validate the Derender response shape.
    ///
    /// # Errors
    ///
    /// Fails when `chunk` is not an object carrying a `choices` array.
    pub fn from_value(payload: &OrderedValue) -> Result<Self, String> {
        let Some(chunk) = payload.get("chunk") else {
            return Err("chunk must contain choices".to_string());
        };
        if chunk.as_object().is_none()
            || chunk
                .get("choices")
                .and_then(OrderedValue::as_array)
                .is_none()
        {
            return Err("chunk must contain choices".to_string());
        }
        Ok(Self {
            chunk: chunk.clone(),
            stream_state: payload
                .get("stream_state")
                .cloned()
                .unwrap_or(OrderedValue::Null),
        })
    }
}

/// Read a JSON value as the prompt token ids of a Render response item.
///
/// # Errors
///
/// Mirrors the pydantic prompt-token validator.
pub fn parse_prompt_token_ids(value: Option<&OrderedValue>) -> Result<Vec<i64>, String> {
    let Some(value) = value else {
        return Err("prompt_token_ids must not be empty".to_string());
    };
    let Some(items) = value.as_array() else {
        return Err("prompt_token_ids must not be empty".to_string());
    };
    if items.is_empty() {
        return Err("prompt_token_ids must not be empty".to_string());
    }
    let mut token_ids = Vec::with_capacity(items.len());
    for item in items {
        let Some(token_id) = item.as_i64() else {
            return Err("prompt_token_ids must contain non-negative integers".to_string());
        };
        if token_id < 0 {
            return Err("prompt_token_ids must contain non-negative integers".to_string());
        }
        token_ids.push(token_id);
    }
    Ok(token_ids)
}
