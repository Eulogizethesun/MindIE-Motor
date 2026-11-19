// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Port of the cluster-free half of `examples/deployer/lib/a5_host_nic.py`.
//!
//! `env.json` selects the ScaleOut path through
//! `ASCEND_GLOBAL_RESOURCE_CONFIG.comm_resource_config.protocol_desc`:
//! `uboe:device` / `ub_ctp:device` enable the host-nic overlay, and
//! `ub_rtp:device` additionally asks for `hostNetwork`.

use crate::deploy_utils::{is_truthy, python_str};
use crate::json::JsonValue;

const A5_UBOE_RESOURCE_CONFIG_KEY: &str = "ASCEND_GLOBAL_RESOURCE_CONFIG";
const PROTOCOL_DESC_KEY: &str = "comm_resource_config.protocol_desc";
const A5_HOST_NIC_PROTOCOL_TOKENS: &[&str] = &["uboe:device", "ub_ctp:device", "ub_rtp:device"];
const A5_UBG_PROTOCOL_TOKEN: &str = "ub_rtp:device";
const A5_HOST_NIC_ENV_SECTIONS: &[&str] = &[
    "motor_common_env",
    "motor_engine_prefill_env",
    "motor_engine_decode_env",
    "motor_engine_encode_env",
    "motor_engine_union_env",
];

fn protocol_desc_items(payload: &JsonValue) -> Option<Vec<&JsonValue>> {
    let payload = payload.as_object()?;
    let desc = payload
        .iter()
        .find(|(key, _)| key == PROTOCOL_DESC_KEY)
        .map(|(_, value)| value)?;
    Some(match desc {
        JsonValue::Array(items) => items.iter().collect(),
        other => vec![other],
    })
}

/// Python `agrc_requests_host_nic_overlay`.
pub fn agrc_requests_host_nic_overlay(value: Option<&JsonValue>) -> bool {
    let Some(value) = value else {
        return false;
    };
    if value.is_object() {
        return protocol_desc_items(value)
            .map(|items| {
                items.iter().any(|item| {
                    let text = python_str(item);
                    A5_HOST_NIC_PROTOCOL_TOKENS
                        .iter()
                        .any(|token| text.contains(token))
                })
            })
            .unwrap_or(false);
    }
    let JsonValue::Str(text) = value else {
        let text = python_str(value);
        return agrc_requests_host_nic_overlay_text(text.trim());
    };
    agrc_requests_host_nic_overlay_text(text.trim())
}

fn agrc_requests_host_nic_overlay_text(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let compact = text.replace(' ', "");
    if A5_HOST_NIC_PROTOCOL_TOKENS
        .iter()
        .any(|token| compact.contains(token))
    {
        return true;
    }
    match JsonValue::parse(text) {
        Ok(payload) => agrc_requests_host_nic_overlay(Some(&payload)) && payload.is_object(),
        Err(_) => false,
    }
}

/// Python `agrc_requests_ubg_host_network`.
pub fn agrc_requests_ubg_host_network(value: Option<&JsonValue>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let payload = match value {
        JsonValue::Str(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return false;
            }
            match JsonValue::parse(trimmed) {
                Ok(parsed) => parsed,
                Err(_) => return false,
            }
        }
        other => other.clone(),
    };
    let Some(items) = protocol_desc_items(&payload) else {
        return false;
    };
    items.iter().any(|item| {
        python_str(item)
            .replace(' ', "")
            .contains(A5_UBG_PROTOCOL_TOKEN)
    })
}

fn env_requests_agrc(env_config: &JsonValue, predicate: fn(Option<&JsonValue>) -> bool) -> bool {
    for section in A5_HOST_NIC_ENV_SECTIONS {
        let Some(role_env) = env_config.get(section) else {
            continue;
        };
        if !role_env.is_object() {
            continue;
        }
        if is_truthy(role_env) && predicate(role_env.get(A5_UBOE_RESOURCE_CONFIG_KEY)) {
            return true;
        }
    }
    false
}

/// Python `env_requests_a5_host_nic_overlay`.
pub fn env_requests_a5_host_nic_overlay(env_config: &JsonValue) -> bool {
    env_requests_agrc(env_config, agrc_requests_host_nic_overlay)
}

/// Python `env_requests_a5_ubg_host_network`.
pub fn env_requests_a5_ubg_host_network(env_config: &JsonValue) -> bool {
    env_requests_agrc(env_config, agrc_requests_ubg_host_network)
}
