// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! NodeManager <-> Controller HTTP messages (A3 shared DTOs).
//!
//! Mirrors `motor/common/resources/http_msg_spec.py` for the messages the
//! NodeManager main chain sends and receives: registration, re-registration,
//! heartbeat and the start command. Field declaration order matches the Python
//! pydantic models so `serde_json` output keeps the frozen byte order.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::EndpointStatus;
use crate::resources::{DeviceInfo, Endpoint, FtCapabilitySnapshot, Instance, ParallelConfig};

/// One server entry of a ranktable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub server_id: String,
    pub container_ip: String,
    pub device: Vec<DeviceInfo>,
}

/// Instance ranktable shared by every engine family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ranktable {
    pub version: String,
    pub status: String,
    pub server_count: String,
    pub server_list: Vec<ServerInfo>,
}

/// Registration message sent from NodeManager to Controller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterMsg {
    pub job_name: String,
    pub model_name: String,
    #[serde(default)]
    pub engine_type: Option<String>,
    #[serde(default)]
    pub dispatch_capabilities: Vec<String>,
    #[serde(default)]
    pub ft_capability: FtCapabilitySnapshot,
    pub role: String,
    pub pod_ip: String,
    pub business_port: Vec<String>,
    #[serde(default)]
    pub bootstrap_port: Option<u16>,
    pub nm_port: String,
    pub parallel_config: ParallelConfig,
    #[serde(default = "default_true")]
    pub enable_multi_endpoints: bool,
    pub device_num: i64,
    #[serde(default)]
    pub ranktable: Option<Ranktable>,
    #[serde(default = "default_one")]
    pub nnodes: i64,
    #[serde(default)]
    pub is_master: bool,
}

const fn default_true() -> bool {
    true
}

const fn default_one() -> i64 {
    1
}

/// Start command sent from Controller to NodeManager.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartCmdMsg {
    pub job_name: String,
    pub role: String,
    pub instance_id: i64,
    pub endpoints: Vec<Endpoint>,
    pub master_dp_ip: String,
    #[serde(default)]
    pub ranktable: Option<Ranktable>,
    #[serde(default)]
    pub d2d_peer_ips: Option<Vec<String>>,
    #[serde(default)]
    pub node_rank: i64,
    #[serde(default)]
    pub extra_env: BTreeMap<String, String>,
}

/// Re-registration message sent after a Controller restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReregisterMsg {
    pub job_name: String,
    pub model_name: String,
    #[serde(default)]
    pub engine_type: Option<String>,
    #[serde(default)]
    pub dispatch_capabilities: Vec<String>,
    #[serde(default)]
    pub ft_capability: FtCapabilitySnapshot,
    pub instance_id: i64,
    pub role: String,
    pub pod_ip: String,
    pub nm_port: String,
    pub parallel_config: ParallelConfig,
    #[serde(default = "default_true")]
    pub enable_multi_endpoints: bool,
    #[serde(default)]
    pub device_num: i64,
    pub endpoints: Vec<Endpoint>,
    #[serde(default = "default_one")]
    pub nnodes: i64,
    #[serde(default)]
    pub node_rank: i64,
}

/// Heartbeat message sent from NodeManager to Controller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeartbeatMsg {
    pub job_name: String,
    pub ins_id: i64,
    pub ip: String,
    pub status: BTreeMap<i64, EndpointStatus>,
}

/// Instance event type pushed to the Coordinator
/// (`http_msg_spec.EventType`, p8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventType {
    Add,
    Del,
    Set,
    Pause,
    Resume,
}

impl EventType {
    /// Frozen wire literal.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Del => "del",
            Self::Set => "set",
            Self::Pause => "pause",
            Self::Resume => "resume",
        }
    }
}

/// Instance refresh message sent to the Coordinator (`http_msg_spec.InsEventMsg`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsEventMsg {
    pub event: EventType,
    pub instances: Vec<Instance>,
}

impl InsEventMsg {
    /// Reject duplicate instance ids before consumers build an id-keyed map.
    pub fn validate_unique_instance_ids(&self) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        for instance in &self.instances {
            if !seen.insert(instance.id) {
                return Err("duplicate instance IDs in one request".to_string());
            }
        }
        Ok(())
    }
}

/// Terminate-instance request (`http_msg_spec.TerminateInstanceMsg`, p8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminateInstanceMsg {
    pub instance_id: i64,
    pub reason: String,
    #[serde(default)]
    pub p_instance_id: Option<i64>,
    #[serde(default)]
    pub precision_alarm_clear: bool,
}
