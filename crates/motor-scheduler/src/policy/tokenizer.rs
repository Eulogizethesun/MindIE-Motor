// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Tokenizer decision surface used by the affinity and dynamic-bucket policies.
//!
//! The algorithms themselves live in
//! [`motor_coordinator_domain::tokenizer_manager`] (p11): template kwargs,
//! OpenAI multipart flattening and the hand-built DeepSeek V4 markers. This
//! module re-exports them for p13 and adds the one p13-specific contract: the
//! Python reference loads `transformers.AutoTokenizer(..., trust_remote_code=True)`,
//! which executes model-repository code. The Rust path has no equivalent, so a
//! request to use remote code fails closed with the documented error below
//! (PLAN §p13, A-07).

pub use motor_coordinator_domain::tokenizer_manager::{
    build_dsv4_chat_template_kwargs, build_standard_chat_template_kwargs, content_parts_to_string,
    preprocess_input, preprocess_messages_for_dsv4, preprocess_messages_for_standard,
    TokenizerConfig, TokenizerManager,
};

/// Documented failure for `trust_remote_code=True`.
pub const TRUST_REMOTE_CODE_UNSUPPORTED: &str =
    "trust_remote_code=true is not supported by the Rust tokenizer path; provide a model \
     directory whose tokenizer loads without remote code (PLAN p13 / A-07)";

/// Tokenizer support failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenizerSupportError {
    /// The Python reference would execute remote model code; Rust refuses.
    UnsupportedTrustRemoteCode,
}

impl std::fmt::Display for TokenizerSupportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(TRUST_REMOTE_CODE_UNSUPPORTED)
    }
}

impl std::error::Error for TokenizerSupportError {}

/// Fail closed when remote code would be required.
///
/// # Errors
///
/// Returns [`TokenizerSupportError::UnsupportedTrustRemoteCode`] for
/// `trust_remote_code == true`; `false` is accepted.
pub fn ensure_supported_trust_remote_code(
    trust_remote_code: bool,
) -> Result<(), TokenizerSupportError> {
    if trust_remote_code {
        Err(TokenizerSupportError::UnsupportedTrustRemoteCode)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_remote_code_fails_closed_with_documented_message() {
        let error = ensure_supported_trust_remote_code(true).expect_err("must reject");
        assert_eq!(error, TokenizerSupportError::UnsupportedTrustRemoteCode);
        assert_eq!(error.to_string(), TRUST_REMOTE_CODE_UNSUPPORTED);
        assert_eq!(ensure_supported_trust_remote_code(false), Ok(()));
    }
}
