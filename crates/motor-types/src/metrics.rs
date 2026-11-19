// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Metric DTO (`motor/coordinator/metrics/metric_types.py`).

use serde::{Deserialize, Serialize};

use crate::ids::MetricType;

/// One `/metrics` sample group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub help: String,
    #[serde(default, rename = "type")]
    pub metric_type: MetricType,
    #[serde(default)]
    pub label: Vec<String>,
    #[serde(default)]
    pub value: Vec<f64>,
}

impl Default for Metric {
    fn default() -> Self {
        Self {
            name: String::new(),
            help: String::new(),
            metric_type: MetricType::None,
            label: Vec::new(),
            value: Vec::new(),
        }
    }
}

impl Metric {
    /// Deep copy, mirroring `Metric.copy`.
    #[must_use]
    pub fn copy_metric(&self) -> Self {
        self.clone()
    }
}
