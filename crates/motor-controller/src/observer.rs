// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Observer port for instance lifecycle notifications (p8).
//!
//! Mirrors `motor/controller/core/observer.py`: the manager notifies attached
//! observers with a read-only view of the instance. The Rust port receives an
//! owned snapshot so observer callbacks never run while the manager lock is
//! held (Python explicitly allows observers to re-enter the manager).

use motor_types::{Instance, ObserverEvent};

/// One attached observer (`EventPusher`, `FaultManager`, ...).
pub trait Observer: Send + Sync {
    /// Handle one lifecycle event for `instance`.
    fn update(&self, instance: &Instance, event: ObserverEvent);
}
