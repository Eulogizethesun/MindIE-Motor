// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Request / response DTOs (PLAN.md p2).
//!
//! `RequestInfo` keeps exactly the wire fields of
//! `motor/coordinator/models/request.py` (fields declared `exclude=True` stay
//! out of the DTO). Nested trace / agent-hint payloads are carried as raw JSON
//! here; their typed models belong to p11.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::ids::ReqState;

/// Frontend component that produced the final prompt token IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenizerSource {
    Render,
    Local,
}

/// Placeholder for the p11 typed agent-hint payload; wire JSON is passed through.
pub type AgentHintInfo = Value;

/// Runtime-neutral prompt tokenization result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenizedRequest {
    pub prompt_token_ids: Vec<i64>,
    #[serde(default)]
    pub engine_prompt_token_ids: Option<Vec<i64>>,
    pub tokenizer_source: TokenizerSource,
    #[serde(default)]
    pub metadata: Value,
}

impl TokenizedRequest {
    /// Mirrors the pydantic validators: non-empty, non-negative integers.
    pub fn validate(&self) -> Result<(), String> {
        fn check(ids: &[i64], field: &str) -> Result<(), String> {
            if ids.is_empty() {
                return Err(format!("{field} must not be empty"));
            }
            if ids.iter().any(|id| *id < 0) {
                return Err(format!("{field} must contain non-negative integers"));
            }
            Ok(())
        }
        check(&self.prompt_token_ids, "prompt_token_ids")?;
        if let Some(engine) = &self.engine_prompt_token_ids {
            check(engine, "engine_prompt_token_ids")?;
        }
        Ok(())
    }

    /// Token IDs that must be submitted to the inference engine.
    #[must_use]
    pub fn physical_prompt_token_ids(&self) -> &[i64] {
        self.engine_prompt_token_ids
            .as_deref()
            .unwrap_or(&self.prompt_token_ids)
    }
}

/// One normalized streaming Derender result with client-carried state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DerenderedStreamChunk {
    pub chunk: Value,
    pub stream_state: Value,
}

impl DerenderedStreamChunk {
    /// Mirrors the pydantic validator: `chunk` must contain a `choices` array.
    pub fn validate(&self) -> Result<(), String> {
        if !self.chunk.get("choices").is_some_and(Value::is_array) {
            return Err("chunk must contain choices".to_string());
        }
        Ok(())
    }
}

/// Internal pin-to-instance scheduling constraint (not from the client API).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulingConstraint {
    /// `PDRole` value -> instance id.
    #[serde(default)]
    pub pinned_instances: BTreeMap<String, i64>,
    #[serde(default = "default_reason")]
    pub reason: String,
}

fn default_reason() -> String {
    "internal".to_string()
}

impl Default for SchedulingConstraint {
    fn default() -> Self {
        Self {
            pinned_instances: BTreeMap::new(),
            reason: default_reason(),
        }
    }
}

impl SchedulingConstraint {
    /// Build the precision-probe constraint.
    #[must_use]
    pub fn for_precision_probe(p_instance_id: Option<i64>, d_instance_id: i64) -> Self {
        let mut pinned = BTreeMap::new();
        pinned.insert("decode".to_string(), d_instance_id);
        if let Some(p_id) = p_instance_id {
            pinned.insert("prefill".to_string(), p_id);
        }
        Self {
            pinned_instances: pinned,
            reason: "precision_probe".to_string(),
        }
    }

    /// Target instance for a role value, if pinned.
    #[must_use]
    pub fn target_for_role(&self, role: &str) -> Option<i64> {
        self.pinned_instances.get(role).copied()
    }
}

/// Coordinator request object. Only wire fields are represented.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestInfo {
    pub req_id: String,
    pub req_data: Value,
    pub req_len: i64,
    #[serde(default)]
    pub token_ids: Option<Vec<i64>>,
    pub api: String,
    #[serde(default)]
    pub entry_api: String,
    #[serde(default)]
    pub recompute_engine_mode: Option<String>,
    #[serde(default)]
    pub client_expects_token_ids: bool,
    #[serde(default)]
    pub client_expects_chat_shape: bool,
    #[serde(default)]
    pub state: ReqState,
    /// Lifecycle timestamps keyed by the `ReqState` wire value.
    #[serde(default)]
    pub status: BTreeMap<String, f64>,
    #[serde(default)]
    pub trace_obj: Value,
    #[serde(default)]
    pub prompt_tokens_details: Value,
    #[serde(default)]
    pub prompt_token_ids: Vec<i64>,
    #[serde(default)]
    pub cached_token_ids: Vec<i64>,
    #[serde(default)]
    pub scheduling_constraint: Option<SchedulingConstraint>,
    #[serde(default)]
    pub agent_hint_info: Value,
}

impl RequestInfo {
    /// Path used for client-contract checks; falls back to `api`.
    #[must_use]
    pub fn effective_entry_api(&self) -> &str {
        if self.entry_api.is_empty() {
            &self.api
        } else {
            &self.entry_api
        }
    }
}

/// Management API response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestResponse {
    pub request_id: String,
    pub status: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub data: Option<Value>,
}

/// Management API error body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub message: String,
    #[serde(rename = "type")]
    pub error_type: String,
    pub code: i64,
}
