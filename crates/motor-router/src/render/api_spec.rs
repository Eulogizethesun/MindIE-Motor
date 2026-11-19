// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Static Render API contracts.
//!
//! Ports `motor/coordinator/render/api_spec.py`. The table decides which
//! request field carries the prompt payload, whether one Render call may cover
//! several prompts, and which request fields bound the output budget.

/// One supported Render/Derender API shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderApiSpec {
    /// API path without leading/trailing slashes (`v1/chat/completions`).
    pub api: &'static str,
    /// Field that carries the original request in the Derender payload.
    pub request_payload_field: &'static str,
    /// Field that carries the token-only Generate response(s).
    pub generate_payload_field: &'static str,
    /// Request fields the context-budget mode may clamp.
    pub output_budget_fields: &'static [&'static str],
    /// Whether one Render call may tokenize several prompts.
    pub supports_prompt_batch: bool,
}

impl RenderApiSpec {
    /// Render endpoint path (`/{api}/render`).
    #[must_use]
    pub fn render_path(&self) -> String {
        format!("/{}/render", self.api)
    }

    /// Derender endpoint path (`/{api}/derender`).
    #[must_use]
    pub fn derender_path(&self) -> String {
        format!("/{}/derender", self.api)
    }
}

const CHAT_COMPLETIONS: RenderApiSpec = RenderApiSpec {
    api: "v1/chat/completions",
    request_payload_field: "chat_request",
    generate_payload_field: "generate_response",
    output_budget_fields: &["max_completion_tokens", "max_tokens"],
    supports_prompt_batch: false,
};

const COMPLETIONS: RenderApiSpec = RenderApiSpec {
    api: "v1/completions",
    request_payload_field: "completion_request",
    generate_payload_field: "generate_responses",
    output_budget_fields: &["max_tokens"],
    supports_prompt_batch: true,
};

const API_SPECS: [&RenderApiSpec; 2] = [&CHAT_COMPLETIONS, &COMPLETIONS];

/// Resolve a supported API without treating unknown routes as Chat.
#[must_use]
pub fn get_render_api_spec(api: &str) -> Option<&'static RenderApiSpec> {
    let normalized = api.trim_matches('/');
    API_SPECS
        .iter()
        .copied()
        .find(|spec| spec.api == normalized)
}
