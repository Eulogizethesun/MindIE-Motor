// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Frozen controller instance state machine (PLAN.md p8).
//!
//! Mirrors `InstanceManager.transitions` in
//! `motor/controller/core/instance_manager.py` at the `python-reference` tag:
//! 5 states × 6 condition events = 30 cells, of which exactly 19 are legal.
//! The table is byte-for-byte the Python dictionary; the value is a pure
//! lookup so callers can enumerate all cells without side effects.

use motor_types::{InsConditionEvent, InsStatus};

/// The 19 legal `(from, event) -> to` transitions, declared in the same order
/// as the Python literal so a fixture diff pinpoints any reordering.
pub const LEGAL_TRANSITIONS: [(InsStatus, InsConditionEvent, InsStatus); 19] = [
    (
        InsStatus::Initial,
        InsConditionEvent::InstanceInit,
        InsStatus::Initial,
    ),
    (
        InsStatus::Initial,
        InsConditionEvent::InstanceNormal,
        InsStatus::Active,
    ),
    (
        InsStatus::Initial,
        InsConditionEvent::InstanceAbnormal,
        InsStatus::Inactive,
    ),
    (
        InsStatus::Initial,
        InsConditionEvent::InstanceHeartbeatTimeout,
        InsStatus::Deleted,
    ),
    (
        InsStatus::Active,
        InsConditionEvent::InstanceNormal,
        InsStatus::Active,
    ),
    (
        InsStatus::Active,
        InsConditionEvent::InstanceHeartbeatTimeout,
        InsStatus::Inactive,
    ),
    (
        InsStatus::Active,
        InsConditionEvent::InstanceAbnormal,
        InsStatus::Inactive,
    ),
    (
        InsStatus::Inactive,
        InsConditionEvent::InstanceAbnormal,
        InsStatus::Inactive,
    ),
    (
        InsStatus::Inactive,
        InsConditionEvent::InstanceNormal,
        InsStatus::Active,
    ),
    (
        InsStatus::Inactive,
        InsConditionEvent::InstanceInit,
        InsStatus::Initial,
    ),
    (
        InsStatus::Inactive,
        InsConditionEvent::InstanceHeartbeatTimeout,
        InsStatus::Deleted,
    ),
    (
        InsStatus::Active,
        InsConditionEvent::InstancePaused,
        InsStatus::Paused,
    ),
    (
        InsStatus::Inactive,
        InsConditionEvent::InstancePaused,
        InsStatus::Paused,
    ),
    (
        InsStatus::Initial,
        InsConditionEvent::InstancePaused,
        InsStatus::Paused,
    ),
    (
        InsStatus::Paused,
        InsConditionEvent::InstancePaused,
        InsStatus::Paused,
    ),
    (
        InsStatus::Paused,
        InsConditionEvent::InstanceResumed,
        InsStatus::Active,
    ),
    (
        InsStatus::Paused,
        InsConditionEvent::InstanceNormal,
        InsStatus::Active,
    ),
    (
        InsStatus::Paused,
        InsConditionEvent::InstanceHeartbeatTimeout,
        InsStatus::Deleted,
    ),
    (
        InsStatus::Paused,
        InsConditionEvent::InstanceAbnormal,
        InsStatus::Inactive,
    ),
];

/// All five lifecycle states in Python declaration order.
pub const ALL_STATES: [InsStatus; 5] = [
    InsStatus::Initial,
    InsStatus::Inactive,
    InsStatus::Active,
    InsStatus::Paused,
    InsStatus::Deleted,
];

/// All six condition events in Python declaration order.
pub const ALL_EVENTS: [InsConditionEvent; 6] = [
    InsConditionEvent::InstanceInit,
    InsConditionEvent::InstanceHeartbeatTimeout,
    InsConditionEvent::InstanceNormal,
    InsConditionEvent::InstanceAbnormal,
    InsConditionEvent::InstancePaused,
    InsConditionEvent::InstanceResumed,
];

/// Look up the target state for one cell.
///
/// `None` means the cell is illegal: the Python manager logs
/// `No valid state transition ...` and returns failure.
#[must_use]
pub fn transition(from: InsStatus, event: InsConditionEvent) -> Option<InsStatus> {
    LEGAL_TRANSITIONS
        .iter()
        .find(|(source, trigger, _)| *source == from && *trigger == event)
        .map(|(_, _, target)| *target)
}

/// Whether the `(from, event)` cell is legal.
#[must_use]
pub fn is_legal(from: InsStatus, event: InsConditionEvent) -> bool {
    transition(from, event).is_some()
}

/// Enumerate the whole 30-cell matrix as `(from, event, target)` with `None`
/// for the 11 illegal cells. Order follows [`ALL_STATES`] × [`ALL_EVENTS`].
#[must_use]
pub fn matrix() -> Vec<(InsStatus, InsConditionEvent, Option<InsStatus>)> {
    let mut cells = Vec::with_capacity(ALL_STATES.len() * ALL_EVENTS.len());
    for from in ALL_STATES {
        for event in ALL_EVENTS {
            cells.push((from, event, transition(from, event)));
        }
    }
    cells
}
