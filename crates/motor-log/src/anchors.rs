// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! The three frozen grep anchors (PLAN.md A14).
//!
//! Each anchor is a **verbatim** `%s` message template copied from the Python
//! reference (`motor/common/logger/logger.py`). They are the literals that
//! p22's end-state grep assertions and operational runbooks may rely on, so
//! neither wording nor punctuation may change without a plan revision.

/// Bootstrap line emitted once per process when a log directory is known.
/// Python source: `motor/common/logger/logger.py` (`_ensure_shared_handlers`).
pub const LOG_ANCHOR_BOOTSTRAP: &str =
    "Internal logs of pod will be saved to %s, will mounted to host %s";

/// Unknown-level fallback warning.
/// Python source: `motor/common/logger/logger.py` (`_resolve_log_level`).
pub const LOG_ANCHOR_UNKNOWN_LEVEL: &str = "Unknown log level '%s', falling back to WARNING";

/// Reconfiguration confirmation.
/// Python source: `motor/common/logger/logger.py` (`reconfigure_logging`).
pub const LOG_ANCHOR_RECONFIGURE: &str = "Logging reconfigured with level: %s";

/// The three anchors, in stable order: bootstrap, unknown level, reconfigure.
pub const LOG_GREP_ANCHORS: [&str; 3] = [
    LOG_ANCHOR_BOOTSTRAP,
    LOG_ANCHOR_UNKNOWN_LEVEL,
    LOG_ANCHOR_RECONFIGURE,
];

/// Literal prefixes that `grep` / `grep -E` use as the anchor tokens.
pub const LOG_GREP_TOKENS: [&str; 3] = [
    "Internal logs of pod will be saved to",
    "Unknown log level",
    "Logging reconfigured with level:",
];
