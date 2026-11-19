// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p8 batch 2: Observer contract — numeric event values and the manager
//! fan-out (`motor/controller/core/observer.py`).

use std::sync::{Arc, Mutex};

use motor_controller::instance_manager::{InstanceManager, InstanceManagerConfig};
use motor_controller::observer::Observer;
use motor_types::{InsStatus, Instance, ObserverEvent};

#[derive(Debug, Default)]
struct RecordingObserver {
    events: Mutex<Vec<(i64, ObserverEvent)>>,
}

impl Observer for RecordingObserver {
    fn update(&self, instance: &Instance, event: ObserverEvent) {
        self.events
            .lock()
            .expect("observer lock")
            .push((instance.id, event));
    }
}

fn instance(id: i64) -> Instance {
    Instance {
        job_name: format!("job-{id}"),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: motor_types::FtCapabilitySnapshot::default(),
        id,
        role: "union".to_string(),
        status: InsStatus::Initial,
        parallel_config: None,
        enable_multi_endpoints: false,
        node_managers: Vec::new(),
        endpoints: Default::default(),
        gathered_workload: motor_types::Workload::default(),
    }
}

#[test]
fn observer_event_values_match_the_python_enum() {
    assert_eq!(ObserverEvent::InstanceInitial.as_u8(), 0);
    assert_eq!(ObserverEvent::InstanceReady.as_u8(), 1);
    assert_eq!(ObserverEvent::InstanceSeparated.as_u8(), 2);
    assert_eq!(ObserverEvent::InstanceRemoved.as_u8(), 3);
    assert_eq!(ObserverEvent::InstancePaused.as_u8(), 4);
    assert_eq!(ObserverEvent::InstanceResumed.as_u8(), 5);
}

#[test]
fn add_and_delete_fan_out_to_attached_observers() {
    let manager = InstanceManager::new(InstanceManagerConfig {
        check_interval_seconds: 1,
        enable_dp_scale_down: false,
    });
    let observer = Arc::new(RecordingObserver::default());
    manager.attach(Arc::clone(&observer) as Arc<dyn Observer>);
    assert_eq!(manager.observer_count(), 1);

    assert!(manager.add_instance(instance(1)));
    assert!(
        !manager.add_instance(instance(1)),
        "duplicate ids are rejected"
    );
    assert!(manager.del_instance(1));

    let events = observer.events.lock().expect("observer lock").clone();
    // Python `del_instance` removes without notifying; only the insert fans out.
    assert_eq!(events, vec![(1, ObserverEvent::InstanceInitial)]);
}

#[test]
fn replace_instance_does_not_re_notify_observers() {
    let manager = InstanceManager::new(InstanceManagerConfig {
        check_interval_seconds: 1,
        enable_dp_scale_down: false,
    });
    let observer = Arc::new(RecordingObserver::default());
    manager.attach(Arc::clone(&observer) as Arc<dyn Observer>);
    assert!(manager.add_instance(instance(2)));

    let mut updated = instance(2);
    updated.model_name = "model-v2".to_string();
    assert!(manager.replace_instance(updated));
    assert_eq!(
        manager.get_instance(2).expect("instance").model_name,
        "model-v2"
    );
    assert_eq!(
        observer.events.lock().expect("observer lock").len(),
        1,
        "replacement joins keep the instance identity and must not re-notify"
    );

    assert!(
        !manager.replace_instance(instance(3)),
        "unknown ids are rejected"
    );
}
