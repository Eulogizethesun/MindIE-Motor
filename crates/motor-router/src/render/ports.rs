// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Ports injected into the Render pipeline.
//!
//! The Coordinator-local tokenizer and the native obfuscation SDK live outside
//! `motor-router` (they need model files or a vendor `.so`). The render layer
//! therefore depends on these narrow traits; `RenderPort` itself is defined in
//! [`crate::render::client`].

use crate::json::OrderedValue;

/// Coordinator-local tokenizer used when Render is unavailable.
pub trait LocalTokenizer {
    /// Apply the served model's chat template.
    fn apply_chat_template(
        &self,
        messages: &OrderedValue,
        tools: Option<&OrderedValue>,
        req_data: &OrderedValue,
    ) -> Result<Vec<i64>, String>;

    /// Encode one plain prompt.
    fn encode(&self, prompt: &str) -> Result<Vec<i64>, String>;
}

/// Token permutation owned by the native `ai_asset_obfuscate` SDK.
pub trait TokenObfuscator {
    /// Map semantic prompt ids into the protected model vocabulary.
    fn obfuscate(&self, token_ids: &[i64]) -> Result<Vec<i64>, String>;

    /// Restore protected model output ids.
    fn deobfuscate(&self, token_ids: &[i64]) -> Result<Vec<i64>, String>;

    /// Restore the declared token-id fields of Generate responses.
    ///
    /// # Errors
    ///
    /// Returns a message when a choice is missing `token_ids`.
    fn deobfuscate_generate_responses(
        &self,
        responses: &[OrderedValue],
    ) -> Result<Vec<OrderedValue>, String>;
}

/// Vision (multimodal tensor) permutation owned by the native SDK.
pub trait ImageObfuscator {
    /// Permute `features.kwargs_data` in place; returns how many tensors were
    /// replaced.
    fn obfuscate_render_features(&self, features: &mut OrderedValue) -> usize;
}
