// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Authoritative Coordinator instance-status response (`domain/instance_status.py`).

use serde::Serialize;

use motor_types::InsStatus;

use crate::circuit_breaker::{BreakerState, CircuitBreakerManager, CircuitBreakerState};
use crate::instance_manager::InstanceManager;

/// Circuit-breaker view embedded in an instance summary.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CircuitBreakerView {
    pub state: String,
    pub trip_count: u64,
    pub failure_count: u64,
    pub current_timeout: f64,
}

impl Default for CircuitBreakerView {
    fn default() -> Self {
        Self {
            state: BreakerState::Closed.as_str().to_string(),
            trip_count: 0,
            failure_count: 0,
            current_timeout: 0.0,
        }
    }
}

impl From<&CircuitBreakerState> for CircuitBreakerView {
    fn from(state: &CircuitBreakerState) -> Self {
        Self {
            state: state.state.as_str().to_string(),
            trip_count: state.trip_count,
            failure_count: state.failure_count,
            current_timeout: state.current_timeout,
        }
    }
}

/// One endpoint in an instance summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndpointSummary {
    pub id: i64,
    pub ip: String,
    pub business_port: String,
    pub headless: bool,
}

/// One tracked instance in the status response.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstanceSummary {
    pub id: i64,
    pub role: String,
    pub job_name: String,
    pub model_name: String,
    pub status: String,
    pub pool: String,
    pub healthy: bool,
    pub circuit_breaker: CircuitBreakerView,
    pub endpoints: Vec<EndpointSummary>,
}

/// Response body of the instance-status endpoint.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstanceStatusResponse {
    pub count: usize,
    pub instances: Vec<InstanceSummary>,
}

/// Return all tracked instances with pool and circuit-breaker health.
#[must_use]
pub fn build_instance_status_response(
    instance_manager: &InstanceManager,
    circuit_breaker_manager: Option<&CircuitBreakerManager>,
) -> InstanceStatusResponse {
    let tracked = instance_manager.snapshot_instances();
    let mut summaries: Vec<InstanceSummary> = tracked
        .iter()
        .map(|instance| {
            let pool = instance_manager
                .get_tracked_instance_pool(instance.id)
                .unwrap_or("unknown");
            let circuit_breaker = circuit_breaker_manager
                .and_then(|manager| manager.get(instance.id))
                .map_or_else(CircuitBreakerView::default, CircuitBreakerView::from);
            let status = instance.status.as_str();
            let healthy = pool == "available"
                && status == InsStatus::Active.as_str()
                && circuit_breaker.state == BreakerState::Closed.as_str();
            let endpoints = instance
                .endpoints
                .values()
                .flat_map(|pod_endpoints| pod_endpoints.values())
                .map(|endpoint| EndpointSummary {
                    id: endpoint.id,
                    ip: endpoint.ip.clone(),
                    business_port: endpoint.business_port.clone(),
                    headless: endpoint.headless,
                })
                .collect();
            InstanceSummary {
                id: instance.id,
                role: instance.role.clone(),
                job_name: instance.job_name.clone(),
                model_name: instance.model_name.clone(),
                status: status.to_string(),
                pool: pool.to_string(),
                healthy,
                circuit_breaker,
                endpoints,
            }
        })
        .collect();
    summaries
        .sort_by(|left, right| (left.role.as_str(), left.id).cmp(&(right.role.as_str(), right.id)));
    InstanceStatusResponse {
        count: summaries.len(),
        instances: summaries,
    }
}
