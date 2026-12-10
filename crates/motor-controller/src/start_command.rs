// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Controller HTTP side effects for the assembled instances.
//!
//! * [`StartCommandClient`] ports `NodeManagerApiClient.send_start_command`
//!   (`POST /node-manager/start`), used by the assembler's start-command
//!   sender once an instance is fully registered.
//! * [`HttpCoordinatorRefresh`] ports `CoordinatorApiClient.send_instance_refresh`
//!   (`POST /instances/refresh`), used by the event pusher to publish the
//!   instance to the Coordinator management plane without an operator call.

use std::collections::BTreeMap;
use std::time::Duration;

use motor_config::coordinator::CoordinatorConfig;
use motor_config::tls_config::TlsConfig;
use motor_rt::http::{ConnectionMode, SafeHttpsClient};
use motor_types::{Endpoint, EventType, InsEventMsg, Instance, NodeManagerInfo, StartCmdMsg};
use serde_json::Value;

use crate::assembler::PendingStart;
use crate::event_pusher::InstanceRefreshSender;

/// Timeout for one Controller → NodeManager start command.
pub const START_COMMAND_TIMEOUT_SECS: u64 = 5;

/// Timeout for one Controller → Coordinator instance-refresh push.
pub const REFRESH_TIMEOUT_SECS: u64 = 3;

/// `NodeManagerApiClient.send_start_command` over the management API.
#[derive(Debug, Clone)]
pub struct StartCommandClient {
    tls: TlsConfig,
    mode: ConnectionMode,
    timeout: Duration,
}

impl StartCommandClient {
    /// Build the client from the Controller management TLS material.
    #[must_use]
    pub fn new(tls: TlsConfig) -> Self {
        Self {
            tls,
            mode: ConnectionMode::Short,
            timeout: Duration::from_secs(START_COMMAND_TIMEOUT_SECS),
        }
    }

    /// Send one start command to `node_manager`.
    ///
    /// Mirrors `_send_start_command`: the endpoint set is the instance's
    /// endpoints on this pod, the master DP IP is the assembled instance's
    /// master and `node_rank` is `rank % nnodes` for cross-node groups.
    pub fn send(
        &self,
        pending: &PendingStart,
        node_manager: &NodeManagerInfo,
        endpoints: &BTreeMap<i64, Endpoint>,
        node_rank: i64,
    ) -> bool {
        let Some(master_dp_ip) = pending.master_dp_ip.as_deref() else {
            return false;
        };
        let message = StartCmdMsg {
            job_name: pending.instance.job_name.clone(),
            role: pending.instance.role.clone(),
            instance_id: pending.instance.id,
            endpoints: endpoints.values().cloned().collect(),
            master_dp_ip: master_dp_ip.to_string(),
            ranktable: pending.ranktable.clone(),
            d2d_peer_ips: None,
            node_rank,
            extra_env: BTreeMap::new(),
        };
        let Ok(body) = serde_json::to_value(&message) else {
            return false;
        };
        self.post(
            &node_manager.pod_ip,
            &node_manager.port,
            "/node-manager/start",
            &body,
        )
        .is_ok()
    }

    fn post(&self, host: &str, port: &str, path: &str, body: &Value) -> Result<Value, String> {
        let client = self.client(host, port)?;
        client.post(path, body).map_err(|error| error.to_string())
    }

    fn client(&self, host: &str, port: &str) -> Result<SafeHttpsClient, String> {
        let tls = if self.tls.enable_tls {
            motor_rt::tls::build_tls_material(&self.tls).map_err(|error| error.to_string())?
        } else {
            None
        };
        let protocol = if tls.is_some() { "https" } else { "http" };
        SafeHttpsClient::new(
            &format!("{host}:{port}"),
            protocol,
            tls,
            self.mode,
            self.timeout,
        )
        .map_err(|error| error.to_string())
    }
}

/// `CoordinatorApiClient.send_instance_refresh` over the management plane.
#[derive(Debug, Clone)]
pub struct HttpCoordinatorRefresh {
    address: String,
    tls: TlsConfig,
    mode: ConnectionMode,
    timeout: Duration,
}

impl HttpCoordinatorRefresh {
    /// Build the refresh transport from the Coordinator API config.
    ///
    /// The Service DNS is used when configured (the Python client's default
    /// path); the pod-level host is the fallback.
    #[must_use]
    pub fn new(coordinator: &CoordinatorConfig, tls: TlsConfig) -> Self {
        let api = &coordinator.api_config;
        let host = if api.coordinator_api_dns.is_empty() {
            api.coordinator_api_host.clone()
        } else {
            api.coordinator_api_dns.clone()
        };
        Self {
            address: format!("{host}:{}", api.coordinator_api_mgmt_port),
            tls,
            mode: ConnectionMode::Short,
            timeout: Duration::from_secs(REFRESH_TIMEOUT_SECS),
        }
    }
}

impl InstanceRefreshSender for HttpCoordinatorRefresh {
    fn send(&mut self, event: EventType, instances: &[Instance]) -> Result<(), String> {
        let message = InsEventMsg {
            event,
            instances: instances.to_vec(),
        };
        let body = serde_json::to_value(&message).map_err(|error| error.to_string())?;
        let tls = if self.tls.enable_tls {
            motor_rt::tls::build_tls_material(&self.tls).map_err(|error| error.to_string())?
        } else {
            None
        };
        let protocol = if tls.is_some() { "https" } else { "http" };
        SafeHttpsClient::new(&self.address, protocol, tls, self.mode, self.timeout)
            .map_err(|error| error.to_string())?
            .post("/instances/refresh", &body)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}
