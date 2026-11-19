// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p6 `--test api_contract`: the NodeManager management API contract
//! (status codes, JSON bodies, validation order) and the HTTP front end.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_node_manager::api_ready::ApiReadyGate;
use motor_node_manager::api_server::{handle_request, serve_http, ApiRequest, NodeManagerPorts};
use motor_node_manager::daemon::RestartError;
use motor_types::StartCmdMsg;
use serde_json::{json, Map, Value};

#[derive(Debug, Default)]
struct FakePorts {
    parse_ok: bool,
    pull_engine_error: bool,
    pull_kv_error: bool,
    stopped: bool,
    terminate_requested: bool,
    restart: Option<Result<(), RestartError>>,
    restore: bool,
    started_after: bool,
    normal: bool,
    recovering: bool,
    pause_targets: Vec<String>,
    paused: bool,
    resumed: bool,
    ft_enabled: bool,
    ft_status: Option<Result<Value, String>>,
    calls: Vec<String>,
}

impl NodeManagerPorts for FakePorts {
    fn parse_start_cmd(&mut self, _message: &StartCmdMsg) -> bool {
        self.calls.push("parse_start_cmd".to_string());
        self.parse_ok
    }

    fn pull_engine(&mut self, _message: &StartCmdMsg) -> Result<(), String> {
        self.calls.push("pull_engine".to_string());
        if self.pull_engine_error {
            Err("boom".to_string())
        } else {
            Ok(())
        }
    }

    fn pull_kv_store(&mut self) -> Result<(), String> {
        self.calls.push("pull_kv_store".to_string());
        if self.pull_kv_error {
            Err("boom".to_string())
        } else {
            Ok(())
        }
    }

    fn stop_daemon(&mut self) {
        self.calls.push("stop_daemon".to_string());
        self.stopped = true;
    }

    fn request_self_terminate(&mut self) {
        self.calls.push("request_self_terminate".to_string());
        self.terminate_requested = true;
    }

    fn restart_engine(&mut self, _instance_id: Option<i64>) -> Result<(), RestartError> {
        self.calls.push("restart_engine".to_string());
        self.restart.clone().unwrap_or(Ok(()))
    }

    fn abort_engine_restart(&mut self) {
        self.calls.push("abort_engine_restart".to_string());
    }

    fn snapshot_restore_in_progress(&self) -> bool {
        self.restore
    }

    fn pause_endpoints(&mut self) -> Vec<String> {
        self.paused = true;
        self.pause_targets.clone()
    }

    fn resume_endpoints(&mut self) {
        self.resumed = true;
    }

    fn endpoints_normal(&self) -> bool {
        self.normal
    }

    fn endpoints_recovering(&self) -> bool {
        self.recovering
    }

    fn started_after_restore(&self) -> bool {
        self.started_after
    }

    fn ft_proxy_enabled(&self) -> bool {
        self.ft_enabled
    }

    fn ft_status(&mut self, endpoint_ids: &[i64]) -> Result<Value, String> {
        self.calls.push(format!("ft_status:{endpoint_ids:?}"));
        self.ft_status
            .clone()
            .unwrap_or_else(|| Ok(json!({ "ok": true })))
    }

    fn ft_apply(
        &mut self,
        endpoint_ids: &[i64],
        instruction: &str,
        _params: &Map<String, Value>,
        _request_id: &str,
    ) -> Result<(), String> {
        self.calls
            .push(format!("ft_apply:{endpoint_ids:?}:{instruction}"));
        Ok(())
    }

    fn ft_guard(
        &mut self,
        _request_id: Option<&str>,
        _lease_sec: Option<f64>,
    ) -> Result<(), String> {
        self.calls.push("ft_guard".to_string());
        Ok(())
    }

    fn ft_finalize(
        &mut self,
        _request_id: Option<&str>,
        retired_endpoint_ids: &[i64],
        commit: bool,
        _dp_master_rank: Option<i64>,
    ) -> Result<(), String> {
        self.calls
            .push(format!("ft_finalize:{retired_endpoint_ids:?}:{commit}"));
        Ok(())
    }

    fn ft_kill_workers(&mut self, endpoint_ids: &[i64]) -> Result<Value, String> {
        self.calls.push(format!("ft_kill_workers:{endpoint_ids:?}"));
        Ok(json!({ "endpoint_ids": endpoint_ids, "killed_pids": [] }))
    }
}

fn request(method: &str, path: &str) -> ApiRequest {
    ApiRequest {
        method: method.to_string(),
        path: path.to_string(),
        query: BTreeMap::new(),
        body: None,
        body_valid: true,
    }
}

fn request_json(method: &str, path: &str, body: Value) -> ApiRequest {
    ApiRequest {
        body: Some(body),
        ..request(method, path)
    }
}

fn raw_body(method: &str, path: &str, raw: &str) -> ApiRequest {
    let parsed = serde_json::from_str::<Value>(raw).ok();
    ApiRequest {
        method: method.to_string(),
        path: path.to_string(),
        query: BTreeMap::new(),
        body: parsed,
        body_valid: false,
    }
}

fn start_payload() -> Value {
    json!({
        "job_name": "job",
        "role": "union",
        "instance_id": 1,
        "endpoints": [],
        "master_dp_ip": "10.0.0.2",
        "ranktable": null,
        "d2d_peer_ips": null,
        "node_rank": 0,
        "extra_env": {}
    })
}

#[test]
fn unknown_route_is_404() {
    let mut ports = FakePorts::default();
    let response = handle_request(&request("GET", "/nope"), &mut ports);
    assert_eq!(response.status, 404);
    assert_eq!(response.body, json!({ "detail": "Not Found" }));
}

#[test]
fn readiness_is_503_with_the_endpoints_reason() {
    let mut ports = FakePorts::default();
    let response = handle_request(&request("GET", "/readiness"), &mut ports);
    assert_eq!(response.status, 503);
    assert_eq!(
        response.body,
        json!({
            "detail": {
                "message": "Node manager is not ready",
                "reason": "Endpoints not healthy"
            }
        })
    );
    ports.normal = true;
    let response = handle_request(&request("GET", "/readiness"), &mut ports);
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({ "message": "Node manager is ready" }));
}

#[test]
fn readiness_during_snapshot_restore_reports_the_restore_reason() {
    let mut ports = FakePorts {
        restore: true,
        started_after: false,
        normal: true,
        ..FakePorts::default()
    };
    let response = handle_request(&request("GET", "/readiness"), &mut ports);
    assert_eq!(response.status, 503);
    assert_eq!(
        response.body["detail"]["reason"],
        "Not started after container snapshot restore"
    );
    ports.started_after = true;
    let response = handle_request(&request("GET", "/readiness"), &mut ports);
    assert_eq!(response.status, 200);
}

#[test]
fn status_honors_the_relaxed_query() {
    let mut ports = FakePorts {
        normal: false,
        recovering: true,
        ..FakePorts::default()
    };
    let plain = handle_request(&request("GET", "/node-manager/status"), &mut ports);
    assert_eq!(plain.body, json!({ "status": false }));
    let mut relaxed = request("GET", "/node-manager/status");
    relaxed
        .query
        .insert("relaxed".to_string(), "true".to_string());
    let response = handle_request(&relaxed, &mut ports);
    assert_eq!(response.body, json!({ "status": true }));
}

#[test]
fn pause_and_resume_return_the_frozen_bodies() {
    let mut ports = FakePorts {
        pause_targets: vec!["http://10.0.0.1:9000/metrics".to_string()],
        ..FakePorts::default()
    };
    let pause = handle_request(&request("POST", "/node-manager/pause"), &mut ports);
    assert_eq!(pause.status, 200);
    assert_eq!(
        pause.body,
        json!({
            "status": "ok",
            "message": "Endpoints set to PAUSED",
            "engine_metrics_targets": ["http://10.0.0.1:9000/metrics"]
        })
    );
    assert!(ports.paused);
    let resume = handle_request(&request("POST", "/node-manager/resume"), &mut ports);
    assert_eq!(
        resume.body,
        json!({ "status": "ok", "message": "Endpoints resumed to NORMAL" })
    );
    assert!(ports.resumed);
}

#[test]
fn stop_stops_the_daemon_and_requests_termination() {
    let mut ports = FakePorts::default();
    let response = handle_request(&request("POST", "/node-manager/stop"), &mut ports);
    assert_eq!(response.status, 200);
    assert_eq!(
        response.body,
        json!({ "message": "All engine processes stopped successfully." })
    );
    assert!(ports.stopped);
    assert!(ports.terminate_requested);
}

#[test]
fn start_rejects_invalid_payloads() {
    let mut ports = FakePorts::default();
    let response = handle_request(&raw_body("POST", "/node-manager/start", "{"), &mut ports);
    assert_eq!(response.status, 400);
    assert_eq!(
        response.body,
        json!({ "detail": "Invalid start command payload" })
    );

    let response = handle_request(
        &request_json("POST", "/node-manager/start", json!([1, 2])),
        &mut ports,
    );
    assert_eq!(response.status, 400);

    let mut invalid = start_payload();
    invalid["endpoints"] = json!("not-a-list");
    let response = handle_request(
        &request_json("POST", "/node-manager/start", invalid),
        &mut ports,
    );
    assert_eq!(response.status, 400);
}

#[test]
fn start_validation_failure_is_422() {
    let mut ports = FakePorts::default();
    let response = handle_request(
        &request_json("POST", "/node-manager/start", start_payload()),
        &mut ports,
    );
    assert_eq!(response.status, 422);
    assert_eq!(
        response.body,
        json!({ "detail": "Start command validation failed" })
    );
}

#[test]
fn a_successful_start_returns_an_empty_object() {
    let mut ports = FakePorts {
        parse_ok: true,
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json("POST", "/node-manager/start", start_payload()),
        &mut ports,
    );
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({}));
    assert_eq!(
        ports.calls,
        vec!["parse_start_cmd", "pull_engine", "pull_kv_store"]
    );
}

#[test]
fn engine_pull_and_kv_failures_map_to_500() {
    let mut ports = FakePorts {
        parse_ok: true,
        pull_engine_error: true,
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json("POST", "/node-manager/start", start_payload()),
        &mut ports,
    );
    assert_eq!(response.status, 500);
    assert_eq!(
        response.body,
        json!({ "detail": "Failed to start native engine" })
    );

    let mut ports = FakePorts {
        parse_ok: true,
        pull_kv_error: true,
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json("POST", "/node-manager/start", start_payload()),
        &mut ports,
    );
    assert_eq!(response.status, 500);
    assert_eq!(
        response.body,
        json!({ "detail": "Failed to start KV store service" })
    );
    assert!(ports.stopped);
}

#[test]
fn engine_restart_validation_and_error_mapping() {
    let mut ports = FakePorts::default();
    let response = handle_request(
        &raw_body("POST", "/node-manager/engine-restart", "{"),
        &mut ports,
    );
    assert_eq!(response.status, 400);
    assert_eq!(response.body, json!({ "detail": "Invalid JSON body" }));

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/engine-restart",
            json!({ "action": "bogus" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 400);
    assert_eq!(
        response.body,
        json!({ "detail": "'action' must be 'restart' or 'abort'" })
    );

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/engine-restart",
            json!({ "action": "abort" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({ "message": "abort accepted" }));
    assert!(ports.calls.contains(&"abort_engine_restart".to_string()));
}

#[test]
fn engine_restart_maps_in_progress_and_param_errors() {
    let mut ports = FakePorts {
        restart: Some(Err(RestartError::InProgress)),
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/engine-restart",
            json!({ "action": "restart" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 409);
    assert_eq!(
        response.body,
        json!({ "detail": "Engine restart already in progress" })
    );

    let mut ports = FakePorts {
        restart: Some(Err(RestartError::Param(
            "no engine start recorded".to_string(),
        ))),
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/engine-restart",
            json!({ "action": "restart" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 400);
    assert_eq!(
        response.body,
        json!({ "detail": "No engine start recorded, nothing to restart" })
    );

    let mut ports = FakePorts {
        restart: Some(Err(RestartError::Other("unavailable".to_string()))),
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/engine-restart",
            json!({ "action": "restart" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 500);
    assert_eq!(
        response.body,
        json!({ "detail": "Engine restart failed: unavailable" })
    );
}

#[test]
fn engine_restart_during_snapshot_restore_is_409() {
    let mut ports = FakePorts {
        restore: true,
        started_after: false,
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/engine-restart",
            json!({ "action": "restart" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 409);
    assert_eq!(
        response.body,
        json!({ "detail": "Snapshot restore in progress, engine restart not supported" })
    );
}

#[test]
fn ft_proxy_disabled_is_404() {
    let mut ports = FakePorts::default();
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/status",
            json!({ "endpoint_ids": [0] }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 404);
    assert_eq!(
        response.body,
        json!({ "detail": "DP scale-down proxy is disabled" })
    );
}

#[test]
fn ft_validation_messages_are_action_specific() {
    let mut ports = FakePorts {
        ft_enabled: true,
        ..FakePorts::default()
    };
    let response = handle_request(
        &raw_body("POST", "/node-manager/fault-tolerance/status", "{"),
        &mut ports,
    );
    assert_eq!(response.status, 400);
    assert_eq!(
        response.body,
        json!({ "detail": "Invalid JSON body for engine FT status query" })
    );
    let response = handle_request(
        &raw_body("POST", "/node-manager/fault-tolerance/apply", "{"),
        &mut ports,
    );
    assert_eq!(
        response.body,
        json!({ "detail": "Invalid JSON body for engine FT apply" })
    );
}

#[test]
fn ft_status_and_apply_contract() {
    let mut ports = FakePorts {
        ft_enabled: true,
        ft_status: Some(Ok(json!({ "status": "ok", "endpoints": [] }))),
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/status",
            json!({ "endpoint_ids": [0, 1] }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({ "status": "ok", "endpoints": [] }));

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/status",
            json!({ "endpoint_ids": [] }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 400);
    assert_eq!(
        response.body,
        json!({ "detail": "'endpoint_ids' must be a non-empty a list of integer DP ranks" })
    );

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/apply",
            json!({ "endpoint_ids": [0], "instruction": "bogus" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 400);
    assert_eq!(
        response.body,
        json!({ "detail": "Unsupported FT instruction" })
    );

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/apply",
            json!({ "endpoint_ids": [0], "instruction": "retry", "params": [], "request_id": "r1" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 400);
    assert_eq!(
        response.body,
        json!({ "detail": "'params' must be a JSON object" })
    );

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/apply",
            json!({ "endpoint_ids": [0], "instruction": "retry", "params": {}, "request_id": "r1" }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({ "status": "accepted" }));
}

#[test]
fn ft_status_operation_failure_is_502() {
    let mut ports = FakePorts {
        ft_enabled: true,
        ft_status: Some(Err("engine down".to_string())),
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/status",
            json!({ "endpoint_ids": [0] }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 502);
    assert_eq!(
        response.body,
        json!({ "detail": "Engine FT status query failed" })
    );
}

#[test]
fn ft_guard_and_finalize_contract() {
    let mut ports = FakePorts {
        ft_enabled: true,
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/guard",
            json!({ "request_id": "r1", "lease_sec": 30.0 }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({ "status": "guarded" }));

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/finalize",
            json!({ "request_id": "r1", "retired_endpoint_ids": [], "commit": true }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 400);
    assert_eq!(
        response.body,
        json!({ "detail": "'dp_master_rank' must be a non-negative integer when committing" })
    );

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/finalize",
            json!({ "request_id": "r1", "retired_endpoint_ids": [], "commit": false }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({ "status": "aborted" }));

    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/finalize",
            json!({ "request_id": "r1", "retired_endpoint_ids": [1], "commit": true, "dp_master_rank": 0 }),
        ),
        &mut ports,
    );
    assert_eq!(response.status, 200);
    assert_eq!(response.body, json!({ "status": "committed" }));
}

#[test]
fn ft_kill_workers_accepts_an_empty_list() {
    let mut ports = FakePorts {
        ft_enabled: false,
        ..FakePorts::default()
    };
    let response = handle_request(
        &request_json(
            "POST",
            "/node-manager/fault-tolerance/kill-workers",
            json!({ "endpoint_ids": [] }),
        ),
        &mut ports,
    );
    // kill-workers does not require the scale-down proxy flag.
    assert_eq!(response.status, 200);
    assert_eq!(
        response.body,
        json!({ "endpoint_ids": [], "killed_pids": [] })
    );
}

#[test]
fn the_http_front_end_serves_the_same_contract() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    let ports = Arc::new(Mutex::new(FakePorts::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(ApiReadyGate::new());
    let handle = std::thread::spawn({
        let ports = Arc::clone(&ports);
        let stop = Arc::clone(&stop);
        let ready = Arc::clone(&ready);
        move || serve_http(listener, ports, stop, ready).expect("serve")
    });
    let mut waited = 0;
    while !ready.is_ready() && waited < 100 {
        std::thread::sleep(Duration::from_millis(20));
        waited += 1;
    }
    assert!(ready.is_ready(), "server did not become ready");

    let mut stream = TcpStream::connect(address).expect("connect");
    stream
        .write_all(b"GET /readiness HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("write");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read");
    assert!(response.starts_with("HTTP/1.1 503"), "{response}");
    assert!(response.contains("Endpoints not healthy"), "{response}");

    stop.store(true, Ordering::Relaxed);
    handle.join().expect("join");
    assert!(!ready.is_ready());
}
