// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2: agent-hint KVC lifecycle adaptation.
//!
//! The deterministic status sequences, counter snapshots, state mapping and
//! management request bodies come from the frozen Python reference
//! (`fixtures/p12/agent_hint_lifecycle_golden.json`, tag `python-reference`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use motor_config::coordinator::KvcLifecycleConfig;
use motor_scheduler::runtime::agent_hint_lifecycle::{
    build_manage_request_body, summarize_edit_results, AgentHintLifecycleManager,
    CentralAgentLifecycle, EditResult, IdleTimerScheduler, KvcCounters, KvcSessionState,
    LifecycleConfig, ManageSender, PressureGate,
};
use serde_json::Value;

type TimerJob = (Duration, Box<dyn FnOnce() + Send + 'static>);

#[derive(Default)]
struct ManualScheduler {
    jobs: Mutex<Vec<TimerJob>>,
}

impl ManualScheduler {
    fn pending(&self) -> usize {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    fn fire_all(&self) {
        let jobs = std::mem::take(
            &mut *self
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for (_delay, job) in jobs {
            job();
        }
    }
}

impl IdleTimerScheduler for ManualScheduler {
    fn schedule(&self, delay: Duration, job: Box<dyn FnOnce() + Send + 'static>) {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((delay, job));
    }
}

#[derive(Default)]
struct RecordingSender {
    calls: Mutex<Vec<(String, String)>>,
    fail: AtomicBool,
    results: Mutex<Vec<EditResult>>,
}

impl RecordingSender {
    fn calls(&self) -> Vec<(String, String)> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl ManageSender for RecordingSender {
    fn send_edit(&self, session_id: &str, edit_type: &str) -> Result<Vec<EditResult>, String> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((session_id.to_string(), edit_type.to_string()));
        if self.fail.load(Ordering::Relaxed) {
            return Err("boom".to_string());
        }
        Ok(self
            .results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }
}

struct DenyGate;

impl PressureGate for DenyGate {
    fn allow_action(&self) -> bool {
        false
    }
}

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p12/agent_hint_lifecycle_golden.json");
    let text = std::fs::read_to_string(&path).expect("read lifecycle golden");
    serde_json::from_str(&text).expect("parse lifecycle golden")
}

fn sender_default() -> Arc<RecordingSender> {
    Arc::new(RecordingSender {
        calls: Mutex::new(Vec::new()),
        fail: AtomicBool::new(false),
        results: Mutex::new(vec![EditResult::new(true)]),
    })
}

fn base_config() -> LifecycleConfig {
    LifecycleConfig {
        enabled: true,
        max_sessions: 8,
        idle_offload_s: 0.0,
        idle_evict_s: 0.0,
        queue_size: 8,
        prefetch_enabled: true,
    }
}

fn build_manager(config: LifecycleConfig) -> (AgentHintLifecycleManager, Arc<ManualScheduler>) {
    let scheduler = Arc::new(ManualScheduler::default());
    let manager = AgentHintLifecycleManager::new(
        config,
        Arc::clone(&scheduler) as Arc<dyn IdleTimerScheduler>,
    );
    (manager, scheduler)
}

fn assert_counters(stats: KvcCounters, golden: &Value) {
    for key in KvcCounters::KEYS {
        assert_eq!(
            stats.get(key),
            Some(golden[key].as_i64().expect("counter is an integer")),
            "counter {key} diverged from the frozen reference"
        );
    }
}

fn wait_for_calls(sender: &RecordingSender, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while sender.calls().len() < expected {
        assert!(
            Instant::now() < deadline,
            "sender was called {} times, expected {expected}",
            sender.calls().len()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn management_bodies_match_the_frozen_reference() {
    let golden = fixture();
    let bodies = &golden["bodies"];
    let session = build_manage_request_body("sid-1", "offload", "m", "session", None, None)
        .expect("session target needs no coordinates");
    assert_eq!(session, bodies["offload:session"]);
    let prefetch = build_manage_request_body("sid-1", "prefetch", "m", "session", None, None)
        .expect("prefetch body");
    assert_eq!(prefetch, bodies["prefetch:session"]);
    let messages = build_manage_request_body("sid-1", "evict", "m", "messages", Some(4), Some(9))
        .expect("messages target with coordinates");
    assert_eq!(messages, bodies["evict:messages"]);

    assert!(build_manage_request_body("s", "bogus", "m", "session", None, None).is_err());
    assert!(build_manage_request_body("s", "evict", "m", "bogus", None, None).is_err());
    assert!(
        build_manage_request_body("s", "evict", "m", "tools", None, Some(3)).is_err(),
        "messages/tools require both block coordinates"
    );
}

#[test]
fn edit_result_summary_matches_the_reference() {
    let golden = fixture();
    let mixed = [
        EditResult::new(true),
        EditResult::new(false),
        EditResult::without_status(),
        EditResult::without_status(),
    ];
    let reference = golden["summary"]["mixed"].as_array().unwrap();
    assert_eq!(
        summarize_edit_results(&mixed),
        (
            reference[0].as_u64().unwrap() as usize,
            reference[1].as_u64().unwrap() as usize,
        )
    );
    assert_eq!(summarize_edit_results(&[]), (0, 0));
}

#[test]
fn record_state_mapping_matches_the_reference() {
    let golden = fixture();
    let (manager, _scheduler) = build_manager(base_config());
    for (state, expected) in golden["record_state_mapping"].as_object().unwrap() {
        let mapped = manager.record_state("probe", state);
        let expected = match expected.as_str().unwrap() {
            "idle" => KvcSessionState::Idle,
            "resident" => KvcSessionState::Resident,
            "finalized" => KvcSessionState::Finalized,
            _ => KvcSessionState::Unknown,
        };
        assert_eq!(mapped, expected, "state {state}");
    }
    assert_eq!(
        manager.record_state("", "pause"),
        KvcSessionState::Unknown,
        "a blank session id has no record"
    );
    manager.aclose();
}

#[test]
fn terminal_sequence_matches_the_frozen_counters() {
    let golden = fixture();
    let scenario = &golden["scenario"];
    let sender = sender_default();
    let (manager, _scheduler) = build_manager(base_config());
    manager.set_sender(Some(Arc::clone(&sender) as Arc<dyn ManageSender>));

    assert!(manager.on_status("s1", "pause", 0, true, None).is_none());
    assert!(manager.on_status("s1", "resume", 0, true, None).is_none());
    let evicted = manager
        .on_status("s1", "finalize", 0, true, None)
        .expect("finalize dispatches an awaited evict");
    assert_eq!(evicted, vec![EditResult::new(true)]);
    assert!(
        manager.on_status("s1", "finalize", 0, true, None).is_none(),
        "a repeated finalize is ignored"
    );
    assert!(
        manager.on_status("s1", "running", 2, true, None).is_none(),
        "a newer running epoch revives without dispatching"
    );
    assert!(manager.on_status("s1", "tool", 0, true, None).is_none());
    assert!(manager.on_status("s1", "bogus", 0, true, None).is_none());
    assert!(manager.on_status("s1", "pause", 0, false, None).is_none());

    let calls = sender.calls();
    let expected: Vec<(String, String)> = scenario["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| {
            (
                call[0].as_str().unwrap().to_string(),
                call[1].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(calls, expected);
    assert_counters(manager.stats(), &scenario["stats_no_timer"]);
    manager.aclose();
}

#[test]
fn idle_offload_then_resume_matches_the_frozen_counters() {
    let golden = fixture();
    let scenario = &golden["scenario"];
    let sender = sender_default();
    let (manager, scheduler) = build_manager(LifecycleConfig {
        idle_offload_s: 0.1,
        ..base_config()
    });
    manager.set_sender(Some(Arc::clone(&sender) as Arc<dyn ManageSender>));

    manager.on_status("s2", "pause", 0, true, None);
    assert_eq!(
        scheduler.pending(),
        1,
        "offload timer armed; evict disabled"
    );
    scheduler.fire_all();
    wait_for_calls(&sender, 1);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(
        sender.calls(),
        vec![("s2".to_string(), "offload".to_string())]
    );

    let prefetched = manager
        .on_status("s2", "resume", 0, true, None)
        .expect("resume prefetches an offloaded session");
    assert_eq!(prefetched, vec![EditResult::new(true)]);
    wait_for_calls(&sender, 2);
    let expected: Vec<(String, String)> = scenario["timer_calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|call| {
            (
                call[0].as_str().unwrap().to_string(),
                call[1].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(sender.calls(), expected);
    assert_counters(manager.stats(), &scenario["stats_timer"]);
    manager.aclose();
}

#[test]
fn stale_idle_timer_does_not_dispatch() {
    let sender = sender_default();
    let (manager, scheduler) = build_manager(LifecycleConfig {
        idle_offload_s: 0.1,
        ..base_config()
    });
    manager.set_sender(Some(Arc::clone(&sender) as Arc<dyn ManageSender>));
    manager.on_status("s", "pause", 0, true, None);
    // Resuming bumps the idle generation, so the armed timer must be a no-op.
    manager.on_status("s", "resume", 0, true, None);
    scheduler.fire_all();
    std::thread::sleep(Duration::from_millis(50));
    assert!(sender.calls().is_empty(), "cancelled timer dispatched work");
    manager.aclose();
}

#[test]
fn capacity_gate_skips_the_action() {
    let sender = sender_default();
    let (manager, _scheduler) = build_manager(base_config());
    manager.set_sender(Some(Arc::clone(&sender) as Arc<dyn ManageSender>));
    manager.set_pressure_provider(Some(Arc::new(DenyGate) as Arc<dyn PressureGate>));
    assert!(manager.on_status("s", "finalize", 0, true, None).is_none());
    assert!(sender.calls().is_empty());
    assert_eq!(manager.stats().gate_skip, 1);
    assert_eq!(manager.stats().evict_total, 0);
    manager.aclose();
}

#[test]
fn sender_failure_only_counts() {
    let sender = sender_default();
    sender.fail.store(true, Ordering::Relaxed);
    let (manager, _scheduler) = build_manager(base_config());
    manager.set_sender(Some(Arc::clone(&sender) as Arc<dyn ManageSender>));
    assert!(manager.on_status("s", "finalize", 0, true, None).is_none());
    let stats = manager.stats();
    assert_eq!(stats.send_fail, 1);
    assert_eq!(stats.evict_total, 0);
    assert_eq!(stats.edit_success, 0);
    manager.aclose();
}

#[test]
fn missing_sender_is_a_skip_not_a_failure() {
    let (manager, _scheduler) = build_manager(base_config());
    assert!(manager.on_status("s", "finalize", 0, true, None).is_none());
    let stats = manager.stats();
    assert_eq!(stats.send_fail, 0);
    assert_eq!(stats.evict_total, 0);
    manager.aclose();
}

#[test]
fn disabled_manager_ignores_events() {
    let sender = sender_default();
    let (manager, _scheduler) = build_manager(LifecycleConfig {
        enabled: false,
        ..base_config()
    });
    manager.set_sender(Some(Arc::clone(&sender) as Arc<dyn ManageSender>));
    assert!(!manager.enabled());
    assert!(manager.on_status("s", "finalize", 0, true, None).is_none());
    assert!(sender.calls().is_empty());
    manager.aclose();
}

#[test]
fn central_owner_applies_events_and_releases_on_finalize() {
    let config = KvcLifecycleConfig {
        enabled: false,
        ..KvcLifecycleConfig::default()
    };
    let mut central = CentralAgentLifecycle::new(3600, 8, Some(&config));
    assert!(central.lifecycle().is_none());
    assert!(central.stats().is_none());

    let released = Mutex::new(Vec::new());
    let release = |session_id: &str, epoch: Option<i64>| {
        released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((session_id.to_string(), epoch));
    };
    let now = motor_scheduler::runtime::agent_hint_lifecycle::monotonic_ms();
    let applied = central.apply_at(
        "central",
        "pause",
        None,
        Some("user"),
        Vec::new(),
        None,
        Some(&release),
        now,
    );
    assert_eq!(applied["applied"], Value::Bool(true));
    assert_eq!(applied["state"], Value::String("pause".to_string()));
    let finalized = central.apply_at(
        "central",
        "finalize",
        Some(3),
        None,
        Vec::new(),
        None,
        Some(&release),
        now + 100,
    );
    assert_eq!(finalized["applied"], Value::Bool(true));
    assert_eq!(finalized["state"], Value::String("finalize".to_string()));
    assert_eq!(
        *released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec![("central".to_string(), Some(3))]
    );
    let record = central.get("central").expect("record survives");
    assert_eq!(record["state"], Value::String("finalize".to_string()));
    central.aclose();
}

#[test]
fn central_owner_dispatches_through_the_lifecycle_manager() {
    let config = KvcLifecycleConfig {
        enabled: true,
        idle_offload_s: 0.0,
        idle_evict_s: 0.0,
        queue_size: 4,
        prefetch_enabled: true,
        ..KvcLifecycleConfig::default()
    };
    let mut central = CentralAgentLifecycle::new(3600, 8, Some(&config));
    assert!(central.lifecycle().is_some());
    let sender = sender_default();
    central.set_sender(Some(Arc::clone(&sender) as Arc<dyn ManageSender>));
    central.apply_at("c", "finalize", Some(0), None, Vec::new(), None, None, 10);
    assert_eq!(sender.calls(), vec![("c".to_string(), "evict".to_string())]);
    let stats = central.stats().expect("KVC enabled");
    assert_eq!(stats.evict_total, 1);
    assert_eq!(stats.edit_success, 1);
    central.aclose();
}
