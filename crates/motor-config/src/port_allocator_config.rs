// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `PortAllocatorConfig` (`motor/config/port_allocator_config.py`).

use serde::{Deserialize, Serialize};

/// Startup port probe / auto-avoid settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortAllocatorConfig {
    pub enable: bool,
    pub scan_range: i64,
    pub probe_timeout_seconds: f64,
    pub remote_check_timeout_seconds: f64,
    pub bind_host: String,
}

impl Default for PortAllocatorConfig {
    fn default() -> Self {
        Self {
            enable: true,
            scan_range: 100,
            probe_timeout_seconds: 0.5,
            remote_check_timeout_seconds: 1.0,
            bind_host: "0.0.0.0".to_string(),
        }
    }
}
