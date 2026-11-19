// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Native engine launch models
//! (`motor/node_manager/core/services/native_engine/models.py`).
//!
//! `CommandSpec` / `ProbeSpec` are shared with the process supervisor; this
//! module adds the immutable launch context and the backend output.

use std::collections::BTreeMap;

use motor_types::PDRole;

use super::endpoint::DeployConfig;
use super::ordered_json::OrderedJson;
use crate::supervisor::{CommandSpec, ProbeSpec};

/// Error raised while building one native engine launch specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeEngineError(pub String);

impl NativeEngineError {
    /// Build an error from a message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for NativeEngineError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for NativeEngineError {}

/// Complete, immutable input required to build one native engine command.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchContext {
    /// P/D role of this engine endpoint.
    pub role: PDRole,
    /// Instance id (KV engine id).
    pub instance_id: i64,
    /// Data-parallel rank (endpoint id).
    pub dp_rank: i64,
    /// Cross-node rank.
    pub node_rank: i64,
    /// Business (OpenAI API) host.
    pub host: String,
    /// Business (OpenAI API) port.
    pub business_port: i64,
    /// `user_config.json` path read by the backend.
    pub config_path: String,
    /// DP master address used by kv-transfer and cross-node rendezvous.
    pub master_dp_ip: Option<String>,
    /// Single-container KV port override.
    pub kv_port: Option<i64>,
    /// Single-container lookup RPC port override.
    pub lookup_rpc_port: Option<i64>,
    /// Single-container DP RPC port override.
    pub dp_rpc_port: Option<i64>,
    /// D2D peer IPs (`endpoint_id:ip` encoded entries, already filtered).
    pub d2d_peer_ips: Vec<String>,
    /// Final environment for the engine process.
    pub environment: BTreeMap<String, String>,
    /// Headless endpoint (PCP slave): readiness is process-only.
    pub headless: bool,
    /// Snapshot metadata path (enables `/snapshot/health` and auto checkpoint).
    pub snapshot_metadata: Option<String>,
    /// Motor-managed engine configuration overrides.
    pub engine_config_overrides: OrderedJson,
}

/// Command and readiness probe built from one validated engine config.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchSpec {
    /// Full command (argv + environment).
    pub command: CommandSpec,
    /// Readiness probe.
    pub probe: ProbeSpec,
    /// Deploy configuration the backend consumed while building the spec.
    pub deploy_config: Option<DeployConfig>,
}
