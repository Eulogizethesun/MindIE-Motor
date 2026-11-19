// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p18: per-child restart rate limiting (5 restarts per rolling minute).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use motor_coordinator_api::process::restart::{
    RestartLimiter, RestartOutcome, RestartSupervisor, MAX_RESTART_PER_MINUTE, RESTART_WINDOW,
};

const SECOND_NS: u64 = 1_000_000_000;

#[test]
fn the_limiter_is_five_restarts_per_rolling_minute() {
    assert_eq!(MAX_RESTART_PER_MINUTE, 5);
    assert_eq!(RESTART_WINDOW, Duration::from_secs(60));
    let mut limiter = RestartLimiter::new();
    for attempt in 0..5 {
        assert!(limiter.can_restart(0), "restart {attempt} must be allowed");
        limiter.record(0);
    }
    assert!(!limiter.can_restart(0));
    assert_eq!(limiter.count(0), 5);
    assert!(limiter.can_restart(60 * SECOND_NS + 1));
}

#[test]
fn the_sixth_restart_only_logs_an_error_for_that_child() {
    let now = Arc::new(AtomicU64::new(0));
    let clock = Arc::clone(&now);
    let mut supervisor =
        RestartSupervisor::new().with_clock(Box::new(move || clock.load(Ordering::SeqCst)));
    let mut restarts = 0;
    let mut logs = Vec::new();
    for _ in 0..5 {
        let outcome = supervisor.supervise(
            "InferenceWorkers",
            false,
            &mut || {
                restarts += 1;
                true
            },
            &mut |line| logs.push(line),
        );
        assert_eq!(outcome, RestartOutcome::Restarted);
    }
    let outcome = supervisor.supervise(
        "InferenceWorkers",
        false,
        &mut || {
            restarts += 1;
            true
        },
        &mut |line| logs.push(line),
    );
    assert_eq!(outcome, RestartOutcome::LimitExceeded);
    assert_eq!(restarts, 5);
    assert_eq!(
        logs,
        vec!["Restart limit exceeded for InferenceWorkers".to_string()]
    );
    assert_eq!(supervisor.restart_count("InferenceWorkers"), 5);

    // The window slides: one minute later the child may restart again.
    now.store(60 * SECOND_NS + SECOND_NS, Ordering::SeqCst);
    let outcome = supervisor.supervise(
        "InferenceWorkers",
        false,
        &mut || {
            restarts += 1;
            true
        },
        &mut |line| logs.push(line),
    );
    assert_eq!(outcome, RestartOutcome::Restarted);
    assert_eq!(restarts, 6);
}

#[test]
fn one_child_hitting_the_limit_does_not_block_the_other_roles() {
    let mut supervisor = RestartSupervisor::new().with_clock(Box::new(|| 0));
    let mut restart = || true;
    let mut logs = Vec::new();
    for _ in 0..5 {
        assert_eq!(
            supervisor.supervise("InferenceWorkers", false, &mut restart, &mut |line| {
                logs.push(line)
            }),
            RestartOutcome::Restarted
        );
    }
    assert_eq!(
        supervisor.supervise("InferenceWorkers", false, &mut restart, &mut |line| {
            logs.push(line)
        }),
        RestartOutcome::LimitExceeded
    );
    assert_eq!(
        supervisor.supervise("MgmtProcess", false, &mut restart, &mut |line| {
            logs.push(line)
        }),
        RestartOutcome::Restarted
    );
    assert_eq!(
        supervisor.supervise("ObsProcess", false, &mut restart, &mut |line| {
            logs.push(line)
        }),
        RestartOutcome::Restarted
    );
    assert_eq!(supervisor.restart_count("MgmtProcess"), 1);
    assert_eq!(supervisor.restart_count("ObsProcess"), 1);
    assert_eq!(logs.len(), 1);
}

#[test]
fn a_running_child_is_never_counted_or_restarted() {
    let mut supervisor = RestartSupervisor::new().with_clock(Box::new(|| 0));
    let mut restarts = 0;
    let outcome = supervisor.supervise(
        "MgmtProcess",
        true,
        &mut || {
            restarts += 1;
            true
        },
        &mut |_| {},
    );
    assert_eq!(outcome, RestartOutcome::Running);
    assert_eq!(restarts, 0);
    assert_eq!(supervisor.restart_count("MgmtProcess"), 0);
}

#[test]
fn a_failed_restart_does_not_consume_the_budget() {
    let mut supervisor = RestartSupervisor::new().with_clock(Box::new(|| 0));
    for _ in 0..10 {
        assert_eq!(
            supervisor.supervise("ObsProcess", false, &mut || false, &mut |_| {}),
            RestartOutcome::RestartFailed
        );
    }
    assert_eq!(supervisor.restart_count("ObsProcess"), 0);
    assert_eq!(
        supervisor.supervise("ObsProcess", false, &mut || true, &mut |_| {}),
        RestartOutcome::Restarted
    );
    assert_eq!(supervisor.restart_count("ObsProcess"), 1);
}
