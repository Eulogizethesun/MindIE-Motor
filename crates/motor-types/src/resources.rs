// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Instance / endpoint resource DTOs (PLAN.md A3, p2).
//!
//! Field names, optionality and defaults mirror
//! `motor/common/resources/{instance,endpoint}.py` at the frozen tag.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::ids::{EndpointStatus, InsStatus};

/// Compute-load ledger attached to an endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workload {
    /// Active compute load in token units.
    #[serde(default)]
    pub active_tokens: f64,
}

impl Default for Workload {
    fn default() -> Self {
        Self { active_tokens: 0.0 }
    }
}

impl Workload {
    /// Compute-load score; PD roles are unified on token accounting.
    #[must_use]
    pub fn calculate_workload_score(&self) -> f64 {
        self.active_tokens
    }
}

/// Device descriptor attached to an endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    #[serde(default)]
    pub device_ip: Option<String>,
    pub device_id: String,
    pub rank_id: String,
    #[serde(default)]
    pub super_device_id: Option<String>,
}

/// One engine endpoint of an instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Endpoint {
    /// Endpoint ID, associated with the data-parallel rank id.
    pub id: i64,
    pub ip: String,
    pub business_port: String,
    #[serde(default)]
    pub bootstrap_port: Option<u16>,
    #[serde(default)]
    pub kv_events_port: Option<u16>,
    #[serde(default)]
    pub kv_replay_port: Option<u16>,
    #[serde(default)]
    pub status: EndpointStatus,
    #[serde(default)]
    pub device_infos: Vec<DeviceInfo>,
    /// Last heartbeat timestamp (unix seconds).
    #[serde(default)]
    pub hb_timestamp: f64,
    #[serde(default)]
    pub workload: Workload,
    #[serde(default)]
    pub headless: bool,
    /// Unused; kept so older payloads still parse.
    #[serde(default)]
    pub engine_rank: Option<i64>,
}

impl Endpoint {
    /// The only DP rank Motor stores: the endpoint id.
    #[must_use]
    pub fn engine_dp_rank(&self) -> i64 {
        self.id
    }

    /// Liveness check against a sampled timestamp.
    #[must_use]
    pub fn is_alive(&self, timestamp: f64, heartbeat_timeout: u64) -> bool {
        (timestamp - self.hb_timestamp) <= heartbeat_timeout as f64
    }
}

/// Node manager registration data stored on an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeManagerInfo {
    pub pod_ip: String,
    pub port: String,
    #[serde(default)]
    pub device_num: i64,
}

/// Deployment-level engine FT capabilities reported by NodeManager.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FtCapabilitySnapshot {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub scale_down_supported: bool,
    #[serde(default)]
    pub external_lb: bool,
    #[serde(default)]
    pub auto_recovery: bool,
    #[serde(default)]
    pub fused_mc2_enabled: bool,
    #[serde(default)]
    pub eplb_enabled: bool,
    #[serde(default)]
    pub num_redundant_experts: i64,
}

/// Parallelism sizes and distributed-process group settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParallelConfig {
    #[serde(default = "one")]
    pub dp_size: i64,
    #[serde(default = "one")]
    pub pcp_size: i64,
    #[serde(default = "one")]
    pub tp_size: i64,
    #[serde(default = "one")]
    pub ep_size: i64,
    #[serde(default = "one")]
    pub pp_size: i64,
    #[serde(default = "one")]
    pub world_size: i64,
    #[serde(default = "one")]
    pub local_world_size: i64,
    #[serde(default = "default_dp_master_port")]
    pub dp_master_port: i64,
}

const fn one() -> i64 {
    1
}

const fn default_dp_master_port() -> i64 {
    29500
}

impl Default for ParallelConfig {
    fn default() -> Self {
        Self::new(1, 1, 1, None, 1, None, None, 29500, false)
    }
}

impl ParallelConfig {
    /// Mirrors the Python constructor: zero/omitted world sizes are derived, and
    /// `enable_ep` forces `ep_size = world_size`.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        dp_size: i64,
        pcp_size: i64,
        tp_size: i64,
        ep_size: Option<i64>,
        pp_size: i64,
        world_size: Option<i64>,
        local_world_size: Option<i64>,
        dp_master_port: i64,
        enable_ep: bool,
    ) -> Self {
        let mut world_size = world_size.unwrap_or(0);
        let mut local_world_size = local_world_size.unwrap_or(0);
        if world_size == 0 {
            world_size = dp_size * pcp_size * tp_size * pp_size;
        }
        if local_world_size == 0 {
            local_world_size = pcp_size * tp_size * pp_size;
        }
        let ep_size = if enable_ep {
            world_size
        } else {
            ep_size.unwrap_or(1)
        };
        Self {
            dp_size,
            pcp_size,
            tp_size,
            ep_size,
            pp_size,
            world_size,
            local_world_size,
            dp_master_port,
        }
    }
}

/// A group of endpoints serving one model (prefill or decode).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    pub job_name: String,
    pub model_name: String,
    #[serde(default)]
    pub engine_type: Option<String>,
    #[serde(default)]
    pub dispatch_capabilities: Vec<String>,
    #[serde(default)]
    pub ft_capability: FtCapabilitySnapshot,
    pub id: i64,
    pub role: String,
    #[serde(default)]
    pub status: InsStatus,
    #[serde(default)]
    pub parallel_config: Option<ParallelConfig>,
    #[serde(default = "default_true")]
    pub enable_multi_endpoints: bool,
    #[serde(default)]
    pub node_managers: Vec<NodeManagerInfo>,
    /// Endpoints keyed by pod IP, then by endpoint id.
    #[serde(default)]
    pub endpoints: BTreeMap<String, BTreeMap<i64, Endpoint>>,
    #[serde(default)]
    pub gathered_workload: Workload,
}

const fn default_true() -> bool {
    true
}

impl Instance {
    /// Count every endpoint across pods.
    #[must_use]
    pub fn endpoints_num(&self) -> usize {
        self.endpoints.values().map(BTreeMap::len).sum()
    }

    /// True when any registered node manager owns `pod_ip`.
    #[must_use]
    pub fn has_node_mgr(&self, pod_ip: &str) -> bool {
        self.node_managers.iter().any(|info| info.pod_ip == pod_ip)
    }

    /// Append a node-manager record unless an identical one already exists.
    ///
    /// Mirrors `Instance.add_node_mgr`: all fields (including `device_num`)
    /// take part in the comparison.
    pub fn add_node_mgr(&mut self, pod_ip: &str, port: &str, device_num: i64) {
        let info = NodeManagerInfo {
            pod_ip: pod_ip.to_string(),
            port: port.to_string(),
            device_num,
        };
        if !self.node_managers.contains(&info) {
            self.node_managers.push(info);
        }
    }

    /// Remove the first node-manager record matching `(pod_ip, port)`.
    pub fn del_node_mgr(&mut self, pod_ip: &str, port: &str) {
        if let Some(index) = self
            .node_managers
            .iter()
            .position(|info| info.pod_ip == pod_ip && info.port == port)
        {
            self.node_managers.remove(index);
        }
    }

    /// Replace a pod's endpoint mapping (Python replaces the whole dict).
    pub fn add_endpoints(&mut self, pod_ip: &str, endpoints: BTreeMap<i64, Endpoint>) {
        self.endpoints.insert(pod_ip.to_string(), endpoints);
    }

    /// Remove a pod's endpoint mapping if present.
    pub fn del_endpoints(&mut self, pod_ip: &str) {
        self.endpoints.remove(pod_ip);
    }

    /// Every endpoint across registered pods, ordered by pod IP then id.
    #[must_use]
    pub fn all_endpoints(&self, include_headless: bool) -> Vec<Endpoint> {
        let mut endpoints: Vec<Endpoint> = self
            .endpoints
            .values()
            .flat_map(|pod| pod.values())
            .filter(|endpoint| include_headless || !endpoint.headless)
            .cloned()
            .collect();
        endpoints
            .sort_by(|left, right| left.ip.cmp(&right.ip).then_with(|| left.id.cmp(&right.id)));
        endpoints
    }

    /// Registered node-manager records.
    #[must_use]
    pub fn get_node_managers(&self) -> &[NodeManagerInfo] {
        &self.node_managers
    }
}
