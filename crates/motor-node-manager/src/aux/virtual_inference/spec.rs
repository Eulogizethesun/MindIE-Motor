// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Immutable virtual-inference target specification
//! (`virtual_inference/spec.py`).

use motor_config::tls_config::TlsConfig;
use motor_types::{DispatchProfile, PDRole};

/// Immutable target endpoint identity; any field change requires monitor
/// replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetIdentity {
    /// Instance id.
    pub instance_id: i64,
    /// Endpoint id (DP rank).
    pub endpoint_id: i64,
    /// Host address.
    pub host: String,
    /// Business port.
    pub port: u16,
    /// Engine type name.
    pub engine_type: String,
}

/// Validation failures of [`VirtualInferenceSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecError {
    /// `request_timeout_seconds` is not a number.
    NonNumericTimeout,
    /// `request_timeout_seconds` is not positive.
    NonPositiveTimeout,
    /// Only vLLM implements the virtual-inference probes.
    UnsupportedEngine(String),
}

impl std::fmt::Display for SpecError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonNumericTimeout => {
                formatter.write_str("request_timeout_seconds must be a number")
            }
            Self::NonPositiveTimeout => formatter.write_str("request_timeout_seconds must be > 0"),
            Self::UnsupportedEngine(engine) => {
                write!(
                    formatter,
                    "Unsupported engine type for virtual inference: {engine}"
                )
            }
        }
    }
}

impl std::error::Error for SpecError {}

/// Immutable vLLM virtual-inference config for one DP0 target.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualInferenceSpec {
    /// Instance id.
    pub instance_id: i64,
    /// Endpoint id (DP rank).
    pub endpoint_id: i64,
    /// Host address.
    pub host: String,
    /// Business port.
    pub port: u16,
    /// Pipeline role.
    pub role: PDRole,
    /// Engine type.
    pub engine_type: String,
    /// Model name used by the completion request.
    pub model_name: String,
    /// Dispatch profile.
    pub dispatch_profile: DispatchProfile,
    /// Client TLS material.
    pub tls_config: Option<TlsConfig>,
    /// Virtual inference enabled by deploy health-check config.
    pub enabled: bool,
    /// AI Cube usage threshold in percent.
    pub npu_usage_threshold: i64,
    /// Consecutive failures before the endpoint is marked abnormal.
    pub max_failure_count: u32,
    /// vLLM per-request timeout.
    pub request_timeout_seconds: f64,
}

impl VirtualInferenceSpec {
    /// Validate the per-request timeout (`spec.py` `__post_init__`).
    ///
    /// # Errors
    /// [`SpecError::NonPositiveTimeout`] when the timeout is not positive.
    pub fn validate(&self) -> Result<(), SpecError> {
        if !self.request_timeout_seconds.is_finite() || self.request_timeout_seconds <= 0.0 {
            return Err(SpecError::NonPositiveTimeout);
        }
        Ok(())
    }

    /// Validate the engine type (`VirtualInferenceWorker.__init__`).
    ///
    /// # Errors
    /// [`SpecError::UnsupportedEngine`] for a non-vLLM engine.
    pub fn validate_engine(&self) -> Result<(), SpecError> {
        if self.engine_type.trim().to_lowercase() != "vllm" {
            return Err(SpecError::UnsupportedEngine(self.engine_type.clone()));
        }
        Ok(())
    }

    /// Target identity used to reconcile monitors.
    #[must_use]
    pub fn identity(&self) -> TargetIdentity {
        TargetIdentity {
            instance_id: self.instance_id,
            endpoint_id: self.endpoint_id,
            host: self.host.clone(),
            port: self.port,
            engine_type: self.engine_type.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(timeout: f64, engine: &str) -> VirtualInferenceSpec {
        VirtualInferenceSpec {
            instance_id: 1,
            endpoint_id: 0,
            host: "127.0.0.1".to_string(),
            port: 8000,
            role: PDRole::Decode,
            engine_type: engine.to_string(),
            model_name: "model".to_string(),
            dispatch_profile: DispatchProfile::Trigger,
            tls_config: None,
            enabled: true,
            npu_usage_threshold: 50,
            max_failure_count: 3,
            request_timeout_seconds: timeout,
        }
    }

    #[test]
    fn timeout_must_be_positive() {
        assert_eq!(
            spec(0.0, "vllm").validate(),
            Err(SpecError::NonPositiveTimeout)
        );
        assert_eq!(
            spec(-1.0, "vllm").validate(),
            Err(SpecError::NonPositiveTimeout)
        );
        assert_eq!(
            spec(f64::NAN, "vllm").validate(),
            Err(SpecError::NonPositiveTimeout)
        );
        assert!(spec(5.0, "vllm").validate().is_ok());
    }

    #[test]
    fn only_vllm_is_supported_and_case_is_ignored() {
        assert_eq!(
            spec(5.0, "sglang").validate_engine(),
            Err(SpecError::UnsupportedEngine("sglang".to_string()))
        );
        assert!(spec(5.0, " VLLM ").validate_engine().is_ok());
    }

    #[test]
    fn identity_contains_only_target_fields() {
        let spec = spec(5.0, "vllm");
        assert_eq!(
            spec.identity(),
            TargetIdentity {
                instance_id: 1,
                endpoint_id: 0,
                host: "127.0.0.1".to_string(),
                port: 8000,
                engine_type: "vllm".to_string(),
            }
        );
    }
}
