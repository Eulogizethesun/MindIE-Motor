// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Per-collection-cycle metric data (`collects`).
//!
//! Python copies pass around `dict[int, dict]` with the keys `role`,
//! `job_name`, `model_name`, `engine_type` and `endpoints`. The Rust port uses
//! typed structs; `BTreeMap` keeps instance / endpoint iteration in ascending
//! id order, which is the deterministic normalization the `/metrics` gate
//! requires ("先做多维度归一化（固定定序规则）再比").

use std::collections::BTreeMap;

use motor_types::Metric;

/// Pod-info key holding the parsed metric families.
pub const METRICS_KEY: &str = "metrics";

/// One endpoint's scraped (or parsed) metrics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EndpointCollect {
    /// Raw Prometheus text, if it has not been parsed yet.
    pub metrics_str: Option<String>,
    /// Pod IP (empty when unknown).
    pub pod_ip: String,
    /// Parsed metric families.
    pub metrics: Vec<Metric>,
}

/// One instance's endpoints and metadata.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InstanceCollect {
    /// `prefill` / `decode` / `union` / `encode`.
    pub role: String,
    /// Job name (empty instances are skipped by the counter correction).
    pub job_name: String,
    /// Model name.
    pub model_name: String,
    /// Engine type (`vllm`, `sglang`, …).
    pub engine_type: String,
    /// Endpoint id → endpoint data.
    pub endpoints: BTreeMap<i64, EndpointCollect>,
}

/// Instance id → instance data.
pub type Collects = BTreeMap<i64, InstanceCollect>;

/// Iterate every endpoint of every instance in deterministic order.
pub fn endpoints(
    collects: &Collects,
) -> impl Iterator<Item = (i64, i64, &InstanceCollect, &EndpointCollect)> {
    collects.iter().flat_map(|(instance_id, instance)| {
        instance
            .endpoints
            .iter()
            .map(move |(endpoint_id, endpoint)| (*instance_id, *endpoint_id, instance, endpoint))
    })
}
