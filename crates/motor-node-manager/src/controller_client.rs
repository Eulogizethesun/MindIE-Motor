// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! NodeManager -> Controller HTTP client
//! (`motor/node_manager/api_client/controller_api_client.py`).
//!
//! The transport is a port so the acceptance rules (what counts as an accepted
//! report) and the heartbeat retry schedule are testable without a Controller.

use std::time::Duration;

use motor_config::controller::ControllerConfig;
use motor_config::node_manager::NodeManagerConfig;
use motor_types::{HeartbeatMsg, RegisterMsg, ReregisterMsg};
use serde_json::{json, Value};

use crate::daemon::FaultReporter;

/// Heartbeat retry back-off between attempts (seconds).
pub const HEARTBEAT_RETRY_DELAYS: [u64; 2] = [1, 2];

/// Controller HTTP port.
pub trait ControllerTransport {
    /// POST a JSON body and return the decoded JSON response.
    ///
    /// # Errors
    /// Transport errors, non-2xx responses and non-JSON bodies.
    fn post_json(&mut self, path: &str, body: &Value) -> Result<Value, String>;

    /// Discard any cached connection (heartbeat failure path).
    fn reset(&mut self) {}
}

/// Production transport over [`motor_rt::http::SafeHttpsClient`].
pub struct HttpControllerTransport {
    address: String,
    tls_config: motor_config::tls_config::TlsConfig,
    mode: motor_rt::http::ConnectionMode,
    timeout: Duration,
}

impl HttpControllerTransport {
    /// Build the transport from `controller_api_dns:controller_api_port` and
    /// the NodeManager management TLS material.
    #[must_use]
    pub fn from_configs(
        controller: &ControllerConfig,
        node_manager: &NodeManagerConfig,
        mode: motor_rt::http::ConnectionMode,
        timeout: Duration,
    ) -> Self {
        let host = controller
            .api_config
            .controller_api_dns
            .clone()
            .unwrap_or_else(|| controller.api_config.controller_api_host.clone());
        Self {
            address: format!("{host}:{}", controller.api_config.controller_api_port),
            tls_config: node_manager.mgmt_tls_config.clone(),
            mode,
            timeout,
        }
    }

    fn connect(&self) -> Result<motor_rt::http::SafeHttpsClient, String> {
        let tls = if self.tls_config.enable_tls {
            motor_rt::tls::build_tls_material(&self.tls_config)
                .map_err(|error| error.to_string())?
        } else {
            None
        };
        let protocol = if tls.is_some() { "https" } else { "http" };
        motor_rt::http::SafeHttpsClient::new(&self.address, protocol, tls, self.mode, self.timeout)
            .map_err(|error| error.to_string())
    }
}

impl ControllerTransport for HttpControllerTransport {
    fn post_json(&mut self, path: &str, body: &Value) -> Result<Value, String> {
        self.connect()?
            .post(path, body)
            .map_err(|error| error.to_string())
    }
}

/// Controller client with the frozen acceptance/retry rules.
pub struct ControllerClient<T: ControllerTransport> {
    transport: T,
    retry_delays: Vec<Duration>,
}

impl<T: ControllerTransport> ControllerClient<T> {
    /// Build a client with the production retry schedule (1s, 2s).
    #[must_use]
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            retry_delays: HEARTBEAT_RETRY_DELAYS
                .iter()
                .map(|seconds| Duration::from_secs(*seconds))
                .collect(),
        }
    }

    /// Override the heartbeat retry schedule (tests use an empty vector).
    #[must_use]
    pub fn with_retry_delays(mut self, delays: Vec<Duration>) -> Self {
        self.retry_delays = delays;
        self
    }

    /// `/controller/register`.
    ///
    /// Returns `true` when the response is a JSON object without an `error`
    /// member (Python `register`).
    pub fn register(&mut self, message: &RegisterMsg) -> bool {
        let body = match serde_json::to_value(message) {
            Ok(value) => value,
            Err(_) => return false,
        };
        match self.transport.post_json("/controller/register", &body) {
            Ok(Value::Object(map)) => !matches!(map.get("error"), Some(error) if is_truthy(error)),
            _ => false,
        }
    }

    /// `/controller/reregister`.
    ///
    /// Any successful transport round-trip counts as success (Python ignores
    /// the response body for re-registration).
    pub fn reregister(&mut self, message: &ReregisterMsg) -> bool {
        let Ok(body) = serde_json::to_value(message) else {
            return false;
        };
        self.transport
            .post_json("/controller/reregister", &body)
            .is_ok()
    }

    /// `/controller/heartbeat` with the frozen retry schedule.
    ///
    /// # Errors
    /// Returns the last transport error after every attempt failed. A caller
    /// that sees `"503"` in the text must re-register (Controller restarted).
    pub fn report_heartbeat(&mut self, message: &HeartbeatMsg) -> Result<(), String> {
        let body = serde_json::to_value(message).map_err(|error| error.to_string())?;
        let mut last_error = String::new();
        for attempt in 0..=self.retry_delays.len() {
            match self.transport.post_json("/controller/heartbeat", &body) {
                Ok(_) => return Ok(()),
                Err(error) => {
                    last_error = error;
                    self.transport.reset();
                }
            }
            if let Some(delay) = self.retry_delays.get(attempt) {
                if !delay.is_zero() {
                    std::thread::sleep(*delay);
                }
            }
        }
        Err(last_error)
    }

    /// `/controller/report_software_fault`.
    ///
    /// `true` only when the Controller response carries `data.accepted == true`.
    pub fn report_software_fault(&mut self, fault_data: &Value) -> bool {
        match self
            .transport
            .post_json("/controller/report_software_fault", fault_data)
        {
            Ok(Value::Object(response)) => response
                .get("data")
                .and_then(Value::as_object)
                .and_then(|data| data.get("accepted"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            _ => false,
        }
    }
}

impl<T: ControllerTransport> FaultReporter for ControllerClient<T> {
    fn report_software_fault(&mut self, payload: &Value) -> bool {
        Self::report_software_fault(self, payload)
    }
}

/// Whether a heartbeat failure means "Controller restarted, re-register".
#[must_use]
pub fn is_controller_restarted_error(error: &str) -> bool {
    error.contains("503")
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Convenience payload helper matching the daemon's fault shape.
#[must_use]
pub fn software_fault_payload(
    endpoint_id: i64,
    exception_message: &str,
    pod_ip: &str,
    node_manager_port: i64,
    instance_id: i64,
) -> Value {
    json!({
        "exception_type": "EngineDeadError",
        "exception_message": exception_message,
        "engine_id": endpoint_id,
        "engine_status": 1,
        "pod_ip": pod_ip,
        "node_manager_port": node_manager_port.to_string(),
        "instance_id": instance_id,
    })
}
