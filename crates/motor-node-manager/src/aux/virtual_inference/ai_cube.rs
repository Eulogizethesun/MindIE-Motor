// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! AI Cube usage sampling from `npu-smi info watch -s u`
//! (`virtual_inference/ai_cube.py`).
//!
//! Process execution lives in the service layer; the frozen parsing rules and
//! the help-output support check are pure.

/// `npu-smi info watch -h` marker for AI Cube usage support.
pub const AI_CUBE_USAGE_HELP_MARKER: &str = "u - AI Cube Usage";
/// `npu-smi info watch` help command timeout in seconds.
pub const WATCH_HELP_TIMEOUT_SEC: u64 = 5;
/// First-data-row read timeout in seconds.
pub const WATCH_READ_TIMEOUT_SEC: u64 = 5;
/// Page size used when reading the watch pipe.
pub const WATCH_READ_CHUNK_BYTES: usize = 4096;

/// Return usage percent from a watch data row, or `None` for header/blank
/// lines.
#[must_use]
pub fn parse_usage_from_line(line: &str) -> Option<i64> {
    let stripped = line.trim();
    if stripped.is_empty() || stripped.starts_with("NpuID") {
        return None;
    }
    let parts: Vec<&str> = stripped.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    parts.last()?.parse::<i64>().ok()
}

/// Whether the current HDK supports `npu-smi info watch -s u`.
///
/// The command is unsupported when it failed to start, timed out, exited
/// non-zero or the help text lacks the AI Cube usage marker.
#[must_use]
pub fn is_ai_cube_usage_watch_supported(
    spawn_failed: bool,
    timed_out: bool,
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> bool {
    if spawn_failed || timed_out || exit_code != Some(0) {
        return false;
    }
    let combined = format!("{stdout}{stderr}");
    combined.contains(AI_CUBE_USAGE_HELP_MARKER)
}

/// Peak usage across the readings of one sampling window.
///
/// Returns `(max_usage, available)`; `available` is false when no reading
/// succeeded.
#[must_use]
pub fn max_usage(readings: impl IntoIterator<Item = i64>) -> (i64, bool) {
    readings
        .into_iter()
        .fold((0, false), |(maximum, _), usage| (maximum.max(usage), true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_rows_parse_the_last_column() {
        assert_eq!(parse_usage_from_line("0  0  0  37"), Some(37));
        assert_eq!(
            parse_usage_from_line("  NpuID   Chip  Device  AI Cube Usage"),
            None
        );
        assert_eq!(parse_usage_from_line(""), None);
        assert_eq!(parse_usage_from_line("onlyone"), None);
        assert_eq!(parse_usage_from_line("0  abc"), None);
    }

    #[test]
    fn support_requires_marker_and_zero_exit() {
        assert!(is_ai_cube_usage_watch_supported(
            false,
            false,
            Some(0),
            "usage:\n  u - AI Cube Usage\n",
            ""
        ));
        assert!(is_ai_cube_usage_watch_supported(
            false,
            false,
            Some(0),
            "",
            "u - AI Cube Usage"
        ));
        assert!(!is_ai_cube_usage_watch_supported(
            false,
            false,
            Some(0),
            "usage: s - other",
            ""
        ));
        assert!(!is_ai_cube_usage_watch_supported(
            false,
            false,
            Some(2),
            "u - AI Cube Usage",
            ""
        ));
        assert!(!is_ai_cube_usage_watch_supported(
            true,
            false,
            None,
            "u - AI Cube Usage",
            ""
        ));
        assert!(!is_ai_cube_usage_watch_supported(
            false,
            true,
            None,
            "u - AI Cube Usage",
            ""
        ));
    }

    #[test]
    fn max_usage_reports_availability() {
        assert_eq!(max_usage(Vec::<i64>::new()), (0, false));
        assert_eq!(max_usage([3, 91, 7]), (91, true));
    }
}
