// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `CoordinatorConfig` (`motor/config/coordinator.py`).
//!
//! Includes the deprecated-key migrations (flat `kv_affinity_*`,
//! `scheduler_type`, `recompute_enabled`, `token_sampling_config`), the
//! kv-conductor redirect, AIGW metadata derivation and the full validation
//! order. Deprecated keys never abort a load: they are migrated or ignored.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config_utils::{
    apply_standby_persistence, merge_kv_store_metrics_config, raise_if_config_errors,
    redirect_prefill_kv_event_config, update_instances_num, update_prefill_kv_event_config,
    update_tls_config, ETCD_TLS_CONFIG, INFER_TLS_CONFIG, MGMT_TLS_CONFIG,
    MOTOR_ENGINE_DECODE_CONFIG, MOTOR_ENGINE_PREFILL_CONFIG, MOTOR_ENGINE_UNION_CONFIG,
};
use crate::error::{ConfigError, ConfigResult};
use crate::etcd_config::EtcdConfig;
use crate::logging_config::LoggingConfig;
use crate::port_allocator_config::PortAllocatorConfig;
use crate::resolver::ConfigResolver;
use crate::standby_config::StandbyConfig;
use crate::tls_config::TlsConfig;

/// Role SHM constants live in [`crate::role_shm`]; re-exported for callers that
/// historically imported them from the coordinator module.
pub use crate::role_shm::{
    ROLE_HEARTBEAT_INTERVAL_SEC, ROLE_HEARTBEAT_STALE_SEC, ROLE_SHM_ISOLATED, ROLE_SHM_MASTER,
    ROLE_SHM_NAME, ROLE_SHM_SIZE, ROLE_SHM_STANDBY,
};

/// Scheduler policy type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchedulerType {
    LoadBalance,
    RoundRobin,
    KvCacheAffinity,
    DynamicBucket,
}

impl SchedulerType {
    /// Python `SchedulerType.from_string` (case-insensitive).
    #[must_use]
    pub fn from_string(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "LOAD_BALANCE" => Some(Self::LoadBalance),
            "ROUND_ROBIN" => Some(Self::RoundRobin),
            "KV_CACHE_AFFINITY" => Some(Self::KvCacheAffinity),
            "DYNAMIC_BUCKET" => Some(Self::DynamicBucket),
            _ => None,
        }
    }

    /// Enum value string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LoadBalance => "load_balance",
            Self::RoundRobin => "round_robin",
            Self::KvCacheAffinity => "kv_cache_affinity",
            Self::DynamicBucket => "dynamic_bucket",
        }
    }
}

/// kv-cache-affinity sub-strategy names.
pub const KV_AFFINITY_MODE_UNIFIED: &str = "unified";
/// kv-cache-affinity sub-strategy names.
pub const KV_AFFINITY_MODE_LOAD_GATED: &str = "load_gated";
/// Accepted affinity modes.
pub const KV_AFFINITY_MODES: [&str; 2] = [KV_AFFINITY_MODE_UNIFIED, KV_AFFINITY_MODE_LOAD_GATED];
/// Context budget modes.
pub const CONTEXT_BUDGET_OFF: &str = "off";
/// Context budget modes.
pub const CONTEXT_BUDGET_ON: &str = "on";
/// Accepted context budget modes.
pub const CONTEXT_BUDGET_MODES: [&str; 2] = [CONTEXT_BUDGET_OFF, CONTEXT_BUDGET_ON];

const LEGACY_KV_AFFINITY_FLAT_KEYS: [(&str, &str); 8] = [
    ("kv_affinity_mode", "mode"),
    ("kv_affinity_load_weight", "load_weight"),
    ("kv_affinity_overlap_credit", "overlap_credit"),
    ("kv_affinity_prefill_load_scale", "prefill_load_scale"),
    ("kv_affinity_load_gate_topn", "load_gate_topn"),
    ("kv_affinity_w_npu", "w_npu"),
    ("kv_affinity_w_cpu", "w_cpu"),
    ("kv_affinity_w_disk", "w_disk"),
];

/// kv-conductor registration configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KvConductorConfig {
    pub conductor_service: String,
    pub http_server_port: i64,
    pub query_encoding: String,
    pub store_backend: String,
    pub block_size: i64,
    pub engine_type: String,
    pub model_path: String,
    pub pool_endpoint: String,
    pub npu_endpoint: String,
    pub xpu_endpoint: String,
    pub cpu_endpoint: String,
    pub disk_endpoint: String,
    pub endpoint: String,
    pub replay_endpoint: String,
    pub re_register_interval_sec: i64,
}

impl Default for KvConductorConfig {
    fn default() -> Self {
        Self {
            conductor_service: crate::env::conductor_service(),
            http_server_port: 13333,
            query_encoding: "msgpack".to_string(),
            store_backend: String::new(),
            block_size: 128,
            engine_type: "vLLM".to_string(),
            model_path: String::new(),
            pool_endpoint: String::new(),
            npu_endpoint: String::new(),
            xpu_endpoint: String::new(),
            cpu_endpoint: String::new(),
            disk_endpoint: String::new(),
            endpoint: String::new(),
            replay_endpoint: String::new(),
            re_register_interval_sec: 0,
        }
    }
}

/// kv-cache-affinity tunables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KvAffinityConfig {
    pub mode: String,
    pub load_weight: f64,
    pub overlap_credit: f64,
    pub prefill_load_scale: f64,
    pub load_gate_topn: i64,
    pub w_npu: f64,
    pub w_cpu: f64,
    pub w_disk: f64,
    pub hit_rate_threshold: f64,
}

impl Default for KvAffinityConfig {
    fn default() -> Self {
        Self {
            mode: KV_AFFINITY_MODE_UNIFIED.to_string(),
            load_weight: 1.0,
            overlap_credit: 1.0,
            prefill_load_scale: 1.0,
            load_gate_topn: 0,
            w_npu: 1.0,
            w_cpu: 1.0,
            w_disk: 0.0,
            hit_rate_threshold: 0.0,
        }
    }
}

/// Scheduler tuning.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SchedulerConfig {
    pub prefill_scheduler_type: SchedulerType,
    pub decode_scheduler_type: SchedulerType,
    pub enable_pd_separation_fallback_to_hybrid: bool,
    pub endpoint_instance_score_weight: f64,
    pub dynamic_bucket_short_median: i64,
    pub dynamic_bucket_long_median: i64,
    pub dynamic_bucket_border: i64,
    pub dynamic_bucket_length_scale: f64,
    pub dynamic_bucket_load_scale: f64,
    pub dynamic_bucket_short_bucket_count: i64,
    pub dynamic_bucket_long_bucket_count: i64,
    pub dp_stats_window: i64,
    pub priority_load_threshold: i64,
    pub priority_admission_level: i64,
    pub affinity_load_gate_ratio: f64,
    pub kv_affinity: KvAffinityConfig,
    pub kv_conductor_config: KvConductorConfig,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            prefill_scheduler_type: SchedulerType::LoadBalance,
            decode_scheduler_type: SchedulerType::LoadBalance,
            enable_pd_separation_fallback_to_hybrid: true,
            endpoint_instance_score_weight: 0.05,
            dynamic_bucket_short_median: 16 * 1024,
            dynamic_bucket_long_median: 96 * 1024,
            dynamic_bucket_border: 32 * 1024,
            dynamic_bucket_length_scale: 1.0,
            dynamic_bucket_load_scale: 4.0,
            dynamic_bucket_short_bucket_count: 0,
            dynamic_bucket_long_bucket_count: 0,
            dp_stats_window: 60,
            priority_load_threshold: 0,
            priority_admission_level: 3,
            affinity_load_gate_ratio: 0.0,
            kv_affinity: KvAffinityConfig::default(),
            kv_conductor_config: KvConductorConfig::default(),
        }
    }
}

/// HPA capacity planning tunables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapacityPlanningConfig {
    pub target_utilization: f64,
    pub kv_target_utilization: f64,
    pub ema_alpha: f64,
    pub capacity_decay: f64,
    pub prefill_tps_capacity_prior: f64,
    pub decode_tps_capacity_prior: f64,
    pub capacity_window_cycles: i64,
    pub pd_ratio_smooth_alpha: f64,
    pub pd_ratio_min: f64,
    pub pd_ratio_max: f64,
}

impl Default for CapacityPlanningConfig {
    fn default() -> Self {
        Self {
            target_utilization: 0.8,
            kv_target_utilization: 0.9,
            ema_alpha: 0.85,
            capacity_decay: 0.005,
            prefill_tps_capacity_prior: 0.0,
            decode_tps_capacity_prior: 0.0,
            capacity_window_cycles: 200,
            pd_ratio_smooth_alpha: 0.3,
            pd_ratio_min: 0.05,
            pd_ratio_max: 20.0,
        }
    }
}

/// Prometheus metrics configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrometheusMetricsConfig {
    pub reuse_time: i64,
    pub enable_kv_store_metrics: bool,
    pub kv_store_metrics_endpoint: String,
    pub kv_store_backend: String,
    pub kv_store_service: String,
    pub kv_store_metrics_port: i64,
    pub capacity_planning: CapacityPlanningConfig,
}

impl Default for PrometheusMetricsConfig {
    fn default() -> Self {
        Self {
            reuse_time: 3,
            enable_kv_store_metrics: false,
            kv_store_metrics_endpoint: String::new(),
            kv_store_backend: String::new(),
            kv_store_service: String::new(),
            kv_store_metrics_port: 0,
            capacity_planning: CapacityPlanningConfig::default(),
        }
    }
}

/// Streaming reschedule switch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RescheduleConfig {
    pub enable: bool,
}

/// Exception handling configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExceptionConfig {
    pub reschedule_config: RescheduleConfig,
    pub max_retry: i64,
    pub transport_max_retry: Option<i64>,
    pub retry_delay: f64,
    pub first_token_timeout: i64,
    pub decode_first_token_timeout: i64,
    pub infer_timeout: i64,
    pub connect_timeout: f64,
    pub upstream_error_body_max_bytes: i64,
}

impl Default for ExceptionConfig {
    fn default() -> Self {
        Self {
            reschedule_config: RescheduleConfig::default(),
            max_retry: 5,
            transport_max_retry: None,
            retry_delay: 0.2,
            first_token_timeout: 600,
            decode_first_token_timeout: 480,
            infer_timeout: 3600,
            connect_timeout: 5.0,
            upstream_error_body_max_bytes: 64 * 1024,
        }
    }
}

/// Precision detection configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrecisionDetectionConfig {
    pub interval_seconds: f64,
    pub logprobs_count: i64,
    pub precision_check_enabled: bool,
    pub precision_issue_threshold: i64,
    pub precision_clear_threshold: i64,
    pub probe_max_attempts: i64,
    pub probe_timeout_seconds: f64,
}

impl Default for PrecisionDetectionConfig {
    fn default() -> Self {
        Self {
            interval_seconds: 30.0,
            logprobs_count: 1,
            precision_check_enabled: false,
            precision_issue_threshold: 10,
            precision_clear_threshold: 10,
            probe_max_attempts: 3,
            probe_timeout_seconds: 600.0,
        }
    }
}

/// Circuit breaker configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CircuitConfig {
    pub enable: bool,
    pub failure_threshold: i64,
    pub base_timeout_s: f64,
    pub max_timeout_s: f64,
}

impl Default for CircuitConfig {
    fn default() -> Self {
        Self {
            enable: true,
            failure_threshold: 3,
            base_timeout_s: 30.0,
            max_timeout_s: 300.0,
        }
    }
}

/// Request timeout configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeoutConfig {
    pub request_timeout: i64,
    pub connection_timeout: i64,
    pub read_timeout: i64,
    pub write_timeout: i64,
    pub keep_alive_timeout: i64,
    pub engine_client_keepalive_expiry: f64,
}

impl Default for TimeoutConfig {
    fn default() -> Self {
        Self {
            request_timeout: 30,
            connection_timeout: 10,
            read_timeout: 15,
            write_timeout: 15,
            keep_alive_timeout: 60,
            engine_client_keepalive_expiry: 3.0,
        }
    }
}

/// Default API-key skip paths.
#[must_use]
pub fn default_skip_paths() -> BTreeSet<String> {
    [
        "/",
        "/startup",
        "/readiness",
        "/liveness",
        "/metrics",
        "/instances/refresh",
        "/agent-status",
        "/docs",
        "/redoc",
        "/openapi.json",
        "/favicon.ico",
        "/v1/metaserver",
    ]
    .iter()
    .map(|path| (*path).to_string())
    .collect()
}

/// Default rate-limit skip paths.
#[must_use]
pub fn default_rate_limit_skip_paths() -> Vec<String> {
    [
        "/liveness",
        "/readiness",
        "/metrics",
        "/agent-status",
        "/docs",
        "/redoc",
        "/openapi.json",
        "/favicon.ico",
        "/startup",
        "/v1/metaserver",
    ]
    .iter()
    .map(|path| (*path).to_string())
    .collect()
}

/// Inference-plane API-key configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiKeyConfig {
    pub enable_api_key: bool,
    pub valid_keys: BTreeSet<String>,
    pub header_name: String,
    pub key_prefix: String,
    pub skip_paths: BTreeSet<String>,
    pub encryption_algorithm: String,
}

impl Default for ApiKeyConfig {
    fn default() -> Self {
        Self {
            enable_api_key: false,
            valid_keys: BTreeSet::new(),
            header_name: "Authorization".to_string(),
            key_prefix: "Bearer ".to_string(),
            skip_paths: default_skip_paths(),
            encryption_algorithm: "PBKDF2_SHA256".to_string(),
        }
    }
}

/// Management API-key configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MgmtApiKeyConfig {
    pub enable_api_key: bool,
    pub api_key_file: String,
}

/// Inference worker processes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InferenceWorkersConfig {
    pub num_workers: i64,
    pub worker_metaserver_base_port: i64,
}

impl Default for InferenceWorkersConfig {
    fn default() -> Self {
        Self {
            num_workers: 4,
            worker_metaserver_base_port: 12000,
        }
    }
}

/// Out-of-band agent-status channel configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentStatusConfig {
    pub enabled: bool,
    pub session_ttl_s: i64,
    pub max_sessions: i64,
    pub central_lifecycle: bool,
    pub require_infer_auth: bool,
}

impl Default for AgentStatusConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            session_ttl_s: 3600,
            max_sessions: 65536,
            central_lifecycle: false,
            require_infer_auth: false,
        }
    }
}

/// Agent-hint KV-cache lifecycle configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KvcLifecycleConfig {
    pub enabled: bool,
    pub manage_timeout_s: f64,
    pub queue_size: i64,
    pub idle_offload_s: f64,
    pub idle_evict_s: f64,
    pub offload_kv_usage_high_water: f64,
    pub prefetch_enabled: bool,
    pub metrics_shm_name: String,
}

impl Default for KvcLifecycleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            manage_timeout_s: 5.0,
            queue_size: 1024,
            idle_offload_s: 0.0,
            idle_evict_s: 0.0,
            offload_kv_usage_high_water: 0.0,
            prefetch_enabled: true,
            metrics_shm_name: "motor_kvc_metrics".to_string(),
        }
    }
}

/// Strict-priority trust bootstrap.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StrictPriorityConfig {
    pub enabled: bool,
    pub tokens: Vec<String>,
}

/// Rate limiting configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RateLimitConfig {
    pub enable_rate_limit: bool,
    pub provider: String,
    pub max_requests: i64,
    pub window_size: i64,
    pub scope: String,
    pub skip_paths: Vec<String>,
    pub error_message: String,
    pub error_status_code: i64,
    pub max_request_body_size: f64,
    pub priority_reserve_ratio: f64,
    pub olc_config_path: String,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            enable_rate_limit: false,
            provider: "simple".to_string(),
            max_requests: 1000,
            window_size: 60,
            scope: "global".to_string(),
            skip_paths: default_rate_limit_skip_paths(),
            error_message: "too many requests, please try again later".to_string(),
            error_status_code: 429,
            max_request_body_size: 0.0,
            priority_reserve_ratio: 0.0,
            olc_config_path: String::new(),
        }
    }
}

/// Coordinator API endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiConfig {
    pub coordinator_api_host: String,
    pub coordinator_api_dns: String,
    pub coordinator_api_infer_dns: String,
    pub coordinator_api_obs_dns: String,
    pub coordinator_api_infer_port: i64,
    pub coordinator_api_mgmt_port: i64,
    pub coordinator_obs_port: i64,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            coordinator_api_host: crate::env::pod_ip().unwrap_or_else(|| "127.0.0.1".to_string()),
            coordinator_api_dns: crate::env::coordinator_service(),
            coordinator_api_infer_dns: crate::env::coordinator_infer_service(),
            coordinator_api_obs_dns: crate::env::coordinator_obs_service(),
            coordinator_api_infer_port: 1025,
            coordinator_api_mgmt_port: 1026,
            coordinator_obs_port: 1027,
        }
    }
}

/// Coordinator deploy instance counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoordinatorDeployConfig {
    pub p_instances_num: i64,
    pub d_instances_num: i64,
    pub hybrid_instances_num: Option<i64>,
    pub single_hybrid_instance_pod_num: Option<i64>,
    pub hybrid_pod_npu_num: Option<i64>,
}

impl Default for CoordinatorDeployConfig {
    fn default() -> Self {
        Self {
            p_instances_num: 1,
            d_instances_num: 1,
            hybrid_instances_num: None,
            single_hybrid_instance_pod_num: None,
            hybrid_pod_npu_num: None,
        }
    }
}

/// Tracer sampling configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TracerConfig {
    pub endpoint: String,
    pub root_sampling_rate: f64,
    pub remote_parent_sampled: f64,
    pub remote_parent_not_sampled: f64,
    pub local_parent_sampled: f64,
    pub local_parent_not_sampled: f64,
}

impl Default for TracerConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            root_sampling_rate: 1.0,
            remote_parent_sampled: 1.0,
            remote_parent_not_sampled: 1.0,
            local_parent_sampled: 1.0,
            local_parent_not_sampled: 1.0,
        }
    }
}

/// Legacy prefill KV-event configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrefillKvEventConfig {
    pub conductor_service: String,
    pub http_server_port: i64,
    pub block_size: i64,
    pub endpoint: String,
    pub replay_endpoint: String,
    pub engine_type: String,
    pub model_path: String,
    pub re_register_interval_sec: i64,
}

impl Default for PrefillKvEventConfig {
    fn default() -> Self {
        Self {
            conductor_service: crate::env::conductor_service(),
            http_server_port: 13333,
            block_size: 128,
            endpoint: String::new(),
            replay_endpoint: String::new(),
            engine_type: "vLLM".to_string(),
            model_path: String::new(),
            re_register_interval_sec: 0,
        }
    }
}

/// Render sidecar endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderEndpointConfig {
    pub host: String,
    pub port: i64,
}

impl Default for RenderEndpointConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8100,
        }
    }
}

/// Render (token-only decode) configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderConfig {
    pub enable: bool,
    pub enable_token_only_decode: bool,
    pub endpoint: RenderEndpointConfig,
    pub timeout_ms: i64,
    pub image_name: String,
    pub launch_args: Map<String, Value>,
}

impl Default for RenderConfig {
    fn default() -> Self {
        let mut launch_args = Map::new();
        launch_args.insert("renderer_num_workers".to_string(), Value::from(4));
        Self {
            enable: false,
            enable_token_only_decode: false,
            endpoint: RenderEndpointConfig::default(),
            timeout_ms: 5000,
            image_name: String::new(),
            launch_args,
        }
    }
}

/// Image-obfuscation geometry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageObfuscationConfig {
    pub enable: bool,
    pub model_path: String,
    pub patch_size: i64,
    pub merge_size: i64,
    pub longest_edge: i64,
    pub shortest_edge: i64,
    pub temporal_patch_size: i64,
}

/// Image-obfuscation geometry field names in validation order.
pub const IMAGE_OBFUSCATION_GEOMETRY_FIELDS: [&str; 5] = [
    "patch_size",
    "merge_size",
    "temporal_patch_size",
    "longest_edge",
    "shortest_edge",
];

/// Token/data-obfuscation configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenObfuscationConfig {
    pub enable: bool,
    pub model_path: String,
    pub vocab_size: i64,
    pub token_white_list: Vec<i64>,
    pub seed_content: String,
    pub image_config: ImageObfuscationConfig,
}

/// Root Coordinator configuration.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CoordinatorConfig {
    pub context_budget_mode: String,
    pub logging_config: LoggingConfig,
    pub prometheus_metrics_config: PrometheusMetricsConfig,
    pub exception_config: ExceptionConfig,
    pub scheduler_config: SchedulerConfig,
    pub inference_workers_config: InferenceWorkersConfig,
    pub infer_tls_config: TlsConfig,
    pub mgmt_tls_config: TlsConfig,
    pub etcd_tls_config: TlsConfig,
    pub timeout_config: TimeoutConfig,
    pub api_key_config: ApiKeyConfig,
    pub mgmt_api_key_config: MgmtApiKeyConfig,
    pub rate_limit_config: RateLimitConfig,
    pub agent_status_config: AgentStatusConfig,
    pub kvc_lifecycle_config: KvcLifecycleConfig,
    pub strict_priority_config: StrictPriorityConfig,
    pub standby_config: StandbyConfig,
    pub etcd_config: EtcdConfig,
    pub aigw_model: Option<Map<String, Value>>,
    pub api_config: ApiConfig,
    pub deploy_config: CoordinatorDeployConfig,
    pub tracer_config: TracerConfig,
    pub render_config: RenderConfig,
    pub token_obfuscation_config: TokenObfuscationConfig,
    pub prefill_kv_event_config: PrefillKvEventConfig,
    pub precision_detection_config: PrecisionDetectionConfig,
    pub circuit_config: CircuitConfig,
    pub port_allocator_config: PortAllocatorConfig,
    #[serde(rename = "_errors")]
    pub errors: Vec<String>,
    #[serde(rename = "worker_index")]
    pub worker_index: Option<i64>,
    #[serde(rename = "worker_metaserver_port")]
    pub worker_metaserver_port: Option<i64>,
    #[serde(skip)]
    pub config_path: Option<String>,
    #[serde(skip)]
    pub last_modified: Option<f64>,
    #[serde(skip)]
    pub engine_model_paths: Vec<String>,
}

impl Default for CoordinatorConfig {
    fn default() -> Self {
        Self {
            context_budget_mode: CONTEXT_BUDGET_OFF.to_string(),
            logging_config: LoggingConfig::default(),
            prometheus_metrics_config: PrometheusMetricsConfig::default(),
            exception_config: ExceptionConfig::default(),
            scheduler_config: SchedulerConfig::default(),
            inference_workers_config: InferenceWorkersConfig::default(),
            infer_tls_config: TlsConfig::default(),
            mgmt_tls_config: TlsConfig::default(),
            etcd_tls_config: TlsConfig::default(),
            timeout_config: TimeoutConfig::default(),
            api_key_config: ApiKeyConfig::default(),
            mgmt_api_key_config: MgmtApiKeyConfig::default(),
            rate_limit_config: RateLimitConfig::default(),
            agent_status_config: AgentStatusConfig::default(),
            kvc_lifecycle_config: KvcLifecycleConfig::default(),
            strict_priority_config: StrictPriorityConfig::default(),
            standby_config: StandbyConfig::default(),
            etcd_config: EtcdConfig::default(),
            aigw_model: None,
            api_config: ApiConfig::default(),
            deploy_config: CoordinatorDeployConfig::default(),
            tracer_config: TracerConfig::default(),
            render_config: RenderConfig::default(),
            token_obfuscation_config: TokenObfuscationConfig::default(),
            prefill_kv_event_config: PrefillKvEventConfig::default(),
            precision_detection_config: PrecisionDetectionConfig::default(),
            circuit_config: CircuitConfig::default(),
            port_allocator_config: PortAllocatorConfig::default(),
            errors: Vec::new(),
            worker_index: None,
            worker_metaserver_port: None,
            config_path: None,
            last_modified: None,
            engine_model_paths: Vec::new(),
        }
    }
}

fn parse_section<T: for<'de> Deserialize<'de>>(value: &Value) -> ConfigResult<T> {
    serde_json::from_value(value.clone()).map_err(|error| ConfigError::parse(error.to_string()))
}

fn migrate_scheduler_section(section: &mut Map<String, Value>) {
    if let Some(legacy) = section.remove("scheduler_type") {
        section
            .entry("prefill_scheduler_type".to_string())
            .or_insert_with(|| legacy.clone());
        section
            .entry("decode_scheduler_type".to_string())
            .or_insert(legacy);
    }
    let mut legacy = Map::new();
    for (old_key, new_key) in LEGACY_KV_AFFINITY_FLAT_KEYS {
        if let Some(value) = section.remove(old_key) {
            legacy.insert(new_key.to_string(), value);
        }
    }
    if legacy.is_empty() {
        return;
    }
    match section.get_mut("kv_affinity") {
        Some(Value::Object(nested)) => {
            for (key, value) in legacy {
                nested.entry(key).or_insert(value);
            }
        }
        Some(other) => {
            *other = Value::Object(legacy);
        }
        None => {
            section.insert("kv_affinity".to_string(), Value::Object(legacy));
        }
    }
}

fn apply_scheduler(section: &Value) -> ConfigResult<SchedulerConfig> {
    let mut section = section
        .as_object()
        .cloned()
        .ok_or_else(|| ConfigError::parse("scheduler_config must be an object"))?;
    migrate_scheduler_section(&mut section);
    let mut config = SchedulerConfig::default();
    for (key, target) in [
        ("prefill_scheduler_type", 0_usize),
        ("decode_scheduler_type", 1_usize),
    ] {
        if let Some(Value::String(value)) = section.get(key) {
            if let Some(parsed) = SchedulerType::from_string(value) {
                if target == 0 {
                    config.prefill_scheduler_type = parsed;
                } else {
                    config.decode_scheduler_type = parsed;
                }
            }
        }
    }
    section.remove("prefill_scheduler_type");
    section.remove("decode_scheduler_type");
    let mut value = Value::Object(section);
    let object = value.as_object_mut().expect("object just constructed");
    object.insert(
        "prefill_scheduler_type".to_string(),
        Value::String(config.prefill_scheduler_type.as_str().to_string()),
    );
    object.insert(
        "decode_scheduler_type".to_string(),
        Value::String(config.decode_scheduler_type.as_str().to_string()),
    );
    #[derive(Deserialize)]
    struct Helper {
        #[serde(default = "default_true")]
        enable_pd_separation_fallback_to_hybrid: bool,
        #[serde(default = "default_endpoint_weight")]
        endpoint_instance_score_weight: f64,
        #[serde(default = "default_short_median")]
        dynamic_bucket_short_median: i64,
        #[serde(default = "default_long_median")]
        dynamic_bucket_long_median: i64,
        #[serde(default = "default_border")]
        dynamic_bucket_border: i64,
        #[serde(default = "default_one_f64")]
        dynamic_bucket_length_scale: f64,
        #[serde(default = "default_load_scale")]
        dynamic_bucket_load_scale: f64,
        #[serde(default)]
        dynamic_bucket_short_bucket_count: i64,
        #[serde(default)]
        dynamic_bucket_long_bucket_count: i64,
        #[serde(default = "default_dp_stats_window")]
        dp_stats_window: i64,
        #[serde(default)]
        priority_load_threshold: i64,
        #[serde(default = "default_priority_level")]
        priority_admission_level: i64,
        #[serde(default)]
        affinity_load_gate_ratio: f64,
        #[serde(default = "KvAffinityConfig::default")]
        kv_affinity: KvAffinityConfig,
        #[serde(default = "KvConductorConfig::default")]
        kv_conductor_config: KvConductorConfig,
    }
    fn default_endpoint_weight() -> f64 {
        0.05
    }
    fn default_true() -> bool {
        true
    }
    fn default_short_median() -> i64 {
        16 * 1024
    }
    fn default_long_median() -> i64 {
        96 * 1024
    }
    fn default_border() -> i64 {
        32 * 1024
    }
    fn default_one_f64() -> f64 {
        1.0
    }
    fn default_load_scale() -> f64 {
        4.0
    }
    fn default_dp_stats_window() -> i64 {
        60
    }
    fn default_priority_level() -> i64 {
        3
    }
    let helper: Helper =
        serde_json::from_value(value).map_err(|error| ConfigError::parse(error.to_string()))?;
    config.enable_pd_separation_fallback_to_hybrid = helper.enable_pd_separation_fallback_to_hybrid;
    config.endpoint_instance_score_weight = helper.endpoint_instance_score_weight;
    config.dynamic_bucket_short_median = helper.dynamic_bucket_short_median;
    config.dynamic_bucket_long_median = helper.dynamic_bucket_long_median;
    config.dynamic_bucket_border = helper.dynamic_bucket_border;
    config.dynamic_bucket_length_scale = helper.dynamic_bucket_length_scale;
    config.dynamic_bucket_load_scale = helper.dynamic_bucket_load_scale;
    config.dynamic_bucket_short_bucket_count = helper.dynamic_bucket_short_bucket_count;
    config.dynamic_bucket_long_bucket_count = helper.dynamic_bucket_long_bucket_count;
    config.dp_stats_window = helper.dp_stats_window;
    config.priority_load_threshold = helper.priority_load_threshold;
    config.priority_admission_level = helper.priority_admission_level;
    config.affinity_load_gate_ratio = helper.affinity_load_gate_ratio;
    config.kv_affinity = helper.kv_affinity;
    config.kv_conductor_config = helper.kv_conductor_config;
    Ok(config)
}

fn apply_exception(section: &Value) -> ConfigResult<ExceptionConfig> {
    let mut section = section.as_object().cloned().unwrap_or_default();
    let mut config: ExceptionConfig = parse_section(&Value::Object(section.clone()))?;
    if let Some(value) = section.remove("recompute_enabled") {
        if !section.contains_key("reschedule_config") {
            if let Some(enabled) = value.as_bool() {
                config.reschedule_config.enable = enabled;
            }
        }
    }
    section.remove("recompute_max_retry");
    Ok(config)
}

fn apply_kvc_lifecycle(section: &Value) -> ConfigResult<KvcLifecycleConfig> {
    let mut section = section.as_object().cloned().unwrap_or_default();
    section.remove("pin_ttl_s");
    parse_section(&Value::Object(section))
}

fn engine_model_paths(raw: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    let Some(raw) = raw.as_object() else {
        return paths;
    };
    for section_name in [
        MOTOR_ENGINE_PREFILL_CONFIG,
        MOTOR_ENGINE_DECODE_CONFIG,
        "motor_engine_encode_config",
        MOTOR_ENGINE_UNION_CONFIG,
    ] {
        let Some(Value::Object(section)) = raw.get(section_name) else {
            continue;
        };
        let resolver = ConfigResolver::new(&Value::Object(section.clone()), None);
        let model = resolver.get_model_path("");
        if !model.trim().is_empty() && !paths.contains(&model) {
            paths.push(model);
        }
    }
    paths
}

fn require_engine_config(section: &Value, source: &str) -> Result<Map<String, Value>, String> {
    let Some(section) = section.as_object() else {
        return Err(format!("engine section {source} is not an object"));
    };
    let Some(engine) = section.get("engine_config") else {
        let mut keys: Vec<&String> = section.keys().collect();
        keys.sort();
        return Err(format!(
            "'engine_config' not found in {source} config. Available keys: {keys:?}"
        ));
    };
    Ok(crate::resolver::normalize_keys(engine)
        .as_object()
        .cloned()
        .unwrap_or_default())
}

fn apply_aigw_common(aigw: &mut Map<String, Value>, model_id: &str) {
    aigw.entry("id".to_string())
        .or_insert_with(|| Value::from(model_id));
    aigw.entry("object".to_string())
        .or_insert_with(|| Value::from("model"));
    aigw.entry("owned_by".to_string())
        .or_insert_with(|| Value::from("motor"));
    aigw.entry("slo_ttft".to_string())
        .or_insert_with(|| Value::from(1000));
    aigw.entry("slo_tpot".to_string())
        .or_insert_with(|| Value::from(50));
}

fn build_aigw_model_metadata(config: &mut Map<String, Value>, raw: &Value) {
    let Some(raw) = raw.as_object() else {
        return;
    };
    let prefill = raw
        .get(MOTOR_ENGINE_PREFILL_CONFIG)
        .filter(|value| !value.is_null());
    let decode = raw
        .get(MOTOR_ENGINE_DECODE_CONFIG)
        .filter(|value| !value.is_null());
    let union = raw
        .get(MOTOR_ENGINE_UNION_CONFIG)
        .filter(|value| value.as_object().is_some_and(|map| !map.is_empty()));
    if let (Some(prefill), Some(decode)) = (prefill, decode) {
        let Ok(prefill_engine) = require_engine_config(prefill, "prefill") else {
            return;
        };
        let Ok(decode_engine) = require_engine_config(decode, "decode") else {
            return;
        };
        let aigw = config
            .entry("aigw".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(aigw) = aigw.as_object_mut() else {
            return;
        };
        let resolver = ConfigResolver::new(prefill, None);
        apply_aigw_common(aigw, &resolver.get_model_name(""));
        // Python fills the common fields first and only then requires
        // `max_model_len`; a missing key leaves the partially applied block in
        // place, so mirror that ordering rather than failing early.
        if let Some(p_max) = prefill_engine.get("max_model_len") {
            aigw.entry("p_max_seqlen".to_string())
                .or_insert_with(|| p_max.clone());
        }
        if let Some(d_max) = decode_engine.get("max_model_len") {
            aigw.entry("d_max_seqlen".to_string())
                .or_insert_with(|| d_max.clone());
        }
        return;
    }
    if let Some(union) = union {
        let Ok(union_engine) = require_engine_config(union, "union") else {
            return;
        };
        let aigw = config
            .entry("aigw".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(aigw) = aigw.as_object_mut() else {
            return;
        };
        let resolver = ConfigResolver::new(union, None);
        apply_aigw_common(aigw, &resolver.get_model_name(""));
        if let Some(max_model_len) = union_engine.get("max_model_len") {
            aigw.entry("p_max_seqlen".to_string())
                .or_insert_with(|| max_model_len.clone());
            aigw.entry("d_max_seqlen".to_string())
                .or_insert_with(|| max_model_len.clone());
        }
    }
}

impl CoordinatorConfig {
    /// Python `CoordinatorConfig()` construction: defaults plus the
    /// `init_motor_config` side effects (master-lock prefix, ETCD persistence).
    #[must_use]
    pub fn new_default() -> Self {
        let mut config = Self::default();
        crate::config_utils::refresh_master_lock_key(&mut config.standby_config, "coordinator");
        apply_standby_persistence(&config.standby_config, &mut config.etcd_config);
        config
    }

    /// Python `CoordinatorConfig.from_json` on an already-parsed config object.
    ///
    /// # Errors
    /// Returns the collected validation messages, or a parse error.
    pub fn from_json_value(raw: &Value) -> ConfigResult<Self> {
        let raw_map = raw.as_object().cloned().unwrap_or_default();
        let user_config_data = raw_map
            .get("motor_coordinator_config")
            .map(|_| Value::Object(raw_map.clone()));
        let mut cfg = match raw_map.get("motor_coordinator_config") {
            Some(Value::Object(map)) => map.clone(),
            _ => raw_map.clone(),
        };
        update_tls_config(
            &[MGMT_TLS_CONFIG, INFER_TLS_CONFIG, ETCD_TLS_CONFIG],
            &mut cfg,
            raw,
        );
        if let Some(user_config) = user_config_data.as_ref() {
            update_instances_num(&mut cfg, user_config);
            redirect_prefill_kv_event_config(&mut cfg, user_config);
            update_prefill_kv_event_config(&mut cfg, user_config);
            merge_kv_store_metrics_config(&mut cfg, user_config);
        }
        cfg.insert(
            "engine_model_paths".to_string(),
            Value::Array(
                engine_model_paths(raw)
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
        );
        if let Some(user_config) = user_config_data.as_ref() {
            build_aigw_model_metadata(&mut cfg, user_config);
        }

        let mut config = Self::default();
        config.logging_config =
            merge_section_default(&cfg, "logging_config", config.logging_config.clone())?;
        config.prometheus_metrics_config = merge_section_default(
            &cfg,
            "prometheus_metrics_config",
            config.prometheus_metrics_config.clone(),
        )?;
        if let Some(section) = cfg.get("exception_config") {
            config.exception_config = apply_exception(section)?;
        }
        if let Some(section) = cfg.get("scheduler_config") {
            config.scheduler_config = apply_scheduler(section)?;
        }
        config.inference_workers_config = merge_section_default(
            &cfg,
            "inference_workers_config",
            config.inference_workers_config.clone(),
        )?;
        config.timeout_config =
            merge_section_default(&cfg, "timeout_config", config.timeout_config.clone())?;
        config.api_key_config =
            merge_section_default(&cfg, "api_key_config", config.api_key_config.clone())?;
        config.mgmt_api_key_config = merge_section_default(
            &cfg,
            "mgmt_api_key_config",
            config.mgmt_api_key_config.clone(),
        )?;
        config.rate_limit_config =
            merge_section_default(&cfg, "rate_limit_config", config.rate_limit_config.clone())?;
        config.agent_status_config = merge_section_default(
            &cfg,
            "agent_status_config",
            config.agent_status_config.clone(),
        )?;
        if let Some(section) = cfg.get("kvc_lifecycle_config") {
            config.kvc_lifecycle_config = apply_kvc_lifecycle(section)?;
        }
        config.strict_priority_config = merge_section_default(
            &cfg,
            "strict_priority_config",
            config.strict_priority_config.clone(),
        )?;
        config.standby_config =
            merge_section_default(&cfg, "standby_config", config.standby_config.clone())?;
        config.etcd_config =
            merge_section_default(&cfg, "etcd_config", config.etcd_config.clone())?;
        config.infer_tls_config =
            merge_section_default(&cfg, "infer_tls_config", config.infer_tls_config.clone())?;
        config.mgmt_tls_config =
            merge_section_default(&cfg, "mgmt_tls_config", config.mgmt_tls_config.clone())?;
        config.etcd_tls_config =
            merge_section_default(&cfg, "etcd_tls_config", config.etcd_tls_config.clone())?;
        config.api_config = merge_section_default(&cfg, "api_config", config.api_config.clone())?;
        config.deploy_config =
            merge_section_default(&cfg, "deploy_config", config.deploy_config.clone())?;
        config.tracer_config =
            merge_section_default(&cfg, "tracer_config", config.tracer_config.clone())?;
        config.render_config =
            merge_section_default(&cfg, "render_config", config.render_config.clone())?;
        config.token_obfuscation_config = merge_section_default(
            &cfg,
            "token_obfuscation_config",
            config.token_obfuscation_config.clone(),
        )?;
        config.prefill_kv_event_config = merge_section_default(
            &cfg,
            "prefill_kv_event_config",
            config.prefill_kv_event_config.clone(),
        )?;
        config.precision_detection_config = merge_section_default(
            &cfg,
            "precision_detection_config",
            config.precision_detection_config.clone(),
        )?;
        config.circuit_config =
            merge_section_default(&cfg, "circuit_config", config.circuit_config.clone())?;
        config.port_allocator_config = merge_section_default(
            &cfg,
            "port_allocator_config",
            config.port_allocator_config.clone(),
        )?;

        if let Some(value) = cfg.get("context_budget_mode").and_then(Value::as_str) {
            config.context_budget_mode = value.to_string();
        }
        if !cfg.contains_key("precision_detection_config") {
            if let Some(section) = cfg.get("token_sampling_config") {
                config.precision_detection_config = parse_section(section)?;
            }
        }
        if let Some(Value::Object(aigw)) = cfg.get("aigw") {
            config.aigw_model = Some(aigw.clone());
        }
        let user_lock_key = cfg
            .get("standby_config")
            .and_then(Value::as_object)
            .is_some_and(|standby| standby.contains_key("master_lock_key"));
        if !user_lock_key {
            crate::config_utils::refresh_master_lock_key(&mut config.standby_config, "coordinator");
        }
        config.engine_model_paths = cfg
            .get("engine_model_paths")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        apply_standby_persistence(&config.standby_config, &mut config.etcd_config);
        config.validate()?;
        Ok(config)
    }

    /// Python `validate_config`.
    ///
    /// # Errors
    /// Returns every collected validation message.
    pub fn validate(&mut self) -> ConfigResult<()> {
        if self.agent_status_config.require_infer_auth {
            self.api_key_config.skip_paths.remove("/agent-status");
            self.rate_limit_config
                .skip_paths
                .retain(|path| path != "/agent-status");
        }
        let mut errors = Vec::new();
        let valid_levels = ["DEBUG", "INFO", "WARNING", "ERROR"];
        if !valid_levels.contains(&self.logging_config.log_level.to_ascii_uppercase().as_str()) {
            errors.push("log_level must be one of: DEBUG, INFO, WARNING, ERROR".to_string());
        }
        validate_positive(
            &mut errors,
            self.logging_config.log_max_line_length as f64,
            "log_max_line_length",
            false,
            true,
        );

        for (name, value) in [
            ("request_timeout", self.timeout_config.request_timeout),
            ("connection_timeout", self.timeout_config.connection_timeout),
            ("read_timeout", self.timeout_config.read_timeout),
            ("write_timeout", self.timeout_config.write_timeout),
            ("keep_alive_timeout", self.timeout_config.keep_alive_timeout),
        ] {
            validate_positive(&mut errors, value as f64, name, false, true);
        }
        validate_positive(
            &mut errors,
            self.timeout_config.engine_client_keepalive_expiry,
            "engine_client_keepalive_expiry",
            false,
            false,
        );

        let allowed: Vec<&str> = [
            SchedulerType::LoadBalance,
            SchedulerType::RoundRobin,
            SchedulerType::KvCacheAffinity,
            SchedulerType::DynamicBucket,
        ]
        .iter()
        .map(|kind| kind.as_str())
        .collect();
        if self.scheduler_config.prefill_scheduler_type == SchedulerType::DynamicBucket {
            errors.push(
                "prefill_scheduler_type does not support dynamic_bucket; configure dynamic_bucket only for decode_scheduler_type"
                    .to_string(),
            );
        }
        self.validate_dynamic_bucket(&mut errors, &allowed);
        validate_positive(
            &mut errors,
            self.exception_config.max_retry as f64,
            "max_retry",
            true,
            true,
        );
        if let Some(retry) = self.exception_config.transport_max_retry {
            validate_positive(&mut errors, retry as f64, "transport_max_retry", true, true);
        }
        for (name, value) in [
            ("retry_delay", self.exception_config.retry_delay),
            (
                "first_token_timeout",
                self.exception_config.first_token_timeout as f64,
            ),
            (
                "decode_first_token_timeout",
                self.exception_config.decode_first_token_timeout as f64,
            ),
            ("infer_timeout", self.exception_config.infer_timeout as f64),
        ] {
            validate_positive(&mut errors, value, name, false, false);
        }
        validate_positive(
            &mut errors,
            self.exception_config.connect_timeout,
            "connect_timeout",
            true,
            false,
        );
        validate_positive(
            &mut errors,
            self.exception_config.upstream_error_body_max_bytes as f64,
            "upstream_error_body_max_bytes",
            true,
            true,
        );

        for (name, value) in [
            ("root_sampling_rate", self.tracer_config.root_sampling_rate),
            (
                "remote_parent_sampled",
                self.tracer_config.remote_parent_sampled,
            ),
            (
                "remote_parent_not_sampled",
                self.tracer_config.remote_parent_not_sampled,
            ),
            (
                "local_parent_sampled",
                self.tracer_config.local_parent_sampled,
            ),
            (
                "local_parent_not_sampled",
                self.tracer_config.local_parent_not_sampled,
            ),
        ] {
            validate_positive(&mut errors, value, name, false, false);
        }

        validate_port(
            &mut errors,
            self.api_config.coordinator_api_infer_port,
            "coordinator_api_infer_port",
        );
        validate_port(
            &mut errors,
            self.api_config.coordinator_api_mgmt_port,
            "coordinator_api_mgmt_port",
        );
        validate_positive(
            &mut errors,
            self.inference_workers_config.num_workers as f64,
            "num_workers",
            false,
            true,
        );
        self.validate_worker_metaserver_ports(&mut errors);

        validate_ip_or_hostname(
            &mut errors,
            &self.render_config.endpoint.host,
            "render_config.endpoint.host",
        );
        validate_port(
            &mut errors,
            self.render_config.endpoint.port,
            "render_config.endpoint.port",
        );
        validate_positive(
            &mut errors,
            self.render_config.timeout_ms as f64,
            "render_config.timeout_ms",
            false,
            true,
        );
        if self.render_config.image_name.trim().is_empty()
            && !self.render_config.image_name.is_empty()
        {
            errors.push("render_config.image_name cannot contain only whitespace".to_string());
        }

        let obfuscation = &self.token_obfuscation_config;
        if obfuscation.enable && !self.render_config.enable {
            errors.push("token_obfuscation_config requires render_config.enable=true".to_string());
        }
        if obfuscation.enable && !self.render_config.enable_token_only_decode {
            errors.push(
                "token_obfuscation_config requires render_config.enable_token_only_decode=true"
                    .to_string(),
            );
        }
        if obfuscation.vocab_size < 0 {
            errors.push("token_obfuscation_config.vocab_size must not be negative".to_string());
        } else if obfuscation.enable && obfuscation.vocab_size == 0 {
            let reason = self.obfuscation_model_path_issue(&obfuscation.model_path);
            if !reason.is_empty() {
                errors.push(format!(
                    "token_obfuscation_config.vocab_size must be explicitly configured or resolvable from the served model directory: {reason}"
                ));
            }
        }
        if obfuscation.token_white_list.iter().any(|token| *token < 0) {
            errors.push(
                "token_obfuscation_config.token_white_list must contain non-negative integer token ids".to_string(),
            );
        } else if obfuscation.enable && obfuscation.token_white_list.is_empty() {
            errors.push(
                "token_obfuscation_config.token_white_list must be explicitly configured when obfuscation is enabled"
                    .to_string(),
            );
        } else if obfuscation.vocab_size > 0
            && obfuscation
                .token_white_list
                .iter()
                .any(|token| *token >= obfuscation.vocab_size)
        {
            errors.push(
                "token_obfuscation_config.token_white_list must contain integer token ids within vocab_size".to_string(),
            );
        }
        if obfuscation.enable && obfuscation.seed_content.is_empty() {
            errors.push(
                "token_obfuscation_config.seed_content must be explicitly configured when obfuscation is enabled"
                    .to_string(),
            );
        }
        if obfuscation.enable {
            let image = &obfuscation.image_config;
            if image.enable && !self.render_config.enable {
                errors.push(
                    "token_obfuscation_config.image_config requires render_config.enable=true"
                        .to_string(),
                );
            }
            if image.enable && !self.render_config.enable_token_only_decode {
                errors.push(
                    "token_obfuscation_config.image_config requires render_config.enable_token_only_decode=true"
                        .to_string(),
                );
            }
            let mut unset = Vec::new();
            for (field, value) in [
                ("patch_size", image.patch_size),
                ("merge_size", image.merge_size),
                ("temporal_patch_size", image.temporal_patch_size),
                ("longest_edge", image.longest_edge),
                ("shortest_edge", image.shortest_edge),
            ] {
                if value < 0 {
                    errors.push(format!(
                        "token_obfuscation_config.image_config.{field} must not be negative"
                    ));
                } else if value == 0 {
                    unset.push(field);
                }
            }
            if image.enable && !unset.is_empty() {
                let reason = self.obfuscation_model_path_issue(&image.model_path);
                if !reason.is_empty() {
                    errors.push(format!(
                        "token_obfuscation_config.image_config requires explicit geometry ({}) or a readable served model directory: {reason}",
                        unset.join(", ")
                    ));
                }
            }
            if image.enable
                && image.longest_edge > 0
                && image.shortest_edge > 0
                && image.longest_edge < image.shortest_edge
            {
                errors.push(
                    "token_obfuscation_config.image_config.longest_edge must be greater than or equal to shortest_edge"
                        .to_string(),
                );
            }
        }

        validate_positive(
            &mut errors,
            self.scheduler_config.endpoint_instance_score_weight,
            "endpoint_instance_score_weight",
            true,
            false,
        );
        let affinity = &self.scheduler_config.kv_affinity;
        for (name, value) in [
            ("kv_affinity.load_weight", affinity.load_weight),
            ("kv_affinity.overlap_credit", affinity.overlap_credit),
            (
                "kv_affinity.prefill_load_scale",
                affinity.prefill_load_scale,
            ),
            ("kv_affinity.load_gate_topn", affinity.load_gate_topn as f64),
            ("kv_affinity.w_npu", affinity.w_npu),
            ("kv_affinity.w_cpu", affinity.w_cpu),
            ("kv_affinity.w_disk", affinity.w_disk),
            (
                "kv_affinity.hit_rate_threshold",
                affinity.hit_rate_threshold,
            ),
        ] {
            validate_positive(&mut errors, value, name, true, false);
        }
        if affinity.hit_rate_threshold > 1.0 {
            errors.push(format!(
                "kv_affinity.hit_rate_threshold must be in [0, 1], got {}",
                affinity.hit_rate_threshold
            ));
        }
        validate_positive(
            &mut errors,
            self.scheduler_config.dp_stats_window as f64,
            "scheduler_config.dp_stats_window",
            true,
            true,
        );
        if !KV_AFFINITY_MODES.contains(&affinity.mode.as_str()) {
            errors.push(format!(
                "kv_affinity.mode must be one of {KV_AFFINITY_MODES:?}, got '{}'",
                affinity.mode
            ));
        }
        if !CONTEXT_BUDGET_MODES.contains(&self.context_budget_mode.as_str()) {
            errors.push(format!(
                "context_budget_mode must be one of {CONTEXT_BUDGET_MODES:?}, got '{}'",
                self.context_budget_mode
            ));
        }
        if self.context_budget_mode == CONTEXT_BUDGET_ON {
            let model_path = if self
                .scheduler_config
                .kv_conductor_config
                .model_path
                .is_empty()
            {
                self.prefill_kv_event_config.model_path.clone()
            } else {
                self.scheduler_config.kv_conductor_config.model_path.clone()
            };
            if model_path.is_empty() {
                errors.push(
                    "kv_conductor_config.model_path is required when context_budget_mode='on'"
                        .to_string(),
                );
            }
            let aigw = self.aigw_model.clone().unwrap_or_default();
            let has_limit = ["p_max_seqlen", "d_max_seqlen"].iter().any(|key| {
                aigw.get(*key)
                    .and_then(Value::as_i64)
                    .is_some_and(|value| value > 0)
            });
            if !has_limit {
                errors.push(
                    "aigw.p_max_seqlen or aigw.d_max_seqlen is required when context_budget_mode='on'".to_string(),
                );
            }
        }
        let query_encoding = &self.scheduler_config.kv_conductor_config.query_encoding;
        if !["msgpack", "json"].contains(&query_encoding.as_str()) {
            errors.push(format!(
                "kv_conductor_config.query_encoding must be one of [\"msgpack\", \"json\"], got '{query_encoding}'"
            ));
        }
        validate_ip_or_hostname(
            &mut errors,
            &self.api_config.coordinator_api_host,
            "coordinator_api_host",
        );
        validate_positive(
            &mut errors,
            self.rate_limit_config.max_requests as f64,
            "max_requests",
            false,
            true,
        );
        validate_positive(
            &mut errors,
            self.rate_limit_config.window_size as f64,
            "window_size",
            false,
            true,
        );
        if self.rate_limit_config.max_request_body_size < 0.0 {
            errors.push("max_request_body_size cannot be negative".to_string());
        }
        if !(0.0..=0.9).contains(&self.rate_limit_config.priority_reserve_ratio) {
            errors.push(
                "rate_limit_config.priority_reserve_ratio must be in range [0, 0.9]".to_string(),
            );
        }
        if self.scheduler_config.priority_load_threshold < 0 {
            errors.push("scheduler_config.priority_load_threshold cannot be negative".to_string());
        }
        if self.scheduler_config.priority_admission_level < 0 {
            errors.push("scheduler_config.priority_admission_level cannot be negative".to_string());
        }
        if self.scheduler_config.affinity_load_gate_ratio < 0.0 {
            errors.push("scheduler_config.affinity_load_gate_ratio cannot be negative".to_string());
        }
        if self.agent_status_config.session_ttl_s <= 0 {
            errors.push("agent_status_config.session_ttl_s must be positive".to_string());
        }
        if self.agent_status_config.max_sessions <= 0 {
            errors.push("agent_status_config.max_sessions must be positive".to_string());
        }
        if self.kvc_lifecycle_config.manage_timeout_s <= 0.0 {
            errors.push("kvc_lifecycle_config.manage_timeout_s must be positive".to_string());
        }
        if self.kvc_lifecycle_config.queue_size <= 0 {
            errors.push("kvc_lifecycle_config.queue_size must be positive".to_string());
        }
        if self.kvc_lifecycle_config.idle_offload_s < 0.0 {
            errors.push("kvc_lifecycle_config.idle_offload_s cannot be negative".to_string());
        }
        if self.kvc_lifecycle_config.idle_evict_s < 0.0 {
            errors.push("kvc_lifecycle_config.idle_evict_s cannot be negative".to_string());
        }
        if self.kvc_lifecycle_config.idle_offload_s > 0.0
            && self.kvc_lifecycle_config.idle_evict_s > 0.0
            && self.kvc_lifecycle_config.idle_evict_s < self.kvc_lifecycle_config.idle_offload_s
        {
            errors.push("kvc_lifecycle_config.idle_evict_s must be >= idle_offload_s".to_string());
        }
        if !(0.0..=1.0).contains(&self.kvc_lifecycle_config.offload_kv_usage_high_water) {
            errors.push(
                "kvc_lifecycle_config.offload_kv_usage_high_water must be in [0, 1]".to_string(),
            );
        }
        if self.strict_priority_config.enabled
            && !self
                .strict_priority_config
                .tokens
                .iter()
                .any(|token| !token.trim().is_empty())
        {
            errors.push(
                "strict_priority_config.tokens must contain at least one non-empty token when enabled".to_string(),
            );
        }
        if !(100..=599).contains(&self.rate_limit_config.error_status_code) {
            errors.push("error_status_code must be in range 100-599".to_string());
        }
        if !["simple", "olc"].contains(&self.rate_limit_config.provider.as_str()) {
            errors.push(format!(
                "rate_limit_config.provider must be 'simple' or 'olc', got '{}'",
                self.rate_limit_config.provider
            ));
        }
        if self.rate_limit_config.enable_rate_limit && self.rate_limit_config.provider == "olc" {
            if self.rate_limit_config.olc_config_path.is_empty() {
                errors.push(
                    "rate_limit_config.olc_config_path is required when provider is 'olc'"
                        .to_string(),
                );
            } else if !std::path::Path::new(&self.rate_limit_config.olc_config_path).is_dir() {
                errors.push(format!(
                    "rate_limit_config.olc_config_path does not exist: {}",
                    self.rate_limit_config.olc_config_path
                ));
            }
        }
        validate_positive(
            &mut errors,
            self.prometheus_metrics_config.reuse_time as f64,
            "reuse_time",
            false,
            true,
        );
        self.validate_capacity_planning(&mut errors);
        for (name, value) in [
            (
                "master_standby_check_interval",
                self.standby_config.master_standby_check_interval as f64,
            ),
            (
                "master_lock_ttl",
                self.standby_config.master_lock_ttl as f64,
            ),
            (
                "master_lock_retry_interval",
                self.standby_config.master_lock_retry_interval as f64,
            ),
            (
                "master_lock_max_failures",
                self.standby_config.master_lock_max_failures as f64,
            ),
        ] {
            validate_positive(
                &mut errors,
                value,
                name,
                name == "master_lock_max_failures",
                true,
            );
        }
        validate_endpoint_path(
            &mut errors,
            &self.standby_config.master_lock_key,
            "master_lock_key",
        );
        validate_port(&mut errors, self.etcd_config.etcd_port, "etcd_port");
        validate_positive(
            &mut errors,
            self.etcd_config.etcd_timeout as f64,
            "etcd_timeout",
            false,
            true,
        );
        validate_ip_or_hostname(&mut errors, &self.etcd_config.etcd_host, "etcd_host");
        for (name, value, integer) in [
            (
                "precision_detection_config.interval_seconds",
                self.precision_detection_config.interval_seconds,
                false,
            ),
            (
                "precision_detection_config.logprobs_count",
                self.precision_detection_config.logprobs_count as f64,
                true,
            ),
            (
                "precision_detection_config.precision_issue_threshold",
                self.precision_detection_config.precision_issue_threshold as f64,
                true,
            ),
            (
                "precision_detection_config.precision_clear_threshold",
                self.precision_detection_config.precision_clear_threshold as f64,
                true,
            ),
            (
                "precision_detection_config.probe_max_attempts",
                self.precision_detection_config.probe_max_attempts as f64,
                true,
            ),
            (
                "precision_detection_config.probe_timeout_seconds",
                self.precision_detection_config.probe_timeout_seconds,
                false,
            ),
        ] {
            validate_positive(&mut errors, value, name, false, integer);
        }
        for (name, value) in [
            (
                "circuit_config.failure_threshold",
                self.circuit_config.failure_threshold as f64,
            ),
            (
                "circuit_config.base_timeout_s",
                self.circuit_config.base_timeout_s,
            ),
            (
                "circuit_config.max_timeout_s",
                self.circuit_config.max_timeout_s,
            ),
        ] {
            validate_positive(&mut errors, value, name, false, !name.ends_with("_s"));
        }
        if self.circuit_config.base_timeout_s > self.circuit_config.max_timeout_s {
            errors.push(
                "circuit_config.base_timeout_s must be <= circuit_config.max_timeout_s".to_string(),
            );
        }
        if !["PBKDF2_SHA256"].contains(&self.api_key_config.encryption_algorithm.as_str()) {
            errors.push(format!(
                "Invalid encryption algorithm '{}': unsupported",
                self.api_key_config.encryption_algorithm
            ));
        }
        if self.api_key_config.enable_api_key {
            if self.api_key_config.valid_keys.is_empty() {
                errors.push(
                    "valid_keys cannot be empty when api_key authentication is enabled".to_string(),
                );
            }
            if self.api_key_config.header_name.is_empty() {
                errors.push(
                    "header_name cannot be empty when api_key authentication is enabled"
                        .to_string(),
                );
            }
            if self.api_key_config.key_prefix.is_empty() {
                errors.push(
                    "key_prefix cannot be empty when api_key authentication is enabled".to_string(),
                );
            }
        }
        if self.mgmt_api_key_config.enable_api_key
            && self.mgmt_api_key_config.api_key_file.is_empty()
        {
            errors.push(
                "api_key_file cannot be empty when management api_key authentication is enabled"
                    .to_string(),
            );
        }
        self.errors = errors.clone();
        raise_if_config_errors(errors).map_or(Ok(()), Err)
    }

    fn obfuscation_model_path_issue(&self, explicit_model_path: &str) -> String {
        if !explicit_model_path.trim().is_empty() {
            return String::new();
        }
        if self.engine_model_paths.is_empty() {
            return "no model directory is configured (set model_path, or ensure engine_config.model is set)"
                .to_string();
        }
        if self.engine_model_paths.len() > 1 {
            return format!(
                "model_path is required because multiple model directories are served: {}",
                self.engine_model_paths.join(", ")
            );
        }
        String::new()
    }

    fn validate_dynamic_bucket(&self, errors: &mut Vec<String>, _allowed: &[&str]) {
        let config = &self.scheduler_config;
        for (name, minimum) in [
            ("dynamic_bucket_short_median", 1),
            ("dynamic_bucket_long_median", 1),
            ("dynamic_bucket_border", 1),
            ("dynamic_bucket_short_bucket_count", 0),
            ("dynamic_bucket_long_bucket_count", 0),
        ] {
            let value = match name {
                "dynamic_bucket_short_median" => config.dynamic_bucket_short_median,
                "dynamic_bucket_long_median" => config.dynamic_bucket_long_median,
                "dynamic_bucket_border" => config.dynamic_bucket_border,
                "dynamic_bucket_short_bucket_count" => config.dynamic_bucket_short_bucket_count,
                _ => config.dynamic_bucket_long_bucket_count,
            };
            if value < minimum {
                errors.push(format!("scheduler_config.{name} must be >= {minimum}"));
            }
        }
        for (name, value) in [
            (
                "dynamic_bucket_length_scale",
                config.dynamic_bucket_length_scale,
            ),
            (
                "dynamic_bucket_load_scale",
                config.dynamic_bucket_load_scale,
            ),
        ] {
            if !value.is_finite() || value <= 0.0 {
                errors.push(format!(
                    "scheduler_config.{name} must be finite and greater than 0"
                ));
            }
        }
        if config.dynamic_bucket_long_median <= config.dynamic_bucket_border {
            errors.push(
                "scheduler_config.dynamic_bucket_long_median must be greater than dynamic_bucket_border".to_string(),
            );
        }
    }

    fn validate_capacity_planning(&self, errors: &mut Vec<String>) {
        let prefix = "prometheus_metrics_config.capacity_planning";
        let cp = &self.prometheus_metrics_config.capacity_planning;
        for (field, value) in [
            ("target_utilization", cp.target_utilization),
            ("kv_target_utilization", cp.kv_target_utilization),
            ("ema_alpha", cp.ema_alpha),
            ("pd_ratio_smooth_alpha", cp.pd_ratio_smooth_alpha),
        ] {
            if !(value > 0.0 && value <= 1.0) {
                errors.push(format!("{prefix}.{field} must be in (0, 1], got {value}"));
            }
        }
        if !(0.0..1.0).contains(&cp.capacity_decay) {
            errors.push(format!(
                "{prefix}.capacity_decay must be in [0, 1), got {}",
                cp.capacity_decay
            ));
        }
        validate_positive(
            errors,
            cp.prefill_tps_capacity_prior,
            &format!("{prefix}.prefill_tps_capacity_prior"),
            true,
            false,
        );
        validate_positive(
            errors,
            cp.decode_tps_capacity_prior,
            &format!("{prefix}.decode_tps_capacity_prior"),
            true,
            false,
        );
        if cp.capacity_window_cycles < 1 {
            errors.push(format!(
                "{prefix}.capacity_window_cycles must be >= 1, got {}",
                cp.capacity_window_cycles
            ));
        }
        if !(cp.pd_ratio_min > 0.0 && cp.pd_ratio_min <= cp.pd_ratio_max) {
            errors.push(format!(
                "{prefix} requires 0 < pd_ratio_min <= pd_ratio_max, got pd_ratio_min={}, pd_ratio_max={}",
                cp.pd_ratio_min, cp.pd_ratio_max
            ));
        }
    }

    fn validate_worker_metaserver_ports(&self, errors: &mut Vec<String>) {
        let base_port = self.inference_workers_config.worker_metaserver_base_port;
        if base_port == 0 {
            return;
        }
        if base_port < 1 {
            errors
                .push("worker_metaserver_base_port must be 0 or a TCP port in 1-65535".to_string());
            return;
        }
        let last_port = base_port + self.inference_workers_config.num_workers - 1;
        if last_port > 65535 {
            errors.push(
                "worker_metaserver_base_port + num_workers - 1 must be in range 1-65535"
                    .to_string(),
            );
        }
    }

    /// Public configuration surface (`to_dict` pops internal fields).
    ///
    /// # Errors
    /// Serialization cannot fail for this shape.
    pub fn to_json_value(&self) -> ConfigResult<Value> {
        serde_json::to_value(self).map_err(|error| ConfigError::parse(error.to_string()))
    }
}

fn merge_section_default<T: for<'de> Deserialize<'de>>(
    cfg: &Map<String, Value>,
    key: &str,
    default: T,
) -> ConfigResult<T> {
    match cfg.get(key) {
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|error| ConfigError::parse(error.to_string())),
        None => Ok(default),
    }
}

fn validate_positive(
    errors: &mut Vec<String>,
    value: f64,
    field_name: &str,
    allow_zero: bool,
    integer: bool,
) {
    if integer && value.fract() != 0.0 {
        errors.push(format!("{field_name} must be a number, got float"));
        return;
    }
    if allow_zero && value < 0.0 {
        errors.push(format!("{field_name} cannot be negative"));
    } else if !allow_zero && value <= 0.0 {
        errors.push(format!("{field_name} must be greater than 0"));
    }
}

fn validate_port(errors: &mut Vec<String>, port: i64, field_name: &str) {
    if !(1..=65535).contains(&port) {
        errors.push(format!("{field_name} must be in range 1-65535"));
    }
}

fn validate_ip_or_hostname(errors: &mut Vec<String>, value: &str, field_name: &str) {
    if value.is_empty() {
        errors.push(format!("{field_name} cannot be empty"));
        return;
    }
    if crate::ip::parse_ip(value).is_some() {
        return;
    }
    let valid = value.split('.').all(|label| {
        !label.is_empty()
            && label
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    });
    if !valid {
        errors.push(format!(
            "{field_name} must be a valid IP address or hostname"
        ));
    }
}

fn validate_endpoint_path(errors: &mut Vec<String>, path: &str, field_name: &str) {
    if path.is_empty() {
        errors.push(format!("{field_name} cannot be empty"));
    } else if !path.starts_with('/') {
        errors.push(format!("{field_name} must start with '/'"));
    }
}
