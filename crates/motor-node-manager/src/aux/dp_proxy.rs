// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! DP scale-down proxy glue
//! (`motor/node_manager/api_server/node_manager_api.py` FT routes).
//!
//! The management API (p6) validates the HTTP body and status codes. This
//! module owns the NodeManager-side policy: the proxy-enable gate, the DP store
//! port resolution, and the binding of the engine FT manager to the daemon
//! transaction guard/finalize callbacks.

use std::time::Instant;

use serde_json::{json, Map, Value};

use super::engine_ft::{EngineFtManager, EngineFtProbe, FaultSink, FtFinalize, FtGuard};

/// Gate and port policy for the DP scale-down proxy routes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DpProxySettings {
    /// `fault_tolerance_config.enable_dp_scale_down_proxy`.
    pub enabled: bool,
    /// `basic_config.parallel_config.dp_master_port`.
    pub dp_store_port: i64,
    /// `basic_config.coord_store_port`; only forwarded on the scale-up path.
    pub coord_store_port: Option<i64>,
}

impl DpProxySettings {
    /// Reject every proxy route when the feature is disabled.
    ///
    /// # Errors
    /// Returns the Python 404 detail text.
    pub fn require_enabled(&self) -> Result<(), String> {
        if self.enabled {
            Ok(())
        } else {
            Err("DP scale-down proxy is disabled".to_string())
        }
    }
}

/// Engine FT proxy bound to its HTTP probe, Controller sink and daemon
/// callbacks. `bin/motor-node-manager` wires one instance under `--features aux`.
pub struct DpProxy<P: EngineFtProbe, G: FtGuard, F: FtFinalize, S: FaultSink> {
    /// Engine FT manager state.
    pub manager: EngineFtManager,
    /// Engine HTTP port.
    pub probe: P,
    /// Daemon guard callback.
    pub guard: G,
    /// Daemon finalize callback.
    pub finalize: F,
    /// Controller fault sink.
    pub sink: S,
    /// Route policy.
    pub settings: DpProxySettings,
}

impl<P: EngineFtProbe, G: FtGuard, F: FtFinalize, S: FaultSink> DpProxy<P, G, F, S> {
    /// Query selected ranks and return the JSON object keyed by rank.
    ///
    /// # Errors
    /// Returns the proxy-disabled error or an endpoint selection error.
    pub fn status(&mut self, endpoint_ids: &[i64], now: Instant) -> Result<Value, String> {
        self.settings.require_enabled()?;
        let snapshot = self
            .manager
            .query(endpoint_ids, &mut self.probe, &mut self.sink, now)?;
        let mut object = Map::new();
        for (endpoint_id, entry) in snapshot {
            object.insert(endpoint_id.to_string(), entry);
        }
        Ok(Value::Object(object))
    }

    /// Apply one FT instruction with NodeManager-side port resolution.
    ///
    /// # Errors
    /// Returns the proxy-disabled error or the engine FT apply error.
    pub fn apply(
        &mut self,
        endpoint_ids: &[i64],
        instruction: &str,
        params: &Map<String, Value>,
        request_id: &str,
    ) -> Result<(), String> {
        self.settings.require_enabled()?;
        self.manager.apply(
            endpoint_ids,
            instruction,
            params,
            request_id,
            super::engine_ft::ApplyPorts {
                dp_store_port: self.settings.dp_store_port,
                coord_store_port: self.settings.coord_store_port,
            },
            &mut self.probe,
        )
    }

    /// Freeze local suicide before the Controller starts the transaction.
    ///
    /// # Errors
    /// Returns the proxy-disabled error or guard validation/conflict errors.
    pub fn guard(
        &mut self,
        request_id: Option<&str>,
        lease_sec: Option<f64>,
    ) -> Result<(), String> {
        self.settings.require_enabled()?;
        let request_id =
            request_id.ok_or_else(|| "guard request_id must be a non-empty string".to_string())?;
        let lease_sec =
            lease_sec.ok_or_else(|| "guard lease_sec must be in range (0, 300]".to_string())?;
        self.manager.guard(request_id, lease_sec, &mut self.guard)
    }

    /// Commit local retired ranks, or abort the local guard.
    ///
    /// # Errors
    /// Returns the proxy-disabled error or finalize validation/ownership errors.
    pub fn finalize(
        &mut self,
        request_id: Option<&str>,
        retired_endpoint_ids: &[i64],
        commit: bool,
        dp_master_rank: Option<i64>,
    ) -> Result<(), String> {
        self.settings.require_enabled()?;
        let request_id = request_id
            .ok_or_else(|| "finalize request_id must be a non-empty string".to_string())?;
        self.manager.finalize(
            request_id,
            retired_endpoint_ids,
            commit,
            dp_master_rank,
            &mut self.finalize,
        )
    }

    /// Response body for the guard route.
    #[must_use]
    pub fn guard_response() -> Value {
        json!({ "status": "guarded" })
    }

    /// Response body for the finalize route.
    #[must_use]
    pub fn finalize_response(commit: bool) -> Value {
        json!({ "status": if commit { "committed" } else { "aborted" } })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aux::engine_ft::{
        EngineFtConfig, EngineFtEntry, EngineFtProbe, EngineStatus, FtProbeError,
    };
    use motor_types::Endpoint;
    use std::time::Duration;

    fn endpoint(id: i64) -> Endpoint {
        Endpoint {
            id,
            ip: "127.0.0.1".to_string(),
            business_port: "8000".to_string(),
            bootstrap_port: None,
            kv_events_port: None,
            kv_replay_port: None,
            status: Default::default(),
            device_infos: Vec::new(),
            hb_timestamp: 0.0,
            workload: Default::default(),
            headless: false,
            engine_rank: None,
        }
    }

    fn settings(enabled: bool) -> DpProxySettings {
        DpProxySettings {
            enabled,
            dp_store_port: 6000,
            coord_store_port: Some(7000),
        }
    }

    struct Probe {
        calls: Vec<String>,
    }
    impl EngineFtProbe for Probe {
        fn query(
            &mut self,
            endpoint: &Endpoint,
            _timeout: Duration,
        ) -> Result<EngineFtEntry, FtProbeError> {
            self.calls.push(format!("query:{}", endpoint.id));
            Ok(EngineFtEntry {
                id: endpoint.id,
                status: EngineStatus::Healthy,
                raw: json!({"id": endpoint.id, "status": "healthy"}),
            })
        }
        fn apply(
            &mut self,
            endpoint: &Endpoint,
            instruction: &str,
            _params: &Map<String, Value>,
            _request_id: &str,
            _timeout: Duration,
        ) -> Result<(), String> {
            self.calls
                .push(format!("apply:{instruction}:{}", endpoint.id));
            Ok(())
        }
    }

    struct Guard {
        calls: Vec<(String, f64)>,
    }
    impl FtGuard for Guard {
        fn guard(&mut self, request_id: &str, lease_seconds: f64) -> Result<(), String> {
            self.calls.push((request_id.to_string(), lease_seconds));
            Ok(())
        }
    }

    struct Finalize {
        calls: Vec<(String, Vec<i64>, bool, Option<i64>)>,
    }
    impl FtFinalize for Finalize {
        fn finalize(
            &mut self,
            request_id: &str,
            retired: &[i64],
            commit: bool,
            rank: Option<i64>,
        ) -> Result<(), String> {
            self.calls
                .push((request_id.to_string(), retired.to_vec(), commit, rank));
            Ok(())
        }
    }

    struct Sink {
        payloads: Vec<Value>,
    }
    impl FaultSink for Sink {
        fn report_software_fault(&mut self, payload: &Value) -> bool {
            self.payloads.push(payload.clone());
            true
        }
    }

    fn proxy(enabled: bool) -> DpProxy<Probe, Guard, Finalize, Sink> {
        let mut manager = EngineFtManager::new(EngineFtConfig {
            enabled: true,
            poll_interval_sec: 1.0,
            poll_timeout_sec: 5.0,
            max_poll_failures: 3,
            max_consecutive_404: 3,
            unsupported_reprobe_interval_sec: 60.0,
            enable_dp_scale_up: true,
            pod_ip: "10.0.0.1".to_string(),
            node_manager_port: 1026,
        });
        manager.start(&[endpoint(0), endpoint(1)], Some(9));
        DpProxy {
            manager,
            probe: Probe { calls: Vec::new() },
            guard: Guard { calls: Vec::new() },
            finalize: Finalize { calls: Vec::new() },
            sink: Sink {
                payloads: Vec::new(),
            },
            settings: settings(enabled),
        }
    }

    #[test]
    fn disabled_proxy_rejects_every_route() {
        let mut proxy = proxy(false);
        let now = Instant::now();
        assert_eq!(
            proxy.status(&[0], now),
            Err("DP scale-down proxy is disabled".to_string())
        );
        assert_eq!(
            proxy.apply(&[0], "retry", &Map::new(), "r"),
            Err("DP scale-down proxy is disabled".to_string())
        );
        assert_eq!(
            proxy.guard(Some("r"), Some(10.0)),
            Err("DP scale-down proxy is disabled".to_string())
        );
        assert_eq!(
            proxy.finalize(Some("r"), &[], false, None),
            Err("DP scale-down proxy is disabled".to_string())
        );
        assert!(proxy.probe.calls.is_empty());
        assert!(proxy.sink.payloads.is_empty());
    }

    #[test]
    fn status_returns_a_json_object_keyed_by_rank() {
        let mut proxy = proxy(true);
        let value = proxy.status(&[0, 1], Instant::now()).expect("status");
        assert_eq!(value["0"]["status"], "healthy");
        assert_eq!(value["1"]["status"], "healthy");
        assert_eq!(proxy.probe.calls, vec!["query:0", "query:1"]);
    }

    #[test]
    fn apply_and_transaction_routes_forward_to_the_ports() {
        let mut proxy = proxy(true);
        let params = json!({"dp_master_rank": 1}).as_object().cloned().unwrap();
        proxy
            .apply(&[0], "scale_down", &params, "req-a")
            .expect("apply");
        assert_eq!(proxy.probe.calls, vec!["apply:scale_down:0"]);
        proxy.guard(Some("req-a"), Some(120.0)).expect("guard");
        assert_eq!(proxy.guard.calls, vec![("req-a".to_string(), 120.0)]);
        proxy
            .finalize(Some("req-a"), &[1], true, Some(0))
            .expect("finalize");
        assert_eq!(
            proxy.finalize.calls,
            vec![("req-a".to_string(), vec![1], true, Some(0))]
        );
        assert!(proxy.guard(None, Some(10.0)).is_err());
        assert!(proxy.guard(Some("req-a"), None).is_err());
        assert!(proxy.finalize(None, &[], false, None).is_err());
    }

    #[test]
    fn response_bodies_match_the_route_contract() {
        assert_eq!(
            DpProxy::<Probe, Guard, Finalize, Sink>::guard_response()["status"],
            "guarded"
        );
        assert_eq!(
            DpProxy::<Probe, Guard, Finalize, Sink>::finalize_response(true)["status"],
            "committed"
        );
        assert_eq!(
            DpProxy::<Probe, Guard, Finalize, Sink>::finalize_response(false)["status"],
            "aborted"
        );
    }
}
