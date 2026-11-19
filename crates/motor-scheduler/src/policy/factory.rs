// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Policy factory (`scheduler/policy/factory.py`).
//!
//! `SchedulerType -> policy constructor` registry. New policies only register;
//! the scheduler does not change (OCP).

use std::collections::BTreeMap;

use motor_config::coordinator::SchedulerType;
use motor_coordinator_domain::instance_provider::InstanceProvider;

use crate::policy::base::{PolicyError, SchedulingPolicy};
use crate::policy::dynamic_bucket::DynamicBucketPolicy;
use crate::policy::kv_cache_affinity::KvCacheAffinityPolicy;
use crate::policy::load_balance::LoadBalancePolicy;
use crate::policy::round_robin::RoundRobinPolicy;

/// Constructor stored in the registry.
pub type PolicyConstructor = fn(Box<dyn InstanceProvider>) -> Box<dyn SchedulingPolicy>;

fn create_round_robin(provider: Box<dyn InstanceProvider>) -> Box<dyn SchedulingPolicy> {
    Box::new(RoundRobinPolicy::new(provider))
}

fn create_load_balance(provider: Box<dyn InstanceProvider>) -> Box<dyn SchedulingPolicy> {
    Box::new(LoadBalancePolicy::new(provider))
}

fn create_kv_cache_affinity(provider: Box<dyn InstanceProvider>) -> Box<dyn SchedulingPolicy> {
    Box::new(KvCacheAffinityPolicy::new(provider))
}

fn create_dynamic_bucket(provider: Box<dyn InstanceProvider>) -> Box<dyn SchedulingPolicy> {
    Box::new(DynamicBucketPolicy::new(provider))
}

/// Registry of policy constructors keyed by the `SchedulerType` wire value.
#[derive(Debug, Clone)]
pub struct PolicyRegistry {
    constructors: BTreeMap<&'static str, PolicyConstructor>,
}

impl Default for PolicyRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl PolicyRegistry {
    /// Empty registry (tests can then register only what they exercise).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            constructors: BTreeMap::new(),
        }
    }

    /// Registry with the four built-in policies.
    #[must_use]
    pub fn with_builtins() -> Self {
        let mut registry = Self::empty();
        registry.register(SchedulerType::RoundRobin, create_round_robin);
        registry.register(SchedulerType::LoadBalance, create_load_balance);
        registry.register(SchedulerType::KvCacheAffinity, create_kv_cache_affinity);
        registry.register(SchedulerType::DynamicBucket, create_dynamic_bucket);
        registry
    }

    /// Register (or replace) the constructor for `scheduler_type`.
    pub fn register(&mut self, scheduler_type: SchedulerType, constructor: PolicyConstructor) {
        self.constructors
            .insert(scheduler_type.as_str(), constructor);
    }

    /// Whether a constructor is registered.
    #[must_use]
    pub fn contains(&self, scheduler_type: SchedulerType) -> bool {
        self.constructors.contains_key(scheduler_type.as_str())
    }

    /// Create a policy instance.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::Unsupported`] for an unregistered type, matching
    /// the Python `ValueError`.
    pub fn create(
        &self,
        scheduler_type: SchedulerType,
        provider: Box<dyn InstanceProvider>,
    ) -> Result<Box<dyn SchedulingPolicy>, PolicyError> {
        let constructor = self
            .constructors
            .get(scheduler_type.as_str())
            .ok_or_else(|| PolicyError::Unsupported(scheduler_type.as_str().to_string()))?;
        Ok(constructor(provider))
    }
}

/// Facade matching `SchedulingPolicyFactory`.
pub struct PolicyFactory;

impl PolicyFactory {
    /// Create from the built-in registry.
    ///
    /// # Errors
    ///
    /// See [`PolicyRegistry::create`].
    pub fn create(
        scheduler_type: SchedulerType,
        provider: Box<dyn InstanceProvider>,
    ) -> Result<Box<dyn SchedulingPolicy>, PolicyError> {
        PolicyRegistry::with_builtins().create(scheduler_type, provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor_types::{Instance, PDRole};
    use std::collections::BTreeMap;

    struct EmptyProvider;

    impl InstanceProvider for EmptyProvider {
        fn get_available_instances(&self, _role: Option<PDRole>) -> BTreeMap<i64, Instance> {
            BTreeMap::new()
        }

        fn get_required_instances_status(
            &self,
        ) -> motor_coordinator_domain::scheduling::InstanceReadiness {
            motor_coordinator_domain::scheduling::InstanceReadiness::None
        }
    }

    #[test]
    fn every_builtin_scheduler_type_creates_a_policy() {
        for scheduler_type in [
            SchedulerType::RoundRobin,
            SchedulerType::LoadBalance,
            SchedulerType::KvCacheAffinity,
            SchedulerType::DynamicBucket,
        ] {
            let mut policy =
                PolicyFactory::create(scheduler_type, Box::new(EmptyProvider)).expect("registered");
            assert!(policy
                .select_instance_and_endpoint(Some(PDRole::Prefill))
                .is_none());
        }
    }

    #[test]
    fn unregistered_type_is_rejected() {
        let registry = PolicyRegistry::empty();
        let error = registry
            .create(SchedulerType::LoadBalance, Box::new(EmptyProvider))
            .err()
            .expect("unregistered");
        assert_eq!(error, PolicyError::Unsupported("load_balance".to_string()));
        assert_eq!(
            error.to_string(),
            "Unsupported scheduling policy: load_balance"
        );
    }
}
