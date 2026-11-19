// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Fault runtime wiring: watch transport → sessions → `FaultManager` → sink.
//!
//! This is the p9 fix-up wiring that connects
//! `motor_api_client::k8s::WatchFeed` records to the evidence chain and
//! publishes decisions through [`FaultDecisionSink`]. The Controller runtime
//! owns the sink; the pure state stays replayable.

use motor_api_client::k8s::{WatchChange, WatchFeed, WatchRecord};

use super::manager::{FaultManager, FaultPorts};
use super::types::{FaultLevel, NodeStatus};
use super::watch::{ConfigMapWatchSession, NodeWatchSession, WatchEventType};

/// One decision produced by the fault runtime.
#[derive(Debug, Clone, PartialEq)]
pub enum FaultDecision {
    /// A Node readiness change reached the evidence chain.
    NodeStatus {
        node_name: String,
        status: NodeStatus,
        affected_instances: Vec<i64>,
    },
    /// A ConfigMap fault set reached the evidence chain.
    ConfigMapEvidence {
        node_name: String,
        fault_count: usize,
        affected_instances: Vec<i64>,
    },
    /// An instance fault level was refreshed from the new evidence.
    InstanceLevel {
        instance_id: i64,
        level: FaultLevel,
        code: i64,
        separated: bool,
        disarmed: bool,
    },
    /// The watch stream must reconnect after `delay_secs`.
    Reconnect { expired: bool, delay_secs: f64 },
}

/// Destination of fault decisions (Controller isolation / strategy center).
pub trait FaultDecisionSink {
    fn on_decision(&mut self, decision: &FaultDecision);
}

/// Stateful wiring of the Node / ConfigMap watch sessions into the manager.
#[derive(Debug, Default)]
pub struct FaultRuntime {
    manager: FaultManager,
    node_session: NodeWatchSession,
    configmap_sessions: std::collections::BTreeMap<String, ConfigMapWatchSession>,
}

impl FaultRuntime {
    /// Create the runtime around a manager.
    #[must_use]
    pub fn new(manager: FaultManager) -> Self {
        Self {
            manager,
            node_session: NodeWatchSession::new(),
            configmap_sessions: std::collections::BTreeMap::new(),
        }
    }

    /// Evidence manager.
    #[must_use]
    pub fn manager(&self) -> &FaultManager {
        &self.manager
    }

    /// Mutable evidence manager (bootstrap / software reports).
    pub fn manager_mut(&mut self) -> &mut FaultManager {
        &mut self.manager
    }

    /// Feed one Node watch record and emit the resulting decisions.
    pub fn apply_node_record(
        &mut self,
        record: &WatchRecord,
        ports: &mut impl FaultPorts,
    ) -> Vec<FaultDecision> {
        match record {
            WatchRecord::Node {
                change,
                name,
                resource_version,
                ready,
            } => {
                let event = watch_event(*change);
                let Some(status) =
                    self.node_session
                        .on_event(event, *ready, resource_version.as_deref())
                else {
                    return Vec::new();
                };
                self.manager.apply_node_status(name, status);
                let affected = self.manager.instances_for_node(name);
                let mut decisions = vec![FaultDecision::NodeStatus {
                    node_name: name.clone(),
                    status,
                    affected_instances: affected.clone(),
                }];
                self.refresh(&affected, ports, &mut decisions);
                decisions
            }
            WatchRecord::Bookmark { resource_version } => {
                if let Some(version) = resource_version {
                    self.node_session.on_relist(version);
                }
                Vec::new()
            }
            WatchRecord::WatchError { code, .. } => {
                let status = code.and_then(|code| u16::try_from(code).ok());
                let delay_secs = self.node_session.on_error(status);
                vec![FaultDecision::Reconnect {
                    expired: status == Some(410),
                    delay_secs,
                }]
            }
            WatchRecord::ConfigMap { .. } => Vec::new(),
        }
    }

    /// Feed one ConfigMap watch record for `node_name`.
    pub fn apply_configmap_record(
        &mut self,
        node_name: &str,
        record: &WatchRecord,
        ports: &mut impl FaultPorts,
    ) -> Vec<FaultDecision> {
        let WatchRecord::ConfigMap {
            change,
            name,
            resource_version,
            data,
        } = record
        else {
            if let WatchRecord::WatchError { code, .. } = record {
                let session = self
                    .configmap_sessions
                    .entry(node_name.to_string())
                    .or_default();
                let status = code.and_then(|code| u16::try_from(code).ok());
                let delay_secs = session.on_error(status);
                return vec![FaultDecision::Reconnect {
                    expired: status == Some(410),
                    delay_secs,
                }];
            }
            if let WatchRecord::Bookmark {
                resource_version: Some(version),
            } = record
            {
                self.configmap_sessions
                    .entry(node_name.to_string())
                    .or_default()
                    .on_relist(version);
            }
            return Vec::new();
        };
        let session = self.configmap_sessions.entry(name.clone()).or_default();
        let Some(faults) =
            session.on_event(watch_event(*change), data, resource_version.as_deref())
        else {
            return Vec::new();
        };
        self.manager.apply_configmap_faults(node_name, &faults);
        let affected = self.manager.instances_for_node(node_name);
        let mut decisions = vec![FaultDecision::ConfigMapEvidence {
            node_name: node_name.to_string(),
            fault_count: faults.len(),
            affected_instances: affected.clone(),
        }];
        self.refresh(&affected, ports, &mut decisions);
        decisions
    }

    /// Drain a node feed, publishing every decision to `sink`.
    ///
    /// Returns the number of records consumed. A malformed record is surfaced
    /// as a reconnect decision instead of silently dropping evidence.
    pub fn consume_node_feed(
        &mut self,
        feed: &mut dyn WatchFeed,
        ports: &mut impl FaultPorts,
        sink: &mut dyn FaultDecisionSink,
    ) -> usize {
        let mut consumed = 0;
        while let Some(record) = feed.next_record() {
            consumed += 1;
            let decisions = match record {
                Ok(record) => self.apply_node_record(&record, ports),
                Err(_) => vec![FaultDecision::Reconnect {
                    expired: false,
                    delay_secs: super::watch::compute_backoff(0, false),
                }],
            };
            for decision in decisions {
                sink.on_decision(&decision);
            }
        }
        consumed
    }

    fn refresh(
        &mut self,
        instance_ids: &[i64],
        ports: &mut impl FaultPorts,
        decisions: &mut Vec<FaultDecision>,
    ) {
        for instance_id in instance_ids {
            let outcome = self
                .manager
                .refresh_instance_fault_level(*instance_id, ports);
            decisions.push(FaultDecision::InstanceLevel {
                instance_id: *instance_id,
                level: outcome.level,
                code: outcome.code,
                separated: ports.is_separated(*instance_id),
                disarmed: outcome.disarmed,
            });
        }
    }
}

fn watch_event(change: WatchChange) -> WatchEventType {
    match change {
        WatchChange::Added => WatchEventType::Added,
        WatchChange::Modified => WatchEventType::Modified,
        WatchChange::Deleted => WatchEventType::Deleted,
        // Bookmarks are handled before this point; a live mapping is harmless
        // for callers that bypass the bookmark branch.
        WatchChange::Bookmark => WatchEventType::Modified,
        WatchChange::Error => WatchEventType::Deleted,
    }
}
