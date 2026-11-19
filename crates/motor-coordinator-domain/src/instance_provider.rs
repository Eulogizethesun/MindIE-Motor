// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Read-only instance-source abstraction (`domain/instance_provider.py`).

use std::collections::BTreeMap;

use motor_types::{Instance, PDRole};

use crate::instance_manager::InstanceManager;
use crate::scheduling::InstanceReadiness;

/// Instance source protocol. The policy layer depends on this interface, not
/// on the concrete `InstanceManager`, so tests can inject a fake.
pub trait InstanceProvider {
    /// Read-only mapping of available instances for `role` (`None` = all roles).
    fn get_available_instances(&self, role: Option<PDRole>) -> BTreeMap<i64, Instance>;

    /// Readiness inferred from available instance roles.
    fn get_required_instances_status(&self) -> InstanceReadiness;

    /// True if the current topology can serve requests.
    fn has_required_instances(&self) -> bool {
        self.get_required_instances_status().is_run(false)
    }
}

impl InstanceProvider for InstanceManager {
    fn get_available_instances(&self, role: Option<PDRole>) -> BTreeMap<i64, Instance> {
        InstanceManager::get_available_instances(self, role)
    }

    fn get_required_instances_status(&self) -> InstanceReadiness {
        InstanceManager::get_required_instances_status(self)
    }
}
