// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2: per-DP request/token window emission.
//!
//! The exact emission decisions (including the sorted lexicographic key order)
//! come from the frozen Python reference (`fixtures/p12/dp_stats_golden.json`).

use std::path::PathBuf;

use motor_scheduler::runtime::dp_stats::{DpStatsLogger, DEFAULT_WINDOW_SEC, MAX_TRACKED_KEYS};
use serde_json::Value;

fn fixture() -> Value {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p12/dp_stats_golden.json");
    let text = std::fs::read_to_string(&path).expect("read dp_stats golden");
    serde_json::from_str(&text).expect("parse dp_stats golden")
}

#[test]
fn window_emission_matches_the_frozen_reference() {
    let golden = fixture();
    let window = golden["window_sec"].as_i64().unwrap();
    let worker = golden["worker_index"].as_i64().unwrap();
    let mut logger = DpStatsLogger::new(window as f64, worker);
    assert_eq!(logger.window_sec(), window);
    assert!(logger.enabled());

    let snapshots = [(10, 0, 1.5), (9, 1, 0.0), (7, 2, 2.0)];
    let mut lines = Vec::new();
    logger.record(10, 0);
    logger.record(10, 0);
    logger.record(9, 1);
    lines.extend(
        logger
            .emit_window(&snapshots)
            .iter()
            .map(|row| row.format_line()),
    );
    lines.extend(
        logger
            .emit_window(&snapshots)
            .iter()
            .map(|row| row.format_line()),
    );
    logger.record(10, 0);
    lines.extend(
        logger
            .emit_window(&snapshots)
            .iter()
            .map(|row| row.format_line()),
    );
    assert!(
        logger.emit_window(&[]).is_empty(),
        "an empty window clears state"
    );

    let expected: Vec<String> = golden["emitted_lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap().to_string())
        .collect();
    assert_eq!(lines, expected);
    assert_eq!(
        MAX_TRACKED_KEYS,
        golden["max_tracked_keys"].as_u64().unwrap() as usize
    );
    assert_eq!(
        DEFAULT_WINDOW_SEC as u64,
        golden["default_window_sec"].as_u64().unwrap()
    );
}

#[test]
fn nonzero_request_windows_are_always_emitted() {
    let mut logger = DpStatsLogger::new(60.0, 0);
    let snapshots = [(1, 0, 0.5)];
    logger.record(1, 0);
    let first = logger.emit_window(&snapshots);
    assert_eq!(first.len(), 1);
    // Same request count and snapshot: nonzero windows still repeat.
    logger.record(1, 0);
    let second = logger.emit_window(&snapshots);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].requests, 1);
    // Repeating an idle snapshot is skipped after it was emitted once.
    assert_eq!(logger.emit_window(&snapshots).len(), 1);
    assert!(logger.emit_window(&snapshots).is_empty());
}

#[test]
fn disabled_window_does_not_count_or_emit() {
    let golden = fixture();
    let mut logger = DpStatsLogger::new(0.0, 0);
    assert!(!logger.enabled());
    logger.record(1, 1);
    assert!(logger.emit_window(&[(1, 1, 1.0)]).is_empty());
    assert_eq!(logger.tracked_keys(), 0);
    // The reference returns None from a disabled emit; the port returns no rows.
    assert!(golden["disabled_emitted_lines"].is_null());
}

#[test]
fn window_is_truncated_like_int() {
    let logger = DpStatsLogger::new(30.9, 0);
    assert_eq!(logger.window_sec(), 30);
    let nan = DpStatsLogger::new(f64::NAN, 0);
    assert_eq!(nan.window_sec(), 0, "int(nan) fails and disables emission");
}

#[test]
fn tracked_keys_are_capped() {
    let mut logger = DpStatsLogger::new(60.0, 0);
    for instance in 0..=MAX_TRACKED_KEYS {
        logger.record(instance as i64, 0);
    }
    assert_eq!(logger.tracked_keys(), MAX_TRACKED_KEYS);
    // Emission still works after eviction: every tracked key holds a nonzero
    // request window, the evicted key is gone and the newest key is present.
    let rows = logger.emit_window(&[(MAX_TRACKED_KEYS as i64, 0, 0.5)]);
    assert_eq!(rows.len(), MAX_TRACKED_KEYS);
    assert!(
        rows.iter()
            .any(|row| row.instance_id == MAX_TRACKED_KEYS.to_string()),
        "the newest key survives the cap"
    );
    assert!(
        !rows.iter().any(|row| row.instance_id == "0"),
        "the oldest key was evicted"
    );
}
