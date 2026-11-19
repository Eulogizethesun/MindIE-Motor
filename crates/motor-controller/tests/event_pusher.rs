// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p8 acceptance: EventPusher's three frozen semantics.
//!
//! 1. a failed incremental refresh → exactly one full `SET`;
//! 2. a failed `SET` is not recursively re-enqueued;
//! 3. a failed `SET` does not advance the sent fingerprint.

use std::collections::BTreeMap;

use motor_controller::event_pusher::{
    CoordinatorHeartbeat, EventPusher, EventPusherConfig, InstanceRefreshSender, ProcessOutcome,
    UpdateOutcome,
};
use motor_types::{EventType, InsStatus, Instance, ObserverEvent, ParallelConfig, Workload};

#[derive(Debug, Default)]
struct FakeSender {
    fail_incremental: bool,
    fail_set: bool,
    sent: Vec<(EventType, Vec<i64>)>,
    refresh_host: Option<String>,
    reset_calls: usize,
}

impl InstanceRefreshSender for FakeSender {
    fn send(&mut self, event: EventType, instances: &[Instance]) -> Result<(), String> {
        let fails = match event {
            EventType::Set => self.fail_set,
            _ => self.fail_incremental,
        };
        if fails {
            return Err("transport down".to_string());
        }
        self.sent.push((
            event,
            instances.iter().map(|instance| instance.id).collect(),
        ));
        Ok(())
    }

    fn set_refresh_host(&mut self, host: Option<&str>) {
        self.refresh_host = host.map(str::to_string);
    }

    fn reset_client(&mut self) {
        self.reset_calls += 1;
    }
}

fn pusher() -> EventPusher {
    EventPusher::new(
        EventPusherConfig {
            coordinator_heartbeat_interval: 10.0,
            coordinator_set_sync_interval: 300,
            enable_dp_scale_down: false,
        },
        0.0,
    )
}

fn instance(id: i64) -> Instance {
    instance_named(id, &format!("job-{id}"))
}

fn instance_named(id: i64, job_name: &str) -> Instance {
    Instance {
        job_name: job_name.to_string(),
        model_name: "model".to_string(),
        engine_type: Some("vllm".to_string()),
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id,
        role: "prefill".to_string(),
        status: InsStatus::Active,
        parallel_config: Some(ParallelConfig::default()),
        enable_multi_endpoints: true,
        node_managers: Vec::new(),
        endpoints: BTreeMap::new(),
        gathered_workload: Workload::default(),
    }
}

#[test]
fn ready_and_resumed_enqueue_add_and_resume() {
    let pusher = pusher();
    assert_eq!(
        pusher.update_event(&instance(1), ObserverEvent::InstanceReady),
        UpdateOutcome::Enqueued(EventType::Add)
    );
    assert_eq!(
        pusher.update_event(&instance(2), ObserverEvent::InstanceResumed),
        UpdateOutcome::Enqueued(EventType::Resume)
    );
    assert_eq!(pusher.queued_events(), 2);
}

#[test]
fn separated_and_paused_require_a_known_instance() {
    let pusher = pusher();
    assert_eq!(
        pusher.update_event(&instance(1), ObserverEvent::InstanceSeparated),
        UpdateOutcome::Ignored
    );
    assert_eq!(
        pusher.update_event(&instance(1), ObserverEvent::InstancePaused),
        UpdateOutcome::Ignored
    );
    assert_eq!(
        pusher.update_event(&instance(1), ObserverEvent::InstanceReady),
        UpdateOutcome::Enqueued(EventType::Add)
    );
    assert_eq!(
        pusher.update_event(&instance(1), ObserverEvent::InstanceSeparated),
        UpdateOutcome::Enqueued(EventType::Del)
    );
    assert_eq!(
        pusher.update_event(&instance(1), ObserverEvent::InstancePaused),
        UpdateOutcome::Ignored,
        "the instance was removed by the DEL"
    );
}

#[test]
fn superseded_instance_removal_is_suppressed() {
    let pusher = pusher();
    pusher.update_event(&instance(5), ObserverEvent::InstanceReady);
    let stale = instance_named(4, "job-5");
    assert_eq!(
        pusher.update_event(&stale, ObserverEvent::InstanceRemoved),
        UpdateOutcome::Suppressed
    );
    let current = instance_named(5, "job-5");
    assert_eq!(
        pusher.update_event(&current, ObserverEvent::InstanceRemoved),
        UpdateOutcome::Enqueued(EventType::Del)
    );
}

#[test]
fn failed_incremental_refresh_queues_exactly_one_set() {
    let pusher = pusher();
    pusher.update_event(&instance(1), ObserverEvent::InstanceReady);
    pusher.update_event(&instance(2), ObserverEvent::InstanceReady);

    let mut sender = FakeSender {
        fail_incremental: true,
        ..FakeSender::default()
    };
    assert_eq!(
        pusher.process_next(&mut sender),
        Some(ProcessOutcome::SendFailed {
            event_type: EventType::Add,
            requeued_set: true
        })
    );
    assert_eq!(
        pusher.process_next(&mut sender),
        Some(ProcessOutcome::SendFailed {
            event_type: EventType::Add,
            requeued_set: false
        }),
        "a second incremental failure must not queue another SET"
    );
    assert_eq!(pusher.queued_events(), 1, "exactly one full SET is queued");

    let mut sender = FakeSender::default();
    assert_eq!(
        pusher.process_next(&mut sender),
        Some(ProcessOutcome::Sent {
            event_type: EventType::Set,
            instance_ids: vec![1, 2]
        })
    );
}

#[test]
fn failed_set_is_not_requeued_and_does_not_advance_fingerprint() {
    let pusher = pusher();
    pusher.update_event(&instance(1), ObserverEvent::InstanceReady);
    let mut ok = FakeSender::default();
    pusher.process_next(&mut ok);
    assert_eq!(
        pusher.last_sent_fingerprint(),
        None,
        "ADD does not set a fingerprint"
    );

    pusher.push_event(EventType::Set);
    let mut sender = FakeSender {
        fail_set: true,
        ..FakeSender::default()
    };
    assert_eq!(
        pusher.process_next(&mut sender),
        Some(ProcessOutcome::SendFailed {
            event_type: EventType::Set,
            requeued_set: false
        })
    );
    assert_eq!(
        pusher.queued_events(),
        0,
        "failed SET is not recursively queued"
    );
    assert_eq!(pusher.last_sent_fingerprint(), None);
}

#[test]
fn successful_set_advances_fingerprint() {
    let pusher = pusher();
    pusher.update_event(&instance(3), ObserverEvent::InstanceReady);
    pusher.update_event(&instance(1), ObserverEvent::InstanceReady);
    let mut sender = FakeSender::default();
    pusher.process_next(&mut sender);
    pusher.process_next(&mut sender);
    assert_eq!(sender.sent.len(), 2);
    pusher.push_event(EventType::Set);
    assert_eq!(
        pusher.process_next(&mut sender),
        Some(ProcessOutcome::Sent {
            event_type: EventType::Set,
            instance_ids: vec![1, 3]
        })
    );
    assert_eq!(pusher.last_sent_fingerprint(), Some(vec![1, 3]));
}

#[test]
fn empty_roster_skips_set() {
    let pusher = pusher();
    pusher.push_event(EventType::Set);
    let mut sender = FakeSender::default();
    assert_eq!(
        pusher.process_next(&mut sender),
        Some(ProcessOutcome::EmptySetSkipped)
    );
    assert!(sender.sent.is_empty());
}

#[test]
fn heartbeat_loss_set_retries_until_success() {
    let pusher = pusher();
    pusher.update_event(&instance(1), ObserverEvent::InstanceReady);
    let mut sender = FakeSender::default();
    pusher.process_next(&mut sender);

    // First successful heartbeat, then a failure crosses the threshold.
    let first = pusher.coordinator_heartbeat_tick(&CoordinatorHeartbeat::Response { ready: true });
    assert!(first.first_success);
    let lost = pusher.coordinator_heartbeat_tick(&CoordinatorHeartbeat::Failure {
        error: "down".to_string(),
    });
    assert!(lost.heartbeat_lost);
    assert!(lost.enqueued_set);
    assert!(lost.reset_client);
    assert!(pusher.resync_after_hb_loss());

    let mut failing = FakeSender {
        fail_set: true,
        ..FakeSender::default()
    };
    assert_eq!(
        pusher.process_next(&mut failing),
        Some(ProcessOutcome::ResyncRetryPending)
    );
    pusher.requeue_resync_set();
    assert_eq!(pusher.queued_events(), 1);

    let mut ok = FakeSender::default();
    assert_eq!(
        pusher.process_next(&mut ok),
        Some(ProcessOutcome::Sent {
            event_type: EventType::Set,
            instance_ids: vec![1]
        })
    );
    assert!(!pusher.resync_after_hb_loss());
}

#[test]
fn coordinator_not_ready_pushes_set_once_per_episode() {
    let pusher = pusher();
    let first = pusher.coordinator_heartbeat_tick(&CoordinatorHeartbeat::Response { ready: false });
    assert!(first.first_success);
    assert!(first.enqueued_set);
    assert_eq!(pusher.queued_events(), 1);

    let second =
        pusher.coordinator_heartbeat_tick(&CoordinatorHeartbeat::Response { ready: false });
    assert!(!second.enqueued_set, "repeated not-ready must not spam SET");

    let ready = pusher.coordinator_heartbeat_tick(&CoordinatorHeartbeat::Response { ready: true });
    assert!(!ready.enqueued_set);

    let third = pusher.coordinator_heartbeat_tick(&CoordinatorHeartbeat::Response { ready: false });
    assert!(third.enqueued_set, "a new not-ready episode pushes once");
}

#[test]
fn heartbeat_failure_before_first_success_does_not_push() {
    let pusher = pusher();
    let tick = pusher.coordinator_heartbeat_tick(&CoordinatorHeartbeat::Failure {
        error: "unreachable".to_string(),
    });
    assert!(!tick.enqueued_set);
    assert!(tick.reset_client);
    assert_eq!(pusher.queued_events(), 0);
}

#[test]
fn failover_targets_the_reporting_master() {
    let pusher = pusher();
    let mut sender = FakeSender::default();
    pusher.notify_coordinator_failover(&mut sender, Some("10.0.0.8"));
    assert_eq!(sender.refresh_host.as_deref(), Some("10.0.0.8"));
    assert_eq!(pusher.queued_events(), 1);
    assert!(pusher.resync_after_hb_loss());
}

#[test]
fn periodic_set_follows_the_sync_interval() {
    let pusher = pusher();
    assert!(!pusher.periodic_tick(299.0));
    assert!(pusher.periodic_tick(300.0));
    assert_eq!(pusher.queued_events(), 1);
    assert!(!pusher.periodic_tick(301.0));
    assert!(pusher.periodic_tick(600.0));
}
