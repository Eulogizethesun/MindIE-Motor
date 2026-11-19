// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Log file naming, gzip rotation product names and the cleanup policy
//! (PLAN.md A14), ported from `logger.py` / `logger_handler.py`.
//!
//! Every function here is pure string/timestamp work except
//! [`MergedLogFile::append`], so the naming contract is testable without a
//! running collector. The ZMQ transport itself belongs to `motor-rt` (p4).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

/// Timestamp template for rotated backups (`CompressedRotatingFileHandler`).
pub const ROTATION_TIMESTAMP_FORMAT: &str = "%Y-%m-%d_%H-%M-%S";

/// Directory holding this process tree's logs: the pod prefix is the hostname
/// with the trailing two `-`-separated random segments removed.
pub fn module_log_dir(log_dir: &str, hostname: &str) -> String {
    let parts: Vec<&str> = hostname.split('-').collect();
    let leaf = if parts.len() <= 2 {
        hostname.to_string()
    } else {
        parts[..parts.len() - 2].join("-")
    };
    format!("{}/{}", log_dir.trim_end_matches('/'), leaf)
}

/// Per-process log file name: `{hostname}_{pid}.log`.
pub fn process_log_file_name(hostname: &str, pid: u32) -> String {
    format!("{hostname}_{pid}.log")
}

/// Merged (collector) log file name: `{hostname}.log`.
pub fn combined_log_file_name(hostname: &str) -> String {
    format!("{hostname}.log")
}

/// Rotated backup name before compression: `{base}_{timestamp}.log`.
pub fn rotation_backup_name(filename: &str, timestamp: &str) -> String {
    let base = filename.strip_suffix(".log").unwrap_or(filename);
    format!("{base}_{timestamp}.log")
}

/// Gzip product name: `{path}.gz`.
pub fn compressed_name(path: &str) -> String {
    format!("{path}.gz")
}

/// Collision form of a gzip product for the *uncompressed* rotated path:
/// `{path}_{counter}.gz` (counter starts at 1, matching the Python
/// `while os.path.exists` loop).
pub fn compressed_name_with_counter(path: &str, counter: u32) -> String {
    format!("{path}_{counter}.gz")
}

/// Metadata used by the cleanup policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFileInfo {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    pub compressed: bool,
}

/// Decide which rotated files to delete.
///
/// Mirrors `_perform_cleanup`: newest-first, keep the newest
/// `keep_uncompressed_count` uncompressed files first, then admit older files
/// while both `max_total_size` and `backup_count` allow it.
pub fn select_cleanup(
    files: &[LogFileInfo],
    backup_count: usize,
    max_total_size: u64,
    keep_uncompressed_count: usize,
) -> Vec<String> {
    let total_size: u64 = files.iter().map(|file| file.size).sum();
    if total_size <= max_total_size && files.len() <= backup_count {
        return Vec::new();
    }

    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by(|&a, &b| files[b].mtime.cmp(&files[a].mtime));

    let mut keep: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&index| !files[index].compressed)
        .take(keep_uncompressed_count)
        .collect();
    let mut current_total: u64 = keep.iter().map(|&index| files[index].size).sum();

    let mut cleanup = Vec::new();
    for &index in &order {
        if keep.contains(&index) {
            continue;
        }
        let file = &files[index];
        if current_total + file.size > max_total_size || keep.len() >= backup_count {
            cleanup.push(file.path.clone());
        } else {
            current_total += file.size;
            keep.push(index);
        }
    }
    cleanup
}

/// Format a Unix timestamp with a small `strftime` subset
/// (`%Y %m %d %H %M %S %%`); `utc_offset_seconds` shifts local time.
pub fn format_timestamp(unix_seconds: i64, template: &str, utc_offset_seconds: i64) -> String {
    let (year, month, day, hour, minute, second) =
        broken_down_time(unix_seconds.saturating_add(utc_offset_seconds));
    let mut out = String::with_capacity(template.len() + 8);
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('Y') => out.push_str(&format!("{year:04}")),
            Some('m') => out.push_str(&format!("{month:02}")),
            Some('d') => out.push_str(&format!("{day:02}")),
            Some('H') => out.push_str(&format!("{hour:02}")),
            Some('M') => out.push_str(&format!("{minute:02}")),
            Some('S') => out.push_str(&format!("{second:02}")),
            Some('%') => out.push('%'),
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

fn broken_down_time(unix_seconds: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = unix_seconds.div_euclid(86_400);
    let seconds_of_day = unix_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = (seconds_of_day / 3_600) as u32;
    let minute = ((seconds_of_day % 3_600) / 60) as u32;
    let second = (seconds_of_day % 60) as u32;
    (year, month, day, hour, minute, second)
}

/// Howard Hinnant's `civil_from_days` (proleptic Gregorian, no deps).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_position = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_position + 2) / 5 + 1) as u32;
    let month = (if month_position < 10 {
        month_position + 3
    } else {
        month_position - 9
    }) as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

/// Append-only merged log writer. One collector per pod owns this file; lines
/// arrive already formatted, so no formatter is applied here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedLogFile {
    path: String,
}

impl MergedLogFile {
    pub fn new(path: impl Into<String>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Append one line (a trailing `\n` is added; pass a line without one).
    pub fn append(&self, line: &str) -> std::io::Result<()> {
        if let Some(parent) = Path::new(&self.path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{line}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_timestamp_is_utc() {
        assert_eq!(
            format_timestamp(0, ROTATION_TIMESTAMP_FORMAT, 0),
            "1970-01-01_00-00-00"
        );
        assert_eq!(
            format_timestamp(1_712_345_678, ROTATION_TIMESTAMP_FORMAT, 0),
            "2024-04-05_19-34-38"
        );
    }

    #[test]
    fn process_log_name_uses_pid() {
        assert_eq!(
            process_log_file_name("pod-abc-123", 42),
            "pod-abc-123_42.log"
        );
        assert_eq!(combined_log_file_name("pod-abc-123"), "pod-abc-123.log");
    }

    #[test]
    fn pod_prefix_strips_two_random_segments() {
        assert_eq!(module_log_dir("/var/log", "pod"), "/var/log/pod");
        assert_eq!(module_log_dir("/var/log", "pod-abc"), "/var/log/pod-abc");
        assert_eq!(
            module_log_dir("/var/log", "coordinator-7d9f-x2k"),
            "/var/log/coordinator"
        );
    }

    #[test]
    fn gzip_names_match_python() {
        assert_eq!(
            rotation_backup_name("test.log", "2025-04-05_12-00-00"),
            "test_2025-04-05_12-00-00.log"
        );
        assert_eq!(
            compressed_name("test_2025-04-05_12-00-00.log"),
            "test_2025-04-05_12-00-00.log.gz"
        );
        assert_eq!(compressed_name_with_counter("test.log", 1), "test.log_1.gz");
    }
}
