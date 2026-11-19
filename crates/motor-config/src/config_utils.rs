// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shared config-file helpers (`motor/config/config_utils.py`).
//!
//! These helpers operate on the raw user-config object before the typed model
//! is built: deploy-level TLS injection, instance-count migration, the
//! kv-conductor redirect and deprecated scheduler-key migrations.

use serde_json::{Map, Value};

use crate::resolver::ConfigResolver;
use crate::standby_config::{StandbyConfig, LOCK_SLASH};

/// Unified config filename.
pub const MINDIE_MOTOR_CONFIG_FILENAME: &str = "config_sample.json";
/// Deploy section.
pub const MOTOR_DEPLOY_CONFIG: &str = "motor_deploy_config";
/// Coordinator component section.
pub const MOTOR_COORDINATOR_CONFIG: &str = "motor_coordinator_config";
/// Engine sections.
pub const MOTOR_ENGINE_PREFILL_CONFIG: &str = "motor_engine_prefill_config";
/// Engine sections.
pub const MOTOR_ENGINE_DECODE_CONFIG: &str = "motor_engine_decode_config";
/// Engine sections.
pub const MOTOR_ENGINE_ENCODE_CONFIG: &str = "motor_engine_encode_config";
/// Engine sections.
pub const MOTOR_ENGINE_UNION_CONFIG: &str = "motor_engine_union_config";
/// TLS section.
pub const TLS_CONFIG: &str = "tls_config";
/// Management TLS key.
pub const MGMT_TLS_CONFIG: &str = "mgmt_tls_config";
/// Inference TLS key.
pub const INFER_TLS_CONFIG: &str = "infer_tls_config";
/// ETCD TLS key.
pub const ETCD_TLS_CONFIG: &str = "etcd_tls_config";
/// gRPC TLS key.
pub const GRPC_TLS_CONFIG: &str = "grpc_tls_config";
/// Observability TLS key.
pub const OBSERVABILITY_TLS_CONFIG: &str = "observability_tls_config";
/// Engine config key.
pub const ENGINE_CONFIG: &str = "engine_config";
/// Engine type key.
pub const ENGINE_TYPE: &str = "engine_type";
/// KV events config key.
pub const KV_EVENTS_CONFIG: &str = "kv-events-config";
/// Prefill KV event key.
pub const PREFILL_KV_EVENT_CONFIG: &str = "prefill_kv_event_config";
/// Endpoint key.
pub const ENDPOINT: &str = "endpoint";
/// Replay endpoint key.
pub const REPLAY_ENDPOINT: &str = "replay_endpoint";
/// KV conductor config key.
pub const KV_CONDUCTOR_CONFIG: &str = "kv_conductor_config";
/// HTTP server port key.
pub const HTTP_SERVER_PORT: &str = "http_server_port";
/// Re-register interval key.
pub const RE_REGISTER_INTERVAL_SEC: &str = "re_register_interval_sec";
/// Default re-register interval.
pub const DEFAULT_RE_REGISTER_INTERVAL_SEC: i64 = 30;
/// Model path key.
pub const MODEL_PATH: &str = "model_path";
/// Context budget mode key.
pub const CONTEXT_BUDGET_MODE: &str = "context_budget_mode";
/// Context budget enabled value.
pub const CONTEXT_BUDGET_ON: &str = "on";
/// Render config key.
pub const RENDER_CONFIG: &str = "render_config";
/// Enable key.
pub const ENABLE: &str = "enable";
/// deploy_config key.
pub const DEPLOY_CONFIG: &str = "deploy_config";
/// Instance-count keys.
pub const P_INSTANCES_NUM: &str = "p_instances_num";
/// Instance-count keys.
pub const D_INSTANCES_NUM: &str = "d_instances_num";
/// Instance-count keys.
pub const HYBRID_INSTANCES_NUM: &str = "hybrid_instances_num";
/// Hybrid pod keys.
pub const SINGLE_HYBRID_INSTANCE_POD_NUM: &str = "single_hybrid_instance_pod_num";
/// Hybrid pod keys.
pub const HYBRID_POD_NPU_NUM: &str = "hybrid_pod_npu_num";
/// Default kv-conductor HTTP port.
pub const DEFAULT_KV_CONDUCTOR_HTTP_PORT: i64 = 13333;

/// `ConfigKey` values accepted by the unified config writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigKey {
    MotorController,
    MotorCoordinator,
    MotorEnginePrefill,
    MotorEngineDecode,
    MotorNodemanger,
    MotorKvStore,
}

impl ConfigKey {
    /// Constant value as written in `user_config.json`.
    #[must_use]
    pub const fn value(self) -> &'static str {
        match self {
            Self::MotorController => "motor_controller_config",
            Self::MotorCoordinator => "motor_coordinator_config",
            Self::MotorEnginePrefill => "motor_engine_prefill_config",
            Self::MotorEngineDecode => "motor_engine_decode_config",
            Self::MotorNodemanger => "motor_nodemanger_config",
            Self::MotorKvStore => "kv_cache_store_config",
        }
    }

    /// `ConfigKey.is_valid`.
    #[must_use]
    pub fn is_valid(value: &str) -> bool {
        [
            "motor_controller_config",
            "motor_coordinator_config",
            "motor_engine_prefill_config",
            "motor_engine_decode_config",
            "motor_nodemanger_config",
            "kv_cache_store_config",
        ]
        .contains(&value)
    }

    /// `ConfigKey.get_supported_keys`.
    #[must_use]
    pub fn get_supported_keys() -> String {
        [
            "motor_controller_config",
            "motor_coordinator_config",
            "motor_engine_prefill_config",
            "motor_engine_decode_config",
            "motor_nodemanger_config",
            "kv_cache_store_config",
        ]
        .join(", ")
    }
}

fn as_map(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// `_get_tls_config`: `motor_deploy_config.tls_config` when it is an object.
#[must_use]
pub fn get_tls_config(user_config_data: &Value) -> Option<&Map<String, Value>> {
    user_config_data
        .as_object()?
        .get(MOTOR_DEPLOY_CONFIG)?
        .as_object()?
        .get(TLS_CONFIG)?
        .as_object()
}

/// `_update_tls_config`: copy deploy-level TLS entries into a component section.
pub fn update_tls_config(tls_keys: &[&str], config: &mut Map<String, Value>, raw: &Value) {
    let Some(tls_config) = get_tls_config(raw) else {
        return;
    };
    for tls_key in tls_keys {
        if let Some(value) = tls_config.get(*tls_key) {
            config.insert((*tls_key).to_string(), value.clone());
        }
    }
}

/// `_update_native_engine_tls_config`: inject TLS settings into the engine section.
pub fn update_native_engine_tls_config(data: &mut Map<String, Value>, raw: &Value) {
    let Some(deploy) = raw
        .as_object()
        .and_then(|raw| raw.get(MOTOR_DEPLOY_CONFIG))
        .and_then(as_map)
    else {
        return;
    };
    let Some(tls) = deploy.get(TLS_CONFIG).and_then(as_map) else {
        return;
    };
    let mgmt = tls.get(MGMT_TLS_CONFIG).cloned().unwrap_or(Value::Null);
    data.insert(MGMT_TLS_CONFIG.to_string(), mgmt.clone());
    let infer = tls.get(INFER_TLS_CONFIG).cloned().unwrap_or(Value::Null);
    data.insert(INFER_TLS_CONFIG.to_string(), infer.clone());

    let Some(engine_config) = data.get_mut(ENGINE_CONFIG).and_then(Value::as_object_mut) else {
        return;
    };
    let infer_enabled = infer
        .as_object()
        .and_then(|config| config.get("enable_tls"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if infer_enabled {
        if let Some(infer) = infer.as_object() {
            engine_config.insert(
                "ssl_keyfile".to_string(),
                infer.get("key_file").cloned().unwrap_or(Value::Null),
            );
            engine_config.insert(
                "ssl_certfile".to_string(),
                infer.get("cert_file").cloned().unwrap_or(Value::Null),
            );
            engine_config.insert(
                "ssl_ca_certs".to_string(),
                infer.get("ca_file").cloned().unwrap_or(Value::Null),
            );
        }
    }
    let mgmt_enabled = mgmt
        .as_object()
        .and_then(|config| config.get("enable_tls"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !mgmt_enabled {
        return;
    }
    let infer = infer.as_object();
    let kv_transfer = engine_config
        .entry("kv_transfer_config".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(kv_transfer) = kv_transfer.as_object_mut() else {
        return;
    };
    let extra = kv_transfer
        .entry("kv_connector_extra_config".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(extra) = extra.as_object_mut() else {
        return;
    };
    let tls = extra
        .entry(TLS_CONFIG.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(tls) = tls.as_object_mut() else {
        return;
    };
    tls.insert("ssl_enable".to_string(), Value::Bool(true));
    for (target, source) in [
        ("ssl_keyfile", "key_file"),
        ("ssl_certfile", "cert_file"),
        ("ssl_ca_certs", "ca_file"),
    ] {
        let value = infer
            .and_then(|infer| infer.get(source))
            .cloned()
            .unwrap_or(Value::Null);
        tls.insert(target.to_string(), value);
    }
}

/// `_update_instances_num`: derive `coordinator.deploy_config` from the deploy section.
pub fn update_instances_num(config: &mut Map<String, Value>, raw: &Value) {
    let Some(deploy) = raw
        .as_object()
        .and_then(|raw| raw.get(MOTOR_DEPLOY_CONFIG))
        .and_then(as_map)
    else {
        return;
    };
    if let Some(hybrid) = deploy
        .get(HYBRID_INSTANCES_NUM)
        .filter(|value| !value.is_null())
    {
        let mut updated = Map::new();
        updated.insert(P_INSTANCES_NUM.to_string(), hybrid.clone());
        updated.insert(D_INSTANCES_NUM.to_string(), hybrid.clone());
        updated.insert(HYBRID_INSTANCES_NUM.to_string(), hybrid.clone());
        updated.insert(
            SINGLE_HYBRID_INSTANCE_POD_NUM.to_string(),
            deploy
                .get(SINGLE_HYBRID_INSTANCE_POD_NUM)
                .cloned()
                .unwrap_or(Value::Null),
        );
        updated.insert(
            HYBRID_POD_NPU_NUM.to_string(),
            deploy
                .get(HYBRID_POD_NPU_NUM)
                .cloned()
                .unwrap_or(Value::Null),
        );
        config.insert(DEPLOY_CONFIG.to_string(), Value::Object(updated));
        return;
    }
    let mut updated = Map::new();
    updated.insert(
        P_INSTANCES_NUM.to_string(),
        deploy
            .get(P_INSTANCES_NUM)
            .cloned()
            .unwrap_or(Value::from(1)),
    );
    updated.insert(
        D_INSTANCES_NUM.to_string(),
        deploy
            .get(D_INSTANCES_NUM)
            .cloned()
            .unwrap_or(Value::from(1)),
    );
    config.insert(DEPLOY_CONFIG.to_string(), Value::Object(updated));
}

fn is_context_budget_enabled(raw: &Value) -> bool {
    raw.as_object()
        .and_then(|raw| raw.get("motor_coordinator_config"))
        .and_then(as_map)
        .and_then(|config| config.get(CONTEXT_BUDGET_MODE))
        .and_then(Value::as_str)
        .is_some_and(|mode| mode == CONTEXT_BUDGET_ON)
}

fn is_render_enabled(raw: &Value) -> bool {
    raw.as_object()
        .and_then(|raw| raw.get("motor_coordinator_config"))
        .and_then(as_map)
        .and_then(|config| config.get(RENDER_CONFIG))
        .and_then(as_map)
        .and_then(|render| render.get(ENABLE))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn is_dynamic_bucket_enabled(raw: &Value) -> bool {
    raw.as_object()
        .and_then(|raw| raw.get("motor_coordinator_config"))
        .and_then(as_map)
        .and_then(|config| config.get("scheduler_config"))
        .and_then(as_map)
        .and_then(|scheduler| scheduler.get("decode_scheduler_type"))
        .and_then(Value::as_str)
        .is_some_and(|value| value == "dynamic_bucket")
}

fn resolve_re_register_interval_sec(raw: &Value) -> i64 {
    raw.as_object()
        .and_then(|raw| raw.get("motor_coordinator_config"))
        .and_then(as_map)
        .and_then(|config| config.get(PREFILL_KV_EVENT_CONFIG))
        .and_then(as_map)
        .and_then(|config| config.get(RE_REGISTER_INTERVAL_SEC))
        .and_then(Value::as_i64)
        .unwrap_or(DEFAULT_RE_REGISTER_INTERVAL_SEC)
}

fn resolve_kv_conductor_http_port(raw: &Value) -> i64 {
    raw.as_object()
        .and_then(|raw| raw.get(KV_CONDUCTOR_CONFIG))
        .and_then(as_map)
        .and_then(|config| config.get(HTTP_SERVER_PORT))
        .and_then(Value::as_i64)
        .unwrap_or(DEFAULT_KV_CONDUCTOR_HTTP_PORT)
}

fn select_kv_event_engine_section(raw: &Value) -> Option<&Map<String, Value>> {
    let raw = raw.as_object()?;
    if let Some(prefill) = raw.get(MOTOR_ENGINE_PREFILL_CONFIG).and_then(as_map) {
        return Some(prefill);
    }
    raw.get(MOTOR_ENGINE_UNION_CONFIG).and_then(as_map)
}

/// `_build_prefill_kv_event_from_engine_section` (raw, non-normalized keys).
fn build_prefill_kv_event_from_engine_section(
    engine_section: &Map<String, Value>,
    raw: &Value,
) -> Option<Map<String, Value>> {
    let engine_config = engine_section.get(ENGINE_CONFIG).and_then(as_map)?;
    let kv_events_config = engine_config.get(KV_EVENTS_CONFIG).and_then(as_map);
    let tokenizer_metadata_needed =
        is_context_budget_enabled(raw) || is_render_enabled(raw) || is_dynamic_bucket_enabled(raw);
    if kv_events_config.is_none() && !tokenizer_metadata_needed {
        return None;
    }
    let kv_events_config = kv_events_config.cloned().unwrap_or_default();
    let resolver = ConfigResolver::new(&Value::Object(engine_section.clone()), None);
    let mut event = Map::new();
    event.insert(
        ENDPOINT.to_string(),
        kv_events_config
            .get(ENDPOINT)
            .cloned()
            .unwrap_or_else(|| Value::from("")),
    );
    event.insert(
        REPLAY_ENDPOINT.to_string(),
        kv_events_config
            .get(REPLAY_ENDPOINT)
            .cloned()
            .unwrap_or_else(|| Value::from("")),
    );
    event.insert(
        "block_size".to_string(),
        engine_config
            .get("block-size")
            .cloned()
            .unwrap_or_else(|| Value::from(128)),
    );
    event.insert(
        HTTP_SERVER_PORT.to_string(),
        Value::from(resolve_kv_conductor_http_port(raw)),
    );
    event.insert(
        MODEL_PATH.to_string(),
        Value::from(resolver.get_model_path("")),
    );
    event.insert(
        RE_REGISTER_INTERVAL_SEC.to_string(),
        Value::from(resolve_re_register_interval_sec(raw)),
    );
    Some(event)
}

/// `_update_prefill_kv_event_config`.
pub fn update_prefill_kv_event_config(config: &mut Map<String, Value>, raw: &Value) {
    let Some(engine_section) = select_kv_event_engine_section(raw) else {
        return;
    };
    let Some(prefill_event) = build_prefill_kv_event_from_engine_section(engine_section, raw)
    else {
        return;
    };
    let existing = config
        .get(PREFILL_KV_EVENT_CONFIG)
        .and_then(as_map)
        .cloned()
        .unwrap_or_default();
    let mut merged = existing;
    for (key, value) in prefill_event {
        merged.insert(key, value);
    }
    config.insert(PREFILL_KV_EVENT_CONFIG.to_string(), Value::Object(merged));
}

/// `_redirect_prefill_kv_event_config`: top-level kv-conductor merge + legacy migration.
pub fn redirect_prefill_kv_event_config(config: &mut Map<String, Value>, raw: &Value) {
    let old_config = match config.remove(PREFILL_KV_EVENT_CONFIG) {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    };
    let reg = config
        .entry("scheduler_config".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !reg.is_object() {
        *reg = Value::Object(Map::new());
    }
    let Some(scheduler) = reg.as_object_mut() else {
        return;
    };
    let reg = scheduler
        .entry(KV_CONDUCTOR_CONFIG.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !reg.is_object() {
        *reg = Value::Object(Map::new());
    }
    let Some(reg) = reg.as_object_mut() else {
        return;
    };

    if let Some(top_level) = raw
        .as_object()
        .and_then(|raw| raw.get(KV_CONDUCTOR_CONFIG))
        .and_then(as_map)
    {
        for (key, value) in top_level {
            let empty = value.is_null() || value.as_str() == Some("");
            if !empty && !reg.get(key).is_some_and(is_truthy) {
                reg.insert(key.clone(), value.clone());
            }
        }
    }

    if let Some(old_config) = old_config {
        for key in [
            "conductor_service",
            "http_server_port",
            "engine_type",
            "model_path",
            "block_size",
            "endpoint",
            "replay_endpoint",
            "re_register_interval_sec",
        ] {
            if let Some(value) = old_config.get(key) {
                if !reg.get(key).is_some_and(is_truthy) {
                    reg.insert(key.to_string(), value.clone());
                }
            }
        }
    }

    if let Some(engine_section) = select_kv_event_engine_section(raw) {
        if let Some(derived) = build_prefill_kv_event_from_engine_section(engine_section, raw) {
            for key in [
                "http_server_port",
                "model_path",
                "endpoint",
                "replay_endpoint",
                "block_size",
            ] {
                if let Some(value) = derived.get(key) {
                    if !reg.get(key).is_some_and(is_truthy) {
                        reg.insert(key.to_string(), value.clone());
                    }
                }
            }
        }
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `_merge_kv_store_metrics_config`: seed Prometheus KV-store metrics from the store section.
pub fn merge_kv_store_metrics_config(config: &mut Map<String, Value>, raw: &Value) {
    let kv = raw
        .as_object()
        .and_then(|raw| raw.get("kv_cache_store_config"))
        .and_then(as_map);
    let Some(kv) = kv.filter(|kv| !kv.is_empty()) else {
        return;
    };
    let metrics = config
        .entry("prometheus_metrics_config".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !metrics.is_object() {
        *metrics = Value::Object(Map::new());
    }
    let Some(metrics) = metrics.as_object_mut() else {
        return;
    };
    metrics
        .entry("kv_store_backend".to_string())
        .or_insert_with(|| {
            kv.get("backend")
                .cloned()
                .unwrap_or_else(|| Value::from(""))
        });
    let service_fallback = kv
        .get("service")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(crate::env::kvs_master_service);
    metrics
        .entry("kv_store_service".to_string())
        .or_insert_with(|| Value::from(service_fallback));
    let port_fallback = kv
        .get("metrics_port")
        .and_then(Value::as_i64)
        .filter(|value| *value != 0)
        .or_else(|| {
            std::env::var("KV_STORE_METRICS_PORT")
                .ok()
                .and_then(|value| value.parse::<i64>().ok())
        })
        .unwrap_or(0);
    metrics
        .entry("kv_store_metrics_port".to_string())
        .or_insert_with(|| Value::from(port_fallback));
    metrics
        .entry("kv_store_metrics_endpoint".to_string())
        .or_insert_with(|| Value::from(std::env::var("KV_STORE_METRICS_URL").unwrap_or_default()));
    if !metrics
        .get("enable_kv_store_metrics")
        .is_some_and(is_truthy)
    {
        metrics.insert("enable_kv_store_metrics".to_string(), Value::Bool(true));
    }
}

/// `refresh_master_lock_key`: prefix the lock key with the component name.
pub fn refresh_master_lock_key(standby: &mut StandbyConfig, component: &str) {
    if standby.master_lock_key == "/master_lock" {
        standby.master_lock_key = format!("{LOCK_SLASH}{component}{}", standby.master_lock_key);
    }
}

/// `apply_standby_persistence_rule`: master/standby implies ETCD persistence.
pub fn apply_standby_persistence(
    standby: &StandbyConfig,
    etcd: &mut crate::etcd_config::EtcdConfig,
) {
    if standby.enable_master_standby && !etcd.enable_etcd_persistence {
        etcd.enable_etcd_persistence = true;
    }
}

/// `raise_if_config_errors`: return the collected errors as a `ConfigError`.
#[must_use]
pub fn raise_if_config_errors(errors: Vec<String>) -> Option<crate::error::ConfigError> {
    if errors.is_empty() {
        None
    } else {
        Some(crate::error::ConfigError::validation(errors))
    }
}

/// `format_config_summary_header`.
#[must_use]
pub fn format_config_summary_header(title: &str) -> String {
    let separator = "=".repeat(80);
    format!("{separator}\n{title}\n{separator}\n")
}
