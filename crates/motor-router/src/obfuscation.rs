// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Fail-closed gate for the native `ai_asset_obfuscate` SDK.
//!
//! `ai_asset_obfuscate` ships as a native `.so`, not as a process, so it cannot
//! take the argv-exemption route of other native dependencies (PLAN §p14 key
//! risk / capability matrix `p14-b1`). The default build has no Rust
//! implementation and must refuse to start when obfuscation is configured.
//! The opt-in `obfuscation-sdk` feature (default off, A5) does **not** lift the
//! gate before an FFI loader is delivered: it only compiles the placeholder
//! module. `ensure_obfuscation_supported(true)` therefore fails closed with and
//! without the feature (PLAN A5, 55th revision).
//!
//! `obfuscation-reject` is a negative-test-only switch: the gate runs
//! `cargo test -p motor-router --features obfuscation-reject --test
//! obfuscation_fail_closed` and requires a non-zero exit whose stderr carries
//! [`OBFUSCATION_REJECT_MESSAGE`], proving the gate cannot silently pass.

/// Failure returned when obfuscation is configured without a usable SDK.
pub const OBFUSCATION_UNAVAILABLE_MESSAGE: &str = "ai-asset-obfuscate is unavailable: the native SDK has no Rust implementation (capability matrix p14-b1)";

/// Agreed stderr text of the `obfuscation-reject` negative test.
pub const OBFUSCATION_REJECT_MESSAGE: &str =
    "obfuscation-reject: fail-closed negative test (ai-asset-obfuscate has no Rust implementation)";

/// Result of the startup obfuscation check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObfuscationError {
    /// Stable failure message (also used in the not-proven entry).
    pub message: String,
}

impl std::fmt::Display for ObfuscationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ObfuscationError {}

/// Refuse to start when obfuscation is configured.
///
/// # Errors
///
/// Returns [`ObfuscationError`] whenever `enabled` is true. The `obfuscation-sdk`
/// feature is a placeholder until the FFI loader (dlopen + reference parity)
/// lands in the same commit as the A5 semantic change; until then neither build
/// may admit obfuscated inference.
pub fn ensure_obfuscation_supported(enabled: bool) -> Result<(), ObfuscationError> {
    if !enabled {
        return Ok(());
    }
    Err(ObfuscationError {
        message: OBFUSCATION_UNAVAILABLE_MESSAGE.to_string(),
    })
}
