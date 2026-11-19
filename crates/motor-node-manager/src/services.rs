// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Daemon service protocol and registry
//! (`motor/node_manager/core/services/{protocols,registry}.py`).
//!
//! Python registers services with an import-time decorator and discovers them
//! by importing backend modules. Rust has no import side effects, so registrations
//! are explicit; the activation rules (backend tags, prepare ordering) are the
//! frozen part this module owns.

use motor_config::node_manager::KVCacheStoreConfig;

/// Well-known service name for the native engine.
pub const SERVICE_ENGINE: &str = "engine";
/// Well-known service name for the KV store.
pub const SERVICE_KV_STORE: &str = "kv_store";

/// Minimal interface every daemon-managed service satisfies.
pub trait DaemonService: Send {
    /// Service name (`SERVICE_ENGINE`, `SERVICE_KV_STORE`, ...).
    fn name(&self) -> &str;

    /// Stop the service. Must be idempotent.
    fn stop(&mut self);

    /// Failure detection on the daemon monitor tick.
    ///
    /// Returns `(pid, endpoint_id)` death events for services that own
    /// subprocesses; other services return an empty vector.
    fn health_check(&mut self) -> Vec<(u32, i64)> {
        Vec::new()
    }
}

/// A service that needs pre-flight preparation before the engine starts.
pub trait PreparableService: DaemonService {
    /// Run before the engine pull; `endpoints_count` lets the service divide
    /// per-node resources across DP ranks.
    fn prepare(&mut self, endpoints_count: usize);
}

/// One registered service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRegistration {
    /// Service name.
    pub name: String,
    /// Backend tag; `None` means always active.
    pub backend: Option<String>,
    /// Prepare phase priority; lower runs first. `None` = not preparable.
    pub prepare_priority: Option<i32>,
}

/// Registration order is insertion order, matching Python's dict order.
#[derive(Debug, Clone, Default)]
pub struct ServiceRegistry {
    registrations: Vec<ServiceRegistration>,
    active_backends: Vec<String>,
}

impl ServiceRegistry {
    /// Empty registry with the Python default active set (`["engine"]`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            registrations: Vec::new(),
            active_backends: vec![SERVICE_ENGINE.to_string()],
        }
    }

    /// Register (or replace) one service name.
    pub fn register(
        &mut self,
        name: impl Into<String>,
        backend: Option<impl Into<String>>,
        prepare_priority: Option<i32>,
    ) {
        let name = name.into();
        let registration = ServiceRegistration {
            name: name.clone(),
            backend: backend.map(Into::into),
            prepare_priority,
        };
        if let Some(existing) = self
            .registrations
            .iter_mut()
            .find(|entry| entry.name == name)
        {
            *existing = registration;
            return;
        }
        self.registrations.push(registration);
    }

    /// Parse a comma-separated services string; empty defaults to `engine`.
    #[must_use]
    pub fn parse_backends(raw: &str) -> Vec<String> {
        if raw.trim().is_empty() {
            return vec![SERVICE_ENGINE.to_string()];
        }
        raw.split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(ToString::to_string)
            .collect()
    }

    /// Resolve the active backend tags (`discover` without module imports).
    pub fn discover(&mut self, services: &str) {
        self.active_backends = Self::parse_backends(services);
    }

    /// Active backend tags.
    #[must_use]
    pub fn active_backends(&self) -> &[String] {
        &self.active_backends
    }

    /// Registrations whose backend matches the active tags.
    #[must_use]
    pub fn get_active(&self) -> Vec<&ServiceRegistration> {
        self.registrations
            .iter()
            .filter(|registration| registration.is_active(&self.active_backends))
            .collect()
    }

    /// Active, preparable registrations sorted by priority (ascending).
    #[must_use]
    pub fn get_preparable(&self) -> Vec<&ServiceRegistration> {
        let mut preparable: Vec<&ServiceRegistration> = self
            .get_active()
            .into_iter()
            .filter(|registration| registration.prepare_priority.is_some())
            .collect();
        preparable.sort_by_key(|registration| registration.prepare_priority);
        preparable
    }

    /// Active registrations sorted for instantiation: preparable first (by
    /// priority), then non-preparable in insertion order.
    #[must_use]
    pub fn get_active_sorted(&self) -> Vec<&ServiceRegistration> {
        let mut ordered = self.get_preparable();
        ordered.extend(
            self.get_active()
                .into_iter()
                .filter(|registration| registration.prepare_priority.is_none()),
        );
        ordered
    }
}

impl ServiceRegistration {
    fn is_active(&self, active_backends: &[String]) -> bool {
        match &self.backend {
            None => true,
            Some(backend) => active_backends.iter().any(|tag| tag == backend),
        }
    }
}

/// Services string derived from `kv_cache_store_config` (daemon `__init__`).
#[must_use]
pub fn derive_services(kv_config: &KVCacheStoreConfig) -> String {
    if !kv_config.enable {
        return SERVICE_ENGINE.to_string();
    }
    if kv_config.mode == "separated" {
        return kv_config.backend.clone();
    }
    format!("{SERVICE_ENGINE},{}", kv_config.backend)
}

/// Active backend tags derived from `kv_cache_store_config`.
#[must_use]
pub fn derive_active_services(kv_config: &KVCacheStoreConfig) -> Vec<String> {
    ServiceRegistry::parse_backends(&derive_services(kv_config))
}

/// KV-store backend tags that register `SERVICE_KV_STORE` with prepare priority.
pub const KV_STORE_BACKENDS: [&str; 3] = ["memcache", "mooncake", "yuanrong"];

/// Registry populated the way Python's `discover()` imports backend modules.
///
/// Each backend module owns the same well-known `kv_store` name, so only the
/// active backend is registered (Python's dict registration replaces by name).
#[must_use]
pub fn default_registry(services: &str) -> ServiceRegistry {
    let mut registry = ServiceRegistry::new();
    let active = ServiceRegistry::parse_backends(services);
    for backend in &active {
        if backend == SERVICE_ENGINE {
            registry.register(SERVICE_ENGINE, Some(SERVICE_ENGINE), None);
        }
        if KV_STORE_BACKENDS.contains(&backend.as_str()) {
            registry.register(SERVICE_KV_STORE, Some(backend.as_str()), Some(10));
        }
    }
    registry.discover(services);
    registry
}
