// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Engine P/D dispatch profiles (`motor/common/resources/dispatch.py`).

use serde_json::Value;

/// Coordinator dispatch execution plan for P/D separated inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchPlan {
    ConcurrentEngineSync,
    PrefillHandoffDecode,
    DecodeColocation,
}

impl DispatchPlan {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ConcurrentEngineSync => "concurrent_engine_sync",
            Self::PrefillHandoffDecode => "prefill_handoff_decode",
            Self::DecodeColocation => "decode_colocation",
        }
    }
}

/// Engine-side P/D coordination profile inferred from kv-transfer configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchProfile {
    Trigger,
    Handoff,
    Bootstrap,
    Unknown,
}

impl DispatchProfile {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trigger => "trigger",
            Self::Handoff => "handoff",
            Self::Bootstrap => "bootstrap",
            Self::Unknown => "unknown",
        }
    }
}

/// Invalid explicit `dispatch_profile` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchProfileError(pub String);

impl std::fmt::Display for DispatchProfileError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for DispatchProfileError {}

const DISPATCH_PROFILE_KEY: &str = "dispatch_profile";
const KV_TRANSFER_CONFIG_KEY: &str = "kv_transfer_config";
const KV_CONNECTOR_KEY: &str = "kv_connector";
const KV_CONNECTOR_EXTRA_CONFIG_KEY: &str = "kv_connector_extra_config";
const KV_CONNECTORS_KEY: &str = "connectors";

const VLLM_HANDOFF_CONNECTORS: [&str; 4] = [
    "mooncakeconnectorv1",
    "mooncakeconnectorv2",
    "mooncakehybridconnector",
    "nixlconnector",
];
const VLLM_TRIGGER_CONNECTORS: [&str; 1] = ["mooncakelayerwiseconnector"];

/// Classify the engine's P/D coordination semantics from explicit config or whitelist.
///
/// # Errors
/// Returns [`DispatchProfileError`] for an explicit profile that is not one of
/// `trigger|handoff|bootstrap|unknown` or the two plan aliases.
pub fn classify_vllm_dispatch_profile(
    engine_config: &Value,
    explicit_profile: Option<&str>,
) -> Result<DispatchProfile, DispatchProfileError> {
    let configured = explicit_profile
        .map(ToOwned::to_owned)
        .or_else(|| config_get(engine_config, DISPATCH_PROFILE_KEY).map(value_to_string));
    if let Some(profile) = parse_explicit_profile(configured.as_deref())? {
        return Ok(profile);
    }
    let kv_transfer_config =
        config_get(engine_config, KV_TRANSFER_CONFIG_KEY).unwrap_or(&Value::Null);
    Ok(classify_kv_transfer_config(kv_transfer_config))
}

/// Capabilities implied by a dispatch profile.
#[must_use]
pub fn dispatch_capabilities_for_profile(profile: DispatchProfile) -> Vec<String> {
    match profile {
        DispatchProfile::Handoff => vec![DispatchPlan::PrefillHandoffDecode.as_str().to_string()],
        DispatchProfile::Trigger | DispatchProfile::Bootstrap => {
            vec![DispatchPlan::ConcurrentEngineSync.as_str().to_string()]
        }
        DispatchProfile::Unknown => Vec::new(),
    }
}

/// Whether a recognized connector can ignore absent transfer metadata.
#[must_use]
pub fn supports_vllm_decode_colocation(engine_config: &Value) -> bool {
    let kv_transfer_config =
        config_get(engine_config, KV_TRANSFER_CONFIG_KEY).unwrap_or(&Value::Null);
    classify_kv_transfer_config(kv_transfer_config) != DispatchProfile::Unknown
}

fn classify_kv_transfer_config(kv_transfer_config: &Value) -> DispatchProfile {
    let Some(config) = kv_transfer_config.as_object() else {
        return DispatchProfile::Unknown;
    };
    let connector = normalized(config.get(KV_CONNECTOR_KEY));
    if connector == "multiconnector" || connector == "ascendmulticonnector" {
        return classify_multi_connector(config.get(KV_CONNECTOR_EXTRA_CONFIG_KEY));
    }
    if VLLM_HANDOFF_CONNECTORS.contains(&connector.as_str()) {
        return DispatchProfile::Handoff;
    }
    if VLLM_TRIGGER_CONNECTORS.contains(&connector.as_str()) {
        return DispatchProfile::Trigger;
    }
    DispatchProfile::Unknown
}

fn classify_multi_connector(extra_config: Option<&Value>) -> DispatchProfile {
    let Some(extra) = extra_config.and_then(Value::as_object) else {
        return DispatchProfile::Unknown;
    };
    let Some(connectors) = extra.get(KV_CONNECTORS_KEY).and_then(Value::as_array) else {
        return DispatchProfile::Unknown;
    };
    if connectors.len() < 2 {
        return DispatchProfile::Unknown;
    }
    classify_kv_transfer_config(&connectors[0])
}

fn parse_explicit_profile(
    value: Option<&str>,
) -> Result<Option<DispatchProfile>, DispatchProfileError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Ok(None);
    }
    if normalized == DispatchPlan::PrefillHandoffDecode.as_str() {
        return Ok(Some(DispatchProfile::Handoff));
    }
    if normalized == DispatchPlan::ConcurrentEngineSync.as_str() {
        return Ok(Some(DispatchProfile::Trigger));
    }
    match normalized.as_str() {
        "trigger" => Ok(Some(DispatchProfile::Trigger)),
        "handoff" => Ok(Some(DispatchProfile::Handoff)),
        "bootstrap" => Ok(Some(DispatchProfile::Bootstrap)),
        "unknown" => Ok(None),
        _ => Err(DispatchProfileError(format!(
            "Unsupported dispatch_profile {raw:?}. Allowed values: trigger, handoff, bootstrap."
        ))),
    }
}

fn config_get<'a>(config: &'a Value, key: &str) -> Option<&'a Value> {
    config.as_object().and_then(|object| object.get(key))
}

fn value_to_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn normalized(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}
