// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Endpoint predicates used by the controller state machine (p8).
//!
//! Ports `Instance` methods from `motor/common/resources/instance.py` that the
//! state machine consumes. Everything here is pure: callers pass the current
//! timestamp, so heartbeat windows are testable without sleeping.

use std::collections::{BTreeMap, BTreeSet};

use motor_types::constants::{CLEAR_INSTANCE_TIMEOUT, DEFAULT_ACTIVE_HEARTBEAT_TIMEOUT};
use motor_types::{EndpointStatus, InsStatus, Instance};

/// Update one pod's heartbeat when its endpoint-id set matches exactly.
///
/// Mirrors `Instance.update_heartbeat`: a missing pod or a status key-set
/// mismatch leaves every endpoint untouched and returns `false`.
pub fn update_heartbeat(
    instance: &mut Instance,
    ip: &str,
    timestamp: f64,
    status: &BTreeMap<i64, EndpointStatus>,
    ignored: &BTreeSet<i64>,
) -> bool {
    let Some(pod_endpoints) = instance.endpoints.get_mut(ip) else {
        return false;
    };
    let expected: BTreeSet<i64> = pod_endpoints
        .values()
        .filter(|endpoint| !ignored.contains(&endpoint.id))
        .map(|endpoint| endpoint.id)
        .collect();
    let provided: BTreeSet<i64> = status.keys().copied().collect();
    if expected != provided {
        return false;
    }
    for endpoint in pod_endpoints.values_mut() {
        if ignored.contains(&endpoint.id) {
            continue;
        }
        endpoint.hb_timestamp = timestamp;
        if let Some(next) = status.get(&endpoint.id) {
            endpoint.status = *next;
        }
    }
    true
}

/// Refresh every endpoint heartbeat timestamp without touching status.
///
/// Used when a heartbeat timeout is disproved by a direct NodeManager probe
/// (`_handle_inactive`): the state stays ACTIVE and the timeout is re-based.
pub fn refresh_heartbeat_timestamps(instance: &mut Instance, timestamp: f64) {
    for pod_endpoints in instance.endpoints.values_mut() {
        for endpoint in pod_endpoints.values_mut() {
            endpoint.hb_timestamp = timestamp;
        }
    }
}

/// Seed every endpoint of a freshly added instance with `INITIAL` status.
pub fn initialize_endpoints(instance: &mut Instance, timestamp: f64) -> bool {
    let mut all_ok = true;
    for pod_endpoints in instance.endpoints.values_mut() {
        let status: BTreeMap<i64, EndpointStatus> = pod_endpoints
            .values()
            .map(|endpoint| (endpoint.id, EndpointStatus::Initial))
            .collect();
        for endpoint in pod_endpoints.values_mut() {
            endpoint.hb_timestamp = timestamp;
            if let Some(next) = status.get(&endpoint.id) {
                endpoint.status = *next;
            }
        }
    }
    if instance.endpoints.is_empty() {
        all_ok = false;
    }
    all_ok
}

/// Endpoint heartbeat window: 10s while ACTIVE, 300s otherwise.
#[must_use]
pub fn heartbeat_timeout(status: InsStatus) -> u64 {
    if status == InsStatus::Active {
        DEFAULT_ACTIVE_HEARTBEAT_TIMEOUT
    } else {
        CLEAR_INSTANCE_TIMEOUT
    }
}

/// `Instance.is_all_endpoints_alive`: false when any checked endpoint timed out.
#[must_use]
pub fn is_all_endpoints_alive(
    instance: &Instance,
    timestamp: f64,
    ignored: &BTreeSet<i64>,
) -> bool {
    let timeout = heartbeat_timeout(instance.status);
    for pod_endpoints in instance.endpoints.values() {
        for endpoint in pod_endpoints.values() {
            if ignored.contains(&endpoint.id) {
                continue;
            }
            if !endpoint.is_alive(timestamp, timeout) {
                return false;
            }
        }
    }
    true
}

/// `Instance.is_all_endpoints_ready`.
///
/// Headless workers (PCP slaves) expose no readiness endpoint, so they only
/// need `NORMAL` or `WAIT2START`; at least one routable endpoint must exist and
/// every routable endpoint must be `NORMAL`.
#[must_use]
pub fn is_all_endpoints_ready(instance: &Instance, ignored: &BTreeSet<i64>) -> bool {
    let mut has_routable = false;
    for pod_endpoints in instance.endpoints.values() {
        for endpoint in pod_endpoints.values() {
            if ignored.contains(&endpoint.id) {
                continue;
            }
            if endpoint.headless {
                if endpoint.status != EndpointStatus::Normal
                    && endpoint.status != EndpointStatus::Wait2start
                {
                    return false;
                }
                continue;
            }
            has_routable = true;
            if endpoint.status != EndpointStatus::Normal {
                return false;
            }
        }
    }
    has_routable
}

/// `Instance.is_all_endpoints_heartbeat_fresh` (default 10s window).
#[must_use]
pub fn is_all_endpoints_heartbeat_fresh(
    instance: &Instance,
    timestamp: f64,
    ignored: &BTreeSet<i64>,
) -> bool {
    let timeout = DEFAULT_ACTIVE_HEARTBEAT_TIMEOUT;
    instance.endpoints.values().all(|pod_endpoints| {
        pod_endpoints
            .values()
            .all(|endpoint| ignored.contains(&endpoint.id) || endpoint.is_alive(timestamp, timeout))
    })
}

/// `Instance.is_have_one_endpoint_abnormal`.
#[must_use]
pub fn is_have_one_endpoint_abnormal(instance: &Instance, ignored: &BTreeSet<i64>) -> bool {
    instance.endpoints.values().any(|pod_endpoints| {
        pod_endpoints.values().any(|endpoint| {
            !ignored.contains(&endpoint.id) && endpoint.status == EndpointStatus::Abnormal
        })
    })
}

/// `Instance.is_all_endpoints_paused`: every checked endpoint is PAUSED and at
/// least one endpoint was checked.
#[must_use]
pub fn is_all_endpoints_paused(instance: &Instance, ignored: &BTreeSet<i64>) -> bool {
    if instance.endpoints.is_empty() {
        return false;
    }
    let mut found = false;
    for pod_endpoints in instance.endpoints.values() {
        for endpoint in pod_endpoints.values() {
            if ignored.contains(&endpoint.id) {
                continue;
            }
            found = true;
            if endpoint.status != EndpointStatus::Paused {
                return false;
            }
        }
    }
    found
}

/// `Instance.is_any_endpoint_paused`.
#[must_use]
pub fn is_any_endpoint_paused(instance: &Instance, ignored: &BTreeSet<i64>) -> bool {
    instance.endpoints.values().any(|pod_endpoints| {
        pod_endpoints.values().any(|endpoint| {
            !ignored.contains(&endpoint.id) && endpoint.status == EndpointStatus::Paused
        })
    })
}
