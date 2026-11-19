// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Retired-Pod lifecycle for DP scale-down (p10 batch 2).
//!
//! Mirrors `motor/controller/fault_tolerance/pod_lifecycle.py`: fully retired
//! Pods are stopped through the established NodeManager contract and dropped
//! from the instance roster, after which MindCluster recycles them. The
//! NodeManager HTTP call is a port ([`NodeManagerStopPort`]) so the policy layer
//! stays free of IO.

use std::collections::BTreeSet;

use motor_types::resources::{Instance, NodeManagerInfo};

/// NodeManager `stop` endpoint used to retire fully drained Pods.
pub trait NodeManagerStopPort {
    /// Ask one NodeManager to stop. `Ok(false)` means the peer rejected it.
    fn stop(&mut self, node_manager: &NodeManagerInfo) -> Result<bool, String>;
}

/// What happened to the requested Pods.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PodLifecycleOutcome {
    /// Pods stopped and removed from the roster.
    pub stopped: Vec<String>,
    /// Pods with no NodeManager mapping (not retried).
    pub missing: Vec<String>,
    /// Pods whose stop was rejected or failed (not retried).
    pub failed: Vec<String>,
}

impl PodLifecycleOutcome {
    /// True when every requested Pod was stopped and cleared.
    #[must_use]
    pub fn all_stopped(&self) -> bool {
        self.missing.is_empty() && self.failed.is_empty()
    }
}

/// Stop selected Motor Pods through the established NodeManager contract.
pub struct PodLifecycle;

impl PodLifecycle {
    /// Stop selected NodeManagers and drop them from the instance roster.
    ///
    /// Duplicate IPs are collapsed and processed in sorted order. A Pod is
    /// stopped at most once: a rejected stop is logged and never retried, and
    /// a Pod without a NodeManager mapping is skipped.
    pub fn stop_recyclable_pods(
        instance: &mut Instance,
        pod_ips: &[String],
        port: &mut dyn NodeManagerStopPort,
    ) -> PodLifecycleOutcome {
        let targets: BTreeSet<&String> = pod_ips.iter().collect();
        let node_managers: Vec<NodeManagerInfo> = instance.get_node_managers().to_vec();
        let mut outcome = PodLifecycleOutcome::default();

        for pod_ip in targets {
            let Some(node_manager) = node_managers
                .iter()
                .find(|node_manager| &node_manager.pod_ip == pod_ip)
                .cloned()
            else {
                tracing::error!(
                    "Cannot stop recyclable Pod {}: NodeManager mapping is unavailable",
                    pod_ip
                );
                outcome.missing.push(pod_ip.clone());
                continue;
            };
            match port.stop(&node_manager) {
                Ok(true) => {
                    instance.del_node_mgr(&node_manager.pod_ip, &node_manager.port);
                    instance.del_endpoints(&node_manager.pod_ip);
                    tracing::info!(
                        "Cleared recycled Pod {} from instance {} roster",
                        pod_ip,
                        instance.id
                    );
                    outcome.stopped.push(pod_ip.clone());
                }
                Ok(false) => {
                    tracing::error!("Failed to stop Pod {} for MindCluster recycling", pod_ip);
                    outcome.failed.push(pod_ip.clone());
                }
                Err(error) => {
                    tracing::error!("Failed to stop recyclable Pod {}: {}", pod_ip, error);
                    outcome.failed.push(pod_ip.clone());
                }
            }
        }
        outcome
    }
}
