// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Engine register state (`motor/node_manager/core/register_manager.py`).
//!
//! The register manager owns the launch parameters persisted from the start
//! command, validates start commands against the local configuration, and
//! builds the register/re-register messages. Snapshot restore glue belongs to
//! p7; this module keeps the checkpoint gate the heartbeat loop consumes.

use std::collections::BTreeMap;

use motor_config::node_manager::NodeManagerConfig;
use motor_types::{Endpoint, Ranktable, RegisterMsg, ReregisterMsg, StartCmdMsg};

use crate::error::NodeManagerError;

/// Parameters needed to relaunch the engines in place.
#[derive(Debug, Clone, PartialEq)]
pub struct RestartParams {
    /// Instance role (`prefill` / `decode` / `union`).
    pub role: String,
    /// Endpoints managed by this NodeManager.
    pub endpoints: Vec<Endpoint>,
    /// Instance id from the start command.
    pub instance_id: i64,
    /// Master DP IP.
    pub master_dp_ip: String,
    /// Ready peer instance IPs for D2D weight transfer.
    pub d2d_peer_ips: Option<Vec<String>>,
    /// Node rank assigned by the Controller.
    pub node_rank: i64,
    /// Extra environment merged into the engine launch env.
    pub extra_env: BTreeMap<String, String>,
}

/// Snapshot checkpoint gate consumed by the heartbeat loop.
pub trait SnapshotCheckpoint {
    /// `RegisterManager.is_engine_checkpoint_done()`.
    fn is_engine_checkpoint_done(&mut self) -> bool;
}

/// Snapshot disabled: checkpoint is always done.
#[derive(Debug, Default)]
pub struct NoSnapshot;

impl SnapshotCheckpoint for NoSnapshot {
    fn is_engine_checkpoint_done(&mut self) -> bool {
        true
    }
}

/// Launch parameters persisted from the start command.
#[derive(Debug, Clone, Default)]
pub struct RegisterState {
    /// Endpoints from the last valid start command.
    pub endpoints: Vec<Endpoint>,
    /// Instance id.
    pub instance_id: i64,
    /// Ready peer instance IPs.
    pub d2d_peer_ips: Option<Vec<String>>,
    /// Node rank.
    pub node_rank: i64,
    /// Master DP IP.
    pub master_dp_ip: String,
    /// Instance role.
    pub role: String,
    /// Extra launch environment.
    pub extra_env: BTreeMap<String, String>,
    /// Whether a start command was accepted.
    pub is_working: bool,
    /// Whether this node hosts the DP0 engine (snapshot master).
    pub is_snapshot_master: bool,
    /// Ranktable from the start command.
    pub ranktable: Option<Ranktable>,
}

impl RegisterState {
    /// Empty state (no start command accepted yet).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate and record one start command.
    ///
    /// Returns `false` when the command does not match the local job name,
    /// endpoint count or pod IP (the route maps it to HTTP 422).
    pub fn parse_start_cmd(
        &mut self,
        start_cmd: &StartCmdMsg,
        config: &NodeManagerConfig,
        restored_from_snapshot: bool,
    ) -> bool {
        if !Self::check_cmd_parameters(start_cmd, config) {
            return false;
        }
        self.instance_id = start_cmd.instance_id;
        self.endpoints.clone_from(&start_cmd.endpoints);
        self.d2d_peer_ips.clone_from(&start_cmd.d2d_peer_ips);
        self.node_rank = start_cmd.node_rank;
        self.master_dp_ip.clone_from(&start_cmd.master_dp_ip);
        self.role.clone_from(&start_cmd.role);
        self.extra_env = start_cmd.extra_env.clone();
        self.is_working = true;
        if config.snapshot_config.enable_snapshot && !restored_from_snapshot && self.node_rank == 0
        {
            self.is_snapshot_master = true;
        }
        self.ranktable.clone_from(&start_cmd.ranktable);
        true
    }

    /// Validation predicate used by [`Self::parse_start_cmd`].
    #[must_use]
    pub fn check_cmd_parameters(start_cmd: &StartCmdMsg, config: &NodeManagerConfig) -> bool {
        let job_matches = config.basic_config.job_name.as_deref() == Some(&start_cmd.job_name);
        let endpoint_count_matches = i64::try_from(start_cmd.endpoints.len()).unwrap_or(i64::MAX)
            == config.endpoint_config.endpoint_num;
        let pod_ip = config.api_config.pod_ip.as_deref().unwrap_or("");
        let ips_match = start_cmd
            .endpoints
            .iter()
            .all(|endpoint| endpoint.ip == pod_ip);
        job_matches && endpoint_count_matches && ips_match
    }

    /// Snapshot of the relaunch parameters, or `None` when nothing was started.
    #[must_use]
    pub fn get_restart_params(&self) -> Option<RestartParams> {
        if self.instance_id <= 0 || self.endpoints.is_empty() || self.role.is_empty() {
            return None;
        }
        Some(RestartParams {
            role: self.role.clone(),
            endpoints: self.endpoints.clone(),
            instance_id: self.instance_id,
            master_dp_ip: self.master_dp_ip.clone(),
            d2d_peer_ips: self.d2d_peer_ips.clone(),
            node_rank: self.node_rank,
            extra_env: self.extra_env.clone(),
        })
    }

    /// Build the registration message (`RegisterMsg`), or `None` when the job
    /// name is missing.
    #[must_use]
    pub fn build_register_msg(&self, config: &NodeManagerConfig) -> Option<RegisterMsg> {
        let job_name = config.basic_config.job_name.clone()?;
        Some(RegisterMsg {
            job_name,
            model_name: config.basic_config.model_name.clone(),
            engine_type: config.basic_config.engine_type.clone(),
            dispatch_capabilities: config.basic_config.dispatch_capabilities.clone(),
            ft_capability: config.basic_config.ft_capability.clone(),
            role: config.basic_config.role.as_str().to_string(),
            pod_ip: config.api_config.pod_ip.clone().unwrap_or_default(),
            business_port: config.endpoint_config.service_ports.clone(),
            bootstrap_port: config
                .endpoint_config
                .bootstrap_port
                .and_then(|port| u16::try_from(port).ok()),
            nm_port: config.api_config.node_manager_port.to_string(),
            parallel_config: config.basic_config.parallel_config.clone(),
            enable_multi_endpoints: config.basic_config.enable_multi_endpoints,
            device_num: config.basic_config.device_num,
            ranktable: self.ranktable.clone(),
            nnodes: config.basic_config.nnodes,
            is_master: self.is_snapshot_master,
        })
    }

    /// Build the re-registration message, or `None` when the job name is
    /// missing / nothing was started.
    #[must_use]
    pub fn build_reregister_msg(&self, config: &NodeManagerConfig) -> Option<ReregisterMsg> {
        let job_name = config.basic_config.job_name.clone()?;
        if self.endpoints.is_empty() || self.instance_id <= 0 {
            return None;
        }
        Some(ReregisterMsg {
            job_name,
            model_name: config.basic_config.model_name.clone(),
            engine_type: config.basic_config.engine_type.clone(),
            dispatch_capabilities: config.basic_config.dispatch_capabilities.clone(),
            ft_capability: config.basic_config.ft_capability.clone(),
            instance_id: self.instance_id,
            role: config.basic_config.role.as_str().to_string(),
            pod_ip: config.api_config.pod_ip.clone().unwrap_or_default(),
            nm_port: config.api_config.node_manager_port.to_string(),
            parallel_config: config.basic_config.parallel_config.clone(),
            enable_multi_endpoints: config.basic_config.enable_multi_endpoints,
            device_num: config.basic_config.device_num,
            endpoints: self.endpoints.clone(),
            nnodes: config.basic_config.nnodes,
            node_rank: self.node_rank,
        })
    }

    /// Write the instance ranktable as JSON (`json.dump(indent=2)`).
    ///
    /// # Errors
    /// Returns [`NodeManagerError::Spawn`] with the I/O or serde text.
    pub fn write_ranktable(&self, path: &std::path::Path) -> Result<(), NodeManagerError> {
        let Some(ranktable) = &self.ranktable else {
            return Ok(());
        };
        let text = serde_json::to_string_pretty(ranktable)
            .map_err(|error| NodeManagerError::Spawn(error.to_string()))?;
        std::fs::write(path, text).map_err(|error| NodeManagerError::Spawn(error.to_string()))
    }
}
