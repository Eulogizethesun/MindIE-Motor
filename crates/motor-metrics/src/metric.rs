// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Metric value objects (`motor/coordinator/metrics/metric_types.py`).
//!
//! [`Metric`] and [`MetricType`] are the p2 `motor-types` sink; this module
//! only adds the aggregation context that used to live next to them.

use std::collections::BTreeMap;

pub use motor_types::{Metric, MetricType};

/// Merge context for `_aggregate_metrics` (not a 1:1 copy of the HTTP metric
/// type). Role-scope filtering is enabled only for [`AggregationScope::Service`];
/// [`AggregationScope::Node`] is reserved for node-level filtering. DP views do
/// not merge and do not use a scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AggregationScope {
    /// Per PD instance (endpoints within one instance).
    #[default]
    Instance,
    /// Same role across instances (`get_metrics type=role`).
    Role,
    /// Same `(pod_ip, role)` across endpoints (`type=node`).
    Node,
    /// Cluster-wide full metrics (`type=full`).
    Service,
}

/// Context passed through `_aggregate_metrics`.
#[derive(Debug, Clone, Default)]
pub struct AggregationContext {
    /// Merge scope.
    pub scope: AggregationScope,
    /// Instance id → role (service scope only).
    pub instance_roles: Option<BTreeMap<i64, String>>,
    /// Instance id → engine type (service scope only).
    pub instance_engine_types: Option<BTreeMap<i64, String>>,
    /// Aggregation input index → instance id (`-1` for the inactive bucket).
    pub ins_ids: Option<Vec<i64>>,
}

impl AggregationContext {
    /// Instance-scope context.
    #[must_use]
    pub fn instance() -> Self {
        Self::default()
    }

    /// Role-scope context.
    #[must_use]
    pub fn role() -> Self {
        Self {
            scope: AggregationScope::Role,
            ..Self::default()
        }
    }

    /// Node-scope context.
    #[must_use]
    pub fn node() -> Self {
        Self {
            scope: AggregationScope::Node,
            ..Self::default()
        }
    }

    /// Service-scope context.
    #[must_use]
    pub fn service(
        ins_ids: Vec<i64>,
        instance_roles: BTreeMap<i64, String>,
        instance_engine_types: BTreeMap<i64, String>,
    ) -> Self {
        Self {
            scope: AggregationScope::Service,
            instance_roles: Some(instance_roles),
            instance_engine_types: Some(instance_engine_types),
            ins_ids: Some(ins_ids),
        }
    }
}

/// `motor:endpoint_state` metric family.
pub const MOTOR_ENDPOINT_STATE_METRIC: &str = "motor:endpoint_state";

/// Help text shared by every `motor:endpoint_state` producer.
pub const MOTOR_ENDPOINT_STATE_HELP: &str =
    "Per-endpoint scheduling state (request_count / fresh_load / active_tokens / \
     total_cnt / kv_usage / kv_hit_tokens / kv_input_tokens / kv_hit_rate / running / waiting)";

/// Build a gauge family with a label row per sample (the Python
/// `Metric(name=..., type=GAUGE, label=[name], value=[value])` form).
#[must_use]
pub fn named_gauge(name: &str, help: &str, value: f64) -> Metric {
    Metric {
        name: name.to_string(),
        help: help.to_string(),
        metric_type: MetricType::Gauge,
        label: vec![name.to_string()],
        value: vec![value],
    }
}
