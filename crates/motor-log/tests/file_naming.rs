// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test file_naming`: `{hostname}_{pid}.log`, the merged log name, gzip
//! rotation product names, the cleanup policy and merged-log appends.

use std::fs;

use motor_log::{
    combined_log_file_name, compressed_name, compressed_name_with_counter, format_timestamp,
    module_log_dir, process_log_file_name, rotation_backup_name, select_cleanup, LogFileInfo,
    MergedLogFile, ROTATION_TIMESTAMP_FORMAT,
};

#[test]
fn process_and_merged_file_names_are_frozen() {
    assert_eq!(
        process_log_file_name("pod-abc-123", 42),
        "pod-abc-123_42.log"
    );
    assert_eq!(process_log_file_name("pod", 0), "pod_0.log");
    assert_eq!(combined_log_file_name("pod-abc-123"), "pod-abc-123.log");
}

#[test]
fn module_log_dir_strips_pod_random_suffix() {
    assert_eq!(module_log_dir("/var/log", "pod"), "/var/log/pod");
    assert_eq!(module_log_dir("/var/log", "pod-abc"), "/var/log/pod-abc");
    assert_eq!(
        module_log_dir("/var/log", "coordinator-7d9f-x2k"),
        "/var/log/coordinator"
    );
    assert_eq!(module_log_dir("/var/log/", "pod"), "/var/log/pod");
}

#[test]
fn rotation_and_gzip_names_are_frozen() {
    let timestamp = "2025-04-05_12-00-00";
    let rotated = rotation_backup_name("test.log", timestamp);
    assert_eq!(rotated, "test_2025-04-05_12-00-00.log");
    assert_eq!(compressed_name(&rotated), "test_2025-04-05_12-00-00.log.gz");
    assert_eq!(compressed_name_with_counter("test.log", 1), "test.log_1.gz");
    assert_eq!(
        compressed_name_with_counter("test.log", 12),
        "test.log_12.gz"
    );
}

#[test]
fn unix_timestamps_are_rendered_utc() {
    assert_eq!(
        format_timestamp(0, ROTATION_TIMESTAMP_FORMAT, 0),
        "1970-01-01_00-00-00"
    );
    assert_eq!(
        format_timestamp(1_712_345_678, ROTATION_TIMESTAMP_FORMAT, 0),
        "2024-04-05_19-34-38"
    );
    assert_eq!(
        format_timestamp(1_712_345_678, "%m-%d %H:%M:%S", 0),
        "04-05 19:34:38"
    );
    // +08:00 shifts the wall clock by eight hours.
    assert_eq!(
        format_timestamp(0, "%Y-%m-%d %H:%M:%S", 28_800),
        "1970-01-01 08:00:00"
    );
}

fn file(path: &str, size: u64, mtime: i64, compressed: bool) -> LogFileInfo {
    LogFileInfo {
        path: path.to_string(),
        size,
        mtime,
        compressed,
    }
}

#[test]
fn cleanup_respects_total_size_and_backup_count() {
    // Mirrors test_perform_cleanup_respects_size_limit: five 20-byte files,
    // 50-byte total cap, two backups, keep two uncompressed.
    let files: Vec<LogFileInfo> = (0..5)
        .map(|index| file(&format!("test_{index}.log"), 20, index, false))
        .collect();
    let cleanup = select_cleanup(&files, 2, 50, 2);
    assert_eq!(cleanup, vec!["test_2.log", "test_1.log", "test_0.log"]);
    let kept = files.len() - cleanup.len();
    assert_eq!(kept, 2);
}

#[test]
fn cleanup_keeps_uncompressed_before_compressed() {
    let files = vec![
        file("a.log", 10, 1, false),
        file("b.log", 10, 2, true),
        file("c.log", 10, 3, false),
    ];
    // Under both caps: no cleanup at all.
    assert!(select_cleanup(&files, 5, 1000, 1).is_empty());

    // Tight count cap: newest uncompressed (c) wins, then b is admitted,
    // oldest a falls out.
    let cleanup = select_cleanup(&files, 2, 1000, 1);
    assert_eq!(cleanup, vec!["a.log"]);
}

#[test]
fn cleanup_early_returns_within_limits() {
    let files = vec![file("only.log", 5, 1, false)];
    assert!(select_cleanup(&files, 10, 1024, 2).is_empty());
}

#[test]
fn merged_log_file_appends_lines_in_order() {
    let dir = std::env::temp_dir().join(format!("motor-log-test-{}", std::process::id()));
    let path = dir.join(combined_log_file_name("pod-abc-123"));
    let _ = fs::remove_dir_all(&dir);

    let writer = MergedLogFile::new(path.to_string_lossy().to_string());
    writer.append("first line").expect("append first");
    writer.append("second line").expect("append second");
    assert_eq!(
        fs::read_to_string(&path).expect("read merged log"),
        "first line\nsecond line\n"
    );
    assert!(writer.path().ends_with("pod-abc-123.log"));

    fs::remove_dir_all(&dir).expect("cleanup temp dir");
}
