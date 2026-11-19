// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Engine-specific native launch backends
//! (`motor/node_manager/core/services/native_engine/{backends,factory}.py`).
//!
//! Backends are stateless: one [`LaunchContext`] becomes one immutable
//! [`LaunchSpec`]. `vllm` and `sglang` select their CLI builder explicitly
//! (Rust has no import side effects).

pub mod base;
pub mod sglang;
pub mod vllm;

use super::models::{LaunchContext, LaunchSpec, NativeEngineError};

/// Stateless conversion from launch context to a native launch specification.
pub trait NativeEngineBackend: Send + Sync {
    /// Engine type literal (`vllm` / `sglang`).
    fn engine_type(&self) -> &'static str;

    /// Validate one endpoint and build its immutable launch specification.
    ///
    /// # Errors
    /// Returns configuration/validation failures.
    fn prepare(&self, context: &LaunchContext) -> Result<LaunchSpec, NativeEngineError>;
}

/// Return the stateless backend for the configured engine type.
///
/// # Errors
/// `Unsupported engine type: {engine_type}` for unknown or empty types.
pub fn get_backend(
    engine_type: Option<&str>,
) -> Result<Box<dyn NativeEngineBackend>, NativeEngineError> {
    let normalized = engine_type.unwrap_or_default().trim().to_ascii_lowercase();
    match normalized.as_str() {
        "vllm" => Ok(Box::new(vllm::VllmBackend::default())),
        "sglang" => Ok(Box::new(sglang::SglangBackend)),
        _ => Err(NativeEngineError::new(format!(
            "Unsupported engine type: {}",
            engine_type.unwrap_or_default()
        ))),
    }
}
