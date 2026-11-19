// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `StandbyConfig` (`motor/config/standby.py`).

use serde::{Deserialize, Serialize};

/// Lock path separator used when prefixing the master lock key.
pub const LOCK_SLASH: &str = "/";

/// Master/standby configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StandbyConfig {
    pub enable_master_standby: bool,
    pub master_standby_check_interval: i64,
    pub master_lock_ttl: i64,
    pub master_lock_retry_interval: i64,
    pub master_lock_max_failures: i64,
    pub master_lock_key: String,
}

impl Default for StandbyConfig {
    fn default() -> Self {
        Self {
            enable_master_standby: false,
            master_standby_check_interval: 5,
            master_lock_ttl: 15,
            master_lock_retry_interval: 5,
            master_lock_max_failures: 3,
            master_lock_key: "/master_lock".to_string(),
        }
    }
}
