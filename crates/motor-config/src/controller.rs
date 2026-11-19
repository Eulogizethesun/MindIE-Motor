// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `ControllerConfig` (`motor/config/controller.py`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config_utils::{
    apply_standby_persistence, raise_if_config_errors, update_tls_config, ETCD_TLS_CONFIG,
    GRPC_TLS_CONFIG, MGMT_TLS_CONFIG, MOTOR_DEPLOY_CONFIG, OBSERVABILITY_TLS_CONFIG,
};
use crate::error::{ConfigError, ConfigResult};
use crate::etcd_config::EtcdConfig;
use crate::logging_config::LoggingConfig;
use crate::port_allocator_config::PortAllocatorConfig;
use crate::standby_config::StandbyConfig;
use crate::tls_config::TlsConfig;

/// Controller API endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiConfig {
    pub controller_api_host: String,
    pub controller_api_dns: Option<String>,
    pub controller_api_port: i64,
    pub observability_api_port: i64,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            controller_api_host: crate::env::pod_ip().unwrap_or_else(|| "127.0.0.1".to_string()),
            controller_api_dns: Some(crate::env::controller_service()),
            controller_api_port: 1026,
            observability_api_port: 1027,
        }
    }
}

/// Observability switches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ObservabilityConfig {
    pub observability_enable: bool,
    pub metrics_ttl: i64,
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            observability_enable: false,
            metrics_ttl: 5,
        }
    }
}

/// Instance manager timing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstanceConfig {
    pub instance_assemble_timeout: i64,
    pub instance_assembler_check_interval: i64,
    pub instance_assembler_cmd_send_interval: i64,
    pub instance_manager_check_interval: i64,
    pub instance_heartbeat_timeout: i64,
    pub instance_expired_timeout: i64,
    pub send_cmd_retry_times: i64,
}

impl Default for InstanceConfig {
    fn default() -> Self {
        Self {
            instance_assemble_timeout: 600,
            instance_assembler_check_interval: 30,
            instance_assembler_cmd_send_interval: 30,
            instance_manager_check_interval: 1,
            instance_heartbeat_timeout: 10,
            instance_expired_timeout: 1200,
            send_cmd_retry_times: 3,
        }
    }
}

/// Event pusher timing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventPusherConfig {
    pub event_consumer_sleep_interval: f64,
    pub coordinator_heartbeat_interval: f64,
    pub coordinator_set_sync_interval: i64,
}

impl Default for EventPusherConfig {
    fn default() -> Self {
        Self {
            event_consumer_sleep_interval: 1.0,
            coordinator_heartbeat_interval: 10.0,
            coordinator_set_sync_interval: 300,
        }
    }
}

/// DP scale-down timing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DpScaleDownConfig {
    pub request_timeout_sec: f64,
    pub poll_interval_sec: f64,
    pub execution_deadline_sec: f64,
}

impl Default for DpScaleDownConfig {
    fn default() -> Self {
        Self {
            request_timeout_sec: 11.0,
            poll_interval_sec: 1.0,
            execution_deadline_sec: 30.0,
        }
    }
}

/// Fault-tolerance switches and timing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FaultToleranceConfig {
    pub enable_fault_tolerance: bool,
    pub strategy_center_check_interval: i64,
    pub configmap_namespace: String,
    pub configmap_prefix: String,
    pub k8s_cert_path: String,
    pub enable_scale_p2d: bool,
    pub enable_token_reinference: bool,
    pub scale_p2d_d_instance_reinit_wait_timeout: i64,
    pub enable_dp_scale_down: bool,
    pub enable_dp_scale_up: bool,
    pub dp_scale_down_config: DpScaleDownConfig,
    pub fault_collection_timeout_seconds: f64,
    pub hardware_ft_correlation_window_sec: f64,
    pub enable_engine_relaunch: bool,
    pub engine_relaunch_complete_timeout_sec: i64,
    pub engine_relaunch_poll_interval_sec: f64,
    pub engine_relaunch_dispatch_retries: i64,
    pub engine_relaunch_nm_unreachable_threshold: i64,
}

impl Default for FaultToleranceConfig {
    fn default() -> Self {
        Self {
            enable_fault_tolerance: true,
            strategy_center_check_interval: 10,
            configmap_namespace: "kube-system".to_string(),
            configmap_prefix: "mindx-dl-deviceinfo-".to_string(),
            k8s_cert_path: String::new(),
            enable_scale_p2d: true,
            enable_token_reinference: true,
            scale_p2d_d_instance_reinit_wait_timeout: 60,
            enable_dp_scale_down: false,
            enable_dp_scale_up: false,
            dp_scale_down_config: DpScaleDownConfig::default(),
            fault_collection_timeout_seconds: 60.0,
            hardware_ft_correlation_window_sec: 5.0,
            enable_engine_relaunch: true,
            engine_relaunch_complete_timeout_sec: 600,
            engine_relaunch_poll_interval_sec: 5.0,
            engine_relaunch_dispatch_retries: 3,
            engine_relaunch_nm_unreachable_threshold: 3,
        }
    }
}

/// Root Controller configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControllerConfig {
    pub logging_config: LoggingConfig,
    pub api_config: ApiConfig,
    pub mgmt_tls_config: TlsConfig,
    pub etcd_tls_config: TlsConfig,
    pub grpc_tls_config: TlsConfig,
    pub observability_tls_config: TlsConfig,
    pub instance_config: InstanceConfig,
    pub event_config: EventPusherConfig,
    pub fault_tolerance_config: FaultToleranceConfig,
    pub observability_config: ObservabilityConfig,
    pub standby_config: StandbyConfig,
    pub etcd_config: EtcdConfig,
    pub port_allocator_config: PortAllocatorConfig,
    pub daemon_loop_interval: f64,
    pub precision_auto_recovery_enabled: bool,
    pub hardware_type: String,
    #[serde(skip)]
    pub config_path: Option<String>,
    #[serde(skip)]
    pub last_modified: Option<f64>,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            logging_config: LoggingConfig::default(),
            api_config: ApiConfig::default(),
            mgmt_tls_config: TlsConfig::default(),
            etcd_tls_config: TlsConfig::default(),
            grpc_tls_config: TlsConfig::default(),
            observability_tls_config: TlsConfig::default(),
            instance_config: InstanceConfig::default(),
            event_config: EventPusherConfig::default(),
            fault_tolerance_config: FaultToleranceConfig::default(),
            observability_config: ObservabilityConfig::default(),
            standby_config: StandbyConfig::default(),
            etcd_config: EtcdConfig::default(),
            port_allocator_config: PortAllocatorConfig::default(),
            daemon_loop_interval: 5.0,
            precision_auto_recovery_enabled: false,
            hardware_type: String::new(),
            config_path: None,
            last_modified: None,
        }
    }
}

impl ControllerConfig {
    /// Python `ControllerConfig()` construction: defaults plus the
    /// `init_motor_config` side effects (master-lock prefix, ETCD persistence).
    #[must_use]
    pub fn new_default() -> Self {
        let mut config = Self::default();
        crate::config_utils::refresh_master_lock_key(&mut config.standby_config, "controller");
        apply_standby_persistence(&config.standby_config, &mut config.etcd_config);
        config
    }

    /// Python `ControllerConfig.from_json` on an already-parsed config object.
    ///
    /// Unknown keys are ignored (`hasattr`-style update); a known key with a
    /// wrong type is a parse error.
    ///
    /// # Errors
    /// Returns the collected validation messages, or a parse error.
    pub fn from_json_value(raw: &Value) -> ConfigResult<Self> {
        let raw_map = raw.as_object().cloned().unwrap_or_default();
        let mut config = Self::default();
        let mut section = match raw_map.get("motor_controller_config") {
            Some(Value::Object(map)) => map.clone(),
            _ => raw_map.clone(),
        };
        let mut hardware_type = raw_map
            .get(MOTOR_DEPLOY_CONFIG)
            .and_then(Value::as_object)
            .and_then(|deploy| deploy.get("hardware_type"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_default();
        if let Some(value) = section.get("hardware_type").and_then(Value::as_str) {
            hardware_type = value.to_string();
        }
        update_tls_config(
            &[
                MGMT_TLS_CONFIG,
                ETCD_TLS_CONFIG,
                GRPC_TLS_CONFIG,
                OBSERVABILITY_TLS_CONFIG,
            ],
            &mut section,
            raw,
        );
        config = merge_controller(config, &section)?;
        // Python prefixes the lock key during construction; a user-supplied key
        // (applied afterwards) wins and is never prefixed.
        let user_lock_key = section
            .get("standby_config")
            .and_then(Value::as_object)
            .is_some_and(|standby| standby.contains_key("master_lock_key"));
        if !user_lock_key {
            crate::config_utils::refresh_master_lock_key(&mut config.standby_config, "controller");
        }
        if !hardware_type.is_empty() {
            config.hardware_type = hardware_type;
        } else if let Some(value) = section.get("hardware_type").and_then(Value::as_str) {
            config.hardware_type = value.to_string();
        }
        apply_standby_persistence(&config.standby_config, &mut config.etcd_config);
        config.validate()?;
        Ok(config)
    }

    /// Python `validate_config`.
    ///
    /// # Errors
    /// Returns every collected validation message.
    pub fn validate(&self) -> ConfigResult<()> {
        let mut errors = Vec::new();
        let valid_levels = ["DEBUG", "INFO", "WARNING", "ERROR"];
        if !valid_levels.contains(&self.logging_config.log_level.to_ascii_uppercase().as_str()) {
            errors.push("log_level must be one of: DEBUG, INFO, WARNING, ERROR".to_string());
        }
        if self.logging_config.log_max_line_length <= 0 {
            errors.push("log_max_line_length must be greater than 0".to_string());
        }
        if !(1..=65535).contains(&self.api_config.controller_api_port) {
            errors.push("controller_api_port must be in range 1-65535".to_string());
        }
        let instance = &self.instance_config;
        for (name, value) in [
            (
                "instance_assemble_timeout",
                instance.instance_assemble_timeout,
            ),
            (
                "instance_heartbeat_timeout",
                instance.instance_heartbeat_timeout,
            ),
            (
                "instance_expired_timeout",
                instance.instance_expired_timeout,
            ),
            (
                "instance_assembler_check_interval",
                instance.instance_assembler_check_interval,
            ),
            (
                "instance_manager_check_interval",
                instance.instance_manager_check_interval,
            ),
        ] {
            if value <= 0 {
                errors.push(format!("{name} must be greater than 0"));
            }
        }
        if instance.send_cmd_retry_times < 0 {
            errors.push("send_cmd_retry_times cannot be negative".to_string());
        }
        if self.event_config.event_consumer_sleep_interval <= 0.0 {
            errors.push("event_consumer_sleep_interval must be greater than 0".to_string());
        }
        if self.event_config.coordinator_heartbeat_interval <= 0.0 {
            errors.push("coordinator_heartbeat_interval must be greater than 0".to_string());
        }
        let ft = &self.fault_tolerance_config;
        if ft.strategy_center_check_interval <= 0 {
            errors.push("strategy_center_check_interval must be greater than 0".to_string());
        }
        if !(1..=600).contains(&ft.scale_p2d_d_instance_reinit_wait_timeout) {
            errors.push(
                "scale_p2d_d_instance_reinit_wait_timeout must be in range 1-600".to_string(),
            );
        }
        if !(60..=3600).contains(&ft.engine_relaunch_complete_timeout_sec) {
            errors
                .push("engine_relaunch_complete_timeout_sec must be in range 60-3600".to_string());
        }
        if !(1.0..=60.0).contains(&ft.engine_relaunch_poll_interval_sec) {
            errors.push("engine_relaunch_poll_interval_sec must be in range 1-60".to_string());
        }
        if !(0..=10).contains(&ft.engine_relaunch_dispatch_retries) {
            errors.push("engine_relaunch_dispatch_retries must be in range 0-10".to_string());
        }
        if !(1..=10).contains(&ft.engine_relaunch_nm_unreachable_threshold) {
            errors
                .push("engine_relaunch_nm_unreachable_threshold must be in range 1-10".to_string());
        }
        let scale_down = &ft.dp_scale_down_config;
        if scale_down.request_timeout_sec <= 0.0 || scale_down.request_timeout_sec > 60.0 {
            errors.push(
                "dp_scale_down_config.request_timeout_sec must be in range (0, 60]".to_string(),
            );
        }
        if scale_down.poll_interval_sec <= 0.0 || scale_down.poll_interval_sec > 60.0 {
            errors.push(
                "dp_scale_down_config.poll_interval_sec must be in range (0, 60]".to_string(),
            );
        }
        if !(1.0..=600.0).contains(&scale_down.execution_deadline_sec) {
            errors.push(
                "dp_scale_down_config.execution_deadline_sec must be in range 1-600".to_string(),
            );
        }
        if ft.fault_collection_timeout_seconds <= 0.0 || ft.fault_collection_timeout_seconds > 600.0
        {
            errors.push("fault_collection_timeout_seconds must be in range (0, 600]".to_string());
        }
        if ft.hardware_ft_correlation_window_sec <= 0.0
            || ft.hardware_ft_correlation_window_sec > 60.0
        {
            errors.push("hardware_ft_correlation_window_sec must be in range (0, 60]".to_string());
        }
        if self.standby_config.master_standby_check_interval <= 0 {
            errors.push("master_standby_check_interval must be greater than 0".to_string());
        }
        if self.daemon_loop_interval <= 0.0 {
            errors.push("daemon_loop_interval must be greater than 0".to_string());
        }
        if !(1..=65535).contains(&self.etcd_config.etcd_port) {
            errors.push("etcd_port must be in range 1-65535".to_string());
        }
        if self.etcd_config.etcd_timeout <= 0 {
            errors.push("etcd_timeout must be greater than 0".to_string());
        }
        if !(1..=65535).contains(&self.api_config.observability_api_port) {
            errors.push("observability_api_port must be in range 1-65535".to_string());
        }
        raise_if_config_errors(errors).map_or(Ok(()), Err)
    }

    /// Public configuration surface (`to_dict` pops internal fields).
    ///
    /// # Errors
    /// Serialization cannot fail for this shape.
    pub fn to_json_value(&self) -> ConfigResult<Value> {
        serde_json::to_value(self).map_err(|error| ConfigError::parse(error.to_string()))
    }
}

macro_rules! merge_section {
    ($config:expr, $section:expr, $key:expr, $field:ident) => {
        if let Some(value) = $section.get($key) {
            $config.$field = serde_json::from_value(value.clone())
                .map_err(|error| ConfigError::parse(error.to_string()))?;
        }
    };
}

fn merge_controller(
    mut config: ControllerConfig,
    section: &serde_json::Map<String, Value>,
) -> ConfigResult<ControllerConfig> {
    merge_section!(config, section, "logging_config", logging_config);
    merge_section!(config, section, "api_config", api_config);
    merge_section!(config, section, "mgmt_tls_config", mgmt_tls_config);
    merge_section!(config, section, "etcd_tls_config", etcd_tls_config);
    merge_section!(config, section, "grpc_tls_config", grpc_tls_config);
    merge_section!(
        config,
        section,
        "observability_tls_config",
        observability_tls_config
    );
    merge_section!(config, section, "instance_config", instance_config);
    merge_section!(config, section, "event_config", event_config);
    merge_section!(
        config,
        section,
        "fault_tolerance_config",
        fault_tolerance_config
    );
    merge_section!(
        config,
        section,
        "observability_config",
        observability_config
    );
    merge_section!(config, section, "standby_config", standby_config);
    merge_section!(config, section, "etcd_config", etcd_config);
    merge_section!(
        config,
        section,
        "port_allocator_config",
        port_allocator_config
    );
    if let Some(value) = section.get("precision_auto_recovery_enabled") {
        config.precision_auto_recovery_enabled = value
            .as_bool()
            .ok_or_else(|| ConfigError::parse("precision_auto_recovery_enabled must be a bool"))?;
    }
    if let Some(value) = section.get("daemon_loop_interval") {
        config.daemon_loop_interval = value
            .as_f64()
            .ok_or_else(|| ConfigError::parse("daemon_loop_interval must be a number"))?;
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_match_python_shape() {
        let config = ControllerConfig::default();
        let value = config.to_json_value().expect("serialize");
        assert_eq!(value["api_config"]["controller_api_port"], 1026);
        assert_eq!(
            value["etcd_config"]["etcd_host"],
            "etcd.default.svc.cluster.local"
        );
        assert_eq!(value["daemon_loop_interval"], 5.0);
        assert!(value.get("config_path").is_none());
    }

    #[test]
    fn unknown_keys_are_ignored_and_known_keys_applied() {
        let raw = json!({
            "motor_controller_config": {
                "unknown_section": {"x": 1},
                "daemon_loop_interval": 2.5
            }
        });
        let config = ControllerConfig::from_json_value(&raw).expect("load");
        assert_eq!(config.daemon_loop_interval, 2.5);
    }

    #[test]
    fn invalid_range_is_rejected_with_python_message() {
        let raw =
            json!({"motor_controller_config": {"api_config": {"controller_api_port": 70000}}});
        let error = ControllerConfig::from_json_value(&raw).expect_err("reject");
        assert!(error
            .to_string()
            .contains("controller_api_port must be in range 1-65535"));
        assert_eq!(error.category(), crate::error::ErrorCategory::Range);
    }
}
