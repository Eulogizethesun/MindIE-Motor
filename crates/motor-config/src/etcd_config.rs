// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `EtcdConfig` (`motor/config/etcd.py`).

use serde::{Deserialize, Serialize};

/// ETCD connection and persistence configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EtcdConfig {
    pub etcd_host: String,
    pub etcd_port: i64,
    pub etcd_timeout: i64,
    pub etcd_lb_policy: String,
    pub enable_etcd_persistence: bool,
}

impl Default for EtcdConfig {
    fn default() -> Self {
        Self {
            etcd_host: "etcd.default.svc.cluster.local".to_string(),
            etcd_port: 2379,
            etcd_timeout: 5,
            etcd_lb_policy: "round_robin".to_string(),
            enable_etcd_persistence: false,
        }
    }
}
