// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Error types surfaced by the NodeManager state machines.

use std::fmt;

/// NodeManager domain errors. The management API maps each variant to the
/// Python HTTP contract (400/409/500).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeManagerError {
    /// A second in-place engine relaunch started while one is in progress.
    RestartInProgress,
    /// The relaunch cannot resolve its launch parameters (no start recorded or
    /// an instance-id mismatch).
    RestartParam(String),
    /// A retirement set contains endpoint ids this NodeManager does not manage.
    UnmanagedEndpoints(Vec<i64>),
    /// Finalize arrived for a transaction that does not own the local guard.
    StaleTransaction(String),
    /// A different engine FT transaction already owns the local guard.
    ActiveTransaction(String),
    /// The same endpoint is already running with a different launch spec.
    AlreadyRunning(i64),
    /// The native engine exited immediately after spawn.
    ImmediateExit(i32),
    /// A process-group or spawn operation failed.
    Spawn(String),
}

impl fmt::Display for NodeManagerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RestartInProgress => formatter.write_str("Engine restart already in progress"),
            Self::RestartParam(reason) => formatter.write_str(reason),
            Self::UnmanagedEndpoints(ids) => {
                write!(formatter, "cannot retire unmanaged endpoint ids: {ids:?}")
            }
            Self::StaleTransaction(request) => {
                write!(formatter, "stale engine FT transaction finalize: {request}")
            }
            Self::ActiveTransaction(request) => {
                write!(
                    formatter,
                    "another engine FT transaction is active: {request}"
                )
            }
            Self::AlreadyRunning(endpoint) => write!(
                formatter,
                "Engine endpoint {endpoint} is already running with a different launch spec"
            ),
            Self::ImmediateExit(code) => {
                write!(
                    formatter,
                    "Engine process exited immediately with code {code}"
                )
            }
            Self::Spawn(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for NodeManagerError {}
