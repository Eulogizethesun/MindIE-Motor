// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Scheduling policy interface (`scheduler/policy/base.py`).

use motor_types::{Endpoint, Instance, PDRole};

use crate::policy::request::PolicyRequest;

/// One selected `(instance, endpoint)` pair.
pub type Selection = (Instance, Endpoint);

/// Error returned by the policy factory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    /// The `SchedulerType` has no registered factory.
    Unsupported(String),
}

impl std::fmt::Display for PolicyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(name) => {
                write!(formatter, "Unsupported scheduling policy: {name}")
            }
        }
    }
}

impl std::error::Error for PolicyError {}

/// Abstract scheduling policy.
///
/// `select_instance` / `select_endpoint` are the Python `_select_instance` /
/// `_select_endpoint` hooks; `select_from_list` is the capability-filtered entry
/// point the coordinator uses when it already holds a candidate subset.
pub trait SchedulingPolicy {
    /// Select one instance, optionally filtered by role.
    fn select_instance(&mut self, role: Option<PDRole>) -> Option<Instance>;

    /// Select one endpoint of `instance`.
    fn select_endpoint(&mut self, instance: &Instance) -> Option<Endpoint>;

    /// Select an instance and then one of its endpoints.
    fn select_instance_and_endpoint(&mut self, role: Option<PDRole>) -> Option<Selection> {
        let instance = self.select_instance(role)?;
        let endpoint = self.select_endpoint(&instance)?;
        Some((instance, endpoint))
    }

    /// Select from an already filtered instance subset.
    ///
    /// The default mirrors the Python base class: return the first instance for
    /// which an endpoint can be selected.
    fn select_from_list(
        &mut self,
        instances: &[Instance],
        role: Option<PDRole>,
        request: Option<&mut PolicyRequest>,
    ) -> Option<Selection> {
        let _ = (role, request);
        for instance in instances {
            if let Some(endpoint) = self.select_endpoint(instance) {
                return Some((instance.clone(), endpoint));
            }
        }
        None
    }
}
