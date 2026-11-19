// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Pure log settings values and level resolution (mirrors
//! `motor/config/log_config.py` without depending on `motor-config`).
//!
//! `motor-config` maps its `LoggingConfig` onto [`LogSettings`]; this crate
//! never imports config. Failure handling is value-based: level resolution
//! returns a warning string instead of logging it (the config side decides
//! whether to emit), so `config -> log` cannot turn into `config -> rt`.

use std::collections::BTreeMap;

use crate::anchors::LOG_ANCHOR_UNKNOWN_LEVEL;
use crate::format::format_message;

/// Default template, byte-for-byte identical to the Python `LoggingConfig`.
pub const PYTHON_LOG_FORMAT: &str = "(%(processName)s pid=%(process)d) %(levelname)s %(asctime)s [%(name)s][%(fileinfo)s:%(lineno)d] %(message)s";

/// Python `logging` level names accepted by `getattr(logging, name.upper())`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Warning,
    Error,
    Critical,
}

impl LogLevel {
    /// Canonical, upper-case level name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warning => "WARNING",
            Self::Error => "ERROR",
            Self::Critical => "CRITICAL",
        }
    }

    /// Python-compatible parse: case-insensitive, `WARN`/`FATAL` aliases.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "DEBUG" => Some(Self::Debug),
            "INFO" => Some(Self::Info),
            "WARNING" | "WARN" => Some(Self::Warning),
            "ERROR" => Some(Self::Error),
            "CRITICAL" | "FATAL" => Some(Self::Critical),
            _ => None,
        }
    }
}

/// Resolve a level string, falling back to `WARNING` with the frozen warning
/// text when the name is unknown (Python `_resolve_log_level`).
pub fn resolve_level(value: &str) -> (LogLevel, Option<String>) {
    match LogLevel::parse(value) {
        Some(level) => (level, None),
        None => {
            let warning =
                format_message(LOG_ANCHOR_UNKNOWN_LEVEL, &[value.into()]).unwrap_or_else(|_| {
                    format!("Unknown log level '{value}', falling back to WARNING")
                });
            (LogLevel::Warning, Some(warning))
        }
    }
}

/// Logging settings consumed by `motor-log`; defaults mirror `LoggingConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSettings {
    pub log_level: String,
    pub log_max_line_length: usize,
    pub log_format: String,
    pub log_date_format: String,
    pub host_log_dir: String,
    pub log_rotation_size_mb: u64,
    pub log_rotation_count: usize,
    pub log_compress: bool,
    pub log_compress_level: u32,
    pub log_max_total_size_mb: u64,
    pub log_cleanup_interval: u64,
    pub log_collector_enabled: bool,
    pub third_party_log_levels: Option<BTreeMap<String, String>>,
}

impl Default for LogSettings {
    fn default() -> Self {
        let mut third_party = BTreeMap::new();
        third_party.insert("default".to_string(), "WARNING".to_string());
        Self {
            log_level: "INFO".to_string(),
            log_max_line_length: 8192,
            log_format: PYTHON_LOG_FORMAT.to_string(),
            log_date_format: "%m-%d %H:%M:%S".to_string(),
            host_log_dir: "/root/ascend/log".to_string(),
            log_rotation_size_mb: 20,
            log_rotation_count: 10,
            log_compress: false,
            log_compress_level: 6,
            log_max_total_size_mb: 200,
            log_cleanup_interval: 1800,
            log_collector_enabled: true,
            third_party_log_levels: Some(third_party),
        }
    }
}

impl LogSettings {
    /// Resolved motor level plus an optional warning for an unknown name.
    pub fn level(&self) -> (LogLevel, Option<String>) {
        resolve_level(&self.log_level)
    }

    /// Whether the rel-path (`fileinfo`) mode is active: Python enables it only
    /// at `DEBUG`.
    pub fn use_relpath(&self) -> bool {
        self.log_level.eq_ignore_ascii_case("DEBUG")
    }

    /// Apply the third-party suppression rules to the given logger names.
    pub fn resolve_third_party(&self, logger_names: &[String]) -> ThirdPartyLevels {
        let fallback = self.third_party_log_levels.clone().unwrap_or_else(|| {
            let mut map = BTreeMap::new();
            map.insert("default".to_string(), "WARNING".to_string());
            map
        });
        let default_level = fallback
            .get("default")
            .cloned()
            .unwrap_or_else(|| "WARNING".to_string());

        let mut assignments = Vec::new();
        let mut warnings = Vec::new();
        for name in logger_names {
            let level_str = fallback.get(name).unwrap_or(&default_level);
            let (level, warning) = resolve_level(level_str);
            if let Some(warning) = warning {
                warnings.push(warning);
                continue;
            }
            assignments.push((name.clone(), level));
        }
        ThirdPartyLevels {
            assignments,
            warnings,
        }
    }
}

/// Result of third-party level resolution: assignments to apply and warnings
/// for invalid values (the caller logs them; this crate does not).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThirdPartyLevels {
    pub assignments: Vec<(String, LogLevel)>,
    pub warnings: Vec<String>,
}
