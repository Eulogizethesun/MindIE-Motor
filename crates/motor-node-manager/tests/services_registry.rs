// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 `--test services_registry`: backend activation and prepare ordering.

use motor_config::node_manager::KVCacheStoreConfig;
use motor_node_manager::services::{
    derive_active_services, derive_services, ServiceRegistry, SERVICE_ENGINE, SERVICE_KV_STORE,
};

#[test]
fn services_string_is_derived_from_kv_cache_config() {
    let mut config = KVCacheStoreConfig {
        enable: false,
        ..KVCacheStoreConfig::default()
    };
    assert_eq!(derive_services(&config), "engine");
    assert_eq!(derive_active_services(&config), vec!["engine"]);

    config.enable = true;
    config.mode = "combined".to_string();
    config.backend = "memcache".to_string();
    assert_eq!(derive_services(&config), "engine,memcache");
    assert_eq!(derive_active_services(&config), vec!["engine", "memcache"]);

    config.mode = "separated".to_string();
    assert_eq!(derive_services(&config), "memcache");
    assert_eq!(derive_active_services(&config), vec!["memcache"]);
}

#[test]
fn parse_backends_defaults_to_engine() {
    assert_eq!(ServiceRegistry::parse_backends(""), vec!["engine"]);
    assert_eq!(ServiceRegistry::parse_backends("  "), vec!["engine"]);
    assert_eq!(
        ServiceRegistry::parse_backends(" engine , memcache "),
        vec!["engine", "memcache"]
    );
    assert_eq!(
        ServiceRegistry::parse_backends("engine,,yuanrong"),
        vec!["engine", "yuanrong"]
    );
}

#[test]
fn only_matching_backends_are_active() {
    let mut registry = ServiceRegistry::new();
    registry.register(SERVICE_ENGINE, Some("engine"), None);
    registry.register(SERVICE_KV_STORE, Some("memcache"), Some(10));
    registry.register("always", None::<String>, None);
    registry.discover("engine");
    let names: Vec<&str> = registry
        .get_active()
        .iter()
        .map(|registration| registration.name.as_str())
        .collect();
    assert!(names.contains(&"engine"));
    assert!(names.contains(&"always"));
    assert!(!names.contains(&SERVICE_KV_STORE));

    registry.discover("memcache");
    let names: Vec<&str> = registry
        .get_active()
        .iter()
        .map(|registration| registration.name.as_str())
        .collect();
    assert!(names.contains(&SERVICE_KV_STORE));
    assert!(!names.contains(&"engine"));
}

#[test]
fn preparable_services_sort_first_by_priority() {
    let mut registry = ServiceRegistry::new();
    registry.register(SERVICE_ENGINE, Some("engine"), None);
    registry.register("kv-prepare", Some("engine"), Some(20));
    registry.register("device-prepare", Some("engine"), Some(10));
    registry.discover("engine");
    let ordered: Vec<&str> = registry
        .get_active_sorted()
        .iter()
        .map(|registration| registration.name.as_str())
        .collect();
    assert_eq!(ordered, vec!["device-prepare", "kv-prepare", "engine"]);
    let preparable: Vec<&str> = registry
        .get_preparable()
        .iter()
        .map(|registration| registration.name.as_str())
        .collect();
    assert_eq!(preparable, vec!["device-prepare", "kv-prepare"]);
}

#[test]
fn non_preparable_services_keep_insertion_order() {
    let mut registry = ServiceRegistry::new();
    registry.register("first", Some("engine"), None);
    registry.register("second", Some("engine"), None);
    registry.register("third", Some("engine"), None);
    registry.discover("engine");
    let ordered: Vec<&str> = registry
        .get_active_sorted()
        .iter()
        .map(|registration| registration.name.as_str())
        .collect();
    assert_eq!(ordered, vec!["first", "second", "third"]);
}

#[test]
fn registering_the_same_name_replaces_the_entry() {
    let mut registry = ServiceRegistry::new();
    registry.register("engine", Some("engine"), None);
    registry.register("engine", Some("engine"), Some(5));
    assert_eq!(registry.get_active().len(), 1);
    assert_eq!(registry.get_active()[0].prepare_priority, Some(5));
}

#[test]
fn active_backends_reflect_discover() {
    let mut registry = ServiceRegistry::new();
    registry.discover("engine,memcache");
    assert_eq!(registry.active_backends(), ["engine", "memcache"]);
}

#[test]
fn default_registry_registers_engine_and_the_active_kv_backend() {
    use motor_node_manager::services::default_registry;

    let registry = default_registry("engine,memcache");
    let ordered: Vec<&str> = registry
        .get_active_sorted()
        .iter()
        .map(|registration| registration.name.as_str())
        .collect();
    // Python prepare_priority=10 puts the KV store before the engine.
    assert_eq!(ordered, vec![SERVICE_KV_STORE, SERVICE_ENGINE]);
    let preparable = registry.get_preparable();
    assert_eq!(preparable.len(), 1);
    assert_eq!(preparable[0].backend.as_deref(), Some("memcache"));
    assert_eq!(preparable[0].prepare_priority, Some(10));

    let separated = default_registry("yuanrong");
    assert_eq!(separated.active_backends(), ["yuanrong"]);
    let active = separated.get_active();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].name, SERVICE_KV_STORE);
    assert_eq!(active[0].backend.as_deref(), Some("yuanrong"));

    let engine_only = default_registry("");
    assert_eq!(engine_only.active_backends(), ["engine"]);
    let active = engine_only.get_active();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].name, SERVICE_ENGINE);
}
