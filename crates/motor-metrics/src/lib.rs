// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Metrics layer (PLAN.md p16).
//!
//! Ports `motor/coordinator/metrics/` (frozen reference `bed3374c`):
//!
//! * [`metric`] — aggregation scopes/context and the `motor:endpoint_state`
//!   family constants; `Metric`/`MetricType` are the p2 `motor-types` sink;
//! * [`registry`] — metric semantic taxonomy (sum/max/mean/passthrough,
//!   role scope, quantile metadata) and ratio pairs;
//! * [`aggregation`] — semantic aggregation, histogram merge, quantile
//!   computation and ratio derivation;
//! * [`planner`] — the HPA capacity planner (windowed demand/capacity EMAs and
//!   the dual throughput + KV replica derivation);
//! * [`computer`] — Motor-computed metrics (`motor:*`), counter restart
//!   compensation / TPS and worker/PD-ratio signals;
//! * [`prometheus`] — Prometheus text parse/render (CPython float formatting),
//!   label injection, dimension prepending and the OpenTelemetry projection;
//! * [`kvstore`] — Mooncake / memcache pool metric synthesis;
//! * [`hpa`] — the colon-free HPA alias contract;
//! * [`collector`] — the five `/metrics` views and their caches.
//!
//! Dependency purity: only the five shared `motor-*` libraries declared in
//! `capabilities/deps-allowlist.toml`.

#![forbid(unsafe_code)]

pub mod aggregation;
pub mod collector;
pub mod collects;
pub mod computer;
pub mod hpa;
pub mod kvstore;
pub mod metric;
pub mod planner;
pub mod prometheus;
pub mod registry;

pub use collector::{
    clear_inactive_metrics, normalize_metrics_format, MasterProbe, MetricsCollector, MetricsFormat,
    MetricsResponse,
};
pub use collects::{Collects, EndpointCollect, InstanceCollect};
pub use metric::{AggregationContext, AggregationScope, Metric, MetricType};
pub use planner::{CapacityPlanner, PlannerConfig, PlannerSnapshot, RoleSnapshot};
