// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-log` — single source of truth for log formatting, process names,
//! log file naming and rotation artifacts (PLAN.md A3/A14, phase p3 batch A).
//!
//! The crate is a leaf: it only depends on `motor-types` (A2) and must never
//! depend on `motor-config` or `motor-rt`. Settings arrive as the pure
//! [`LogSettings`](settings::LogSettings) value; mapping the Python
//! `LoggingConfig` onto it happens in `motor-config`.
//!
//! Frozen contracts owned here:
//!
//! * the `%(field)s` template engine and lazy `%s` message expansion;
//! * the `processName` frozen table ([`names`]);
//! * `{hostname}_{pid}.log`, `{hostname}.log`, gzip rotation product names and
//!   the cleanup selection policy ([`files`]);
//! * the three grep anchors ([`anchors`]).

#![forbid(unsafe_code)]

pub mod anchors;
pub mod files;
pub mod format;
pub mod names;
pub mod settings;

pub use anchors::{
    LOG_ANCHOR_BOOTSTRAP, LOG_ANCHOR_RECONFIGURE, LOG_ANCHOR_UNKNOWN_LEVEL, LOG_GREP_ANCHORS,
    LOG_GREP_TOKENS,
};
pub use files::{
    combined_log_file_name, compressed_name, compressed_name_with_counter, format_timestamp,
    module_log_dir, process_log_file_name, rotation_backup_name, select_cleanup, LogFileInfo,
    MergedLogFile, ROTATION_TIMESTAMP_FORMAT,
};
pub use format::{
    collapse_for_single_line, fileinfo_for, format_message, should_use_color, shrink_path,
    ArgValue, FormatError, Formatter, LogRecord, MaxLengthFormatter, NewLineFormatter,
    PlainFormatter, DEFAULT_DATE_FORMAT, DEFAULT_LOG_FORMAT, LOCATION_FORMAT,
};
pub use names::{
    inference_worker_title, process_name_for_key, process_name_for_role, process_title,
    resolve_logger_name, FROZEN_PROCESS_NAMES, INFERENCE_WORKERS, INFERENCE_WORKER_PREFIX,
    MAIN_PROCESS, MGMT_SERVER, NOISY_THIRD_PARTY_LOGGERS, OBS_SERVER, PROCESS_KEY_INFERENCE,
    PROCESS_KEY_MGMT, PROCESS_KEY_OBS,
};
pub use settings::{resolve_level, LogLevel, LogSettings, ThirdPartyLevels, PYTHON_LOG_FORMAT};
