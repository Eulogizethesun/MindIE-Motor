// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `LoggingConfig` (`motor/config/log_config.py`).
//!
//! `motor-config` owns the configuration shape; the pure formatting/rotation
//! behaviour lives in `motor-log` (batch A). [`LoggingConfig::to_log_settings`]
//! is the single mapping point between the two.

use std::collections::BTreeMap;

use motor_log::{LogSettings, PYTHON_LOG_FORMAT};
use serde::{Deserialize, Serialize};

fn default_third_party() -> Option<BTreeMap<String, String>> {
    let mut levels = BTreeMap::new();
    levels.insert("default".to_string(), "WARNING".to_string());
    Some(levels)
}

/// Component logging configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    pub log_level: String,
    pub log_max_line_length: i64,
    pub log_format: String,
    pub log_date_format: String,
    pub host_log_dir: String,
    pub log_rotation_size: i64,
    pub log_rotation_count: i64,
    pub log_compress: bool,
    pub log_compress_level: i64,
    pub log_max_total_size: i64,
    pub log_cleanup_interval: i64,
    pub log_collector_enabled: bool,
    #[serde(default = "default_third_party")]
    pub third_party_log_levels: Option<BTreeMap<String, String>>,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            log_level: "INFO".to_string(),
            log_max_line_length: 8192,
            log_format: PYTHON_LOG_FORMAT.to_string(),
            log_date_format: "%m-%d %H:%M:%S".to_string(),
            host_log_dir: "/root/ascend/log".to_string(),
            log_rotation_size: 20,
            log_rotation_count: 10,
            log_compress: false,
            log_compress_level: 6,
            log_max_total_size: 200,
            log_cleanup_interval: 1800,
            log_collector_enabled: true,
            third_party_log_levels: default_third_party(),
        }
    }
}

impl LoggingConfig {
    /// Map onto the pure `motor-log` settings value.
    #[must_use]
    pub fn to_log_settings(&self) -> LogSettings {
        LogSettings {
            log_level: self.log_level.clone(),
            log_max_line_length: usize::try_from(self.log_max_line_length).unwrap_or(0),
            log_format: self.log_format.clone(),
            log_date_format: self.log_date_format.clone(),
            host_log_dir: self.host_log_dir.clone(),
            log_rotation_size_mb: u64::try_from(self.log_rotation_size).unwrap_or(0),
            log_rotation_count: usize::try_from(self.log_rotation_count).unwrap_or(0),
            log_compress: self.log_compress,
            log_compress_level: u32::try_from(self.log_compress_level).unwrap_or(0),
            log_max_total_size_mb: u64::try_from(self.log_max_total_size).unwrap_or(0),
            log_cleanup_interval: u64::try_from(self.log_cleanup_interval).unwrap_or(0),
            log_collector_enabled: self.log_collector_enabled,
            third_party_log_levels: self.third_party_log_levels.clone(),
        }
    }
}
