// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shared native launch-spec construction
//! (`native_engine/backends/base.py`).

use super::super::endpoint::{DeployConfig, EndpointConfig};
use super::super::models::{LaunchContext, NativeEngineError};
use super::super::ordered_json::OrderedJson;
use crate::supervisor::ProbeSpec;

/// Rebuild and validate one role-specific endpoint configuration.
///
/// # Errors
/// Propagates validation, file-read and deploy-config parsing failures.
pub fn build_endpoint_config(
    context: &LaunchContext,
    engine_type: &str,
) -> Result<(EndpointConfig, DeployConfig), NativeEngineError> {
    let mut endpoint_config = EndpointConfig::from_context(context, engine_type);
    endpoint_config.validate()?;
    let mut deploy_config = endpoint_config.load_deploy_config()?;
    if deploy_config.typed.engine_type != engine_type {
        return Err(NativeEngineError::new(format!(
            "Configured engine type {} does not match Node Manager engine type {engine_type}",
            deploy_config.typed.engine_type
        )));
    }
    if context.engine_config_overrides.is_truthy() {
        merge_engine_config_overrides(
            &mut deploy_config.engine_config,
            &context.engine_config_overrides,
            "engine_config",
        )?;
    }
    Ok((endpoint_config, deploy_config))
}

/// Merge Motor-owned launch overrides without discarding native settings.
///
/// # Errors
/// Returns an error when a nested override targets a non-object value.
pub fn merge_engine_config_overrides(
    target: &mut OrderedJson,
    overrides: &OrderedJson,
    path: &str,
) -> Result<(), NativeEngineError> {
    let Some(entries) = overrides.as_object() else {
        return Ok(());
    };
    for (key, value) in entries {
        let key_path = format!("{path}.{key}");
        if value.as_object().is_some() {
            if target.get(key).is_none() {
                target.insert(key.clone(), OrderedJson::empty_object());
            }
            let current = target
                .get_mut(key)
                .ok_or_else(|| NativeEngineError::new(format!("{key_path} is missing")))?;
            if current.as_object().is_none() {
                return Err(NativeEngineError::new(format!(
                    "{key_path} must be an object when a Motor-managed override is applied"
                )));
            }
            merge_engine_config_overrides(current, value, &key_path)?;
            continue;
        }
        target.insert(key.clone(), value.clone());
    }
    Ok(())
}

/// Readiness probe derived from the endpoint deploy configuration.
#[must_use]
pub fn probe_spec(
    endpoint_config: &EndpointConfig,
    deploy_config: &DeployConfig,
    headless: bool,
) -> ProbeSpec {
    let health = &deploy_config.typed.health_check_config;
    ProbeSpec {
        path: if endpoint_config.snapshot_metadata.is_some() {
            "/snapshot/health".to_string()
        } else {
            "/health".to_string()
        },
        timeout_seconds: u64::try_from(health.health_collector_timeout).unwrap_or(1),
        startup_timeout_seconds: u64::try_from(health.startup_timeout).unwrap_or(1),
        max_attempts: u32::try_from(health.health_collector_timeout_retry_attempts).unwrap_or(1),
        tls_config: deploy_config.infer_tls_config().cloned(),
        process_only: headless,
    }
}
