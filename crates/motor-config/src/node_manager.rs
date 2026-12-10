// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `NodeManagerConfig` (`motor/config/node_manager.py`).
//!
//! The NodeManager derives `basic_config` from the role-selected engine
//! section (model name, engine type, dispatch/FT capabilities, parallel
//! config, hardware type), then computes device counts and endpoint ports from
//! `motor_deploy_config`. `ROLE` is mandatory: Python raises
//! `Invalid role value from environment` without it.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use motor_types::dispatch::supports_vllm_decode_colocation;
use motor_types::{
    classify_vllm_dispatch_profile, dispatch_capabilities_for_profile, DispatchProfile,
    FtCapabilitySnapshot, PDRole, ParallelConfig,
};

use crate::config_utils::{raise_if_config_errors, MGMT_TLS_CONFIG, MOTOR_DEPLOY_CONFIG};
use crate::error::{ConfigError, ConfigResult};
use crate::logging_config::LoggingConfig;
use crate::port_allocator_config::PortAllocatorConfig;
use crate::resolver::ConfigResolver;
use crate::tls_config::TlsConfig;

const BASIC_CONFIG_KEY: &str = "basic_config";
const SNAPSHOT_CONFIG_KEY: &str = "snapshot_config";
const PARALLEL_CONFIG_KEY: &str = "parallel_config";
const MOTOR_NODE_MANAGER_CONFIG_KEY: &str = "motor_nodemanger_config";
const MOTOR_ENGINE_ENCODE_CONFIG_KEY: &str = "motor_engine_encode_config";
const MOTOR_ENGINE_PREFILL_CONFIG_KEY: &str = "motor_engine_prefill_config";
const MOTOR_ENGINE_DECODE_CONFIG_KEY: &str = "motor_engine_decode_config";
const MOTOR_ENGINE_UNION_CONFIG_KEY: &str = "motor_engine_union_config";
const MOTOR_CONTAINER_SNAPSHOT_CONFIG_KEY: &str = "motor_container_snapshot_config";
const MOTOR_CONTROLLER_CONFIG_KEY: &str = "motor_controller_config";
const FAULT_TOLERANCE_CONFIG_KEY: &str = "fault_tolerance_config";
const VLLM_STARTUP_ACCELERATION_CONFIG_KEY: &str = "vllm_startup_acceleration_config";
const ENGINE_CONFIG_KEY: &str = "engine_config";
const KV_TRANSFER_CONFIG_KEY: &str = "kv_transfer_config";
const KV_CONNECTOR_KEY: &str = "kv_connector";
const MULTICONNECTOR: &str = "MultiConnector";
const KV_CONNECTOR_EXTRA_CONFIG_KEY: &str = "kv_connector_extra_config";
const CONNECTORS_KEY: &str = "connectors";
const KV_PORT_KEY: &str = "kv_port";
const DISAGGREGATION_BOOTSTRAP_PORT_KEY: &str = "disaggregation_bootstrap_port";
const DISAGGREGATION_BOOTSTRAP_PORT_CLI_KEY: &str = "disaggregation-bootstrap-port";
const LOOKUP_RPC_PORT_KEY: &str = "lookup_rpc_port";
const UCM_CONNECTOR: &str = "UCMConnector";
const HARDWARE_TYPE_KEY: &str = "hardware_type";
const MODEL_NAME_KEY: &str = "model_name";
const ENGINE_TYPE_KEY: &str = "engine_type";
const DISPATCH_CAPABILITIES_KEY: &str = "dispatch_capabilities";
const ENABLE_MULTI_ENDPOINTS_KEY: &str = "enable_multi_endpoints";
const ENGINE_TYPE_VLLM: &str = "vllm";
const ENGINE_TYPE_SGLANG: &str = "sglang";

/// Hardware type literals accepted by the NodeManager.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HardwareType {
    #[serde(rename = "800I-A2")]
    Type800iA2,
    #[serde(rename = "800I-A3")]
    #[default]
    Type800iA3,
    #[serde(rename = "Ascend950")]
    Ascend950,
}

impl HardwareType {
    /// Whether the literal is Ascend950.
    #[must_use]
    pub fn is_a5(value: &str) -> bool {
        value == "Ascend950"
    }
}

/// NodeManager basic configuration (role-derived).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BasicConfig {
    pub job_name: Option<String>,
    pub role: PDRole,
    pub model_name: String,
    pub engine_type: Option<String>,
    pub dispatch_capabilities: Vec<String>,
    pub ft_capability: FtCapabilitySnapshot,
    pub hardware_type: String,
    pub heartbeat_interval_seconds: i64,
    pub daemon_loop_interval: f64,
    pub device_num: i64,
    pub parallel_config: ParallelConfig,
    pub coord_store_port: i64,
    pub enable_multi_endpoints: bool,
    pub nnodes: i64,
}

impl Default for BasicConfig {
    fn default() -> Self {
        Self {
            job_name: crate::env::job_name(),
            role: PDRole::Union,
            model_name: String::new(),
            engine_type: None,
            dispatch_capabilities: Vec::new(),
            ft_capability: FtCapabilitySnapshot::default(),
            hardware_type: "800I-A3".to_string(),
            heartbeat_interval_seconds: 3,
            daemon_loop_interval: 5.0,
            device_num: 0,
            parallel_config: ParallelConfig::default(),
            coord_store_port: 29510,
            enable_multi_endpoints: true,
            nnodes: 1,
        }
    }
}

/// Snapshot configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapshotConfig {
    pub enable_snapshot: bool,
    pub snapshot_metadata_path: String,
}

/// NodeManager API configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiConfig {
    pub pod_ip: Option<String>,
    pub node_manager_port: i64,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            pod_ip: Some(crate::env::pod_ip().unwrap_or_else(|| "127.0.0.1".to_string())),
            node_manager_port: 1026,
        }
    }
}

/// Native engine endpoint configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EndpointConfig {
    pub endpoint_num: i64,
    pub base_port: i64,
    pub service_ports: Vec<String>,
    pub bootstrap_port: Option<i64>,
}

impl Default for EndpointConfig {
    fn default() -> Self {
        Self {
            endpoint_num: 0,
            base_port: 10000,
            service_ports: Vec::new(),
            bootstrap_port: None,
        }
    }
}

/// Single-container offsets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SingleContainerNodemanagerConfig {
    pub single_container_flag: bool,
    pub node_manager_port_offset: Option<i64>,
    pub base_port_offset: Option<i64>,
    pub device_offset: Option<i64>,
    pub device_num: Option<i64>,
    pub kv_port: Option<i64>,
    pub lookup_rpc_port: Option<i64>,
    pub dp_rpc_port: Option<i64>,
}

/// NodeManager fault-tolerance configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeManagerFaultToleranceConfig {
    pub enable_dp_scale_down_proxy: bool,
    pub enable_dp_scale_up: bool,
    pub container_restart_managed: Option<bool>,
    pub poll_interval_sec: f64,
    pub poll_timeout_sec: f64,
    pub max_poll_failures: i64,
    pub max_consecutive_404: i64,
    pub unsupported_reprobe_interval_sec: f64,
    pub enable_engine_relaunch: bool,
    pub engine_restart_wait_timeout_sec: f64,
    pub engine_restart_freeze_sec: f64,
}

impl Default for NodeManagerFaultToleranceConfig {
    fn default() -> Self {
        Self {
            enable_dp_scale_down_proxy: false,
            enable_dp_scale_up: false,
            container_restart_managed: None,
            poll_interval_sec: 1.0,
            poll_timeout_sec: 5.0,
            max_poll_failures: 3,
            max_consecutive_404: 3,
            unsupported_reprobe_interval_sec: 60.0,
            enable_engine_relaunch: true,
            engine_restart_wait_timeout_sec: 180.0,
            engine_restart_freeze_sec: 720.0,
        }
    }
}

impl NodeManagerFaultToleranceConfig {
    /// Resolve `container_restart_managed`, auto-detecting Kubernetes.
    #[must_use]
    pub fn effective_container_restart_managed(&self) -> bool {
        match self.container_restart_managed {
            Some(value) => value,
            None => {
                std::env::var_os("KUBERNETES_SERVICE_HOST").is_some()
                    || std::env::var_os("POD_NAMESPACE").is_some()
            }
        }
    }
}

/// Yuanrong `dscli start` argument lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct YuanrongWorkerLauncherConfig {
    pub start_args: Vec<Map<String, Value>>,
    pub worker_args: Vec<Map<String, Value>>,
}

/// KV cache store configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KVCacheStoreConfig {
    pub enable: bool,
    pub backend: String,
    pub mode: String,
    pub service: String,
    pub port: i64,
    pub local_service_mode: String,
    pub local_config_path: String,
    pub store_mode: String,
    pub global_segment_size: String,
    pub local_buffer_size: String,
    pub store_http_port: i64,
    pub metadata_server: String,
    pub protocol: String,
    pub device_name: String,
    pub etcd_address: String,
    pub worker_port: i64,
    pub shared_memory_size_mb: i64,
    pub worker_launcher: YuanrongWorkerLauncherConfig,
}

impl Default for KVCacheStoreConfig {
    fn default() -> Self {
        Self {
            enable: false,
            backend: "memcache".to_string(),
            mode: "combined".to_string(),
            service: String::new(),
            port: 50088,
            local_service_mode: String::new(),
            local_config_path: "/usr/local/Ascend/pyMotor/conf/mmc-local-inprocess.conf"
                .to_string(),
            store_mode: String::new(),
            global_segment_size: String::new(),
            local_buffer_size: String::new(),
            store_http_port: 0,
            metadata_server: "P2PHANDSHAKE".to_string(),
            protocol: "ascend".to_string(),
            device_name: String::new(),
            etcd_address: String::new(),
            worker_port: 0,
            shared_memory_size_mb: 0,
            worker_launcher: YuanrongWorkerLauncherConfig::default(),
        }
    }
}

/// vLLM startup acceleration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VLLMStartupAccelerationConfig {
    pub enable_startup_plan: bool,
    pub enable_graph_reuse: bool,
    pub cache_root: String,
}

/// Root NodeManager configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeManagerConfig {
    pub api_config: ApiConfig,
    pub mgmt_tls_config: TlsConfig,
    pub endpoint_config: EndpointConfig,
    pub basic_config: BasicConfig,
    pub snapshot_config: SnapshotConfig,
    pub logging_config: LoggingConfig,
    pub single_container_config: SingleContainerNodemanagerConfig,
    pub fault_tolerance_config: NodeManagerFaultToleranceConfig,
    pub port_allocator_config: PortAllocatorConfig,
    pub kv_cache_store_config: KVCacheStoreConfig,
    pub vllm_startup_acceleration_config: VLLMStartupAccelerationConfig,
    #[serde(skip)]
    pub config_path: Option<String>,
    #[serde(skip)]
    pub last_modified: Option<f64>,
}

fn engine_key_for_role(role: Option<&str>) -> Option<&'static str> {
    match role {
        Some("encode") => Some(MOTOR_ENGINE_ENCODE_CONFIG_KEY),
        Some("prefill") => Some(MOTOR_ENGINE_PREFILL_CONFIG_KEY),
        Some("decode") => Some(MOTOR_ENGINE_DECODE_CONFIG_KEY),
        Some("union") | Some("both") => Some(MOTOR_ENGINE_UNION_CONFIG_KEY),
        _ => None,
    }
}

fn role_from_env() -> ConfigResult<PDRole> {
    let role = crate::env::role();
    match role.as_deref() {
        Some("encode") => Ok(PDRole::Encode),
        Some("prefill") => Ok(PDRole::Prefill),
        Some("decode") => Ok(PDRole::Decode),
        Some("union") | Some("both") => Ok(PDRole::Union),
        _ => Err(ConfigError::parse("Invalid role value from environment")),
    }
}

fn infer_dispatch_capabilities(engine_section: &Map<String, Value>) -> Vec<String> {
    let engine_type = engine_section
        .get(ENGINE_TYPE_KEY)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let native_engine_config = engine_section
        .get(ENGINE_CONFIG_KEY)
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    if engine_type == ENGINE_TYPE_SGLANG {
        return vec!["concurrent_engine_sync".to_string()];
    }
    if engine_type != ENGINE_TYPE_VLLM {
        return Vec::new();
    }
    let explicit = engine_section
        .get("dispatch_profile")
        .and_then(Value::as_str);
    let profile = classify_vllm_dispatch_profile(&native_engine_config, explicit)
        .unwrap_or(DispatchProfile::Unknown);
    let mut capabilities = dispatch_capabilities_for_profile(profile);
    if supports_vllm_decode_colocation(&native_engine_config) {
        capabilities.push("decode_colocation".to_string());
    }
    capabilities
}

fn flag_set(native: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter().any(|key| {
        matches!(native.get(*key), Some(Value::Bool(true)))
            || matches!(native.get(*key), Some(Value::Number(number)) if number.as_i64() == Some(1))
    })
}

fn object_field(native: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    for key in keys {
        match native.get(*key) {
            Some(Value::Object(map)) => return map.clone(),
            Some(Value::String(text)) => {
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) {
                    return map;
                }
            }
            _ => {}
        }
    }
    Map::new()
}

fn infer_ft_capability(engine_section: &Map<String, Value>) -> FtCapabilitySnapshot {
    let engine_type = engine_section
        .get(ENGINE_TYPE_KEY)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let native = engine_section
        .get(ENGINE_CONFIG_KEY)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let enabled = flag_set(
        &native,
        &["enable_fault_tolerance", "enable-fault-tolerance"],
    );
    let external_lb = flag_set(
        &native,
        &["data_parallel_external_lb", "data-parallel-external-lb"],
    );
    let ft_config = object_field(
        &native,
        &["fault_tolerance_config", "fault-tolerance-config"],
    );
    let auto_recovery = flag_set(&ft_config, &["auto_recovery", "auto-recovery"]);
    let additional = object_field(&native, &["additional_config", "additional-config"]);
    let fused_mc2_enabled = flag_set(&additional, &["enable_fused_mc2", "enable-fused-mc2"]);
    let eplb_enabled = flag_set(&native, &["enable_eplb", "enable-eplb"]);
    let eplb_config = object_field(&native, &["eplb_config", "eplb-config"]);
    let num_redundant_experts = eplb_config
        .get("num_redundant_experts")
        .or_else(|| eplb_config.get("num-redundant-experts"))
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        })
        .unwrap_or(0)
        .max(0);
    FtCapabilitySnapshot {
        enabled,
        scale_down_supported: engine_type == ENGINE_TYPE_VLLM && enabled,
        external_lb,
        auto_recovery,
        fused_mc2_enabled,
        eplb_enabled,
        num_redundant_experts,
    }
}

fn parallel_config_from_map(map: &Map<String, Value>) -> ParallelConfig {
    let int = |key: &str| map.get(key).and_then(Value::as_i64);
    let dp = int("dp_size").unwrap_or(1);
    let pcp = int("pcp_size").unwrap_or(1);
    let tp = int("tp_size").unwrap_or(1);
    let pp = int("pp_size").unwrap_or(1);
    let ep = int("ep_size");
    let world = int("world_size").filter(|value| *value != 0);
    let local = int("local_world_size").filter(|value| *value != 0);
    let dp_master_port = int("dp_master_port").unwrap_or(29500);
    let enable_ep = map
        .get("enable_ep")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    ParallelConfig::new(dp, pcp, tp, ep, pp, world, local, dp_master_port, enable_ep)
}

fn json_map(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn merge_value(config: &mut NodeManagerConfig, section: &str, value: &Value) -> ConfigResult<()> {
    let map = value
        .as_object()
        .cloned()
        .ok_or_else(|| ConfigError::parse(format!("{section} must be an object")))?;
    let parsed =
        serde_json::to_value(&*config).map_err(|error| ConfigError::parse(error.to_string()))?;
    let mut object = parsed.as_object().cloned().unwrap_or_default();
    object.insert(section.to_string(), Value::Object(map));
    *config = serde_json::from_value(Value::Object(object))
        .map_err(|error| ConfigError::parse(error.to_string()))?;
    Ok(())
}

impl NodeManagerConfig {
    /// Python `NodeManagerConfig.from_json` over an already-parsed user config.
    ///
    /// # Errors
    /// Returns the collected validation messages or a parse error.
    pub fn from_json_value(raw: &Value) -> ConfigResult<Self> {
        let config_path = crate::env::user_config_path().or_else(crate::env::config_path);
        let config = Self {
            config_path: config_path.clone(),
            ..Self::default()
        };
        let Some(raw_map) = raw.as_object().cloned() else {
            config.validate()?;
            return Ok(config);
        };
        let mut raw_map = raw_map;
        let single_container = single_container_from_json(&raw_map)?;
        discard_user_dispatch_capabilities(&mut raw_map);
        let config_data = load_node_manager_config_data(&raw_map)?;
        let mut config = Self {
            config_path: config_path.clone(),
            single_container_config: single_container,
            ..Self::default()
        };
        apply_config_data(&mut config, &config_data)?;
        set_native_bootstrap_port(&mut config, &raw_map)?;
        set_device_count(&mut config, &raw_map);
        parse_kv_cache_store(&mut config, &raw_map)?;
        // `merge_value` round-trips the whole struct through serde, and
        // `config_path` is `#[serde(skip)]`, so restore the resolved source
        // path the native engine service uses to read the engine sections.
        config.config_path = config_path;
        config.validate()?;
        Ok(config)
    }

    /// Python `validate_config`.
    ///
    /// # Errors
    /// Returns every collected validation message.
    pub fn validate(&self) -> ConfigResult<()> {
        let mut errors = Vec::new();
        if !(1..=65535).contains(&self.api_config.node_manager_port) {
            errors.push("node_manager_port must be in range 1-65535".to_string());
        }
        if !(0..=65535).contains(&self.endpoint_config.base_port) {
            errors.push("base_port must be in range 0-65535".to_string());
        }
        if self.endpoint_config.endpoint_num < 0 {
            errors.push("endpoint_num cannot be negative".to_string());
        }
        if self.basic_config.heartbeat_interval_seconds <= 0 {
            errors.push("heartbeat_interval_seconds must be greater than 0".to_string());
        }
        if self.snapshot_config.enable_snapshot
            && self.basic_config.engine_type.as_deref() != Some(ENGINE_TYPE_VLLM)
        {
            errors.push("Native Snapshot currently supports only the vllm engine type".to_string());
        }
        let startup = &self.vllm_startup_acceleration_config;
        if (startup.enable_startup_plan || startup.enable_graph_reuse)
            && self.basic_config.engine_type.as_deref() != Some(ENGINE_TYPE_VLLM)
        {
            errors.push("vLLM startup acceleration supports only the vllm engine type".to_string());
        }
        if !startup.cache_root.is_empty() {
            let path = std::path::Path::new(&startup.cache_root);
            if !path.is_absolute() {
                errors.push("cache_root must be an absolute path when specified".to_string());
            }
        }
        let valid_levels = ["DEBUG", "INFO", "WARNING", "ERROR"];
        if !valid_levels.contains(&self.logging_config.log_level.to_ascii_uppercase().as_str()) {
            errors.push("log_level must be one of: DEBUG, INFO, WARNING, ERROR".to_string());
        }
        if self.logging_config.log_max_line_length <= 0 {
            errors.push("log_max_line_length must be greater than 0".to_string());
        }
        let ft = &self.fault_tolerance_config;
        let parallel = &self.basic_config.parallel_config;
        if ft.enable_dp_scale_down_proxy && parallel.dp_master_port + parallel.dp_size - 1 > 65535 {
            errors.push(
                "data_parallel_master_port must reserve dp_size consecutive ports within 1-65535 when DP scale-down is enabled"
                    .to_string(),
            );
        }
        if !(60.0..=3600.0).contains(&ft.engine_restart_wait_timeout_sec) {
            errors.push("engine_restart_wait_timeout_sec must be in range 60-3600".to_string());
        }
        if !(120.0..=7200.0).contains(&ft.engine_restart_freeze_sec) {
            errors.push("engine_restart_freeze_sec must be in range 120-7200".to_string());
        }
        raise_if_config_errors(errors).map_or(Ok(()), Err)
    }

    /// Public configuration surface (`to_dict`: internal fields and user dispatch
    /// capabilities removed).
    ///
    /// # Errors
    /// Serialization cannot fail for this shape.
    pub fn to_json_value(&self) -> ConfigResult<Value> {
        let mut value =
            serde_json::to_value(self).map_err(|error| ConfigError::parse(error.to_string()))?;
        if let Some(basic) = value.get_mut("basic_config").and_then(Value::as_object_mut) {
            basic.remove(DISPATCH_CAPABILITIES_KEY);
        }
        Ok(value)
    }
}

fn discard_user_dispatch_capabilities(user_cfg: &mut Map<String, Value>) {
    if let Some(basic) = user_cfg
        .get_mut(BASIC_CONFIG_KEY)
        .and_then(Value::as_object_mut)
    {
        basic.remove(DISPATCH_CAPABILITIES_KEY);
    }
    for engine_key in [
        MOTOR_ENGINE_ENCODE_CONFIG_KEY,
        MOTOR_ENGINE_PREFILL_CONFIG_KEY,
        MOTOR_ENGINE_DECODE_CONFIG_KEY,
        MOTOR_ENGINE_UNION_CONFIG_KEY,
    ] {
        let Some(engine_config) = user_cfg.get_mut(engine_key).and_then(Value::as_object_mut)
        else {
            continue;
        };
        engine_config.remove(DISPATCH_CAPABILITIES_KEY);
        if let Some(basic) = engine_config
            .get_mut(MOTOR_NODE_MANAGER_CONFIG_KEY)
            .and_then(Value::as_object_mut)
            .and_then(|config| config.get_mut(BASIC_CONFIG_KEY))
            .and_then(Value::as_object_mut)
        {
            basic.remove(DISPATCH_CAPABILITIES_KEY);
        }
    }
}

fn single_container_from_json(
    user_cfg: &Map<String, Value>,
) -> ConfigResult<SingleContainerNodemanagerConfig> {
    let mut config = SingleContainerNodemanagerConfig::default();
    let deploy_mode = user_cfg
        .get(MOTOR_DEPLOY_CONFIG)
        .and_then(Value::as_object)
        .and_then(|deploy| deploy.get("deploy_mode"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let role = crate::env::role();
    let index = crate::env::index();
    if deploy_mode != "single_container" || role.is_none() || index.is_none() {
        return Ok(config);
    }
    let index: i64 = index
        .as_deref()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| ConfigError::parse("INDEX must be an integer"))?;
    config.single_container_flag = true;
    let union_section = user_cfg
        .get(MOTOR_ENGINE_UNION_CONFIG_KEY)
        .and_then(Value::as_object);
    let prefill_section = user_cfg
        .get(MOTOR_ENGINE_PREFILL_CONFIG_KEY)
        .and_then(Value::as_object);
    if let Some(union) = union_section {
        if prefill_section.is_none() {
            if role.as_deref() != Some("union") {
                return Ok(config);
            }
            let resolver = ConfigResolver::new(&Value::Object(union.clone()), None);
            let parallel = resolver.get_parallel_config();
            let u_dp_size = parallel.get("dp_size").and_then(Value::as_i64).unwrap_or(1);
            let u_world_size = parallel
                .get("world_size")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            config.node_manager_port_offset = Some(index);
            config.base_port_offset = Some(index * u_dp_size * 2);
            config.device_offset = Some(index * u_world_size);
            config.device_num = Some(u_world_size);
            config.dp_rpc_port = parallel
                .get("dp_rpc_port")
                .and_then(Value::as_i64)
                .map(|port| port + index);
            return Ok(config);
        }
    }
    let deploy = user_cfg
        .get(MOTOR_DEPLOY_CONFIG)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let p_instances_num = deploy
        .get("p_instances_num")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let d_instances_num = deploy
        .get("d_instances_num")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let prefill_section =
        prefill_section.ok_or_else(|| ConfigError::parse("'motor_engine_prefill_config'"))?;
    let decode_section = user_cfg
        .get(MOTOR_ENGINE_DECODE_CONFIG_KEY)
        .and_then(Value::as_object)
        .ok_or_else(|| ConfigError::parse("'motor_engine_decode_config'"))?;
    let encode_section = user_cfg
        .get(MOTOR_ENGINE_ENCODE_CONFIG_KEY)
        .and_then(Value::as_object);
    let encode_parallel = encode_section
        .map(|section| {
            ConfigResolver::new(&Value::Object(section.clone()), None).get_parallel_config()
        })
        .unwrap_or_default();
    let prefill_parallel =
        ConfigResolver::new(&Value::Object(prefill_section.clone()), None).get_parallel_config();
    let decode_parallel =
        ConfigResolver::new(&Value::Object(decode_section.clone()), None).get_parallel_config();
    let e_dp_size = encode_parallel
        .get("dp_size")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    let p_dp_size = prefill_parallel
        .get("dp_size")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    let d_dp_size = decode_parallel
        .get("dp_size")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    let e_world_size = encode_parallel
        .get("world_size")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let p_world_size = prefill_parallel
        .get("world_size")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let d_world_size = decode_parallel
        .get("world_size")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let d_node_manager_port_offset = p_instances_num * p_dp_size + index;
    let d_base_port_offset = (p_instances_num * p_dp_size + index * d_dp_size) * 2;
    let d_device_offset = p_instances_num * p_world_size + index * d_world_size;
    let e_node_manager_port_offset = d_instances_num * d_dp_size + d_node_manager_port_offset;
    let e_base_port_offset = d_base_port_offset + e_dp_size;
    let e_device_offset = d_device_offset + e_world_size;
    let mut kv_port_offset = 0;
    let mut lookup_rpc_port_offset = 0;
    let mut dp_rpc_port_offset = 0;
    match role.as_deref() {
        Some("prefill") => {
            config.node_manager_port_offset = Some(index);
            config.base_port_offset = Some(index * d_dp_size * 2);
            config.device_offset = Some(index * p_world_size);
            config.device_num = Some(p_world_size);
            kv_port_offset = index * p_world_size;
            lookup_rpc_port_offset = index;
            dp_rpc_port_offset = index;
        }
        Some("decode") => {
            config.node_manager_port_offset = Some(d_node_manager_port_offset);
            config.base_port_offset = Some(d_base_port_offset);
            config.device_offset = Some(d_device_offset);
            config.device_num = Some(d_world_size);
            kv_port_offset = d_device_offset;
            lookup_rpc_port_offset = p_instances_num + index;
            dp_rpc_port_offset = p_instances_num + index;
        }
        Some("encode") => {
            config.node_manager_port_offset = Some(e_node_manager_port_offset);
            config.base_port_offset = Some(e_base_port_offset);
            config.device_offset = Some(e_device_offset);
            config.device_num = Some(e_world_size);
            kv_port_offset = e_device_offset;
            lookup_rpc_port_offset = index;
            dp_rpc_port_offset = index;
        }
        _ => {}
    }
    let kv_config = prefill_section
        .get(ENGINE_CONFIG_KEY)
        .and_then(Value::as_object)
        .and_then(|engine| engine.get(KV_TRANSFER_CONFIG_KEY))
        .and_then(Value::as_object);
    if let Some(kv_config) = kv_config {
        if kv_config.get(KV_CONNECTOR_KEY).and_then(Value::as_str) == Some(MULTICONNECTOR) {
            let connectors = kv_config
                .get(KV_CONNECTOR_EXTRA_CONFIG_KEY)
                .and_then(Value::as_object)
                .and_then(|extra| extra.get(CONNECTORS_KEY))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if connectors.len() < 2 || connectors.iter().take(2).any(|item| !item.is_object()) {
                return Err(ConfigError::parse(
                    "kv_transfer_config.kv_connector_extra_config.connectors must be a list of at least 2 connectors",
                ));
            }
            if let Some(port) = connectors[0]
                .as_object()
                .and_then(|connector| connector.get(KV_PORT_KEY))
                .and_then(value_as_i64)
            {
                config.kv_port = Some(port + kv_port_offset);
            }
            let store = connectors[1].as_object().cloned().unwrap_or_default();
            if store.get(KV_CONNECTOR_KEY).and_then(Value::as_str) != Some(UCM_CONNECTOR) {
                if let Some(port) = store.get(LOOKUP_RPC_PORT_KEY).and_then(value_as_i64) {
                    config.lookup_rpc_port = Some(port + lookup_rpc_port_offset);
                }
            }
        } else if let Some(port) = kv_config.get(KV_PORT_KEY).and_then(value_as_i64) {
            config.kv_port = Some(port + kv_port_offset);
        }
    }
    config.dp_rpc_port = prefill_parallel
        .get("dp_rpc_port")
        .and_then(Value::as_i64)
        .map(|port| port + dp_rpc_port_offset);
    Ok(config)
}

fn value_as_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn load_node_manager_config_data(
    user_cfg: &Map<String, Value>,
) -> ConfigResult<Map<String, Value>> {
    let role = crate::env::role();
    let Some(engine_key) = engine_key_for_role(role.as_deref()) else {
        return Ok(user_cfg.clone());
    };
    let Some(engine_config) = user_cfg.get(engine_key).and_then(Value::as_object) else {
        return Ok(user_cfg.clone());
    };
    let mut config_data = json_map(engine_config.get(MOTOR_NODE_MANAGER_CONFIG_KEY));
    let controller = user_cfg
        .get(MOTOR_CONTROLLER_CONFIG_KEY)
        .and_then(Value::as_object);
    let controller_ft = controller
        .and_then(|config| config.get(FAULT_TOLERANCE_CONFIG_KEY))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let proxy_enabled = matches!(
        controller_ft.get("enable_fault_tolerance"),
        Some(Value::Bool(true)) | Some(Value::Number(_))
    ) && matches!(
        controller_ft.get("enable_dp_scale_down"),
        Some(Value::Bool(true)) | Some(Value::Number(_))
    );
    let enable_dp_scale_up = matches!(
        controller_ft.get("enable_dp_scale_up"),
        Some(Value::Bool(true)) | Some(Value::Number(_))
    );
    let ft = config_data
        .entry(FAULT_TOLERANCE_CONFIG_KEY.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !ft.is_object() {
        *ft = Value::Object(Map::new());
    }
    if let Some(ft) = ft.as_object_mut() {
        ft.insert(
            "enable_dp_scale_down_proxy".to_string(),
            Value::Bool(proxy_enabled),
        );
        ft.insert(
            "enable_dp_scale_up".to_string(),
            Value::Bool(enable_dp_scale_up),
        );
    }
    let basic = config_data
        .entry(BASIC_CONFIG_KEY.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !basic.is_object() {
        *basic = Value::Object(Map::new());
    }
    let basic = basic.as_object_mut().expect("object ensured");
    let resolver = ConfigResolver::new(&Value::Object(engine_config.clone()), None);
    basic.insert(
        MODEL_NAME_KEY.to_string(),
        Value::from(resolver.get_model_name("")),
    );
    basic.insert(
        ENGINE_TYPE_KEY.to_string(),
        engine_config
            .get(ENGINE_TYPE_KEY)
            .cloned()
            .unwrap_or(Value::Null),
    );
    basic.insert(
        DISPATCH_CAPABILITIES_KEY.to_string(),
        Value::Array(
            infer_dispatch_capabilities(engine_config)
                .into_iter()
                .map(Value::String)
                .collect(),
        ),
    );
    basic.insert(
        "ft_capability".to_string(),
        serde_json::to_value(infer_ft_capability(engine_config))
            .map_err(|error| ConfigError::parse(error.to_string()))?,
    );
    let hardware_type = user_cfg
        .get(MOTOR_DEPLOY_CONFIG)
        .and_then(Value::as_object)
        .and_then(|deploy| deploy.get(HARDWARE_TYPE_KEY))
        .cloned()
        .ok_or_else(|| ConfigError::parse("'hardware_type'"))?;
    basic.insert(HARDWARE_TYPE_KEY.to_string(), hardware_type);
    let native = engine_config
        .get(ENGINE_CONFIG_KEY)
        .and_then(Value::as_object);
    let nnodes = native
        .and_then(|engine| engine.get("nnodes"))
        .and_then(value_as_i64)
        .unwrap_or(1);
    basic.insert("nnodes".to_string(), Value::from(nnodes));
    if role.is_some() {
        let mut parallel = resolver.get_parallel_config();
        let dp_port = native
            .and_then(|engine| {
                engine
                    .get("data_parallel_master_port")
                    .or_else(|| engine.get("data-parallel-master-port"))
            })
            .and_then(value_as_i64)
            .unwrap_or(29500);
        parallel.insert("dp_master_port".to_string(), Value::from(dp_port));
        basic.insert(
            PARALLEL_CONFIG_KEY.to_string(),
            Value::Object(parallel.clone()),
        );
        basic.insert(
            ENABLE_MULTI_ENDPOINTS_KEY.to_string(),
            Value::Bool(resolver.get_enable_multi_endpoints(true)),
        );
        let pcp_size = parallel
            .get("pcp_size")
            .and_then(Value::as_i64)
            .unwrap_or(1);
        let pp_size = parallel.get("pp_size").and_then(Value::as_i64).unwrap_or(1);
        let tp_size = parallel.get("tp_size").and_then(Value::as_i64).unwrap_or(1);
        let node_spanning = pcp_size * pp_size;
        if nnodes > 1 && node_spanning > 1 {
            if node_spanning % nnodes != 0 {
                return Err(ConfigError::parse(format!(
                    "Cross-node parallel size pcp*pp ({node_spanning}) must be divisible by nnodes ({nnodes})"
                )));
            }
            let mut parallel = parallel;
            parallel.insert(
                "local_world_size".to_string(),
                Value::from((pcp_size * tp_size * pp_size) / nnodes),
            );
            basic.insert(PARALLEL_CONFIG_KEY.to_string(), Value::Object(parallel));
        }
    }
    crate::config_utils::update_tls_config(
        &[MGMT_TLS_CONFIG],
        &mut config_data,
        &Value::Object(user_cfg.clone()),
    );
    let snapshot = json_map(user_cfg.get(MOTOR_CONTAINER_SNAPSHOT_CONFIG_KEY));
    let mut snapshot_config = Map::new();
    snapshot_config.insert(
        "enable_snapshot".to_string(),
        snapshot
            .get("enable_snapshot")
            .cloned()
            .unwrap_or(Value::Bool(false)),
    );
    snapshot_config.insert(
        "snapshot_metadata_path".to_string(),
        snapshot
            .get("snapshot_metadata_path")
            .cloned()
            .unwrap_or_else(|| Value::from("")),
    );
    config_data.insert(
        SNAPSHOT_CONFIG_KEY.to_string(),
        Value::Object(snapshot_config),
    );
    Ok(config_data)
}

fn apply_config_data(config: &mut NodeManagerConfig, cfg: &Map<String, Value>) -> ConfigResult<()> {
    for section in [
        "logging_config",
        "api_config",
        "mgmt_tls_config",
        "fault_tolerance_config",
        "port_allocator_config",
        VLLM_STARTUP_ACCELERATION_CONFIG_KEY,
        "endpoint_config",
        SNAPSHOT_CONFIG_KEY,
    ] {
        if let Some(value) = cfg.get(section) {
            merge_value(config, section, value)?;
        }
    }
    if let Some(value) = cfg.get(BASIC_CONFIG_KEY) {
        let basic = value
            .as_object()
            .cloned()
            .ok_or_else(|| ConfigError::parse("basic_config must be an object"))?;
        let mut parsed = serde_json::to_value(&config.basic_config)
            .map_err(|error| ConfigError::parse(error.to_string()))?;
        let object = parsed
            .as_object_mut()
            .expect("serialized basic config is an object");
        for (key, value) in &basic {
            if key == PARALLEL_CONFIG_KEY {
                if let Some(map) = value.as_object() {
                    object.insert(
                        key.clone(),
                        serde_json::to_value(parallel_config_from_map(map))
                            .map_err(|error| ConfigError::parse(error.to_string()))?,
                    );
                }
                continue;
            }
            object.insert(key.clone(), value.clone());
        }
        config.basic_config = serde_json::from_value(parsed)
            .map_err(|error| ConfigError::parse(error.to_string()))?;
    }
    if config.single_container_config.single_container_flag {
        config.api_config.node_manager_port += config
            .single_container_config
            .node_manager_port_offset
            .unwrap_or(0);
        config.endpoint_config.base_port +=
            config.single_container_config.base_port_offset.unwrap_or(0);
    }
    config.basic_config.role = role_from_env()?;
    Ok(())
}

fn set_native_bootstrap_port(
    config: &mut NodeManagerConfig,
    user_cfg: &Map<String, Value>,
) -> ConfigResult<()> {
    let role = crate::env::role();
    let Some(engine_key) = engine_key_for_role(role.as_deref()) else {
        return Ok(());
    };
    let Some(engine_section) = user_cfg.get(engine_key).and_then(Value::as_object) else {
        return Ok(());
    };
    let Some(engine_config) = engine_section
        .get(ENGINE_CONFIG_KEY)
        .and_then(Value::as_object)
    else {
        return Ok(());
    };
    if engine_section
        .get(ENGINE_TYPE_KEY)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        != ENGINE_TYPE_SGLANG
    {
        return Ok(());
    }
    let port = engine_config
        .get(DISAGGREGATION_BOOTSTRAP_PORT_KEY)
        .or_else(|| engine_config.get(DISAGGREGATION_BOOTSTRAP_PORT_CLI_KEY));
    config.endpoint_config.bootstrap_port = match port {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => {
            let port = value_as_i64(value).ok_or_else(|| {
                ConfigError::parse("disaggregation_bootstrap_port must be an integer port")
            })?;
            if !(1..=65535).contains(&port) {
                return Err(ConfigError::parse(
                    "disaggregation_bootstrap_port must be in range 1-65535",
                ));
            }
            Some(port)
        }
    };
    Ok(())
}

fn set_device_count(config: &mut NodeManagerConfig, raw: &Map<String, Value>) {
    let before = config.clone();
    let result = (|| -> ConfigResult<()> {
        let Some(deploy) = raw.get(MOTOR_DEPLOY_CONFIG).and_then(Value::as_object) else {
            config.basic_config.device_num = 0;
            config.endpoint_config.endpoint_num = 0;
            config.endpoint_config.service_ports = Vec::new();
            return Ok(());
        };
        if config.single_container_config.single_container_flag {
            let device_count = config.basic_config.parallel_config.world_size;
            config.basic_config.device_num = if device_count > 0 {
                device_count
            } else {
                config.single_container_config.device_num.unwrap_or(0)
            };
        } else {
            let role = crate::env::role();
            let device_count = match role.as_deref() {
                Some("encode") => deploy
                    .get("e_pod_npu_num")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                Some("prefill") => deploy
                    .get("p_pod_npu_num")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                Some("decode") => deploy
                    .get("d_pod_npu_num")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                Some("union") | Some("both") => deploy
                    .get("hybrid_pod_npu_num")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                _ => 0,
            };
            config.basic_config.device_num = if device_count > 0 { device_count } else { 0 };
        }
        let dp = config.basic_config.parallel_config.dp_size;
        let devices_per_dp = config.basic_config.parallel_config.local_world_size;
        if devices_per_dp < 1 {
            return Err(ConfigError::parse("devices per dp must be bigger than 0"));
        }
        if (config.basic_config.enable_multi_endpoints
            && config.basic_config.device_num < devices_per_dp)
            || dp < 1
        {
            return Err(ConfigError::parse(format!(
                "Device count ({}) must bigger than or equal to devices per dp ({devices_per_dp}) and dp must be bigger than 0",
                config.basic_config.device_num
            )));
        }
        config.endpoint_config.endpoint_num = if !config.basic_config.enable_multi_endpoints {
            1
        } else {
            dp.min(config.basic_config.device_num / devices_per_dp)
        };
        config.endpoint_config.service_ports = (0..config.endpoint_config.endpoint_num)
            .map(|index| (config.endpoint_config.base_port + index * 2).to_string())
            .collect();
        Ok(())
    })();
    if result.is_err() {
        *config = before;
        config.basic_config.device_num = 0;
        config.endpoint_config.endpoint_num = 0;
        config.endpoint_config.service_ports = Vec::new();
    }
}

fn parse_kv_cache_store(
    config: &mut NodeManagerConfig,
    raw: &Map<String, Value>,
) -> ConfigResult<()> {
    let kv = json_map(raw.get("kv_cache_store_config"));
    if kv.is_empty() && crate::env::kv_store_backend().is_empty() {
        return Ok(());
    }
    let kcfg = &mut config.kv_cache_store_config;
    kcfg.enable = true;
    if let Some(value) = kv.get("backend").cloned() {
        kcfg.backend = value.as_str().unwrap_or_default().to_string();
    }
    if let Some(value) = kv.get("mode").cloned() {
        kcfg.mode = value.as_str().unwrap_or_default().to_string();
    }
    if !["combined", "separated"].contains(&kcfg.mode.as_str()) {
        kcfg.mode = "combined".to_string();
    }
    if kcfg.service.is_empty() {
        kcfg.service = kv
            .get("service")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(crate::env::kvs_master_service);
    }
    if kcfg.local_service_mode.is_empty() {
        kcfg.local_service_mode = kv
            .get("local_service_mode")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(crate::env::mmc_local_service_mode);
    }
    let port = kv.get("port").and_then(value_as_i64).unwrap_or(0);
    if port != 0 {
        kcfg.port = port;
    } else if kcfg.port == 50088 {
        if let Ok(env_port) = std::env::var("KV_CACHE_STORE_PORT") {
            if let Ok(parsed) = env_port.parse::<i64>() {
                kcfg.port = parsed;
            }
        }
    }
    let config_path = kv
        .get("local_config_path")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(crate::env::mmc_local_config_path);
    if !config_path.is_empty() {
        kcfg.local_config_path = config_path;
    }
    if kcfg.backend == "yuanrong" {
        parse_yuanrong(kcfg, &kv)?;
    }
    if kcfg.backend == "mooncake" {
        if let Some(value) = kv.get("store_mode").and_then(Value::as_str) {
            kcfg.store_mode = value.to_string();
        }
        if !["", "embedded", "standalone"].contains(&kcfg.store_mode.as_str()) {
            kcfg.store_mode = "embedded".to_string();
        }
        for (target, key) in [
            (&mut kcfg.global_segment_size, "global_segment_size"),
            (&mut kcfg.local_buffer_size, "local_buffer_size"),
            (&mut kcfg.metadata_server, "metadata_server"),
            (&mut kcfg.protocol, "protocol"),
        ] {
            if let Some(value) = kv
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                *target = value.to_string();
            }
        }
        if let Some(value) = kv.get("device_name").and_then(Value::as_str) {
            kcfg.device_name = value.to_string();
        }
        if let Some(port) = kv.get("store_http_port").and_then(value_as_i64) {
            if port != 0 {
                kcfg.store_http_port = port;
            }
        }
    }
    Ok(())
}

fn parse_yuanrong(kcfg: &mut KVCacheStoreConfig, kv: &Map<String, Value>) -> ConfigResult<()> {
    let worker_port = kv.get("worker_port").ok_or_else(|| {
        ConfigError::parse("kv_cache_store_config.worker_port is required for the yuanrong backend")
    })?;
    kcfg.worker_port = positive_int(worker_port, "worker_port", Some(65535))?;
    let shared_memory = kv.get("shared_memory_size_mb").ok_or_else(|| {
        ConfigError::parse(
            "kv_cache_store_config.shared_memory_size_mb is required for the yuanrong backend",
        )
    })?;
    kcfg.shared_memory_size_mb = positive_int(shared_memory, "shared_memory_size_mb", None)?;
    let config_etcd_address = kv.get("etcd_address").and_then(Value::as_str).unwrap_or("");
    let etcd_address = if std::env::var("ETCD_ADDRESS").is_ok_and(|value| !value.trim().is_empty())
    {
        std::env::var("ETCD_ADDRESS")
            .unwrap_or_default()
            .trim()
            .to_string()
    } else {
        config_etcd_address.trim().to_string()
    };
    kcfg.etcd_address = validate_yuanrong_etcd_address(&etcd_address)?;
    if kv.contains_key("worker_args") {
        return Err(ConfigError::parse(
            "kv_cache_store_config.worker_args is unsupported; use worker_launcher.worker_args",
        ));
    }
    let launcher = kv
        .get("worker_launcher")
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let launcher = launcher.as_object().ok_or_else(|| {
        ConfigError::parse("kv_cache_store_config.worker_launcher must be an object")
    })?;
    let unknown: Vec<&String> = launcher
        .keys()
        .filter(|key| !["start_args", "worker_args"].contains(&key.as_str()))
        .collect();
    if !unknown.is_empty() {
        return Err(ConfigError::parse(
            "kv_cache_store_config.worker_launcher contains unsupported fields",
        ));
    }
    kcfg.worker_launcher.start_args = validate_yuanrong_args(
        launcher.get("start_args"),
        "kv_cache_store_config.worker_launcher.start_args",
    )?;
    kcfg.worker_launcher.worker_args = validate_yuanrong_args(
        launcher.get("worker_args"),
        "kv_cache_store_config.worker_launcher.worker_args",
    )?;
    Ok(())
}

fn positive_int(value: &Value, field_name: &str, maximum: Option<i64>) -> ConfigResult<i64> {
    let range_description = maximum.map_or_else(
        || "a positive integer".to_string(),
        |maximum| format!("between 1 and {maximum}"),
    );
    let message = format!("kv_cache_store_config.{field_name} must be {range_description}");
    if value.is_boolean() || value.as_f64().is_some_and(|float| float.fract() != 0.0) {
        return Err(ConfigError::parse(message));
    }
    let parsed = value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        .ok_or_else(|| ConfigError::parse(message.clone()))?;
    if parsed <= 0 || maximum.is_some_and(|maximum| parsed > maximum) {
        return Err(ConfigError::parse(message));
    }
    Ok(parsed)
}

fn validate_yuanrong_etcd_address(address: &str) -> ConfigResult<String> {
    const MESSAGE: &str =
        "kv_cache_store_config.etcd_address or ETCD_ADDRESS must contain valid host:port endpoints";
    let address = address.trim();
    if address.is_empty() {
        return Err(ConfigError::parse(MESSAGE));
    }
    for endpoint in address.split(',') {
        let Some((host, port)) = endpoint.rsplit_once(':') else {
            return Err(ConfigError::parse(MESSAGE));
        };
        let port_ok = !port.is_empty()
            && port.len() <= 5
            && port.chars().all(|ch| ch.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|port| port >= 1);
        if !port_ok || host.is_empty() {
            return Err(ConfigError::parse(MESSAGE));
        }
        let host_ok = if let Some(inner) = host
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            inner.parse::<std::net::Ipv6Addr>().is_ok()
        } else if host.chars().all(|ch| ch.is_ascii_digit() || ch == '.') {
            crate::ip::parse_ipv4(host).is_some()
        } else {
            host.len() <= 253
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && label
                            .chars()
                            .next()
                            .is_some_and(|ch| ch.is_ascii_alphanumeric())
                        && label
                            .chars()
                            .last()
                            .is_some_and(|ch| ch.is_ascii_alphanumeric())
                        && label
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
                })
        };
        if !host_ok {
            return Err(ConfigError::parse(MESSAGE));
        }
    }
    Ok(address.to_string())
}

const YUANRONG_RESERVED_ARGS: [&str; 4] = [
    "w",
    "worker_address",
    "etcd_address",
    "shared_memory_size_mb",
];

fn validate_yuanrong_args(
    value: Option<&Value>,
    field_name: &str,
) -> ConfigResult<Vec<Map<String, Value>>> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items.clone(),
        Some(_) => {
            return Err(ConfigError::parse(format!("{field_name} must be an array")));
        }
    };
    let mut validated = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            return Err(ConfigError::parse(format!(
                "{field_name}[{index}] must be an object containing exactly one argument"
            )));
        };
        if object.len() != 1 {
            return Err(ConfigError::parse(format!(
                "{field_name}[{index}] must be an object containing exactly one argument"
            )));
        }
        let (name, arg_value) = object.iter().next().expect("one key");
        if name.is_empty() || name.starts_with('-') || name.chars().any(char::is_whitespace) {
            return Err(ConfigError::parse(format!(
                "{field_name}[{index}] has invalid argument name '{name}'"
            )));
        }
        if YUANRONG_RESERVED_ARGS.contains(&name.as_str()) {
            return Err(ConfigError::parse(format!(
                "{field_name}[{index}] contains Motor-managed argument '{name}'"
            )));
        }
        if !(arg_value.is_null()
            || arg_value.is_string()
            || arg_value.is_boolean()
            || arg_value.is_number())
        {
            return Err(ConfigError::parse(format!(
                "{field_name}[{index}] value must be a scalar or null"
            )));
        }
        let mut validated_arg = Map::new();
        validated_arg.insert(name.clone(), arg_value.clone());
        validated.push(validated_arg);
    }
    Ok(validated)
}
