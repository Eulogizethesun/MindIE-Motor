// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Native engine runtime state (`RuntimeState`).

use motor_types::EndpointStatus;

/// Node-local runtime state of one engine endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeState {
    /// Process is up but readiness has not been observed yet.
    Starting,
    /// Engine is alive and past its startup timeout window (process-only probe).
    Running,
    /// Readiness probe succeeded.
    Ready,
    /// Readiness probe failed after the startup window (or the process died).
    Unhealthy,
    /// A stop was requested; further probes must not downgrade the state.
    Stopping,
    /// The process is gone.
    Stopped,
}

impl RuntimeState {
    /// Python `RuntimeState.value`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Ready => "ready",
            Self::Unhealthy => "unhealthy",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
        }
    }

    /// Endpoint status reported for this runtime state.
    ///
    /// `Starting`/`Stopping` keep the previous status (model loading is not a
    /// failure; a stopping endpoint must not flap back to ABNORMAL).
    #[must_use]
    pub const fn detected_status(self) -> Option<EndpointStatus> {
        match self {
            Self::Running => Some(EndpointStatus::Wait2start),
            Self::Ready => Some(EndpointStatus::Normal),
            Self::Unhealthy | Self::Stopped => Some(EndpointStatus::Abnormal),
            Self::Starting | Self::Stopping => None,
        }
    }
}
