// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Alarm exit port.
//!
//! The Python instance model raises alarms inline (see `instance.py`
//! `ServerExceptionEvent` uses). p2 inverts that dependency with a trait so
//! `motor-types` never depends on a controller crate (PLAN.md p2: "AlarmSink
//! 倒置只动 `Instance` 的告警出口").

/// One alarm emitted by an instance state transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlarmEvent {
    /// Alarm identifier / event name (frozen literal).
    pub name: String,
    /// Severity label as produced by the controller.
    pub level: String,
    /// Human-readable detail; never parsed by the receiver.
    pub detail: String,
}

/// Receiver of Motor alarms. Implemented by the controller alarm sink.
pub trait AlarmSink: Send + Sync {
    /// Emit one alarm. Implementations must not panic.
    fn emit(&self, event: AlarmEvent);
}

/// No-op sink used by tests and by phases that have no alarm backend yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAlarmSink;

impl AlarmSink for NoopAlarmSink {
    fn emit(&self, _event: AlarmEvent) {}
}
