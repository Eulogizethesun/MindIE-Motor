// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Unified instance recovery (`motor/controller/core/recovery_service.py`).
//!
//! One path serves the manual terminate API, precision auto-recovery and the
//! northbound callbacks:
//!
//! 1. separate the instance from scheduling;
//! 2. ask every NodeManager of the instance to stop (all must agree);
//! 3. clear the active precision alarm (raise + CLEAR copy) when OM reporting
//!    is enabled;
//! 4. notify the Coordinator that the precision alarm was cleared.
//!
//! ETCD/HTTP side effects sit behind [`RecoveryPorts`]; the ordering and the
//! fail-closed branches (no active alarm, non-Alarm record) are frozen.

use motor_types::NodeManagerInfo;

use crate::instance_manager::InstanceManager;
use crate::observability::{AlarmRecord, Observability};

/// Side-effect port for recovery.
pub trait RecoveryPorts {
    /// `InstanceManager.separate_instance`.
    fn separate_instance(&mut self, instance_id: i64) -> bool;
    /// `NodeManagerApiClient.stop`; `false` on any transport/HTTP failure.
    fn stop_node_manager(&mut self, node_manager: &NodeManagerInfo) -> bool;
    /// `CoordinatorApiClient.notify_precision_alarm_cleared`.
    fn notify_precision_alarm_cleared(
        &mut self,
        p_instance_id: Option<i64>,
        d_instance_id: i64,
    ) -> bool;
}

/// `PrecisionRecoveryOutcome`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrecisionRecoveryOutcome {
    /// Every requested instance was separated and stop was attempted.
    pub terminated: bool,
    /// An active precision alarm was found and cleared.
    pub cleared: bool,
    /// `moi` of the cleared alarm.
    pub moi: String,
    /// Coordinator acknowledged the scheduler-state clear.
    pub scheduler_state_cleared: bool,
}

/// `terminate_instance_for_recovery`.
pub fn terminate_instance_for_recovery<P: RecoveryPorts>(
    manager: &InstanceManager,
    ports: &mut P,
    instance_id: i64,
) -> bool {
    let Some(_) = manager.get_instance(instance_id) else {
        return false;
    };
    ports.separate_instance(instance_id);
    let Some(instance) = manager.get_instance(instance_id) else {
        return false;
    };
    let mut all_ok = true;
    for node_manager in instance.get_node_managers() {
        all_ok = ports.stop_node_manager(node_manager) && all_ok;
    }
    all_ok
}

/// `_normalize_p_id`: `None` for empty/non-positive ids.
#[must_use]
pub fn normalize_p_id(p_instance_id: Option<i64>) -> Option<i64> {
    match p_instance_id {
        Some(id) if id > 0 => Some(id),
        _ => None,
    }
}

/// `_normalize_d_id`: clamp to zero.
#[must_use]
pub fn normalize_d_id(d_instance_id: i64) -> i64 {
    d_instance_id.max(0)
}

/// `is_precision_raise_alarm`: uncleared precision ALARM.
#[must_use]
pub fn is_precision_raise_alarm(record: &AlarmRecord) -> bool {
    record.is_precision_raise()
}

/// `terminate_pd_group`: terminate D then P; `false` when nothing was attempted
/// or any termination failed.
pub fn terminate_pd_group<P: RecoveryPorts>(
    manager: &InstanceManager,
    ports: &mut P,
    p_instance_id: Option<i64>,
    d_instance_id: i64,
    reason: &str,
) -> bool {
    let _ = reason;
    let p_id = normalize_p_id(p_instance_id);
    let d_id = normalize_d_id(d_instance_id);
    let mut all_ok = true;
    let mut attempted = false;
    if d_id > 0 {
        attempted = true;
        all_ok = terminate_instance_for_recovery(manager, ports, d_id) && all_ok;
    }
    if let Some(p_id) = p_id {
        attempted = true;
        all_ok = terminate_instance_for_recovery(manager, ports, p_id) && all_ok;
    }
    attempted && all_ok
}

/// `complete_precision_pd_group_recovery`.
#[allow(clippy::too_many_arguments)]
pub fn complete_precision_pd_group_recovery<P: RecoveryPorts>(
    manager: &InstanceManager,
    ports: &mut P,
    observability: &mut Observability,
    p_instance_id: Option<i64>,
    d_instance_id: i64,
    raise_record: Option<AlarmRecord>,
    terminate: bool,
    report_to_om: bool,
) -> PrecisionRecoveryOutcome {
    let p_id = normalize_p_id(p_instance_id);
    let d_id = normalize_d_id(d_instance_id);

    let mut terminated = true;
    if terminate {
        terminated = terminate_pd_group(manager, ports, p_id, d_id, "precision_recovery");
        if !terminated {
            return PrecisionRecoveryOutcome::default();
        }
    }

    let raise_rec = raise_record.or_else(|| {
        observability
            .alarm_store
            .find_active_precision_alarm(p_id, d_id)
            .cloned()
    });

    let Some(raise_rec) = raise_rec else {
        let scheduler_state_cleared = ports.notify_precision_alarm_cleared(p_id, d_id);
        return PrecisionRecoveryOutcome {
            terminated,
            cleared: false,
            moi: String::new(),
            scheduler_state_cleared,
        };
    };

    // A non-Alarm record cannot be cleared: OM reporting is also skipped, so
    // clearing scheduler state alone would desync the two stores.
    if raise_rec.category != crate::observability::CATEGORY_ALARM {
        return PrecisionRecoveryOutcome {
            terminated,
            cleared: false,
            moi: String::new(),
            scheduler_state_cleared: false,
        };
    }

    if report_to_om {
        let mut clear_copy = raise_rec.clone();
        clear_copy.clear();
        observability.add_alarms(vec![raise_rec.clone(), clear_copy]);
    }

    let moi = raise_rec.moi.clone();
    let scheduler_state_cleared = ports.notify_precision_alarm_cleared(p_id, d_id);
    PrecisionRecoveryOutcome {
        terminated,
        cleared: true,
        moi,
        scheduler_state_cleared,
    }
}
